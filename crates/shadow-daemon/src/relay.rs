//! Shadow daemon relay: the public-server role.
//!
//! The relay binds two ports:
//! - `bind.0` — registration + tunnel port. Shadow daemon clients connect
//!   out, complete a Noise_XX handshake, register, and keep the connection
//!   open as their tunnel.
//! - `bind.1` — WebUI port. Browsers connect with plain HTTP. The relay
//!   extracts the shadow daemon ID from the request path (`/<id>/...`) and
//!   pipes the browser's bytes through the matching tunnel.
//!
//! Multiplexing: many browser connections share one tunnel. Each browser
//! connection gets a per-tunnel `stream_id`. Both directions carry
//! `RelayChunk { stream_id, flags, data }` frames inside Noise frames on the
//! tunnel; the relay routes tunnel→browser chunks to the right per-stream
//! writer. The relay never parses HTTP above the byte level and logs nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::Error;
use crate::allow::{AllowList, SharedAllowList};
use crate::frame::{recv_message, send_message};
use crate::protocol::{
    ControlMessage, NoiseResponder, RelayMessage, validate_register_request,
    verify_register_request,
};
use crate::tunnel::{MAX_BROWSERS_PER_TUNNEL, RoutingTable, TunnelHandle};

/// How long the relay waits for a shadow daemon client to complete
/// registration before dropping the connection.
pub const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);

/// Interval between relay allow-list hot-reload checks.
pub const ALLOW_RELOAD_INTERVAL: Duration = Duration::from_secs(5);

/// A tunnel silent for longer than this is deregistered (twice the client
/// heartbeat interval).
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_mins(1);

/// Maximum bytes of a browser request the relay buffers while extracting the
/// daemon ID from the request line.
const MAX_REQUEST_LINE: usize = 8192;

/// Chunk payload size for one relay frame.
pub(crate) const CHUNK_SIZE: usize = 16 * 1024;

/// flags bit marking the final chunk of a stream (browser half-close).
pub const FLAG_FIN: u32 = 1;

/// Per-browser-connection relay frame carried inside a Noise frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayChunk {
    /// Stream identifier, unique per browser connection on this tunnel.
    pub stream_id: u32,
    /// Bitflags; `FLAG_FIN` marks the final chunk of the stream.
    pub flags: u32,
    /// Payload bytes (empty for a pure FIN).
    pub data: Vec<u8>,
}

/// Parse a `--bind` argument of the form `addr1,addr2`.
///
/// # Errors
///
/// Returns `Error::Config` when the argument does not contain exactly two
/// comma-separated addresses.
pub fn parse_bind_addrs(arg: &str) -> Result<(String, String), Error> {
    let parts: Vec<&str> = arg.split(',').collect();
    if parts.len() != 2 {
        return Err(Error::Config(format!(
            "--bind requires exactly two comma-separated addresses (tunnel,webui), got {} part(s)",
            parts.len()
        )));
    }
    Ok((parts[0].trim().to_owned(), parts[1].trim().to_owned()))
}

/// Extract the shadow daemon ID from an HTTP request path of the form
/// `/<id>/<rest>`.
///
/// Returns the lowercase ID and the remaining path (leading `/` when
/// non-empty). Returns `None` when the first path segment is not a 32-char
/// hex ID.
#[must_use]
pub fn extract_id(path: &str) -> Option<(String, String)> {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let mut segments = path.split('/');
    let _empty = segments.next();
    let id = segments.next().unwrap_or("");
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let rest = segments.collect::<Vec<_>>().join("/");
    let rest = if rest.is_empty() {
        String::new()
    } else {
        format!("/{rest}")
    };
    Some((id.to_ascii_lowercase(), rest))
}

