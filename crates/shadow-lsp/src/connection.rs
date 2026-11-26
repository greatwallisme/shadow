//! LSP connection (contract 202): owns the child process (when spawned), the
//! background read loop, response routing by request id (out-of-order safe),
//! notification dispatch and server-to-client request answering.
//!
//! Death判据 (contract 202 已定决策): a non-zero child exit OR a stdio EOF
//! means the connection is dead — state flips to dead, the crash callback
//! fires exactly once, and every in-flight request resolves as a transport
//! error.
//!
//! Transport hardening (review round): every frame write carries a deadline
//! (a server that stops reading stdin cannot hang the client), frame decoding
//! is cursor-based with an unframed-flood cap, and frame dispatch runs off
//! the read loop on its own task so a slow server-request handler can never
//! stall response routing or EOF detection. The decoupling is bounded, not
//! unbounded: the read loop → dispatch queue holds at most
//! [`FRAME_QUEUE_CAPACITY`] frames and at most
//! [`MAX_CONCURRENT_SERVER_REQUESTS`] handlers run at once, so a runaway
//! server meets backpressure instead of walking the process toward OOM.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use shadow_protocol::lock::lock;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::process::Child;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio::task::JoinHandle;

use crate::error::LspError;
use crate::frame::{FrameDecoder, encode_frame};
use crate::protocol::{JSONRPC_VERSION, METHOD_NOT_FOUND_CODE, METHOD_SHUTDOWN, NOTIFICATION_EXIT};

/// The write-path deadline: a server that stopped reading stdin fills its OS
/// pipe buffer (64KiB class), after which `write_all` would block forever and
/// hang every request, the notification face and the stop sequence with it.
/// Each write and flush gets this deadline; exhaustion kills the connection
/// (a half-written frame corrupts all later bytes, so the stream cannot
/// recover).
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// The grace window after the `exit` notification for a well-behaved server
/// to exit on its own before the kill signal fires, reused as the stdout
/// harvest window after a natural child exit (contract 202 停止顺序).
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// The decoded-frame queue capacity (review round #2): the read loop and the
/// dispatch task stay decoupled (a slow server-request handler must never
/// stall response harvesting or EOF detection), but the queue between them
/// needs a bound — a runaway server pushing 16MiB frames must hit
/// backpressure instead of growing the process toward OOM. A well-behaved
/// server never fills this: its frames arrive at the pace the client's own
/// requests and pushes produce. The trade-off is deliberate and bounded:
/// `send` awaits when full, so an extreme flood delays EOF detection on the
/// read loop — preferable to unbounded memory.
const FRAME_QUEUE_CAPACITY: usize = 256;

/// The byte ledger cap on the read loop's in-flight frame backlog
/// (third-party review 2026-10-05, lsp NL-2): the frame-count cap alone
/// still admits 256 × 16MiB ≈ 4GiB, so the "never walks the process toward
/// OOM" claim quantified to nothing. The read loop accumulates the body
/// bytes of every queued-but-undispatched frame; past this cap (four
/// maximum-size frames) the connection dies — a server overflowing a
/// 64MiB dispatch window is pathological, and a bounded disconnect beats
/// unbounded growth. Normal servers never come close: frames are
/// dispatched at the rate they arrive.
const FRAME_BACKLOG_MAX_BYTES: u64 = 4 * crate::frame::MAX_FRAME_BYTES as u64;

/// The concurrent server-to-client request handler cap (review round #2):
/// answers run detached from the frame queue, so without a cap a request
/// flood would run unbounded handler tasks at once. Beyond the cap new
/// answers wait on the semaphore before doing any work; the frame queue
/// itself stays the backlog bound.
const MAX_CONCURRENT_SERVER_REQUESTS: usize = 64;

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

