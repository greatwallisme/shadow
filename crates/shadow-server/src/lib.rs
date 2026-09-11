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
    ws.on_upgrade(move |socket| ws_session(socket, state))
}

/// Client-to-server message envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// A user message entering the session.
    UserInput { text: String },
    /// An answer to a parked `AskUserQuestion` (contract 189): `call_id`
    /// matches the ToolCall frame the client rendered the dialog from; the
    /// outcome is the shared protocol shape.
    QuestionAnswer {
        call_id: String,
        outcome: shadow_protocol::QuestionOutcome,
    },
    /// A user message carrying image attachments (contract 181). The base64
    /// payloads ride this frame once; the protocol `UserPrompt` event and
    /// every downstream frame carry only summaries, never the bytes.
    UserInputImage {
        text: String,
        /// `(media_type, base64)` pairs in submission order.
        images: Vec<ImagePart>,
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
async fn ws_session(mut socket: WebSocket, state: ServeState) {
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
                        match state.driver.try_submit(&text, Vec::new()).await {
                            Ok(mut stream) => {
                                // Contract 189: the forward loop ALSO reads
                                // the socket while the turn runs — a turn
                                // parked on a question must receive its
                                // `question_answer` frame mid-flight (the
                                // serial forward would deadlock the park).
                                if !forward_stream_and_answers(&mut socket, &state, &mut stream)
                                    .await
                                {
                                    return;
                                }
                            }
                            Err(submit_error) => {
                                if !emit_error(
                                    &mut socket,
                                    &state,
                                    submit_error.kind(),
                                    submit_error.message(),
                                )
                                .await
                                {
                                    return;
                                }
                            }
                        }
                    }
                    Ok(ClientMessage::QuestionAnswer { call_id, outcome }) => {
                        // No turn is in flight (a mid-turn answer is consumed
                        // by the forward loop): resolving against an absent
                        // park is an error frame, never a session disturbance.
                        if let Err(reason) = state.questions.resolve_call(&call_id, outcome)
                            && !emit_error(&mut socket, &state, "question", &reason).await
                        {
                            return;
                        }
                    }
                    Ok(ClientMessage::UserInputImage { text, images }) => {
                        // The caps run BEFORE any turn claims the slot
                        // (contract 181): a rejected upload is an error frame
                        // on the existing Error vocabulary, never a turn.
                        if handle_image_input(&mut socket, &state, &text, images).await {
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
) -> bool {
    match validate_upload(&images) {
        Err(reason) => !emit_error(socket, state, "invalid_prompt", &reason).await,
        Ok(decoded) => match state.driver.try_submit(text, decoded).await {
            Ok(mut stream) => !forward_stream(socket, state, &mut stream).await,
            Err(submit_error) => {
                !emit_error(socket, state, submit_error.kind(), submit_error.message()).await
            }
        },
    }
}

/// Forwards one turn stream to the socket frame by frame. Returns `false`
/// when the client is gone: the turn task keeps running and persists the
/// full batch — dropping the stream never disturbs the turn.
async fn forward_stream(
    socket: &mut WebSocket,
    state: &ServeState,
    stream: &mut crate::driver::TurnStream,
) -> bool {
    while let Some(event) = stream.next().await {
        if !send_event(socket, renumber(event, state)).await {
            return false;
        }
    }
    true
}

/// The contract-189 forward loop: streams the turn's events WHILE still
/// reading the socket, so a `question_answer` frame reaches the parked
/// question mid-turn. Any other submission while a turn runs is the busy
/// frame (the runner's single-flight would refuse it anyway); a malformed
/// frame keeps the malformed-frame discipline (error + close). Returns
/// `false` when the client is gone or the connection must close.
async fn forward_stream_and_answers(
    socket: &mut WebSocket,
    state: &ServeState,
    stream: &mut crate::driver::TurnStream,
) -> bool {
    loop {
        tokio::select! {
            maybe_event = stream.next() => match maybe_event {
                Some(event) => {
                    if !send_event(socket, renumber(event, state)).await {
                        return false;
                    }
                }
                None => return true,
            },
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) => {
                    let parsed: Result<ClientMessage, _> = serde_json::from_str(&text);
                    match parsed {
                        Ok(ClientMessage::QuestionAnswer { call_id, outcome }) => {
                            if let Err(reason) =
                                state.questions.resolve_call(&call_id, outcome)
                                && !emit_error(socket, state, "question", &reason).await
                            {
                                return false;
                            }
                        }
                        Ok(_) => {
                            if !emit_error(
                                socket,
                                state,
                                "busy",
                                crate::driver::BUSY_MESSAGE,
                            )
                            .await
                            {
                                return false;
                            }
                        }
                        Err(e) => {
                            emit_error(socket, state, "ws_protocol", &e.to_string()).await;
                            let _ = socket.send(Message::Close(None)).await;
                            return false;
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => return false,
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
                    return false;
                }
                Some(Err(e)) => {
                    emit_error(socket, state, "ws_transport", &e.to_string()).await;
                    return false;
                }
            },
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
