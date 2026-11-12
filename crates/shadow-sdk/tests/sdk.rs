//! Integration tests for the dual-track SDK (contract 022).

use std::io::{BufRead as _, BufReader, Write as _};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use serde_json::{Value, json};
use shadow_core::agent::ScriptedProvider;
use shadow_core::builtin::builtin_registry;
use shadow_protocol::EventKind;
use shadow_provider::{Provider, ProviderChunk};
use shadow_sdk::{AgentHarness, RpcClient, default_suite, gated_context, handle_rpc, serve};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _};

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
        // The manual compact face builds the production provider-backed
        // compactor (contract 027 revision), so `agent.compact` consumes a
        // real summary request — an exhausted queue would fail the round.
        vec![ProviderChunk::Text {
            text: "scripted harness summary".to_owned(),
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

// REQ-SHADOW-056: the embedder's baseline face.

#[test]
fn test_sdk_custom_baseline_replaces_default() {
    let mut harness = harness();
    let warnings = harness
        .with_custom_baseline("# Embedder baseline\n\n{{TOOLS}}\n\nStay terse.\n")
        .expect("baseline accepted");
    assert!(
        warnings.is_empty(),
        "a marker-complete baseline needs no repair: {warnings:?}"
    );
    let prompt = harness.system_prompt().expect("a prompt is frozen");
    assert!(
        prompt.starts_with("# Embedder baseline"),
        "the embedder text leads the prefix: {prompt}"
    );
    assert!(
        prompt.contains("- read:"),
        "the listing expands against this harness's registry: {prompt}"
    );
}

#[test]
fn test_sdk_custom_baseline_rejects_empty_text() {
    // Contract 158 forbids an empty system prompt; accepting one silently
    // would hand the embedder an identity-less session.
    let mut harness = harness();
    let error = harness
        .with_custom_baseline("")
        .expect_err("empty rejected");
    assert!(
        error.to_string().contains("must not be empty"),
        "the error explains the refusal: {error}"
    );
}

#[test]
fn test_sdk_custom_baseline_normalizes_placeholders() {
    // The repairs are the SAME normalizer the CLI runs, so an embedder and a
    // CLI session with the same baseline behave identically.
    let mut harness = harness();
    let warnings = harness
        .with_custom_baseline("# Embedder baseline\n\nNo tools marker here.\n")
        .expect("baseline accepted");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("{{TOOLS}}"),
        "the repair names the marker: {}",
        warnings[0]
    );
    let prompt = harness.system_prompt().expect("a prompt is frozen");
    assert!(
        prompt.contains("- read:"),
        "the appended tools section carries the listing: {prompt}"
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

    let ping = read_child_line(&mut reader);
    let inject = read_child_line(&mut reader);
    let run_line = read_child_line(&mut reader);
    drop(stdin);

    let ping: Value = serde_json::from_str(&ping).expect("json");
    assert_eq!(ping["result"]["ok"], true);
    let inject: Value = serde_json::from_str(&inject).expect("json");
    assert_eq!(inject["result"]["ok"], true);
    let run_value: Value = serde_json::from_str(&run_line).expect("json");
    assert_eq!(run_value["result"]["ok"], true);
    let events = run_value["result"]["events"].as_array();
    assert!(
        events.is_some(),
        "missing events in run response: {run_value}"
    );
    let events = events.expect("asserted above");
    assert!(
        events.iter().any(|e| e["kind"]["type"] == "turn_started"),
        "event stream is consistent over the process boundary: {events:?}"
    );
    let _ = child.wait();
}

/// Writes the whole frame sequence into the child, closes its stdin (EOF),
/// and reads EVERY response line to EOF. The transcript is the face's FULL
/// answer sequence in request order — the only shape that makes the
/// notification-silence assertion real (review F-1, batch 4b: read-by-frame
/// guessing let a skipped read shift every later response and made an
/// extra notification response invisible in the unread tail).
fn drive_transcript(child: &mut std::process::Child, frames: &[&str]) -> Vec<Value> {
    use std::io::Write as _;
    let mut stdin = child.stdin.take().expect("stdin pipe");
    for frame in frames {
        writeln!(stdin, "{frame}").expect("writes");
    }
    stdin.flush().expect("flushes");
    drop(stdin);
    let stdout = child.stdout.take().expect("stdout pipe");
    let mut reader = BufReader::new(stdout);
    let mut transcript = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("reads");
        if read == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        transcript.push(serde_json::from_str(&line).expect("response is json"));
    }
    transcript
}

/// Review N-9 (batch 4b, user decision b): the `serve` mixed-dispatch face
/// gets REAL cross-process coverage — the demo binary runs BOTH dispatch
/// faces as separate processes, receives IDENTICAL frame sequences, and the
/// two FULL response sequences must coincide (SD-6: `serve` is the same
/// wire contract as `shadow rpc`; a divergence in error codes, pinned
/// texts, or notification silence turns this red — the count comparison is
/// what makes silence observable).
#[tokio::test]
async fn test_serve_cross_process_matches_handle_rpc() {
    let frames = [
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"agent.inject","params":{"message":"hi"}}"#,
        // RpcOnly on both faces: the pinned -32000 rejection.
        r#"{"jsonrpc":"2.0","id":3,"method":"mcp.servers"}"#,
        // Malformed line: the parse error face (answered with id null —
        // this frame carries NO "id" text, which is exactly why the reads
        // must not be driven by frame shape).
        r"{not json",
        // Unknown method: the reference-face pinned -32000 (a Shared
        // vocabulary miss, not the generic -32601).
        r#"{"jsonrpc":"2.0","id":4,"method":"agent.unknown"}"#,
        // A notification: NO response on either face (SD-4).
        r#"{"jsonrpc":"2.0","method":"agent.reset","params":{}}"#,
        // The probe frame whose response proves the notification was silent.
        r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#,
    ];
    let mut children: Vec<std::process::Child> = Vec::new();
    for args in [vec![], vec!["--serve"]] {
        let child = Command::new(env!("CARGO_BIN_EXE_shadow-sdk-rpc-demo"))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("rpc demo spawns");
        children.push(child);
    }
    let transcripts: Vec<Vec<Value>> = children
        .iter_mut()
        .map(|child| drive_transcript(child, &frames))
        .collect();
    for mut child in children.drain(..) {
        let _ = child.wait();
    }
    assert_eq!(
        transcripts[0], transcripts[1],
        "serve and handle_rpc must answer identical frames identically across \
         the process boundary"
    );
    let handle = &transcripts[0];
    // SIX responses — the notification is silent on both faces. A face that
    // answered it would push this to seven (or shift ids), turning the
    // transcript equality (and this count) red.
    assert_eq!(handle.len(), 6, "six responses; the notification is silent");
    assert_eq!(handle[0]["result"]["ok"], true, "ping");
    assert_eq!(handle[1]["result"]["ok"], true, "inject");
    assert_eq!(handle[2]["error"]["code"], -32000, "mcp.servers is RpcOnly");
    assert_eq!(handle[3]["error"]["code"], -32700, "malformed line");
    assert_eq!(
        handle[3]["id"],
        serde_json::Value::Null,
        "the parse error carries no id (the malformed frame had none)"
    );
    // The reference-face discipline: an unknown method is a Shared-vocabulary
    // miss, rejected with the pinned -32000 (not the generic -32601).
    assert_eq!(handle[4]["error"]["code"], -32000, "unknown method");
    assert_eq!(handle[4]["id"], 4, "responses stay in request order");
    assert_eq!(handle[5]["id"], 5, "the probe ping closes the transcript");
    assert_eq!(handle[5]["result"]["ok"], true, "probe ping answered");
}