/// Shared, interior-mutable connection state (read loop / reaper task /
/// dispatch task / API).
struct Shared {
    server: String,
    state: Mutex<ConnectionState>,
    dead_reason: Mutex<Option<String>>,
    pending: Mutex<HashMap<Value, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Unpin + Send>>,
    notification_handler: Mutex<Option<NotificationHandler>>,
    request_handler: Mutex<Option<ServerRequestHandler>>,
    crash_callback: Mutex<Option<CrashCallback>>,
    child_pid: Mutex<Option<u32>>,
    child_exited: Mutex<bool>,
    /// The reaper's exit note (`process exited ...`), recorded when `wait`
    /// returns so the read loop can compose it into the EOF death reason.
    exit_status: Mutex<Option<String>>,
    kill_signal: Notify,
    /// Fired by `die`: wakes the reaper's stdout harvest window once the
    /// terminal transition happened.
    death_signal: Notify,
    /// Bounds the concurrent server-to-client request handlers (review
    /// round #2): acquired inside each answer task before any work.
    server_request_permits: Arc<Semaphore>,
    /// The byte ledger of frames queued for dispatch but not yet consumed
    /// (third-party review 2026-10-05, lsp NL-2): read_loop credits on
    /// send, dispatch_task settles on consume. Crossed
    /// [`FRAME_BACKLOG_MAX_BYTES`], the connection dies — the quantified
    /// memory bound the frame-count cap alone never delivered.
    frame_backlog_bytes: AtomicU64,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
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
    ///
    /// This deliberately does NOT signal the kill: the kill is the duty of
    /// the paths that know the child must die now (EOF / frame error / read
    /// error / an exhausted grace window / Drop). Signalling from here would
    /// void every grace window the callers set up before dying.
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
        // Wake the reaper's harvest window: the terminal transition happened.
        self.death_signal.notify_one();
        if !expected {
            let callback = lock(&self.crash_callback).take();
            if let Some(callback) = callback {
                callback(reason);
            }
        }
    }
}

/// One live LSP connection: a framed writer, a background read loop, a frame
/// dispatch task and — for spawned servers — the child lifecycle.
pub struct Connection {
    shared: Arc<Shared>,
    read_handle: JoinHandle<()>,
    wait_handle: Mutex<Option<JoinHandle<()>>>,
}

/// One item handed from the read loop to the dispatch task.
enum Decoded {
    /// A complete frame body to classify and route.
    Frame(Vec<u8>),
    /// The stream ended (EOF / frame error / read error). Carrying the death
    /// through the SAME queue is what keeps the answer-then-exit ordering:
    /// every earlier frame is routed before the pending drain can strand it.
    Terminal(String),
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("server", &self.shared.server)
            .field("state", &self.shared.state())
            .finish_non_exhaustive()
    }
}

/// Removes the request's pending slot when the request future is dropped
/// before its response routes (a caller cancelling via `select!`, a timeout
/// wrapper or an abort must not leak the slot). Removal is idempotent: once
/// the router or a timeout arm took the entry, the drop finds nothing.
struct PendingSlotGuard {
    shared: Arc<Shared>,
    key: Value,
}

impl Drop for PendingSlotGuard {
    fn drop(&mut self) {
        lock(&self.shared.pending).remove(&self.key);
    }
}

