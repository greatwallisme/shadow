//! `shadow-server` — `shadow serve` remote server (contract 029/031).
//!
//! Exposes the session over WebSocket + JSON:
//! - `GET /` and `/app.js`, `/style.css` — embedded Web UI (zero-build
//!   Vanilla JS, `shadow-webui`),
//! - `GET /ws?token=...` — authenticated bidirectional event stream.
//!
//! The server is a transport only: it forwards typed
//! [`shadow_protocol::Event`]s between remote clients and the execution
//! driver; no business decisions live here (contract 029 boundary). The
//! driver face ([`driver::ServeDriver`], contract 162) is where the real
//! agent turn runs — the transport maps its event stream to wire frames
//! and adds exactly one decision of its own: busy or drive. The
//! historical fake-reply path (a literal-labeled echo of the user's own
//! input) was removed by contract 162 and is guarded against revival by
//! the structural scanner in this crate's tests.

pub mod auth;
pub mod driver;

use std::net::SocketAddr;

use base64::Engine as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use shadow_protocol::{Event, EventKind};
use shadow_webui::WebAssets;

use crate::auth::{TokenAuth, token_from_query};
use crate::driver::ServeRunner;

/// Shared server state.
///
/// `Clone` is manual because the driver is shared by connection: every WS
/// session drives the SAME runner (one conversation, one serial turn slot)
/// while `TokenAuth` / `WebAssets` clone by value.
#[derive(Debug)]
pub struct ServeState {
    /// Token authentication for WS handshakes.
    pub auth: TokenAuth,
    /// Embedded Web UI assets.
    pub assets: WebAssets,
    /// The parked-question gate (contract 189): the session's ToolContext
    /// carries this same gate, so a `question_answer` frame resolves the
    /// exact park the running turn waits on.
    pub questions: std::sync::Arc<shadow_core::tools::ParkQuestionGate>,
    /// The parked-approval gate (contract 231): the session's ToolContext
    /// carries this same gate (the assembly installs it in ask mode), so an
    /// `approval` frame resolves the exact ask the running turn parks on.
    pub approvals: std::sync::Arc<shadow_core::tools::ParkApprovalGate>,
    /// The mid-turn steer queue (contract 231): an in-turn text submission
    /// lands here and the loop's queued-prompt source drains it at the next
    /// provider-request boundary — the assembly bakes this SAME handle into
    /// the context slot, so the push is visible to the running turn.
    pub steer: shadow_core::tools::QueuedPrompts,
    /// Live WS connection count (contract 231): when the LAST connection
    /// leaves, the disconnect-cancels face fires (unless the process is
    /// shutting down — the D-2=a drain arm owns that path).
    pub connections: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// The shutdown marker (contract 231): the CLI's stop arm raises it
    /// BEFORE the server future drops, so the connection closes a shutdown
    /// causes are not mistaken for a client disconnect and the D-2=a drain
    /// (wait out the in-flight turn) stays untouched.
    pub shutting_down: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The folded startup profile of the serve PROCESS (contract 205): every
    /// session this instance creates records it in its header, and the
    /// `/meta` face renders it for the WebUI marker.
    pub startup_profile: shadow_protocol::StartupProfile,
    /// Session-wide monotonic event counter backing every WS frame's `seq`
    /// (HLD §2.2 append order). Shared across connections so a reconnect
    /// continues the session order instead of restarting at zero (contract
    /// 123: `seq` belongs to the session, not to any one connection).
    pub event_seq: Arc<AtomicU64>,
    /// The real execution runner (contract 162): every connection submits
    /// through it; a turn in flight turns concurrent submissions into busy
    /// frames.
    pub driver: Arc<ServeRunner>,
}

impl Clone for ServeState {
    fn clone(&self) -> Self {
        Self {
            auth: self.auth.clone(),
            assets: self.assets.clone(),
            questions: Arc::clone(&self.questions),
            approvals: Arc::clone(&self.approvals),
            steer: self.steer.clone(),
            connections: Arc::clone(&self.connections),
            shutting_down: Arc::clone(&self.shutting_down),
            startup_profile: self.startup_profile,
            event_seq: Arc::clone(&self.event_seq),
            driver: Arc::clone(&self.driver),
        }
    }
}