/// Reads one non-empty line from the child's stdout.
fn read_child_line(reader: &mut BufReader<std::process::ChildStdout>) -> String {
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
    let response = run(handle_rpc(&mut harness, "{not json")).expect("answers");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["error"]["code"], -32700);
    // The process stays alive: a second request is served normally.
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
    ))
    .expect("answers");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["result"]["ok"], true);
}

#[test]
fn test_handle_rpc_notification_not_answered() {
    // SD-4: a notification (no `id`) is processed but NEVER answered.
    let mut harness = harness();
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","method":"agent.cancel"}"#,
    ));
    assert!(response.is_none(), "a notification gets no response line");
    // The method still took effect: the next run is pre-cancelled.
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
    ))
    .expect("requests are answered");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["result"]["ok"], true);
    assert_eq!(
        value["result"]["events"][0]["kind"]["type"], "error",
        "the notification's cancel took effect: {value}"
    );
}

#[test]
fn test_handle_rpc_batch_queued_serial() {
    // SD-1: a top-level array is a batch — elements run serially and the
    // reply is one element-level response array; notifications inside emit
    // no entry and an all-notification batch is not answered at all.
    let mut harness = harness();
    let response = run(handle_rpc(
        &mut harness,
        r#"[{"jsonrpc":"2.0","id":10,"method":"ping"},{"jsonrpc":"2.0","method":"agent.cancel"},{"jsonrpc":"2.0","id":11,"method":"nope"}]"#,
    ))
    .expect("a batch with requests is answered");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    let elements = value.as_array().expect("the reply is a batch array");
    assert_eq!(elements.len(), 2, "the notification emits no entry");
    assert_eq!(elements[0]["id"], 10);
    assert_eq!(elements[0]["result"]["ok"], true);
    assert_eq!(elements[1]["id"], 11);
    assert_eq!(elements[1]["error"]["code"], -32000);
    // The serial effect: the batch's cancel notification landed — the next
    // run is pre-cancelled.
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":12,"method":"agent.run"}"#,
    ))
    .expect("answers");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(
        value["result"]["events"][0]["kind"]["kind"], "interrupted",
        "the batch took effect in arrival order: {value}"
    );

    // An all-notification batch is not answered (JSON-RPC 2.0).
    let response = run(handle_rpc(
        &mut harness,
        r#"[{"jsonrpc":"2.0","method":"agent.reset"},{"jsonrpc":"2.0","method":"ping"}]"#,
    ));
    assert!(
        response.is_none(),
        "an all-notification batch gets no reply"
    );
}

#[tokio::test]
async fn test_handle_rpc_compact_returns_events() {
    // SD-1: `agent.compact` joins the Shared vocabulary face — a manual
    // compaction round over the resolved window, provider-free.
    let mut harness = harness();
    harness.inject("seed the conversation").expect("injects");
    let response = handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":5,"method":"agent.compact"}"#,
    )
    .await
    .expect("answers");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["result"]["ok"], true);
    assert!(
        value["result"]["events"].is_array(),
        "the compaction round returns its events: {value}"
    );
}

#[test]
fn test_handle_rpc_inject_after_cancel_pinned_text() {
    // SD-5: the wire text is EXACTLY the protocol's pinned constant — the
    // `harness error:` library Display prefix never reaches the wire.
    let mut harness = harness();
    run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":1,"method":"agent.cancel"}"#,
    ))
    .expect("cancel answers");
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":2,"method":"agent.inject","params":{"message":"after"}}"#,
    ))
    .expect("answers");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["error"]["code"], -32000);
    assert_eq!(
        value["error"]["message"],
        shadow_protocol::rpc::ERR_INJECT_AFTER_CANCEL,
        "the pinned text travels bare, both transports identical"
    );
}

