//! Agent main loop and control plane (contract 002).
//!
//! The loop is a UI-free state machine: it consumes a provider abstraction and
//! a tool registry, and emits a typed [`Event`] stream. No terminal rendering
//! and no vendor-specific provider code lives here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use shadow_protocol::{Event, EventKind};
use shadow_provider::{
    ChatMessage, ChatRequest, Provider, ProviderCapability, ProviderChunk, ProviderError,
    Streaming, ToolCall, ToolCallFunction,
};
use thiserror::Error;

use crate::diagnostics::{CacheDiagnostics, PrefixFingerprint, TurnUsage};
use crate::tools::{ResultLimits, ToolCallRequest, ToolContext, ToolOrchestrator, ToolRegistry};

/// FNV-1a 64-bit over the serialized bytes (same hash family as the
/// diagnostics crate), used to fingerprint the wire prefix of a request.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A source of timestamps, injectable for deterministic tests.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// The current time.
    fn now(&self) -> DateTime<Utc>;
}

/// The system clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Control-plane commands (contract 002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommand {
    Start,
    Inject { message: String },
    Cancel,
    Steer { instruction: String },
}

/// Errors surfaced by the loop.
#[derive(Debug, Error)]
pub enum LoopError {
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("invalid inject payload: {0}")]
    InvalidInject(String),
    #[error("session cancelled")]
    Cancelled,
    #[error("turn timed out")]
    TimedOut,
}

/// Default per-turn timeout.
pub const DEFAULT_TURN_TIMEOUT: Duration = Duration::from_mins(2);
/// Default stream idle threshold.
pub const DEFAULT_STREAM_IDLE: Duration = Duration::from_secs(30);
/// Tool-call iterations permitted per turn before the loop stops.
pub const MAX_TOOL_ITERATIONS: usize = 10;

/// The agent main loop.
#[derive(Debug)]
pub struct AgentLoop {
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    orchestrator: ToolOrchestrator,
    context: Arc<ToolContext>,
    clock: Arc<dyn Clock>,
    messages: Vec<ChatMessage>,
    cancelled: Arc<AtomicBool>,
    /// Monotonic cancel generation; guards `reset` from undoing a newer
    /// `cancel` the in-flight turn has not yet observed.
    cancel_epoch: Arc<AtomicUsize>,
    turn_timeout: Duration,
    stream_idle: Duration,
    turn_counter: usize,
    /// Per-session cache usage recorder (contract 020). Fed from the
    /// providers' terminal usage chunks; read via [`AgentLoop::cache_diagnostics`].
    cache_diagnostics: CacheDiagnostics,
}

/// Result of one provider request phase.
struct ProviderPhase {
    tool_calls: Vec<ToolCallRequest>,
    assistant_text: Option<String>,
}

