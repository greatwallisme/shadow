//! The official Rust protocol client (contract 022 / REQ-SHADOW-017; SD-11).
//!
//! Speaks `docs/protocol/protocol.md` over a server's stdio — typically the
//! `shadow rpc` binary spawned through [`RpcClient::spawn`], or any byte
//! stream pair through [`RpcClient::over`] (embedders that already own the
//! connection, and the in-memory tests): line-framed JSON-RPC 2.0 with
//! request-`id` correlation, an independent channel for the server's no-`id`
//! notification frames (`agent.question` / `agent.debug`), and batch
//! support. Notifications are read but never answered (SD-4 semantics on the
//! client side: the client simply routes them).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use shadow_protocol::rpc::{self, CODE_SERVER_ERROR};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

/// Errors surfaced by the client.
#[derive(Debug, Error)]
pub enum RpcClientError {
    /// The child process or stream failed on the write / wait path.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// The connection closed before the response arrived.
    #[error("connection closed before a response arrived")]
    Closed,
    /// The server answered an error envelope (protocol.md 错误码表).
    #[error("server error {code}: {message}")]
    Server {
        /// The protocol error code (`-32700` / `-32000`).
        code: i64,
        /// The server's message (protocol-pinned texts travel bare, SD-5).
        message: String,
    },
}

/// The correlation slots shared with the reader task: request id -> the
/// oneshot that resolves that request's reply.
type PendingReplies =
    Arc<tokio::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcClientError>>>>>;

/// Drop guard for one correlation slot (batch 4c2, sdk N-7): a caller that
/// drops the in-flight `request` future (typically a `tokio::time::timeout`
/// expiry) must not strand the pending entry — a never-replying server
/// would grow the table unboundedly. `armed` disarms on the paths that
/// already removed the slot, keeping exactly one removal point.
struct PendingSlotGuard {
    id: u64,
    pending: PendingReplies,
    armed: bool,
}

impl Drop for PendingSlotGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Review round 2 (R12): a future can be dropped on ANY thread —
        // `tokio::spawn` without a runtime panics, trading one stranded
        // slot for a hard drop-path crash. Inside a runtime (the
        // timeout/select shapes this guard exists for) spawn the async
        // removal; outside one, fall back to the lock's `try_lock` —
        // uncontended on a non-runtime thread, so the removal lands.
        let pending = Arc::clone(&self.pending);
        let id = self.id;
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                pending.lock().await.remove(&id);
            });
        } else if let Ok(mut slots) = pending.try_lock() {
            slots.remove(&id);
        }
    }
}

/// The batch form of [`PendingSlotGuard`] (review round 2, R2): one guard
/// over EVERY element's correlation slot; drop removes them all (same
/// runtime-tolerant split as the single guard).
struct BatchSlotGuard {
    ids: Vec<u64>,
    pending: PendingReplies,
    armed: bool,
}

impl Drop for BatchSlotGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let pending = Arc::clone(&self.pending);
        let ids = std::mem::take(&mut self.ids);
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                let mut slots = pending.lock().await;
                for id in ids {
                    slots.remove(&id);
                }
            });
        } else if let Ok(mut slots) = pending.try_lock() {
            for id in ids {
                slots.remove(&id);
            }
        }
    }
}

/// A JSON-RPC 2.0 client over one server connection (contract 022 Track B,
/// the out-of-process client face).
pub struct RpcClient {
    // Taken by `close()` BEFORE the child wait: the write half's drop is what
    // sends EOF to a child pipe (a `shutdown` alone never closes it), so it
    // must not outlive that step — hence `Option` rather than a bare field.
    stdin: Option<Box<dyn AsyncWrite + Unpin + Send>>,
    child: Option<Child>,
    next_id: u64,
    pending: PendingReplies,
    notifications: mpsc::UnboundedReceiver<Value>,
    reader: Option<tokio::task::JoinHandle<()>>,
}

