//! `shadow-server` — `shadow serve` remote server (contract 029/031).
//!
//! Exposes the session over WebSocket + JSON:
//! - `GET /` and `/app.js`, `/style.css` — embedded Web UI (zero-build
//!   Vanilla JS, `shadow-webui`),
//! - `GET /ws?token=...` — authenticated bidirectional event stream.
//!
//! The server is a transport only: it forwards typed
//! [`shadow_protocol::Event`]s between remote clients and the session
//! driver; no business decisions live here (contract 029 boundary).

pub mod auth;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use shadow_protocol::Event;
use shadow_webui::WebAssets;

use crate::auth::{TokenAuth, token_from_query};

/// Shared server state.
#[derive(Debug, Clone)]
pub struct ServeState {
    /// Token authentication for WS handshakes.
    pub auth: TokenAuth,
    /// Embedded Web UI assets.
    pub assets: WebAssets,
    /// Session-wide monotonic event counter backing every WS frame's `seq`
    /// (HLD §2.2 append order). Shared across connections so a reconnect
    /// continues the session order instead of restarting at zero (contract
    /// 123: `seq` belongs to the session, not to any one connection).
    pub event_seq: Arc<AtomicU64>,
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
/// Protocol (bidirectional, streaming-friendly):
/// - client sends `{"type":"user_input","text":...}` frames,
/// - server answers with the session's `user_prompt` echo followed by the
///   streamed `text_delta` events, then `turn_started` bookkeeping — every
///   frame is one serialized [`Event`].
///
/// Invalid frames (non-JSON, wrong shape, non-text) close the connection
/// with an `error` event entering the stream first (contract 029
/// `invalid ws frame`); the server keeps serving other connections.
///
/// `seq` is never local to this function: every frame draws from the
/// session-wide counter in [`ServeState`] so reconnects continue the
/// session order (contract 123).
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
                        let events = turn_events(&state, &text);
                        for event in events {
                            if !send_event(&mut socket, event).await {
                                return;
                            }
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
/// frames — contract 123 single-source seq).
async fn emit_error(socket: &mut WebSocket, state: &ServeState, kind: &str, message: &str) {
    let event = Event {
        seq: state.next_seq(),
        ts: chrono::Utc::now(),
        turn_id: String::new(),
        kind: shadow_protocol::EventKind::Error {
            kind: kind.to_owned(),
            message: message.to_owned(),
        },
    };
    let _ = send_event(socket, event).await;
}

impl From<Event> for ServerFrame {
    fn from(event: Event) -> Self {
        let type_name = event.kind.type_name().to_owned();
        Self { event, type_name }
    }
}

/// Builds the streamed reply events for one user message.
///
/// In the v1 transport the server emits the turn lifecycle in protocol
/// order — `turn_started` first, then the user-prompt echo and the text
/// deltas — with `seq` allocated from the session-wide counter in
/// [`ServeState`]. The reply is a transport-layer echo produced by the
/// builtin provider; the full agent loop wiring belongs to the SDK session
/// driver, which MUST build its tool context with the shared permission
/// gate and sandbox routing (`shadow_sdk::gated_context` /
/// `ToolContext::with_sandbox`, contract 032) before driving turns through
/// this transport.
fn turn_events(state: &ServeState, text: &str) -> Vec<Event> {
    let turn_id = format!("turn-{}", uuid::Uuid::now_v7().simple());
    let now = chrono::Utc::now();
    let next = || state.next_seq();
    vec![
        Event {
            seq: next(),
            ts: now,
            turn_id: turn_id.clone(),
            kind: shadow_protocol::EventKind::TurnStarted {
                model: "transport-echo".to_owned(),
                provider: "builtin".to_owned(),
            },
        },
        Event {
            seq: next(),
            ts: now,
            turn_id: turn_id.clone(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: text.to_owned(),
            },
        },
        Event {
            seq: next(),
            ts: now,
            turn_id: turn_id.clone(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
        },
    ]
}
