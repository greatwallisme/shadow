//! Nested subagent runtime (contract 026).
//!
//! The `task` tool spawns a child loop with its own context from a registered
//! agent definition. The child runs with a restricted permission view, its
//! final text is capped before re-entering the parent conversation, and the
//! lifecycle surfaces `subagent_start` / `subagent_stop` events. v1 spawns one
//! child at a time; there is no parallel fan-out path.

use std::sync::Arc;

use futures::StreamExt;
use shadow_protocol::{Event, EventKind, ToolResultRef};
use shadow_provider::{ChatMessage, Provider, ProviderChunk, ProviderError};
use thiserror::Error;

use crate::agent::{AgentLoop, Clock, LoopError, SystemClock};
use crate::compaction::CHARS_PER_TOKEN;
use crate::tools::{PermissionGate, SubagentRunner, ToolContext, ToolError, ToolRegistry};

/// Result budget for a subagent's final text (contract 026): 1000 tokens,
/// including a 100-token reserve for the wrapper text around the payload.
pub const RESULT_TOKEN_CAP: usize = 1000;
/// Tokens reserved for the wrapper text, subtracted from [`RESULT_TOKEN_CAP`]
/// before truncating the payload.
pub const WRAPPER_RESERVE_TOKENS: usize = 100;

/// Errors surfaced by the subagent runtime.
#[derive(Debug, Error)]
pub enum SubagentError {
    /// No agent definition is registered under the requested name.
    #[error("no agent definition named `{0}`")]
    UnknownAgent(String),
    /// The child loop failed; the message carries the loop error.
    #[error("subagent failed: {0}")]
    Failed(String),
}

/// The definition a subagent spawns from: everything the runtime needs to run
/// a child with restricted permissions, without depending on the layered
/// loader (contract 018 owns discovery; this is the runtime view of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentSpec {
    /// The agent name the parent requested.
    pub name: String,
    /// Tools the child may call; empty means the parent's registry unchanged.
    pub allowed_tools: Vec<String>,
    /// Tools the child may never call (applied after `allowed_tools`).
    pub disallowed_tools: Vec<String>,
    /// `allow` / `ask` / `never`; `never` denies every gated operation.
    pub permission_mode: String,
    /// Optional reasoning-effort override carried for the spawn record.
    pub effort: Option<String>,
    /// MCP servers the child may reach (filtered from the parent context).
    pub required_mcp_servers: Vec<String>,
    /// Optional turn cap for the child.
    pub max_turns: Option<u32>,
}

impl SubagentSpec {
    /// A permissive default spec under `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            permission_mode: "ask".to_owned(),
            effort: None,
            required_mcp_servers: Vec::new(),
            max_turns: None,
        }
    }
}

/// A permission gate wrapping the parent's view with a subagent's restriction.
///
/// `never` denies every evaluation; `allow` and `ask` defer to the parent gate
/// (the child never exceeds the parent's permissions, contract 026).
#[derive(Debug)]
pub struct RestrictedGate {
    parent: Option<Arc<dyn PermissionGate>>,
    mode: String,
}

impl RestrictedGate {
    /// Wraps `parent` with the subagent's `permission_mode`.
    #[must_use]
    pub fn new(parent: Option<Arc<dyn PermissionGate>>, mode: &str) -> Self {
        Self {
            parent,
            mode: mode.to_owned(),
        }
    }
}

impl PermissionGate for RestrictedGate {
    fn evaluate(&self, command: &str) -> shadow_execpolicy::PermissionVerdict {
        if self.mode == "never" {
            return shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Deny,
                kind: shadow_execpolicy::PermissionKind::Command,
            };
        }
        match &self.parent {
            Some(gate) => gate.evaluate(command),
            None => shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Deny,
                kind: shadow_execpolicy::PermissionKind::Command,
            },
        }
    }
}

/// Runs nested subagent turns for the `task` tool (contract 026).
#[derive(Debug)]
pub struct SubagentRuntime {
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    context: Arc<ToolContext>,
    clock: Arc<dyn Clock>,
    specs: Vec<SubagentSpec>,
}

