//! LSP connection (contract 202): owns the child process (when spawned), the
//! background read loop, response routing by request id (out-of-order safe),
//! notification dispatch and server-to-client request answering.
//!
//! Death判据 (contract 202 已定决策): a non-zero child exit OR a stdio EOF
//! means the connection is dead — state flips to dead, the crash callback
//! fires exactly once, and every in-flight request resolves as a transport
//! error.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::Child;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::error::LspError;
use crate::frame::{FrameDecoder, encode_frame};
use crate::protocol::{JSONRPC_VERSION, METHOD_NOT_FOUND_CODE, METHOD_SHUTDOWN, NOTIFICATION_EXIT};

/// The grace window after the `exit` notification for a well-behaved server
/// to exit on its own before the kill signal fires (contract 202 停止顺序).
const EXIT_NOTIFICATION_GRACE: Duration = Duration::from_millis(500);

/// The connection lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    /// Requests and notifications flow.
    Active,
    /// A graceful stop was initiated (the crash callback stays silent).
    ShuttingDown,
    /// The connection is dead; every request fast-fails.
    Dead,
}

/// The reply routed to a pending request.
enum Reply {
    /// The server's `result` value.
    Result(Value),
    /// The server's JSON-RPC error object.
    RpcError(i64, String),
    /// The connection died while the request was in flight.
    Died(String),
}

/// Handler for server-to-client notifications (method, params).
pub type NotificationHandler = Arc<dyn Fn(&str, &Value) + Send + Sync>;

/// Handler for server-to-client requests. `None` answers `MethodNotFound`;
/// `Some(Err((code, message)))` answers a protocol error.
pub type ServerRequestHandler = Arc<
    dyn Fn(String, Value) -> BoxFuture<'static, Option<Result<Value, (i64, String)>>> + Send + Sync,
>;

/// The one-shot crash callback, fired exactly once on unexpected death.
type CrashCallback = Box<dyn FnOnce(&str) + Send>;

/// Shared, interior-mutable connection state (read loop / wait task / API).
struct Shared {
    server: String,
    state: Mutex<ConnectionState>,
    dead_reason: Mutex<Option<String>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Unpin + Send>>,
    notification_handler: Mutex<Option<NotificationHandler>>,
    request_handler: Mutex<Option<ServerRequestHandler>>,
    crash_callback: Mutex<Option<CrashCallback>>,
    child_pid: Mutex<Option<u32>>,
    child_exited: Mutex<bool>,
    kill_signal: Notify,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

/// Locks a std mutex, recovering from poisoning (the codebase-wide discipline:
/// a poisoned lock is recovered, never propagated).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn state(&self) -> ConnectionState {
        *lock(&self.state)
    }

    /// Transitions Active → ShuttingDown. Returns `false` when the
    /// transition already happened (or the connection is dead), so callers
    /// can make stop idempotent.
    fn begin_shutdown(&self) -> bool {
        let mut state = lock(&self.state);
        if *state == ConnectionState::Active {
            *state = ConnectionState::ShuttingDown;
            return true;
        }
        false
    }

    /// Terminal transition: fail every pending request and fire the crash
    /// callback exactly once on an UNEXPECTED death. Idempotent — the first
    /// call wins.
    fn die(&self, reason: &str) {
        let expected = {
            let mut state = lock(&self.state);
            if *state == ConnectionState::Dead {
                return;
            }
            let expected = *state == ConnectionState::ShuttingDown;
            *state = ConnectionState::Dead;
            *lock(&self.dead_reason) = Some(reason.to_owned());
            expected
        };
        let pending: Vec<oneshot::Sender<Reply>> = lock(&self.pending)
            .drain()
            .map(|(_, sender)| sender)
            .collect();
        for sender in pending {
            let _ = sender.send(Reply::Died(reason.to_owned()));
        }
        // A dead connection must never orphan a live child whose stdout
        // vanished (contract 202 stdio EOF 场景): always signal the kill.
        self.kill_signal.notify_one();
        if !expected {
            let callback = lock(&self.crash_callback).take();
            if let Some(callback) = callback {
                callback(reason);
            }
        }
    }
}