impl RpcClient {
    /// Test-only peek: the pending correlation table size (batch 4c2, sdk
    /// N-7 — the drop-guard's effect is observable here). `try_lock`: the
    /// table is only contested between a live request's insert and the
    /// reader's drain, and the test runs single-threaded after the drop.
    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.try_lock().map_or(usize::MAX, |t| t.len())
    }
}

impl std::fmt::Debug for RpcClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcClient")
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

impl RpcClient {
    /// Spawns `command` (e.g. `shadow rpc`) and speaks the protocol over its
    /// stdio. The child's stderr is left inherited — protocol.md sends
    /// diagnostics there.
    ///
    /// # Errors
    ///
    /// Returns the spawn error when the child cannot start, or I/O shaping
    /// errors when its stdio pipes are unavailable.
    pub fn spawn(command: &mut Command) -> Result<Self, RpcClientError> {
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("child stdin pipe unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("child stdout pipe unavailable"))?;
        Ok(Self::over(stdin, stdout, Some(child)))
    }

    /// Builds a client over an existing byte-stream pair (an embedder that
    /// already owns the connection, and the in-memory duplex tests).
    #[must_use]
    pub fn over(
        stdin: impl AsyncWrite + Unpin + Send + 'static,
        stdout: impl AsyncRead + Unpin + Send + 'static,
        child: Option<Child>,
    ) -> Self {
        let pending = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        // Unbounded BY DESIGN (2026-09-28 review): the reader task must
        // never block on its consumer — a bounded channel would stall the
        // wire reader behind a slow embedder. The cost is the documented
        // contract on [`RpcClient::notifications`]: drain it during long
        // requests, or frames accumulate.
        let (notification_tx, notifications) = mpsc::unbounded_channel();
        let reader_pending = Arc::clone(&pending);
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                route_line(&line, &reader_pending, &notification_tx).await;
            }
            // The stream ended: fail every still-pending request so a caller
            // parked in `request` is released with a truthful error.
            for (_, sender) in reader_pending.lock().await.drain() {
                let _unused = sender.send(Err(RpcClientError::Closed));
            }
        });
        Self {
            stdin: Some(Box::new(stdin)),
            child,
            next_id: 1,
            pending,
            notifications,
            reader: Some(reader),
        }
    }

    /// Sends one request and awaits its correlated response (the reply is
    /// matched by the request's `id`, so pipelined requests cannot cross).
    ///
    /// # Errors
    ///
    /// Returns [`RpcClientError::Server`] on an error envelope,
    /// [`RpcClientError::Closed`] when the server closes before answering,
    /// and I/O errors on the write path.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, RpcClientError> {
        // A single request rides a SINGLE OBJECT line — never the batch
        // array framing (protocol.md 消息形状; a batch-wrapped single would
        // be indistinguishable from a batch on a strict server).
        let id = self.next_id;
        self.next_id += 1;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        // RAII drop guard (batch 4c2, third-party review sdk N-7): a caller
        // wrapping `request` in `tokio::time::timeout` DROPS this future on
        // expiry — the correlation slot would otherwise linger until a
        // reply or `close()`. The guard removes the slot exactly when the
        // wait did not already consume it (disarm on the normal paths).
        let mut slot = PendingSlotGuard {
            id,
            pending: Arc::clone(&self.pending),
            armed: true,
        };
        let line = rpc::request_envelope(id, method, &params);
        if let Err(error) = self.write_line(&line).await {
            // Release the correlation slot a failed write would otherwise
            // strand (2026-09-28 review F-15); the guard's drop would do
            // the same — disarm to keep ONE removal point.
            slot.armed = false;
            self.pending.lock().await.remove(&id);
            return Err(error);
        }
        let result = rx.await;
        slot.armed = false;
        match result {
            Ok(reply) => reply,
            // The reader task ended (stream closed) without a reply.
            Err(_) => Err(RpcClientError::Closed),
        }
    }

    /// Sends one batch request (a top-level array, protocol.md: the batch
    /// queues as a whole and its elements run serially) and returns EVERY
    /// element's outcome in request order — a success `Value` or the element's
    /// [`RpcClientError::Server`] each (2026-09-28 review F-21: a mixed batch
    /// no longer aborts at its first error envelope, which discarded the
    /// already-received sibling responses). An empty batch answers `Ok` with
    /// an empty vector and writes nothing — a batch with no elements carries
    /// nothing to ask (the spec's empty-array rule binds SERVERS, which must
    /// answer one error envelope; the client simply sends no line).
    ///
    /// # Errors
    ///
    /// Returns [`RpcClientError::Io`] on the write path. Connection loss and
    /// per-element server errors ride the ELEMENT results: a stream that
    /// closed before some element was answered yields [`RpcClientError::Closed`]
    /// for exactly those elements while the received siblings stay (the
    /// review-F-21 shape, now on the close path too: no first-error abort on
    /// any path).
    pub async fn request_batch(
        &mut self,
        batch: &[(&str, Value)],
    ) -> Result<Vec<Result<Value, RpcClientError>>, RpcClientError> {
        let Some((ids, waiters, line)) = self.prepare_batch(batch).await else {
            return Ok(Vec::new());
        };
        // Review round 2 (R2): the SAME drop guard `request` carries — a
        // caller timing out (or otherwise dropping) the batch future must
        // not strand EVERY element's correlation slot until a reply or
        // `close()`. One guard owns all ids; disarmed on the paths that
        // already removed them.
        let mut guard = BatchSlotGuard {
            ids: ids.clone(),
            pending: Arc::clone(&self.pending),
            armed: true,
        };
        if let Err(error) = self.write_line(&line).await {
            // Release the correlation slots a failed write would strand;
            // disarm the guard so the removal happens exactly once.
            guard.armed = false;
            let mut slots = self.pending.lock().await;
            for id in &ids {
                slots.remove(id);
            }
            return Err(error);
        }
        let mut responses = Vec::with_capacity(waiters.len());
        for waiter in waiters {
            // The reader task ended (stream closed) without replying THIS
            // element: it rides as `Closed` in the per-element list — the
            // already-received siblings stay (2026-09-28 review).
            responses.push(waiter.await.unwrap_or(Err(RpcClientError::Closed)));
        }
        guard.armed = false;
        Ok(responses)
    }

    /// Reserves ids, registers the correlation slots BEFORE any byte is
    /// written (a reply can never race the insert) and builds the BATCH wire
    /// line through the framing single source
    /// ([`shadow_protocol::rpc::batch_envelope`] — the 2026-09-28 review
    /// retired the hand-written `[..]` copy). `None` for an empty batch
    /// (nothing to write).
    async fn prepare_batch(
        &mut self,
        batch: &[(&str, Value)],
    ) -> Option<(
        Vec<u64>,
        Vec<oneshot::Receiver<Result<Value, RpcClientError>>>,
        String,
    )> {
        if batch.is_empty() {
            return None;
        }
        let mut ids = Vec::with_capacity(batch.len());
        let mut waiters = Vec::with_capacity(batch.len());
        let mut elements = Vec::with_capacity(batch.len());
        let mut slots = self.pending.lock().await;
        for (method, params) in batch {
            let id = self.next_id;
            self.next_id += 1;
            let (tx, rx) = oneshot::channel();
            slots.insert(id, tx);
            ids.push(id);
            waiters.push(rx);
            elements.push(rpc::request_envelope(id, method, params));
        }
        let line = rpc::batch_envelope(&elements)
            .expect("a non-empty batch always frames (the empty case returned None above)");
        Some((ids, waiters, line))
    }

    /// Writes one framed line (protocol.md: one complete JSON object per
    /// line).
    async fn write_line(&mut self, line: &str) -> Result<(), RpcClientError> {
        // `None` only between `close()`'s take and the final drop, which the
        // `&mut self` receiver cannot observe.
        let stdin = self
            .stdin
            .as_mut()
            .expect("the write half is only taken by close(), which consumes self");
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok(())
    }

    /// The server's notification frames (no `id`): `agent.question` /
    /// `agent.debug` arrive here, never interleaved with request replies.
    /// Receive through the returned handle (`recv().await`).
    ///
    /// The channel is unbounded BY DESIGN — the reader task must never block
    /// on its consumer — so an embedder that never drains it during long
    /// requests accumulates frames (a `--debug` server emits one per provider
    /// event): drain it concurrently, or scope `--debug` to short sessions.
    #[must_use]
    pub fn notifications(&mut self) -> &mut mpsc::UnboundedReceiver<Value> {
        &mut self.notifications
    }

    /// Closes the connection (stdin EOF — protocol.md: the server cancels
    /// its in-flight turn on EOF) and awaits the child's exit, then reaps
    /// the reader task.
    ///
    /// The teardown does BOTH closes, because the two transport shapes need
    /// opposite faces: a child pipe only truly closes on DROP (a `shutdown`
    /// alone never closes the descriptor), while a `tokio::io::split` duplex
    /// half only propagates EOF to the peer via an explicit SHUTDOWN (a bare
    /// drop merely releases the bilock and pins the peer open forever).
    ///
    /// This stays the ORDERLY face — drop alone is only best-effort (see
    /// [`Drop for RpcClient`]): it aborts the reader task but cannot await
    /// the child.
    ///
    /// # Errors
    ///
    /// Returns the wait error when the child cannot be reaped.
    pub async fn close(mut self) -> Result<(), RpcClientError> {
        if let Some(mut stdin) = self.stdin.take() {
            // Best effort: the shutdown face (split duplex halves). An error
            // here is the peer already gone; the drop face below still runs.
            let _ = AsyncWriteExt::shutdown(stdin.as_mut()).await;
            // The drop face (child pipes): the descriptor closes here.
            drop(stdin);
        }
        if let Some(mut child) = self.child.take() {
            // The reap is BOUNDED (sdk N-3, 2026-10-05 批3c修订): a child
            // that ignores its closed stdin used to hang `close` forever.
            // Past the budget the child is killed and reaped — the bounded
            // face mirrors the kill_on_drop discipline without holding the
            // caller hostage to a wedged peer.
            if tokio::time::timeout(SHUTDOWN_REAP_TIMEOUT, child.wait())
                .await
                .is_err()
            {
                // Best effort: the process may already be gone; the reap
                // below still owns the outcome.
                let _unused = child.start_kill();
            }
            child.wait().await?;
        }
        if let Some(reader) = self.reader.take() {
            let _unused = reader.await;
        }
        Ok(())
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        // Best-effort teardown (`close` is the orderly face): abort the
        // reader task so a forgotten `close` on the `over`/split shape cannot
        // spin on `next_line` forever holding the pending map — a split
        // half's bare drop propagates no EOF (contract 022 lesson), so
        // without this the task only ever ends when the PEER closes
        // (2026-09-28 review F-17). The write half drops through the field;
        // a spawned child is reaped by the runtime's orphan reaper.
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
    }
}

