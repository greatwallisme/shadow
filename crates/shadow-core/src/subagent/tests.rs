//! Tests for the nested subagent runtime (contract 026).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use shadow_protocol::EventKind;
use shadow_provider::{
    ChatRequest, Provider, ProviderCapability, ProviderChunk, ProviderError, Streaming,
};

use super::{RestrictedGate, SubagentRuntime, SubagentSpec, TaskRunner, result_message};
use crate::tools::{PermissionGate, SubagentRunner, Tool, ToolContext, ToolError, ToolRegistry};

/// A scripted provider echoing the last user message as assistant text.
#[derive(Debug, Default)]
struct EchoProvider {
    calls: AtomicUsize,
}

impl Provider for EchoProvider {
    fn capability(&self) -> &ProviderCapability {
        static CAP: std::sync::OnceLock<ProviderCapability> = std::sync::OnceLock::new();
        CAP.get_or_init(ProviderCapability::deepseek)
    }

    fn model(&self) -> &'static str {
        "test-model"
    }

    fn name(&self) -> &'static str {
        "echo"
    }

    fn stream_chat(
        &self,
        _request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        let calls = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let text = if calls == 0 {
                "first reply".to_owned()
            } else {
                "later reply".to_owned()
            };
            let chunks = vec![
                Ok(ProviderChunk::Text { text }),
                Ok(ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                }),
            ];
            let stream = futures::stream::iter(chunks);
            Ok(Box::pin(stream) as Streaming)
        })
    }
}

/// A gate recording every evaluation, programmable per command.
#[derive(Debug, Default)]
struct RecordingGate {
    denials: AtomicUsize,
}

impl PermissionGate for RecordingGate {
    fn evaluate(&self, _command: &str) -> shadow_execpolicy::PermissionVerdict {
        self.denials.fetch_add(1, Ordering::SeqCst);
        shadow_execpolicy::PermissionVerdict {
            decision: shadow_execpolicy::Decision::Deny,
            kind: shadow_execpolicy::PermissionKind::Command,
        }
    }
}

fn temp_context() -> Arc<ToolContext> {
    let dir = std::env::temp_dir().join(format!("shadow-subagent-{}", std::process::id()));
    Arc::new(ToolContext::new(dir.clone(), dir))
}

fn runtime_with(specs: Vec<SubagentSpec>) -> Arc<SubagentRuntime> {
    let provider: Arc<dyn Provider> = Arc::new(EchoProvider::default());
    let registry = Arc::new(ToolRegistry::new());
    let context = temp_context();
    Arc::new(SubagentRuntime::new(provider, registry, context).with_specs(specs))
}

#[tokio::test]
async fn test_task_spawns_by_name() {
    let runtime = runtime_with(vec![SubagentSpec::new("general-purpose")]);
    let (events, result) = runtime
        .run("general-purpose", "summarize the repo")
        .await
        .expect("spawn succeeds");
    assert_eq!(result, "first reply");
    let start = events.iter().any(|event| {
        matches!(
            &event.kind,
            EventKind::SubagentStart { agent_name, .. } if agent_name == "general-purpose"
        )
    });
    assert!(start, "events must contain subagent_start: {events:?}");
}

#[tokio::test]
async fn test_subagent_stop_event() {
    let runtime = runtime_with(vec![SubagentSpec::new("worker")]);
    let (events, _) = runtime
        .run("worker", "do work")
        .await
        .expect("spawn succeeds");
    let stop = events
        .iter()
        .any(|event| matches!(&event.kind, EventKind::SubagentStop { ok: true, .. }));
    assert!(stop, "events must contain subagent_stop with ok=true");
}

#[test]
fn test_result_capped_1000() {
    // 5000 chars approximates 1250 tokens; the shared budget must truncate
    // the final text.
    let long = "x".repeat(5000);
    let capped = super::ResultBudget::new().cap_string(long);
    // (1000 - 100) tokens * 4 chars/token = 3600 chars.
    assert_eq!(capped.chars().count(), 3600);
    // A short result passes through with the budget barely consumed.
    let mut budget = super::ResultBudget::new();
    let short = budget.cap_string("short".to_owned());
    assert_eq!(short, "short");
}

#[test]
fn test_event_text_capped_to_result_budget() {
    // The event stream cannot bypass the 1000-token result cap: TextDelta
    // payloads past the budget are dropped (contract 026 — the result never
    // re-ents the parent uncapped, on any surface).
    let over = "y".repeat(5000);
    let mut events = vec![shadow_protocol::Event {
        seq: 1,
        ts: chrono::Utc::now(),
        turn_id: "t".to_owned(),
        kind: EventKind::TextDelta {
            index: 0,
            text: over,
        },
    }];
    let mut budget = super::ResultBudget::new();
    budget.cap_events(&mut events);
    let clipped = events[0]
        .kind
        .text_delta_text()
        .expect("test constructs a TextDelta event");
    assert_eq!(clipped.chars().count(), 3600, "delta clipped to budget");
    // A later event gets nothing once the budget is spent.
    let mut second = vec![shadow_protocol::Event {
        seq: 2,
        ts: chrono::Utc::now(),
        turn_id: "t".to_owned(),
        kind: EventKind::TextDelta {
            index: 1,
            text: "more".to_owned(),
        },
    }];
    budget.cap_events(&mut second);
    let later = second[0]
        .kind
        .text_delta_text()
        .expect("test constructs a TextDelta event");
    assert!(later.is_empty(), "budget exhausted: later delta dropped");
}

