//! LSP client (contract 202): the `initialize` handshake with the precise
//! capability set, the 9-operation protocol surface, document
//! synchronization with version management, `-32801` retry with exponential
//! backoff, per-request timeouts and the publishDiagnostics subscription
//! with stale-version dropping.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;

use crate::connection::{Connection, ConnectionState};
use crate::error::LspError;
use crate::protocol::{
    self, CONTENT_MODIFIED_CODE, CallHierarchyItem, DocumentSymbol, HoverResult, IncomingCall,
    Location, METHOD_DEFINITION, METHOD_DOCUMENT_SYMBOL, METHOD_HOVER, METHOD_IMPLEMENTATION,
    METHOD_INCOMING_CALLS, METHOD_INITIALIZE, METHOD_OUTGOING_CALLS, METHOD_PREPARE_CALL_HIERARCHY,
    METHOD_REFERENCES, METHOD_WORKSPACE_SYMBOL, NOTIFICATION_DID_CHANGE, NOTIFICATION_DID_CLOSE,
    NOTIFICATION_DID_OPEN, NOTIFICATION_DID_SAVE, NOTIFICATION_INITIALIZED,
    NOTIFICATION_PUBLISH_DIAGNOSTICS, OutgoingCall, Position, PublishDiagnostics, WorkspaceSymbol,
};

/// The default per-request timeout (contract 202 已定决策: 30s, the
/// shadow-mcp per-request precedent).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The default handshake deadline (contract 203 `startup_timeout_secs` 默认 30).
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// The default graceful-stop deadline (contract 203 `shutdown_timeout_secs` 默认 10).
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// The default first retry delay for `-32801` (contract 202: 500ms 起指数退避).
pub const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

/// The maximum number of `-32801` retries after the initial attempt
/// (contract 202: 最多重试 3 次 → 第 4 次响应后以 Protocol 收束).
pub const MAX_CONTENT_MODIFIED_RETRIES: u32 = 3;

/// The forgotten-watermark map's LRU cap (review round #23): a long session
/// adds one entry per DISTINCT opened URI per `/clear` reset, growing
/// monotonically until a server restart rebuilds the client — that was an
/// implicit bound, not a designed one. 4096 URIs sit far above any real
/// workspace's distinct-file count (each entry is one URI string + one
/// `u64`), so the cap only trims the pathological tail.
pub const MAX_FORGOTTEN_URIS: usize = 4096;

/// Configuration for one LSP server connection.
#[derive(Debug, Clone)]
pub struct LspClientConfig {
    /// Server name used in errors and state faces.
    pub name: String,
    /// Server argv (program + args).
    pub command: Vec<String>,
    /// Extra child-process environment variables (inherited env kept,
    /// configured names override).
    pub env: Vec<(String, String)>,
    /// The workspace root URI; `None` derives `file://<cwd>` (contract 202
    /// 握手场景: rootUri cwd 推导).
    pub root_uri: Option<String>,
    /// Passthrough `initializationOptions` for the handshake.
    pub initialization_options: Option<Value>,
    /// Server settings (declares `workspace.configuration`; the 203 layer
    /// pushes them after start and answers `workspace/configuration`). The
    /// answer face MUST be installed before the first await once the
    /// connection exists — the manager installs both callback faces
    /// pre-handshake (review round B7: a declared capability without a
    /// reachable answer face turns the server's configuration pull into a
    /// silent `-32601` fallback).
    pub settings: Option<Value>,
    /// Handshake deadline.
    pub startup_timeout: Duration,
    /// Per-request timeout.
    pub request_timeout: Duration,
    /// Graceful-stop deadline.
    pub shutdown_timeout: Duration,
    /// First `-32801` retry delay (doubled each retry); tests shrink it.
    pub retry_base_delay: Duration,
}

impl LspClientConfig {
    /// A config with all contract defaults for `name` + `command`.
    #[must_use]
    pub fn new(name: impl Into<String>, command: Vec<String>) -> Self {
        Self {
            name: name.into(),
            command,
            env: Vec::new(),
            root_uri: None,
            initialization_options: None,
            settings: None,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
        }
    }
}