/// One live LSP connection: a framed writer, a background read loop and —
/// for spawned servers — the child lifecycle.
pub struct Connection {
    shared: Arc<Shared>,
    read_handle: JoinHandle<()>,
    wait_handle: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("server", &self.shared.server)
            .field("state", &self.shared.state())
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// Spawns `command` as the LSP server process: stdin/stdout/stderr are
    /// piped (stderr is drained and DISCARDED — never read into context, so a
    /// chatty server cannot block on a full pipe buffer), the child env
    /// inherits the parent with `env` overrides (shadow-mcp spawn discipline),
    /// `kill_on_drop` guarantees no orphan, and Windows gets
    /// `CREATE_NO_WINDOW` (contract 202 传输决策).
    ///
    /// # Errors
    ///
    /// Returns a transport error when the process cannot be spawned.
    pub fn spawn(
        server: &str,
        command: &[String],
        env: &[(String, String)],
    ) -> Result<Self, LspError> {
        let Some((program, program_args)) = command.split_first() else {
            return Err(LspError::Transport {
                server: server.to_owned(),
                message: "lsp server command array is empty".to_owned(),
            });
        };
        let mut process = tokio::process::Command::new(program);
        process
            .args(program_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (name, value) in env {
            process.env(name, value);
        }
        // CREATE_NO_WINDOW: a console subprocess must not flash a console
        // window on Windows (contract 202 windowsHide 对齐).
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            process.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = process.spawn().map_err(|error| LspError::Transport {
            server: server.to_owned(),
            message: format!("spawn failed: {error}"),
        })?;
        let pid = child.id();
        let stdin = child.stdin.take().ok_or_else(|| LspError::Transport {
            server: server.to_owned(),
            message: "stdin pipe unavailable".to_owned(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| LspError::Transport {
            server: server.to_owned(),
            message: "stdout pipe unavailable".to_owned(),
        })?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                // Drain-and-discard: stderr never enters any buffer or the
                // model context; reading only keeps the pipe from filling.
                let mut stderr = stderr;
                let mut sink = tokio::io::sink();
                let _ = tokio::io::copy(&mut stderr, &mut sink).await;
            });
        }
        let connection = Self::from_io(server, stdout, stdin);
        *lock(&connection.shared.child_pid) = pid;
        let wait_shared = Arc::clone(&connection.shared);
        let wait_handle = tokio::spawn(async move {
            wait_on_child(child, wait_shared).await;
        });
        *lock(&connection.wait_handle) = Some(wait_handle);
        Ok(connection)
    }

    /// Builds a connection over an arbitrary framed byte pair (the in-memory
    /// test seam; production uses [`Connection::spawn`]).
    #[must_use]
    pub fn from_io<R, W>(server: &str, reader: R, writer: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let shared = Arc::new(Shared {
            server: server.to_owned(),
            state: Mutex::new(ConnectionState::Active),
            dead_reason: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            writer: tokio::sync::Mutex::new(Box::new(writer)),
            notification_handler: Mutex::new(None),
            request_handler: Mutex::new(None),
            crash_callback: Mutex::new(None),
            child_pid: Mutex::new(None),
            child_exited: Mutex::new(false),
            kill_signal: Notify::new(),
        });
        let read_shared = Arc::clone(&shared);
        let read_handle = tokio::spawn(async move {
            read_loop(reader, read_shared).await;
        });
        Self {
            shared,
            read_handle,
            wait_handle: Mutex::new(None),
        }
    }

    /// The current lifecycle state.
    #[must_use]
    pub fn state(&self) -> ConnectionState {
        self.shared.state()
    }

    /// Why the connection died (`None` while alive).
    #[must_use]
    pub fn dead_reason(&self) -> Option<String> {
        lock(&self.shared.dead_reason).clone()
    }

    /// The spawned child's process id (`None` for in-memory connections).
    #[must_use]
    pub fn child_id(&self) -> Option<u32> {
        *lock(&self.shared.child_pid)
    }

    /// Whether the spawned child was reaped (`wait` returned).
    #[must_use]
    pub fn child_exited(&self) -> bool {
        *lock(&self.shared.child_exited)
    }

    /// Installs the notification handler (single subscription face).
    pub fn set_notification_handler(&self, handler: NotificationHandler) {
        *lock(&self.shared.notification_handler) = Some(handler);
    }

    /// Installs the server-to-client request handler.
    pub fn set_server_request_handler(&self, handler: ServerRequestHandler) {
        *lock(&self.shared.request_handler) = Some(handler);
    }

    /// Installs the crash callback, fired exactly once on unexpected death.
    pub fn set_crash_callback(&self, callback: CrashCallback) {
        *lock(&self.shared.crash_callback) = Some(callback);
    }

