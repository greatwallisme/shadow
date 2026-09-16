//! LSP manager (contract 203): the multi-server orchestration layer.
//!
//! - Extension routing: lowercase extension → server name, FIRST registration
//!   wins, later declarers produce a conflict warning and never route
//!   (the CC `plugins/3090.js` behavior).
//! - Lazy spawn (D5 定夺): building the manager only builds the route table;
//!   the first file access that hits a route spawns the server and handshakes.
//! - Document LRU (default 50): opening beyond the cap evicts the oldest
//!   document with a compensating `didClose`; an evicted document re-opens on
//!   its next access.
//! - Crash restarts: `restart_on_crash` (default true) with `max_restarts`
//!   (default 3) budgeted per server; exhausting the budget flips the server
//!   to a permanent error. Manual restarts count separately — the two
//!   counters never mix.
//! - A single server's start failure is isolated: it flips to the permanent
//!   error state (subsequent accesses fast-fail) while other servers serve
//!   their routes undisturbed.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;

use crate::client::{ClientState, LspClient, LspClientConfig};
use crate::connection::Connection;
use crate::diagnostics::DiagnosticsBuffer;
use crate::error::LspError;
use crate::protocol::PublishDiagnostics;

/// The file-size guard (contract 203 已定决策): opening a file larger than
/// this refuses BEFORE any `didOpen` is sent.
pub const MAX_FILE_BYTES: u64 = 10_000_000;

/// Locks a std mutex, recovering from poisoning (codebase-wide discipline).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Per-server configuration at the manager layer (mapped from
/// `shadow_config::LspServerEntry` by the CLI wiring face, or built directly
/// in tests).
#[derive(Debug, Clone)]
pub struct LspServerConfig {
    /// Server name used in routing, status faces and errors.
    pub name: String,
    /// Server argv.
    pub command: Vec<String>,
    /// Extra child-process environment variables.
    pub env: Vec<(String, String)>,
    /// Extension (lowercase, no dot) → languageId.
    pub extension_to_language: HashMap<String, String>,
    /// Whether this server's diagnostics reach the model context.
    pub diagnostics: bool,
    /// Handshake deadline.
    pub startup_timeout: Duration,
    /// Graceful-stop deadline before a force kill.
    pub shutdown_timeout: Duration,
    /// Whether a crashed server restarts.
    pub restart_on_crash: bool,
    /// Crash-restart budget.
    pub max_restarts: u32,
    /// Verbatim handshake `initializationOptions`.
    pub initialization_options: Option<Value>,
    /// Verbatim settings (pushed after start + answered on `workspace/configuration`).
    pub settings: Option<Value>,
}

impl LspServerConfig {
    /// A config with contract defaults for `name` + `command` + extension map.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        command: Vec<String>,
        extension_to_language: Vec<(String, String)>,
    ) -> Self {
        Self {
            name: name.into(),
            command,
            env: Vec::new(),
            extension_to_language: extension_to_language.into_iter().collect(),
            diagnostics: true,
            startup_timeout: crate::client::DEFAULT_STARTUP_TIMEOUT,
            shutdown_timeout: crate::client::DEFAULT_SHUTDOWN_TIMEOUT,
            restart_on_crash: true,
            max_restarts: 3,
            initialization_options: None,
            settings: None,
        }
    }

    /// Sets the extra child environment.
    #[must_use]
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    /// Sets the diagnostics switch.
    #[must_use]
    pub fn with_diagnostics(mut self, diagnostics: bool) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    /// Sets the handshake deadline.
    #[must_use]
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Sets the graceful-stop deadline.
    #[must_use]
    pub fn with_shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Sets the crash-restart switch.
    #[must_use]
    pub fn with_restart_on_crash(mut self, restart: bool) -> Self {
        self.restart_on_crash = restart;
        self
    }

    /// Sets the crash-restart budget.
    #[must_use]
    pub fn with_max_restarts(mut self, max_restarts: u32) -> Self {
        self.max_restarts = max_restarts;
        self
    }

    /// Sets the handshake `initializationOptions`.
    #[must_use]
    pub fn with_initialization_options(mut self, options: Value) -> Self {
        self.initialization_options = Some(options);
        self
    }

    /// Sets the server settings.
    #[must_use]
    pub fn with_settings(mut self, settings: Value) -> Self {
        self.settings = Some(settings);
        self
    }
}