/// Run the relay until `shutdown` is triggered.
///
/// # Errors
///
/// Returns `Error::Network` when a port cannot be bound,
/// `Error::AllowList` when the allow-list cannot be loaded.
pub async fn run_relay(
    bind: (String, String),
    allow_path: &std::path::Path,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), Error> {
    let allow = AllowList::load(allow_path)?;
    let shared_allow: SharedAllowList = Arc::new(std::sync::RwLock::new(allow));
    let table = RoutingTable::new();
    let browser_counts = Arc::new(BrowserCounts::default());

    let tunnel_listener = TcpListener::bind(&bind.0)
        .await
        .map_err(|e| Error::Network(format!("cannot bind tunnel port {}: {e}", bind.0)))?;
    let web_listener = TcpListener::bind(&bind.1)
        .await
        .map_err(|e| Error::Network(format!("cannot bind webui port {}: {e}", bind.1)))?;

    let mut shutdown_tunnel = shutdown.clone();
    let mut shutdown_web = shutdown.clone();
    let mut shutdown_reload = shutdown;

    let allow_for_reload = Arc::clone(&shared_allow);
    let allow_for_tunnel = Arc::clone(&shared_allow);

    let reload_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(ALLOW_RELOAD_INTERVAL);
        loop {
            tokio::select! {
                _ = shutdown_reload.changed() => break,
                _ = ticker.tick() => {
                    if let Ok(mut list) = allow_for_reload.write()
                        && let Err(e) = list.reload_if_changed()
                    {
                        // Fail-closed and surfaced: a malformed
                        // replacement file keeps the OLD entries (see
                        // `AllowList::reload_if_changed`), so the relay
                        // keeps running — but the operator must see the
                        // reload failed instead of silently running a
                        // stale list.
                        tracing::warn!("relay: allow-list reload failed: {e}");
                    }
                }
            }
        }
    });

    let table_for_tunnel = table.clone();
    let table_for_web = table.clone();
    let counts_for_web = Arc::clone(&browser_counts);
    let browser_counts_for_tunnel = Arc::clone(&browser_counts);

    let tunnel_accept = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown_tunnel.changed() => break,
                accepted = tunnel_listener.accept() => {
                    let Ok((stream, addr)) = accepted else { continue };
                    let allow = Arc::clone(&allow_for_tunnel);
                    let table = table_for_tunnel.clone();
                    let counts = Arc::clone(&browser_counts_for_tunnel);
                    tokio::spawn(async move {
                        // Startup/shutdown-level visibility (the spec's
                        // no-retention rule bans CONNECTION-level detail —
                        // ID / IP / timestamps — not these lifecycle facts):
                        // a rejected registration is the single most common
                        // operator question ("why won't my client connect?"),
                        // so the outcome is logged WITHOUT the rejected key
                        // or the peer address.
                        if let Err(e) = handle_registration(stream, addr, table, allow, counts).await {
                            tracing::warn!("relay: registration ended with error: {e}");
                        }
                    });
                }
            }
        }
    });

    let web_accept = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown_web.changed() => break,
                accepted = web_listener.accept() => {
                    let Ok((stream, _addr)) = accepted else { continue };
                    let table = table_for_web.clone();
                    let counts = Arc::clone(&counts_for_web);
                    tokio::spawn(async move {
                        handle_browser(stream, table, counts).await;
                    });
                }
            }
        }
    });

    let (tunnel_r, web_r, reload_r) = tokio::join!(tunnel_accept, web_accept, reload_task);
    tunnel_r.map_err(|e| Error::Network(format!("tunnel accept task failed: {e}")))?;
    web_r.map_err(|e| Error::Network(format!("web accept task failed: {e}")))?;
    reload_r.map_err(|e| Error::AllowList(format!("reload task failed: {e}")))?;
    Ok(())
}

/// Browser-connection counts per tunnel ID, for the per-tunnel cap.
#[derive(Default)]
pub struct BrowserCounts {
    inner: dashmap::DashMap<String, Arc<AtomicUsize>>,
}

impl std::fmt::Debug for BrowserCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserCounts")
            .field("len", &self.inner.len())
            .finish()
    }
}