impl ServeState {
    /// Allocates the next session-wide `seq`.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.event_seq.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// Errors surfaced by serve.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// The listen address could not be bound.
    #[error("serve bind error: {0}")]
    Bind(String),
}

/// Builds the serve router (Web UI + authenticated WS).
pub fn router(state: ServeState) -> Router {
    Router::new()
        .route(
            "/ws",
            get(ws_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                ws_auth_middleware,
            )),
        )
        .route("/", get(index_handler))
        .route("/app.js", get(asset_handler))
        .route("/style.css", get(asset_handler))
        .route("/healthz", get(health_handler))
        // Contract 205: the session-meta face the WebUI reads for the
        // minimal marker. Unauthenticated like `/healthz` — it carries the
        // profile word and nothing else; no credential or session content.
        .route("/meta", get(meta_handler))
        .with_state(state)
}

/// Token gate on `/ws`, running before the WS upgrade extractor so an
/// unauthenticated request is refused with 401 regardless of upgrade
/// headers (contract 031: never bypass token verification).
async fn ws_auth_middleware(
    State(state): State<ServeState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let presented = token_from_query(request.uri().query().unwrap_or_default());
    if state.auth.verify(&presented).is_authenticated() {
        return next.run(request).await;
    }
    (StatusCode::UNAUTHORIZED, "unauthorized").into_response()
}

/// Runs the server until the process is stopped.
///
/// # Errors
///
/// Returns [`ServeError::Bind`] when the address cannot be bound.
pub async fn serve(addr: SocketAddr, state: ServeState) -> Result<(), ServeError> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| ServeError::Bind(e.to_string()))?;
    axum::serve(listener, router(state))
        .await
        .map_err(|e| ServeError::Bind(e.to_string()))?;
    Ok(())
}

async fn health_handler() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true }))
}

async fn meta_handler(State(state): State<ServeState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "startup_profile": state.startup_profile.as_str(),
    }))
}

async fn index_handler(State(state): State<ServeState>) -> impl IntoResponse {
    asset_response(&state.assets, "/")
}

async fn asset_handler(State(state): State<ServeState>, uri: axum::http::Uri) -> impl IntoResponse {
    asset_response(&state.assets, uri.path())
}

fn asset_response(assets: &WebAssets, path: &str) -> axum::response::Response {
    match assets.get(path) {
        Ok(asset) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, asset.mime)],
            asset.body,
        )
            .into_response(),
        Err(e) => {
            // Missing asset: explicit error response, server keeps running
            // (contract 029 `webui asset load failure`).
            tracing::warn!(
                name: "serve.webui.asset_missing",
                webui_path = path,
                "webui asset missing {{webui_path}}"
            );
            (StatusCode::NOT_FOUND, e.to_string()).into_response()
        }
    }
}

async fn ws_handler(State(state): State<ServeState>, ws: WebSocketUpgrade) -> impl IntoResponse {
    // Auth already ran in `ws_auth_middleware` before the upgrade; this
    // handler only performs the protocol upgrade. The session-wide seq
    // counter travels with the state so every connection — including
    // reconnects — draws from the same session order (contract 123).
    // Contract 029 批2修订 (third-party review SER-2): the transport frame /
    // message limits derive from the upload-validation cap — the validator
    // accepts a ≈19 MiB text message (4 × 5 MB base64), which exceeds
    // tungstenite's 16 MiB default FRAME cap; a legal upload would die at
    // the transport layer before the friendly validation error ever fires.
    ws.max_frame_size(ws_max_message_bytes())
        .max_message_size(ws_max_message_bytes())
        .on_upgrade(move |socket| ws_session(socket, state))
}

/// The WS transport limit in bytes, DERIVED from the upload-validation caps
/// (one `UserInputImage` message at the full validator allowance must fit in
/// one message; the JSON envelope adds headroom). The single source for the
/// `ws_handler` configuration and the structural guard test.
#[must_use]
pub fn ws_max_message_bytes() -> usize {
    ws_validation_max_message_bytes() + 256 * 1024
}