impl SubagentRuntime {
    /// Builds a runtime spawning children over the parent's provider and
    /// tool registry.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: Arc<ToolContext>,
    ) -> Self {
        Self {
            provider,
            registry,
            context,
            clock: Arc::new(SystemClock),
            specs: Vec::new(),
        }
    }

    /// Installs a clock (deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Registers spawnable agent specs by name.
    #[must_use]
    pub fn with_specs(mut self, specs: Vec<SubagentSpec>) -> Self {
        self.specs = specs;
        self
    }

    /// The registered specs.
    #[must_use]
    pub fn specs(&self) -> &[SubagentSpec] {
        &self.specs
    }

    /// Resolves a spec by name.
    #[must_use]
    pub fn spec(&self, name: &str) -> Option<&SubagentSpec> {
        self.specs.iter().find(|spec| spec.name == name)
    }

    /// Builds the child tool registry: the intersection of the parent's
    /// registry with the spec's allow/deny lists.
    #[must_use]
    pub fn child_registry(&self, spec: &SubagentSpec) -> ToolRegistry {
        let mut child = ToolRegistry::new();
        for tool in self.registry.names() {
            let Some(registered) = self.registry.get(tool) else {
                continue;
            };
            let allowed =
                spec.allowed_tools.is_empty() || spec.allowed_tools.iter().any(|name| name == tool);
            let denied = spec.disallowed_tools.iter().any(|name| name == tool);
            if allowed && !denied {
                child.register(Arc::clone(registered));
            }
        }
        child
    }

    /// Runs one nested turn and returns the produced events plus the capped
    /// final text.
    ///
    /// # Errors
    ///
    /// Returns [`SubagentError::UnknownAgent`] when no spec is registered
    /// under the name, or [`SubagentError::Failed`] when the child loop fails.
    pub async fn run(
        &self,
        name: &str,
        prompt: &str,
    ) -> Result<(Vec<Event>, String), SubagentError> {
        let spec = self
            .spec(name)
            .ok_or_else(|| SubagentError::UnknownAgent(name.to_owned()))?;
        let subagent_id = uuid::Uuid::now_v7().to_string();
        let now = self.clock.now();
        let mut events = vec![Event {
            seq: 1,
            ts: now,
            turn_id: subagent_id.clone(),
            kind: EventKind::SubagentStart {
                agent_name: spec.name.clone(),
                subagent_id: subagent_id.clone(),
            },
        }];
        let result = self.run_child(spec, prompt, &mut events).await;
        let (ok, final_text) = match result {
            Ok(text) => (true, text),
            Err(error) => {
                events.push(Event {
                    seq: events.len() as u64 + 1,
                    ts: self.clock.now(),
                    turn_id: subagent_id.clone(),
                    kind: EventKind::Error {
                        kind: "subagent".to_owned(),
                        message: error.to_string(),
                    },
                });
                (false, String::new())
            }
        };
        events.push(Event {
            seq: events.len() as u64 + 1,
            ts: self.clock.now(),
            turn_id: subagent_id.clone(),
            kind: EventKind::SubagentStop { subagent_id, ok },
        });
        Ok((events, final_text))
    }

    /// Drives the child loop under the spec's restrictions.
    async fn run_child(
        &self,
        spec: &SubagentSpec,
        prompt: &str,
        events: &mut Vec<Event>,
    ) -> Result<String, SubagentError> {
        let child_registry = Arc::new(self.child_registry(spec));
        let gate = Arc::new(RestrictedGate::new(
            self.context.permission.clone(),
            &spec.permission_mode,
        ));
        let mut child_context =
            ToolContext::new(self.context.cwd.clone(), self.context.spill_dir.clone());
        child_context.permission = Some(gate);
        // The parent's sandbox boundary carries into the child: a subagent
        // bash must not escape isolation the parent session opted into
        // (contract 032 shared pipeline).
        child_context.sandbox = self.context.sandbox.clone();
        child_context.timeout = self.context.timeout;
        let child_context = Arc::new(child_context);
        let mut child = AgentLoop::new(Arc::clone(&self.provider), child_registry, child_context)
            .with_clock(Arc::clone(&self.clock));
        child
            .inject(prompt)
            .map_err(|e| SubagentError::Failed(e.to_string()))?;
        let max_turns = spec.max_turns.unwrap_or(1);
        let mut final_text = String::new();
        // ONE result budget bounds every surface the parent can read — the
        // event stream payloads AND the injected final text share it, so the
        // combined re-entry never exceeds the 1000-token cap (contract 026).
        let mut budget = ResultBudget::new();
        for _ in 0..max_turns {
            match child.run_turn().await {
                Ok(mut turn_events) => {
                    budget.cap_events(&mut turn_events);
                    events.extend(turn_events);
                    final_text = child
                        .messages()
                        .iter()
                        .rev()
                        .find(|message| message.role == "assistant")
                        .and_then(|message| message.content.clone())
                        .unwrap_or_default();
                }
                Err(LoopError::Cancelled) => {
                    return Err(SubagentError::Failed("subagent cancelled".to_owned()));
                }
                Err(error) => return Err(SubagentError::Failed(error.to_string())),
            }
        }
        Ok(budget.cap_string(final_text))
    }
}

/// The single 1000-token result budget shared by every surface a subagent
/// result reaches in the parent: event payloads of all kinds (text deltas,
/// tool arguments, tool results, error messages) and the injected final
/// text. Text past the remaining budget is truncated; the cap reserves
/// wrapper tokens so the parent's surrounding framing stays within budget.
struct ResultBudget {
    remaining_chars: usize,
}

impl ResultBudget {
    /// The full budget: `(cap - reserve) * chars-per-token`.
    fn new() -> Self {
        Self {
            remaining_chars: RESULT_TOKEN_CAP
                .saturating_sub(WRAPPER_RESERVE_TOKENS)
                .saturating_mul(CHARS_PER_TOKEN as usize),
        }
    }