impl Connection {
    /// Spawns `command` as the LSP server process: stdin/stdout/stderr are
    /// piped (stderr is drained and DISCARDED — never read into context, so a
    /// chatty server cannot block on a full pipe buffer), the child env is
    /// CLEARED and re-seeded with the operational minimum plus the per-server
    /// `env` entries (shadow-mcp spawn discipline, contract 079),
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
        process.args(program_args).env_clear().kill_on_drop(true);
        // Lead a new process group so termination reaches the whole tree.
        // `kill_on_drop` only signals the DIRECT child, and the canonical
        // language server is `npx -y <pkg>` / a wrapper script, which
        // immediately spawns a GRANDCHILD inheriting the pipes: the direct
        // child dies, the grandchild keeps the write ends open, and the read
        // loop never sees EOF. The hooks runner, the bash tool, the Lua
        // process stdlib and the MCP stdio transport all set this; this face
        // was the one that did not.
        #[cfg(unix)]
        process.process_group(0);
        // A language server is third-party code (often `npx -y <pkg>`) with
        // a trust level below the shadow process; it must not inherit the
        // operator's full environment. Clear first, then re-seed the
        // operational minimum — PATH, the platform home variable (a
        // language server reads `~/.cargo`, `~/.config`, ...), and the
        // Windows loader pair (contract 079, single-sourced to
        // `shadow_protocol::child_env`) — then apply the per-server `env`
        // entries on top of that floor.
        shadow_protocol::child_env::seed_operational_env_tokio(&mut process);
        for (name, value) in env {
            process.env(name, value);
        }
        process.stdin(Stdio::piped());
        process.stdout(Stdio::piped());
        process.stderr(Stdio::piped());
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
            exit_status: Mutex::new(None),
            kill_signal: Notify::new(),
            death_signal: Notify::new(),
            server_request_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_SERVER_REQUESTS)),
            frame_backlog_bytes: AtomicU64::new(0),
        });
        let (frames_tx, frames_rx) = channel::<Decoded>(FRAME_QUEUE_CAPACITY);
        let read_shared = Arc::clone(&shared);
        let read_handle = tokio::spawn(async move {
            read_loop(reader, read_shared, frames_tx).await;
        });
        // No stored handle: the dispatch task ends on its own when the read
        // loop's sender drops (EOF, read error, or the Drop abort).
        let dispatch_shared = Arc::clone(&shared);
        tokio::spawn(dispatch_task(dispatch_shared, frames_rx));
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

    /// The three-arm lifecycle gate shared by `request` and `notify`
    /// (review round #18 — the same match was copy-pasted at both faces).
    /// # Errors
    ///
    /// Transport while shutting down or dead.
    fn gate(&self) -> Result<(), LspError> {
        match self.shared.state() {
            ConnectionState::Active => Ok(()),
            ConnectionState::ShuttingDown => {
                Err(self.transport_error("connection is shutting down"))
            }
            ConnectionState::Dead => Err(self.transport_error("connection is dead")),
        }
    }

    /// Sends one request and awaits the routed response. `timeout` is the
    /// per-request deadline (contract 202 请求级超时决策): a timed-out
    /// request is failed as a transport error and its pending slot removed
    /// (a late response is then dropped, never misrouted), while the read
    /// loop and the server-push face keep flowing.
    ///
    /// The routed response is matched by the JSON-RPC id value; a
    /// string-normalized echo of a numeric id (proxy/gateway shape) still
    /// matches.
    ///
    /// # Errors
    ///
    /// Transport when the connection is dead or shutting down, the write
    /// fails or times out, or the deadline expires; protocol when the server
    /// answers a JSON-RPC error.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, LspError> {
        self.gate()?;
        self.request_inner(method, params, timeout).await
    }

    /// The gate-free request path: `stop()`'s own shutdown round-trip must
    /// flow while the state is ShuttingDown, so it bypasses the public gate.
    async fn request_inner(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, LspError> {
        let id = self.shared.next_id.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        let guard = PendingSlotGuard {
            shared: Arc::clone(&self.shared),
            key: Value::from(id),
        };
        let (sender, receiver) = oneshot::channel();
        lock(&self.shared.pending).insert(guard.key.clone(), sender);
        let mut request = serde_json::json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id,
            "method": method,
        });
        if !params.is_null() {
            request["params"] = params;
        }
        if let Err(message) = self.write_value(&request).await {
            return Err(self.transport_error(&message));
        }
        let reply = match timeout {
            Some(deadline) => match tokio::time::timeout(deadline, receiver).await {
                Ok(reply) => reply,
                Err(_elapsed) => {
                    // The guard drops the pending slot; a late response then
                    // finds no slot and is dropped, never misrouted.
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
    /// Transport when the connection is dead or shutting down, or the write
    /// fails or times out.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        self.gate()?;
        self.notify_inner(method, params).await
    }

    /// The gate-free notification path: `stop()`'s own `exit` notification
    /// must flow while the state is ShuttingDown.
    async fn notify_inner(&self, method: &str, params: Value) -> Result<(), LspError> {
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
            // The shutdown round-trip is the one writer allowed in the
            // ShuttingDown window: it goes through the gate-free inner faces.
            let _ = self
                .request_inner(METHOD_SHUTDOWN, Value::Null, Some(shutdown_timeout))
                .await;
            let _ = self.notify_inner(NOTIFICATION_EXIT, Value::Null).await;
        }
        self.reap(SHUTDOWN_GRACE, shutdown_timeout).await;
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
    /// transition + kill signal + a bounded wait. `die()` does not signal
    /// the kill itself (that is the unexpected-death paths' duty), so the
    /// kill signal fires here exactly when the grace is exhausted.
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
        write_frame(&self.shared, &encode_frame(&body)).await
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
        // resolve pending requests, break the read loop (which ends the
        // dispatch task via the dropped channel sender) and signal the kill.
        // kill_on_drop on the child is the final backstop.
        self.shared.begin_shutdown();
        self.shared.die("connection dropped");
        self.read_handle.abort();
        self.shared.kill_signal.notify_one();
    }
}

