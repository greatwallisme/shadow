//! Fan-out memory regression (2026-10-21 field report: ~2 GB RSS during a
//! three-child code review). A parent turn delegating to three children that
//! each stream tens of thousands of fragments must keep its peak resident
//! growth flat in the number of fragments: the parent retains no child
//! fragments, every agent loop folds its own fragments into whole blocks, and
//! the run logs are written on the producer side.
//!
//! Its own test binary on purpose: the measurement reads the PROCESS peak
//! RSS, so no other test may run alongside it.

#![cfg(target_os = "linux")]

use std::sync::Arc;

use shadow_core::agent::{AgentLoop, ScriptedProvider};
use shadow_core::subagent::{RunLogSink, SubagentRuntime, SubagentSpec, TaskRunner};
use shadow_core::toolkit::ToolContext;
use shadow_provider::ProviderChunk;

/// Fragments per streamed block, per child.
const FRAGMENTS: usize = 30_000;

/// The peak-RSS growth ceiling for the whole fan-out. Before the fix the
/// same scenario retained every fragment four-plus times (~180k events of
/// 336 inline bytes plus three heap strings each).
const PEAK_GROWTH_CEILING_BYTES: u64 = 48 * 1024 * 1024;

/// One `/proc/self/status` field in bytes.
fn status_bytes(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("status readable");
    status
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<u64>().ok())
        .map_or(0, |kib| kib * 1024)
}

/// One child's whole reply: a long reasoning block and a long answer, each
/// streamed as many small fragments.
fn child_reply() -> Vec<ProviderChunk> {
    let mut chunks: Vec<ProviderChunk> = (0..FRAGMENTS)
        .map(|i| ProviderChunk::Reasoning {
            text: format!("reasoning fragment {i} "),
        })
        .collect();
    chunks.extend((0..FRAGMENTS).map(|i| ProviderChunk::Text {
        text: format!("answer fragment {i} "),
    }));
    chunks.push(ProviderChunk::Usage {
        prompt_cache_hit_tokens: 0,
        prompt_cache_miss_tokens: 10,
        completion_tokens: 10,
    });
    chunks
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_three_child_fanout_peak_memory_is_flat_in_fragments() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = shadow_rollout::SessionStore::new(dir.path().join(".shadow"));
    let session = store
        .create("m", shadow_protocol::StartupProfile::Full)
        .expect("session creates");
    let parent = Arc::new(ScriptedProvider::new(
        "parent",
        vec![
            (0..3)
                .map(|i| ProviderChunk::ToolCall {
                    call_id: format!("call-{i}"),
                    tool_name: "task".to_owned(),
                    arguments: serde_json::json!({
                        "description": "review", "agent": "worker", "prompt": format!("part {i}")
                    }),
                })
                .collect(),
            vec![ProviderChunk::Text {
                text: "merged".to_owned(),
            }],
        ],
    ));
    let child = Arc::new(ScriptedProvider::new(
        "child",
        vec![child_reply(), child_reply(), child_reply()],
    ));
    let registry = Arc::new(shadow_core::builtin::builtin_registry());
    let context = ToolContext::new(dir.path().to_path_buf(), std::env::temp_dir());
    context.set_session_id(Some(session.clone()));
    let base = Arc::new(context);
    let runtime = SubagentRuntime::new(child, Arc::clone(&registry), Arc::clone(&base))
        .with_specs(vec![SubagentSpec::new("worker")])
        .with_run_log(RunLogSink::new(
            store.clone(),
            Arc::clone(base.session_id_cell()),
        ));
    let mut wired = (*base).clone();
    wired.set_subagent(Some(Arc::new(TaskRunner::new(Arc::new(runtime)))));
    let mut agent = AgentLoop::new(parent, registry, Arc::new(wired));
    // A live consumer like the TUI's: drains the bus for the whole turn.
    let mut bus = agent.subscribe();
    let consumer = tokio::spawn(async move {
        let mut frames = 0u64;
        loop {
            match bus.recv().await {
                Ok(_) => frames += 1,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => frames += skipped,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return frames,
            }
        }
    });
    agent.inject("review in three parts").expect("injects");
    let baseline = status_bytes("VmHWM:");
    let events = agent.run_turn().await.expect("fan-out turn completes");
    let peak = status_bytes("VmHWM:");
    let growth = peak.saturating_sub(baseline);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e.kind,
                shadow_protocol::EventKind::SubagentStop { ok: true, .. }
            ))
            .count(),
        3,
        "all three delegations complete"
    );
    assert!(
        growth <= PEAK_GROWTH_CEILING_BYTES,
        "peak RSS grew {} MiB over the fan-out (ceiling {} MiB)",
        growth / (1024 * 1024),
        PEAK_GROWTH_CEILING_BYTES / (1024 * 1024)
    );
    drop(agent);
    let frames = consumer.await.expect("consumer joins");
    // The live face is best-effort by design (the child-to-parent channel
    // drops when it backs up under load); completeness is the run log's job.
    assert!(frames > 0, "child fragments stream live");
    for child in events.iter().filter_map(|e| match &e.kind {
        shadow_protocol::EventKind::SubagentStop { subagent_id, .. } => Some(subagent_id.clone()),
        _ => None,
    }) {
        let log = shadow_rollout::read_run_log(&store.sessions_dir(), &session, &child)
            .expect("run log reads")
            .expect("run log exists");
        let text: usize = log
            .events
            .iter()
            .filter_map(|e| e.kind.streamed_text())
            .map(str::len)
            .sum();
        let expected: usize = (0..FRAGMENTS)
            .map(|i| format!("answer fragment {i} ").len())
            .sum();
        assert_eq!(text, expected, "the run log holds the child's whole answer");
    }
}