    /// Sends one request and awaits the routed response. `timeout` is the
    /// per-request deadline (contract 202 请求级超时决策): a timed-out
    /// request is failed as a transport error and its pending slot removed
    /// (a late response is then dropped, never misrouted), while the read
    /// loop and the server-push face keep flowing.
    ///
    /// # Errors
    ///
    /// Transport when the connection is dead, the write fails or the
    /// deadline expires; protocol when the server answers a JSON-RPC error.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, LspError> {
        if self.shared.state() == ConnectionState::Dead {
            return Err(self.transport_error("connection is dead"));
        }
        let id = self.shared.next_id.fetch_add(1, AtomicOrdering::SeqCst) + 1;
        let (sender, receiver) = oneshot::channel();
        lock(&self.shared.pending).insert(id, sender);
        let mut request = serde_json::json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id,
            "method": method,
        });
        if !params.is_null() {
            request["params"] = params;
        }
        if let Err(message) = self.write_value(&request).await {
            lock(&self.shared.pending).remove(&id);
            return Err(self.transport_error(&message));
        }
        let reply = match timeout {
            Some(deadline) => match tokio::time::timeout(deadline, receiver).await {
                Ok(reply) => reply,
                Err(_elapsed) => {
                    lock(&self.shared.pending).remove(&id);
                    return Err(
                        self.transport_error(&format!("`{method}` timed out after {deadline:?}"))
                    );
                }
            },
            None => receiver.await,
        };
        match reply {
            Ok(Reply::Result(value)) => Ok(value),
            Ok(Reply::RpcError(code, message)) => Err(LspError::Protocol {
                server: self.shared.server.clone(),
                code,
                message,
            }),
            Ok(Reply::Died(reason)) => Err(self.transport_error(&format!(
                "connection lost while `{method}` was in flight: {reason}"
            ))),
            Err(_canceled) => Err(self.transport_error("connection lost")),
        }
    }

    /// Writes one notification (fire-and-forget; write failures surface as
    /// transport errors, shadow-mcp notify discipline).
    ///
    /// # Errors
    ///
    /// Transport when the connection is dead or the write fails.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        if self.shared.state() == ConnectionState::Dead {
            return Err(self.transport_error("connection is dead"));
        }
        let mut notification = serde_json::json!({
            "jsonrpc": JSONRPC_VERSION,
            "method": method,
        });
        if !params.is_null() {
            notification["params"] = params;
        }
        self.write_value(&notification)
            .await
            .map_err(|message| self.transport_error(&message))
    }

    /// Graceful stop (contract 202 优雅停止顺序): `shutdown` request → `exit`
    /// notification → connection release → child kill. The shutdown response
    /// wait is bounded by `shutdown_timeout`; on exhaustion the child is
    /// force-killed and the call still returns (contract 203 强杀场景).
    pub async fn stop(&self, shutdown_timeout: Duration) {
        if self.shared.begin_shutdown() {
            let _ = self
                .request(METHOD_SHUTDOWN, Value::Null, Some(shutdown_timeout))
                .await;
            let _ = self.notify(NOTIFICATION_EXIT, Value::Null).await;
        }
        self.reap(EXIT_NOTIFICATION_GRACE, shutdown_timeout).await;
    }

    /// Abrupt teardown (no exit grace): marks the shutdown expected (no
    /// crash callback), kills the child and awaits the reap, bounded.
    pub async fn kill_and_reap(&self) {
        self.shared.begin_shutdown();
        self.reap(Duration::ZERO, Duration::from_secs(2)).await;
    }

    /// Shared stop tail: a grace window for the server to exit on its own
    /// after the `exit` notification (a well-behaved server's final frames
    /// and its own bookkeeping land before any kill), THEN the terminal
    /// transition + kill signal + a bounded wait. The grace runs BEFORE
    /// `die()` on purpose: `die()` signals the kill, so signalling first
    /// would void the grace.
    async fn reap(&self, grace: Duration, timeout: Duration) {
        let mut handle = lock(&self.wait_handle).take();
        if !grace.is_zero()
            && let Some(slot) = handle.as_mut()
            && tokio::time::timeout(grace, &mut *slot).await.is_ok()
        {
            // The server exited on its own after the exit notification.
            self.shared.die("shutdown");
            return;
        }
        self.shared.die("shutdown");
        self.shared.kill_signal.notify_one();
        if let Some(slot) = handle {
            let _ = tokio::time::timeout(timeout, slot).await;
        }
    }

    /// Serializes and writes one framed value.
    async fn write_value(&self, value: &Value) -> Result<(), String> {
        let body =
            serde_json::to_vec(value).map_err(|error| format!("serialization failed: {error}"))?;
        let frame = encode_frame(&body);
        let mut writer = self.shared.writer.lock().await;
        writer
            .write_all(&frame)
            .await
            .map_err(|error| format!("write failed: {error}"))?;
        writer
            .flush()
            .await
            .map_err(|error| format!("flush failed: {error}"))
    }

    /// Builds a transport error carrying this connection's server name.
    fn transport_error(&self, message: &str) -> LspError {
        LspError::Transport {
            server: self.shared.server.clone(),
            message: message.to_owned(),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Dropping never counts as a crash: mark the shutdown expected,
        // resolve pending requests, break the read loop and signal the kill.
        // kill_on_drop on the child is the final backstop.
        self.shared.begin_shutdown();
        self.shared.die("connection dropped");
        self.read_handle.abort();
        self.shared.kill_signal.notify_one();
    }
}