#[test]
fn test_rpc_method_table_matches_vocabulary() {
    // SD-1 guard: the reference face implements EXACTLY the Shared vocabulary
    // face — RpcOnly methods reject by design, unknown names reject as
    // unknown, and nothing else answers.
    for method in shadow_protocol::rpc::RPC_METHODS {
        let mut harness = harness();
        // `agent.inject` validates its payload, so the probe carries a real
        // message; every other Shared method takes empty params.
        let params = if method.name == "agent.inject" {
            r#","params":{"message":"probe"}"#
        } else {
            ""
        };
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"{}"{params}}}"#,
            method.name
        );
        let response = run(handle_rpc(&mut harness, &line)).expect("requests are answered");
        let value: Value = serde_json::from_str(&response).expect("response is JSON");
        match method.face {
            shadow_protocol::rpc::RpcMethodFace::Shared => {
                assert!(
                    value.get("result").is_some(),
                    "{} (Shared) answers with a result: {response}",
                    method.name
                );
            }
            shadow_protocol::rpc::RpcMethodFace::RpcOnly => {
                let message = value["error"]["message"].as_str().expect("message");
                assert_eq!(value["error"]["code"], -32000);
                assert!(
                    message.starts_with("unsupported on this transport:"),
                    "{} (RpcOnly) rejects by design: {response}",
                    method.name
                );
            }
        }
    }
    // A name outside the vocabulary is unknown, not unsupported.
    let mut harness = harness();
    let response = run(handle_rpc(
        &mut harness,
        r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#,
    ))
    .expect("answers");
    assert!(
        response.contains("unknown method: nope"),
        "out-of-vocabulary names reject as unknown: {response}"
    );
}

#[tokio::test]
async fn test_serve_precancelled_run_returns_interrupt_marker() {
    // SD-6: the serve face carries the cancel semantics — a cancel line
    // through the immediate arm sets the shared flag; the NEXT run returns
    // the interrupt marker as a REAL Event (SD-3 shape).
    let (mut client_write, mut client_read, _capture) = serve_setup(false);
    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":1,"method":"agent.cancel"}"#,
    )
    .await;
    let response = read_serve_line(&mut client_read).await;
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(
        value["result"]["ok"], true,
        "the immediate arm answers: {response}"
    );

    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
    )
    .await;
    let response = read_serve_line(&mut client_read).await;
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    assert_eq!(value["result"]["ok"], true);
    let marker = &value["result"]["events"][0];
    assert_eq!(marker["seq"], 1, "synthetic envelope seq: {value}");
    assert_eq!(marker["turn_id"], "interrupt");
    assert!(marker["ts"].is_string(), "a real Event carries ts: {value}");
    assert_eq!(marker["kind"]["type"], "error");
    assert_eq!(marker["kind"]["kind"], "interrupted");
}

#[tokio::test]
async fn test_serve_immediate_cancel_during_run() {
    // SD-6: `agent.cancel` lands WHILE the run holds the harness mutex — the
    // reader-side immediate arm cancels through the loop's CancelHandle, the
    // run returns {"ok":false,"interrupted":true} promptly, and the parked
    // question declines through the cancel race. The `agent.question`
    // notification frame rides the same sink as the responses.
    let (mut client_write, mut client_read, capture) = serve_setup(true);
    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":"pick"}}"#,
    )
    .await;
    let response = read_serve_line(&mut client_read).await;
    assert!(response.contains("\"ok\":true"), "inject seeds: {response}");

    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
    )
    .await;
    wait_for_question_notification(&capture).await;

    // The cancel must not queue behind the run: it is handled inline.
    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":3,"method":"agent.cancel"}"#,
    )
    .await;
    let completed = tokio::time::timeout(Duration::from_secs(5), async {
        let mut saw_interrupt = false;
        let mut saw_cancel_reply = false;
        loop {
            let line = read_serve_line(&mut client_read).await;
            if line.contains(r#""id":2"#) {
                let value: Value = serde_json::from_str(&line).expect("json");
                assert_eq!(
                    value["result"]["interrupted"], true,
                    "the run was interrupted in flight: {line}"
                );
                saw_interrupt = true;
            }
            if line.contains(r#""id":3"#) {
                let value: Value = serde_json::from_str(&line).expect("json");
                assert_eq!(value["result"]["ok"], true, "cancel answers: {line}");
                saw_cancel_reply = true;
            }
            if saw_interrupt && saw_cancel_reply {
                return;
            }
        }
    })
    .await;
    assert!(
        completed.is_ok(),
        "the run+cancel pair never completed in time"
    );
}

/// The serialized outbound capture shared by the serve fixtures: every
/// outbound line lands here AND on the wire lane through ONE sink (the
/// 2026-09-28 review F-6 retired the shadowed two-sink fixture whose
/// `agent.question` frames never reached the wire), and `notify` wakes the
/// wait helper event-driven (F-20) instead of a 5 ms poll.
struct Capture {
    lines: Mutex<Vec<String>>,
    notify: tokio::sync::Notify,
}

