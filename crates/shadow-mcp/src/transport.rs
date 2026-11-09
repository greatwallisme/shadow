//! MCP transports: stdio, streamable HTTP and SSE (contract 012).
//!
//! Each transport implements newline-delimited JSON-RPC 2.0 over its channel.
//! Transport failures (spawn / connect / timeout / closed) surface as
//! [`crate::McpError::Transport`] and map to session error events.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Mutex, RwLock};
use std::time::Duration;

use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader,
    ReadBuf,
};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};

use crate::error::McpError;
use crate::protocol::{
    JSONRPC_VERSION, METHOD_NOT_FOUND_CODE, METHOD_ROOTS_LIST, RpcNotification, RpcRequest,
    RpcResponse,
};

// HTTP bounded-read caps consume the shadow-protocol single source
// (contracts 081/086): no local `const MAX_*_BYTES` definitions may reappear.
use shadow_protocol::http::MAX_BODY_BYTES as MAX_LINE_BYTES;
use shadow_protocol::http::MAX_HEAD_BYTES;

/// A transport that can issue JSON-RPC requests and return responses.
pub trait JsonRpcTransport: Send + std::fmt::Debug {
    /// Sends one request and returns the response `result` (or an error).
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>>;

    /// Writes one notification (no id, no response awaited) — fire and
    /// forget. Write failures surface as transport errors, never silently
    /// swallowed (contract 078).
    fn notify<'a>(
        &'a mut self,
        server: &'a str,
        notification: &'a RpcNotification,
    ) -> futures::future::BoxFuture<'a, Result<(), McpError>>;
}

// ---- contract 226: server-to-client reverse dispatch ----
//
// All three transports share one inbound-frame plumbing shape: a background
// read loop parses every inbound frame; frames carrying a `method` are
// dispatched to the [`ReverseDispatcher`] and answered through the
// transport's write face; response frames resolve a pending slot in the
// [`FrameHub`]. A `method` frame never enters the pending table — the
// contract-089 invariant (an id collision with a server request must not
// read as "no result") survives the rework verbatim.
//
// 2026-10-01 review revision: the dispatch+answer runs OUTSIDE the read
// loop (a spawned task per reverse request), so a stalled answer POST or a
// server that stops draining its stdin can never delay the delivery of an
// in-flight response frame. The stdio answer write carries a budget; a
// blown budget (or a dead read loop) latches the [`FrameHub`] closed and
// every request arriving afterwards fails immediately instead of waiting
// out its timeout.

/// The stdio reverse-answer write budget: a server that stopped reading its
/// stdin must not hold a stuck write task (and the shared stdin lock)
/// forever — the budget closing the hub fails every pending request fast.
const REVERSE_ANSWER_WRITE_BUDGET: Duration = Duration::from_secs(5);

/// The reverse-routing depth cap: frames embedded in a reverse answer's
/// response body are routed once; a body embedded twice is dropped (no
/// unbounded recursion through crafted servers).
const MAX_REVERSE_ROUTE_DEPTH: u8 = 1;

/// An async reverse handler: receives the request's method name and returns
/// the response `result` value, or an `(error code, message)` pair for the
/// JSON-RPC error frame. (The request id and params are transport-level:
/// v1's only handler, `roots/list`, consumes neither.)
type ReverseHandler = Arc<
    dyn Fn(String) -> futures::future::BoxFuture<'static, Result<Value, (i64, String)>>
        + Send
        + Sync,
>;

/// Registry of server-to-client request handlers (contract 226). A request
/// for an unregistered method is answered with JSON-RPC `-32601`.
#[derive(Clone, Default)]
pub(crate) struct ReverseDispatcher {
    handlers: Arc<Mutex<BTreeMap<String, ReverseHandler>>>,
}

impl ReverseDispatcher {
    /// The v1 dispatcher: `roots/list` answered from the process working
    /// directory (contract 226).
    #[must_use]
    pub fn with_roots() -> Self {
        let dispatcher = Self::default();
        dispatcher.register(
            METHOD_ROOTS_LIST,
            Arc::new(|_method| {
                Box::pin(async move {
                    let cwd = tokio::task::spawn_blocking(std::env::current_dir)
                        .await
                        .map_err(|e| {
                            (
                                crate::protocol::INTERNAL_ERROR_CODE,
                                format!("roots: join failed: {e}"),
                            )
                        })?
                        .map_err(|e| {
                            (
                                crate::protocol::INTERNAL_ERROR_CODE,
                                format!("roots: working directory unavailable: {e}"),
                            )
                        })?;
                    Ok(serde_json::json!({
                        "roots": [ { "uri": file_uri(&cwd) } ]
                    }))
                })
            }),
        );
        dispatcher
    }

    /// Registers (or replaces) the handler for one server-to-client method.
    pub(crate) fn register(&self, method: &str, handler: ReverseHandler) {
        if let Ok(mut handlers) = self.handlers.lock() {
            handlers.insert(method.to_owned(), handler);
        }
    }

    async fn dispatch(&self, method: String) -> Result<Value, (i64, String)> {
        let handler = shadow_protocol::lock::lock(&self.handlers)
            .get(&method)
            .cloned();
        match handler {
            Some(handler) => handler(method.clone()).await,
            None => Err((METHOD_NOT_FOUND_CODE, format!("Method not found: {method}"))),
        }
    }
}

/// How an answered reverse request reaches the server, per transport.
#[derive(Clone)]
pub(crate) enum WriteFace {
    /// stdio: a line through the shared child stdin.
    Stdio {
        server: String,
        stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    },
    /// HTTP and SSE: a POST of the response frame to the (current) endpoint.
    Post {
        server: String,
        url: Arc<RwLock<String>>,
        timeout: Duration,
        extra_headers: Vec<(String, String)>,
    },
}

impl WriteFace {
    /// Writes one JSON value (a reverse-response frame) to the server.
    /// Returns the response body for the POST faces — it may legally carry
    /// further server frames, which the answer task routes back through the
    /// [`FrameHub`] — and `None` for the stdio face or a failed write.
    async fn send_value(&self, value: &Value) -> Option<String> {
        match self {
            Self::Stdio { stdin, .. } => {
                let mut pipe = stdin.lock().await;
                let Ok(line) = serde_json::to_string(value) else {
                    return None;
                };
                let _ = pipe.write_all(format!("{line}\n").as_bytes()).await;
                let _ = pipe.flush().await;
                None
            }
            Self::Post {
                server,
                url,
                timeout,
                extra_headers,
            } => {
                let Ok(body) = serde_json::to_string(value) else {
                    return None;
                };
                let endpoint = url.read().map(|url| url.clone()).unwrap_or_default();
                post_json(server, &endpoint, &body, extra_headers, *timeout)
                    .await
                    .ok()
            }
        }
    }
}

/// Shared inbound-frame plumbing (contract 226): pending response slots plus
/// the reverse dispatcher.
pub(crate) struct FrameHub {
    server: String,
    pending: Mutex<std::collections::HashMap<u64, oneshot::Sender<Result<Value, McpError>>>>,
    /// Bounds the concurrent server-to-client request handlers.
    ///
    /// Every inbound `method` frame used to `tokio::spawn` unconditionally, so
    /// a server could grow the task population without limit by emitting
    /// requests faster than they are answered — one `roots/list` handler even
    /// parks a `spawn_blocking`. `shadow-lsp` bounds the identical situation
    /// with a semaphore; this face had nothing. The permit is acquired INSIDE
    /// the spawned task (see [`Self::route_frame`]) so a slow answer never
    /// stalls the read loop that routes responses.
    reverse_permits: Arc<tokio::sync::Semaphore>,
    /// The read-loop death latch (2026-10-01 review fix): set by [`FrameHub::close`]
    /// (EOF / oversized line / blown answer-write budget). A request arriving
    /// after the latch resolves immediately with the closing error instead of
    /// waiting out its full timeout against a dead stream.
    closed: Mutex<Option<String>>,
    dispatcher: ReverseDispatcher,
}

impl FrameHub {
    fn new(server: &str, dispatcher: ReverseDispatcher) -> Arc<Self> {
        Arc::new(Self {
            server: server.to_owned(),
            pending: Mutex::new(std::collections::HashMap::new()),
            reverse_permits: Arc::new(tokio::sync::Semaphore::new(MAX_INBOUND_REQUESTS)),
            closed: Mutex::new(None),
            dispatcher,
        })
    }

