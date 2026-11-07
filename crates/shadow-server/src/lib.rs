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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path as AxumPath, Query, State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use futures::SinkExt as _;
use futures::StreamExt as _;
use serde::{Deserialize, Serialize};
use shadow_protocol::{Event, EventKind};
use shadow_rollout::WindowAnchor;
use shadow_webui::WebAssets;

use crate::auth::{TokenAuth, token_from_query};
use crate::driver::{ActivateError, ServeRunner, SessionPointer};

/// The `/metrics` snapshot source (REQ-SHADOW-047-SERVE): a host-supplied
/// closure producing the JSON body, so the transport stays free of any
/// diagnostics dependency — the CLI assembly binds it to the process
/// sampler. Payloads carry numbers and enum words only (no session content,
/// no sensitive keys).
#[derive(Clone)]
pub struct MetricsSource(pub Arc<dyn Fn() -> serde_json::Value + Send + Sync>);

impl std::fmt::Debug for MetricsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MetricsSource(..)")
    }
}

/// The read/switch face over this serve process's session store.
///
/// The transport is not the store's owner — the CLI assembly is — so the
/// handler set receives exactly what it needs: the store it may READ, and the
/// one pointer cell every id-keyed face already shares (so the HTTP faces and
/// persistence can never disagree about which session is current).
#[derive(Clone)]
pub struct SessionFace {
    /// The store this process appends to (read-only from here).
    pub store: Arc<shadow_rollout::SessionStore>,
    /// The shared current-session cell (see [`SessionPointer`]).
    pub session: SessionPointer,
    /// The workspace root the file-tree face is allowed to read under.
    ///
    /// Resolved once at assembly (`serve` has no `/cd`), canonicalized so the
    /// escape check compares two resolved paths. Every tree request is judged
    /// against THIS directory and nothing above it.
    pub workspace_root: std::path::PathBuf,
}

impl std::fmt::Debug for SessionFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionFace").finish_non_exhaustive()
    }
}

/// One live holder of the project lock (REQ-SHADOW-052), projected for the
/// unauthenticated `/meta` face.
///
/// The fields are structured facts, never a sentence: the browser owns the
/// wording (i18n), the transport owns the data. `started_at` is the writer's
/// own RFC 3339 stamp, so a reader can order holders without a clock of its
/// own.
///
/// This face has NO token gate, so it carries only what the banner needs.
/// The lock file also records each holder's project root and the browser
/// never reads it — publishing an absolute path to an unauthenticated reader
/// (a non-loopback `--addr` is allowed) would be disclosure with no consumer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProjectLockHolder {
    /// Process id of the holder.
    pub pid: u32,
    /// `tui` / `run` / `rpc` / `serve`.
    pub surface: String,
    /// The holder's permission mode (`ask` / `allow`).
    pub mode: String,
    /// RFC 3339 start time, operator-facing.
    pub started_at: String,
}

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
    pub questions: std::sync::Arc<shadow_core::toolkit::ParkQuestionGate>,
    /// The parked-approval gate (contract 231): the session's ToolContext
    /// carries this same gate (the assembly installs it in ask mode), so an
    /// `approval` frame resolves the exact ask the running turn parks on.
    pub approvals: std::sync::Arc<shadow_core::toolkit::ParkApprovalGate>,
    /// The mid-turn steer queue (contract 231): an in-turn text submission
    /// lands here and the loop's queued-prompt source drains it at the next
    /// provider-request boundary — the assembly bakes this SAME handle into
    /// the context slot, so the push is visible to the running turn.
    pub steer: shadow_core::toolkit::QueuedPrompts,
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
    /// The session's reasoning-effort level, resolved at assembly from the
    /// config (`[effort] default`) — `None` when the config declares none.
    ///
    /// Read-only on the remote surface: the composer displays it next to the
    /// model, and there is deliberately no switch frame. Changing the effort
    /// mid-session changes the request prefix, which is the one thing this
    /// repository must never do silently (the cache-hit invariant).
    pub effort: Option<String>,
    /// Session-wide monotonic event counter backing every WS frame's `seq`
    /// (HLD §2.2 append order). Shared across connections so a reconnect
    /// continues the session order instead of restarting at zero (contract
    /// 123: `seq` belongs to the session, not to any one connection).
    pub event_seq: Arc<AtomicU64>,
    /// The real execution runner (contract 162): every connection submits
    /// through it; a turn in flight turns concurrent submissions into busy
    /// frames.
    pub driver: Arc<ServeRunner>,
    /// The session-wide event bus (SER-3, 2026-10-05 批3c修订): every turn
    /// event the fused forward loop delivers is published here, and each
    /// connection's fan-out task forwards the same frames to its own
    /// socket — a non-submitting connection sees the full event stream
    /// instead of freezing after its session_state summary. Frames carry
    /// the PUBLISHING connection's id (S1, 2026-10-06 收口评审): the
    /// fan-out's submitter-skip judges publish-time ownership, immune to
    /// cross-turn backlog races.
    pub events: tokio::sync::broadcast::Sender<TurnFrame>,
    /// The turn-boundary refresh signal (SER-3): fired when a turn's
    /// `turn_completed` frame is published — every fan-out task replays the
    /// `session_state` summary so idle connections never keep a stale
    /// in-flight reading.
    pub refresh: tokio::sync::broadcast::Sender<()>,
    /// The connection that drove the LAST turn's fused forward loop (its
    /// frames are delivered locally, so its fan-out task skips them —
    /// never a double delivery). The id is deliberately KEPT after the
    /// turn ends: broadcast-ring frames of a finished turn still flow to
    /// the fan-out tasks, and clearing would re-deliver them to the
    /// submitter. Connection ids are monotonic, so a stale id only ever
    /// skips that same connection's bus copies.
    pub current_submitter: Arc<AtomicU64>,
    /// Monotonic connection ids (the submitter-skip key).
    pub next_connection: Arc<AtomicU64>,
    /// The `/metrics` snapshot source (REQ-SHADOW-047-SERVE); `None` when
    /// diagnostics are disabled — the endpoint then answers
    /// `{"enabled": false}`.
    pub metrics: Option<MetricsSource>,
    /// The debug fan-out (REQ-SHADOW-DEBUG) the `/ws/debug` channel
    /// subscribes to; `None` when the session emits no trace rows, and the
    /// channel then closes immediately with an explanatory frame.
    pub debug: Option<std::sync::Arc<shadow_debug::BroadcastSink>>,
    /// The resolved `[debug] level`. `/meta` publishes it so the Web UI can
    /// decide whether a debug entry is worth showing at all: at `off`/`silent`
    /// the channel emits nothing, and a control that can only ever say "this
    /// session emits no debug rows" is noise in every normal session.
    pub debug_level: shadow_protocol::DebugLevel,
    /// The session history/switch face (contract 192 on the remote
    /// surface); `None` for a store-less entry point, and the `/api/sessions`
    /// endpoints then answer `503 no_session_store` — a different operator
    /// fact from "this session does not exist".
    pub sessions: Option<SessionFace>,
    /// Overrides the delegation poll source. `None` in production (the poll
    /// reads the driver's own runtime); the transport fixtures set it so the
    /// background band can be exercised without a live subagent runtime.
    pub delegation_poll: Option<std::sync::Arc<dyn shadow_core::toolkit::SubagentRunner>>,
    /// The commands this face can actually run, as `(name, description)`.
    /// Advertised on the session summary so the composer's `/` menu lists
    /// exactly what `submit` can dispatch — a menu entry with no execution
    /// path is a trap. Empty when the assembly installed no dispatch face.
    pub slash_catalog: Vec<(String, String)>,
    /// REQ-SHADOW-052: the OTHER live shadow processes on this project,
    /// resolved ONCE at assembly (the transport never scans the disk). The
    /// `/meta` face publishes them as structured fields; the CLI relay's
    /// startup warning is the same list's sentence form. Empty when this
    /// process is alone — the normal case.
    pub project_lock: Vec<ProjectLockHolder>,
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
            effort: self.effort.clone(),
            event_seq: Arc::clone(&self.event_seq),
            driver: Arc::clone(&self.driver),
            events: self.events.clone(),
            refresh: self.refresh.clone(),
            current_submitter: Arc::clone(&self.current_submitter),
            next_connection: Arc::clone(&self.next_connection),
            metrics: self.metrics.clone(),
            debug: self.debug.clone(),
            debug_level: self.debug_level,
            sessions: self.sessions.clone(),
            delegation_poll: self.delegation_poll.clone(),
            slash_catalog: self.slash_catalog.clone(),
            project_lock: self.project_lock.clone(),
        }
    }
}