/// The largest `ClientMessage` payload the upload validator can ACCEPT (the
/// JSON envelope around 4 max-size base64 images; base64's 4/3 expansion
/// rides `UPLOAD_MAX_BYTES.div_ceil(3) * 4` exactly as the validator gates).
#[must_use]
pub fn ws_validation_max_message_bytes() -> usize {
    let max_base64_len = UPLOAD_MAX_BYTES.div_ceil(3) * 4;
    UPLOAD_MAX_COUNT
        .saturating_mul(max_base64_len)
        .saturating_add(
            "\"type\":\"user_input_image\",\"text\":\"\",\"images\":[{\"media_type\":\"image/png\",\"data_base64\":\"\"}]".len(),
        )
        .saturating_add(4 * 96)
}

/// Client-to-server message envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// A user message entering the session.
    UserInput { text: String },
    /// An answer to a parked `AskUserQuestion` (contract 189): `call_id`
    /// matches the ToolCall frame the client rendered the dialog from. The
    /// uplink is RAW per-question input (checked labels + Other text, or
    /// `decline`) — the outcome is assembled server-side through the core
    /// single-source builder, so every face backfills identical text
    /// (2026-09-11 review fix; the wire is contract-189-new, reshaped in
    /// place).
    QuestionAnswer {
        call_id: String,
        /// Raw per-question inputs; ignored with `decline`.
        #[serde(default)]
        answers: Vec<shadow_protocol::RawQuestionAnswer>,
        /// The user refused to answer (Esc / Decline).
        #[serde(default)]
        decline: bool,
    },
    /// A user message carrying image attachments (contract 181). The base64
    /// payloads ride this frame once; the protocol `UserPrompt` event and
    /// every downstream frame carry only summaries, never the bytes.
    UserInputImage {
        text: String,
        /// `(media_type, base64)` pairs in submission order.
        images: Vec<ImagePart>,
    },
    /// Requests cancellation of the in-flight turn (contract 231). Idempotent:
    /// with no turn in flight it is a silent no-op (the rpc `agent.cancel`
    /// discipline); with one in flight the turn ends at its next checkpoint —
    /// its own `interrupted` error event and `turn_completed` boundary report
    /// the stop, so this frame carries no reply. A parked ask (question /
    /// approval) is released by the same arm: Declined / Deny, never an
    /// allow.
    Cancel,
    /// The operator's approval decision for a parked ask (contract 231):
    /// `true` lets the parked tool call proceed, `false` denies it through
    /// the existing `PermissionDenied` face. With nothing parked the arm is
    /// an `approval` error frame, never a session disturbance.
    Approval {
        /// The operator's decision.
        allow: bool,
    },
}

/// One image attachment of a [`ClientMessage::UserInputImage`] frame
/// (contract 181).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagePart {
    /// IANA media type (`image/png` / `image/jpeg` / `image/gif` /
    /// `image/webp`).
    pub media_type: String,
    /// Raw base64, no `data:` prefix.
    pub data_base64: String,
}