/// The manager-side lifecycle of one server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspServerState {
    /// Declared but never started (lazy spawn).
    NotStarted,
    /// A client is attached (check `client_active` for its liveness).
    Ready,
    /// Gracefully stopped (`shutdown_all`): never revived implicitly — a
    /// late call errors instead of being misread as a crash and burning
    /// restart budget on an orphan (review round C9); only `restart_server`
    /// brings it back.
    Stopped,
    /// Permanently failed: a start failure, or the crash budget exhausted,
    /// or a crash with `restart_on_crash = false`. Every access fast-fails.
    Failed,
}

/// The observable per-server status face (contract 203 可观测决策; the 204
/// diagnostics-failure counter lives here too).
#[derive(Debug, Clone)]
pub struct ServerStatus {
    /// Server name.
    pub name: String,
    /// The manager-side lifecycle state.
    pub state: LspServerState,
    /// Whether the attached client's connection is live.
    pub client_active: bool,
    /// Crash-triggered restarts used.
    pub crash_restarts: u32,
    /// Operator-triggered restarts used (independent budget).
    pub manual_restarts: u32,
    /// Diagnostics-callback failures observed (contract 204 可观测).
    pub diagnostics_failures: u64,
    /// The permanent-failure reason, when failed.
    pub error: Option<String>,
}

/// The per-server slot: the client (once started), the failure record and
/// the independent restart counters, all behind one start lock so
/// concurrent first-accesses never double-spawn.
struct ServerSlot {
    state: Mutex<SlotState>,
    start_lock: tokio::sync::Mutex<()>,
    crash_restarts: AtomicU32,
    manual_restarts: AtomicU32,
    /// The diagnostics-callback failure counter, behind an `Arc` so the
    /// client callbacks (which must be `'static`) can increment it
    /// (contract 204 可观测).
    diagnostics_failures: Arc<AtomicU64>,
}

impl std::fmt::Debug for ServerSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerSlot").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
enum SlotState {
    NotStarted,
    Ready(Arc<LspClient>),
    /// Gracefully stopped; never implicitly restarted (review round C9).
    Stopped,
    Failed { error: String },
}

/// One open document tracked by the LRU.
#[derive(Debug, Clone)]
struct OpenDoc {
    uri: String,
    server: String,
}

/// The manager-wide document LRU: oldest at the front.
#[derive(Debug, Default)]
struct DocumentLru {
    order: VecDeque<String>,
    docs: HashMap<String, OpenDoc>,
}

/// Per-document open mutexes (review round C3): the check-open-register
/// sequence in `open_document` spans awaits, so two concurrency-safe tool
/// calls hitting the same cold file would both send a didOpen — an LSP
/// protocol violation. Entries are tiny and bounded by the workspace's
/// distinct routed-file count; they persist for the manager's lifetime
/// (a re-open reuses the same mutex), which keeps the lock table simple.
type OpenLocks = HashMap<String, Arc<tokio::sync::Mutex<()>>>;

impl DocumentLru {
    /// Whether the uri is open; refreshes its recency.
    fn touch(&mut self, uri: &str) -> Option<OpenDoc> {
        let doc = self.docs.get(uri)?.clone();
        self.order.retain(|key| key.as_str() != uri);
        self.order.push_back(uri.to_owned());
        Some(doc)
    }

    /// Inserts a freshly opened document; returns the evicted doc when the
    /// insert pushes the map beyond `max`.
    fn insert(&mut self, uri: String, server: String, max: usize) -> Option<OpenDoc> {
        self.order.retain(|key| key.as_str() != uri.as_str());
        self.order.push_back(uri.clone());
        self.docs.insert(uri.clone(), OpenDoc { uri, server });
        if self.docs.len() > max {
            let oldest = self.order.pop_front()?;
            return self.docs.remove(&oldest);
        }
        None
    }