impl ServeState {
    /// The live delegations this connection should publish: the override when
    /// a fixture set one, else the driver's own runtime poll.
    #[must_use]
    pub fn running_delegations(&self) -> Vec<shadow_core::subagent::RunningDelegation> {
        match self.delegation_poll.as_ref() {
            Some(runner) => runner.running_delegations(),
            None => self.driver.running_delegations(),
        }
    }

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
                token_auth_middleware,
            )),
        )
        .route("/", get(index_handler))
        // The asset table normalizes `/index.html` to `/` (same document);
        // without this route the normalized lookup never runs and the
        // spelled-out URL 404s (SER-7, 批4c1).
        .route("/index.html", get(index_handler))
        .route("/model.js", get(asset_handler))
        // The router lists asset paths explicitly (a missing one 404s even
        // though the asset table serves it), so a new asset is two edits: the
        // table in `shadow-webui` and this list.
        .route("/sessions.js", get(asset_handler))
        .route("/markdown.js", get(asset_handler))
        .route("/i18n-tables.js", get(asset_handler))
        .route("/i18n.js", get(asset_handler))
        .route("/theme.js", get(asset_handler))
        .route("/layout.js", get(asset_handler))
        .route("/settings.js", get(asset_handler))
        .route("/density.js", get(asset_handler))
        .route("/rail.js", get(asset_handler))
        .route("/render.js", get(asset_handler))
        .route("/complete.js", get(asset_handler))
        .route("/delegations.js", get(asset_handler))
        .route("/font-core.woff2", get(asset_handler))
        .route("/font-cjk.woff2", get(asset_handler))
        .route("/app.js", get(asset_handler))
        .route("/style.css", get(asset_handler))
        // Browsers request `/favicon.ico` by default even when the document
        // declares an SVG icon; answering the bare path keeps that probe out
        // of the console instead of a 404 on every page load.
        .route("/favicon.ico", get(favicon_handler))
        .route("/favicon.svg", get(asset_handler))
        .route("/healthz", get(health_handler))
        // Contract 205 / REQ-SHADOW-052: the session-meta face the WebUI reads
        // for the minimal marker and the project-lock banner. Unauthenticated
        // like `/healthz` — it carries the profile word, the debug level and
        // the OTHER live shadow processes on this project (pid / surface /
        // mode / start time — no project root: the face has no token gate and
        // the browser never reads it). No credential and no session content
        // rides it; the lock fields are process facts and the browser is
        // their only consumer.
        .route("/meta", get(meta_handler))
        // REQ-SHADOW-047-SERVE: the process resource snapshot. It carries
        // session runtime data, so it sits behind the SAME token gate as
        // `/ws` (unlike `/healthz` / `/meta`).
        .route(
            "/metrics",
            get(metrics_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        // REQ-SHADOW-DEBUG: the debug rows, on their own channel. Same token
        // gate as `/ws`: a debug row can name a model, a tool and a path.
        .route(
            "/ws/debug",
            get(ws_debug_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        // Contract 192 on the remote surface: the session list and one
        // session's event window. Both carry conversation content — prompts,
        // tool arguments (which can hold file bodies), model names — so they
        // sit behind the SAME token gate as `/ws`. Never a second, weaker
        // check: the history face is the live face's content, replayed.
        // The file tree is a path-READING face: it takes a user-controlled
        // path, so it sits behind the same token gate as `/ws` and every
        // request is resolved against the workspace root before anything is
        // opened.
        .route(
            "/api/workspace/tree",
            get(workspace_tree_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        .route(
            "/api/sessions",
            get(sessions_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        .route(
            "/api/sessions/{id}/events",
            get(session_events_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        // Switching the driven session is a WRITE: it changes which file the
        // next turn appends to, so it takes the token gate AND is the only
        // `/api/sessions` surface that is not a GET.
        // Starting a fresh conversation (the Web UI's "new session"). A
        // WRITE, so it takes the token gate like `/activate`; a turn in flight
        // refuses it (409) instead of clearing the conversation under it.
        .route(
            "/api/sessions",
            axum::routing::post(new_session_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        .route(
            "/api/sessions/{id}/activate",
            axum::routing::post(activate_handler).layer(axum::middleware::from_fn_with_state(
                state.clone(),
                token_auth_middleware,
            )),
        )
        .with_state(state)
}

/// Token gate on `/ws` and `/metrics`, running before the WS upgrade
/// extractor so an unauthenticated request is refused with 401 regardless
/// of upgrade headers (contract 031: never bypass token verification).
async fn token_auth_middleware(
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

/// Binds the serve listener for `addr` without running the router.
///
/// Splitting the bind from the accept loop (SER-5, 批4c1) lets the host
/// print its startup lines only once the port is actually held — a bind
/// failure surfaces before any "serving on" line exists to mislead.
///
/// # Errors
///
/// Returns [`ServeError::Bind`] when the address cannot be bound.
pub async fn bind(addr: SocketAddr) -> Result<tokio::net::TcpListener, ServeError> {
    tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| ServeError::Bind(e.to_string()))
}

/// Runs the server on an already-bound listener until the process stops.
///
/// # Errors
///
/// Returns [`ServeError::Bind`] when the accept loop fails.
pub async fn serve_on(
    listener: tokio::net::TcpListener,
    state: ServeState,
) -> Result<(), ServeError> {
    axum::serve(listener, router(state))
        .await
        .map_err(|e| ServeError::Bind(e.to_string()))?;
    Ok(())
}

/// Binds `addr` and runs the server until the process is stopped.
///
/// Embedder convenience wrapper over [`bind`] + [`serve_on`] (review F8,
/// 批4c1): the CLI face cannot use it — it prints its startup lines between
/// the bind and the accept loop — but an embedder that needs no interim
/// output calls this one face.
///
/// # Errors
///
/// Returns [`ServeError::Bind`] when the address cannot be bound.
pub async fn serve(addr: SocketAddr, state: ServeState) -> Result<(), ServeError> {
    let listener = bind(addr).await?;
    serve_on(listener, state).await
}

async fn metrics_handler(State(state): State<ServeState>) -> impl IntoResponse {
    Json(state.metrics.as_ref().map_or_else(
        || serde_json::json!({ "enabled": false }),
        |source| (source.0)(),
    ))
}

async fn health_handler() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true }))
}

async fn meta_handler(State(state): State<ServeState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "startup_profile": state.startup_profile.as_str(),
        // Additive (the field did not exist before): the Web UI's debug entry
        // exists only for a level that emits rows. Absence in an older client
        // simply keeps the entry hidden.
        "debug_level": state.debug_level.as_str(),
        // REQ-SHADOW-052: structured lock holders, empty when this process is
        // alone. The browser translates the fields; the transport sends no
        // sentence.
        "project_lock": state.project_lock,
    }))
}

/// The list-face row shape (contract 192): the same facts the CLI picker
/// renders, projected for the browser. Every field is read-side metadata; the
/// projection adds nothing the store did not already resolve.
#[derive(serde::Serialize)]
struct SessionRow {
    id: String,
    title: Option<String>,
    title_source: Option<String>,
    first_prompt: Option<String>,
    model: String,
    created_at: String,
    modified: String,
    size: u64,
    event_count: u64,
    closed: bool,
    parent_id: Option<String>,
    /// `oversized` / `corrupt` / `too-new`, or absent on a healthy row — the
    /// store's own words, never re-derived here.
    #[serde(skip_serializing_if = "Option::is_none")]
    degraded: Option<String>,
}

fn session_row(summary: &shadow_rollout::SessionSummary) -> SessionRow {
    SessionRow {
        id: summary.session_id.clone(),
        title: summary.title.as_ref().map(|title| title.title.clone()),
        title_source: summary.title.as_ref().map(|title| title.source.to_owned()),
        first_prompt: summary.first_prompt.clone(),
        model: summary.model.clone(),
        created_at: summary.created_at.to_rfc3339(),
        modified: system_time_rfc3339(summary.modified),
        size: summary.size,
        event_count: summary.event_count,
        closed: summary.closed,
        parent_id: summary.parent_id.clone(),
        degraded: summary.degraded.map(|d| d.reason().to_owned()),
    }
}

/// One `SystemTime` as RFC3339. A pre-epoch mtime is reported as the epoch:
/// the alternative is an error where the only thing at stake is an ordering
/// hint the row already carries in `size` and `event_count`.
fn system_time_rfc3339(time: std::time::SystemTime) -> String {
    let stamp: chrono::DateTime<chrono::Utc> = time.into();
    stamp.to_rfc3339()
}

/// The wire word for one store error. The store's `Display` carries absolute
/// paths (a filesystem map of the operator's machine), so it never reaches a
/// response body.
const fn store_error_kind(error: &shadow_rollout::SessionError) -> &'static str {
    use shadow_rollout::SessionError as E;
    match error {
        E::NotFound { .. } => "not_found",
        E::SessionIdInvalid { .. } => "invalid_session_id",
        E::TooLarge { .. } => "too_large",
        E::VersionTooNew { .. } => "too_new",
        E::Corrupt { .. } => "corrupt",
        E::Io { .. }
        | E::UnknownParent { .. }
        | E::ForkPointRequired { .. }
        | E::ForkChainTooDeep { .. }
        | E::ForkCycle { .. } => "io",
    }
}

/// The HTTP status for one store error: 404 for a missing id, 400 for an id
/// the charset rule refuses (a client-side bug, not a missing session), 413
/// for an over-limit file, 409 for a session that exists but cannot be read
/// (a real operator fact: the row is listed as degraded), 500 otherwise.
const fn store_error_status(error: &shadow_rollout::SessionError) -> StatusCode {
    use shadow_rollout::SessionError as E;
    match error {
        E::NotFound { .. } => StatusCode::NOT_FOUND,
        E::SessionIdInvalid { .. } => StatusCode::BAD_REQUEST,
        E::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
        E::VersionTooNew { .. } | E::Corrupt { .. } => StatusCode::CONFLICT,
        E::Io { .. }
        | E::UnknownParent { .. }
        | E::ForkPointRequired { .. }
        | E::ForkChainTooDeep { .. }
        | E::ForkCycle { .. } => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn store_error_response(error: &shadow_rollout::SessionError) -> axum::response::Response {
    (
        store_error_status(error),
        Json(serde_json::json!({ "error": store_error_kind(error) })),
    )
        .into_response()
}

/// The `503` a store-less entry point answers: "this instance has no session
/// face" is a different operator fact from "that session does not exist", and
/// folding them together would send an operator hunting for a session that is
/// right there.
fn no_session_store() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": "no_session_store" })),
    )
        .into_response()
}

/// The current session id, published for the client so it can tell the driven
/// session from a merely-listed one.
fn current_session_id(state: &ServeState) -> Option<String> {
    let face = state.sessions.as_ref()?;
    // The poison policy has ONE home (`shadow_protocol::lock`, structural
    // guard): recovery is the default because a String id's bytes are never
    // partially written, so reading the last value beats refusing to name the
    // session.
    Some(shadow_protocol::lock::read(face.session.as_ref()).clone())
}

/// `GET /api/sessions` — every session in this store, newest activity first
/// (the store already orders and already degrades the damaged rows).
async fn sessions_handler(State(state): State<ServeState>) -> axum::response::Response {
    let Some(face) = state.sessions.as_ref() else {
        return no_session_store();
    };
    let mut summaries = face.store.session_summaries();
    let current = current_session_id(&state);
    // The list face skips a header-only root session on purpose (every fresh
    // session starts as one). That rule is wrong for exactly one row: the
    // session this process is driving RIGHT NOW — a client joining before the
    // first turn would otherwise see no row for where it is.
    if let Some(current_id) = current.as_deref()
        && !summaries.iter().any(|row| row.session_id == current_id)
        && let Some(row) = face.store.session_summary_including_empty(current_id)
    {
        summaries.insert(0, row);
    }
    let rows: Vec<SessionRow> = summaries.iter().map(session_row).collect();
    Json(serde_json::json!({
        "current_session_id": current,
        "sessions": rows,
    }))
    .into_response()
}

/// The `/api/sessions/{id}/events` query. `limit` is clamped to
/// [`EVENTS_LIMIT_MAX`] by refusal, not truncation: a client asking for
/// 100,000 gets a 400 it can see, not a page that silently is not what it
/// asked for. `before` and `after` are mutually exclusive for the same
/// reason — the wire shape cannot express "both ends at once", and guessing
/// which one the caller meant would page into the wrong window.
#[derive(serde::Deserialize)]
struct EventsQuery {
    limit: Option<usize>,
    before: Option<u64>,
    after: Option<u64>,
}

/// The default page size: enough for a screenful of dense turns, small enough
/// that first paint is one cheap request.
const EVENTS_LIMIT_DEFAULT: usize = 200;

/// The hard page ceiling. A page is rendered, not archived: past this the
/// browser cost dominates and the caller should page, not widen.
const EVENTS_LIMIT_MAX: usize = 500;

/// `GET /api/sessions/{id}/events` — one window of a session's stream.
async fn session_events_handler(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EventsQuery>,
) -> axum::response::Response {
    let Some(face) = state.sessions.as_ref() else {
        return no_session_store();
    };
    let Some(anchor) = events_anchor(&query) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid_query" })),
        )
            .into_response();
    };
    let limit = query.limit.unwrap_or(EVENTS_LIMIT_DEFAULT);
    if limit == 0 || limit > EVENTS_LIMIT_MAX {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid_query" })),
        )
            .into_response();
    }
    let store = Arc::clone(&face.store);
    let read_id = id.clone();
    // The scan is a file read: keep it off the runtime worker so a large
    // session cannot stall the WS fan-out of a running turn.
    let read =
        tokio::task::spawn_blocking(move || store.load_window(&read_id, anchor, limit)).await;
    let window = match read {
        Ok(Ok(window)) => window,
        Ok(Err(error)) => return store_error_response(&error),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "io" })),
            )
                .into_response();
        }
    };
    // Operator projection on the way out (the live frame's rule, contract
    // 181/033): the 033 envelope is addressed to the MODEL, and an inline
    // image reference is a byte payload the browser cannot use. Rendering
    // either one in a browser shows a plain `ls` as `<external-data>`.
    let events: Vec<Event> = window
        .events
        .into_iter()
        .map(project_for_operator)
        .collect();
    Json(serde_json::json!({
        "session_id": id,
        "events": events,
        "first_seq": window.first_seq,
        "last_seq": window.last_seq,
        "has_more_before": window.has_more_before,
        "has_more_after": window.has_more_after,
    }))
    .into_response()
}

