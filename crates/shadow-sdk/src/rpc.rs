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
//!   on one ordered queue, the vocabulary's immediate arms (`agent.cancel`,
//!   `agent.answer`) handled inline on the reader side — cancel through the
//!   loop's `CancelHandle`, answer as the immediate `-32000` unsupported
//!   rejection (2026-09-28 review F-1: a parked turn can no longer swallow
//!   the line) — and stdin EOF cancels the in-flight turn.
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
    // The wire single source answers: notification silence, element-level
    // batches and the empty-`method` rule all live in `rpc::respond` (the
    // 2026-09-28 review collapsed the per-transport policy copies).
    rpc::respond_line(line, &mut HarnessDispatch { harness }).await
}

/// The harness method table as the policy layer's dispatch seam.
struct HarnessDispatch<'h> {
    harness: &'h mut AgentHarness,
}

impl shadow_protocol::rpc::RpcMethodDispatch for HarnessDispatch<'_> {
    fn dispatch(
        &mut self,
        request: &RpcRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        dispatch_method(self.harness, request)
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
        // One delegation's stop (2026-10-20): narrower than `agent.cancel`.
        // The in-process harness holds the loop, so the runner is reachable
        // without any cross-thread plumbing.
        "agent.stop" => {
            let Some(id) = request
                .params
                .get("subagent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
            else {
                return Ok(json!({
                    "ok": true,
                    "running": harness.running_subagents(),
                }));
            };
            if harness.stop_subagent(id) {
                Ok(json!({ "ok": true, "stopped": id }))
            } else {
                Err(format!("no running delegation with id `{id}`"))
            }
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
            Some(_) => Err(unsupported_on_this_transport(other)),
            None => Err(rpc::unknown_method_message(other)),
        },
    }
}

/// The single-source RpcOnly rejection text — the queue path and serve's
/// immediate arm answer with EXACTLY this message (2026-09-28 review F-1).
fn unsupported_on_this_transport(method: &str) -> String {
    format!("unsupported on this transport: {method}")
}

/// Serves JSON-RPC lines from `reader` until EOF — the SDK mixed-dispatch
/// transport face (contract 189, SD-6): state methods run on ONE ordered
/// queue in arrival order; the vocabulary's immediate arms are handled inline
/// on the reader side (no queue, no agent mutex), so a parked or running turn
/// can never swallow them: `agent.cancel` goes through the loop's
/// `CancelHandle`, `agent.answer` gets the IMMEDIATE `-32000` unsupported
/// rejection — the same single-source text the queue path answers with
/// (2026-09-28 review F-1: before this arm, an answer arriving during a park
/// queued behind the blocked worker and was neither resolved nor rejected).
/// Session end — stdin EOF or a reader I/O error alike — cancels the
/// in-flight turn before the worker is reaped; both exits run the same
/// discipline (protocol.md 混合分发; 2026-09-28 review). Each line is
/// classified exactly once at the reader; the decoded form rides the queue
/// (the 2026-09-28 review retired the per-line re-parse).
///
/// Every outbound line is written through `sink` — the caller owns the
/// serialization lane, the same shape the CLI transport uses; embedders that
/// wire a question gate emit their `agent.question` frames through the same
/// sink.
///
/// # Errors
///
/// Propagates I/O errors from the reader — after the cancel + worker reap,
/// so a failing reader cannot strand the in-flight turn (2026-09-28 review).
pub async fn serve(
    harness: Arc<Mutex<AgentHarness>>,
    mut reader: impl tokio::io::AsyncBufRead + Unpin,
    sink: Arc<dyn Fn(&str) + Send + Sync>,
) -> std::io::Result<()> {
    let cancel_handle = harness.lock().await.agent_ref().cancel_handle();
    let (queue_tx, mut queue_rx) = tokio::sync::mpsc::unbounded_channel::<InboundLine>();
    let worker_sink = Arc::clone(&sink);
    let worker = tokio::spawn(async move {
        while let Some(classified) = queue_rx.recv().await {
            let mut guard = harness.lock().await;
            if let Some(response) = rpc::respond(
                classified,
                &mut HarnessDispatch {
                    harness: &mut guard,
                },
            )
            .await
            {
                worker_sink(&response);
            }
        }
    });

    let mut line = String::new();
    // The session ends on stdin EOF OR a reader failure alike (2026-09-28
    // review): the error is remembered and the cancel + reap discipline
    // below runs on BOTH exits — an in-flight turn must never outlive the
    // serve loop just because the reader errored instead of hitting EOF.
    let mut outcome = Ok(());
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
        // Blank/whitespace-only lines are noise, not frames (sdk N-1,
        // 2026-10-05 批3c修订): the same lenient face `shadow rpc` has
        // always had — no -32700 parse-error reply for an empty line.
        if line.trim().is_empty() {
            continue;
        }
        let classified = rpc::classify(&line);
        let InboundLine::One(request) = classified else {
            // Batches queue as a whole (protocol.md); malformed lines ride
            // the queue too — the policy layer answers them there.
            let _unused = queue_tx.send(classified);
            continue;
        };
        // The immediate arm (contract 189 + 2026-09-28 review F-1): executed
        // on the reader side BEFORE any queue, so a turn parked inside the
        // worker can never block it. The arm KIND comes from the vocabulary
        // row — no method-name predicate (2026-09-28 review): Cancel trips
        // the handle; every other immediate kind (Answer) has no gate
        // on this face and takes the single-source unsupported rejection.
        let arm = rpc::immediate_arm(&request.method);
        if arm == rpc::RpcImmediateArm::None {
            let _unused = queue_tx.send(InboundLine::One(request));
            continue;
        }
        if arm == rpc::RpcImmediateArm::Cancel {
            cancel_handle.cancel();
        }
        if !request.is_notification() {
            let response = match arm {
                rpc::RpcImmediateArm::Cancel => {
                    rpc::result_envelope(request.id.as_ref(), &json!({ "ok": true }))
                }
                _ => rpc::error_envelope(
                    request.id.as_ref(),
                    rpc::CODE_SERVER_ERROR,
                    &unsupported_on_this_transport(&request.method),
                ),
            };
            sink(&response);
        }
    }
    drop(queue_tx);
    // EOF is the session end (contract 189): cancel the in-flight turn (the
    // parked-question decline face is the CLI's; this face has no gate) and
    // reap the worker — on the reader-error exit too (2026-09-28 review).
    cancel_handle.cancel();
    let _unused = worker.await;
    outcome
}