/// Per-image raw-byte cap after base64 decode (contract 181: the same
/// 3.75 MB the read branch enforces — 5MB base64 limit × 3/4).
const UPLOAD_MAX_BYTES: usize = 3_750_000;
/// Images per submission cap (contract 181: four, one under the API
/// five-image request cap).
const UPLOAD_MAX_COUNT: usize = 4;
/// The media-type whitelist (contract 181): the four IANA types the Anthropic
/// and OpenAI image blocks both accept. Anything else is rejected before it
/// can reach the wire, the message history, or the session JSONL.
const UPLOAD_MEDIA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
/// Decodes one uploaded image and enforces the caps. `Err` carries the
/// operator-facing reason.
fn validate_upload(images: &[ImagePart]) -> Result<Vec<(String, String)>, String> {
    if images.len() > UPLOAD_MAX_COUNT {
        return Err(format!(
            "too many images: {} attached, at most {UPLOAD_MAX_COUNT} per message",
            images.len()
        ));
    }
    let mut decoded_images = Vec::with_capacity(images.len());
    for (index, image) in images.iter().enumerate() {
        // Contract 181 revision: the media type is whitelisted — an
        // arbitrary string must never ride into the providers' image blocks
        // (an attacker-supplied type reaches the wire verbatim otherwise).
        if !UPLOAD_MEDIA_TYPES.contains(&image.media_type.as_str()) {
            return Err(format!(
                "image #{index}: unsupported media type `{}` (allowed: png, jpeg, gif, webp)",
                image.media_type
            ));
        }
        // Pre-flight length rejection BEFORE any decode: a base64 payload
        // larger than the cap can possibly produce is refused without the
        // transient allocation of decoding it (contract 181 revision —
        // decode-then-check let a 60 MB frame allocate ~45 MB just to be
        // rejected). 4/3 is the exact base64 expansion factor.
        let max_base64_len = UPLOAD_MAX_BYTES.div_ceil(3) * 4;
        if image.data_base64.len() > max_base64_len {
            return Err(format!(
                "image #{index} exceeds the size limit (payload {} base64 bytes, \
                 at most {max_base64_len} allowed)",
                image.data_base64.len()
            ));
        }
        let raw = base64::engine::general_purpose::STANDARD
            .decode(&image.data_base64)
            .map_err(|e| format!("image #{index}: invalid base64: {e}"))?;
        if raw.len() > UPLOAD_MAX_BYTES {
            return Err(format!(
                "image #{index} exceeds the size limit ({} bytes decoded)",
                raw.len()
            ));
        }
        decoded_images.push((image.media_type.clone(), image.data_base64.clone()));
    }
    Ok(decoded_images)
}

/// Server-to-client frame: one session event per frame.
///
/// The event serializes with its `kind` object nested (the protocol
/// `Event` shape); the frame additionally flattens the event envelope so
/// browser clients can switch on a top-level `type` field without walking
/// into `kind` (contract 029: the JSON frame shape is the client contract).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerFrame {
    /// Envelope fields of the event (seq / ts / turn_id).
    #[serde(flatten)]
    pub event: Event,
    /// The event's `type` discriminator at the frame top level
    /// (`text_delta`, `error`, ...), mirrored from the nested kind.
    #[serde(rename = "type")]
    pub type_name: String,
}

/// Idle deadline for one WS connection: a client that goes silent longer
/// than this is dropped so zombie connections cannot pin session tasks on
/// a long-running serve process.
const WS_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(5);