/// Resolves the query into a window anchor. `None` means the request is
/// contradictory (`before` and `after` together) — the caller answers 400.
fn events_anchor(query: &EventsQuery) -> Option<WindowAnchor> {
    match (query.before, query.after) {
        (Some(_), Some(_)) => None,
        (Some(before), None) => Some(WindowAnchor::Before(before)),
        (None, Some(after)) => Some(WindowAnchor::After(after)),
        (None, None) => Some(WindowAnchor::Tail),
    }
}

/// `POST /api/sessions/{id}/activate` — switch the driven session.
///
/// This is the one `/api/sessions` surface that WRITES: after it succeeds the
/// next turn appends to `{id}` instead of the previously driven session. The
/// resume semantics themselves live in the injected seed closure (contract
/// 192 lives in the CLI assembly; the transport must not grow a second,
/// weaker copy).
async fn activate_handler(
    State(state): State<ServeState>,
    AxumPath(id): AxumPath<String>,
) -> axum::response::Response {
    // The charset rule runs before the driver sees the id: an escape-shaped
    // id must cost a 400, never a store probe.
    if let Err(error) = shadow_rollout::store::validate_session_id(&id) {
        return store_error_response(&error);
    }
    match state.driver.activate(&id).await {
        Ok(active) => Json(serde_json::json!({
            "session_id": active,
            "current_session_id": current_session_id(&state),
        }))
        .into_response(),
        Err(ActivateError::NotFound(_)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not_found" })),
        )
            .into_response(),
        Err(ActivateError::Busy) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "busy" })),
        )
            .into_response(),
        Err(ActivateError::Seed(_)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "seed_failed" })),
        )
            .into_response(),
        Err(ActivateError::Unavailable) => no_session_store(),
    }
}