/// Writes one raw frame under the write deadline. A timeout kills the
/// connection: the frame may have landed half-written, and every byte that
/// follows a half-written frame is stream garbage — the connection cannot
/// recover, so it dies instead of poisoning later requests.
async fn write_frame(shared: &Shared, frame: &[u8]) -> Result<(), String> {
    let timed_out = || {
        format!("write timed out after {WRITE_TIMEOUT:?} (server may have stopped reading stdin)")
    };
    // The deadline-exhaustion disposition shared by the write and flush
    // arms (review round #18): a timeout kills the connection — the frame
    // may have landed half-written, and every byte that follows a
    // half-written frame is stream garbage the connection cannot recover
    // from.
    let expired = |message: String| {
        shared.die(&message);
        shared.kill_signal.notify_one();
        message
    };
    let mut writer = shared.writer.lock().await;
    match tokio::time::timeout(WRITE_TIMEOUT, writer.write_all(frame)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(format!("write failed: {error}")),
        Err(_elapsed) => return Err(expired(timed_out())),
    }
    match tokio::time::timeout(WRITE_TIMEOUT, writer.flush()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("flush failed: {error}")),
        Err(_elapsed) => Err(expired(timed_out())),
    }
}

/// The child reaper task: awaits exit (crash判据 1: non-zero exit) or the
/// kill signal, then reaps so no zombie survives.
///
/// A natural exit does NOT die the connection immediately: complete response
/// frames may still sit unread in the stdout pipe (a server that answers and
/// exits quickly would otherwise get its answers resolved as transport
/// errors). The exit is recorded and the read loop gets a harvest window to
/// drain the pipe and observe the EOF that finishes the connection; only if
/// EOF never arrives does this task fail the connection itself.
async fn wait_on_child(mut child: Child, shared: Arc<Shared>) {
    tokio::select! {
        status = child.wait() => {
            *lock(&shared.child_exited) = true;
            let crashed = match &status {
                Ok(exit) => !exit.success(),
                Err(_) => true,
            };
            let note = match status {
                Ok(exit) if exit.success() => "process exited".to_owned(),
                Ok(exit) => format!("process exited with {exit}"),
                Err(error) => format!("waiting on the child failed: {error}"),
            };
            *lock(&shared.exit_status) = Some(note.clone());
            if crashed {
                // Crash判据 (review round #7): a non-zero exit (or a failed
                // wait) is death NOW — the harvest window exists for NATURAL
                // exits, where answered-but-unread frames may still drain.
                // A crash that sat through it left the state Active for up
                // to SHUTDOWN_GRACE, so ensure_started handed out a doomed
                // client and the failure surfaced as a bare broken pipe
                // instead of the true crash reason. die() only flips the
                // state and resolves pending requests; frames already queued
                // still drain through dispatch (notifications land), and the
                // no-kill path is correct here — the child is already reaped.
                shared.die(&note);
                return;
            }
            if tokio::time::timeout(SHUTDOWN_GRACE, shared.death_signal.notified())
                .await
                .is_err()
            {
                // EOF never arrived: stdout is not closing (a hung or
                // fd-inheriting server). The read loop cannot finish the
                // connection, so this task does; the kill signal is a
                // formality (the child is already gone) that keeps the
                // shutdown contract uniform.
                let reason = format!("{note}; stdout never reached EOF");
                shared.die(&reason);
                shared.kill_signal.notify_one();
            }
        }
        () = shared.kill_signal.notified() => {
            // Signal the GROUP, not just the direct child: an `npx` wrapper's
            // grandchild inherits the pipes and would keep stdout open, so
            // waiting on the direct child alone never unblocks the reader.
            // `pid` feeds the group kill, which is unix-only; computing it
            // unconditionally left it unused on Windows.
            #[cfg(unix)]
            let pid = child.id();
            let _ = child.start_kill();
            #[cfg(unix)]
            if let Some(pid) = pid {
                shadow_protocol::process::kill_process_group_tree(pid);
            }
            let _ = child.wait().await;
            *lock(&shared.child_exited) = true;
        }
    }
}