/// Drives one authenticated WS connection.
///
/// Protocol (bidirectional, streaming):
/// - client sends `{"type":"user_input","text":...}` frames,
/// - server submits through the shared runner (contract 162) and forwards
///   the REAL turn's event stream as it is produced — the prompt's
///   `user_prompt` event, the streamed `text_delta` events, tool frames,
///   and the terminal `turn_completed` boundary that closes every turn.
///   `turn_usage` rides only turns whose provider reported usage (contract
///   150): it is never part of the terminal judgement — a client keys
///   end-of-turn on `turn_completed` alone. One [`Event`] per frame.
///
/// Invalid frames (non-JSON, wrong shape, non-text) close the connection
/// with an `error` event entering the stream first (contract 029
/// `invalid ws frame`); the server keeps serving other connections. A
/// submission arriving while another turn is in flight gets a `busy`
/// error frame; the in-flight turn is never disturbed (contract 162).
///
/// `seq` is never local to this function: every frame draws from the
/// session-wide counter in [`ServeState`] so reconnects continue the
/// session order (contract 123). The events' own `seq` (the loop-internal
/// order) is renumbered to the session counter at the frame boundary —
/// the persisted session file keeps the store's authoritative stamping.
#[allow(
    clippy::too_many_lines,
    reason = "one linear frame-dispatch script: each arm is one wire vocabulary entry (contract 189/231), and splitting them would scatter the frame table the transport guards read top to bottom"
)]
async fn ws_session(mut socket: WebSocket, state: ServeState) {
    // The connection-lifetime guard (contract 231): counts the connection
    // for the disconnect-cancels face and covers every exit path below.
    let _connection = ConnectionGuard::new(&state);
    // The session-state summary frame (contract 231): sent ONCE after the
    // upgrade, before any event frame, so a reconnecting client restores
    // its button state and re-renders a pending ask instead of staring at
    // a desynced UI (the WU-9 control-face fix). A control frame, not a
    // `ServerFrame` — it is not a session event and takes no session
    // ordinal.
    let summary = serde_json::json!({
        "type": "session_state",
        "turn_in_flight": state.driver.is_in_flight(),
        "pending_approval": state.approvals.pending().map(|ask| {
            serde_json::json!({
                "permission_kind": ask.permission_kind,
                "tool": ask.tool,
                "text": ask.text,
            })
        }),
        "pending_question": state.questions.pending().map(|(call_id, payload)| {
            serde_json::json!({
                "call_id": call_id,
                "questions": payload.questions,
            })
        }),
    });
    if socket
        .send(Message::Text(summary.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        let frame = match tokio::time::timeout(WS_IDLE_TIMEOUT, socket.recv()).await {
            Ok(Some(frame)) => frame,
            // Clean close or recv-end: session over.
            Ok(None) => return,
            // Idle past the deadline: drop the zombie connection.
            Err(_) => {
                tracing::warn!(name: "serve.ws.idle_timeout", "ws connection idle, closing");
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
        };
        let frame = match frame {
            Ok(frame) => frame,
            Err(e) => {
                emit_error(&mut socket, &state, "ws_transport", &e.to_string()).await;
                break;
            }
        };
        match frame {
            Message::Text(text) => {
                let parsed: Result<ClientMessage, _> = serde_json::from_str(&text);
                match parsed {
                    Ok(ClientMessage::UserInput { text }) => {
                        // Contract 189: the forward loop ALSO reads the
                        // socket while the turn runs (a question park must
                        // receive its answer frame mid-flight) and in-turn
                        // inputs ride the queue for after the turn
                        // (2026-09-11 review fix: the serial-era semantics,
                        // no silent busy-drops).
                        let mut queued = Vec::new();
                        if submit_queued_text(&mut socket, &state, &text, Vec::new(), &mut queued)
                            .await
                            || !drain_queued_submissions(&mut socket, &state, &mut queued).await
                        {
                            return;
                        }
                    }
                    Ok(ClientMessage::QuestionAnswer {
                        call_id,
                        answers,
                        decline,
                    }) => {
                        // No turn is in flight (a mid-turn answer is consumed
                        // by the forward loop): resolving against an absent
                        // park is an error frame, never a session disturbance.
                        let resolved = if decline {
                            state
                                .questions
                                .resolve_call(&call_id, shadow_protocol::QuestionOutcome::Declined)
                        } else {
                            state.questions.resolve_raw(&call_id, &answers)
                        };
                        if let Err(reason) = resolved
                            && !emit_error(&mut socket, &state, "question", &reason).await
                        {
                            return;
                        }
                    }
                    Ok(ClientMessage::UserInputImage { text, images }) => {
                        // The caps run BEFORE any turn claims the slot
                        // (contract 181): a rejected upload is an error frame
                        // on the existing Error vocabulary, never a turn.
                        let mut queued = Vec::new();
                        if handle_image_input(&mut socket, &state, &text, images, &mut queued).await
                            || !drain_queued_submissions(&mut socket, &state, &mut queued).await
                        {
                            return;
                        }
                    }
                    Ok(ClientMessage::Cancel) => {
                        // Contract 231: the cancel face — the synchronous
                        // flag flip plus the parked-ask releases. Gated on
                        // the in-flight slot: an idle cancel is a TRUE no-op
                        // (the flag never flips, so no later turn can inherit
                        // a stale cancel), and the in-flight turn's own
                        // `interrupted` error event and `turn_completed`
                        // boundary report the stop — nothing is sent here.
                        if state.driver.is_in_flight() {
                            cancel_turn_and_release_asks(&state);
                        }
                    }
                    Ok(ClientMessage::Approval { allow }) => {
                        // Contract 231: the approval answer — resolves the
                        // parked ask; with nothing parked it is an error
                        // frame, never a session disturbance.
                        if state.approvals.resolve(approval_decision(allow)).is_none()
                            && !emit_error(
                                &mut socket,
                                &state,
                                "approval",
                                "no approval is pending",
                            )
                            .await
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        // Malformed JSON frame: error into the stream, then
                        // close this connection (contract 029).
                        emit_error(&mut socket, &state, "ws_protocol", &e.to_string()).await;
                        let _ = socket.send(Message::Close(None)).await;
                        return;
                    }
                }
            }
            Message::Binary(_) => {
                emit_error(
                    &mut socket,
                    &state,
                    "ws_protocol",
                    "binary frames are not part of the protocol",
                )
                .await;
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
            // Control frames are handled by the WS runtime.
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => return,
        }
    }
}

/// Renumbers one turn event's `seq` onto the session-wide counter (contract
/// 123): the wire frame order is the session order, the loop-internal seq
/// numbering never leaks onto the transport. An image tool result projects
/// its base64 payload DOWN to the summary line and an upload's image
/// carrier is stripped from the frame at this boundary (contract 181
/// revision: the frame face renders summaries, the raw bytes stay on the
/// session JSONL face — the single on-disk image face).
fn renumber(mut event: Event, state: &ServeState) -> Event {
    event.seq = state.next_seq();
    match &mut event.kind {
        EventKind::ToolResult {
            reference: reference @ shadow_protocol::ToolResultRef::Image { .. },
            ..
        } => {
            let summary = reference.display_text();
            *reference = shadow_protocol::ToolResultRef::Inline(summary);
        }
        EventKind::UserPrompt { images, .. } if !images.is_empty() => {
            images.clear();
        }
        _ => {}
    }
    event
}

/// Handles one `user_input_image` submission (contract 181). Returns `true`
/// when the socket is gone (the caller stops driving the connection).
async fn handle_image_input(
    socket: &mut WebSocket,
    state: &ServeState,
    text: &str,
    images: Vec<ImagePart>,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    match validate_upload(&images) {
        Err(reason) => !emit_error(socket, state, "invalid_prompt", &reason).await,
        Ok(decoded) => submit_queued_text(socket, state, text, decoded, queued).await,
    }
}

/// An in-turn submission parked for after its turn. IMAGE submissions queue
/// from the moment they arrive (contract 181); TEXT submissions queue only
/// from the `turn_completed` boundary onward (the 2026-10-03 F-2 revision):
/// before that boundary the line steers the live turn through the
/// `QueuedPrompts` source, but after it the turn can never reach another
/// provider request, so a queued line would strand there undrained — the
/// tail-window line executes as its own turn instead (the 189-era post-turn
/// semantics, restored for the tail window alone).
#[derive(Debug, Clone)]
enum QueuedSubmission {
    Text(String),
    Image(String, Vec<ImagePart>),
}

/// Declines any parked question (the serve face's cleanup arm,
/// 2026-09-11 review fix): every disconnect path — close, transport error,
/// protocol close, a failed error-frame send — resolves an in-flight park
/// as Declined so the turn converges (the refused `tool_result` persists)
/// and the single-flight lease releases. Without this, a disconnect during
/// a park wedges the session Busy until process restart.
fn decline_parked_question(state: &ServeState) {
    let _resolved = state
        .questions
        .resolve(shadow_protocol::QuestionOutcome::Declined);
}

/// The cancel face single-sourced for both read loops (2026-10-03 review
/// F-12): the flag flip and the two parked-ask releases are ONE invariant —
/// every fallback arm denies, never allows (the contract-153 red line) — and
/// must not drift between the idle loop and the forward loop.
fn cancel_turn_and_release_asks(state: &ServeState) {
    state.driver.cancel();
    decline_parked_question(state);
    state.approvals.deny_pending();
}

/// The operator's approval decision mapping (contract 231), single-sourced
/// for both read loops (F-12): `true` lets the parked call proceed, `false`
/// walks the existing `PermissionDenied` face.
fn approval_decision(allow: bool) -> shadow_core::tools::Approval {
    if allow {
        shadow_core::tools::Approval::Allow
    } else {
        shadow_core::tools::Approval::Deny
    }
}

/// One WS connection's lifetime guard (contract 231): counts the connection
/// for the whole session body, and when the LAST connection leaves while
/// the process is NOT shutting down, cancels the in-flight turn and denies
/// the pending approval — the disconnect-cancels semantics (the contract-
/// 162 revision). Multi-connection is the reason for "last": one tab
/// closing must never kill the turn another tab is watching. The shutdown
/// marker exempts the process-stop path, whose closes belong to the D-2=a
/// drain arm, not to a client leaving. The question park keeps its
/// per-path decline (the pre-existing cleanup above).
struct ConnectionGuard {
    state: ServeState,
}

impl ConnectionGuard {
    fn new(state: &ServeState) -> Self {
        let _prev = state
            .connections
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self {
            state: state.clone(),
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        let remaining = self
            .state
            .connections
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if remaining == 1
            && !self
                .state
                .shutting_down
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            // Gated on the slot: no in-flight turn means nothing to cancel
            // and no flag to leak (an idle disconnect is a pure no-op).
            if self.state.driver.is_in_flight() {
                self.state.driver.cancel();
                self.state.approvals.deny_pending();
            }
        }
    }
}

/// The contract-189 forward loop: streams the turn's events WHILE still
/// reading the socket, so a `question_answer` frame reaches the parked
/// question mid-turn. An in-turn image submission rides `queued` from
/// arrival; an in-turn text submission steers the live turn (the
/// contract-231 face) until the completion frame is forwarded, after which
/// it rides `queued` too — the tail window can no longer reach a provider
/// request, so steering there would strand the line undrained (2026-10-03
/// F-2). A malformed frame keeps the malformed-frame discipline (error +
/// close). Every client-gone path declines a parked question first.
/// Returns `false` when the client is gone or the connection must close.
#[allow(
    clippy::too_many_lines,
    reason = "one linear frame-dispatch script: each arm is one wire vocabulary entry (contract 189/231), and splitting them would scatter the table the transport reads top to bottom"
)]
async fn forward_stream_and_answers(
    socket: &mut WebSocket,
    state: &ServeState,
    stream: &mut crate::driver::TurnStream,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    // The steer/buffer boundary (2026-10-03 F-2): text arriving before the
    // turn's completion frame steers the live turn; text arriving after it
    // (the tail window before the stream closes) executes as its own turn.
    let mut completed = false;
    loop {
        tokio::select! {
            maybe_event = stream.next() => match maybe_event {
                Some(event) => {
                    completed = completed
                        || matches!(event.kind, EventKind::TurnCompleted { .. });
                    if !send_event(socket, renumber(event, state)).await {
                        decline_parked_question(state);
                        return false;
                    }
                }
                None => return true,
            },
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) => {
                    let parsed: Result<ClientMessage, _> = serde_json::from_str(&text);
                    match parsed {
                        Ok(ClientMessage::QuestionAnswer { call_id, answers, decline }) => {
                            let resolved = if decline {
                                state.questions.resolve_call(
                                    &call_id,
                                    shadow_protocol::QuestionOutcome::Declined,
                                )
                            } else {
                                state.questions.resolve_raw(&call_id, &answers)
                            };
                            if let Err(reason) = resolved
                                && !emit_error(socket, state, "question", &reason).await
                            {
                                decline_parked_question(state);
                                return false;
                            }
                        }
                        Ok(ClientMessage::UserInput { text }) => {
                            // Contract 231 steer until the completion boundary
                            // has been forwarded (the loop's source drains at
                            // the next provider-request boundary, 224
                            // pipeline); afterwards the line can never reach a
                            // provider request again, so it executes as its
                            // own turn instead of stranding undrained
                            // (2026-10-03 F-2). A full queue answers the
                            // busy-class frame, never a silent drop.
                            if completed {
                                queued.push(QueuedSubmission::Text(text));
                            } else if !state.steer.push(text)
                                && !emit_error(
                                    socket,
                                    state,
                                    "busy",
                                    "the mid-turn queue is full; retry after the turn advances",
                                )
                                .await
                            {
                                decline_parked_question(state);
                                return false;
                            }
                        }
                        Ok(ClientMessage::UserInputImage { text, images }) => {
                            queued.push(QueuedSubmission::Image(text, images));
                        }
                        Ok(ClientMessage::Cancel) => {
                            // Contract 231: the same cancel face the idle arm
                            // runs — a turn is definitionally in flight here,
                            // so the flip and the parked-ask releases apply.
                            cancel_turn_and_release_asks(state);
                        }
                        Ok(ClientMessage::Approval { allow }) => {
                            if state.approvals.resolve(approval_decision(allow)).is_none()
                                && !emit_error(socket, state, "approval", "no approval is pending")
                                    .await
                            {
                                decline_parked_question(state);
                                return false;
                            }
                        }
                        Err(e) => {
                            emit_error(socket, state, "ws_protocol", &e.to_string()).await;
                            let _ = socket.send(Message::Close(None)).await;
                            decline_parked_question(state);
                            return false;
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    decline_parked_question(state);
                    return false;
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Binary(_))) => {
                    emit_error(
                        socket,
                        state,
                        "ws_protocol",
                        "binary frames are not part of the protocol",
                    )
                    .await;
                    let _ = socket.send(Message::Close(None)).await;
                    decline_parked_question(state);
                    return false;
                }
                Some(Err(e)) => {
                    emit_error(socket, state, "ws_transport", &e.to_string()).await;
                    decline_parked_question(state);
                    return false;
                }
            },
        }
    }
}