/// Routes one inbound line through the framing single source
/// ([`shadow_protocol::rpc::classify_reply`] — the 2026-09-28 review
/// retired the client's own array-vs-object copy): a batch fans out to its
/// elements, a single object routes by id — a resolvable id completes the
/// pending slot (an error envelope becomes a [`RpcClientError::Server`]),
/// anything else rides the notification channel.
async fn route_line(
    line: &str,
    pending: &PendingReplies,
    notifications: &mpsc::UnboundedSender<Value>,
) {
    match rpc::classify_reply(line) {
        rpc::ReplyLine::Malformed => {
            // An unparseable line carries no routable id; nothing to fail.
        }
        rpc::ReplyLine::Batch(elements) => {
            for element in elements {
                route_element(element, pending, notifications).await;
            }
        }
        rpc::ReplyLine::One(object) => route_element(object, pending, notifications).await,
    }
}

/// Routes one decoded reply object.
async fn route_element(
    value: Value,
    pending: &PendingReplies,
    notifications: &mpsc::UnboundedSender<Value>,
) {
    let Some(id) = reply_correlation_id(&value) else {
        let _unused = notifications.send(value);
        return;
    };
    let reply = if let Some(error) = value.get("error") {
        Err(RpcClientError::Server {
            code: error
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(CODE_SERVER_ERROR),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    } else {
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    };
    match pending.lock().await.remove(&id) {
        Some(sender) => {
            let _unused = sender.send(reply);
        }
        // An id this client never correlated. Legal JSON-RPC — a
        // server->client REQUEST carries an id too (protocol.md servers
        // never send one, but `over` faces arbitrary streams) — and it must
        // stay OBSERVABLE, so it rides the notification channel instead of
        // being silently dropped (2026-09-28 review).
        None => {
            let _unused = notifications.send(value);
        }
    }
}

/// Above this bound an f64 can no longer represent every integer exactly, so
/// an integral float id is only correlated below it (JSON interop shares the
/// same 2^53 wisdom).
/// How long `close` waits for the child to exit on its own before killing
/// it (sdk N-3, 2026-10-05 批3c修订): comfortably above a healthy
/// shutdown, far below a hang.
const SHUTDOWN_REAP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

const MAX_EXACT_FLOAT_ID: f64 = 9_007_199_254_740_992.0;

/// The correlation id of one reply frame: the numeric form the client sends,
/// a string fallback for servers that normalize numeric ids to strings, and
/// an integral-float fallback for servers that normalize them to floats (all
/// legal JSON-RPC 2.0; the 2026-09-28 review F-16 fixed the string form —
/// such replies used to be misrouted to the notification channel, hanging
/// the request until close — and the same review fixed the float form, which
/// had the identical hang shape).
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the float id is fract- and range-checked to [0, 2^53], so the cast is exact and non-negative"
)]
fn reply_correlation_id(value: &Value) -> Option<u64> {
    let id = value.get("id")?;
    id.as_u64()
        .or_else(|| id.as_str().and_then(|id| id.parse::<u64>().ok()))
        .or_else(|| {
            id.as_f64()
                .filter(|id| id.fract() == 0.0 && (0.0..=MAX_EXACT_FLOAT_ID).contains(id))
                .map(|id| id as u64)
        })
}