impl BrowserCounts {
    /// Create an empty counter set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Admits one browser connection to `id`, or refuses it because the
    /// tunnel is at [`MAX_BROWSERS_PER_TUNNEL`].
    ///
    /// Admission and the increment are ONE step under the entry's lock, and
    /// the returned [`BrowserLease`] owns the matching decrement, so a count
    /// can neither be raised without a lease nor lowered by anything else.
    /// The previous shape spread `fetch_add` / `fetch_sub` over three call
    /// sites in two functions with no single owner; two concurrent stray
    /// decrements could wedge a counter at `usize::MAX` (the `prev == 0`
    /// undo only saturates when it is the sole decrement in the window),
    /// which kept `current >= MAX` true forever and answered 503 to every
    /// later connection on that tunnel.
    fn admit(self: &Arc<Self>, id: &str) -> Option<BrowserLease> {
        let entry = self
            .inner
            .entry(id.to_owned())
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)));
        let current = entry.value().load(Ordering::SeqCst);
        if current >= MAX_BROWSERS_PER_TUNNEL {
            return None;
        }
        entry.value().fetch_add(1, Ordering::SeqCst);
        Some(BrowserLease {
            counts: Arc::clone(self),
            id: id.to_owned(),
        })
    }

    /// The live count for `id`, or zero when nothing is tracked.
    #[must_use]
    pub fn count(&self, id: &str) -> usize {
        self.inner
            .get(id)
            .map_or(0, |c| c.value().load(Ordering::SeqCst))
    }

    /// Drops one admission and removes the entry once it falls back to zero
    /// so short-lived IDs do not accumulate forever.
    ///
    /// Only [`BrowserLease`]'s `Drop` reaches this, and every lease was
    /// created by an [`Self::admit`] that counted the same id, so the
    /// decrement can never under-flow: `fetch_sub` here is only reachable
    /// while `count >= 1`.
    fn release(&self, id: &str) {
        let remove = self.inner.get(id).is_some_and(|counter| {
            let prev = counter.value().fetch_sub(1, Ordering::SeqCst);
            debug_assert!(prev > 0, "a lease always matches an admission");
            counter.value().load(Ordering::SeqCst) == 0
        });
        if remove {
            self.inner
                .remove_if(id, |_, c| c.load(Ordering::SeqCst) == 0);
        }
    }
}

/// One admitted browser connection's claim on its tunnel's counter.
///
/// Owns the decrement (RAII), so every exit path — normal close, write
/// failure, task abort, panic — releases exactly one slot exactly once.
/// `move` into the pump task is what makes that possible: the old code ran
/// `counts.decrement(&id)` unconditionally at the end of
/// `pump_browser_to_tunnel` while `handle_browser` had already decremented
/// on its own two rejection paths, so "how many times is this id decremented
/// per connection" had no single answer.
#[derive(Debug)]
pub struct BrowserLease {
    counts: Arc<BrowserCounts>,
    id: String,
}

impl Drop for BrowserLease {
    fn drop(&mut self) {
        self.counts.release(&self.id);
    }
}