/// The client lifecycle state exposed to the manager layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientState {
    /// The connection is live.
    Active,
    /// The connection died (crash判据: exit 非零或 stdio EOF) or the client
    /// was stopped.
    Error,
}

/// The shared diagnostics-callback slot (connection handler → registered callback).
type DiagnosticsSlot = Arc<Mutex<Option<Box<dyn Fn(PublishDiagnostics) + Send>>>>;

/// A connected, handshaken LSP client.
pub struct LspClient {
    conn: Connection,
    name: String,
    request_timeout: Duration,
    shutdown_timeout: Duration,
    retry_base_delay: Duration,
    /// Open documents: URI → current version (didOpen = 1, each didChange +1).
    documents: Arc<Mutex<HashMap<String, u64>>>,
    /// Documents forgotten client-side by [`LspClient::forget_documents`]:
    /// URI → the last known version. The server still holds those documents
    /// open, so a re-open continues the sequence from here instead of
    /// replaying an illegal second didOpen at version 1. LRU-bounded at
    /// [`MAX_FORGOTTEN_URIS`] (review round #23); the boundary an eviction
    /// introduces: an evicted URI's later re-open restarts the sequence at
    /// version 1 — acceptable in that extreme (an unbounded history is not
    /// what the watermark protects; normal sessions never touch the cap),
    /// and only reachable in sessions spanning thousands of distinct files.
    forgotten: Arc<Mutex<ForgottenWatermarks>>,
    /// Set once the `initialize` handshake completes: protocol operations
    /// before it are refused (a server would answer `-32002
    /// ServerNotInitialized`, misattributed to the server).
    initialized: AtomicBool,
    diagnostics_callback: DiagnosticsSlot,
    stale_dropped: Arc<AtomicU64>,
    /// The server's `initialize` result (server capabilities + serverInfo),
    /// kept for capability inspection by the manager layer.
    initialize_result: Mutex<Option<Value>>,
}

impl std::fmt::Debug for LspClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspClient")
            .field("name", &self.name)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

/// Locks a std mutex, recovering from poisoning (codebase-wide discipline).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The bounded forgotten-watermark map (review round #23): insertion-order
/// eviction past [`MAX_FORGOTTEN_URIS`]; a re-open takes its entry out
/// whole (the O(n) order cleanup at take time is the same deliberate trade
/// the delivered-set LRU made — takes land per re-open, not per frame).
#[derive(Debug, Default)]
struct ForgottenWatermarks {
    versions: HashMap<String, u64>,
    order: std::collections::VecDeque<String>,
}

impl ForgottenWatermarks {
    fn record(&mut self, uri: String, version: u64) {
        self.versions.insert(uri.clone(), version);
        self.order.push_back(uri);
        if self.order.len() > MAX_FORGOTTEN_URIS
            && let Some(oldest) = self.order.pop_front()
        {
            self.versions.remove(&oldest);
        }
    }

    fn take(&mut self, uri: &str) -> Option<u64> {
        let version = self.versions.remove(uri)?;
        self.order.retain(|key| key != uri);
        Some(version)
    }
}

impl LspClient {
    /// Spawns the server and runs the handshake bounded by
    /// `config.startup_timeout` (contract 202 握手超时场景): on exhaustion the
    /// error classifies Handshake and the child is reaped before returning.
    ///
    /// # Errors
    ///
    /// Transport on spawn failure, Handshake on a failed/timed-out
    /// `initialize`.
    pub async fn connect(config: &LspClientConfig) -> Result<Self, LspError> {
        Self::connect_with(config, |_| {}).await
    }