/// A serve session over an in-memory duplex: returns the client write half,
/// a buffered client read half and the capture every outbound line lands in
/// (responses AND, with the question gate wired, the `agent.question`
/// notification frame — one serialized lane, contract 189).
fn serve_setup(
    with_question: bool,
) -> (
    tokio::io::WriteHalf<tokio::io::DuplexStream>,
    tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    Arc<Capture>,
) {
    let written = Arc::new(Capture {
        lines: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (server_read, mut server_write) = tokio::io::split(server_io);
    let (client_read_half, client_write) = tokio::io::split(client_io);
    // The outbound lane pump: the sink closure is sync (the gate callbacks
    // and the response path share it, CLI-同构), so lines ride an unbounded
    // channel to the async write half — the SAME serialized-lane shape the
    // rpc transport owns.
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = line_rx.recv().await {
            let framed = format!("{line}\n");
            if server_write.write_all(framed.as_bytes()).await.is_err() {
                return;
            }
            if server_write.flush().await.is_err() {
                return;
            }
        }
    });
    let lane: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| {
        let _unused = line_tx.send(line.to_owned());
    });
    // ONE sink, built BEFORE the gate so the gate callback and serve's
    // response path share it: capture, notify, and forward onto the wire
    // lane (the F-6 fixture fix — the shadowed two-sink shape never put
    // question frames on the wire).
    let sink: Arc<dyn Fn(&str) + Send + Sync> = {
        let written = Arc::clone(&written);
        let lane = Arc::clone(&lane);
        Arc::new(move |line: &str| {
            written
                .lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_owned());
            written.notify.notify_one();
            lane(line);
        })
    };
    let harness = if with_question {
        parking_question_harness(&sink)
    } else {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("sdk", Vec::new()));
        let context = Arc::new(gated_context(std::env::temp_dir(), std::env::temp_dir()));
        Arc::new(tokio::sync::Mutex::new(AgentHarness::new(
            provider,
            Arc::new(builtin_registry()),
            &context,
        )))
    };
    tokio::spawn(serve(harness, tokio::io::BufReader::new(server_read), sink));
    (
        client_write,
        tokio::io::BufReader::new(client_read_half),
        written,
    )
}

/// The ask-gated harness the park fixtures share (the `serve_setup` fixture
/// and the reader-error test): one scripted turn that parks on
/// `AskUserQuestion`, with the park emitting the `agent.question` frame
/// through `sink` — the ONE serialized lane the contract 189 fixtures pin.
fn parking_question_harness(
    sink: &Arc<dyn Fn(&str) + Send + Sync>,
) -> Arc<tokio::sync::Mutex<AgentHarness>> {
    let gate = Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new({
        let sink = Arc::clone(sink);
        move |payload, call_id| {
            let params = json!({ "call_id": call_id, "questions": payload.questions });
            sink(&shadow_protocol::rpc::notification_envelope(
                "agent.question",
                &params,
            ));
        }
    })));
    let turns = vec![
        vec![ProviderChunk::ToolCall {
            call_id: "call-q".to_owned(),
            tool_name: "AskUserQuestion".to_owned(),
            arguments: json!({
                "questions": [{
                    "question": "Which layout?",
                    "header": "layout",
                    "options": [
                        { "label": "sidebar", "description": "left list" },
                        { "label": "tabs", "description": "top tabs" }
                    ]
                }]
            }),
        }],
        vec![ProviderChunk::Text {
            text: "done".to_owned(),
        }],
    ];
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("sdk-ask", turns));
    let context = Arc::new(
        gated_context(std::env::temp_dir(), std::env::temp_dir())
            .with_question(Arc::clone(&gate) as Arc<dyn shadow_core::toolkit::QuestionGate>),
    );
    Arc::new(tokio::sync::Mutex::new(AgentHarness::new(
        provider,
        Arc::new(builtin_registry()),
        &context,
    )))
}

async fn write_line<W>(writer: &mut W, line: &str)
where
    W: AsyncWrite + Unpin,
{
    writer
        .write_all(format!("{line}\n").as_bytes())
        .await
        .expect("client writes");
    writer.flush().await.expect("client flushes");
}

async fn read_serve_line<R>(reader: &mut R) -> String
where
    R: AsyncBufRead + Unpin,
{
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("a response line arrives in time")
        .expect("the serve stream stays open");
    assert!(
        !line.trim().is_empty(),
        "a non-empty response line: {line:?}"
    );
    line
}