    fn insert(&self, id: u64, sender: oneshot::Sender<Result<Value, McpError>>) {
        // Check-then-insert must be atomic against [`Self::close`]
        // (third-party review 2026-10-05, mcp MF-4): the former two-step
        // form released the `closed` lock before acquiring `pending`, so a
        // close racing between the steps drained an EMPTY table and latched
        // `closed` while this sender landed in it — the request waited out
        // its full timeout instead of failing now. Acquire BOTH locks in
        // the SAME order `close` uses (closed, then pending): either the
        // latch wins (resolve immediately) or the insert lands before the
        // close's drain starts. A poisoned `pending` is fatal either way —
        // resolve the request rather than leak it.
        let Ok(closed) = self.closed.lock() else {
            let _ = sender.send(Err(fill_server(
                McpError::Transport {
                    server: String::new(),
                    message: "response hub lock poisoned".to_owned(),
                },
                &self.server,
            )));
            return;
        };
        let mut pending = shadow_protocol::lock::lock(&self.pending);
        if let Some(message) = closed.as_ref() {
            let _ = sender.send(Err(fill_server(
                McpError::Transport {
                    server: String::new(),
                    message: message.clone(),
                },
                &self.server,
            )));
            return;
        }
        pending.insert(id, sender);
    }

    fn take(&self, id: u64) -> Option<oneshot::Sender<Result<Value, McpError>>> {
        shadow_protocol::lock::lock(&self.pending).remove(&id)
    }

    /// Records one unparseable stdio line without flooding the log.
    ///
    /// The skip itself is contract 089 (a server may emit non-JSON traffic,
    /// e.g. a heartbeat), but a silent skip made a genuinely malformed
    /// response indistinguishable from a heartbeat: the request then timed out
    /// with nothing to point at. Warn on the first few and then every
    /// hundredth, carrying a truncated excerpt so the line is identifiable.
    fn record_unparsed(&self, line: &str, error: &serde_json::Error) {
        use std::sync::atomic::AtomicU32;
        static SEEN: AtomicU32 = AtomicU32::new(0);
        let count = SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if !unparsed_diagnostic_emitted(count) {
            return;
        }
        let excerpt = unparsed_excerpt(line);
        tracing::warn!(
            server = %self.server,
            count,
            error = %error,
            excerpt = %excerpt,
            "mcp stdio: skipped an unparseable line"
        );
    }

    /// Latches the hub closed and resolves every pending slot with `message`
    /// — the read loop died (EOF / oversized line / blown answer-write
    /// budget), so waiting requests must fail now instead of silently
    /// burning their timeout budget, and later requests must fail on arrival.
    /// The first closer wins; later closes are no-ops.
    fn close(&self, message: &str) {
        let drained: Vec<oneshot::Sender<Result<Value, McpError>>> = {
            let Ok(mut closed) = self.closed.lock() else {
                return;
            };
            if closed.is_some() {
                return;
            }
            *closed = Some(message.to_owned());
            shadow_protocol::lock::lock(&self.pending)
                .drain()
                .map(|(_, sender)| sender)
                .collect()
        };
        for sender in drained {
            let _ = sender.send(Err(fill_server(
                McpError::Transport {
                    server: String::new(),
                    message: message.to_owned(),
                },
                &self.server,
            )));
        }
    }

    /// Routes one inbound frame (contract 226). A `method` frame is a
    /// server-to-client request: the dispatch and the answer run in a
    /// spawned task (never in the read loop — a stalled answer write must
    /// not delay in-flight response delivery), the reply carries the
    /// request's id verbatim (any JSON-RPC id shape; only a null id — a
    /// server NOTIFICATION — has nothing to answer) and never enters the
    /// pending table (contract 089). A frame without `method` resolves the
    /// pending slot matching its numeric id, if any.
    fn route_frame(self: &Arc<Self>, frame: RpcResponse, write: &WriteFace, depth: u8) {
        if let Some(method) = frame.method {
            let hub = Arc::clone(self);
            let write = write.clone();
            tokio::spawn(async move {
                // Acquire INSIDE the task, never before spawning: parking the
                // read loop here would stop response routing too, and the
                // server's answers would then back up behind its own requests.
                let Ok(permit) = std::sync::Arc::clone(&hub.reverse_permits)
                    .acquire_owned()
                    .await
                else {
                    // The semaphore is never closed; the error arm is
                    // unreachable.
                    return;
                };
                hub.answer_reverse(method, frame.id, &write, depth).await;
                drop(permit);
            });
            return;
        }
        let Some(id) = frame.id.as_u64() else {
            return;
        };
        let Some(sender) = self.take(id) else {
            // Unmatched ids (late response to an already-timed-out request,
            // or a server push with an unrelated id) are dropped, never
            // misrouted (the LSP PendingSlotGuard discipline).
            return;
        };
        let result = if let Some(error) = frame.error {
            Err(McpError::Protocol {
                server: self.server.clone(),
                code: error.code,
                message: error.message,
            })
        } else {
            frame.result.ok_or_else(|| McpError::Handshake {
                server: self.server.clone(),
                message: "response carried no result".to_owned(),
            })
        };
        let _ = sender.send(result);
    }

    /// Dispatches one reverse request and writes the answer (the spawned
    /// half of [`FrameHub::route_frame`]). The stdio write face carries a
    /// budget: a blown budget means the server stopped reading its stdin —
    /// the hub closes and every pending and future request fails fast. A
    /// non-empty POST answer body may carry further server frames, which are
    /// routed back through the hub up to the depth cap.
    async fn answer_reverse(
        self: Arc<Self>,
        method: String,
        id: Value,
        write: &WriteFace,
        depth: u8,
    ) {
        let reply = self.dispatcher.dispatch(method).await;
        let frame_json = match reply {
            Ok(result) => serde_json::json!({
                "jsonrpc": JSONRPC_VERSION, "id": id, "result": result
            }),
            Err((code, message)) => serde_json::json!({
                "jsonrpc": JSONRPC_VERSION,
                "id": id,
                "error": { "code": code, "message": message }
            }),
        };
        let body = match &write {
            WriteFace::Stdio { .. } => {
                match tokio::time::timeout(
                    REVERSE_ANSWER_WRITE_BUDGET,
                    write.send_value(&frame_json),
                )
                .await
                {
                    Ok(body) => body,
                    Err(_elapsed) => {
                        self.close(&format!(
                            "reverse answer write exceeded its {REVERSE_ANSWER_WRITE_BUDGET:?} budget (the server stopped reading its stdin)"
                        ));
                        return;
                    }
                }
            }
            WriteFace::Post { .. } => write.send_value(&frame_json).await,
        };
        if depth >= MAX_REVERSE_ROUTE_DEPTH {
            return;
        }
        let Some(body) = body else {
            return;
        };
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return;
        }
        for frame in response_frames(trimmed) {
            if frame.is_empty() {
                continue;
            }
            let Ok(parsed) = serde_json::from_str::<RpcResponse>(&frame) else {
                continue;
            };
            self.route_frame(parsed, write, depth + 1);
        }
    }
}

impl std::fmt::Debug for WriteFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stdio { server, .. } => f
                .debug_struct("WriteFace::Stdio")
                .field("server", server)
                .finish_non_exhaustive(),
            Self::Post { server, .. } => f
                .debug_struct("WriteFace::Post")
                .field("server", server)
                .finish_non_exhaustive(),
        }
    }
}

impl std::fmt::Debug for FrameHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameHub")
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

/// Builds the `file://` URI for one path (RFC 8089, contract 226): Windows
/// drive paths become `file:///C:/Users/dev` (forward slashes, one leading
/// authority slash), POSIX paths `file:///home/u`; every path byte outside
/// the RFC 8089 path-safe set is percent-encoded, so a cwd containing
/// spaces or non-ASCII characters yields a legal URI.
pub(crate) fn file_uri(path: &std::path::Path) -> String {
    use std::fmt::Write as _;
    let text = path.to_string_lossy();
    // POSIX absolute paths carry their root slash inside the authority
    // (`file:///...`); Windows drive paths keep the drive (`file:///C:/...`).
    let rest = text.strip_prefix('/').unwrap_or(text.as_ref());
    let mut uri = String::from("file:///");
    for byte in rest.bytes() {
        match byte {
            b'\\' => uri.push('/'),
            b'/'
            | b':'
            | b'@'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b'a'..=b'z' => uri.push(byte as char),
            _ => {
                let _ = write!(uri, "%{byte:02X}");
            }
        }
    }
    uri
}

/// `stdio` transport: a child process speaking JSON-RPC on stdin/stdout.
/// A background read loop owns the stdout face (contract 226): server-to-client
/// requests are dispatched and answered while the client awaits its own
/// responses, so a server that answers `roots/list` before a pending tool
/// response never deadlocks the client.
pub struct StdioTransport {
    child: Child,
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    hub: Arc<FrameHub>,
    next_id: u64,
    /// The direct child's pid (== its process-group id, since the child is
    /// spawned with `process_group(0)`).
    ///
    /// Read once before `child` is moved anywhere: `Drop` needs it to reach
    /// the GROUP, because `kill_on_drop` / `start_kill` only signal the direct
    /// child and an `npx`-style server leaves a `node` grandchild holding the
    /// pipe write ends.
    #[cfg_attr(
        windows,
        allow(
            dead_code,
            reason = "taskkill /T walks from /PID, which Drop reads from the child itself"
        )
    )]
    pid: Option<u32>,
}