    /// [`LspClient::connect`] with a pre-handshake install hook: `install`
    /// runs after the connection exists but BEFORE the first await, so
    /// callback faces (diagnostics subscription, server-request answerers)
    /// can never miss an early push (review rounds B7/E2). This is the ONE
    /// handshake source: the manager used to re-copy this decomposed body
    /// and the copies had already diverged on failure cleanup (review round
    /// #13). ANY failure — spawn or handshake — reaps the child before
    /// returning, matching this doc's promise at every failure arm.
    ///
    /// # Errors
    ///
    /// Transport on spawn failure or on a configuration expansion failure
    /// (a `${VAR}` reference that is unset without a `:-default` —
    /// REQ-SHADOW-042-LSP: every missing name collected, never a silent
    /// empty-string substitution), Handshake on a failed/timed-out
    /// `initialize`.
    pub async fn connect_with(
        config: &LspClientConfig,
        install: impl FnOnce(&LspClient),
    ) -> Result<Self, LspError> {
        let lookup = |name: &str| std::env::var(name).ok();
        let config = expand_config_variables_with_lookup(config, &lookup)?;
        let conn = Connection::spawn(&config.name, &config.command, &config.env)?;
        let client = Self::over_connection(conn, &config);
        install(&client);
        if let Err(error) = client.initialize(&config).await {
            client.conn.kill_and_reap().await;
            return Err(error);
        }
        Ok(client)
    }