/// `POST /api/sessions` — create a fresh session and switch to it.
///
/// The creation semantics (new store file, conversation reset, memory
/// re-wire) live in the driver: the transport must not grow a second, weaker
/// copy of "start a session". The answer names both the new id and the
/// current-session pointer so a client can update from one response.
async fn new_session_handler(State(state): State<ServeState>) -> axum::response::Response {
    match state.driver.new_session().await {
        Ok(created) => Json(serde_json::json!({
            "session_id": created,
            "current_session_id": current_session_id(&state),
        }))
        .into_response(),
        Err(ActivateError::Busy) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "busy" })),
        )
            .into_response(),
        Err(ActivateError::Unavailable) => no_session_store(),
        Err(ActivateError::Seed(reason)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "seed_failed", "reason": reason })),
        )
            .into_response(),
        Err(ActivateError::NotFound(_)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not_found" })),
        )
            .into_response(),
    }
}

/// Depth ceiling for one tree request. A panel renders a few hundred rows;
/// deeper is a mistake or an attack, never a feature.
const TREE_MAX_DEPTH: usize = 4;

/// Entry ceiling for one tree request, across all levels.
const TREE_MAX_ENTRIES: usize = 500;

/// Name-length ceiling. A 255-byte name is the filesystem's own limit; past
/// this the name is not something a person reads.
const TREE_MAX_NAME_BYTES: usize = 255;

/// One row of the tree face. Name and kind only — **never content**: the
/// panel shows structure, and a content field would turn this into a file
/// reader with a different name.
#[derive(serde::Serialize)]
struct TreeEntry {
    name: String,
    /// `file`, `dir`, or `link` (a link is reported as itself, never
    /// followed: following is how one escapes a root).
    kind: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<TreeEntry>,
}

/// The `/api/workspace/tree` query. `path` is relative to the workspace root;
/// `.` (or absent) is the root itself.
#[derive(serde::Deserialize)]
struct TreeQuery {
    path: Option<String>,
    depth: Option<usize>,
}

/// Resolves a request path against the workspace root, refusing anything that
/// could leave it.
///
/// This is the whole security surface of the face, so it is one function with
/// one rule: **the canonicalized target must still be under the canonicalized
/// root**. Three shapes are refused before that check even runs, because they
/// are cheap to reject and expensive to reason about after the fact:
///
/// - an absolute path (`/etc` would be joined onto nothing and escape);
/// - a `..` component (rejecting it outright is simpler than proving every
///   join stays inside, and no legitimate client needs it);
/// - a non-UTF-8 or over-long component.
///
/// A symlink that points outside the root passes the string checks and fails
/// the canonicalized check — which is exactly why the canonicalized check is
/// the judge and the string checks are only early-outs.
fn resolve_tree_path(root: &Path, requested: &str) -> Result<PathBuf, &'static str> {
    if requested.is_empty() {
        return Err("invalid_path");
    }
    let candidate = Path::new(requested);
    if candidate.is_absolute() {
        return Err("invalid_path");
    }
    for component in candidate.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(name) => {
                if name.to_string_lossy().len() > TREE_MAX_NAME_BYTES {
                    return Err("invalid_path");
                }
            }
            // `..`, a root prefix, or a Windows disk prefix: all refused.
            _ => return Err("invalid_path"),
        }
    }
    let joined = root.join(candidate);
    // The judge. A path that does not resolve cannot be served either — and
    // the OS error must not reach the caller (it names absolute paths), so it
    // is logged here and the wire word stays stable.
    let resolved = joined.canonicalize().map_err(|error| {
        tracing::debug!(
            name: "serve.tree.resolve_failed",
            error_message = %error,
            "tree path does not resolve"
        );
        "invalid_path"
    })?;
    if !resolved.starts_with(root) {
        return Err("invalid_path");
    }
    Ok(resolved)
}