impl std::fmt::Debug for StdioTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdioTransport").finish_non_exhaustive()
    }
}

impl StdioTransport {
    /// Spawns `argv` as the MCP server process.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the process cannot be spawned or its
    /// stdio pipes are unavailable.
    pub fn spawn(server: &str, argv: &[String]) -> Result<Self, McpError> {
        Self::spawn_with_env(server, argv, &[])
    }

    /// Spawns `argv` with extra child-process environment variables on top
    /// of the inherited environment (contract 161 `[mcp.servers.<name>]
    /// env`). Inherited variables keep their values; a configured name
    /// overrides.
    ///
    /// # Errors
    ///
    /// Same failure surface as [`spawn`](Self::spawn).
    pub fn spawn_with_env(
        server: &str,
        argv: &[String],
        env: &[(String, String)],
    ) -> Result<Self, McpError> {
        let Some((program, program_args)) = argv.split_first() else {
            return Err(McpError::Transport {
                server: server.to_owned(),
                message: "stdio server command array is empty".to_owned(),
            });
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(program_args)
            .env_clear()
            // The server process must never outlive the client: dropping the
            // transport kills the child even when it ignores stdin EOF
            // (contract 078, same discipline as the hooks runner).
            .kill_on_drop(true);
        // Lead a new process group so teardown can reach the whole tree.
        // `kill_on_drop` only signals the DIRECT child, and the canonical
        // stdio MCP server is `npx <pkg>`, which immediately spawns a `node`
        // GRANDCHILD that inherits the pipes: the direct child dies, the
        // grandchild keeps the write ends open, and the reader never sees
        // EOF. The hooks runner, the bash tool and the Lua process stdlib all
        // set this for exactly that reason; this face was the one that did
        // not.
        #[cfg(unix)]
        command.process_group(0);
        // An MCP stdio server is third-party code with a trust level below
        // the shadow process itself; it must not inherit the operator's
        // full environment (every exported credential rides along by
        // platform default). Clear first, then re-seed the operational
        // minimum (PATH, the platform home variable, the Windows loader
        // pair — contract 079, single-sourced to
        // `shadow_protocol::child_env`), then apply the operator's
        // per-server `env` entries on top of that floor.
        shadow_protocol::child_env::seed_operational_env_tokio(&mut command);
        for (name, value) in env {
            command.env(name, value);
        }
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::null());
        let mut child = command.spawn().map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("spawn failed: {e}"),
        })?;
        let stdin = child.stdin.take().ok_or_else(|| McpError::Transport {
            server: server.to_owned(),
            message: "stdin pipe unavailable".to_owned(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| McpError::Transport {
            server: server.to_owned(),
            message: "stdout pipe unavailable".to_owned(),
        })?;
        let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
        let hub = FrameHub::new(server, ReverseDispatcher::with_roots());
        let write = WriteFace::Stdio {
            server: server.to_owned(),
            stdin: Arc::clone(&stdin),
        };
        tokio::spawn(stdio_read_loop(
            BufReader::new(stdout),
            Arc::clone(&hub),
            write.clone(),
        ));
        Ok(Self {
            pid: child.id(),
            child,
            stdin,
            hub,
            next_id: 0,
        })
    }
}

/// The background stdout loop (contract 226): every line is a frame; a
/// `method` frame is dispatched and answered through the write face, a
/// response frame resolves its pending slot. The loop ends on EOF / read
/// failure and fails every pending slot so requests never wait out their
/// timeout against a dead stream.
/// The cap on concurrent server-to-client request handlers.
///
/// The same figure `shadow-lsp` uses for the identical face: generous enough
/// that a well-behaved server never notices, small enough that a hostile or
/// runaway one cannot grow the task population without bound.
pub const MAX_INBOUND_REQUESTS: usize = 64;

/// The bytes cap on ONE reassembled SSE event (all its `data:` lines joined).
///
/// `read_line_limited` bounds a single LINE, but nothing bounded the total an
/// event could accumulate: a server that keeps emitting `data:` lines without
/// the blank terminator grows `data_lines` for as long as it likes. One 16 MiB
/// line was refused; sixteen thousand 1 KiB lines were not. Past this cap the
/// event is abandoned and the stream closed, the same "bounded then fail
/// loudly" shape as the line cap.
const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

/// The bytes cap on the excerpt an unparsed-line diagnostic carries.
///
/// A truncated excerpt is enough to identify the offending line; the whole
/// line could be megabytes of hostile traffic.
const UNPARSED_EXCERPT_MAX: usize = 200;

/// Warn on the first few unparseable lines, then every hundredth.
///
/// The skip itself is contract 089 (a server may emit non-JSON traffic such as
/// heartbeats); this only bounds the DIAGNOSTIC so a chatty or hostile server
/// cannot flood the log.
fn unparsed_diagnostic_emitted(count: u32) -> bool {
    /// Always show the first occurrences — that is when a real protocol bug
    /// first appears.
    const WARN_FIRST: u32 = 3;
    /// Then sample, so the log still shows the condition persisting.
    const WARN_EVERY: u32 = 100;
    count <= WARN_FIRST || count.is_multiple_of(WARN_EVERY)
}

/// A char-boundary-safe excerpt of `line` for a diagnostic.
fn unparsed_excerpt(line: &str) -> String {
    let mut end = line.len().min(UNPARSED_EXCERPT_MAX);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_owned()
}

async fn stdio_read_loop(mut stdout: BufReader<ChildStdout>, hub: Arc<FrameHub>, write: WriteFace) {
    loop {
        let mut line_buf = String::new();
        let read = match read_line_limited(&mut stdout, &mut line_buf).await {
            Ok(read) => read,
            Err(e) => {
                hub.close(&format!("read failed: {e}"));
                break;
            }
        };
        match read {
            Ok(0) => {
                hub.close("server closed the stream");
                break;
            }
            Ok(_) => {
                let trimmed = line_buf.trim();
                if trimmed.is_empty() {
                    continue;
                }
                // An unparseable line is skipped, not fatal (contract 089):
                // a server may emit non-JSON traffic (heartbeats). Skipping
                // silently made a genuinely malformed response
                // indistinguishable from a heartbeat — a request then timed
                // out with no clue why. Name it, capped so a chatty or
                // hostile server cannot flood the log.
                match serde_json::from_str::<RpcResponse>(trimmed) {
                    Ok(frame) => hub.route_frame(frame, &write, 0),
                    Err(e) => hub.record_unparsed(trimmed, &e),
                }
            }
            Err(oversized) => {
                hub.close(&oversized);
                break;
            }
        }
    }
}

/// Writes one line through the shared child stdin (contract 226): the
/// request path and the reverse-response path serialize on the same mutex.
async fn stdio_write_line(
    stdin: &tokio::sync::Mutex<ChildStdin>,
    line: &str,
    server: &str,
    what: &str,
) -> Result<(), McpError> {
    let mut pipe = stdin.lock().await;
    pipe.write_all(line.as_bytes())
        .await
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{what} write failed: {e}"),
        })?;
    pipe.flush().await.map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("{what} flush failed: {e}"),
    })
}

impl JsonRpcTransport for StdioTransport {
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>> {
        Box::pin(async move {
            self.next_id += 1;
            let id = self.next_id;
            let request = RpcRequest::new(id, method, Some(params));
            let line = serde_json::to_string(&request).map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("request serialization: {e}"),
            })?;
            let (sender, receiver) = oneshot::channel();
            self.hub.insert(id, sender);
            if let Err(error) =
                stdio_write_line(&self.stdin, &format!("{line}\n"), server, "request").await
            {
                // Release the slot a failed write would otherwise strand.
                self.hub.take(id);
                return Err(error);
            }
            match receiver.await {
                Ok(result) => result,
                // The read loop ended (stream closed) without a reply.
                Err(_canceled) => Err(McpError::Transport {
                    server: server.to_owned(),
                    message: "server closed the stream".to_owned(),
                }),
            }
        })
    }

    fn notify<'a>(
        &'a mut self,
        server: &'a str,
        notification: &'a RpcNotification,
    ) -> futures::future::BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async move {
            let line = serde_json::to_string(notification).map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("notification serialization: {e}"),
            })?;
            stdio_write_line(&self.stdin, &format!("{line}\n"), server, "notification").await
        })
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        // Dropping stdin closes the pipe so a well-behaved server observes
        // EOF and exits on its own. A server that ignores EOF, and every
        // descendant it started, then has to be signalled: `start_kill` alone
        // reaches only the direct child, so an `npx` grandchild keeps the
        // pipe write ends open and the reader never sees EOF. The group kill
        // is the same single source the hooks runner and the bash tool use.
        let _ = self.child.start_kill();
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            shadow_protocol::process::kill_process_group_tree(pid);
        }
    }
}