    /// Wraps an existing connection (the in-memory test seam and the 203
    /// manager's spawn isolation): no handshake is performed — call
    /// [`LspClient::initialize`] next. Protocol operations stay refused
    /// until that handshake completes.
    #[must_use]
    pub fn over_connection(conn: Connection, config: &LspClientConfig) -> Self {
        let documents = Arc::new(Mutex::new(HashMap::new()));
        let forgotten = Arc::new(Mutex::new(ForgottenWatermarks::default()));
        let stale_dropped = Arc::new(AtomicU64::new(0));
        let diagnostics_callback: DiagnosticsSlot = Arc::new(Mutex::new(None));
        // The connection-level notification face filters the single
        // subscription (publishDiagnostics), applies the stale-version drop
        // rule and forwards to the registered callback.
        let handler_documents = Arc::clone(&documents);
        let handler_stale = Arc::clone(&stale_dropped);
        let handler_callback = Arc::clone(&diagnostics_callback);
        conn.set_notification_handler(Arc::new(move |method, params| {
            if method != NOTIFICATION_PUBLISH_DIAGNOSTICS {
                return;
            }
            let Some(notification) = PublishDiagnostics::from_params(params) else {
                return;
            };
            if let Some(version) = notification.version {
                let current = lock(&handler_documents).get(&notification.uri).copied();
                if let Some(current) = current
                    && version < current
                {
                    handler_stale.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            }
            let callback = lock(&handler_callback);
            if let Some(callback) = callback.as_ref() {
                callback(notification);
            }
        }));
        Self {
            conn,
            name: config.name.clone(),
            request_timeout: config.request_timeout,
            shutdown_timeout: config.shutdown_timeout,
            retry_base_delay: config.retry_base_delay,
            documents,
            forgotten,
            initialized: AtomicBool::new(false),
            diagnostics_callback,
            stale_dropped,
            initialize_result: Mutex::new(None),
        }
    }

    /// The `initialize` request + `initialized` notification handshake,
    /// bounded by `config.startup_timeout`; any failure maps to Handshake
    /// (contract 202 握手场景).
    ///
    /// # Errors
    ///
    /// Handshake-classified error (timeout included).
    pub async fn initialize(&self, config: &LspClientConfig) -> Result<(), LspError> {
        let root_uri = config.root_uri.clone().unwrap_or_else(default_root_uri);
        let params = protocol::initialize_params(
            &root_uri,
            config.initialization_options.as_ref(),
            config.settings.is_some(),
        );
        let handshake = async {
            let result = self
                .conn
                .request(METHOD_INITIALIZE, params, Some(config.startup_timeout))
                .await?;
            self.conn
                .notify(
                    NOTIFICATION_INITIALIZED,
                    Value::Object(serde_json::Map::new()),
                )
                .await?;
            Ok::<Value, LspError>(result)
        };
        handshake
            .await
            .map(|result| {
                *lock(&self.initialize_result) = Some(result);
                self.initialized.store(true, Ordering::Relaxed);
            })
            .map_err(|error| LspError::Handshake {
                server: self.name.clone(),
                message: match error {
                    LspError::Transport { message, .. }
                    | LspError::Handshake { message, .. }
                    | LspError::Usage { message, .. } => message,
                    LspError::Protocol { code, message, .. } => {
                        format!("initialize rejected (code {code}): {message}")
                    }
                },
            })
    }

    /// The server's `initialize` result (`None` before the handshake).
    #[must_use]
    pub fn server_initialize_result(&self) -> Option<Value> {
        lock(&self.initialize_result).clone()
    }

    /// The protocol-face gate: every operation and document notification is
    /// refused before the `initialize` handshake completes, so a premature
    /// call surfaces as a client-side handshake error instead of a server
    /// `-32002 ServerNotInitialized` misattributed to the server.
    ///
    /// # Errors
    ///
    /// Handshake while `initialized` is unset.
    fn ensure_initialized(&self) -> Result<(), LspError> {
        if self.initialized.load(Ordering::Relaxed) {
            return Ok(());
        }
        Err(LspError::Handshake {
            server: self.name.clone(),
            message: "client is not initialized: the initialize handshake has not completed"
                .to_owned(),
        })
    }

    /// The client lifecycle state (contract 202 崩溃场景).
    #[must_use]
    pub fn state(&self) -> ClientState {
        match self.conn.state() {
            ConnectionState::Active => ClientState::Active,
            ConnectionState::ShuttingDown | ConnectionState::Dead => ClientState::Error,
        }
    }

    /// Why the connection died (`None` while alive).
    #[must_use]
    pub fn dead_reason(&self) -> Option<String> {
        self.conn.dead_reason()
    }

    /// The spawned child's process id (`None` for in-memory connections).
    #[must_use]
    pub fn child_id(&self) -> Option<u32> {
        self.conn.child_id()
    }

    /// Whether the spawned child was reaped.
    #[must_use]
    pub fn child_exited(&self) -> bool {
        self.conn.child_exited()
    }

    /// Registers the crash callback, fired exactly once on unexpected death.
    ///
    /// Register BEFORE the handshake: a server dying mid-handshake fires
    /// the callback only if it is already installed (review round E2).
    /// [`LspClient::connect_with`] expresses that ordering on the connect
    /// seam; process tests may also go through
    /// [`LspClient::over_connection`] + [`LspClient::initialize`] and
    /// register in between — the same pre-first-await discipline the
    /// manager's callback faces follow.
    pub fn on_crash(&self, callback: Box<dyn FnOnce(&str) + Send>) {
        self.conn.set_crash_callback(callback);
    }

    /// Registers the diagnostics callback (the 204 layer's entry point).
    pub fn on_diagnostics(&self, callback: Box<dyn Fn(PublishDiagnostics) + Send>) {
        *lock(&self.diagnostics_callback) = Some(callback);
    }

    /// `workspace/didChangeConfiguration`: pushes the server settings after a
    /// successful start (contract 203 settings 下发决策).
    ///
    /// # Errors
    ///
    /// Handshake when the client is not initialized; transport on a dead
    /// connection or write failure.
    pub async fn did_change_configuration(&self, settings: &Value) -> Result<(), LspError> {
        let params = serde_json::json!({ "settings": settings });
        self.notify(
            crate::protocol::NOTIFICATION_DID_CHANGE_CONFIGURATION,
            params,
        )
        .await
    }

    /// Answers the server's `workspace/configuration` requests from the
    /// configured settings: each requested item resolves its `section` by
    /// dotted-path lookup (no section = the whole settings object), mirroring
    /// the CC handler shape (contract 203 configuration 应答决策).
    pub fn install_configuration_handler(&self, settings: Value) {
        self.conn
            .set_server_request_handler(Arc::new(move |method, params| {
                let settings = settings.clone();
                Box::pin(async move {
                    if method != crate::protocol::REQUEST_WORKSPACE_CONFIGURATION {
                        return None;
                    }
                    let items = params
                        .get("items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let resolved: Vec<Value> = items
                        .iter()
                        .map(|item| match item.get("section").and_then(Value::as_str) {
                            Some(section) => section
                                .split('.')
                                .fold(&settings, |node, key| node.get(key).unwrap_or(&Value::Null))
                                .clone(),
                            None => settings.clone(),
                        })
                        .collect();
                    Some(Ok(Value::Array(resolved)))
                })
            }));
    }

    /// The stale-version diagnostics drop counter (contract 202 陈旧场景).
    #[must_use]
    pub fn stale_dropped_count(&self) -> u64 {
        self.stale_dropped.load(Ordering::Relaxed)
    }

    /// The current version of an open document (`None` when not open).
    #[must_use]
    pub fn document_version(&self, uri: &str) -> Option<u64> {
        lock(&self.documents).get(uri).copied()
    }

    /// Drops every open-document record client-side WITHOUT notifying the
    /// server (the `/clear` reset path, contract 204 — the CC
    /// resetAllState discipline: session state resets locally, servers are
    /// not notified). The last known version of each dropped document is
    /// kept as a watermark: the server still holds those documents open, so
    /// a later re-open continues the server-side version sequence instead
    /// of replaying an illegal second didOpen at version 1 (whose version
    /// regression would also let stale server pushes sail past the
    /// monotonic stale filter).
    pub fn forget_documents(&self) {
        let mut documents = lock(&self.documents);
        let mut forgotten = lock(&self.forgotten);
        for (uri, version) in documents.drain() {
            forgotten.record(uri, version);
        }
    }

    /// Graceful stop: `shutdown` → `exit` → connection release → child kill
    /// (contract 202 顺序场景).
    pub async fn stop(&self) {
        self.conn.stop(self.shutdown_timeout).await;
    }

    /// Abrupt teardown (handshake-failure cleanup path).
    pub async fn kill_and_reap(&self) {
        self.conn.kill_and_reap().await;
    }

    // ---- Document synchronization (contract 202 文档同步决策) ----

    /// `textDocument/didOpen`: opens the document's version sequence at 1
    /// and sends the full text — or, after a client-side
    /// [`LspClient::forget_documents`] (the server still holds the document
    /// open there), continues from the forgotten watermark so the
    /// server-side sequence never regresses and the stale filter keeps
    /// comparing against a monotonic local version.
    ///
    /// # Errors
    ///
    /// Handshake when the client is not initialized; Usage when the document
    /// is already open (the LSP base protocol allows one didOpen per open
    /// session — use `did_change` to update it); transport on write failure.
    pub async fn did_open(
        &self,
        uri: &str,
        language_id: &str,
        text: &str,
    ) -> Result<u64, LspError> {
        let version = {
            let documents = lock(&self.documents);
            if documents.contains_key(uri) {
                return Err(LspError::Usage {
                    server: self.name.clone(),
                    message: format!(
                        "document already open: `{uri}` (use did_change to update it)"
                    ),
                });
            }
            // NL-1 (batch 4c2, third-party review): READ the watermark
            // here; the TAKE moves below the send — the old take-before-send
            // dropped the watermark on a failed notify, contradicting the
            // success-ordered bookkeeping comment this block already
            // carries, and the next open of the same uri restarted at
            // version 1.
            lock(&self.forgotten)
                .versions
                .get(uri)
                .copied()
                .unwrap_or(0)
                + 1
        };
        let params = serde_json::json!({
            "textDocument": {
                "uri": uri,
                "languageId": language_id,
                "version": version,
                "text": text,
            }
        });
        self.notify(NOTIFICATION_DID_OPEN, params).await?;
        // The record (and the consumed forgotten watermark) lands only after
        // the send succeeded (review round #15): the gate now lives in
        // [`LspClient::notify`], so the old gate-before-mutation ordering
        // becomes success-ordered bookkeeping — a failed send must not
        // leave a phantom open document or drop the watermark. The take is
        // NOW on the success path, making the comment true instead of
        // aspirational (NL-1, batch 4c2).
        lock(&self.forgotten).take(uri);
        lock(&self.documents).insert(uri.to_owned(), version);
        Ok(version)
    }

    /// `textDocument/didChange`: bumps the version and sends the FULL text
    /// (`contentChanges` 单元素全量, contract 202).
    ///
    /// # Errors
    ///
    /// Handshake when the client is not initialized; Usage when the document
    /// was never opened (a local precondition, not a server verdict);
    /// transport on write failure.
    pub async fn did_change(&self, uri: &str, text: &str) -> Result<u64, LspError> {
        let version = {
            let documents = lock(&self.documents);
            let Some(current) = documents.get(uri) else {
                return Err(LspError::Usage {
                    server: self.name.clone(),
                    message: format!("didChange for a document that was never opened: {uri}"),
                });
            };
            current + 1
        };
        let params = serde_json::json!({
            "textDocument": { "uri": uri, "version": version },
            "contentChanges": [{ "text": text }],
        });
        self.notify(NOTIFICATION_DID_CHANGE, params).await?;
        lock(&self.documents).insert(uri.to_owned(), version);
        Ok(version)
    }

    /// `textDocument/didSave`.
    ///
    /// # Errors
    ///
    /// Handshake when the client is not initialized; transport on write
    /// failure.
    pub async fn did_save(&self, uri: &str) -> Result<(), LspError> {
        let params = serde_json::json!({ "textDocument": { "uri": uri } });
        self.notify(NOTIFICATION_DID_SAVE, params).await
    }

    /// `textDocument/didClose`: drops the version record.
    ///
    /// # Errors
    ///
    /// Handshake when the client is not initialized; transport on write
    /// failure.
    pub async fn did_close(&self, uri: &str) -> Result<(), LspError> {
        let params = serde_json::json!({ "textDocument": { "uri": uri } });
        self.notify(NOTIFICATION_DID_CLOSE, params).await?;
        lock(&self.documents).remove(uri);
        Ok(())
    }

    // ---- The 9-operation protocol surface (contract 202 映射决策) ----
    // Every operation errors as Handshake before the initialize handshake
    // completes and as Protocol when the server answers a JSON-RPC error
    // (retried per the -32801 discipline); transport failures ride the
    // connection layer.

    /// `textDocument/hover` at a 1-based position.
    pub async fn hover(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Option<HoverResult>, LspError> {
        let params = protocol::text_document_position_params(uri, position);
        let value = self.request(METHOD_HOVER, params).await?;
        Ok(protocol::parse_hover(&value))
    }

    /// `textDocument/definition` at a 1-based position.
    pub async fn definition(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<Location>, LspError> {
        let params = protocol::text_document_position_params(uri, position);
        let value = self.request(METHOD_DEFINITION, params).await?;
        Ok(protocol::parse_locations(&value))
    }

    /// `textDocument/references` (`includeDeclaration: true`).
    pub async fn references(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<Location>, LspError> {
        let params = protocol::references_params(uri, position);
        let value = self.request(METHOD_REFERENCES, params).await?;
        Ok(protocol::parse_locations(&value))
    }

    /// `textDocument/documentSymbol` for one document.
    pub async fn document_symbols(&self, uri: &str) -> Result<Vec<DocumentSymbol>, LspError> {
        let params = serde_json::json!({ "textDocument": { "uri": uri } });
        let value = self.request(METHOD_DOCUMENT_SYMBOL, params).await?;
        Ok(protocol::parse_document_symbols(&value))
    }

    /// `workspace/symbol` with a query string.
    pub async fn workspace_symbols(&self, query: &str) -> Result<Vec<WorkspaceSymbol>, LspError> {
        let params = serde_json::json!({ "query": query });
        let value = self.request(METHOD_WORKSPACE_SYMBOL, params).await?;
        Ok(protocol::parse_workspace_symbols(&value))
    }

    /// `textDocument/implementation` at a 1-based position.
    pub async fn implementation(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<Location>, LspError> {
        let params = protocol::text_document_position_params(uri, position);
        let value = self.request(METHOD_IMPLEMENTATION, params).await?;
        Ok(protocol::parse_locations(&value))
    }

    /// `textDocument/prepareCallHierarchy` at a 1-based position.
    pub async fn prepare_call_hierarchy(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<CallHierarchyItem>, LspError> {
        let params = protocol::text_document_position_params(uri, position);
        let value = self.request(METHOD_PREPARE_CALL_HIERARCHY, params).await?;
        Ok(protocol::parse_call_hierarchy_items(&value))
    }

    /// The two-phase incoming-calls operation: `prepareCallHierarchy`, take
    /// the FIRST item (contract 202 明示的 CC 同款局限), then
    /// `callHierarchy/incomingCalls` with the item echoed verbatim.
    pub async fn incoming_calls(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<IncomingCall>, LspError> {
        let item = self
            .prepare_call_hierarchy(uri, position)
            .await?
            .into_iter()
            .next();
        let Some(item) = item else {
            return Ok(Vec::new());
        };
        let params = protocol::call_hierarchy_calls_params(&item);
        let value = self.request(METHOD_INCOMING_CALLS, params).await?;
        Ok(protocol::parse_incoming_calls(&value))
    }

    /// The two-phase outgoing-calls operation (first item only, same
    /// documented limitation as [`LspClient::incoming_calls`]).
    pub async fn outgoing_calls(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Vec<OutgoingCall>, LspError> {
        let item = self
            .prepare_call_hierarchy(uri, position)
            .await?
            .into_iter()
            .next();
        let Some(item) = item else {
            return Ok(Vec::new());
        };
        let params = protocol::call_hierarchy_calls_params(&item);
        let value = self.request(METHOD_OUTGOING_CALLS, params).await?;
        Ok(protocol::parse_outgoing_calls(&value))
    }

    /// The notification face carrying the protocol gate (review round #15:
    /// the gate lives at the mechanism, not at hand-stamped call sites — a
    /// new operation or notification can no longer compile-and-forget it).
    async fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        self.ensure_initialized()?;
        self.conn.notify(method, params).await
    }

    /// The request face with the contract retry discipline: `-32801`
    /// (ContentModified) retries at most [`MAX_CONTENT_MODIFIED_RETRIES`]
    /// times with exponential backoff from `retry_base_delay`; every other
    /// error code is terminal immediately. The per-request timeout lives in
    /// the connection layer (a timed-out request never disturbs the read
    /// loop).
    async fn request(&self, method: &str, params: Value) -> Result<Value, LspError> {
        self.ensure_initialized()?;
        let mut attempt = 0_u32;
        loop {
            attempt += 1;
            match self
                .conn
                .request(method, params.clone(), Some(self.request_timeout))
                .await
            {
                Ok(value) => return Ok(value),
                Err(LspError::Protocol { code, message, .. })
                    if code == CONTENT_MODIFIED_CODE && attempt <= MAX_CONTENT_MODIFIED_RETRIES =>
                {
                    let _ = message;
                    let backoff = self.retry_base_delay.saturating_mul(1 << (attempt - 1));
                    tokio::time::sleep(backoff).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// Derives the default `rootUri` from the process cwd (contract 202 握手场景)
/// through the single-source encoder ([`shadow_protocol::uri::file_url`]):
/// percent-encoding and the Windows drive form are applied, not skipped.
#[must_use]
fn default_root_uri() -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
    shadow_protocol::uri::file_url(&cwd)
}

/// Expands `${VAR}` / `${VAR:-default}` forms across the LSP transport-facing
/// config (REQ-SHADOW-042-LSP): every `command` element and `env` value, via
/// the protocol crate's single expander (REQ-SHADOW-042 grouping clause — this
/// crate keeps no private copy). Runs before `Connection::spawn`, so a spawn
/// never sees an unresolved form. A referenced variable that is unset without
/// a default fails the connect with every missing name collected. The lookup
/// is injected so tests pin the scenarios without mutating the real process
/// environment.
fn expand_config_variables_with_lookup(
    config: &LspClientConfig,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<LspClientConfig, LspError> {
    let mut missing = Vec::new();
    let mut command = config.command.clone();
    for part in &mut command {
        *part = shadow_protocol::env_expand::expand_env_vars(part, lookup, &mut missing);
    }
    let mut env = Vec::with_capacity(config.env.len());
    for (key, value) in &config.env {
        env.push((
            key.clone(),
            shadow_protocol::env_expand::expand_env_vars(value, lookup, &mut missing),
        ));
    }
    if !missing.is_empty() {
        missing.sort();
        missing.dedup();
        return Err(LspError::Transport {
            server: config.name.clone(),
            message: format!(
                "configuration references unset environment variables (no default): {}",
                missing.join(", ")
            ),
        });
    }
    Ok(LspClientConfig {
        command,
        env,
        ..config.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::{
        ForgottenWatermarks, LspClientConfig, LspError, MAX_FORGOTTEN_URIS,
        expand_config_variables_with_lookup,
    };

    #[test]
    fn test_did_open_consumes_watermark_after_send() {
        // Batch 4c2 (third-party review NL-1): the watermark TAKE used to
        // sit BEFORE the send — a failed notify dropped it while the
        // success-ordered bookkeeping comment claimed otherwise. Structural:
        // the take must appear after the notify in the did_open body (a
        // behavioral test needs a full failing-transport client; the
        // ordering is the pin).
        let source =
            std::fs::read_to_string(format!("{}/src/client.rs", env!("CARGO_MANIFEST_DIR")))
                .expect("source readable");
        let did_open = source
            .split("pub async fn did_open")
            .nth(1)
            .and_then(|rest| rest.split("\n    pub async fn ").next())
            .unwrap_or("");
        let notify_at = did_open
            .find("self.notify(NOTIFICATION_DID_OPEN")
            .expect("the did_open send");
        let take_at = did_open
            .rfind("lock(&self.forgotten).take(uri)")
            .expect("the success-path watermark consumption");
        assert!(notify_at < take_at, "the take follows the send");
    }

    #[test]
    fn test_lsp_config_command_env_expand() {
        let lookup = |name: &str| match name {
            "PROBE_HOME" => Some("/opt/probe".to_owned()),
            "PROBE_LOGLEVEL" => Some("debug".to_owned()),
            _ => None,
        };
        let mut config = LspClientConfig::new("probe", vec!["${PROBE_HOME}/bin/serve".to_owned()]);
        config.env = vec![("RUST_LOG".to_owned(), "${PROBE_LOGLEVEL}".to_owned())];
        let out = expand_config_variables_with_lookup(&config, &lookup).expect("expands");
        assert_eq!(out.command[0], "/opt/probe/bin/serve");
        assert_eq!(out.env[0].1, "debug");
    }

    #[test]
    fn test_lsp_config_expand_default_syntax() {
        let lookup = |_name: &str| None;
        let mut config = LspClientConfig::new("probe", vec!["serve".to_owned()]);
        config.env = vec![("RUST_LOG".to_owned(), "${MISSING_VAR:-info}".to_owned())];
        let out = expand_config_variables_with_lookup(&config, &lookup).expect("default rides");
        assert_eq!(out.env[0].1, "info");
    }

    #[test]
    fn test_lsp_config_missing_variable_reported() {
        let lookup = |_name: &str| None;
        let mut config = LspClientConfig::new("probe", vec!["serve".to_owned()]);
        config.env = vec![("X".to_owned(), "${ABSENT_LSP_VAR}".to_owned())];
        let error = expand_config_variables_with_lookup(&config, &lookup).expect_err("missing");
        let LspError::Transport { message, .. } = error else {
            panic!("expected a transport-class config failure");
        };
        assert!(message.contains("ABSENT_LSP_VAR"), "{message}");
    }

    #[test]
    fn test_lsp_forgotten_watermarks_stay_bounded() {
        // Review round #23: the watermark map grows once per distinct
        // opened URI per /clear — the explicit LRU cap keeps the
        // long-session worst case bounded instead of relying on a restart
        // to rebuild the client.
        let mut forgotten = ForgottenWatermarks::default();
        for index in 0..5000 {
            forgotten.record(format!("file:///u{index}.rs"), 7);
        }
        assert_eq!(forgotten.versions.len(), MAX_FORGOTTEN_URIS);
        assert_eq!(forgotten.order.len(), MAX_FORGOTTEN_URIS);
        // The oldest watermarks fell out; the newest survive.
        assert!(
            forgotten.take("file:///u0.rs").is_none(),
            "the oldest watermark was evicted"
        );
        assert_eq!(forgotten.take("file:///u4999.rs"), Some(7));
        // A take removes the entry wholesale — no order residue.
        assert_eq!(forgotten.versions.len(), MAX_FORGOTTEN_URIS - 1);
        assert_eq!(forgotten.order.len(), MAX_FORGOTTEN_URIS - 1);
    }
}