/// Walks one directory into rows, bounded by depth and total entries.
///
/// `budget` is shared across the whole walk (not per level): a wide tree at
/// depth 1 and a deep one at depth 4 must both stay bounded.
fn read_tree(
    dir: &Path,
    depth_left: usize,
    budget: &mut usize,
) -> Result<Vec<TreeEntry>, &'static str> {
    let mut rows = Vec::new();
    let reader = std::fs::read_dir(dir).map_err(|error| {
        tracing::warn!(
            name: "serve.tree.read_dir_failed",
            error_message = %error,
            "tree directory cannot be read"
        );
        "io"
    })?;
    let mut entries: Vec<std::fs::DirEntry> = reader.filter_map(Result::ok).collect();
    // Stable order: a panel that reshuffles on every load is unreadable.
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if *budget == 0 {
            return Err("too_many_entries");
        }
        *budget -= 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.len() > TREE_MAX_NAME_BYTES {
            return Err("name_too_long");
        }
        // `file_type` does NOT follow symlinks, which is what we want: a link
        // is reported as a link and never descended into.
        let file_type = entry.file_type().map_err(|error| {
            tracing::warn!(
                name: "serve.tree.entry_type_failed",
                error_message = %error,
                "tree entry type cannot be read"
            );
            "io"
        })?;
        let kind = if file_type.is_symlink() {
            "link"
        } else if file_type.is_dir() {
            "dir"
        } else {
            "file"
        };
        let children = if kind == "dir" && depth_left > 1 {
            read_tree(&entry.path(), depth_left - 1, budget)?
        } else {
            Vec::new()
        };
        rows.push(TreeEntry {
            name,
            kind,
            children,
        });
    }
    Ok(rows)
}

/// `GET /api/workspace/tree` — the right rail's file panel.
async fn workspace_tree_handler(
    State(state): State<ServeState>,
    Query(query): Query<TreeQuery>,
) -> axum::response::Response {
    let Some(face) = state.sessions.as_ref() else {
        return no_session_store();
    };
    let depth = query.depth.unwrap_or(TREE_MAX_DEPTH);
    if depth == 0 || depth > TREE_MAX_DEPTH {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid_query" })),
        )
            .into_response();
    }
    let requested = query.path.unwrap_or_else(|| ".".to_owned());
    let root = face.workspace_root.clone();
    let resolved = match resolve_tree_path(&root, &requested) {
        Ok(path) => path,
        Err(kind) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": kind })),
            )
                .into_response();
        }
    };
    // A directory walk blocks; keep it off the runtime worker so a slow mount
    // cannot stall a running turn's WS fan-out.
    let walk = tokio::task::spawn_blocking(move || {
        let mut budget = TREE_MAX_ENTRIES;
        read_tree(&resolved, depth, &mut budget)
    })
    .await;
    match walk {
        Ok(Ok(entries)) => Json(serde_json::json!({
            "path": requested,
            "entries": entries,
        }))
        .into_response(),
        Ok(Err(kind)) => (
            if kind == "io" {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::BAD_REQUEST
            },
            Json(serde_json::json!({ "error": kind })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "io" })),
        )
            .into_response(),
    }
}

async fn index_handler(State(state): State<ServeState>) -> impl IntoResponse {
    asset_response(&state.assets, "/")
}

/// Answers the browser's unconditional `/favicon.ico` probe with the same
/// SVG document the page declares. Serving it as `image/svg+xml` is valid for
/// the `.ico` path: browsers honour the declared type, and this avoids
/// carrying a second (binary) asset just for the default probe.
async fn favicon_handler(State(state): State<ServeState>) -> impl IntoResponse {
    asset_response(&state.assets, "/favicon.svg")
}

async fn asset_handler(State(state): State<ServeState>, uri: axum::http::Uri) -> impl IntoResponse {
    asset_response(&state.assets, uri.path())
}