/// `streamable HTTP` transport: JSON-RPC over POST, JSON or SSE response.
/// Reverse dispatch (contract 226): frames embedded in a POST response body
/// flow through the shared [`FrameHub`] — server-to-client requests are
/// answered by POST back to the endpoint. The GET event-stream face is
/// deliberately deferred: a standing GET connection deadlocks serially
/// accepting servers (the same shape as the transport test mocks), and the
/// POST response stream is the legal carrier for server pushes.
#[derive(Debug)]
pub struct HttpTransport {
    url: Arc<RwLock<String>>,
    /// The per-request budget (review finding MC-11): bounds the blocking
    /// HTTP request itself, not just the outer wait — the configured
    /// `connect_timeout` is the single knob for both.
    timeout: Duration,
    /// The per-server authentication/header pairs (REQ-SHADOW-040-MCP),
    /// attached to every outbound POST.
    extra_headers: Vec<(String, String)>,
    hub: Arc<FrameHub>,
    write: WriteFace,
    next_id: u64,
}

impl HttpTransport {
    /// Creates a transport bound to a server `url` with the request budget
    /// `timeout`.
    #[must_use]
    pub fn new(
        server: &str,
        url: String,
        timeout: Duration,
        extra_headers: Vec<(String, String)>,
    ) -> Self {
        let hub = FrameHub::new(server, ReverseDispatcher::with_roots());
        let shared_url = Arc::new(RwLock::new(url));
        let write = WriteFace::Post {
            server: server.to_owned(),
            url: Arc::clone(&shared_url),
            timeout,
            extra_headers: extra_headers.clone(),
        };
        Self {
            url: shared_url,
            extra_headers,
            timeout,
            hub,
            write,
            next_id: 0,
        }
    }

    fn endpoint(&self) -> String {
        self.url.read().map(|url| url.clone()).unwrap_or_default()
    }

    async fn request_once(
        &mut self,
        server: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, McpError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = RpcRequest::new(id, method, Some(params));
        let body = serde_json::to_string(&request).map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("request serialization: {e}"),
        })?;
        let text = post_json(
            server,
            &self.endpoint(),
            &body,
            &self.extra_headers,
            self.timeout,
        )
        .await?;
        let (sender, mut receiver) = oneshot::channel();
        self.hub.insert(id, sender);
        // Route every event of the response body through the hub (contract
        // 087): a server may legitimately push server-to-client requests and
        // notifications (now dispatched and answered — contract 226) or
        // unrelated responses before ours. An SSE body is split into events
        // on blank lines and each event's `data:` lines are reassembled with
        // a single `\n` (the SSE spec); a plain JSON body is one frame.
        //
        // Body-mode detection (contract 089): the mode is NOT sniffed from
        // the body's first line — an SSE body may legally open with an
        // `event:` line, a comment (`: keep-alive`) or an `id:` line before
        // any `data:` line. A body that parses as a single JSON object is
        // one frame; anything that contains SSE field lines is scanned as
        // events.
        let trimmed = text.trim();
        let frames: Vec<String> = response_frames(trimmed);
        // Body-mode detection (contract 089, review finding MC-1): the
        // single-frame verdict is ORTHOGONAL to parseability — "non-SSE
        // shape" (`frames.len() == 1 && frames[0] == trimmed`) IS the single
        // JSON body path. A body that shape but fails to parse keeps the
        // `malformed response` family (its parse error is captured once
        // here, never re-derived with an `expect`); folding `is_ok()` into
        // the verdict used to make that branch unreachable, so a 200 +
        // non-JSON body fell through to the `no matching response` family.
        let single_frame = frames.len() == 1 && frames[0] == trimmed;
        let single_frame_malformed = single_frame
            .then(|| serde_json::from_str::<RpcResponse>(trimmed).err())
            .flatten();
        for frame in frames {
            if frame.is_empty() {
                continue;
            }
            let Ok(parsed) = serde_json::from_str::<RpcResponse>(&frame) else {
                // An unparseable frame is skipped, not fatal (contract 089):
                // SSE data payloads need not be JSON at all (e.g. a
                // `data: ping` heartbeat) — the family exemplar
                // `read_sse_loop` skips unparseable frames the same way. A
                // single-JSON body has nowhere to skip to and keeps the
                // `malformed response` family below.
                if let Some(message) = &single_frame_malformed {
                    // Release the slot a failed parse would otherwise strand
                    // (2026-10-01 review fix).
                    self.hub.take(id);
                    return Err(McpError::Transport {
                        server: server.to_owned(),
                        message: format!("malformed response: {message}"),
                    });
                }
                continue;
            };
            self.hub.route_frame(parsed, &self.write, 0);
        }
        // Every frame of the body has been routed: either our reply was in
        // it (the routing fired the slot) or nothing will ever fire it —
        // the contract-087 family errors immediately, with no wait arm
        // (the GET reverse channel is deferred; see the type doc).
        match receiver.try_recv() {
            Ok(reply) => reply,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Err(McpError::Transport {
                server: server.to_owned(),
                message: "server closed the stream".to_owned(),
            }),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                // Release the slot the routing never consumed.
                self.hub.take(id);
                Err(McpError::Transport {
                    server: server.to_owned(),
                    message: format!("no matching response for id {id}"),
                })
            }
        }
    }
}

impl JsonRpcTransport for HttpTransport {
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { self.request_once(server, method, params).await })
    }

    fn notify<'a>(
        &'a mut self,
        server: &'a str,
        notification: &'a RpcNotification,
    ) -> futures::future::BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async move {
            let body = serde_json::to_string(notification).map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("notification serialization: {e}"),
            })?;
            // A notification has no response body to await; the POST itself
            // (and its 2xx status) is the whole exchange.
            post_json(
                server,
                &self.endpoint(),
                &body,
                &self.extra_headers,
                self.timeout,
            )
            .await
            .map(|_| ())
        })
    }
}

/// Either face an SSE connection may take (contract 081 fifth revision): the
/// plaintext TCP stream, or the same socket wrapped in tokio-rustls when the
/// endpoint is https. An enum keeps the connect path, the reader loop and the
/// reconnect path on one stream type without widening the public API with a
/// trait alias or paying a virtual dispatch on every framed read. The TLS
/// session is boxed so the two faces stay within one word of each other in
/// size (plain socket vs multi-field TLS session); it is per-connection, so
/// the single allocation is noise.
enum SseFace {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for SseFace {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(session) => Pin::new(session).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for SseFace {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(session) => Pin::new(session).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(session) => Pin::new(session).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(session) => Pin::new(session).poll_shutdown(cx),
        }
    }
}

/// Dials the SSE socket, routing through the workspace proxy plan when one
/// applies (contract 234).
///
/// The direct arm is the historical `TcpStream::connect` byte for byte. The
/// proxy arm opens the proxy socket, runs the tunnel negotiation on the
/// blocking pool (the exchange is synchronous by shape), then hands the
/// tunnel's inside back to the async runtime — TLS toward the TARGET is
/// still `sse_tls_face`'s job, so the trust face stays single-sourced.
async fn dial_sse_socket(
    server: &str,
    base_url: &str,
    host: &str,
    port: u16,
    authority: String,
    https: bool,
    timeout: Duration,
) -> Result<TcpStream, McpError> {
    let Some(endpoint) = shadow_protocol::proxy::active_endpoint(host, https) else {
        return TcpStream::connect((host, port))
            .await
            .map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("{base_url}: connect failed: {e}"),
            });
    };
    let stream = TcpStream::connect((endpoint.host(), endpoint.port()))
        .await
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: proxy {endpoint}: connect failed: {e}"),
        })?;
    let target = shadow_protocol::proxy::ProxyTarget::new(host.to_owned(), port, authority, https);
    let mut blocking = stream.into_std().map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("{base_url}: proxy socket conversion failed: {e}"),
    })?;
    // `into_std` PRESERVES the socket's non-blocking flag (tokio documents
    // this). The negotiation below is synchronous `read`/`write`, so without
    // switching back it would fail instantly with `WouldBlock` instead of
    // waiting for the proxy. Blocking is restored for the negotiation and
    // the handle returns to the runtime in the final `from_std`.
    blocking
        .set_nonblocking(false)
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: proxy socket blocking mode failed: {e}"),
        })?;
    // A silent proxy would otherwise block the negotiation thread forever:
    // `negotiate_tunnel`'s deadline is only checked BETWEEN reads. The read
    // timeout turns a stalled proxy into a named error.
    blocking
        .set_read_timeout(Some(timeout))
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: proxy socket timeout failed: {e}"),
        })?;
    blocking
        .set_write_timeout(Some(timeout))
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: proxy socket timeout failed: {e}"),
        })?;
    let base = base_url.to_owned();
    let (socket, result) = tokio::task::spawn_blocking(move || {
        let result = shadow_protocol::proxy::negotiate_tunnel(
            &endpoint,
            &target,
            &mut blocking,
            timeout,
            &base,
        );
        (blocking, result)
    })
    .await
    .map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("{base_url}: proxy negotiation task failed: {e}"),
    })?;
    result.map_err(|message| McpError::Transport {
        server: server.to_owned(),
        message,
    })?;
    // Hand the socket back to tokio in non-blocking mode (the `TcpStream`
    // contract `from_std` requires).
    socket
        .set_nonblocking(true)
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: proxy socket runtime mode failed: {e}"),
        })?;
    TcpStream::from_std(socket).map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("{base_url}: proxy socket conversion failed: {e}"),
    })
}