/// Waits until the `agent.question` notification frame lands in the capture
/// (the parked turn signals through the shared sink). Event-driven via the
/// sink's `Notify` — the stored-permit semantics make the check-then-wait
/// loop race-free without any polling sleep (2026-09-28 review F-20).
async fn wait_for_question_notification(capture: &Capture) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let hit = capture
                .lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|line| line.contains("agent.question"));
            if hit {
                return;
            }
            capture.notify.notified().await;
        }
    })
    .await
    .expect("the parked question emitted its notification frame");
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
    // A drifting implementation answers every request with a bare success
    // result — including the unknown-method / parse-error cases the spec
    // requires to reject AND the pinned `ok` values (SD-2). The suite must
    // flag the drift as a failure.
    let report = suite.run(&mut harness, |_h, _line| {
        Some(json!({ "jsonrpc": "2.0", "id": null, "result": {} }).to_string())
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
fn test_conformance_rejects_field_drift() {
    // SD-2: the ok/jsonrpc assertions catch drift the old suite ignored —
    // even `ping` answering `{"result":{}}` (result present, ok missing) is
    // now a named failure.
    let suite = default_suite();
    let report = suite.run_with(
        |_line| Some(json!({ "jsonrpc": "2.0", "id": null, "result": {} }).to_string()),
        |face| face != Some("rpc"),
    );
    assert!(
        report.failures().contains(&"ping"),
        "a bare success no longer passes the ok pin: {:?}",
        report.failures()
    );
    // A wrong protocol version is caught on every envelope.
    let report = suite.run_with(
        |_line| Some(json!({ "jsonrpc": "1.0", "id": null, "result": { "ok": true } }).to_string()),
        |face| face != Some("rpc"),
    );
    assert!(
        report.failures().contains(&"ping"),
        "a wrong jsonrpc version fails: {:?}",
        report.failures()
    );
}

#[test]
fn test_conformance_silent_case_passes() {
    // SD-4 guard: a compliant handler (notifications unanswered) passes the
    // `silent` case; one that answers notifications fails it.
    let suite = default_suite();
    let compliant = suite.run_with(|_line| None, |face| face != Some("rpc"));
    let silent = "notification-not-answered";
    assert!(
        compliant
            .cases
            .iter()
            .filter(|case| case.name == silent)
            .all(|case| case.passed),
        "silence passes the silent case: {compliant:?}"
    );
    let chatty = suite.run_with(
        |_line| Some(json!({ "jsonrpc": "2.0", "id": null, "result": {} }).to_string()),
        |face| face != Some("rpc"),
    );
    assert!(
        chatty
            .cases
            .iter()
            .filter(|case| case.name == silent)
            .any(|case| !case.passed),
        "answering a notification fails the silent case: {chatty:?}"
    );
    // The skipped transport-rpc cases are reported, never silent.
    assert!(
        !compliant.skipped.is_empty(),
        "rpc-only skips are reported: {:?}",
        compliant.skipped
    );
}

#[tokio::test]
async fn test_rpc_client_correlates_ids_and_routes_notifications() {
    // SD-11: the official client correlates replies BY ID (even when the
    // server answers out of order), routes no-`id` frames to the
    // notification channel, and surfaces error envelopes as typed errors.
    // EVERY await is bounded — a stall under full-suite load is a RED test,
    // never a hung one (the load-flake discipline).
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (mut server_read, mut server_write) = tokio::io::split(server_io);
    let mut client = RpcClient::over(client_write, client_read, None);

    // A scripted server: on the batch line it emits a notification first,
    // then answers the two elements OUT OF ORDER (id 2 before id 1).
    let server = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(&mut server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.starts_with('[') {
                let notification = r#"{"jsonrpc":"2.0","method":"agent.debug","params":{"category":"cache_usage","message":"n"}}"#;
                server_write
                    .write_all(format!("{notification}\n").as_bytes())
                    .await
                    .expect("writes");
                let reply2 = r#"{"jsonrpc":"2.0","id":2,"result":{"ok":true,"second":true}}"#;
                server_write
                    .write_all(format!("{reply2}\n").as_bytes())
                    .await
                    .expect("writes");
                let reply1 = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true,"first":true}}"#;
                server_write
                    .write_all(format!("{reply1}\n").as_bytes())
                    .await
                    .expect("writes");
                server_write.flush().await.expect("flushes");
            } else if line.contains("nope") {
                let reply = r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"unknown method: nope"}}"#;
                server_write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .expect("writes");
                server_write.flush().await.expect("flushes");
            }
        }
    });

    // Pipelined batch: replies crossed on the wire, correlation restores
    // request order.
    let responses = tokio::time::timeout(
        Duration::from_secs(5),
        client.request_batch(&[("ping", json!({})), ("ping", json!({}))]),
    )
    .await
    .expect("batch answers in time")
    .expect("batch answers");
    // Element-wise results in request order (F-21 shape): each element is
    // its own Result, and crossed wire replies still correlate.
    let first = responses[0].as_ref().expect("element 1 answered");
    let second = responses[1].as_ref().expect("element 2 answered");
    assert_eq!(first["first"], true, "id 1 correlated: {responses:?}");
    assert_eq!(second["second"], true, "id 2 correlated: {responses:?}");

    // The notification frame rode its own channel, not a reply slot.
    let notification = tokio::time::timeout(Duration::from_secs(5), client.notifications().recv())
        .await
        .expect("the notification arrives in time")
        .expect("channel open");
    assert_eq!(notification["method"], "agent.debug");

    // An error envelope surfaces as a typed server error.
    let error = tokio::time::timeout(Duration::from_secs(5), client.request("nope", json!({})))
        .await
        .expect("the nope reply arrives in time")
        .expect_err("an unknown method answers an error envelope");
    assert!(
        matches!(
            &error,
            shadow_sdk::RpcClientError::Server { code: -32000, message }
                if message.contains("unknown method")
        ),
        "expected a typed server error, got {error:?}"
    );

    // EOF close (the `close` face): dropping the stdin half propagates EOF
    // to the server, which exits; the client then reaps its reader task.
    tokio::time::timeout(Duration::from_secs(5), client.close())
        .await
        .expect("close finishes in time")
        .expect("closes cleanly");
    let reaped = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert!(reaped.is_ok(), "the scripted server task is reaped in time");
}

#[tokio::test]
async fn test_rpc_client_batch_keeps_received_siblings_when_stream_closes() {
    // The close path carries the same no-first-error-abort shape as the
    // error-envelope path: elements answered before the server vanished keep
    // their results; only the never-answered elements ride `Closed`.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (mut server_read, mut server_write) = tokio::io::split(server_io);
    let mut client = RpcClient::over(client_write, client_read, None);
    let server = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(&mut server_read).lines();
        if let Ok(Some(line)) = lines.next_line().await {
            assert!(line.starts_with('['), "a batch line arrives: {line}");
            let reply1 = r#"{"jsonrpc":"2.0","id":1,"result":{"first":true}}"#;
            server_write
                .write_all(format!("{reply1}\n").as_bytes())
                .await
                .expect("writes");
            let reply2 = r#"{"jsonrpc":"2.0","id":2,"result":{"second":true}}"#;
            server_write
                .write_all(format!("{reply2}\n").as_bytes())
                .await
                .expect("writes");
            server_write.flush().await.expect("flushes");
        }
        // The server vanishes before element 3 is ever answered: dropping
        // the halves is what closes the client's read side.
    });
    let responses = tokio::time::timeout(
        Duration::from_secs(5),
        client.request_batch(&[
            ("ping", json!({})),
            ("ping", json!({})),
            ("ping", json!({})),
        ]),
    )
    .await
    .expect("the batch resolves in time")
    .expect("the element list returns");
    assert_eq!(responses.len(), 3);
    assert_eq!(
        responses[0].as_ref().expect("sibling 1 kept")["first"],
        true,
        "received siblings stay: {responses:?}"
    );
    assert_eq!(
        responses[1].as_ref().expect("sibling 2 kept")["second"],
        true
    );
    assert!(
        matches!(responses[2], Err(shadow_sdk::RpcClientError::Closed)),
        "only the unanswered element rides Closed: {responses:?}"
    );
    // Teardown discipline: drop the client BEFORE awaiting the server task
    // (the duplex peer's next_line waits on this half's EOF).
    drop(client);
    let reaped = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert!(reaped.is_ok(), "the scripted server task is reaped in time");
}

