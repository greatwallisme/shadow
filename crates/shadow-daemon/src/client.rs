//! Shadow daemon client: the intranet-machine role.
//!
//! The client runs next to shadow-server. It connects out to the relay,
//! completes a Noise_XX handshake, registers with its project-level ed25519
//! key, then services two kinds of traffic over the single tunnel:
//! - `RelayChunk`s from the relay, each tagged with a `stream_id` that maps
//!   to one browser connection. The client opens a fresh TCP connection to
//!   the local shadow-server port for each new `stream_id` and pumps bytes
//!   both ways.
//! - Heartbeats it sends every `HEARTBEAT_INTERVAL` to keep the registration
//!   alive.
//!
//! On tunnel drop the client reconnects with exponential backoff.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::Error;
use crate::frame::{recv_message, send_message};
use crate::key::DaemonIdentity;
use crate::protocol::{ControlMessage, NoiseInitiator, RelayMessage, build_register_request};
use crate::relay::{FLAG_FIN, RelayChunk};

/// Chunk payload size for one relay frame.
const CHUNK_SIZE: usize = 16 * 1024;

/// Client heartbeat interval (relay deregisters after twice this silence).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

/// Initial reconnect backoff; doubles on each failure up to `MAX_BACKOFF`.
pub const INITIAL_BACKOFF: Duration = Duration::from_secs(1);

/// Maximum reconnect backoff.
pub const MAX_BACKOFF: Duration = Duration::from_mins(1);

/// Compute the next backoff delay after a failed connection attempt.
#[must_use]
pub fn next_backoff(current: Duration) -> Duration {
    if current >= MAX_BACKOFF {
        return MAX_BACKOFF;
    }
    let doubled = current.saturating_mul(2);
    doubled.min(MAX_BACKOFF)
}

/// Run the shadow daemon client until `shutdown` fires.
///
/// Connects to the relay, registers, and services tunnel traffic. Reconnects
/// with exponential backoff on any error.
///
/// # Errors
///
/// Returns `Error::Network` when the relay address is malformed.
pub async fn run_client(
    relay_addr: &str,
    local_port: u16,
    identity: &DaemonIdentity,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), Error> {
    let mut backoff = INITIAL_BACKOFF;
    loop {
        if *shutdown.borrow() {
            return Ok(());
        }
        match connect_and_serve(relay_addr, local_port, identity, shutdown.clone()).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                tracing::warn!("daemon client tunnel ended: {e}; retrying in {backoff:?}");
            }
        }
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = next_backoff(backoff);
    }
}

/// Connect, handshake, register, then serve tunnel traffic until error or shutdown.
async fn connect_and_serve(
    relay_addr: &str,
    local_port: u16,
    identity: &DaemonIdentity,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), Error> {
    let mut stream = TcpStream::connect(relay_addr)
        .await
        .map_err(|e| Error::Network(format!("connect {relay_addr} failed: {e}")))?;
    stream
        .set_nodelay(true)
        .map_err(|e| Error::Network(format!("set_nodelay failed: {e}")))?;

    let mut noise = NoiseInitiator::new()?;
    noise_handshake_initiator(&mut stream, &mut noise).await?;
    let mut transport = noise.into_transport()?;

    let register = build_register_request(identity);
    let payload = serde_json::to_vec(&ControlMessage::Register(register))
        .map_err(|e| Error::Protocol(format!("serialize register: {e}")))?;
    send_message(&mut transport, &mut stream, &payload).await?;

    let response = recv_message(&mut transport, &mut stream)
        .await?
        .ok_or_else(|| Error::Protocol("relay closed during register".to_owned()))?;
    let msg: RelayMessage = serde_json::from_slice(&response)
        .map_err(|e| Error::Protocol(format!("bad register response: {e}")))?;
    match msg {
        RelayMessage::RegisterOk => {}
        RelayMessage::RegisterReject { reason } => {
            return Err(Error::AllowList(format!("register rejected: {reason}")));
        }
    }

    tunnel_serve_loop(&mut transport, stream, local_port, &shutdown).await
}