/// The background read loop (crash判据 2: stdio EOF): decodes frames and
/// hands them to the dispatch task over the bounded frame queue — never
/// awaits frame handling itself, so neither a slow server-request handler
/// nor a contended write lock can stall response harvesting or EOF
/// detection. The queue bound ([`FRAME_QUEUE_CAPACITY`]) is the deliberate
/// backpressure point: on a frame flood the read loop parks on `send` until
/// the dispatch task drains (delayed EOF beats unbounded memory). Terminal
/// conditions (EOF / frame error / read error) are queued as
/// [`Decoded::Terminal`] so the death transition happens AFTER every
/// earlier frame has been routed.
async fn read_loop<R: AsyncRead + Unpin>(
    mut reader: R,
    shared: Arc<Shared>,
    frames: Sender<Decoded>,
) {
    let mut decoder = FrameDecoder::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => {
                let eof_reason = match decoder.finish() {
                    Ok(()) => "server closed the stream (stdio EOF)".to_owned(),
                    Err(partial) => format!("stdio EOF with a partial frame: {partial}"),
                };
                // Compose the reaper's exit note into the reason: the EOF
                // plus how the process itself exited is the full death
                // record (the harvest window made this ordering possible).
                let reason = match lock(&shared.exit_status).clone() {
                    Some(note) => format!("{eof_reason}; {note}"),
                    None => eof_reason,
                };
                let _ = frames.send(Decoded::Terminal(reason)).await;
                return;
            }
            Ok(read) => {
                decoder.feed(&chunk[..read]);
                loop {
                    match decoder.next_frame() {
                        Ok(Some(body)) => {
                            // The dispatch task lives exactly as long as
                            // this sender, so the send cannot fail here; a
                            // closed channel would be a defect — die
                            // directly (no dispatch task remains to consume
                            // a Terminal) and stop reading.
                            let bytes = body.len() as u64;
                            let in_flight = shared
                                .frame_backlog_bytes
                                .fetch_add(bytes, AtomicOrdering::Relaxed);
                            if in_flight + bytes > FRAME_BACKLOG_MAX_BYTES {
                                shared
                                    .frame_backlog_bytes
                                    .fetch_sub(bytes, AtomicOrdering::Relaxed);
                                let reason = format!(
                                    "dispatch backlog exceeded {FRAME_BACKLOG_MAX_BYTES} bytes"
                                );
                                shared.die(&reason);
                                shared.kill_signal.notify_one();
                                return;
                            }
                            if frames.send(Decoded::Frame(body)).await.is_err() {
                                shared.die("dispatch channel closed");
                                shared.kill_signal.notify_one();
                                return;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = frames
                                .send(Decoded::Terminal(format!("frame error: {error}")))
                                .await;
                            return;
                        }
                    }
                }
            }
            Err(error) => {
                let _ = frames
                    .send(Decoded::Terminal(format!("read failed: {error}")))
                    .await;
                return;
            }
        }
    }
}

/// Consumes decoded frames off the read loop's channel. Response routing and
/// notification dispatch keep their FIFO order; a server-to-client request
/// is answered on its own task so its handler's await can never stall the
/// frame queue. The notification handler runs inline by contract — the 204
/// diagnostic callback is a synchronous short critical section; if a handler
/// ever becomes slow, evaluate a handler pool there (out of scope here).
async fn dispatch_task(shared: Arc<Shared>, mut frames: Receiver<Decoded>) {
    while let Some(item) = frames.recv().await {
        match item {
            Decoded::Frame(body) => {
                let answer = dispatch(&shared, &body);
                // The frame is routed: release its bytes from the read
                // loop's backlog ledger (the read loop may credit again).
                shared
                    .frame_backlog_bytes
                    .fetch_sub(body.len() as u64, AtomicOrdering::Relaxed);
                // The answer spawn (lsp NL-3): the permit is acquired HERE,
                // before spawning, so the answer-task population equals the
                // semaphore cap. Waiting for the permit parks the dispatch
                // loop, the frame queue backs up, and the byte ledger's
                // disconnect bound is the outer guard.
                if let Some((id, method, params)) = answer {
                    let Ok(answer_permit) = std::sync::Arc::<tokio::sync::Semaphore>::clone(
                        &shared.server_request_permits,
                    )
                    .acquire_owned()
                    .await
                    else {
                        // The semaphore is never closed; the error arm is
                        // unreachable.
                        return;
                    };
                    tokio::spawn(answer_server_request_with_permit(
                        Arc::clone(&shared),
                        id,
                        method,
                        params,
                        answer_permit,
                    ));
                }
            }
            Decoded::Terminal(reason) => {
                // The queue drained: every earlier frame was routed, so the
                // pending drain can no longer strand a delivered response.
                // The kill signal rides along — the child must not outlive
                // a dead stdio face.
                shared.die(&reason);
                shared.kill_signal.notify_one();
            }
        }
    }
}