/// Submits the queued in-turn submissions after a turn completes (arrival
/// order; a submission's own forward loop may queue more, so the drain walks
/// a growing vec — the same queue semantics recursively). Images queue from
/// arrival (contract 181); text entries only arise in the tail window after
/// the completion frame was forwarded (the F-2 revision), where steering can
/// no longer deliver them. A Busy frame from a competing connection keeps
/// the single-flight refusal semantics for that submission. Returns `false`
/// when the client is gone.
async fn drain_queued_submissions(
    socket: &mut WebSocket,
    state: &ServeState,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    let mut index = 0;
    while index < queued.len() {
        let submission = queued[index].clone();
        index += 1;
        let gone = match submission {
            QueuedSubmission::Text(text) => {
                !submit_queued_text(socket, state, &text, Vec::new(), queued).await
            }
            QueuedSubmission::Image(text, images) => {
                handle_image_input(socket, state, &text, images, queued).await
            }
        };
        if gone {
            return false;
        }
    }
    queued.clear();
    true
}

/// One queued submission's submit-and-forward pass (the text face): the
/// forward loop keeps reading the socket concurrently, so a park inside a
/// QUEUED turn is answerable exactly like the first one. Returns `true`
/// when the socket is gone (contract 029 批2修订, third-party review SER-1:
/// the drain's text arm previously read the INVERTED semantics and closed
/// the connection after every queued text turn completed).
async fn submit_queued_text(
    socket: &mut WebSocket,
    state: &ServeState,
    text: &str,
    images: Vec<(String, String)>,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    match state.driver.try_submit(text, images).await {
        Ok(mut stream) => !forward_stream_and_answers(socket, state, &mut stream, queued).await,
        Err(submit_error) => {
            !emit_error(socket, state, submit_error.kind(), submit_error.message()).await
        }
    }
}