/// Wraps a connected socket in a TLS session when the endpoint is https —
/// the handshake MUST complete before the GET is written, closing the
/// plaintext-dial-into-443 failure mode the review surfaced. Plaintext
/// sockets pass through untouched. The trust face rides the passed
/// `ClientConfig`: production builds it from the `shadow-protocol::http`
/// single source, the TLS round-trip test injects its loopback root — the
/// SSE dial itself never owns a second trust face (081 fifth revision).
async fn sse_tls_face(
    server: &str,
    base_url: &str,
    sock: TcpStream,
    https: bool,
    host: &str,
    config: Arc<rustls::ClientConfig>,
) -> Result<SseFace, McpError> {
    if !https {
        return Ok(SseFace::Plain(sock));
    }
    let connector = tokio_rustls::TlsConnector::from(config);
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| {
        McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: invalid server name `{host}`: {e}"),
        }
    })?;
    let tls = connector
        .connect(name, sock)
        .await
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: tls handshake failed: {e}"),
        })?;
    Ok(SseFace::Tls(Box::new(tls)))
}

/// `SSE` transport: GET establishes a response stream, POST sends requests.
/// Reverse dispatch (contract 226): server-to-client requests arriving on
/// the event stream are answered by POST to the current message endpoint.
#[derive(Debug)]
pub struct SseTransport {
    /// The base URL, kept so a dropped event stream can be re-established.
    base_url: String,
    /// The resolved POST endpoint, shared with the write face so a reconnect
    /// (which may re-resolve it) is visible to reverse-response POSTs.
    message_url: Arc<RwLock<String>>,
    responses: mpsc::Receiver<(u64, Result<Value, McpError>)>,
    /// The per-request budget for the POST face (review finding MC-11):
    /// the same `connect_timeout` the connect used.
    timeout: Duration,
    /// The per-server authentication/header pairs (REQ-SHADOW-040-MCP),
    /// attached to the GET stream and every outbound POST.
    extra_headers: Vec<(String, String)>,
    hub: Arc<FrameHub>,
    write: WriteFace,
    next_id: u64,
}

impl SseTransport {
    /// The resolved POST endpoint — the endpoint event resolved against the
    /// base scheme and authority. Test-visible via `#[doc(hidden)]`; the
    /// https resolution it pins is contract-081 fifth-revision behavior.
    #[doc(hidden)]
    #[must_use]
    pub fn message_url(&self) -> String {
        self.message_url
            .read()
            .map(|url| url.clone())
            .unwrap_or_default()
    }

    fn endpoint(&self) -> String {
        self.message_url
            .read()
            .map(|url| url.clone())
            .unwrap_or_default()
    }

    /// Connects to `base_url` (bounded by `timeout`), discovering the message
    /// endpoint from the initial SSE `endpoint` event, and spawns a background
    /// reader for the response stream.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the connection fails, the server stalls
    /// past `timeout` before delivering the endpoint event, or the endpoint
    /// event is malformed.
    pub async fn connect(
        server: &str,
        base_url: &str,
        timeout: Duration,
        extra_headers: Vec<(String, String)>,
    ) -> Result<Self, McpError> {
        let connect = Self::connect_unbounded(server, base_url, timeout, extra_headers);
        tokio::time::timeout(timeout, connect)
            .await
            .map_err(|_elapsed| McpError::Transport {
                server: server.to_owned(),
                message: format!(
                    "{base_url}: SSE connect (endpoint event) timed out after {timeout:?}"
                ),
            })?
    }

    async fn connect_unbounded(
        server: &str,
        base_url: &str,
        timeout: Duration,
        extra_headers: Vec<(String, String)>,
    ) -> Result<Self, McpError> {
        let hub = FrameHub::new(server, ReverseDispatcher::with_roots());
        let message_url = Arc::new(RwLock::new(String::new()));
        let write = WriteFace::Post {
            server: server.to_owned(),
            url: Arc::clone(&message_url),
            timeout,
            extra_headers: extra_headers.clone(),
        };
        let (tx, rx) = mpsc::channel(16);
        let (reader, endpoint) = Self::open(server, base_url, timeout, &extra_headers).await?;
        if let Ok(mut slot) = message_url.write() {
            *slot = endpoint;
        }
        tokio::spawn(sse_event_loop(reader, Arc::clone(&hub), write.clone(), tx));
        Ok(Self {
            base_url: base_url.to_owned(),
            message_url,
            responses: rx,
            timeout,
            extra_headers,
            hub,
            write,
            next_id: 0,
        })
    }