/// Classifies and routes one decoded frame body.
fn dispatch(shared: &Arc<Shared>, body: &[u8]) -> Option<(Value, String, Value)> {
    let Ok(message) = serde_json::from_slice::<Value>(body) else {
        // Unparseable frames are skipped, not fatal (shadow-mcp contract 089
        // discipline): the stream keeps flowing for the real responses.
        return None;
    };
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id").filter(|id| !id.is_null()).cloned();
    match (method, id) {
        (Some(method), Some(id)) => {
            // Detached: the handler's await must stay off the frame queue.
            // If the connection dies while the handler runs, the reply write
            // fails against the dead pipe and is discarded (best-effort).
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let method = method.to_owned();
            // Third-party review 2026-10-05 (lsp NL-3): the spawn decision
            // moves to the async dispatch task, which AWAITS the permit
            // before spawning — the answer-task population is bounded by
            // the semaphore itself, not by the frame flood, and the waiting
            // frames occupy the (byte-ledgered) dispatch queue instead of
            // an unbounded pile of parameter-carrying tasks.
            Some((id, method, params))
        }
        (Some(method), None) => {
            let handler = lock(&shared.notification_handler).clone();
            if let Some(handler) = handler {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                handler(method, &params);
            }
            None
        }
        (None, Some(id)) => {
            let sender = {
                let mut pending = lock(&shared.pending);
                match pending.remove(&id) {
                    Some(sender) => Some(sender),
                    None => match &id {
                        // A proxy/gateway may normalize the numeric id to
                        // its string form (JSON-RPC allows both shapes);
                        // match either echo of our numeric request id.
                        Value::Number(number) => pending.remove(&Value::String(number.to_string())),
                        Value::String(raw) => raw
                            .parse::<u64>()
                            .ok()
                            .and_then(|numeric| pending.remove(&Value::from(numeric))),
                        _ => None,
                    },
                }
            };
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
            None
        }
        (None, None) => None,
    }
}

/// Answers a server-to-client request: the installed handler wins; absent a
/// handler (or a `None` from it) the reply is `MethodNotFound` (contract 202
/// 未知客户端请求场景 — 按协议回错).
async fn answer_server_request_with_permit(
    shared: Arc<Shared>,
    id: Value,
    method: String,
    params: Value,
    _permit: tokio::sync::OwnedSemaphorePermit,
) {
    // The permit is acquired by the dispatch task BEFORE this task spawns
    // (third-party review 2026-10-05, lsp NL-3): the answer-task population
    // equals the semaphore cap instead of growing with the frame flood.
    run_answer(shared, id, method, params).await;
}