fn asset_response(assets: &WebAssets, path: &str) -> axum::response::Response {
    match assets.get(path) {
        Ok(asset) => {
            // The body is a Cow (the index is rebuilt with versioned URLs):
            // cloning is O(1) on the borrowed assets while the index — the
            // one owned case — copies its ~1 KB per page load, and the
            // Cache-Control value rides the asset so the caching policy
            // stays single-sourced in shadow-webui (webui NU-8).
            (
                StatusCode::OK,
                [
                    (axum::http::header::CONTENT_TYPE, asset.mime),
                    (axum::http::header::CACHE_CONTROL, asset.cache_control),
                ],
                asset.body.clone(),
            )
                .into_response()
        }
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
    // Auth already ran in `token_auth_middleware` before the upgrade; this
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

/// The `/ws/debug` socket: one subscribe, one bounded forward loop.
///
/// The channel carries debug rows only — not the conversation stream — so a
/// debug client can never render a turn or answer a gate. A lagged subscriber
/// receives ONE `gap` frame naming the drop count and keeps going: the rows
/// still retained stay receivable, which is the property the file sink's
/// durable copy is for.
async fn ws_debug_handler(
    State(state): State<ServeState>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.max_frame_size(ws_max_message_bytes())
        .max_message_size(ws_max_message_bytes())
        .on_upgrade(move |socket| ws_debug_session(socket, state))
}

async fn ws_debug_session(socket: WebSocket, state: ServeState) {
    let (mut sink, mut stream) = socket.split();
    let Some(bus) = state.debug.clone() else {
        // Nothing to stream (`silent`/`off`): say so once instead of
        // holding an idle socket a client would read as "no events yet".
        let _ = sink
            .send(Message::Text(
                serde_json::json!({
                    "type": "debug_unavailable",
                    "reason": "this session emits no debug rows (level silent/off)",
                })
                .to_string()
                .into(),
            ))
            .await;
        let _ = sink.close().await;
        return;
    };
    let mut rows = bus.subscribe();
    let mut closed = false;
    while !closed {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    // A debug socket is one-way; the client's ping/pong still
                    // flows, and any text frame is simply ignored.
                    Some(Ok(Message::Close(_)) | Err(_)) | None => closed = true,
                    Some(Ok(_)) => {}
                }
            }
            row = rows.recv() => {
                let text = match row {
                    Ok(event) => {
                        let level = shadow_debug::DebugSink::level(&*bus);
                        Some(shadow_debug::frame_json(&event, level))
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(dropped)) => Some(
                        serde_json::json!({
                            "type": "debug_gap",
                            "dropped": dropped,
                        })
                        .to_string(),
                    ),
                    // The sink was dropped: no more rows can arrive.
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
                };
                match text {
                    Some(text) => {
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            closed = true;
                        }
                    }
                    None => closed = true,
                }
            }
        }
    }
    let _ = sink.close().await;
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
fn validate_upload(images: Vec<ImagePart>) -> Result<Vec<(String, String)>, String> {
    if images.len() > UPLOAD_MAX_COUNT {
        return Err(format!(
            "too many images: {} attached, at most {UPLOAD_MAX_COUNT} per message",
            images.len()
        ));
    }
    let mut decoded_images = Vec::with_capacity(images.len());
    // By value (P0-2): the caller gives up the parts, so media type and
    // payload move into the wire pair instead of a second ~5 MB-per-image
    // base64 copy living alongside the queued original.
    for (index, image) in images.into_iter().enumerate() {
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
        decoded_images.push((image.media_type, image.data_base64));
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

/// Aborts the connection's fan-out task when the connection body exits
/// (S2, 2026-10-06 收口评审): without this the task parks on the bus
/// receiver forever after the socket dies, holding the write half and its
/// FD for the process lifetime (the 3a relay-leak shape).
struct FanoutGuard {
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for FanoutGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// One published turn frame: the event plus the id of the connection that
/// published it (S1) — the fan-out's skip key, judged at delivery against
/// the frame's own tag rather than the CURRENT submitter register.
#[derive(Debug, Clone)]
pub struct TurnFrame {
    from: u64,
    event: Event,
}

/// One connection's shared send face (SER-3, 2026-10-05 批3c修订): the
/// WebSocket is SPLIT — the per-connection fan-out task owns event
/// delivery to the sink, and every local face (errors, closes, the fused
/// forward loop's control frames) writes through the shared mutex. The
/// read half stays exclusive to whichever loop is driving (the idle loop,
/// or the fused forward loop during a submission).
type SharedSink =
    std::sync::Arc<tokio::sync::Mutex<futures::stream::SplitSink<WebSocket, Message>>>;

/// The per-connection identity bundle the submit/drain/forward faces take
/// (the send face plus which connection they act for — the submitter-skip
/// key and the driver-deadline injection point).
struct ConnectionFace {
    sender: SharedSink,
    connection_id: u64,
}

/// Sends one frame through the shared sink.
async fn send_ws(sender: &SharedSink, message: axum::extract::ws::Message) -> bool {
    let mut guard = sender.lock().await;
    guard.send(message).await.is_ok()
}

/// Builds one error event (the classified Error vocabulary, both send
/// faces share the construction).
fn build_error_event(state: &ServeState, kind: &str, message: &str) -> Event {
    Event {
        seq: state.next_seq(),
        ts: chrono::Utc::now(),
        turn_id: String::new(),
        kind: shadow_protocol::EventKind::Error {
            kind: kind.to_owned(),
            message: message.to_owned(),
        },
        origin: None,
    }
}

/// Sends one event through the shared sink. Same serialization discipline
/// as the fused-loop face (loud drop, `false` = socket gone).
async fn send_event_shared(sender: &SharedSink, event: Event) -> bool {
    match serde_json::to_string(&ServerFrame::from(event)) {
        Ok(line) => send_ws(sender, Message::Text(line.into())).await,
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

/// The shared-sink face of the error-event builder.
async fn emit_error_shared(
    sender: &SharedSink,
    state: &ServeState,
    kind: &str,
    message: &str,
) -> bool {
    send_event_shared(sender, build_error_event(state, kind, message)).await
}

/// The session-state summary frame body (extracted from the connect face
/// so the fan-out task's turn-boundary replay builds the same shape).
fn session_state_summary(state: &ServeState) -> serde_json::Value {
    // One read of the pair: two calls could straddle a publication and report
    // a used count against a window it never belonged to.
    let (context_used, context_window) = state.driver.context_usage();
    serde_json::json!({
        "type": "session_state",
        // Which session this process currently drives (contract 192 on the
        // remote surface): after an activation, every OTHER connected tab
        // learns the switch from this frame instead of silently appending
        // its next submission to a session its operator is not looking at.
        "current_session_id": current_session_id(state),
        "turn_in_flight": state.driver.is_in_flight(),
        // The composer's context ring (design spec §3.15): the SAME live pair
        // the TUI footer reads (`agent.ctx_snapshot()`), never a re-estimate.
        // `window` is 0 only before the first publication; a client treats a
        // zero window as "unknown" rather than 0% used.
        "context": {
            "used": context_used,
            "window": context_window,
        },
        // The configured effort level, displayed beside the model in the
        // composer. `null` (not "") when unset: an empty string would render
        // as an empty chip, and the client hides the chip on null.
        "effort": state.effort,
        "pending_approval": state.approvals.pending().map(|ask| {
            serde_json::json!({
                "permission_kind": ask.permission_kind,
                "tool": ask.tool,
                "text": ask.text,
            })
        }),
        // Queue revision (2026-10-23): how many asks are waiting, the
        // advertised front included. A client renders `1/N` from it, so the
        // operator knows answering will not end the queue — `pending_approval`
        // alone cannot express a backlog.
        "pending_approval_count": state.approvals.pending_count(),
        "pending_question": state.questions.pending().map(|(call_id, payload)| {
            serde_json::json!({
                "call_id": call_id,
                "questions": payload.questions,
            })
        }),
        // The question queue twin: a serve session can hold more than one
        // parked question once a `task` child parks alongside the parent.
        "pending_question_count": state.questions.pending_count(),
        // The live delegations (detached children included). A detached
        // child's `subagent_start` record never reaches a client — the live
        // channel is re-armed per tool segment — so WITHOUT this poll a
        // background delegation is invisible in the browser while the TUI
        // shows it. Ages are reported in milliseconds from admission so the
        // client does not need a shared clock.
        "delegations": state
            .running_delegations()
            .into_iter()
            .map(|delegation| {
                let elapsed_ms = (chrono::Utc::now() - delegation.started_at)
                    .num_milliseconds()
                    .max(0);
                serde_json::json!({
                    "subagent_id": delegation.subagent_id,
                    "agent_name": delegation.agent_name,
                    "parent_call_id": delegation.parent_call_id,
                    "elapsed_ms": u64::try_from(elapsed_ms).unwrap_or(0),
                })
            })
            .collect::<Vec<_>>(),
        // The composer's `/` menu (see `ServeState::slash_catalog`). Only
        // commands this face can actually dispatch are listed: the menu and
        // the submit path read the SAME catalog, so an entry the server would
        // refuse never appears.
        "slash": state
            .slash_catalog
            .iter()
            .map(|(name, description)| serde_json::json!({
                "name": name,
                "description": description,
            }))
            .collect::<Vec<_>>(),
    })
}

/// Spawns the connection's fan-out task (SER-3/SER-4, 2026-10-05 批3c修订):
/// forwards every published event to THIS connection's socket, replays the
/// session-state summary on the turn-boundary refresh, and reports a
/// broadcast lag as a gap frame (never silence). The submitting
/// connection skips its own turn's frames (they arrive through its fused
/// forward loop). A failed send ends the task — the socket is gone.
fn spawn_event_fanout(
    state: &ServeState,
    sender: SharedSink,
    connection_id: u64,
    mut events: tokio::sync::broadcast::Receiver<TurnFrame>,
    mut refresh: tokio::sync::broadcast::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        // The delegation liveness tick. A background child produces NO
        // frames of its own (its start record never reaches a client — the
        // live channel is re-armed per tool segment), so without a tick its
        // row would appear on one refresh and then stay "running" forever
        // after the child finished: measured, a 20 s child produced two
        // frames with `n=1` and none with `n=0`. One second is the resolution
        // a status band needs; the tick only EMITS while work is live, so an
        // idle session pays a timer wake-up and no frame.
        let mut band_published = false;
        let mut delegation_tick = tokio::time::interval(std::time::Duration::from_secs(1));
        delegation_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            // Biased: the event ring drains before the boundary refresh is
            // processed — the replayed summary never overtakes the
            // turn_completed frame it follows.
            tokio::select! {
                biased;
                delivery = events.recv() => match delivery {
                    Ok(frame) => {
                        // S1 (2026-10-06 收口评审): the skip judges the
                        // frame's PUBLISH-TIME tag — the submitting
                        // connection received every frame of its own turn
                        // through its fused forward loop; everyone else's
                        // frames forward regardless of which turn is live
                        // NOW, so a slow connection's cross-turn backlog
                        // neither drops nor duplicates.
                        if frame.from == connection_id {
                            continue;
                        }
                        if !send_event_shared(&sender, frame.event).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        // S5 (2026-10-06 收口评审): a gap on the submitting
                        // connection's own fan-out is noise (its fused loop
                        // delivered everything locally) — skipped like its
                        // frames. The gap frame's kind matches the driver's
                        // stream-lagged vocabulary (one wire word per
                        // semantic).
                        if state.current_submitter.load(Ordering::SeqCst) == connection_id {
                            continue;
                        }
                        let gap = Event {
                            seq: 0,
                            ts: chrono::Utc::now(),
                            turn_id: "stream".to_owned(),
                            kind: shadow_protocol::EventKind::Error {
                                kind: "stream_lagged".to_owned(),
                                message: format!(
                                    "fan-out lagged: {skipped} event(s) skipped; the session file keeps the full stream"
                                ),
                            },
                            origin: None,
                        };
                        if !send_event_shared(&sender, gap).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                _ = refresh.recv() => {
                    let summary = session_state_summary(&state);
                    if !send_ws(&sender, Message::Text(summary.to_string().into()))
                        .await
                    {
                        break;
                    }
                },
                _ = delegation_tick.tick() => {
                    // Publish only while something is running, and once more
                    // on the tick that follows the last child (so the band
                    // clears). Tracked per connection because each connection
                    // owns its own frame stream.
                    let running = state.running_delegations().len();
                    if running == 0 && !band_published {
                        continue;
                    }
                    band_published = running > 0;
                    let summary = session_state_summary(&state);
                    if !send_ws(&sender, Message::Text(summary.to_string().into()))
                        .await
                    {
                        break;
                    }
                }
            }
        }
    })
}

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
async fn ws_session(socket: WebSocket, state: ServeState) {
    // The connection-lifetime guard (contract 231): counts the connection
    // for the disconnect-cancels face and covers every exit path below.
    let _connection = ConnectionGuard::new(&state);
    // SER-3 (2026-10-05 批3c修订): the socket splits — the fan-out task owns
    // event delivery (and the turn-boundary session_state replay), the read
    // half stays with the idle loop / the fused forward loop, and every
    // local frame goes through the shared sink.
    let connection_id = state
        .next_connection
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    let (ws_sender, mut ws_receiver) = socket.split();
    let sender: SharedSink = std::sync::Arc::new(tokio::sync::Mutex::new(ws_sender));
    // S4 (2026-10-06 收口评审): the bus/refresh subscriptions arm BEFORE the
    // summary is sent — no published frame can race the subscription — while
    // the delivery task starts only AFTER the summary (the summary keeps its
    // before-any-event-frame guarantee, and the buffered subscriptions hold
    // anything published in between).
    let events = state.events.subscribe();
    let refresh = state.refresh.subscribe();
    // S2 (2026-10-06 收口评审): the fan-out handle rides an abort-on-drop
    // guard scoped to THIS connection body — every exit path below tears the
    // task down with the socket, instead of leaving a task + write half + FD
    // parked on recv() for the process lifetime (the 3a relay-leak shape).
    // Held (never read): its Drop aborts the task on every exit path.
    let _fanout_guard = FanoutGuard {
        handle: spawn_event_fanout(
            &state,
            std::sync::Arc::clone(&sender),
            connection_id,
            events,
            refresh,
        ),
    };
    let face = ConnectionFace {
        sender: std::sync::Arc::clone(&sender),
        connection_id,
    };
    // The session-state summary frame (contract 231): sent ONCE after the
    // upgrade, before any event frame, so a reconnecting client restores
    // its button state and re-renders a pending ask instead of staring at
    // a desynced UI (the WU-9 control-face fix). A control frame, not a
    // `ServerFrame` — it is not a session event and takes no session
    // ordinal.
    let summary = session_state_summary(&state);
    if !send_ws(&sender, Message::Text(summary.to_string().into())).await {
        return;
    }

    loop {
        let frame = match tokio::time::timeout(WS_IDLE_TIMEOUT, ws_receiver.next()).await {
            Ok(Some(frame)) => frame,
            // Clean close or recv-end: session over.
            Ok(None) => return,
            // Idle past the deadline: drop the zombie connection.
            Err(_) => {
                tracing::warn!(name: "serve.ws.idle_timeout", "ws connection idle, closing");
                let _ = send_ws(&sender, Message::Close(None)).await;
                return;
            }
        };
        let frame = match frame {
            Ok(frame) => frame,
            Err(e) => {
                emit_error_shared(&sender, &state, "ws_transport", &e.to_string()).await;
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
                        if submit_queued_text(
                            &face,
                            &mut ws_receiver,
                            &state,
                            &text,
                            Vec::new(),
                            &mut queued,
                        )
                        .await
                            || !drain_queued_submissions(
                                &face,
                                &mut ws_receiver,
                                &state,
                                &mut queued,
                            )
                            .await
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
                            && !emit_error_shared(&sender, &state, "question", &reason).await
                        {
                            return;
                        }
                    }
                    Ok(ClientMessage::UserInputImage { text, images }) => {
                        // The caps run BEFORE any turn claims the slot
                        // (contract 181): a rejected upload is an error frame
                        // on the existing Error vocabulary, never a turn.
                        let mut queued = Vec::new();
                        if handle_image_input(
                            &face,
                            &mut ws_receiver,
                            &state,
                            &text,
                            images,
                            &mut queued,
                        )
                        .await
                            || !drain_queued_submissions(
                                &face,
                                &mut ws_receiver,
                                &state,
                                &mut queued,
                            )
                            .await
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
                            && !emit_error_shared(
                                &sender,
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
                        emit_error_shared(&sender, &state, "ws_protocol", &e.to_string()).await;
                        let _ = send_ws(&sender, Message::Close(None)).await;
                        return;
                    }
                }
            }
            Message::Binary(_) => {
                emit_error_shared(
                    &sender,
                    &state,
                    "ws_protocol",
                    "binary frames are not part of the protocol",
                )
                .await;
                let _ = send_ws(&sender, Message::Close(None)).await;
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
///
/// The same frame-face rule strips the contract-033 data-boundary envelope
/// from an inline tool result: the envelope is addressed to the MODEL, and
/// the browser is an operator surface — rendering it there showed a plain
/// `ls` as `<external-data>`. The persisted event is untouched (this
/// projection runs on the outbound frame only), so the model-facing body the
/// session JSONL carries keeps its envelope.
fn renumber(mut event: Event, state: &ServeState) -> Event {
    event.seq = state.next_seq();
    project_for_operator(event)
}

/// The operator projection an outbound frame carries: the 033 data-boundary
/// envelope is addressed to the MODEL (rendering it in a browser showed a
/// plain `ls` as `<external-data>`), an inline image reference becomes the
/// byte-free summary the browser can actually render, and an uploaded image
/// payload strips to nothing (it is already on the session file).
///
/// One implementation, two surfaces: the live frame ([`renumber`]) and the
/// history replay both call this, so a replayed turn looks exactly like the
/// turn did live. The PERSISTED event is never touched — this runs on the
/// way out only.
fn project_for_operator(mut event: Event) -> Event {
    match &mut event.kind {
        EventKind::ToolResult {
            reference: reference @ shadow_protocol::ToolResultRef::Image { .. },
            ..
        } => {
            let summary = reference.display_text();
            *reference = shadow_protocol::ToolResultRef::Inline(summary);
        }
        EventKind::ToolResult {
            reference: shadow_protocol::ToolResultRef::Inline(text),
            ..
        } => {
            *text = shadow_protocol::display_result_body(text);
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
    face: &ConnectionFace,
    receiver: &mut futures::stream::SplitStream<WebSocket>,
    state: &ServeState,
    text: &str,
    images: Vec<ImagePart>,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    match validate_upload(images) {
        Err(reason) => !emit_error_shared(&face.sender, state, "invalid_prompt", &reason).await,
        Ok(decoded) => submit_queued_text(face, receiver, state, text, decoded, queued).await,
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
    // Queue revision (2026-10-23): drain every parked question, not just the
    // front — a queued ask left behind would keep the session Busy and be
    // advertised to the next reconnecting client.
    while state
        .questions
        .resolve(shadow_protocol::QuestionOutcome::Declined)
        .is_some()
    {}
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
fn approval_decision(allow: bool) -> shadow_core::toolkit::Approval {
    if allow {
        shadow_core::toolkit::Approval::Allow
    } else {
        shadow_core::toolkit::Approval::Deny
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
    face: &ConnectionFace,
    receiver: &mut futures::stream::SplitStream<WebSocket>,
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
            maybe_event = stream.next() => if let Some(event) = maybe_event {
                    completed = completed
                        || matches!(event.kind, EventKind::TurnCompleted { .. });
                    // SER-3 (2026-10-05 批3c修订): the renumbered frame is
                    // PUBLISHED to the session bus tagged with THIS
                    // connection's id — every other connection's fan-out
                    // task forwards it to its own socket. The tag rides the
                    // FRAME (S1, 2026-10-06 收口评审): the fan-out skips by
                    // publish-time ownership, never by the consume-time
                    // submitter register, so a slow connection's cross-turn
                    // backlog can neither drop nor duplicate frames.
                    let frame_event = renumber(event, state);
                    let _unused = state
                        .events
                        .send(TurnFrame {
                            from: face.connection_id,
                            event: frame_event.clone(),
                        });
                    // A usage round is exactly when the context grew: push a
                    // fresh summary so every connection's context ring moves
                    // DURING the turn, not only at its boundary (design spec
                    // §3.15). Measured cost: one extra control frame per
                    // provider request round.
                    if matches!(frame_event.kind, shadow_protocol::EventKind::TurnUsage { .. }) {
                        let _unused = state.refresh.send(());
                    }
                    // The refresh itself rides the stream-end arm below:
                    // the summary reads `is_in_flight`, which only drops
                    // when the driver task (turn + persistence) ends.
                    if !send_event_shared(&face.sender, frame_event).await {
                        decline_parked_question(state);
                        return false;
                    }
                }
                else {
                    // The stream closes when the driver task ends (turn +
                    // persistence): the lease is free, so the replayed
                    // summary reports the IDLE truth. A stream that ends
                    // WITHOUT its boundary — the bounded forwarder's
                    // terminal give-up against a wedged sink, or a mid-turn
                    // harness drop at shutdown — is a protocol violation
                    // for this connection: close it, so the client sees a
                    // fast, visible end instead of an open, silent socket
                    // (the reconnect `session_state` summary is the
                    // recovery path; the suite-time guard keeps every
                    // client read bounded either way).
                    if completed {
                        let _unused = state.refresh.send(());
                        return true;
                    }
                    decline_parked_question(state);
                    return false;
                },
            frame = receiver.next() => match frame {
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
                                && !emit_error_shared(&face.sender, state, "question", &reason)
                                    .await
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
                                && !emit_error_shared(
                                    &face.sender,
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
                                && !emit_error_shared(
                                    &face.sender,
                                    state,
                                    "approval",
                                    "no approval is pending",
                                )
                                .await
                            {
                                decline_parked_question(state);
                                return false;
                            }
                        }
                        Err(e) => {
                            emit_error_shared(&face.sender, state, "ws_protocol", &e.to_string())
                                .await;
                            let _ = send_ws(&face.sender, Message::Close(None)).await;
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
                    emit_error_shared(
                        &face.sender,
                        state,
                        "ws_protocol",
                        "binary frames are not part of the protocol",
                    )
                    .await;
                    let _ = send_ws(&face.sender, Message::Close(None)).await;
                    decline_parked_question(state);
                    return false;
                }
                Some(Err(e)) => {
                    emit_error_shared(&face.sender, state, "ws_transport", &e.to_string()).await;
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
    face: &ConnectionFace,
    receiver: &mut futures::stream::SplitStream<WebSocket>,
    state: &ServeState,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    let mut index = 0;
    while index < queued.len() {
        // Take the entry instead of cloning it (P0-2): an image submission
        // carries up to four ~5 MB base64 payloads, and the clone existed
        // only to satisfy the mutable borrow of `queued` below. The
        // vacated slot is never re-read — the walk only advances and the
        // vec is cleared at the end.
        let submission =
            std::mem::replace(&mut queued[index], QueuedSubmission::Text(String::new()));
        index += 1;
        let gone = match submission {
            QueuedSubmission::Text(text) => {
                !submit_queued_text(face, receiver, state, &text, Vec::new(), queued).await
            }
            QueuedSubmission::Image(text, images) => {
                handle_image_input(face, receiver, state, &text, images, queued).await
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
    face: &ConnectionFace,
    receiver: &mut futures::stream::SplitStream<WebSocket>,
    state: &ServeState,
    text: &str,
    images: Vec<(String, String)>,
    queued: &mut Vec<QueuedSubmission>,
) -> bool {
    match state.driver.try_submit(text, images).await {
        Ok(mut stream) => {
            // SER-3: THIS connection drives the fused forward loop — its id
            // rides the bus-skip so its fan-out task never double-delivers.
            state
                .current_submitter
                .store(face.connection_id, Ordering::SeqCst);
            !forward_stream_and_answers(face, receiver, state, &mut stream, queued).await
        }
        Err(submit_error) => {
            !emit_error_shared(
                &face.sender,
                state,
                submit_error.kind(),
                submit_error.message(),
            )
            .await
        }
    }
}

/// Emits an `error` event frame on the socket, drawing `seq` from the
/// session-wide counter (error frames share the session order with normal
/// frames — contract 123 single-source seq). Returns `false` when the
/// socket is gone so the caller stops driving the connection.
impl From<Event> for ServerFrame {
    fn from(event: Event) -> Self {
        let type_name = event.kind.type_name().to_owned();
        Self { event, type_name }
    }
}

#[cfg(test)]
mod asset_response_tests {
    //! The response-level face of the embedded assets (webui NU-8): the
    //! Cache-Control value rides the asset itself, so the caching policy
    //! stays single-sourced in shadow-webui and the server only copies it
    //! through.

    use super::*;

    #[test]
    fn test_asset_response_carries_cache_control_from_the_asset() {
        let assets = WebAssets::embedded();
        let index = asset_response(&assets, "/");
        assert_eq!(
            index
                .headers()
                .get(axum::http::header::CACHE_CONTROL)
                .expect("index cache header"),
            "no-cache",
            "the index must revalidate so page loads carry current hashes"
        );
        let script = asset_response(&assets, "/app.js");
        assert_eq!(
            script
                .headers()
                .get(axum::http::header::CACHE_CONTROL)
                .expect("script cache header"),
            "public, max-age=31536000, immutable",
            "the versioned script caches long"
        );
        assert_eq!(
            script
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .expect("content type"),
            "application/javascript; charset=utf-8",
            "the content-type face is unchanged"
        );
    }
}