/// Handle one shadow daemon client: Noise handshake, registration, then the
/// tunnel lifetime. On return the tunnel is unregistered.
async fn handle_registration(
    mut stream: TcpStream,
    addr: std::net::SocketAddr,
    table: RoutingTable,
    allow: SharedAllowList,
    counts: Arc<BrowserCounts>,
) -> Result<(), Error> {
    stream
        .set_nodelay(true)
        .map_err(|e| Error::Network(format!("set_nodelay failed: {e}")))?;

    let (transport, first_frame) =
        match tokio::time::timeout(REGISTER_TIMEOUT, register_handshake(&mut stream)).await {
            Ok(result) => result?,
            Err(_elapsed) => return Err(Error::Protocol("registration timed out".to_owned())),
        };
    let mut transport = transport;
    let Some(payload) = first_frame else {
        return Err(Error::Protocol(
            "client closed during registration".to_owned(),
        ));
    };

    let request: ControlMessage = serde_json::from_slice(&payload)
        .map_err(|e| Error::Protocol(format!("bad register message: {e}")))?;
    let ControlMessage::Register(mut request) = request else {
        return Err(Error::Protocol("first message must be register".to_owned()));
    };
    validate_register_request(&mut request)?;
    if !verify_register_request(&request) {
        reject_and_close(&mut transport, &mut stream, "invalid signature").await;
        return Err(Error::Protocol("invalid register signature".to_owned()));
    }
    let allowed = allow
        .read()
        .is_ok_and(|list| list.is_allowed(&request.public_key));
    if !allowed {
        reject_and_close(&mut transport, &mut stream, "public key not in allow-list").await;
        return Err(Error::AllowList("public key not in allow-list".to_owned()));
    }

    let (browser_tx, browser_rx) =
        mpsc::channel::<(TcpStream, BrowserLease)>(MAX_BROWSERS_PER_TUNNEL);
    let handle = TunnelHandle {
        id: request.id.clone(),
        browser_tx,
        client_addr: addr,
    };
    table.register(request.id.clone(), handle)?;

    let accept = serde_json::to_vec(&RelayMessage::RegisterOk)
        .map_err(|e| Error::Protocol(format!("serialize register_ok: {e}")))?;
    if let Err(e) = send_message(&mut transport, &mut stream, &accept).await {
        table.unregister(&request.id);
        return Err(e);
    }

    let id = request.id.clone();
    let result = tunnel_loop(transport, stream, browser_rx, counts).await;
    table.unregister(&id);
    result
}

/// Run the Noise_XX handshake as responder and read the first frame (the
/// register message).
async fn register_handshake(
    stream: &mut TcpStream,
) -> Result<(crate::protocol::NoiseTransport, Option<Vec<u8>>), Error> {
    let mut noise = NoiseResponder::new()?;
    noise_handshake_responder(stream, &mut noise).await?;
    let mut transport = noise.into_transport()?;
    let first = recv_message(&mut transport, stream).await?;
    Ok((transport, first))
}

/// Send a rejection control message, then close. Errors are swallowed: the
/// peer is being dropped anyway.
async fn reject_and_close(
    transport: &mut crate::protocol::NoiseTransport,
    stream: &mut TcpStream,
    reason: &str,
) {
    let msg = RelayMessage::RegisterReject {
        reason: reason.to_owned(),
    };
    if let Ok(payload) = serde_json::to_vec(&msg) {
        let _ = send_message(transport, stream, &payload).await;
    }
}

/// Drive one registered tunnel.
///
/// Single-owner event loop: one task holds the `NoiseTransport` and selects
/// over tunnel reads, outbound browser chunks, and new browser connections.
/// A writer task owns the socket write half and forwards already-encrypted
/// frames.
async fn tunnel_loop(
    mut transport: crate::protocol::NoiseTransport,
    stream: TcpStream,
    mut browser_rx: mpsc::Receiver<(TcpStream, BrowserLease)>,
    _counts: Arc<BrowserCounts>,
) -> Result<(), Error> {
    let (mut read_half, write_half) = stream.into_split();
    let (frame_tx, frame_rx) = mpsc::channel::<Vec<u8>>(256);
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<RelayChunk>(256);

    let writer = tokio::spawn(tunnel_write_frames(write_half, frame_rx));

    let mut pumps = tokio::task::JoinSet::new();
    let result = tunnel_event_loop(
        &mut transport,
        &mut read_half,
        &frame_tx,
        &outbound_tx,
        &mut outbound_rx,
        &mut browser_rx,
        &mut pumps,
    )
    .await;

    // The tunnel is ending: no pump may outlive it. Aborting each pump
    // drops its browser socket half and its `outbound` sender clone, so a
    // pump blocked on a slow browser reader is released immediately.
    pumps.abort_all();
    while pumps.join_next().await.is_some() {}

    // Close the frame channel and let the writer drain: on a clean loop
    // exit any queued frames (including FINs) still reach the socket. On an
    // error exit the tunnel is being torn down anyway, so an immediate
    // abort is fine — but a clean shutdown must not silently drop queued
    // frames.
    match &result {
        Ok(()) => {
            drop(frame_tx);
            let _ = writer.await;
        }
        Err(_e) => writer.abort(),
    }
    result
}