    /// Drops every document of one server (a restarted server never saw
    /// them; no compensating `didClose` is possible).
    fn purge_server(&mut self, server: &str) {
        self.order
            .retain(|uri| self.docs.get(uri).is_some_and(|doc| doc.server != server));
        self.docs.retain(|_, doc| doc.server != server);
    }
}

/// An opened document handle: the routed server client plus the uri.
#[derive(Debug, Clone)]
pub struct OpenDocument {
    /// The document's `file://` URI.
    pub uri: String,
    /// The filesystem path.
    pub path: PathBuf,
    /// The routing server name.
    pub server: String,
    /// The server client the document is open on.
    pub client: Arc<LspClient>,
}

/// The diagnostics listener the host may install on top of the manager's
/// own turn-boundary buffer (server name + payload). `Err` records a
/// diagnostics-callback failure on the server's status face (contract 204
/// 可观测: the counter is queryable per server); per-server
/// `diagnostics = false` servers never invoke it.
pub type DiagnosticsListener =
    Arc<dyn Fn(&str, &PublishDiagnostics) -> Result<(), String> + Send + Sync>;

/// The multi-server manager.
pub struct LspManager {
    servers: HashMap<String, LspServerConfig>,
    /// Declaration order (stable for `any_client` and status listings).
    order: Vec<String>,
    route: HashMap<String, String>,
    conflicts: Vec<String>,
    slots: HashMap<String, ServerSlot>,
    documents: Mutex<DocumentLru>,
    /// Per-URI open mutexes shared by `open_document` and `sync_edited_file`
    /// (one lock face for both entries, review rounds C3/C4).
    open_locks: Mutex<OpenLocks>,
    max_open_documents: usize,
    diagnostics_listener: Mutex<Option<DiagnosticsListener>>,
    /// The turn-boundary diagnostics buffer (contract 204): every
    /// diagnostics-enabled server's pushes land here; the main loop drains
    /// it at turn boundaries through the [`shadow_core::tools::LspDiagnosticsSource`]
    /// face. The `Arc` lets the per-client callbacks (which must be
    /// `'static`) share the one buffer.
    diagnostics_buffer: Arc<Mutex<DiagnosticsBuffer>>,
}

impl std::fmt::Debug for LspManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspManager")
            .field("servers", &self.order)
            .field("max_open_documents", &self.max_open_documents)
            .finish_non_exhaustive()
    }
}

impl LspManager {
    /// Builds the route table only (lazy spawn: NO process starts here).
    /// Same-extension conflicts resolve first-registration-wins with a
    /// warning per loser (contract 203 路由决策).
    #[must_use]
    pub fn new(servers: Vec<LspServerConfig>, max_open_documents: usize) -> Self {
        let mut route = HashMap::new();
        let mut conflicts = Vec::new();
        let mut configs = HashMap::new();
        let mut slots = HashMap::new();
        let mut order = Vec::with_capacity(servers.len());
        for server in servers {
            for extension in server.extension_to_language.keys() {
                if let Some(first) = route.get(extension) {
                    conflicts.push(format!(
                        "lsp extension conflict: `.{extension}` already routes to server `{first}`; \
                         server `{}`'s declaration for it is ignored (first registration wins)",
                        server.name
                    ));
                } else {
                    route.insert(extension.clone(), server.name.clone());
                }
            }
            order.push(server.name.clone());
            slots.insert(
                server.name.clone(),
                ServerSlot {
                    state: Mutex::new(SlotState::NotStarted),
                    start_lock: tokio::sync::Mutex::new(()),
                    crash_restarts: AtomicU32::new(0),
                    manual_restarts: AtomicU32::new(0),
                    diagnostics_failures: Arc::new(AtomicU64::new(0)),
                },
            );
            configs.insert(server.name.clone(), server);
        }
        Self {
            servers: configs,
            order,
            route,
            conflicts,
            slots,
            documents: Mutex::new(DocumentLru::default()),
            open_locks: Mutex::new(HashMap::new()),
            max_open_documents,
            diagnostics_listener: Mutex::new(None),
            diagnostics_buffer: Arc::new(Mutex::new(DiagnosticsBuffer::new())),
        }
    }