#[tokio::test]
async fn test_rpc_client_correlates_float_normalized_ids() {
    // A server that normalizes numeric ids to FLOATS (1 -> 1.0 — legal
    // JSON-RPC, common in dynamic-language servers) must not hang the
    // request: integral floats correlate, exactly like the string fallback.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (mut server_read, mut server_write) = tokio::io::split(server_io);
    let mut client = RpcClient::over(client_write, client_read, None);
    let server = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(&mut server_read).lines();
        while let Ok(Some(_)) = lines.next_line().await {
            let reply = r#"{"jsonrpc":"2.0","id":1.0,"result":{"ok":true}}"#;
            server_write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .expect("writes");
            server_write.flush().await.expect("flushes");
        }
    });
    let reply = tokio::time::timeout(Duration::from_secs(5), client.request("ping", json!({})))
        .await
        .expect("the float-id reply arrives in time")
        .expect("the float-normalized id correlates");
    assert_eq!(reply["ok"], true);
    drop(client);
    let reaped = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert!(reaped.is_ok(), "the scripted server task is reaped in time");
}

#[tokio::test]
async fn test_rpc_client_unmatched_id_frame_stays_observable() {
    // A frame whose id correlates to nothing (a server->client REQUEST is
    // legal JSON-RPC, though protocol.md servers never send one) must not be
    // silently dropped: it rides the notification channel.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (mut server_read, mut server_write) = tokio::io::split(server_io);
    let mut client = RpcClient::over(client_write, client_read, None);
    let server = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(&mut server_read).lines();
        if let Ok(Some(_)) = lines.next_line().await {
            let unmatched = r#"{"jsonrpc":"2.0","id":999,"method":"agent.cancel","params":{}}"#;
            server_write
                .write_all(format!("{unmatched}\n").as_bytes())
                .await
                .expect("writes");
            let reply = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
            server_write
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .expect("writes");
            server_write.flush().await.expect("flushes");
        }
    });
    let reply = tokio::time::timeout(Duration::from_secs(5), client.request("ping", json!({})))
        .await
        .expect("the reply arrives in time")
        .expect("the correlated request resolves");
    assert_eq!(reply["ok"], true);
    let unmatched = tokio::time::timeout(Duration::from_secs(5), client.notifications().recv())
        .await
        .expect("the unmatched frame arrives in time")
        .expect("channel open");
    assert_eq!(unmatched["id"], 999);
    assert_eq!(unmatched["method"], "agent.cancel");
    drop(client);
    let reaped = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert!(reaped.is_ok(), "the scripted server task is reaped in time");
}

/// A reader that serves exactly one full line, then fails with a hard I/O
/// error once `fail` flips (never EOF): the session-end-by-failure shape the
/// serve loop must survive with the cancel + reap discipline. The flag is
/// armed by the sink when the park's question notification fires, so the
/// error lands strictly AFTER the turn is parked.
struct FailsAfterLine {
    line: Option<Vec<u8>>,
    fail: Arc<AtomicBool>,
}

impl AsyncRead for FailsAfterLine {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if let Some(line) = this.line.take() {
            buf.put_slice(&line);
            return Poll::Ready(Ok(()));
        }
        if this.fail.load(Ordering::Acquire) {
            return Poll::Ready(Err(std::io::Error::other("reader exploded mid-session")));
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl AsyncBufRead for FailsAfterLine {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<&[u8]>> {
        let this = self.get_mut();
        if let Some(line) = &this.line {
            return Poll::Ready(Ok(line.as_slice()));
        }
        if this.fail.load(Ordering::Acquire) {
            return Poll::Ready(Err(std::io::Error::other("reader exploded mid-session")));
        }
        // The line was consumed and the failure is not armed yet: wake
        // immediately until it is (the window is the park's own dispatch).
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        let this = self.get_mut();
        if let Some(line) = this.line.as_mut() {
            let tail = line.split_off(amt);
            *line = tail;
            if line.is_empty() {
                this.line = None;
            }
        }
    }
}

#[tokio::test]
async fn test_serve_reader_error_cancels_parked_turn_and_reaps() {
    // A reader I/O error is a session end exactly like EOF: serve must
    // surface the error AND cancel the in-flight turn AND reap the worker.
    // Before the fix the error return stranded the parked run inside the
    // worker — the response line never landed and the harness mutex stayed
    // locked forever.
    let fail = Arc::new(AtomicBool::new(false));
    let capture = Arc::new(Capture {
        lines: Mutex::new(Vec::new()),
        notify: tokio::sync::Notify::new(),
    });
    let sink: Arc<dyn Fn(&str) + Send + Sync> = {
        let capture = Arc::clone(&capture);
        let fail = Arc::clone(&fail);
        Arc::new(move |line: &str| {
            if line.contains("agent.question") {
                fail.store(true, Ordering::Release);
            }
            capture
                .lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_owned());
            capture.notify.notify_one();
        })
    };
    let harness = parking_question_harness(&sink);
    let reader = FailsAfterLine {
        line: Some(
            format!("{}\n", r#"{"jsonrpc":"2.0","id":7,"method":"agent.run"}"#).into_bytes(),
        ),
        fail,
    };
    let serve_task = tokio::spawn(serve(harness, reader, sink));
    // The turn parks (the question frame fires and arms the failure).
    wait_for_question_notification(&capture).await;
    let outcome = tokio::time::timeout(Duration::from_secs(5), serve_task)
        .await
        .expect("serve ends in time after the reader failure")
        .expect("the serve task is not panicked");
    assert!(
        outcome.is_err(),
        "the reader error surfaces to the caller: {outcome:?}"
    );
    // The parked run unwound: its response line landed on the sink (the
    // declined-park interrupted face — the marker carries `interrupted`).
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let hit = capture
                .lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|line| line.contains("interrupted"));
            if hit {
                return;
            }
            capture.notify.notified().await;
        }
    })
    .await
    .expect("the parked run's response lands in time");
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
            Arc::new(shadow_core::toolkit::ToolRegistry::new()),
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