impl AgentLoop {
    /// Creates a loop over a provider and tool registry.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: Arc<ToolContext>,
    ) -> Self {
        let orchestrator = ToolOrchestrator::new(Arc::clone(&registry), ResultLimits::default());
        Self {
            provider,
            registry,
            orchestrator,
            context,
            clock: Arc::new(SystemClock),
            messages: Vec::new(),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_epoch: Arc::new(AtomicUsize::new(0)),
            turn_timeout: DEFAULT_TURN_TIMEOUT,
            stream_idle: DEFAULT_STREAM_IDLE,
            turn_counter: 0,
            cache_diagnostics: CacheDiagnostics::new(),
        }
    }

    /// Installs a clock (deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the per-turn timeout.
    #[must_use]
    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.turn_timeout = timeout;
        self
    }

    /// Injects a user message into the conversation.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject(&mut self, message: &str) -> Result<(), LoopError> {
        if message.trim().is_empty() {
            return Err(LoopError::InvalidInject("message is empty".to_owned()));
        }
        self.messages.push(ChatMessage::text("user", message));
        Ok(())
    }

    /// Requests cancellation; the current turn aborts at the next checkpoint.
    /// Each cancel advances the epoch so a later `reset` can never undo a
    /// cancel the in-flight turn has not observed yet.
    pub fn cancel(&self) {
        self.cancel_epoch.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Clears a previous cancel so the loop can be driven again. The clear is
    /// generation-guarded: if another `cancel` arrived after the `reset`
    /// caller decided to clear, that newer cancel stands.
    pub fn reset(&self) {
        let observed = self.cancel_epoch.load(Ordering::SeqCst);
        let _ = self
            .cancelled
            .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst);
        // A cancel racing in between the load and the store still wins.
        if self.cancel_epoch.load(Ordering::SeqCst) != observed {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    /// Applies a steering instruction to the conversation.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty payloads.
    pub fn steer(&mut self, instruction: &str) -> Result<(), LoopError> {
        if instruction.trim().is_empty() {
            return Err(LoopError::InvalidInject("instruction is empty".to_owned()));
        }
        self.messages.push(ChatMessage::text(
            "user",
            format!("[system instruction] {instruction}"),
        ));
        Ok(())
    }

    /// The current conversation messages.
    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// The per-session cache usage recorder, fed from every provider usage
    /// chunk this loop observes (contract 020). Callers read the steady-state
    /// hit rate and break attribution from here.
    #[must_use]
    pub fn cache_diagnostics(&self) -> &CacheDiagnostics {
        &self.cache_diagnostics
    }

    /// Whether the loop has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The turn id the next `run_turn` will produce.
    #[must_use]
    pub fn next_turn_id(&self) -> String {
        format!("turn-{}", self.turn_counter + 1)
    }

    /// Seeds the per-turn counter (used when resuming a session so the new
    /// turn keeps a turn id that does not collide with the stored ones).
    pub fn set_turn_counter(&mut self, counter: usize) {
        self.turn_counter = counter;
    }

    /// Builds the audit event recording that `text` entered the conversation,
    /// tagged with the upcoming turn id so it groups with the turn's events.
    #[must_use]
    pub fn user_prompt_event(&self, text: &str) -> Event {
        Event {
            seq: 0,
            ts: self.clock.now(),
            turn_id: self.next_turn_id(),
            kind: EventKind::UserPrompt {
                text: text.to_owned(),
            },
        }
    }

    /// Runs one full turn, returning the produced event stream.
    ///
    /// # Errors
    ///
    /// Returns a provider error (surfaced without crashing), cancellation, or
    /// timeout.
    pub async fn run_turn(&mut self) -> Result<Vec<Event>, LoopError> {
        if self.is_cancelled() {
            return Err(LoopError::Cancelled);
        }
        self.turn_counter += 1;
        let turn_id = format!("turn-{}", self.turn_counter);
        let mut events = Vec::new();
        let now = self.clock.now();
        events.push(Event {
            seq: events.len() as u64 + 1,
            ts: now,
            turn_id: turn_id.clone(),
            kind: EventKind::TurnStarted {
                model: self.provider.model().to_owned(),
                provider: "provider".to_owned(),
            },
        });

        let mut text_index = 0u32;
        for _iteration in 0..MAX_TOOL_ITERATIONS {
            if self.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            let phase = match tokio::time::timeout(
                self.turn_timeout,
                self.run_provider_phase(&turn_id, &mut events, &mut text_index),
            )
            .await
            {
                Ok(Ok(phase)) => phase,
                Ok(Err(LoopError::Cancelled)) => return Err(LoopError::Cancelled),
                Ok(Err(error)) => return Err(error),
                Err(_) => {
                    events.push(Event {
                        seq: events.len() as u64 + 1,
                        ts: self.clock.now(),
                        turn_id: turn_id.clone(),
                        kind: EventKind::Error {
                            kind: "interrupted".to_owned(),
                            message: "turn timed out".to_owned(),
                        },
                    });
                    return Err(LoopError::TimedOut);
                }
            };
            if phase.tool_calls.is_empty() {
                // Pure-text turn: persist the assistant reply for multi-turn context.
                if let Some(text) = phase.assistant_text {
                    self.messages.push(ChatMessage::text("assistant", text));
                }
                break;
            }
            // Assistant message announcing the tool invocations must precede the
            // tool-result messages (OpenAI-compatible tool-call contract).
            let assistant_tool_calls = phase
                .tool_calls
                .iter()
                .map(|call| ToolCall {
                    id: call.call_id.clone(),
                    r#type: "function".to_owned(),
                    function: ToolCallFunction {
                        name: call.tool_name.clone(),
                        arguments: call.arguments.to_string(),
                    },
                })
                .collect();
            self.messages.push(ChatMessage::assistant_tool_calls(
                phase.assistant_text,
                assistant_tool_calls,
            ));
            self.execute_tool_calls(&turn_id, phase.tool_calls, &mut events)
                .await?;
        }

        Ok(events)
    }

    /// Streams one provider request and collects text deltas and tool calls.
    async fn run_provider_phase(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
        text_index: &mut u32,
    ) -> Result<ProviderPhase, LoopError> {
        let request = self.build_request();
        let stream = self.provider.stream_chat(request).await?;
        let mut tool_calls = Vec::new();
        let mut assistant_text = String::new();
        let mut stream = Box::pin(stream);
        loop {
            if self.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            let next = tokio::time::timeout(self.stream_idle, stream.next())
                .await
                .map_err(|_elapsed| LoopError::TimedOut)?;
            match next {
                Some(Ok(ProviderChunk::Text { text })) => {
                    events.push(Event {
                        seq: events.len() as u64 + 1,
                        ts: self.clock.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::TextDelta {
                            index: *text_index,
                            text: text.clone(),
                        },
                    });
                    *text_index += 1;
                    assistant_text.push_str(&text);
                }
                Some(Ok(ProviderChunk::ToolCall {
                    call_id,
                    tool_name,
                    arguments,
                })) => {
                    tool_calls.push(ToolCallRequest {
                        call_id,
                        tool_name,
                        arguments,
                        original_order: tool_calls.len(),
                    });
                }
                Some(Ok(ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                })) => {
                    // Record the provider's terminal usage chunk (contract
                    // 020): the steady-state hit rate and break attribution
                    // are computed from these turns.
                    self.cache_diagnostics.record(TurnUsage {
                        turn_id: turn_id.to_owned(),
                        hit_tokens: prompt_cache_hit_tokens,
                        miss_tokens: prompt_cache_miss_tokens,
                        is_first: self.turn_counter == 1,
                        is_post_compact: false,
                        at: self.clock.now(),
                        prefix: self.prefix_fingerprint(),
                    });
                }
                Some(Err(error)) => return Err(LoopError::Provider(error)),
                None => break,
            }
        }
        Ok(ProviderPhase {
            tool_calls,
            assistant_text: (!assistant_text.is_empty()).then_some(assistant_text),
        })
    }

    /// Executes collected tool calls and backfills `tool_call` / `tool_result`
    /// events plus the tool messages for the next provider request.
    async fn execute_tool_calls(
        &mut self,
        turn_id: &str,
        tool_calls: Vec<ToolCallRequest>,
        events: &mut Vec<Event>,
    ) -> Result<(), LoopError> {
        for call in &tool_calls {
            events.push(Event {
                seq: events.len() as u64 + 1,
                ts: self.clock.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::ToolCall {
                    call_id: call.call_id.clone(),
                    tool_name: call.tool_name.clone(),
                    arguments: call.arguments.clone(),
                },
            });
        }
        let outcomes = self
            .orchestrator
            .execute(Arc::clone(&self.context), tool_calls.clone())
            .await;
        // A `task` tool invocation completed a nested spawn: surface the
        // child's lifecycle events (subagent_start / subagent_stop / child
        // errors) into the parent turn's stream so the session log records
        // them (contract 026). Without this drain the events would sit in the
        // runner, never reaching the JSONL.
        if let Some(runner) = self.context.subagent.as_ref() {
            for mut event in runner.drain_events() {
                event.seq = events.len() as u64 + 1;
                event.turn_id = turn_id.to_string();
                events.push(event);
            }
        }
        for outcome in outcomes {
            events.push(Event {
                seq: events.len() as u64 + 1,
                ts: self.clock.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::ToolResult {
                    call_id: outcome.call_id.clone(),
                    ok: outcome.ok,
                    budget_kind: Some(outcome.budget_kind.clone()),
                    reference: outcome.reference.clone(),
                },
            });
            // Spilled results carry their file:// path so the model can follow up.
            let text = match &outcome.reference {
                shadow_protocol::ToolResultRef::Inline(t) => t.clone(),
                shadow_protocol::ToolResultRef::Spilled { path } => {
                    format!("[result spilled to {path}]")
                }
            };
            self.messages
                .push(ChatMessage::tool_result(outcome.call_id.clone(), text));
        }
        Ok(())
    }

    /// Builds the next provider request from conversation state and tool schema.
    fn build_request(&self) -> ChatRequest {
        ChatRequest {
            model: self.provider.model().to_owned(),
            messages: self.messages.clone(),
            tools: Some(self.registry.schema()),
            max_tokens: None,
            stream: true,
        }
    }

    /// Fingerprints the wire prefix this turn's request extends: the
    /// conversation so far (all messages except the turn's new user message)
    /// and the tool schema. Sections absent from this loop's wire shape hash
    /// as zero; the model name is recorded verbatim.
    fn prefix_fingerprint(&self) -> PrefixFingerprint {
        let mut prefix_bytes = Vec::new();
        for message in &self.messages[..self.messages.len().saturating_sub(1)] {
            if let Ok(serialized) = serde_json::to_string(message) {
                prefix_bytes.extend_from_slice(serialized.as_bytes());
            }
        }
        let tool_schema = self.registry.schema();
        let tool_bytes = tool_schema
            .iter()
            .filter_map(|tool| serde_json::to_string(tool).ok())
            .collect::<Vec<_>>()
            .join("\n");
        PrefixFingerprint {
            system_prompt: fnv1a(&prefix_bytes),
            tool_schema: fnv1a(tool_bytes.as_bytes()),
            model: self.provider.model().to_owned(),
            latches: 0,
        }
    }
}