    /// Extension-conflict warnings produced while building the route table.
    #[must_use]
    pub fn conflict_warnings(&self) -> &[String] {
        &self.conflicts
    }

    /// Installs the diagnostics listener (the 204 layer's entry point).
    pub fn set_diagnostics_listener(&self, listener: DiagnosticsListener) {
        *lock(&self.diagnostics_listener) = Some(listener);
    }

    /// Records a diagnostics-callback failure on one server (contract 204
    /// 可观测: the failure counter is queryable per server).
    pub fn record_diagnostics_failure(&self, server: &str) {
        if let Some(slot) = self.slots.get(server) {
            slot.diagnostics_failures.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Whether any declared server routes `path`'s extension (the 204
    /// edit-hook zero-cost skip for unrouted files).
    #[must_use]
    pub fn routes_file(&self, path: &Path) -> bool {
        extension_of(path).is_some_and(|extension| self.route.contains_key(extension.as_str()))
    }

    /// The declared server names, in declaration order.
    #[must_use]
    pub fn server_names(&self) -> &[String] {
        &self.order
    }

    /// The per-server status face.
    #[must_use]
    pub fn server_status(&self, name: &str) -> Option<ServerStatus> {
        let slot = self.slots.get(name)?;
        let (state, client_active, error) = match &*lock(&slot.state) {
            SlotState::NotStarted => (LspServerState::NotStarted, false, None),
            SlotState::Ready(client) => (
                LspServerState::Ready,
                client.state() == ClientState::Active,
                None,
            ),
            SlotState::Stopped => (LspServerState::Stopped, false, None),
            SlotState::Failed { error } => (LspServerState::Failed, false, Some(error.clone())),
        };
        Some(ServerStatus {
            name: name.to_owned(),
            state,
            client_active,
            crash_restarts: slot.crash_restarts.load(Ordering::Relaxed),
            manual_restarts: slot.manual_restarts.load(Ordering::Relaxed),
            diagnostics_failures: slot.diagnostics_failures.load(Ordering::Relaxed),
            error,
        })
    }

    /// Opens a document for the position-based operations: routes by
    /// extension, enforces the 10MB guard BEFORE any spawn or `didOpen`,
    /// lazily starts the server, and tracks the document in the LRU
    /// (evicting the oldest with a compensating `didClose` beyond the cap).
    /// The whole check-open-register sequence runs under the URI's open
    /// mutex so concurrent calls cannot double-`didOpen` (review round C3).
    ///
    /// # Errors
    ///
    /// Usage when no server routes the extension, the file is too large or
    /// unreadable; the server-layer error when the start fails.
    pub async fn open_document(&self, path: &Path) -> Result<OpenDocument, LspError> {
        let extension = extension_of(path).ok_or_else(|| {
            usage_error(format!(
                "path `{}` has no extension any lsp server routes",
                path.display()
            ))
        })?;
        let server = self.route.get(extension.as_str()).cloned().ok_or_else(|| {
            usage_error(format!(
                "no lsp server declared for extension `.{extension}` (path `{}`)",
                path.display()
            ))
        })?;
        let uri = uri_for_path(path);
        // The size gate fires BEFORE any spawn and before any didOpen
        // (contract 203 超大文件场景): a cold session must never pay a full
        // server start only to reject the file afterwards.
        let metadata = tokio::fs::metadata(path).await.map_err(|source| {
            usage_error(format!("cannot stat `{}`: {source}", path.display()))
        })?;
        if metadata.len() > MAX_FILE_BYTES {
            return Err(usage_error(format!(
                "file `{}` is {} bytes, above the {} byte limit",
                path.display(),
                metadata.len(),
                MAX_FILE_BYTES
            )));
        }
        // ensure_started runs BEFORE the LRU touch: a crash restart purges
        // the server's stale document records (the new instance never saw
        // them), so the touch after it can only hit a document the CURRENT
        // client really has open. Touching first would return a handle
        // opened on a dead server instance and skip the re-open.
        let client = self.ensure_started(&server).await?;
        let open_mutex = self.open_mutex(&uri);
        let _open_guard = open_mutex.lock().await;
        let touched = lock(&self.documents).touch(&uri);
        if let Some(doc) = touched {
            // LRU hit on the live client: refresh recency, no re-open.
            return Ok(OpenDocument {
                uri,
                path: path.to_path_buf(),
                server: doc.server,
                client,
            });
        }
        let language_id = self
            .servers
            .get(&server)
            .and_then(|config| config.extension_to_language.get(extension.as_str()))
            .map_or("plaintext", String::as_str);
        let text = tokio::fs::read_to_string(path).await.map_err(|source| {
            usage_error(format!("cannot read `{}`: {source}", path.display()))
        })?;
        client.did_open(&uri, language_id, &text).await?;
        let evicted =
            lock(&self.documents).insert(uri.clone(), server.clone(), self.max_open_documents);
        if let Some(evicted) = evicted
            && let Some(SlotState::Ready(client)) = self
                .slots
                .get(&evicted.server)
                .map(|slot| lock(&slot.state).clone())
        {
            // The eviction's compensating didClose is best-effort: a
            // dead server is already tearing its documents down.
            let _ = client.did_close(&evicted.uri).await;
        }
        Ok(OpenDocument {
            uri,
            path: path.to_path_buf(),
            server,
            client,
        })
    }

    /// The per-URI open mutex handle (review round C3), shared with
    /// `sync_edited_file`. Callers lock the returned mutex across their
    /// check-open-register window (held across awaits by design).
    fn open_mutex(&self, uri: &str) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(lock(&self.open_locks).entry(uri.to_owned()).or_default())
    }

    /// A client for the file-less operations (`workspace/symbol` without a
    /// `file_path`): any live server, else the declared servers are started
    /// lazily in declaration order until one comes up (contract 203 修正 CC
    /// 的 file_path 强制绑定; review round C10 — the fallback walks the whole
    /// order, so one permanently-failed first server cannot paralyze the
    /// file-independent surface that the file-routing surface already
    /// isolates per server).
    ///
    /// # Errors
    ///
    /// When no server is declared, or every declared server fails to start
    /// (the error aggregates each server's failure reason).
    pub async fn any_client(&self) -> Result<Arc<LspClient>, LspError> {
        for name in &self.order {
            if let Some(SlotState::Ready(client)) =
                self.slots.get(name).map(|slot| lock(&slot.state).clone())
                && client.state() == ClientState::Active
            {
                return Ok(client);
            }
        }
        let mut failures = Vec::new();
        for name in &self.order {
            match self.ensure_started(name).await {
                Ok(client) => return Ok(client),
                Err(error) => failures.push(format!("{name}: {error}")),
            }
        }
        Err(usage_error(if failures.is_empty() {
            "no lsp server is configured (zero `[lsp.servers]` declarations)".to_owned()
        } else {
            format!(
                "no lsp server could be started: {}",
                failures.join("; ")
            )
        }))
    }

    /// Manually restarts one server: stops the current client (when live)
    /// and starts fresh. The MANUAL counter never mixes into the crash
    /// budget (contract 203 独立计数场景).
    ///
    /// # Errors
    ///
    /// The start-layer error when the fresh start fails.
    pub async fn restart_server(&self, name: &str) -> Result<Arc<LspClient>, LspError> {
        let slot = self
            .slots
            .get(name)
            .ok_or_else(|| usage_error(format!("unknown lsp server `{name}`")))?;
        let _guard = slot.start_lock.lock().await;
        let previous = std::mem::replace(&mut *lock(&slot.state), SlotState::NotStarted);
        if let SlotState::Ready(client) = previous {
            client.stop().await;
        }
        slot.manual_restarts.fetch_add(1, Ordering::Relaxed);
        self.start_locked(name, slot).await
    }

    /// Stops every live server (`shutdown` → `exit` → kill each, the 204
    /// session-exit reaping face). Awaited sequentially; one server's stop
    /// never blocks another's beyond its own shutdown timeout. Each stopped
    /// slot flips to [`SlotState::Stopped`] (review round C9) so a late
    /// call reads a clean "stopped" instead of a crash to restart from.
    pub async fn shutdown_all(&self) {
        for name in &self.order {
            let state = self.slots.get(name).map(|slot| lock(&slot.state).clone());
            if let Some(SlotState::Ready(client)) = state {
                client.stop().await;
                if let Some(slot) = self.slots.get(name) {
                    let mut slot_state = lock(&slot.state);
                    // Only if no concurrent restart swapped a fresh client in
                    // while the stop was running.
                    if matches!(&*slot_state, SlotState::Ready(current) if Arc::ptr_eq(current, &client))
                    {
                        *slot_state = SlotState::Stopped;
                    }
                }
            }
        }
    }

    /// Starts the server when needed and returns the live client.
    /// Crash-restart policy lives here: a crashed client restarts within
    /// budget; budget exhaustion (or `restart_on_crash = false`) flips the
    /// slot to the permanent failure (contract 203 重启决策).
    async fn ensure_started(&self, name: &str) -> Result<Arc<LspClient>, LspError> {
        let slot = self
            .slots
            .get(name)
            .ok_or_else(|| usage_error(format!("unknown lsp server `{name}`")))?;
        let _guard = slot.start_lock.lock().await;
        let current = lock(&slot.state).clone();
        match current {
            SlotState::Ready(client) if client.state() == ClientState::Active => Ok(client),
            SlotState::Ready(_) => {
                // The attached client crashed since its start.
                let config = self
                    .servers
                    .get(name)
                    .ok_or_else(|| usage_error(format!("unknown lsp server `{name}`")))?;
                if !config.restart_on_crash {
                    let error =
                        format!("lsp server `{name}` crashed and `restart_on_crash` is false");
                    *lock(&slot.state) = SlotState::Failed {
                        error: error.clone(),
                    };
                    return Err(transport_error(&error));
                }
                let used = slot.crash_restarts.load(Ordering::Relaxed);
                if used >= config.max_restarts {
                    let error = format!(
                        "lsp server `{name}` crashed repeatedly ({used} of {} crash restarts used); \
                         the server is now permanently failed",
                        config.max_restarts
                    );
                    *lock(&slot.state) = SlotState::Failed {
                        error: error.clone(),
                    };
                    return Err(transport_error(&error));
                }
                slot.crash_restarts.fetch_add(1, Ordering::Relaxed);
                self.start_locked(name, slot).await
            }
            SlotState::Stopped => {
                // A graceful stop never revives implicitly (review round
                // C9): a late call after shutdown_all must not be misread
                // as a crash and burn restart budget on an orphan process.
                Err(usage_error(format!(
                    "lsp server `{name}` was stopped gracefully; restart it explicitly"
                )))
            }
            SlotState::Failed { error } => Err(transport_error(&error)),
            SlotState::NotStarted => self.start_locked(name, slot).await,
        }
    }

    /// The start half of `ensure_started`/`restart_server`, called with the
    /// start lock held: spawn + handshake + settings push + diagnostics
    /// wiring. A start FAILURE flips the slot to the permanent error state
    /// (contract 203 启动失败隔离: subsequent accesses fast-fail).
    async fn start_locked(
        &self,
        name: &str,
        slot: &ServerSlot,
    ) -> Result<Arc<LspClient>, LspError> {
        let config = self
            .servers
            .get(name)
            .ok_or_else(|| usage_error(format!("unknown lsp server `{name}`")))?;
        let mut client_config = LspClientConfig::new(name, config.command.clone());
        client_config.env = config.env.clone();
        client_config.initialization_options = config.initialization_options.clone();
        client_config.settings = config.settings.clone();
        client_config.startup_timeout = config.startup_timeout;
        client_config.shutdown_timeout = config.shutdown_timeout;
        let conn = match Connection::spawn(
            &client_config.name,
            &client_config.command,
            &client_config.env,
        ) {
            Ok(conn) => conn,
            Err(error) => {
                *lock(&slot.state) = SlotState::Failed {
                    error: error.to_string(),
                };
                return Err(error);
            }
        };
        let client = Arc::new(LspClient::over_connection(conn, &client_config));
        // Every callback face is installed BEFORE the first await (review
        // rounds C8 + B7): diagnostics pushed right after `initialized` and
        // configuration pulls during the handshake can no longer fall into
        // a still-None slot.
        if config.diagnostics {
            let buffer_slot = Arc::clone(&self.diagnostics_buffer);
            let listener = lock(&self.diagnostics_listener).clone();
            let failure_counter = Arc::clone(&slot.diagnostics_failures);
            let server = name.to_owned();
            client.on_diagnostics(Box::new(move |notification| {
                // The buffer push ALWAYS lands (the turn-boundary face);
                // the host listener (when installed) runs after it, and its
                // failure increments the server's queryable counter
                // (contract 204 可观测).
                lock(&buffer_slot).push(&server, &notification);
                if let Some(listener) = &listener
                    && listener(&server, &notification).is_err()
                {
                    failure_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }));
        }
        if let Some(settings) = &config.settings {
            client.install_configuration_handler(settings.clone());
        }
        // The handshake (LspClient::connect's decomposed body): on failure
        // the child is reaped before the slot flips to permanent failure.
        if let Err(error) = client.initialize(&client_config).await {
            client.kill_and_reap().await;
            *lock(&slot.state) = SlotState::Failed {
                error: error.to_string(),
            };
            return Err(error);
        }
        if let Some(settings) = &config.settings
            && let Err(error) = client.did_change_configuration(settings).await
        {
            *lock(&slot.state) = SlotState::Failed {
                error: error.to_string(),
            };
            return Err(error);
        }
        // A restarted server never saw the old instance's documents: purge
        // them so the next access re-opens (no didClose is possible).
        lock(&self.documents).purge_server(name);
        *lock(&slot.state) = SlotState::Ready(Arc::clone(&client));
        Ok(client)
    }

    /// Whether any pushed diagnostics wait for the next turn boundary.
    #[must_use]
    pub fn has_pending_diagnostics(&self) -> bool {
        lock(&self.diagnostics_buffer).has_pending()
    }

    /// The cap-overflow counter (diagnostics dropped by the per-file /
    /// per-round caps since the last reset).
    #[must_use]
    pub fn diagnostics_overflow(&self) -> u64 {
        lock(&self.diagnostics_buffer).overflow_count()
    }

    /// Synchronizes one edited file to its routed server (contract 204
    /// Edit/Write 挂钩, the CC 3118.js shape): unrouted or never-opened
    /// files return without ANY work (the zero-cost skip — notably without
    /// spawning a server); an open document runs didChange (full text) →
    /// didSave. The LRU touch precedes `ensure_started` here only as a
    /// presence probe, and a restart-purged record re-opens with the fresh
    /// text instead of riding a dead handle (review round C4 — the
    /// open_document invariant restored for the edit path). The
    /// delivered/pending clear happens AFTER didChange bumps the local
    /// version (review round C6): a pre-edit push racing the read window
    /// then dies at the stale gate instead of riding the cleared delivered
    /// set into the next turn boundary. Best-effort by contract: the
    /// caller's write already landed.
    pub async fn sync_edited_file(&self, path: &Path) {
        let Some(extension) = extension_of(path) else {
            return;
        };
        if !self.route.contains_key(extension.as_str()) {
            return;
        }
        let uri = uri_for_path(path);
        let Some(doc) = lock(&self.documents).touch(&uri) else {
            return; // never opened on any server: zero-cost skip (no spawn)
        };
        // One lock face with open_document: a concurrent open of the same
        // file serializes against this sync (review round C3).
        let open_mutex = self.open_mutex(&uri);
        let _open_guard = open_mutex.lock().await;
        let Ok(client) = self.ensure_started(&doc.server).await else {
            return;
        };
        // The restart path may have purged this very record (the fresh
        // instance never saw it): re-open with the fresh text instead of
        // sending a didChange the fresh client refuses as never-opened.
        let purged_by_restart = lock(&self.documents).touch(&uri).is_none();
        let Ok(text) = tokio::fs::read_to_string(path).await else {
            return;
        };
        if purged_by_restart {
            let language_id = self
                .servers
                .get(&doc.server)
                .and_then(|config| config.extension_to_language.get(extension.as_str()))
                .map_or("plaintext", String::as_str);
            if client.did_open(&uri, language_id, &text).await.is_err() {
                return;
            }
            let evicted = lock(&self.documents).insert(
                uri.clone(),
                doc.server.clone(),
                self.max_open_documents,
            );
            if let Some(evicted) = evicted
                && let Some(SlotState::Ready(client)) = self
                    .slots
                    .get(&evicted.server)
                    .map(|slot| lock(&slot.state).clone())
            {
                let _ = client.did_close(&evicted.uri).await;
            }
        } else if client.did_change(&uri, &text).await.is_err() {
            return;
        }
        // Cleared only after the local version bumped above (review C6).
        lock(&self.diagnostics_buffer).clear_uri(&uri);
        let _ = client.did_save(&uri).await;
    }

    /// The `/clear` reset (contract 204): diagnostics pending, the
    /// delivered set and the document-open state all clear — post-reset
    /// edits inject afresh. Synchronous by contract (the loop's
    /// `clear_session` is sync): document clearing is client-side only,
    /// matching the CC resetAllState discipline (servers are not notified).
    pub fn reset_session_state(&self) {
        lock(&self.diagnostics_buffer).clear();
        let cleared: Vec<OpenDoc> = {
            let mut documents = lock(&self.documents);
            let docs: Vec<OpenDoc> = documents.docs.values().cloned().collect();
            documents.docs.clear();
            documents.order.clear();
            docs
        };
        let mut servers = cleared
            .into_iter()
            .map(|doc| doc.server)
            .collect::<Vec<_>>();
        servers.sort_unstable();
        servers.dedup();
        for server in servers {
            if let Some(SlotState::Ready(client)) = self
                .slots
                .get(&server)
                .map(|slot| lock(&slot.state).clone())
            {
                client.forget_documents();
            }
        }
    }
}

impl shadow_core::tools::LspEditHook for LspManager {
    fn file_edited<'a>(&'a self, path: &'a std::path::Path) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            self.sync_edited_file(path).await;
        })
    }
}