/// Forward already-encrypted Noise frames to the socket write half.
async fn tunnel_write_frames(
    mut write_half: tokio::net::tcp::OwnedWriteHalf,
    mut frame_rx: mpsc::Receiver<Vec<u8>>,
) {
    while let Some(frame) = frame_rx.recv().await {
        let n = frame.len() as u32;
        if write_half.write_all(&n.to_le_bytes()).await.is_err() {
            break;
        }
        if write_half.write_all(&frame).await.is_err() {
            break;
        }
    }
}

/// Single-owner tunnel event loop.
///
/// `pumps` is the per-tunnel `JoinSet` owning every browser pump task
/// spawned for this tunnel; the caller aborts them all when the loop
/// returns so no pump outlives the tunnel that owns its stream_id space.
async fn tunnel_event_loop(
    transport: &mut crate::protocol::NoiseTransport,
    read_half: &mut tokio::net::tcp::OwnedReadHalf,
    frame_tx: &mpsc::Sender<Vec<u8>>,
    outbound_tx: &mpsc::Sender<RelayChunk>,
    outbound_rx: &mut mpsc::Receiver<RelayChunk>,
    browser_rx: &mut mpsc::Receiver<(TcpStream, BrowserLease)>,
    pumps: &mut tokio::task::JoinSet<Result<(), Error>>,
) -> Result<(), Error> {
    let mut next_stream_id: u32 = 1;
    let mut stream_writers: std::collections::HashMap<u32, mpsc::Sender<RelayChunk>> =
        std::collections::HashMap::new();
    let mut last_heartbeat = tokio::time::Instant::now();
    loop {
        tokio::select! {
            // Reap any pump that finished on its own so completed tasks do
            // not accumulate in the set for the tunnel's lifetime.
            Some(joined) = pumps.join_next(), if !pumps.is_empty() => {
                if let Ok(Err(e)) = joined {
                    tracing::warn!("relay: browser pump ended with error: {e}");
                }
            }
            maybe_browser = browser_rx.recv() => {
                let Some((browser, lease)) = maybe_browser else { continue };
                let stream_id = next_stream_id;
                next_stream_id = next_stream_id.wrapping_add(1).max(1);
                let (stream_tx, stream_rx) = mpsc::channel::<RelayChunk>(64);
                stream_writers.insert(stream_id, stream_tx);
                let outbound = outbound_tx.clone();
                pumps.spawn(pump_browser_to_tunnel(
                    browser,
                    stream_id,
                    lease,
                    outbound,
                    stream_rx,
                ));
            }
            maybe_chunk = outbound_rx.recv() => {
                let Some(chunk) = maybe_chunk else { continue };
                let payload = serde_json::to_vec(&chunk)
                    .map_err(|e| Error::Protocol(format!("serialize chunk: {e}")))?;
                let mut enc = vec![0u8; payload.len() + 64];
                let n = transport.write_message(&payload, &mut enc)?;
                if frame_tx.send(enc[..n].to_vec()).await.is_err() {
                    return Ok(());
                }
            }
            () = tokio::time::sleep_until(last_heartbeat + HEARTBEAT_TIMEOUT) => {
                return Err(Error::Protocol("heartbeat timed out".to_owned()));
            }
            frame = recv_frame(read_half) => {
                let frame = frame?;
                let Some(ciphertext) = frame else { return Ok(()); };
                // Any frame from the client proves liveness; a tunnel that is
                // forwarding data must not be torn down merely because its
                // heartbeat messages stop (client sends data + heartbeat on
                // one channel, so heavy data can starve the timer).
                last_heartbeat = tokio::time::Instant::now();
                let mut out = vec![0u8; crate::frame::MAX_MESSAGE_SIZE + 64];
                let n = transport.read_message(&ciphertext, &mut out)?;
                let payload = out[..n].to_vec();
                if let Ok(control) = serde_json::from_slice::<ControlMessage>(&payload) {
                    let _ = control;
                    continue;
                }
                let Ok(chunk) = serde_json::from_slice::<RelayChunk>(&payload) else {
                    // A frame that is neither a control message nor a
                    // well-formed relay chunk is a protocol-level fault;
                    // surface it (count, no connection detail) so a
                    // tampered or buggy peer is observable, then keep
                    // serving the tunnel.
                    tracing::warn!("relay: dropping a malformed tunnel frame");
                    continue;
                };
                let stream_id = chunk.stream_id;
                let done = chunk.flags & FLAG_FIN != 0;
                if let Some(writer) = stream_writers.get(&stream_id) {
                    let closed = writer.send(chunk).await.is_err();
                    if closed || done {
                        stream_writers.remove(&stream_id);
                    }
                } else if !done {
                    // No live browser for this stream: tell the client to
                    // close its local connection so the client-side `streams`
                    // entry is freed instead of leaking for the tunnel's life.
                    let fin = RelayChunk { stream_id, flags: FLAG_FIN, data: Vec::new() };
                    let payload = serde_json::to_vec(&fin)
                        .map_err(|e| Error::Protocol(format!("serialize fin: {e}")))?;
                    let mut enc = vec![0u8; payload.len() + 64];
                    let n = transport.write_message(&payload, &mut enc)?;
                    if frame_tx.send(enc[..n].to_vec()).await.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }
}

/// Read one length-prefixed Noise frame (ciphertext) from the read half.
async fn recv_frame(
    read_half: &mut tokio::net::tcp::OwnedReadHalf,
) -> Result<Option<Vec<u8>>, Error> {
    let mut len_buf = [0u8; 4];
    match read_half.read_exact(&mut len_buf).await {
        Ok(_n) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(Error::Network(format!("recv frame header failed: {e}"))),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > crate::frame::MAX_MESSAGE_SIZE + 64 {
        return Err(Error::Protocol(format!("invalid frame length: {len}")));
    }
    let mut frame = vec![0u8; len];
    read_half
        .read_exact(&mut frame)
        .await
        .map_err(|e| Error::Network(format!("recv frame body failed: {e}")))?;
    Ok(Some(frame))
}

/// Pump one browser connection: stream its bytes into tunnel chunks and feed
/// tunnel→browser chunks back to the socket.
///
/// `lease` is the connection's admission claim; it is dropped when this task
/// ends, so the slot is released exactly once no matter which arm breaks the
/// loop (the `id` is no longer needed here — the old code took it only to
/// `decrement` by name at the tail, which was the second of two decrement
/// owners).
async fn pump_browser_to_tunnel(
    browser: TcpStream,
    stream_id: u32,
    lease: BrowserLease,
    outbound: mpsc::Sender<RelayChunk>,
    mut tunnel_rx: mpsc::Receiver<RelayChunk>,
) -> Result<(), Error> {
    let (mut reader, mut writer) = browser.into_split();
    let mut buf = [0u8; CHUNK_SIZE];
    let mut failed = false;
    let result = loop {
        tokio::select! {
            read = reader.read(&mut buf) => {
                let Ok(n) = read else { break Ok(()); };
                if n == 0 {
                    let fin = RelayChunk { stream_id, flags: FLAG_FIN, data: Vec::new() };
                    if outbound.send(fin).await.is_err() { failed = true; }
                    break Ok(());
                }
                let chunk = RelayChunk { stream_id, flags: 0, data: buf[..n].to_vec() };
                if outbound.send(chunk).await.is_err() { failed = true; break Ok(()); }
            }
            maybe_chunk = tunnel_rx.recv() => {
                let Some(chunk) = maybe_chunk else { break Ok(()); };
                if writer.write_all(&chunk.data).await.is_err() { break Ok(()); }
                if chunk.flags & FLAG_FIN != 0 { break Ok(()); }
            }
        }
    };
    drop(lease);
    if failed {
        Err(Error::Network("tunnel outbound channel closed".to_owned()))
    } else {
        result
    }
}

/// Handle one browser connection: extract the daemon ID from the request
/// line, look up the tunnel, and either 404/503 or start the stream.
async fn handle_browser(mut stream: TcpStream, table: RoutingTable, counts: Arc<BrowserCounts>) {
    let _ = stream.set_nodelay(true);

    // A malformed request line gets a 400 and a close — never a bare socket
    // drop with no response, so a client/probe can tell "bad request" apart
    // from "relay bug".
    let Ok((id, _rest)) = read_request_target(&mut stream).await else {
        let _ = write_simple_response(&mut stream, 400, "Bad Request").await;
        return;
    };
    let Some(handle) = table.lookup(&id) else {
        let _ = write_simple_response(&mut stream, 404, "Not Found").await;
        return;
    };

    // Admission is one step: the cap check and the increment share the
    // entry's lock, and the returned lease owns the decrement. A refusal
    // therefore never has to undo a count it raised, and a handoff to the
    // tunnel that fails releases the slot by dropping the lease — the old
    // code had to `fetch_sub` by hand on both rejection paths, which is how
    // the counter ended up with three owners across two functions.
    let Some(lease) = counts.admit(&id) else {
        let _ = write_simple_response(&mut stream, 503, "Service Unavailable").await;
        return;
    };

    if let Err(e) = handle.browser_tx.try_send((stream, lease)) {
        let (mut s, _) = e.into_inner();
        let _ = write_simple_response(&mut s, 503, "Service Unavailable").await;
    }
}

/// Read an HTTP request line and return `(id, rest)`.
///
/// # Errors
///
/// Returns `Error::Network` on I/O failure, `Error::Protocol` when the
/// request line is malformed or the ID is unknown.
async fn read_request_target(stream: &mut TcpStream) -> Result<(String, String), Error> {
    let mut buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n") {
        if buf.len() >= MAX_REQUEST_LINE {
            return Err(Error::Protocol("request line too long".to_owned()));
        }
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| Error::Network(format!("read request line failed: {e}")))?;
        if n == 0 {
            return Err(Error::Protocol(
                "connection closed during request line".to_owned(),
            ));
        }
        buf.push(byte[0]);
    }
    let line = String::from_utf8_lossy(&buf);
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() {
        return Err(Error::Protocol("malformed request line".to_owned()));
    }
    extract_id(target).ok_or_else(|| Error::Protocol("unknown daemon ID".to_owned()))
}

/// Write a minimal HTTP response and half-close.
async fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
) -> Result<(), Error> {
    let body = format!("{status} {reason}\r\n");
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .await
        .map_err(|e| Error::Network(format!("write response failed: {e}")))?;
    Ok(())
}

/// Run the Noise_XX handshake as the responder over the stream.
async fn noise_handshake_responder(
    stream: &mut TcpStream,
    noise: &mut NoiseResponder,
) -> Result<(), Error> {
    let mut buf = [0u8; 1024];

    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| Error::Network(format!("handshake read 1 failed: {e}")))?;
    let mut payload = [0u8; 1024];
    noise.read_message(&buf[..n], &mut payload)?;

    let n = noise.write_message(b"", &mut buf)?;
    stream
        .write_all(&buf[..n])
        .await
        .map_err(|e| Error::Network(format!("handshake write 2 failed: {e}")))?;

    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| Error::Network(format!("handshake read 3 failed: {e}")))?;
    let mut payload3 = [0u8; 1024];
    noise.read_message(&buf[..n], &mut payload3)?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/relay_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/relay_integration_tests.rs"]
mod integration_tests;