    /// Opens the GET event stream and resolves the POST endpoint — the
    /// connection machinery shared by the initial connect and every
    /// reconnect. Returns the stream reader and the resolved message URL.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the connection fails, the server
    /// stalls past `timeout` before delivering the endpoint event, the
    /// endpoint event is malformed, or it demands a plaintext downgrade.
    async fn open(
        server: &str,
        base_url: &str,
        timeout: Duration,
        extra_headers: &[(String, String)],
    ) -> Result<(BufReader<SseFace>, String), McpError> {
        // URL/authority parsing consumes the shadow-protocol single source
        // (contract 087): no local URL splitting may reappear here.
        let (host, port, path, authority) =
            shadow_protocol::http::parse_url(base_url).map_err(|message| McpError::Transport {
                server: server.to_owned(),
                message: format!("{base_url}: {message}"),
            })?;
        // Contract 081 fourth revision: an https endpoint gets a TLS
        // handshake BEFORE the GET is written — the plaintext-dial-into-443
        // failure mode the review surfaced is closed at the only site that
        // assumed every URL was plaintext. The scheme verdict comes from the
        // protocol single source (`is_https_url`), not a local prefix sniff.
        let https = shadow_protocol::http::is_https_url(base_url).map_err(|message| {
            McpError::Transport {
                server: server.to_owned(),
                message: format!("{base_url}: {message}"),
            }
        })?;
        let stream = dial_sse_socket(
            server,
            base_url,
            &host,
            port,
            authority.clone(),
            https,
            timeout,
        )
        .await?;
        let mut face =
            sse_tls_face(server, base_url, stream, https, &host, Self::tls_config()).await?;
        // The Host header carries the authority verbatim — explicit port and
        // IPv6 brackets included (RFC 9110 §7.2, the same discipline as the
        // protocol single source): dropping a non-default port breaks strict
        // virtual-host routing.
        let mut request =
            format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nAccept: text/event-stream\r\n");
        // The per-server authentication/header pairs ride the stream GET
        // too (REQ-SHADOW-040-MCP): a token-gated endpoint event URL is the
        // common shape, so an unauthenticated GET would fail before any
        // POST could carry the same pairs. The pairs join under the SAME
        // two rules the protocol single source enforces for the POST face:
        // managed headers (Host/Content-Length/Connection) are skipped —
        // they are derived here — and a control character anywhere in a
        // name or value is a classified refusal, never wire bytes.
        for (name, value) in extra_headers {
            if shadow_protocol::http::is_managed_header(name) {
                continue;
            }
            if shadow_protocol::http::has_ctl_char(name)
                || shadow_protocol::http::has_ctl_char(value)
            {
                return Err(McpError::Transport {
                    server: server.to_owned(),
                    message: format!("header `{name}` contains a control character; refused"),
                });
            }
            request.push_str(name);
            request.push_str(": ");
            request.push_str(value);
            request.push_str("\r\n");
        }
        request.push_str("Connection: close\r\n\r\n");
        face.write_all(request.as_bytes())
            .await
            .map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("{base_url}: write failed: {e}"),
            })?;
        face.flush().await.map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: flush failed: {e}"),
        })?;
        let mut reader = BufReader::new(face);
        let endpoint_path = read_endpoint_event_generic(&mut reader, server)
            .await
            .map_err(|message| McpError::Transport {
                server: server.to_owned(),
                message,
            })?;
        // Resolve the endpoint path against the base authority — the
        // authority verbatim (port and IPv6 brackets kept), never a bare
        // host:port recombination that mangles `[::1]:8080` into `::1:8080`.
        // A relative endpoint follows the BASE url's scheme (an https
        // session resolves to https). An ABSOLUTE endpoint is adopted only
        // when it cannot downgrade the session: an https session refuses an
        // absolute `http://` endpoint outright (review finding MC-6) — a
        // server (or whoever controls its output) must not be able to pull
        // the `initialize` / `tools/call` bodies onto a plaintext channel.
        // The verdict is the protocol single source's scheme predicate, not
        // a third local prefix list.
        let message_url = match shadow_protocol::http::is_https_url(&endpoint_path) {
            Ok(false) if https => {
                return Err(McpError::Transport {
                    server: server.to_owned(),
                    message: format!(
                        "{base_url}: endpoint event demanded a plaintext downgrade to \
                         {endpoint_path} (https session is never downgraded)"
                    ),
                });
            }
            // An absolute endpoint that cannot downgrade the session
            // (https, or any scheme on a plaintext session): adopted.
            Ok(_) => endpoint_path,
            // An absolute endpoint carrying an unknown scheme (`ftp://…`)
            // is REFUSED, not adopted and not base-resolved (batch 4c2,
            // third-party review MF-9): `is_https_url` errors on unknown
            // schemes, and the old `Err(_) =>` arm folded that into the
            // relative-path resolution — gluing `ftp://x` onto the base
            // authority as a path.
            Err(scheme_error) if has_scheme_prefix(&endpoint_path) => {
                return Err(McpError::Transport {
                    server: server.to_owned(),
                    message: format!(
                        "{base_url}: endpoint event carried an unsupported scheme: {scheme_error}"
                    ),
                });
            }
            // Not an absolute URL at all: resolve against the base
            // authority with the base scheme.
            Err(_) => {
                let endpoint = if endpoint_path.starts_with('/') {
                    endpoint_path
                } else {
                    format!("/{endpoint_path}")
                };
                let scheme = if https { "https" } else { "http" };
                format!("{scheme}://{authority}{endpoint}")
            }
        };
        Ok((reader, message_url))
    }

    async fn request_once(
        &mut self,
        server: &str,
        method: &str,
        params: Value,
        budget: u32,
    ) -> Result<Value, McpError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = RpcRequest::new(id, method, Some(params));
        let body = serde_json::to_string(&request).map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("request serialization: {e}"),
        })?;
        let _ = post_json(
            server,
            &self.endpoint(),
            &body,
            &self.extra_headers,
            self.timeout,
        )
        .await?;
        // The POST already went out: the request may have taken effect
        // server-side, so it is NEVER re-POSTed. After a stream drop the
        // reconnected stream is only watched for the matching id (the server
        // may re-deliver the queued response); a fresh request is issued
        // exclusively when the drop happened before this request's POST.
        loop {
            let Some((response_id, result)) = self.responses.recv().await else {
                // The event stream dropped (NAT timeout / server restart).
                if budget == 0 {
                    return Err(McpError::Transport {
                        server: server.to_owned(),
                        message: "event stream dropped mid-request; reconnect budget exhausted (POST already sent, not re-sent)".to_owned(),
                    });
                }
                return self.reconnect_and_await(server, id, budget - 1).await;
            };
            if response_id != id {
                continue;
            }
            // Error fidelity (contract 089): a structured JSON-RPC error
            // (`Protocol { code }`) built by `read_sse_loop` keeps its
            // variant and code to the caller — only the server name is
            // filled in. Reclassifying through `to_string()` into a
            // Transport error would drop the `mcp_protocol` classification.
            return result.map_err(|error| fill_server(error, server));
        }
    }

    /// Rebuilds the connection (GET + endpoint event) and watches the new
    /// stream for the pending response `id` — the original POST is never
    /// re-sent (it may already have taken effect server-side; a non-idempotent
    /// tool would fire twice). Each request carries a reconnect budget of 1
    /// (contract 083): one drop is recovered from, a second within the same
    /// request exhausts the budget and errors out — no reconnect hot loop.
    ///
    /// The WHOLE recovery — reconnect (TCP connect + endpoint event) and the
    /// re-delivery wait alike — runs inside one [`RESPONSE_REDELIVERY_WINDOW`]
    /// deadline (contract 087): a server that accepts TCP but never sends the
    /// endpoint event, or never re-delivers, fails the request within the
    /// window instead of hanging forever.
    async fn reconnect_and_await(
        &mut self,
        server: &str,
        id: u64,
        budget: u32,
    ) -> Result<Value, McpError> {
        let recovery = async {
            // Re-open the stream around THIS transport's shared state: the
            // new event loop binds to the same hub, write face and message
            // url slot, so reverse responses follow the re-resolved
            // endpoint (contract 226).
            let (reader, endpoint) =
                Self::open(server, &self.base_url, self.timeout, &self.extra_headers)
                    .await
                    .map_err(|error| {
                        // Strip ONE leading "`{server}`: " prefix the connect
                        // error already carries (batch 4c2, third-party review
                        // MF-7): `replace` rewrote EVERY occurrence — a server
                        // name appearing inside the message body would have been
                        // mangled too. Exactly one layer: `strip_prefix`, and only
                        // when the message actually leads with it.
                        let server_prefix = format!("`{server}`: ");
                        let detail = match &error {
                            McpError::Transport { message, .. }
                            | McpError::Protocol { message, .. }
                            | McpError::Handshake { message, .. } => message
                                .strip_prefix(&server_prefix)
                                .map_or_else(|| message.clone(), str::to_owned),
                        };
                        McpError::Transport {
                            server: server.to_owned(),
                            message: format!("event stream dropped and reconnect failed: {detail}"),
                        }
                    })?;
            if let Ok(mut slot) = self.message_url.write() {
                *slot = endpoint;
            }
            let (tx, rx) = mpsc::channel(16);
            tokio::spawn(sse_event_loop(
                reader,
                Arc::clone(&self.hub),
                self.write.clone(),
                tx,
            ));
            self.responses = rx;
            // Watch the reconnected stream for the pending id. Another drop
            // within the same request exhausts the remaining budget.
            loop {
                let Some((response_id, result)) = self.responses.recv().await else {
                    return if budget == 0 {
                        Err(McpError::Transport {
                            server: server.to_owned(),
                            message: "event stream dropped again mid-request; reconnect budget exhausted (POST already sent, not re-sent)".to_owned(),
                        })
                    } else {
                        Box::pin(self.reconnect_and_await(server, id, budget - 1)).await
                    };
                };
                if response_id != id {
                    continue;
                }
                // Error fidelity (contract 089): same as the primary wait
                // loop — the structured variant and code survive to the
                // caller, only the server name is filled in.
                return result.map_err(|error| fill_server(error, server));
            }
        };
        tokio::time::timeout(RESPONSE_REDELIVERY_WINDOW, recovery)
            .await
            .unwrap_or_else(|_elapsed| {
                Err(McpError::Transport {
                    server: server.to_owned(),
                    message: format!(
                        "event stream dropped mid-request; reconnect budget exhausted (no response re-delivered within {RESPONSE_REDELIVERY_WINDOW:?})"
                    ),
                })
            })
    }
}

impl JsonRpcTransport for SseTransport {
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>> {
        // Each request enters with its own reconnect budget of 1 (contract
        // 083): one stream drop is recovered, a second errors out.
        Box::pin(async move { self.request_once(server, method, params, 1).await })
    }

    fn notify<'a>(
        &'a mut self,
        server: &'a str,
        notification: &'a RpcNotification,
    ) -> futures::future::BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async move {
            let body = serde_json::to_string(notification).map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("notification serialization: {e}"),
            })?;
            // A notification has no response on the event stream; the POST
            // itself (and its 2xx status) is the whole exchange.
            post_json(
                server,
                &self.endpoint(),
                &body,
                &self.extra_headers,
                self.timeout,
            )
            .await
            .map(|_| ())
        })
    }
}