impl shadow_core::tools::LspDiagnosticsSource for LspManager {
    fn drain_diagnostics_block(&self) -> Option<(String, String)> {
        lock(&self.diagnostics_buffer).drain_block()
    }

    fn reset_diagnostics(&self) {
        self.reset_session_state();
    }
}

/// Builds a usage-classified manager error: a client-side precondition
/// failure (routing miss, oversized file, unreadable path, unknown server)
/// — never a server verdict, so it must not inflate server protocol-error
/// counts (review round B6).
fn usage_error(message: impl Into<String>) -> LspError {
    LspError::Usage {
        server: "manager".to_owned(),
        message: message.into(),
    }
}

/// Builds a transport-classified manager error.
fn transport_error(message: &str) -> LspError {
    LspError::Transport {
        server: "manager".to_owned(),
        message: message.to_owned(),
    }
}

/// The document's extension without the dot, LOWERCASED (`None` when the
/// path has no extension). Route-table keys are lowercased at config parse
/// (contract 047 normalization), so `Main.RS` must route like `main.rs`
/// (review round C11): the lowercasing lives here, at the single routing
/// entry, not at the call sites.
#[must_use]
pub fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
}

/// Converts a filesystem path to a `file://` URI through the single-source
/// encoder ([`shadow_protocol::uri::file_url`]): percent-encoding and the
/// Windows drive form are applied, matching every other `file://` face.
#[must_use]
pub fn uri_for_path(path: &Path) -> String {
    shadow_protocol::uri::file_url(path)
}

/// The display-path half of [`uri_for_path`]: the single-source decoder
/// ([`shadow_protocol::uri::file_path`]) — scheme strip, Windows drive
/// restore and percent-decode, so a server-returned `%20` never becomes a
/// hallucinated filesystem path.
#[must_use]
pub fn path_for_uri(uri: &str) -> String {
    shadow_protocol::uri::file_path(uri).into_owned()
}