/// The answer body: run the installed handler (or fall back to
/// `MethodNotFound`, contract 202 未知客户端请求场景) and write the reply.
/// The concurrency cap is enforced by the caller (the dispatch task acquires
/// an owned permit before spawning); the permit rides into this task so the
/// semaphore stays held for the handler's whole await.
async fn run_answer(shared: Arc<Shared>, id: Value, method: String, params: Value) {
    let handler = lock(&shared.request_handler).clone();
    let reply = match handler {
        Some(handler) => match handler(method.clone(), params).await {
            Some(Ok(result)) => {
                serde_json::json!({"jsonrpc": JSONRPC_VERSION, "id": id, "result": result})
            }
            Some(Err((code, text))) => serde_json::json!({
                "jsonrpc": JSONRPC_VERSION,
                "id": id,
                "error": {"code": code, "message": text}
            }),
            None => method_not_found(&id, &method),
        },
        None => method_not_found(&id, &method),
    };
    let Ok(body) = serde_json::to_vec(&reply) else {
        return;
    };
    // Best-effort: a failed or timed-out answer write means the connection
    // is broken; the write deadline's death transition (or the read loop's
    // next terminal read) surfaces it, so the error itself is discarded.
    let _ = write_frame(&shared, &encode_frame(&body)).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Cancelling a request future (select!/timeout/abort) must release its
    /// pending slot: a long-lived connection that drops requests leaks one
    /// map entry per cancellation otherwise (id keys never repeat).
    #[tokio::test]
    async fn test_lsp_cancelled_request_releases_pending_slot() {
        let (client_writer, _hung_server_reader) = tokio::io::duplex(65_536);
        let (_silent_server_writer, client_reader) = tokio::io::duplex(65_536);
        let connection = Connection::from_io("mem", client_reader, client_writer);
        for _ in 0..200 {
            let request = connection.request("test/slow", serde_json::json!({}), None);
            tokio::select! {
                _ = request => panic!("the silent server must never answer"),
                () = tokio::time::sleep(Duration::from_millis(1)) => {}
            }
        }
        assert_eq!(
            lock(&connection.shared.pending).len(),
            0,
            "every cancelled request freed its slot instead of leaking it"
        );
        // The connection itself is untouched by the cancellations.
        assert_eq!(connection.state(), ConnectionState::Active);
    }

    #[tokio::test]
    async fn test_frame_backlog_byte_ledger_disconnects_flood() {
        // Third-party review 2026-10-05 (lsp NL-2): a server flooding the
        // dispatch queue with maximum-size frames crosses the BYTE ledger
        // and the connection dies — the frame-count cap alone admitted
        // 256 x 16MiB ~= 4GiB. The flood here sends frames of 4 MiB each;
        // 4*16 = 64MiB is the cap, so ~17 frames trip it.
        let (server_writer, client_reader) = tokio::io::duplex(1024 * 1024);
        let (_server_reader, client_writer) = tokio::io::duplex(1024 * 1024);
        let connection = Connection::from_io("flood", client_reader, client_writer);
        // Occupy every handler permit so the dispatch task parks on the
        // acquire and the frames pile up in the ledgered queue — the exact
        // shape where the byte ledger (not the frame-count cap) is the
        // bound.
        connection.set_server_request_handler(Arc::new(|_method, _params| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(61)).await;
                None
            })
        }));
        // Each flood frame is a VALID server-to-client request (the answer
        // path is what the permit ledger bounds); the params pad the body
        // to 2 MiB so the byte ledger accumulates fast — 2 MiB keeps the
        // in-process churn bounded (batch-review note: 4 MiB frames peaked
        // the test process at ~700 MB against the workspace's own
        // resource-hygiene discipline) while 128 frames still pile 33+
        // undispatched frames past the 64 MiB ledger.
        let pad = " ".repeat(crate::frame::MAX_FRAME_BYTES / 8 - 128);
        let flood_frame = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"test/slow\",\"params\":{{\"pad\":\"{pad}\"}}}}"
        )
        .into_bytes();
        let flood_task = tokio::spawn(async move {
            let mut writer = server_writer;
            let frame = crate::frame::encode_frame(&flood_frame);
            // 128 frames = 512 MiB of flood: the first 64 answers each hold
            // a permit (parked handler), so the dispatch loop parks on the
            // 65th and the queue piles up until the ledger trips (~frame
            // 81), well before the flood ends.
            for _ in 0..128 {
                if tokio::io::AsyncWriteExt::write_all(&mut writer, &frame)
                    .await
                    .is_err()
                {
                    return; // the client stopped reading: the flood is over
                }
            }
        });
        // The dispatch queue is 256 frames deep, so the ledger only trips
        // well into the flood; poll for the death.
        let died = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if connection.state() != ConnectionState::Active {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(died.is_ok(), "the connection died within the flood");
        assert!(
            connection
                .dead_reason()
                .is_some_and(|reason| reason.contains("backlog")),
            "the death names the byte ledger: {:?}",
            connection.dead_reason()
        );
        flood_task.abort();
    }
}