/// Fills in the server name of an error built without server context (the
/// `read_sse_loop` background task, and `McpClient`'s notification path)
/// without changing the variant or the JSON-RPC code — the error pipe stays
/// fidelity-preserving (contract 089, review finding MC-13): `Protocol
/// { code }` remains `Protocol`, never rewrapped into a Transport error.
pub(crate) fn fill_server(error: McpError, server: &str) -> McpError {
    match error {
        McpError::Transport { message, .. } => McpError::Transport {
            server: server.to_owned(),
            message,
        },
        McpError::Protocol { code, message, .. } => McpError::Protocol {
            server: server.to_owned(),
            code,
            message,
        },
        McpError::Handshake { message, .. } => McpError::Handshake {
            server: server.to_owned(),
            message,
        },
    }
}

/// Splits an SSE body into events and reassembles each event's `data:` lines
/// with a single `\n` (the SSE spec): a JSON envelope split across frames is
/// recovered whole rather than truncated to its first line. Non-`data:` lines
/// (`event:`, comments) are not part of any frame's payload.
fn sse_events(body: &str) -> Vec<String> {
    let mut events = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    // Running total for the event under construction (summing the vector per
    // line would be quadratic in the line count).
    let mut event_bytes: usize = 0;
    // Set when the current event blew the cap: the rest of the body is not
    // part of any usable event, so the walk stops and the oversized event is
    // DROPPED — emitting a truncated one would hand the caller a partial JSON
    // envelope that only fails later, further from the cause.
    let mut over_cap = false;
    for line in body.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            // Event boundary.
            if over_cap {
                over_cap = false;
                data_lines.clear();
                event_bytes = 0;
                continue;
            }
            if !data_lines.is_empty() {
                events.push(data_lines.join("\n"));
                data_lines.clear();
                event_bytes = 0;
            }
        } else if let Some(data) = trimmed.strip_prefix("data:") {
            if over_cap {
                continue;
            }
            let data = data.trim();
            // A body already in memory is bounded by the transport's body cap,
            // but apply the same per-event limit so both SSE readers agree on
            // what "one event" may cost.
            event_bytes = event_bytes.saturating_add(data.len() + 1);
            if event_bytes > MAX_EVENT_BYTES {
                over_cap = true;
                data_lines.clear();
                continue;
            }
            data_lines.push(data.to_owned());
        }
    }
    // A final event without a trailing blank line is still an event.
    if !over_cap && !data_lines.is_empty() {
        events.push(data_lines.join("\n"));
    }
    events
}

/// Splits a POST response body into candidate JSON-RPC frames (contract
/// 089): a body that parses as a single JSON document is one frame; a body
/// carrying SSE field lines (`data:` / `event:` / `id:` / `:` comment —
/// anywhere, not only on the first line) is scanned as SSE events. The mode
/// is deliberately not sniffed from the first line: an SSE body may legally
/// open with an `event:` line, a comment, or an `id:` line before any
/// `data:` line.
fn response_frames(body: &str) -> Vec<String> {
    // SSE field lines may sit anywhere in the body; an `event:` prelude, a
    // `:` comment, or an `id:` line before the first `data:` line all mark
    // an SSE body. The per-line prefixes checked here are the SSE field
    // grammar itself, not a first-line sniff of the body.
    let looks_like_sse = body.lines().any(|line| {
        let line = line.trim_end_matches('\r');
        line.strip_prefix("data:")
            .or_else(|| line.strip_prefix("event:"))
            .or_else(|| line.strip_prefix("id:"))
            .is_some()
            || line.starts_with(':')
    });
    if looks_like_sse {
        sse_events(body)
            .into_iter()
            .map(|event| event.trim().to_owned())
            .collect()
    } else {
        vec![body.to_owned()]
    }
}

// Upper bound on an HTTP response head: consumed from the protocol single
// source at the top of this file (contracts 078/086).

/// How long a reconnected SSE stream is watched for the re-delivery of a
/// pending response before the request fails: the original POST was already
/// sent (never re-sent), so this window is the only recovery path and must be
/// bounded (contract 083).
const RESPONSE_REDELIVERY_WINDOW: Duration = Duration::from_secs(2);

/// True when `value` carries a `scheme://` prefix in the SCHEME position —
/// the text before `://` must be a non-empty run without `/`, `?` or `#`.
/// Review round 2 (R1): a plain `contains("://")` misrejected relative
/// endpoints whose query or path merely embeds the sequence
/// (`/messages?return_to=https://other/sse`), which the old code
/// base-resolved fine.
fn has_scheme_prefix(value: &str) -> bool {
    match value.split_once("://") {
        Some((scheme, _)) => !scheme.is_empty() && !scheme.contains(['/', '?', '#']),
        None => false,
    }
}

/// Reads the initial SSE `endpoint` event and returns the message path —
/// generic over the buffered stream so the plaintext and TLS faces share one
/// implementation.
async fn read_endpoint_event_generic<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    server: &str,
) -> Result<String, String> {
    // Consume the HTTP response head first. A server that closes the socket
    // mid-head (read == 0) is an error, not a byte to re-append forever.
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    let mut saw_head_end = false;
    while !saw_head_end {
        let read = reader.read(&mut byte).await.map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("server closed the connection before the HTTP head".to_owned());
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            saw_head_end = true;
        }
        if head.len() > MAX_HEAD_BYTES {
            return Err(format!(
                "`{server}`: HTTP head exceeded {MAX_HEAD_BYTES} bytes without a terminator"
            ));
        }
    }
    let mut endpoint = None;
    let mut saw_data = false;
    let mut data_line = String::new();
    loop {
        let mut line = String::new();
        let n = match read_line_limited(reader, &mut line).await {
            Ok(Ok(n)) => n,
            Ok(Err(oversized)) => return Err(oversized),
            Err(e) => return Err(e.to_string()),
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
        if trimmed == "event: endpoint" {
            saw_data = false;
            data_line.clear();
        } else if let Some(value) = trimmed.strip_prefix("data:") {
            if !saw_data {
                data_line = value.trim().to_owned();
                saw_data = true;
            }
        } else if trimmed.is_empty() && !data_line.is_empty() {
            endpoint = Some(data_line);
            break;
        }
    }
    endpoint.ok_or_else(|| "server never sent an `endpoint` event".to_owned())
}

// Upper bound on a single SSE/JSON-RPC line: the shared single-source body
// cap from `shadow_protocol::http` (aliased at the top of this file) — a
// "single HTTP response body/line" bounded-read family shares one constant
// (contract 086; same value, same semantics, one source, no drift).

/// Reads one newline-terminated line, erroring when a single line exceeds
/// [`MAX_LINE_BYTES`] without a terminator. Only the bytes up to and including
/// the newline are consumed, so following lines stay buffered for the next
/// call.
async fn read_line_limited<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut String,
) -> Result<Result<usize, String>, std::io::Error> {
    let mut bytes = Vec::new();
    loop {
        // Copy out of the borrow before consuming, so the buffer slice does
        // not overlap the consume call.
        let (chunk, consume) = {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                // EOF: whatever remains is the final unterminated line.
                let read = bytes.len();
                buf.push_str(&String::from_utf8_lossy(&bytes));
                return Ok(Ok(read));
            }
            match available.iter().position(|b| *b == b'\n') {
                Some(newline) => (available[..=newline].to_vec(), newline + 1),
                None => (available.to_vec(), available.len()),
            }
        };
        let found_newline = consume <= chunk.len() && chunk.last() == Some(&b'\n');
        bytes.extend_from_slice(&chunk);
        reader.consume(consume);
        if found_newline {
            buf.push_str(&String::from_utf8_lossy(&bytes));
            return Ok(Ok(bytes.len()));
        }
        if bytes.len() > MAX_LINE_BYTES {
            return Ok(Err(format!(
                "a single line exceeded {MAX_LINE_BYTES} bytes without a terminator"
            )));
        }
    }
}