/// The child reaper task: awaits exit (crash判据 1: non-zero exit) or the
/// kill signal, then reaps so no zombie survives.
async fn wait_on_child(mut child: Child, shared: Arc<Shared>) {
    tokio::select! {
        status = child.wait() => {
            *lock(&shared.child_exited) = true;
            match status {
                Ok(exit) if exit.success() => {
                    // A zero exit without a shutdown request still kills the
                    // connection (stdout EOF判据 fires alongside); the state
                    // transition here is idempotent with the read loop's.
                    shared.die("process exited");
                }
                Ok(exit) => {
                    shared.die(&format!("process exited with {exit}"));
                }
                Err(error) => {
                    shared.die(&format!("waiting on the child failed: {error}"));
                }
            }
        }
        () = shared.kill_signal.notified() => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            *lock(&shared.child_exited) = true;
        }
    }
}

/// The background read loop (crash判据 2: stdio EOF): decodes frames,
/// routes responses by id, dispatches notifications and answers
/// server-to-client requests. Terminal conditions (EOF / frame error / read
/// error) drive the connection's death transition.
async fn read_loop<R: AsyncRead + Unpin>(mut reader: R, shared: Arc<Shared>) {
    let mut decoder = FrameDecoder::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => {
                let reason = match decoder.finish() {
                    Ok(()) => "server closed the stream (stdio EOF)".to_owned(),
                    Err(partial) => format!("stdio EOF with a partial frame: {partial}"),
                };
                shared.die(&reason);
                return;
            }
            Ok(read) => {
                decoder.feed(&chunk[..read]);
                loop {
                    match decoder.next_frame() {
                        Ok(Some(body)) => dispatch(&shared, &body).await,
                        Ok(None) => break,
                        Err(error) => {
                            shared.die(&format!("frame error: {error}"));
                            return;
                        }
                    }
                }
            }
            Err(error) => {
                shared.die(&format!("read failed: {error}"));
                return;
            }
        }
    }
}

/// Classifies and routes one decoded frame body.
async fn dispatch(shared: &Arc<Shared>, body: &[u8]) {
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        // Unparseable frames are skipped, not fatal (shadow-mcp contract 089
        // discipline): the stream keeps flowing for the real responses.
        return;
    };
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").filter(|id| !id.is_null()).cloned();
    match (method, id) {
        (Some(method), Some(id)) => {
            answer_server_request(shared, id, method.to_owned(), &message).await;
        }
        (Some(method), None) => {
            let handler = lock(&shared.notification_handler).clone();
            if let Some(handler) = handler {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                handler(method, &params);
            }
        }
        (None, Some(id)) => {
            let Some(numeric_id) = id.as_u64() else {
                return;
            };
            let sender = lock(&shared.pending).remove(&numeric_id);
            if let Some(sender) = sender {
                let reply = match message.get("error") {
                    Some(error) => {
                        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let text = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        Reply::RpcError(code, text)
                    }
                    None => Reply::Result(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = sender.send(reply);
            }
        }
        (None, None) => {}
    }
}

/// Answers a server-to-client request: the installed handler wins; absent a
/// handler (or a `None` from it) the reply is `MethodNotFound` (contract 202
/// 未知客户端请求场景 — 按协议回错).
async fn answer_server_request(shared: &Arc<Shared>, id: Value, method: String, message: &Value) {
    let handler = lock(&shared.request_handler).clone();
    let reply = match handler {
        Some(handler) => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            match handler(method.clone(), params).await {
                Some(Ok(result)) => {
                    serde_json::json!({"jsonrpc": JSONRPC_VERSION, "id": id, "result": result})
                }
                Some(Err((code, text))) => serde_json::json!({
                    "jsonrpc": JSONRPC_VERSION,
                    "id": id,
                    "error": {"code": code, "message": text}
                }),
                None => method_not_found(&id, &method),
            }
        }
        None => method_not_found(&id, &method),
    };
    // A failed answer write means the connection is broken; the read loop's
    // next read surfaces the death, so this is intentionally best-effort.
    let Ok(body) = serde_json::to_vec(&reply) else {
        return;
    };
    let frame = encode_frame(&body);
    let mut writer = shared.writer.lock().await;
    let _ = writer.write_all(&frame).await;
    let _ = writer.flush().await;
}

/// Builds a `MethodNotFound` JSON-RPC error response.
fn method_not_found(id: &Value, method: &str) -> Value {
    serde_json::json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": {
            "code": METHOD_NOT_FOUND_CODE,
            "message": format!("method not implemented by the client: `{method}`")
        }
    })
}