    /// Takes text through the budget, truncating to what remains.
    fn take(&mut self, text: &mut String) {
        if self.remaining_chars == 0 {
            text.clear();
            return;
        }
        if text.chars().count() > self.remaining_chars {
            let kept: String = text.chars().take(self.remaining_chars).collect();
            *text = kept;
            self.remaining_chars = 0;
        } else {
            self.remaining_chars -= text.chars().count();
        }
    }

    /// Caps every text-bearing event payload (all event kinds, so a large
    /// tool-call argument or error message cannot bypass the budget).
    fn cap_events(&mut self, events: &mut [Event]) {
        for event in events {
            match &mut event.kind {
                EventKind::TextDelta { text, .. }
                | EventKind::ToolResult {
                    reference: ToolResultRef::Inline(text),
                    ..
                } => self.take(text),
                EventKind::ToolCall { arguments, .. } => {
                    let mut rendered = arguments.to_string();
                    self.take(&mut rendered);
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&rendered) {
                        *arguments = parsed;
                    } else if rendered.is_empty() {
                        *arguments = serde_json::Value::Null;
                    } else {
                        // Truncation cut the JSON mid-structure so it no
                        // longer parses. Keeping the original uncapped value
                        // would silently bypass the budget; degrade to the
                        // truncated text as a JSON string so the cap always
                        // holds and the payload stays valid JSON.
                        *arguments = serde_json::Value::String(rendered);
                    }
                }
                EventKind::Error { message, .. } => self.take(message),
                _ => {}
            }
        }
    }

    /// Caps the final injected text through the same shared budget.
    fn cap_string(&mut self, text: String) -> String {
        let mut owned = text;
        self.take(&mut owned);
        owned
    }
}

/// Adapts [`SubagentRuntime`] to the `task` tool's [`SubagentRunner`] slot,
/// routing the spawn by agent name and capping the result.
#[derive(Debug)]
pub struct TaskRunner {
    runtime: Arc<SubagentRuntime>,
    events: Arc<std::sync::Mutex<Vec<Event>>>,
}

impl TaskRunner {
    /// Wraps a runtime.
    #[must_use]
    pub fn new(runtime: Arc<SubagentRuntime>) -> Self {
        Self {
            runtime,
            events: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Drains the lifecycle events produced by completed spawns.
    #[must_use]
    pub fn take_events(&self) -> Vec<Event> {
        let mut events = self
            .events
            .lock()
            .map_err(std::sync::PoisonError::into_inner)
            .expect("lock");
        std::mem::take(&mut *events)
    }
}

impl SubagentRunner for TaskRunner {
    /// The parent loop drains lifecycle events through this hook after the
    /// `task` tool completes, so `subagent_start` / `subagent_stop` reach the
    /// session event stream.
    fn drain_events(&self) -> Vec<Event> {
        self.take_events()
    }

    fn run(
        &self,
        prompt: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, ToolError>> + Send>>
    {
        let runtime = Arc::clone(&self.runtime);
        let events = Arc::clone(&self.events);
        let prompt = prompt.to_owned();
        Box::pin(async move {
            // The prompt is either a bare payload or a JSON object naming the
            // agent; the default spec handles bare payloads.
            let default_spec = runtime
                .specs
                .first()
                .map(|spec| spec.name.clone())
                .unwrap_or_default();
            let (name, payload) = match serde_json::from_str::<serde_json::Value>(&prompt) {
                Ok(value) => {
                    let agent = value
                        .get("agent")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&default_spec);
                    let task = value
                        .get("prompt")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&prompt);
                    (agent.to_owned(), task.to_owned())
                }
                Err(_) => (default_spec, prompt.clone()),
            };
            let (produced, result) =
                runtime
                    .run(&name, &payload)
                    .await
                    .map_err(|e| ToolError::Execution {
                        tool: "task".to_owned(),
                        message: e.to_string(),
                    })?;
            // Poisoned-lock recovery matches take_events: the events Vec is
            // plain data, safe to keep appending after a panicked holder.
            let mut sink = events
                .lock()
                .map_err(std::sync::PoisonError::into_inner)
                .expect("lock");
            sink.extend(produced);
            // `run` already capped the result through the shared budget.
            Ok(result)
        })
    }
}

/// Extracts the final assistant text from a provider stream, for callers that
/// drive a child loop without the full event plumbing.
///
/// # Errors
///
/// Returns the provider error when the stream fails.
pub async fn collect_final_text(
    stream: shadow_provider::Streaming,
) -> Result<String, ProviderError> {
    let mut stream = Box::pin(stream);
    let mut text = String::new();
    while let Some(chunk) = stream.next().await {
        match chunk? {
            ProviderChunk::Text { text: delta } => text.push_str(&delta),
            ProviderChunk::ToolCall { .. } | ProviderChunk::Usage { .. } => {}
        }
    }
    Ok(text)
}

/// Rebuilds a chat message carrying the capped result into the parent
/// conversation as a user-role message (contract 026).
#[must_use]
pub fn result_message(capped: &str) -> ChatMessage {
    ChatMessage::text("user", format!("[subagent result] {capped}"))
}

#[cfg(test)]
mod tests;