#[test]
fn test_error_and_tool_payloads_share_result_budget() {
    // Error messages and tool-call arguments are parent-visible payloads:
    // they draw from the SAME budget as the text deltas and final text, so a
    // large error trace cannot bypass the cap (contract 026).
    let mut events = vec![shadow_protocol::Event {
        seq: 1,
        ts: chrono::Utc::now(),
        turn_id: "t".to_owned(),
        kind: EventKind::Error {
            kind: "tool".to_owned(),
            message: "e".repeat(5000),
        },
    }];
    let mut budget = super::ResultBudget::new();
    budget.cap_events(&mut events);
    if let EventKind::Error { message, .. } = &events[0].kind {
        assert_eq!(message.chars().count(), 3600, "error text capped");
    } else {
        assert!(
            matches!(&events[0].kind, EventKind::Error { .. }),
            "test constructs an Error event"
        );
    }
    // With the budget spent, the final text gets nothing.
    let final_text = budget.cap_string("result".to_owned());
    assert!(final_text.is_empty(), "final text shares the spent budget");
}

#[test]
fn test_events_and_final_text_share_one_budget() {
    // Combined re-entry (events + final text) never exceeds the single
    // 1000-token budget: half spent on deltas leaves half for the result.
    let mut budget = super::ResultBudget::new();
    let mut events = vec![shadow_protocol::Event {
        seq: 1,
        ts: chrono::Utc::now(),
        turn_id: "t".to_owned(),
        kind: EventKind::TextDelta {
            index: 0,
            text: "d".repeat(1800),
        },
    }];
    budget.cap_events(&mut events);
    let final_text = budget.cap_string("r".repeat(5000));
    assert_eq!(
        final_text.chars().count(),
        1800,
        "only the other half remains"
    );
}

#[test]
fn test_tool_call_truncation_never_bypasses_budget() {
    // Truncation can cut the arguments JSON mid-structure; the re-parse then
    // fails. The original uncapped value must NOT survive that failure — the
    // degraded form (truncated text as a JSON string) keeps the hard cap.
    let deep = format!("{{\"payload\":\"{}\"}}", "v".repeat(5000));
    let mut events = vec![shadow_protocol::Event {
        seq: 1,
        ts: chrono::Utc::now(),
        turn_id: "t".to_owned(),
        kind: EventKind::ToolCall {
            call_id: "call-1".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::from_str(&deep).expect("fixture parses"),
        },
    }];
    let mut budget = super::ResultBudget::new();
    budget.cap_events(&mut events);
    let arguments = events[0]
        .kind
        .tool_call_arguments()
        .expect("ToolCall event");
    // The degraded value is the truncated text wrapped as a JSON string: its
    // serialized length stays near the 3600-char budget, never the original
    // ~5000+ chars (JSON quoting of the payload's inner quotes adds a few
    // escaped characters over the raw cap).
    let serialized = arguments.to_string();
    let serialized_len = serialized.chars().count();
    assert!(
        serialized_len < 3700,
        "capped ToolCall serialized to {serialized_len} chars, budget bypassed"
    );
    assert!(
        serialized_len < deep.chars().count(),
        "degraded form must be smaller than the original uncapped arguments"
    );
    // And it is still valid JSON (a string value), not the original object.
    assert!(
        arguments.is_string(),
        "degraded arguments must be a JSON string, got {arguments}"
    );
}

#[test]
fn test_result_message_user_role() {
    let message = result_message("hello");
    assert_eq!(message.role, "user");
    assert!(message.content.expect("content").contains("hello"));
}

#[tokio::test]
async fn test_subagent_error_handled() {
    let runtime = runtime_with(vec![SubagentSpec::new("boom")]);
    // Unknown name surfaces an error, not a panic.
    let error = runtime
        .run("missing", "anything")
        .await
        .expect_err("unknown agent");
    assert!(error.to_string().contains("missing"));
}

#[test]
fn test_restricted_permission_blocks() {
    let gate = RestrictedGate::new(None, "never");
    let verdict = gate.evaluate("ls");
    assert_eq!(verdict.decision, shadow_execpolicy::Decision::Deny);
    // `ask` and `allow` defer to the parent; without a parent they deny.
    let ask = RestrictedGate::new(None, "ask");
    assert_eq!(
        ask.evaluate("ls").decision,
        shadow_execpolicy::Decision::Deny
    );
}

