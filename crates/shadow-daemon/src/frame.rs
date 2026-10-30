//! Length-prefixed Noise transport framing over a tokio TCP stream.
//!
//! The shadow daemon client and the relay exchange Noise-encrypted messages
//! over a persistent TCP connection. Each message is framed as
//! `[u32le length][Noise ciphertext]`. Both roles share this module so the
//! framing logic has exactly one implementation.

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::Error;
use crate::protocol::NoiseTransport;

/// Maximum Noise transport message size. Covers the largest single-frame
/// payload (a 16 KiB relay chunk plus its JSON envelope) plus Noise tag
/// overhead.
pub const MAX_MESSAGE_SIZE: usize = 32 * 1024;

/// Send one Noise-encrypted message over the stream.
///
/// # Errors
///
/// Returns `Error::Protocol` when encryption fails, `Error::Network` when the
/// write fails.
pub async fn send_message<S>(
    transport: &mut NoiseTransport,
    stream: &mut S,
    payload: &[u8],
) -> Result<(), Error>
where
    S: AsyncWrite + Unpin,
{
    if payload.len() > MAX_MESSAGE_SIZE {
        return Err(Error::Protocol(format!(
            "payload too large: {} bytes (max {MAX_MESSAGE_SIZE})",
            payload.len()
        )));
    }
    let mut buf = vec![0u8; payload.len() + 64];
    let n = transport.write_message(payload, &mut buf)?;
    let frame_len =
        u32::try_from(n).map_err(|_e| Error::Protocol("frame length overflows u32".to_owned()))?;
    stream
        .write_all(&frame_len.to_le_bytes())
        .await
        .map_err(|e| Error::Network(format!("send frame header failed: {e}")))?;
    stream
        .write_all(&buf[..n])
        .await
        .map_err(|e| Error::Network(format!("send frame body failed: {e}")))?;
    Ok(())
}

/// Receive one Noise-encrypted message from the stream.
///
/// Returns `Ok(None)` on clean EOF (peer closed without another frame).
/// Returns `Err` on a malformed length prefix, a decrypt failure, or an I/O
/// error other than clean EOF.
///
/// # Errors
///
/// Returns `Error::Network` when the read fails, `Error::Protocol` when the
/// frame length is out of range or decryption fails.
pub async fn recv_message<S>(
    transport: &mut NoiseTransport,
    stream: &mut S,
) -> Result<Option<Vec<u8>>, Error>
where
    S: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf).await {
        Ok(_n) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(Error::Network(format!("recv frame header failed: {e}"))),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_MESSAGE_SIZE + 64 {
        return Err(Error::Protocol(format!("invalid frame length: {len}")));
    }
    let mut frame = vec![0u8; len];
    stream
        .read_exact(&mut frame)
        .await
        .map_err(|e| Error::Network(format!("recv frame body failed: {e}")))?;
    let mut out = vec![0u8; MAX_MESSAGE_SIZE + 64];
    let n = transport.read_message(&frame, &mut out)?;
    Ok(Some(out[..n].to_vec()))
}

#[cfg(test)]
#[path = "tests/frame_tests.rs"]
mod tests;
