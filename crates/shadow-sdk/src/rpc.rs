//! JSON-RPC 2.0 protocol reference faces over stdio (contract 022 Track B).
//!
//! The wire single source lives in [`shadow_protocol::rpc`]: this module is a
//! thin consumer — line classification, the method vocabulary (with its
//! transport-face annotation), the error codes and the pinned error texts all
//! come from there, so this face and `shadow rpc` cannot drift again (SD-1).
//!
//! Two dispatch faces:
//!
//! - [`handle_rpc`] — the single-line SERIAL reference dispatch: one line in,
//!   at most one response out. It cannot express the mixed-dispatch immediate
//!   arms (the `agent.run` await holds the `&mut` borrow, SD-6); embedders
//!   needing mid-run responsiveness use [`serve`].
//! - [`serve`] — the mixed-dispatch transport (contract 189): state methods
//!   on one ordered queue, `agent.cancel` handled inline on the reader side
//!   through the loop's `CancelHandle`, stdin EOF cancels the in-flight turn.
//!
//! Notifications (no `id`) are processed but NEVER answered on either face
//! (SD-4). `agent.answer` / `mcp.servers` are RpcOnly vocabulary faces
//! (protocol.md annotations): this reference face rejects them with `-32000`
//! by design.

use std::sync::Arc;

use serde_json::{Value, json};
use shadow_protocol::rpc::{self, InboundLine, RpcRequest};
use tokio::io::AsyncBufReadExt;
use tokio::sync::Mutex;

use crate::harness::{AgentHarness, SdkError};

/// Maps a library error onto its bare wire message (SD-5): the `Display`
/// faces (`harness error: ` / `turn failed: `) are for logs; the protocol's
/// pinned texts travel bare so both transports answer identically.
fn protocol_message(error: &SdkError) -> String {
    match error {
        SdkError::Operation(message) | SdkError::Turn(message) => message.clone(),
        SdkError::Interrupted => "turn interrupted".to_owned(),
    }
}

/// Handles one JSON-RPC line, producing a response line unless the line is a
/// notification (or an all-notification batch), which JSON-RPC 2.0 says must
/// not be answered (SD-4): the method still takes effect.
///
/// # Errors
///
/// Never fails: malformed input yields a `-32700` parse-error response and
/// unknown methods yield a `-32000` error, so the process stays alive for the
/// next request.
pub async fn handle_rpc(harness: &mut AgentHarness, line: &str) -> Option<String> {
    match rpc::classify(line) {
        InboundLine::Malformed(id) => Some(rpc::parse_error_envelope(id.as_ref())),
        InboundLine::Batch(requests) => {
            let mut responses = Vec::new();
            for request in &requests {
                if request.is_notification() {
                    let _unused = dispatch_method(harness, request).await;
                    continue;
                }
                responses.push(answer(harness, request).await);
            }
            rpc::batch_envelope(&responses)
        }
        InboundLine::One(request) => {
            if request.is_notification() {
                let _unused = dispatch_method(harness, &request).await;
                None
            } else {
                Some(answer(harness, &request).await)
            }
        }
    }
}

/// Answers one decoded request, never suppressing the response (the helper
/// behind [`handle_rpc`]'s notification gate).
async fn answer(harness: &mut AgentHarness, request: &RpcRequest) -> String {
    let outcome = dispatch_method(harness, request).await;
    match outcome {
        Ok(result) => rpc::result_envelope(request.id.as_ref(), &result),
        Err(message) => rpc::error_envelope(request.id.as_ref(), rpc::CODE_SERVER_ERROR, &message),
    }
}