/// Single-owner tunnel serve loop: read tunnel frames and pump local streams.
async fn tunnel_serve_loop(
    transport: &mut crate::protocol::NoiseTransport,
    stream: TcpStream,
    local_port: u16,
    shutdown: &tokio::sync::watch::Receiver<bool>,
) -> Result<(), Error> {
    let shutdown = &mut shutdown.clone();
    let (mut read_half, mut write_half) = stream.into_split();
    let mut streams: std::collections::HashMap<u32, mpsc::Sender<RelayChunk>> =
        std::collections::HashMap::new();
    let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(256);
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<(u32, Vec<u8>)>(256);

    // Writer task: owns the write half, forwards already-encrypted frames.
    let writer = tokio::spawn(async move {
        while let Some(frame) = frame_rx.recv().await {
            let n = frame.len() as u32;
            if write_half.write_all(&n.to_le_bytes()).await.is_err() {
                break;
            }
            if write_half.write_all(&frame).await.is_err() {
                break;
            }
        }
    });

    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    let result = loop {
        tokio::select! {
            _ = shutdown.changed() => break Ok(()),
            maybe_chunk = chunk_rx.recv() => {
                let Some((_sid, payload)) = maybe_chunk else { continue };
                let mut enc = vec![0u8; payload.len() + 64];
                let n = match transport.write_message(&payload, &mut enc) {
                    Ok(n) => n,
                    Err(e) => break Err(e),
                };
                if frame_tx.send(enc[..n].to_vec()).await.is_err() {
                    break Ok(());
                }
            }
            _ = heartbeat.tick() => {
                let payload = serde_json::to_vec(&ControlMessage::Heartbeat)
                    .map_err(|e| Error::Protocol(format!("serialize heartbeat: {e}")))?;
                let mut enc = vec![0u8; payload.len() + 64];
                let n = transport.write_message(&payload, &mut enc)?;
                if frame_tx.send(enc[..n].to_vec()).await.is_err() {
                    break Ok(());
                }
            }
            frame = recv_message(transport, &mut read_half) => {
                match frame {
                    Ok(Some(payload)) => {
                        let Ok(chunk) = serde_json::from_slice::<RelayChunk>(&payload) else {
                            continue;
                        };
                        let stream_id = chunk.stream_id;
                        if let Some(sender) = streams.get(&stream_id) {
                            if sender.send(chunk).await.is_err() {
                                streams.remove(&stream_id);
                            }
                        } else {
                            let (tx, rx) = mpsc::channel::<RelayChunk>(64);
                            streams.insert(stream_id, tx);
                            tokio::spawn(pump_local_stream(
                                local_port,
                                stream_id,
                                chunk_tx.clone(),
                                rx,
                            ));
                        }
                    }
                    Ok(None) => break Ok(()),
                    Err(e) => break Err(e),
                }
            }
        }
    };

    writer.abort();
    result
}

/// Open a local TCP connection to shadow-server and pump bytes in both
/// directions, tagging each chunk with the tunnel `stream_id`.
async fn pump_local_stream(
    local_port: u16,
    stream_id: u32,
    chunk_tx: mpsc::Sender<(u32, Vec<u8>)>,
    mut tunnel_rx: mpsc::Receiver<RelayChunk>,
) {
    let Ok(local) = TcpStream::connect(("127.0.0.1", local_port)).await else {
        return;
    };
    let _ = local.set_nodelay(true);
    let (mut reader, mut writer) = local.into_split();
    let mut buf = [0u8; CHUNK_SIZE];
    loop {
        tokio::select! {
            read = reader.read(&mut buf) => {
                let Ok(n) = read else { break };
                if n == 0 { break; }
                let chunk = RelayChunk { stream_id, flags: 0, data: buf[..n].to_vec() };
                let payload = match serde_json::to_vec(&chunk) {
                    Ok(p) => p,
                    Err(_e) => break,
                };
                if chunk_tx.send((stream_id, payload)).await.is_err() { break; }
            }
            maybe_chunk = tunnel_rx.recv() => {
                let Some(chunk) = maybe_chunk else { break };
                if writer.write_all(&chunk.data).await.is_err() { break; }
                if chunk.flags & FLAG_FIN != 0 { break; }
            }
        }
    }
}

/// Run the Noise_XX handshake as initiator over the stream.
async fn noise_handshake_initiator(
    stream: &mut TcpStream,
    noise: &mut NoiseInitiator,
) -> Result<(), Error> {
    let mut buf = [0u8; 1024];

    let n = noise.write_message(b"", &mut buf)?;
    stream
        .write_all(&buf[..n])
        .await
        .map_err(|e| Error::Network(format!("handshake write 1 failed: {e}")))?;

    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| Error::Network(format!("handshake read 2 failed: {e}")))?;
    let mut payload = [0u8; 1024];
    noise.read_message(&buf[..n], &mut payload)?;

    let n = noise.write_message(b"", &mut buf)?;
    stream
        .write_all(&buf[..n])
        .await
        .map_err(|e| Error::Network(format!("handshake write 3 failed: {e}")))?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/client_tests.rs"]
mod tests;
