//! Integration tests for the dual-track SDK (contract 022).

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde_json::json;
use shadow_core::agent::ScriptedProvider;
use shadow_core::tooling::builtin_registry;
use shadow_protocol::EventKind;
use shadow_provider::{Provider, ProviderChunk};
use shadow_sdk::{AgentHarness, default_suite, gated_context, handle_rpc};

/// Builds a harness replaying one turn of text plus a tool call, followed by
/// the model's reply to the tool result (a realistic multi-phase turn).
fn harness() -> AgentHarness {
    let turns = vec![
        vec![
            ProviderChunk::Text {
                text: "hello from embed".to_owned(),
            },
            ProviderChunk::ToolCall {
                call_id: "c1".to_owned(),
                tool_name: "read".to_owned(),
                arguments: json!({ "path": "missing-file.txt" }),
            },
        ],
        vec![ProviderChunk::Text {
            text: "done after tool".to_owned(),
        }],
    ];
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("sdk", turns));
    let registry = Arc::new(builtin_registry());
    let context = Arc::new(gated_context(std::env::temp_dir(), std::env::temp_dir()));
    AgentHarness::new(provider, registry, &context)
}

/// Runs an async handler to completion on a one-shot runtime.
fn run<F>(fut: F) -> F::Output
where
    F: std::future::Future,
{
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime builds")
        .block_on(fut)
}

#[tokio::test]
async fn test_agent_harness_embed() {
    let mut harness = harness();
    harness.inject("list the project").expect("injects");
    let events = harness.start().await.expect("turn runs");
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::TurnStarted { .. })),
        "typed stream begins with turn_started: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::TextDelta { .. })),
        "text deltas present"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, EventKind::ToolCall { .. })),
        "tool call present"
    );
}

#[tokio::test]
async fn test_sdk_control_plane() {
    let mut harness = harness();
    harness.inject("hi").expect("injects");
    harness.cancel();
    let events = harness
        .start()
        .await
        .expect("cancelled turn returns marker");
    assert_eq!(events.len(), 1, "interrupt marker event: {events:?}");
    assert!(
        matches!(&events[0].kind, EventKind::Error { kind, .. } if kind == "interrupted"),
        "stream contains an interrupt marker"
    );
    // The control plane exposes the cancelled state.
    assert!(harness.is_cancelled());
}

#[tokio::test]
async fn test_rpc_drives_session() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shadow-sdk-rpc-demo"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("rpc demo spawns");
    let mut stdin = child.stdin.take().expect("stdin pipe");
    let stdout = child.stdout.take().expect("stdout pipe");
    let mut reader = BufReader::new(stdout);

    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}"#).expect("writes");
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"agent.inject","params":{{"message":"hi"}}}}"#
    )
    .expect("writes");
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":3,"method":"agent.run"}}"#).expect("writes");
    stdin.flush().expect("flushes");

    let ping = read_line(&mut reader);
    let inject = read_line(&mut reader);
    let run = read_line(&mut reader);
    drop(stdin);

    let ping: serde_json::Value = serde_json::from_str(&ping).expect("json");
    assert_eq!(ping["result"]["ok"], true);
    let inject: serde_json::Value = serde_json::from_str(&inject).expect("json");
    assert_eq!(inject["result"]["ok"], true);
    let run: serde_json::Value = serde_json::from_str(&run).expect("json");
    assert_eq!(run["result"]["ok"], true);
    let events = run["result"]["events"].as_array();
    assert!(events.is_some(), "missing events in run response: {run}");
    let events = events.expect("asserted above");
    assert!(
        events.iter().any(|e| e["kind"]["type"] == "turn_started"),
        "event stream is consistent over the process boundary: {events:?}"
    );
    let _ = child.wait();
}

/// Reads one non-empty line from the child's stdout.
fn read_line(reader: &mut BufReader<std::process::ChildStdout>) -> String {
    let mut line = String::new();
    loop {
        let read = reader.read_line(&mut line).expect("reads");
        assert!(read > 0, "rpc child closed stdout unexpectedly");
        if !line.trim().is_empty() {
            return line;
        }
        line.clear();
    }
}

#[test]
fn test_invalid_rpc_rejected() {
    let mut harness = harness();
    // Malformed JSON yields an error response, never a crash.
    let response = run(handle_rpc(&mut harness, "{not json"));
    let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["error"]["code"], -32700);
    // The process stays alive: a second request is served normally.
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
    ));
    let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["result"]["ok"], true);
}

#[test]
fn test_conformance_suite_passes() {
    let mut harness = harness();
    let suite = default_suite();
    let report = suite.run(&mut harness, |h, line| run(handle_rpc(h, line)));
    assert!(report.all_passed, "all protocol cases pass: {report:?}");
    assert!(
        report.failures().is_empty(),
        "failures: {:?}",
        report.failures()
    );
}

#[test]
fn test_protocol_drift_rejected() {
    let mut harness = harness();
    let suite = default_suite();
    // A drifting implementation answers every request with a success result,
    // including the unknown-method / parse-error cases the spec requires to
    // reject. The suite must flag the drift as a failure.
    let report = suite.run(&mut harness, |_h, _line| {
        json!({ "jsonrpc": "2.0", "id": 1, "result": { "ok": true } }).to_string()
    });
    assert!(
        !report.all_passed,
        "a drifting implementation fails the suite (non-zero exit)"
    );
    assert!(
        report
            .failures()
            .iter()
            .any(|name| name.contains("rejected")),
        "the drift is attributed to the rejection cases: {:?}",
        report.failures()
    );
}

#[test]
fn test_sdk_harness_empty_registry_panic_names_empty_listing() {
    // PR-6/D5a: an empty embedder registry cannot compose the baseline's
    // tools section — the constructor panics (infallible signature, the
    // 034 frozen surface) and the panic message names the REAL failure
    // face (the empty tool listing), never the former marker-assertion
    // wording that pointed at a face which cannot fail on the bundled
    // asset.
    // The constructor panics before any filesystem use, so the fixture
    // needs no directory of its own — passing the shared temp dir (the
    // sibling tests' shape) leaves nothing behind to clean up.
    let context = Arc::new(gated_context(std::env::temp_dir(), std::env::temp_dir()));
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("empty", Vec::new()));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        AgentHarness::new(
            provider,
            Arc::new(shadow_core::tools::ToolRegistry::new()),
            &context,
        )
    }));
    let payload = result.expect_err("an empty registry must panic the assembly");
    let message = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .expect("string panic payload");
    assert!(
        message.contains("tool listing is empty"),
        "the panic names the empty listing: {message}"
    );
    assert!(
        message.contains("without tools"),
        "the panic names the embedder-side remedy: {message}"
    );
}