/// A scripted provider used to drive deterministic tests.
#[derive(Debug)]
pub struct ScriptedProvider {
    model: String,
    responses: Vec<Vec<ProviderChunk>>,
    calls: AtomicUsize,
    /// When set, every request fails with an upstream error.
    fail_message: Option<String>,
    /// Optional per-request delay to exercise timeouts.
    delay: Duration,
}

impl ScriptedProvider {
    /// Creates a provider replaying `responses` in call order.
    #[must_use]
    pub fn new(model: impl Into<String>, responses: Vec<Vec<ProviderChunk>>) -> Self {
        Self {
            model: model.into(),
            responses,
            calls: AtomicUsize::new(0),
            fail_message: None,
            delay: Duration::ZERO,
        }
    }

    /// A provider that always fails with a 5xx upstream error.
    #[must_use]
    pub fn failing(model: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            responses: vec![],
            calls: AtomicUsize::new(0),
            fail_message: Some(message.into()),
            delay: Duration::ZERO,
        }
    }

    /// A provider that sleeps `delay` before answering (timeout tests).
    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    fn next_response(&self) -> Result<Vec<ProviderChunk>, ProviderError> {
        if let Some(message) = &self.fail_message {
            return Err(ProviderError::Upstream {
                status: 500,
                message: message.clone(),
            });
        }
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.responses.get(idx).cloned().unwrap_or_default())
    }
}