/// Dispatches one decoded request against the harness — the Shared-face
/// method set of [`shadow_protocol::rpc::RPC_METHODS`]; RpcOnly faces and
/// unknown names reject with `-32000`.
async fn dispatch_method(
    harness: &mut AgentHarness,
    request: &RpcRequest,
) -> Result<Value, String> {
    match request.method.as_str() {
        "ping" => Ok(json!({ "ok": true })),
        "agent.inject" => {
            let message = request
                .params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("");
            harness
                .inject(message)
                .map(|()| json!({ "ok": true }))
                .map_err(|e| protocol_message(&e))
        }
        "agent.run" => match harness.start().await {
            Ok(events) => Ok(json!({ "ok": true, "events": events })),
            Err(SdkError::Interrupted) => Ok(json!({ "ok": false, "interrupted": true })),
            Err(e) => Err(protocol_message(&e)),
        },
        "agent.cancel" => {
            harness.cancel();
            Ok(json!({ "ok": true }))
        }
        "agent.reset" => {
            harness.reset();
            Ok(json!({ "ok": true }))
        }
        "agent.compact" => harness
            .compact()
            .await
            .map(|events| json!({ "ok": true, "events": events }))
            .map_err(|e| protocol_message(&e)),
        other => match rpc::method_face(other) {
            // A vocabulary face this transport does not implement (RpcOnly):
            // the rejection is by design and named as such (protocol.md).
            Some(_) => Err(format!("unsupported on this transport: {other}")),
            None => Err(format!("unknown method: {other}")),
        },
    }
}

/// Serves JSON-RPC lines from `reader` until EOF — the SDK mixed-dispatch
/// transport face (contract 189, SD-6): state methods run on ONE ordered
/// queue in arrival order; `agent.cancel` is an immediate arm handled inline
/// on the reader side through the loop's `CancelHandle` (no queue, no agent
/// mutex), so a turn in flight is cancellable the moment the line arrives.
/// `agent.answer` is RpcOnly on this face (no SDK gate yet) and rides the
/// ordered queue's standard `-32000` rejection. stdin EOF cancels the
/// in-flight turn before the worker is reaped (protocol.md 混合分发).
///
/// Every outbound line is written through `sink` — the caller owns the
/// serialization lane, the same shape the CLI transport uses; embedders that
/// wire a question gate emit their `agent.question` frames through the same
/// sink.
///
/// # Errors
///
/// Propagates I/O errors from the reader.
pub async fn serve(
    harness: Arc<Mutex<AgentHarness>>,
    mut reader: impl tokio::io::AsyncBufRead + Unpin,
    sink: Arc<dyn Fn(&str) + Send + Sync>,
) -> std::io::Result<()> {
    let cancel_handle = harness.lock().await.agent_ref().cancel_handle();
    let (queue_tx, mut queue_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let worker_sink = Arc::clone(&sink);
    let worker = tokio::spawn(async move {
        while let Some(line) = queue_rx.recv().await {
            if let Some(response) = handle_rpc(&mut *harness.lock().await, &line).await {
                worker_sink(&response);
            }
        }
    });

    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        // The immediate arm (contract 189): a cancel line never queues — it
        // cancels through the handle and answers inline, even while a run
        // holds the agent mutex. `agent.answer` is NOT an immediate arm on
        // this face (RpcOnly, no gate), so only the cancel line shortcuts
        // the queue.
        if is_cancel_line(&line) {
            cancel_handle.cancel();
            if let InboundLine::One(request) = rpc::classify(&line)
                && !request.is_notification()
            {
                sink(&rpc::result_envelope(
                    request.id.as_ref(),
                    &json!({ "ok": true }),
                ));
            }
            continue;
        }
        let _unused = queue_tx.send(std::mem::take(&mut line));
    }
    drop(queue_tx);
    // EOF is the session end (contract 189): cancel the in-flight turn (the
    // parked-question decline face is the CLI's; this face has no gate) and
    // reap the worker.
    cancel_handle.cancel();
    let _unused = worker.await;
    Ok(())
}

/// Whether the line is a cancel line (the reader task's immediate-arm probe;
/// the light parse keeps every other line's fast path at one allocation).
fn is_cancel_line(line: &str) -> bool {
    serde_json::from_str::<Value>(line)
        .ok()
        .is_some_and(|value| value.get("method").and_then(Value::as_str) == Some("agent.cancel"))
}