#[cfg(test)]
mod tests {
    use super::RpcClient;

    #[tokio::test]
    async fn test_dropped_batch_future_releases_all_slots() {
        // Review round 2 (R2): the batch face carries the same drop guard —
        // a timeout around `request_batch` must release EVERY element's
        // correlation slot, not just the single-request face.
        let (client_io, _server_io) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let mut client = RpcClient::over(client_write, client_read, None);
        let batch = [("a", serde_json::json!({})), ("b", serde_json::json!({}))];
        let expired = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            client.request_batch(&batch),
        )
        .await;
        assert!(expired.is_err(), "the batch future was dropped on timeout");
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(
            client.pending_len(),
            0,
            "the dropped batch left no correlation slots"
        );
    }

    #[tokio::test]
    async fn test_dropped_request_future_releases_pending_slot() {
        // Batch 4c2 (sdk N-7): a caller that drops the in-flight request
        // future (a `tokio::time::timeout` expiry) must not strand the
        // correlation slot — a never-replying server would otherwise grow
        // the table unboundedly.
        let (client_io, _server_io) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let mut client = RpcClient::over(client_write, client_read, None);
        // The server never answers; the request's wait future is dropped
        // on the timeout arm.
        let expired = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            client.request("agent.status", serde_json::json!({})),
        )
        .await;
        assert!(
            expired.is_err(),
            "the request future was dropped on timeout"
        );
        // The drop guard's removal runs on the runtime — yield once.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert_eq!(
            client.pending_len(),
            0,
            "the dropped request left no correlation slot"
        );
    }
}