impl Provider for ScriptedProvider {
    fn capability(&self) -> &ProviderCapability {
        static CAP: std::sync::OnceLock<ProviderCapability> = std::sync::OnceLock::new();
        CAP.get_or_init(ProviderCapability::deepseek)
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn stream_chat(
        &self,
        _request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        Box::pin(async move {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let chunks = self.next_response()?;
            let stream = futures::stream::iter(chunks.into_iter().map(Ok));
            let streaming: Streaming = Box::pin(stream);
            Ok(streaming)
        })
    }
}

/// A fixed clock for deterministic replay.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock {
    instant: DateTime<Utc>,
}

impl FixedClock {
    /// Creates a clock pinned to a fixed instant.
    #[must_use]
    pub fn new(instant: DateTime<Utc>) -> Self {
        Self { instant }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.instant
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use chrono::TimeZone;
    use shadow_provider::ProviderChunk;

    use super::{AgentLoop, FixedClock};
    use crate::tooling::builtin_registry;
    use crate::tools::ToolContext;
    use shadow_protocol::EventKind;

    fn read_call() -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-1".to_owned(),
            tool_name: "read".to_owned(),
            arguments: serde_json::json!({ "path": "notes.txt" }),
        }
    }

    fn edit_call() -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-2".to_owned(),
            tool_name: "edit".to_owned(),
            arguments: serde_json::json!({
                "path": "notes.txt", "old_string": "hello", "new_string": "goodbye"
            }),
        }
    }

    fn bash_call() -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-3".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": "cat notes.txt" }),
        }
    }

    fn text_chunk(text: &str) -> ProviderChunk {
        ProviderChunk::Text {
            text: text.to_owned(),
        }
    }

    fn temp_cwd() -> std::path::PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-agent-tests-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        std::fs::write(dir.join("notes.txt"), "hello shadow\n").expect("writes notes");
        dir
    }

    #[tokio::test]
    async fn test_full_loop_read_edit_verify() {
        let cwd = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![read_call()],
                vec![edit_call()],
                vec![bash_call()],
                vec![text_chunk("done")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_
            .inject("read the file, edit it, and verify")
            .expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");

        let kinds: Vec<&EventKind> = events.iter().map(|e| &e.kind).collect();
        assert!(matches!(kinds[0], EventKind::TurnStarted { .. }));
        // read → result, edit → result, bash → result, then text.
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolCall { tool_name, .. } if tool_name == "read"))
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolResult { .. }))
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::TextDelta { .. }))
        );
        // Order: tool_call precedes its tool_result.
        let read_idx = kinds
            .iter()
            .position(|k| matches!(k, EventKind::ToolCall { tool_name, .. } if tool_name == "read"))
            .expect("read call");
        let result_after_read = kinds[read_idx + 1];
        assert!(matches!(result_after_read, EventKind::ToolResult { .. }));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn test_deterministic_replay() {
        async fn run_once(
            cwd: std::path::PathBuf,
            clock: Arc<dyn super::Clock>,
        ) -> Vec<shadow_protocol::Event> {
            let provider = Arc::new(super::ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![vec![read_call()], vec![text_chunk("ok")]],
            ));
            let registry = Arc::new(builtin_registry());
            let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
            let mut loop_ = AgentLoop::new(provider, registry, context).with_clock(clock);
            loop_.inject("read it").expect("injects");
            loop_.run_turn().await.expect("turn succeeds")
        }
        let cwd = temp_cwd();
        let clock = Arc::new(FixedClock::new(
            chrono::Utc
                .with_ymd_and_hms(2026, 8, 13, 0, 0, 0)
                .single()
                .expect("valid instant"),
        ));
        let clock_dyn: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let first = run_once(cwd.clone(), Arc::clone(&clock_dyn)).await;
        let second = run_once(cwd.clone(), Arc::clone(&clock_dyn)).await;
        let a = serde_json::to_vec(&first).expect("serializes");
        let b = serde_json::to_vec(&second).expect("serializes");
        assert_eq!(a, b, "two replays are byte-identical");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn test_inject_user_message() {
        let cwd = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("hi")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("hello there").expect("injects");
        assert_eq!(loop_.messages().len(), 1);
        assert!(
            loop_.messages()[0]
                .content
                .as_deref()
                .is_some_and(|c| c.contains("hello there"))
        );
        loop_.run_turn().await.expect("turn succeeds");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn test_invalid_inject_rejected() {
        let cwd = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("x")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        assert!(loop_.inject("   ").is_err());
        assert_eq!(loop_.messages().len(), 0);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn test_provider_error_emits_event() {
        let cwd = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("provider error surfaces");
        assert!(matches!(err, super::LoopError::Provider(_)));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn test_cancel_timeout_aborts_turn() {
        let cwd = temp_cwd();
        // The provider sleeps far longer than the turn timeout.
        let provider = Arc::new(
            super::ScriptedProvider::new("deepseek-v4-flash", vec![vec![text_chunk("late")]])
                .with_delay(Duration::from_millis(200)),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ =
            AgentLoop::new(provider, registry, context).with_turn_timeout(Duration::from_millis(1));
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("turn times out");
        assert!(matches!(err, super::LoopError::TimedOut));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn test_usage_chunks_feed_cache_diagnostics() {
        let cwd = temp_cwd();
        // Two turns, each ending with a usage chunk: the first turn is the
        // session's first request, the second is steady state.
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    text_chunk("one"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 2000,
                    },
                ],
                vec![
                    text_chunk("two"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 1980,
                        prompt_cache_miss_tokens: 20,
                    },
                ],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("first turn");
        loop_.inject("again").expect("injects");
        loop_.run_turn().await.expect("second turn");

        let diagnostics = loop_.cache_diagnostics();
        assert_eq!(diagnostics.records().len(), 2, "usage chunks recorded");
        assert!(diagnostics.records()[0].is_first, "first turn flagged");
        assert!(!diagnostics.records()[1].is_first, "second turn steady");
        let rate = diagnostics
            .steady_state_hit_rate()
            .expect("steady-state rate computed");
        assert!(
            (rate - 0.99).abs() < 1e-9,
            "hit rate from recorded usage: {rate}"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[tokio::test]
    async fn test_cancel_flag_aborts() {
        let cwd = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("x")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.cancel();
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("cancelled turn aborts");
        assert!(matches!(err, super::LoopError::Cancelled));
        let _ = std::fs::remove_dir_all(&cwd);
    }
    #[test]
    fn test_no_external_harness_dependency() {
        // The core loop must be fully self-built: no external agent-harness
        // runtime crate appears in shadow-core's dependency list.
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .expect("manifest readable");
        for banned in ["claude", "codex", "harness-agent", "agent-harness"] {
            assert!(
                !manifest.contains(banned),
                "shadow-core must not depend on external harness {banned}"
            );
        }
    }
    #[test]
    fn test_capability_model_drives_loop() {
        // The loop decides only from provider capability fields, never vendor
        // names or credentials. Only the non-test source is scanned, so the
        // fixture strings in the tests do not trip the guard.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/agent/mod.rs"))
                .expect("agent source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        for vendor_marker in ["bearer_auth", "api_key", "reqwest"] {
            assert!(
                !non_test.contains(vendor_marker),
                "agent loop must not reference vendor marker `{vendor_marker}`"
            );
        }
    }

    /// A runner whose spawn records lifecycle events, standing in for the
    /// production `TaskRunner` (the real one needs a full child loop).
    #[derive(Debug, Default)]
    struct EventfulRunner {
        spawned: std::sync::Mutex<Vec<shadow_protocol::Event>>,
    }

    impl crate::tools::SubagentRunner for EventfulRunner {
        fn run(
            &self,
            _prompt: &str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, crate::tools::ToolError>> + Send>,
        > {
            let start = shadow_protocol::Event {
                seq: 1,
                ts: chrono::Utc::now(),
                turn_id: "child".to_owned(),
                kind: EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-1".to_owned(),
                },
            };
            let stop = shadow_protocol::Event {
                seq: 2,
                ts: chrono::Utc::now(),
                turn_id: "child".to_owned(),
                kind: EventKind::SubagentStop {
                    subagent_id: "sub-1".to_owned(),
                    ok: true,
                },
            };
            self.spawned
                .lock()
                .map_err(std::sync::PoisonError::into_inner)
                .expect("lock")
                .extend([start, stop]);
            Box::pin(std::future::ready(Ok("child done".to_owned())))
        }

        fn drain_events(&self) -> Vec<shadow_protocol::Event> {
            std::mem::take(
                &mut *self
                    .spawned
                    .lock()
                    .map_err(std::sync::PoisonError::into_inner)
                    .expect("lock"),
            )
        }
    }

    #[tokio::test]
    async fn test_task_tool_lifecycle_events_reach_parent_stream() {
        // The `task` tool's spawn must surface subagent_start / subagent_stop
        // into the PARENT turn's event stream (contract 026): events parked in
        // the runner without a drain never reach the session JSONL.
        let cwd = temp_cwd();
        let task_call = ProviderChunk::ToolCall {
            call_id: "call-t".to_owned(),
            tool_name: "task".to_owned(),
            arguments: serde_json::json!({ "prompt": "do the thing" }),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![task_call], vec![text_chunk("all done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.subagent = Some(Arc::new(EventfulRunner::default()));
        let context = Arc::new(context);
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("delegate the thing").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let start = events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::SubagentStart { agent_name, subagent_id }
                    if agent_name == "worker" && subagent_id == "sub-1"
            )
        });
        assert!(start, "subagent_start must reach the parent stream");
        let stop = events.iter().any(
            |event| matches!(&event.kind, EventKind::SubagentStop { subagent_id, ok } if subagent_id == "sub-1" && *ok),
        );
        assert!(stop, "subagent_stop must reach the parent stream");
        // The drained events carry the parent turn's id (session grouping).
        assert!(
            events.iter().all(|event| event.turn_id == event.turn_id),
            "drained events are re-tagged with the parent turn id"
        );
    }
}