/// Sends one event as a frame. The single send path every emitted frame
/// flows through — serialization failure is dropped loudly (silent loss
/// would violate the "every session event reaches the client" contract),
/// and `false` means the socket is gone.
async fn send_event(socket: &mut WebSocket, event: Event) -> bool {
    match serde_json::to_string(&ServerFrame::from(event)) {
        Ok(line) => socket.send(Message::Text(line.into())).await.is_ok(),
        Err(e) => {
            tracing::error!(
                name: "serve.ws.frame_serialize_failed",
                error_message = %e,
                "event frame failed to serialize and was dropped"
            );
            true
        }
    }
}

/// Emits an `error` event frame on the socket, drawing `seq` from the
/// session-wide counter (error frames share the session order with normal
/// frames — contract 123 single-source seq). Returns `false` when the
/// socket is gone so the caller stops driving the connection.
async fn emit_error(socket: &mut WebSocket, state: &ServeState, kind: &str, message: &str) -> bool {
    let event = Event {
        seq: state.next_seq(),
        ts: chrono::Utc::now(),
        turn_id: String::new(),
        kind: shadow_protocol::EventKind::Error {
            kind: kind.to_owned(),
            message: message.to_owned(),
        },
        origin: None,
    };
    send_event(socket, event).await
}

impl From<Event> for ServerFrame {
    fn from(event: Event) -> Self {
        let type_name = event.kind.type_name().to_owned();
        Self { event, type_name }
    }
}