/// Background loop: parse SSE events (multi-line `data:` reassembled per the
/// spec) and route frames. A server-to-client REQUEST (frame carries a
/// `method`) is dispatched and answered through the write face — never
/// delivered as a response (contract 089, dispatch per contract 226). A
/// response frame keeps its structured error so the caller classifies it as
/// a protocol error, not a transport failure.
async fn sse_event_loop(
    mut reader: BufReader<SseFace>,
    hub: Arc<FrameHub>,
    write: WriteFace,
    tx: mpsc::Sender<(u64, Result<Value, McpError>)>,
) {
    let mut data_lines: Vec<String> = Vec::new();
    // Running total for the current event: summing the vector per line would
    // make a hostile event quadratic in its own line count.
    let mut event_bytes: usize = 0;
    loop {
        let mut line = String::new();
        match read_line_limited(&mut reader, &mut line).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Err(_oversized)) => break,
            Ok(Ok(_)) => {
                let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
                if trimmed.is_empty() {
                    // Event boundary: reassemble the collected data lines.
                    if !data_lines.is_empty() {
                        let text = data_lines.join("\n");
                        data_lines.clear();
                        event_bytes = 0;
                        if let Ok(response) = serde_json::from_str::<RpcResponse>(&text) {
                            // A server-to-client REQUEST or notification
                            // (frame carries a `method`) is never delivered
                            // as a response (contract 089): an id collision
                            // with a pending request must not read as "no
                            // result". Contract 226 dispatches the request
                            // and answers it by POST.
                            if response.method.is_some() {
                                hub.route_frame(response, &write, 0);
                                continue;
                            }
                            let Some(id) = response.id.as_u64() else {
                                continue;
                            };
                            let result = if let Some(error) = response.error {
                                Err(McpError::Protocol {
                                    server: String::new(),
                                    code: error.code,
                                    message: error.message,
                                })
                            } else {
                                response.result.ok_or_else(|| McpError::Handshake {
                                    server: String::new(),
                                    message: "response carried no result".to_owned(),
                                })
                            };
                            if tx.send((id, result)).await.is_err() {
                                break;
                            }
                        }
                    }
                } else if let Some(data) = trimmed.strip_prefix("data:") {
                    let data = data.trim();
                    // Bound the REASSEMBLED event, not just each line: the
                    // per-line cap says nothing about how many lines an
                    // event may carry.
                    event_bytes = event_bytes.saturating_add(data.len() + 1);
                    if event_bytes > MAX_EVENT_BYTES {
                        hub.close(&format!(
                            "an SSE event exceeded {MAX_EVENT_BYTES} bytes without a terminator"
                        ));
                        break;
                    }
                    data_lines.push(data.to_owned());
                }
            }
        }
    }
}

/// POSTs a JSON body and returns the decoded response body as text.
///
/// The HTTP mechanism (connect, bounded read, status/chunked/Content-Length
/// parsing) is the workspace single source `shadow_protocol::http`
/// (contract 081); this wrapper only carries the MCP error shape and the
/// JSON content headers. A non-2xx status surfaces with the code and a
/// truncated body excerpt. The request budget is the caller's `timeout`
/// (review finding MC-11): the server's `connect_timeout` reaches the
/// blocking request itself, so a configured budget above or below the
/// retired fixed 30s behaves — the configured knob caps connect,
/// handshake, HTTP request and the outer wait alike. The blocking thread
/// is not cancellable mid-request (platform fact): after the outer await
/// gives up, the inner request still runs to its own timeout.
async fn post_json(
    server: &str,
    url: &str,
    body: &str,
    extra_headers: &[(String, String)],
    timeout: Duration,
) -> Result<String, McpError> {
    let owned_url = url.to_owned();
    let owned_body = body.to_owned();
    let owned_extra = extra_headers.to_vec();
    let joined = tokio::task::spawn_blocking(move || {
        let mut headers = vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            (
                "Accept".to_owned(),
                "application/json, text/event-stream".to_owned(),
            ),
        ];
        headers.extend(owned_extra);
        let header_refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        shadow_protocol::http::request("POST", &owned_url, &header_refs, Some(&owned_body), timeout)
    })
    .await
    .map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("{url}: blocking task failed: {e}"),
    })?;
    let parsed = joined.map_err(|message| McpError::Transport {
        server: server.to_owned(),
        message: format!("{url}: {message}"),
    })?;
    if !(200..300).contains(&parsed.status) {
        let excerpt = truncate_for_error(&parsed.body, 512);
        return Err(McpError::Transport {
            server: server.to_owned(),
            message: format!("{url}: HTTP status {}: {excerpt}", parsed.status),
        });
    }
    Ok(String::from_utf8_lossy(&parsed.body).into_owned())
}

/// A short, lossy excerpt of `bytes` for embedding in error messages.
fn truncate_for_error(bytes: &[u8], max: usize) -> String {
    let cut = &bytes[..bytes.len().min(max)];
    let text = String::from_utf8_lossy(cut).into_owned();
    if bytes.len() > max {
        format!("{text}... (truncated)")
    } else {
        text
    }
}

/// The wire protocol version advertised during `initialize`.
#[must_use]
pub fn protocol_version() -> &'static str {
    "2024-11-05"
}

/// Builds the `initialize` params. The client advertises the `roots`
/// capability (contract 226): the reverse dispatcher answers `roots/list`
/// with the process working directory; `listChanged` is false because v1
/// sends no `notifications/roots/list_changed`.
#[must_use]
pub fn initialize_params() -> Value {
    serde_json::json!({
        "protocolVersion": protocol_version(),
        "capabilities": {
            "roots": { "listChanged": false }
        },
        "clientInfo": { "name": "shadow", "version": env!("CARGO_PKG_VERSION") }
    })
}

// The SSE TLS trust face lives after the test-guard split point on purpose:
// both arms below are seam code, and placing them before the first
// `#[cfg(test)]` would truncate the structural guards' production-source
// view (see test_transport_url_parsing_single_source).
impl SseTransport {
    /// The client trust face for the SSE TLS dial: the `shadow-protocol::http`
    /// single source (webpki-roots, OnceLock-amortized). Production callers
    /// always take the single source — the SSE dial never owns a second
    /// `ClientConfig` (contract 081 fifth revision).
    #[cfg(not(test))]
    fn tls_config() -> Arc<rustls::ClientConfig> {
        Arc::clone(shadow_protocol::http::tls_client_config())
    }

    /// Test-only trust face: a root store holding the pinned self-signed
    /// loopback certificate, so the full https happy path is proven end to
    /// end without widening the production API.
    #[cfg(test)]
    fn tls_config() -> Arc<rustls::ClientConfig> {
        static TEST_CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> =
            std::sync::OnceLock::new();
        Arc::clone(TEST_CONFIG.get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            let cert = rustls::pki_types::CertificateDer::from(
                include_bytes!("../tests/fixtures/test-self-signed.der").to_vec(),
            );
            roots.add(cert).expect("the pinned test certificate parses");
            Arc::new(
                rustls::ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        }))
    }
}

/// Test-visible alias for [`read_line_limited`]: the line cap is driven
/// directly (the 16MB trickle over a socket is slow in CI; the bounded-read
/// mechanism itself is what contract 086 pins).
#[cfg(test)]
pub(crate) async fn read_line_limited_for_test<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut String,
) -> Result<Result<usize, String>, std::io::Error> {
    read_line_limited(reader, buf).await
}

/// Test-visible alias for [`dial_sse_socket`] (contract 234 revision): the
/// proxy arm's socket-mode handling is pinned by a real loopback CONNECT
/// exchange, which needs the dial without a full transport assembly.
#[cfg(test)]
pub(crate) async fn dial_sse_socket_for_test(
    server: &str,
    base_url: &str,
    host: &str,
    port: u16,
    authority: String,
    https: bool,
    timeout: Duration,
) -> Result<TcpStream, McpError> {
    dial_sse_socket(server, base_url, host, port, authority, https, timeout).await
}

/// Test-visible alias for [`MAX_EVENT_BYTES`]: the reassembled-event cap.
#[doc(hidden)]
#[must_use]
pub fn max_event_bytes_for_test() -> usize {
    MAX_EVENT_BYTES
}

/// Test-visible alias for [`MAX_INBOUND_REQUESTS`].
#[doc(hidden)]
#[must_use]
pub fn max_inbound_requests_for_test() -> usize {
    MAX_INBOUND_REQUESTS
}

/// Test-visible alias for [`unparsed_diagnostic_emitted`]: the diagnostic's
/// sampling bound (first few, then every hundredth) is what keeps a chatty or
/// hostile server from flooding the log.
#[doc(hidden)]
#[must_use]
pub fn unparsed_diagnostic_emitted_for_test(count: u32) -> bool {
    unparsed_diagnostic_emitted(count)
}

/// Test-visible alias for [`unparsed_excerpt`]: the excerpt must be capped and
/// land on a char boundary (a split code point corrupts the log line).
#[doc(hidden)]
#[must_use]
pub fn unparsed_excerpt_for_test(line: &str) -> String {
    unparsed_excerpt(line)
}

/// Test-visible alias for [`response_frames`]: the body-mode family
/// (data-first / event-first / comment-first / id-line-first / plain JSON)
/// is pinned table-driven (contract 089).
#[doc(hidden)]
#[must_use]
pub fn response_frames_for_test(body: &str) -> Vec<String> {
    response_frames(body)
}

/// Test-visible alias for [`read_endpoint_event`] (contract 081 fourth
/// revision). Generic over the buffered stream, mirroring the internal
/// reader: the same framing serves the plaintext and TLS faces (integration
/// tests exercise it over a plain `TcpStream`), while `SseFace` itself stays
/// crate-private.
#[doc(hidden)]
pub async fn read_endpoint_event_for_test<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    server: &str,
) -> Result<String, String> {
    read_endpoint_event_generic(reader, server).await
}