#[test]
fn test_batch_methodless_element_answers_parse_error() {
    // 2026-09-28 review F-2 (code-toward-doc): a batch element without
    // `method` answers the ELEMENT-level -32700 the wire single source's doc
    // promises — invalid input, not an unknown method. The rule lives at the
    // one policy point (`rpc::respond`), so both transports answer it.
    let mut harness = harness();
    let response = run(handle_rpc(
        &mut harness,
        r#"[{"jsonrpc":"2.0","id":3},{"jsonrpc":"2.0","id":4,"method":"ping"}]"#,
    ))
    .expect("a batch with an answerable element answers");
    let value: Value = serde_json::from_str(&response).expect("response is JSON");
    let elements = value.as_array().expect("the reply is a batch array");
    assert_eq!(elements.len(), 2);
    assert_eq!(elements[0]["id"], 3);
    assert_eq!(
        elements[0]["error"]["code"], -32700,
        "the method-less element is a parse error: {value}"
    );
    assert_eq!(elements[1]["result"]["ok"], true);
}

#[tokio::test]
async fn test_serve_parked_answer_rejected_immediately() {
    // 2026-09-28 review F-1: on serve, `agent.answer` is an immediate arm —
    // the reader answers the RpcOnly -32000 rejection BEFORE the queue, so a
    // turn parked inside the worker can never swallow the line (before this
    // arm the answer queued behind the blocked worker and was neither
    // resolved nor rejected). The rejection text is the single-source one the
    // queue path answers with.
    let (mut client_write, mut client_read, capture) = serve_setup(true);
    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":"pick"}}"#,
    )
    .await;
    let response = read_serve_line(&mut client_read).await;
    assert!(response.contains("\"ok\":true"), "inject seeds: {response}");

    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
    )
    .await;
    wait_for_question_notification(&capture).await;

    // The answer line arrives while the run parks on the harness mutex: the
    // rejection must come back promptly, not after the park unwinds.
    // Single-line framing: the wire is one JSON object PER LINE (a multiline
    // body would be split into malformed fragments by the reader).
    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":3,"method":"agent.answer","params":{"call_id":"call-q","outcome":{"kind":"declined"}}}"#,
    )
    .await;
    // The parked turn's agent.question frame now rides the SAME wire (the
    // F-6 fixture fix), so skip notification frames until the id:3 rejection.
    let rejection = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let line = read_serve_line(&mut client_read).await;
            let value: Value = serde_json::from_str(&line).expect("line is JSON");
            if value.get("id").is_some() {
                return value;
            }
        }
    })
    .await
    .expect("the immediate rejection arrives while parked");
    assert_eq!(rejection["id"], 3);
    assert_eq!(
        rejection["error"]["code"], -32000,
        "RpcOnly rejection: {rejection}"
    );
    assert_eq!(
        rejection["error"]["message"], "unsupported on this transport: agent.answer",
        "the queue path and the immediate arm share one text: {rejection}"
    );

    // The park never resolved (the answer was rejected, not consumed): unwind
    // via the cancel immediate arm and confirm the interrupted face.
    write_line(
        &mut client_write,
        r#"{"jsonrpc":"2.0","id":4,"method":"agent.cancel"}"#,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut saw_cancel = false;
        let mut saw_interrupt = false;
        loop {
            let line = read_serve_line(&mut client_read).await;
            if line.contains(r#""id":4"#) {
                saw_cancel = true;
            }
            if line.contains(r#""id":2"#) {
                saw_interrupt = true;
            }
            if saw_cancel && saw_interrupt {
                return;
            }
        }
    })
    .await
    .expect("cancel reply and interrupted run both arrive");
}