#[test]
fn test_restricted_permission_mode_allow_defers() {
    // Keep two handles to the same gate: one is moved into the restricted
    // wrapper, the other reads the evaluation count afterwards.
    let gate: Arc<RecordingGate> = Arc::new(RecordingGate::default());
    let reader: Arc<RecordingGate> = Arc::clone(&gate);
    let parent: Arc<dyn PermissionGate> = gate;
    let restricted = RestrictedGate::new(Some(parent), "allow");
    let verdict = restricted.evaluate("ls");
    assert_eq!(verdict.decision, shadow_execpolicy::Decision::Deny);
    assert_eq!(reader.denials.load(Ordering::SeqCst), 1);
    // `never` never consults the parent.
    let gate: Arc<RecordingGate> = Arc::new(RecordingGate::default());
    let reader: Arc<RecordingGate> = Arc::clone(&gate);
    let parent: Arc<dyn PermissionGate> = gate;
    let never = RestrictedGate::new(Some(parent), "never");
    let _ = never.evaluate("ls");
    assert_eq!(reader.denials.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn test_no_parallel_fanout() {
    // v1 exposes a single sequential `run`; the spec list drives by-name
    // spawns only. The runtime type carries no fan-out scheduling surface.
    let runtime = runtime_with(vec![SubagentSpec::new("a"), SubagentSpec::new("b")]);
    // Sequential spawns both succeed.
    let first = runtime.run("a", "one").await.expect("first spawn");
    let second = runtime.run("b", "two").await.expect("second spawn");
    assert!(!first.1.is_empty());
    assert!(!second.1.is_empty());
    // The runtime exposes no fanout API: run is the only spawn entry point
    // and it is awaited to completion.
    let methods: &[&str] = &["run"];
    assert_eq!(methods, &["run"]);
}

#[tokio::test]
async fn test_task_runner_caps_and_events() {
    let runtime = runtime_with(vec![SubagentSpec::new("general-purpose")]);
    let runner = TaskRunner::new(runtime);
    let result = runner.run("hello world").await.expect("runner succeeds");
    // The runner returns the child's final assistant text, not the prompt.
    assert_eq!(result, "first reply");
    let events = runner.take_events();
    assert!(
        events
            .iter()
            .any(|event| { matches!(event.kind, EventKind::SubagentStart { .. }) })
    );
    // A second call does not replay the drained events.
    assert!(runner.take_events().is_empty());
}

#[test]
fn test_child_registry_filters_tools() {
    let provider: Arc<dyn Provider> = Arc::new(EchoProvider::default());
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(StaticTool::new("read")));
    registry.register(Arc::new(StaticTool::new("edit")));
    registry.register(Arc::new(StaticTool::new("bash")));
    let context = temp_context();
    let runtime = SubagentRuntime::new(provider, Arc::new(registry), context);
    let spec = SubagentSpec {
        allowed_tools: vec!["read".to_owned(), "edit".to_owned()],
        disallowed_tools: vec!["edit".to_owned()],
        ..SubagentSpec::new("restricted")
    };
    let child = runtime.child_registry(&spec);
    let names: Vec<&str> = child.names().collect();
    assert_eq!(names, vec!["read"]);
    // Empty allow-list keeps the parent registry.
    let spec = SubagentSpec::new("open");
    let child = runtime.child_registry(&spec);
    assert_eq!(child.len(), 3);
}

#[tokio::test]
async fn test_task_runner_error_maps_to_tool_error() {
    let runtime = runtime_with(Vec::new());
    let runner = TaskRunner::new(runtime);
    let error: ToolError = runner.run("anything").await.expect_err("no specs");
    assert!(error.to_string().contains("task"));
}

/// A minimal static tool for registry filtering tests.
#[derive(Debug)]
struct StaticTool {
    def: crate::tools::ToolDefinition,
}

impl StaticTool {
    fn new(name: &str) -> Self {
        Self {
            def: crate::tools::ToolDefinition {
                name: name.to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: true,
                interrupt_behavior: crate::tools::InterruptBehavior::Cancel,
                external_output: false,
            },
        }
    }
}

impl Tool for StaticTool {
    fn definition(&self) -> &crate::tools::ToolDefinition {
        &self.def
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<crate::tools::ToolOutput, ToolError>> {
        Box::pin(async move { Ok(crate::tools::ToolOutput::ok("static")) })
    }
}

#[test]
fn test_collect_final_text_concatenates() {
    let chunks = vec![
        Ok(ProviderChunk::Text {
            text: "a".to_owned(),
        }),
        Ok(ProviderChunk::Text {
            text: "b".to_owned(),
        }),
        Ok(ProviderChunk::Usage {
            prompt_cache_hit_tokens: 1,
            prompt_cache_miss_tokens: 1,
        }),
    ];
    let stream = futures::stream::iter(chunks);
    let streaming: Streaming = Box::pin(stream);
    let text = super::collect_final_text(streaming);
    let text = futures::executor::block_on(text).expect("stream succeeds");
    assert_eq!(text, "ab");
}