#[tokio::test]
async fn test_rpc_client_batch_reports_each_element() {
    // 2026-09-28 review F-21: request_batch returns EVERY element's outcome
    // in request order — a mixed batch's error element no longer discards the
    // already-received successful siblings.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (mut server_read, mut server_write) = tokio::io::split(server_io);
    let mut client = RpcClient::over(client_write, client_read, None);
    let server = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(&mut server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.starts_with('[') {
                let error_element = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"cannot inject after cancel; call reset first"}}"#;
                server_write
                    .write_all(format!("{error_element}\n").as_bytes())
                    .await
                    .expect("writes");
                let ok_element = r#"{"jsonrpc":"2.0","id":2,"result":{"ok":true}}"#;
                server_write
                    .write_all(format!("{ok_element}\n").as_bytes())
                    .await
                    .expect("writes");
                server_write.flush().await.expect("flushes");
            }
        }
    });

    let responses = tokio::time::timeout(
        Duration::from_secs(5),
        client.request_batch(&[
            ("agent.inject", json!({ "message": "hi" })),
            ("ping", json!({})),
        ]),
    )
    .await
    .expect("batch answers in time")
    .expect("the wire round trip completes");
    assert_eq!(responses.len(), 2, "every element reported: {responses:?}");
    let first = responses[0]
        .as_ref()
        .expect_err("element 1 is the server error");
    assert!(
        first.to_string().contains("cannot inject after cancel"),
        "the pinned text rides the element error: {first}"
    );
    assert_eq!(
        responses[1].as_ref().expect("element 2 answered")["ok"],
        true,
        "the sibling success SURVIVES the error element: {responses:?}"
    );
    // Drop the client FIRST: the server task's `next_line` only ends on the
    // client half's EOF (a duplex half-drop propagates no EOF to a live peer
    // is not the case here — the peer's own read half IS what ends it).
    drop(client);
    let _unused = server.await;
}

#[tokio::test]
async fn test_rpc_client_correlates_string_id_replies() {
    // 2026-09-28 review F-16: a server that normalizes numeric ids to their
    // string form (legal JSON-RPC 2.0) still correlates — the reply no longer
    // misroutes to the notification channel and hangs the request.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (mut server_read, mut server_write) = tokio::io::split(server_io);
    let mut client = RpcClient::over(client_write, client_read, None);
    let server = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(&mut server_read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("ping") {
                // The STRING id form: "1", not 1.
                let reply = r#"{"jsonrpc":"2.0","id":"1","result":{"ok":true}}"#;
                server_write
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .expect("writes");
                server_write.flush().await.expect("flushes");
            }
        }
    });
    let reply = tokio::time::timeout(Duration::from_secs(5), client.request("ping", json!({})))
        .await
        .expect("the string-id reply resolves the request in time")
        .expect("the reply is a success");
    assert_eq!(
        reply["ok"], true,
        "correlated through the string id: {reply:?}"
    );
    drop(client);
    let _unused = server.await;
}

#[tokio::test]
async fn test_rpc_client_drop_aborts_reader() {
    // 2026-09-28 review F-17: a bare drop (no `close`) still tears the reader
    // task down — on the `over`/split shape a split half's drop propagates no
    // EOF, so without the abort the reader would spin on `next_line` forever
    // holding the pending map. Observed through the stream half the reader
    // owns: an aborted task drops it, which flips the flag.
    struct DropFlag {
        inner: tokio::io::DuplexStream,
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    impl AsyncRead for DropFlag {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read_half = DropFlag {
        inner: server_io,
        dropped: Arc::clone(&dropped),
    };
    let client = RpcClient::over(client_io, read_half, None);
    drop(client);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !dropped.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the aborted reader drops its stream half");
}

#[tokio::test]
async fn test_serve_skips_blank_lines() {
    // sdk N-1 (2026-10-05 批3c修订): blank / whitespace-only stdin lines
    // are noise, not frames — no -32700 parse-error reply, the same
    // lenient face `shadow rpc` has always had. The next real line (here
    // a malformed one, answered on the queue path) is the FIRST frame.
    let (mut client_write, mut client_read, capture) = serve_setup(false);
    write_line(&mut client_write, "").await;
    write_line(&mut client_write, "   ").await;
    write_line(&mut client_write, "not json at all").await;
    let response = read_serve_line(&mut client_read).await;
    assert!(
        response.contains("error"),
        "the first reply is for the real (malformed) line: {response}"
    );
    let lines = capture.lines.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        lines.len(),
        1,
        "the blank lines produced no frames at all: {lines:?}"
    );
}

#[tokio::test]
async fn test_harness_submit_prompt_after_cancel_rejected() {
    // sdk N-2 (2026-10-05 批3c修订): both submit faces carry the inject
    // post-cancel guard — a cancelled harness rejects prompt submissions
    // with the pinned text instead of opening a new turn behind the
    // cancel.
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("sdk", Vec::new()));
    let context = Arc::new(gated_context(std::env::temp_dir(), std::env::temp_dir()));
    let mut harness = AgentHarness::new(provider, Arc::new(builtin_registry()), &context);
    harness.cancel();
    let error = harness
        .submit_prompt("sneak in")
        .expect_err("a cancelled harness rejects submissions");
    assert!(
        error.to_string().contains("cannot inject after cancel"),
        "the pinned text rides the error: {error}"
    );
    let error = harness
        .submit_prompt_with_images("sneak in", Vec::new())
        .expect_err("the image variant rejects too");
    assert!(
        error.to_string().contains("cannot inject after cancel"),
        "the pinned text rides the error: {error}"
    );
}

#[tokio::test]
async fn test_rpc_client_close_kills_stuck_child() {
    // sdk N-3 (2026-10-05 批3c修订): `close` never hangs on a child that
    // ignores its closed stdin — past the reap budget the child is killed
    // and reaped, and `close` returns Ok within a bounded time.
    let mut command = tokio::process::Command::new("sleep");
    command.arg("30");
    let client = RpcClient::spawn(&mut command).expect("spawns");
    let started = std::time::Instant::now();
    client.close().await.expect("close succeeds");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "close returns in bounded time (the 5s reap budget), not 30s: {elapsed:?}"
    );
    assert!(
        elapsed >= std::time::Duration::from_secs(1),
        "the stuck child really hit the reap budget, not an instant exit: {elapsed:?}"
    );
}
