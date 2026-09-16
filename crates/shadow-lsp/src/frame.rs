//! LSP framing (contract 202): `Content-Length: N\r\n\r\n{json}` header frames.
//!
//! This is deliberately NOT shared with shadow-mcp's newline-delimited
//! `StdioTransport` — the two protocols frame differently (contract 202 已定决策).

use thiserror::Error;

/// The maximum accepted frame body size: 16MiB. A header declaring more is
/// rejected BEFORE any buffer sized by the declared length is allocated
/// (contract 202 超大帧场景).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Header terminator per the LSP base protocol.
const HEADER_TERMINATOR: &[u8] = b"\r\n\r\n";

/// Consumed-prefix compaction threshold: once more than this many bytes at
/// the head of the buffer have been consumed by produced frames, they are
/// drained in a single move instead of one memmove per frame.
const COMPACT_THRESHOLD: usize = 64 * 1024;

/// Errors produced while decoding frames.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FrameError {
    /// The header block carried no `Content-Length` line.
    #[error("frame header carries no Content-Length")]
    MissingContentLength,
    /// The `Content-Length` value was not a valid unsigned number.
    #[error("invalid Content-Length value `{raw}`")]
    InvalidLength { raw: String },
    /// The declared body size exceeds [`MAX_FRAME_BYTES`] — or, when no
    /// header terminator ever materializes, the buffered byte count crossed
    /// [`MAX_FRAME_BYTES`] (the unframed-flood guard; `declared` is then the
    /// buffered byte count, not a header declaration).
    #[error("frame declares {declared} bytes, above the 16MiB cap")]
    Oversized { declared: usize },
    /// The stream ended with a partial frame still buffered.
    #[error("stream ended with {pending} bytes of a partial frame buffered")]
    PartialAtEof { pending: usize },
}

/// Encodes one message body into its wire frame.
#[must_use]
pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut out = Vec::with_capacity(header.len() + body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(body);
    out
}

/// An incremental frame decoder: bytes are fed as they arrive; complete
/// frames are cut at a consumption cursor (batch decoding costs one compacting
/// move per [`COMPACT_THRESHOLD`] window, not one memmove per frame).
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    /// Head bytes of `buf` already consumed by produced frames.
    consumed: usize,
}

impl FrameDecoder {
    /// An empty decoder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends freshly read bytes to the decode buffer, compacting the
    /// consumed prefix when it grows past the threshold.
    pub fn feed(&mut self, bytes: &[u8]) {
        if self.consumed == self.buf.len() {
            self.buf.clear();
            self.consumed = 0;
        } else if self.consumed > COMPACT_THRESHOLD {
            self.buf.drain(..self.consumed);
            self.consumed = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// Whether unparsed bytes remain buffered (a partial frame at EOF).
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.pending_len() > 0
    }

    /// The number of unparsed buffered bytes.
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.buf.len() - self.consumed
    }

    /// Parses and drains the next complete frame body.
    ///
    /// `Ok(None)` means the buffer holds a partial frame and more bytes are
    /// needed. Malformed headers and oversized declarations are hard errors
    /// (contract 202 畸形帧/超大帧场景). A byte stream that never produces a
    /// header terminator is capped too: the declared-length check below is
    /// only reachable once a header parses, so an unframed flood (binary
    /// garbage, a bare-`\n` stream) would otherwise buffer without bound.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        let start = self.consumed;
        let Some(header_end) = find_subsequence(&self.buf[start..], HEADER_TERMINATOR) else {
            if self.buf.len() - start > MAX_FRAME_BYTES {
                return Err(FrameError::Oversized {
                    declared: self.buf.len() - start,
                });
            }
            return Ok(None);
        };
        let content_length = parse_content_length(&self.buf[start..start + header_end])?;
        if content_length > MAX_FRAME_BYTES {
            // Rejected before any allocation sized by the declared length.
            return Err(FrameError::Oversized {
                declared: content_length,
            });
        }
        let body_start = header_end + HEADER_TERMINATOR.len();
        let frame_end = body_start + content_length;
        if self.buf.len() - start < frame_end {
            return Ok(None);
        }
        let body = self.buf[start + body_start..start + frame_end].to_vec();
        self.consumed = start + frame_end;
        Ok(Some(body))
    }

    /// Terminal check at end of stream: any buffered bytes are an
    /// incomplete frame (contract 202 半帧 EOF 场景).
    pub fn finish(&self) -> Result<(), FrameError> {
        let pending = self.pending_len();
        if pending == 0 {
            Ok(())
        } else {
            Err(FrameError::PartialAtEof { pending })
        }
    }
}

/// Extracts the `Content-Length` value from a header block. Header names
/// match case-insensitively (HTTP semantics, per the LSP base protocol).
fn parse_content_length(header: &[u8]) -> Result<usize, FrameError> {
    let header_text =
        std::str::from_utf8(header).map_err(|_utf8_error| FrameError::InvalidLength {
            raw: String::from_utf8_lossy(header).into_owned(),
        })?;
    for line in header_text.split("\r\n") {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let raw = value.trim();
            return raw
                .parse::<usize>()
                .map_err(|_parse_error| FrameError::InvalidLength {
                    raw: raw.to_owned(),
                });
        }
    }
    Err(FrameError::MissingContentLength)
}

/// Finds the first occurrence of `needle` in `haystack`.
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::{FrameDecoder, FrameError, MAX_FRAME_BYTES, encode_frame};

    #[test]
    fn test_lsp_frame_encode_decode_round_trip() {
        let message = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let frame = encode_frame(message);
        let expected_header = format!("Content-Length: {}\r\n\r\n", message.len());
        assert!(frame.starts_with(expected_header.as_bytes()));

        let mut decoder = FrameDecoder::new();
        decoder.feed(&frame);
        let restored = decoder
            .next_frame()
            .expect("frame parses")
            .expect("a complete frame is available");
        assert_eq!(restored, message);
        assert!(!decoder.has_pending());
        decoder.finish().expect("nothing buffered at EOF");
    }

    #[test]
    fn test_lsp_frame_parses_batched_frames() {
        let first = br#"{"jsonrpc":"2.0","method":"one"}"#;
        let second = br#"{"jsonrpc":"2.0","method":"two"}"#;
        let mut batch = encode_frame(first);
        batch.extend_from_slice(&encode_frame(second));

        let mut decoder = FrameDecoder::new();
        decoder.feed(&batch);
        let one = decoder
            .next_frame()
            .expect("first frame parses")
            .expect("first frame complete");
        let two = decoder
            .next_frame()
            .expect("second frame parses")
            .expect("second frame complete");
        assert_eq!(one, first);
        assert_eq!(two, second);
        assert!(
            decoder.next_frame().expect("no residue").is_none(),
            "no half frame remains after both bodies"
        );
        assert!(!decoder.has_pending());
    }

    #[test]
    fn test_lsp_frame_rejects_malformed_input() {
        // A header block without a Content-Length line.
        let mut missing = FrameDecoder::new();
        missing.feed(b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}");
        assert_eq!(missing.next_frame(), Err(FrameError::MissingContentLength));

        // A non-numeric Content-Length value.
        let mut invalid = FrameDecoder::new();
        invalid.feed(b"Content-Length: twelve\r\n\r\n{}");
        assert_eq!(
            invalid.next_frame(),
            Err(FrameError::InvalidLength {
                raw: "twelve".to_owned()
            })
        );

        // A declared length that does not match the bytes present is a
        // partial frame, never a produced message: the body bytes claimed
        // are not all there, so the decoder waits (Ok(None)) instead of
        // emitting a truncated body.
        let mut short = FrameDecoder::new();
        short.feed(b"Content-Length: 10\r\n\r\n{}");
        assert_eq!(short.next_frame(), Ok(None));
        assert!(short.has_pending());
    }

    #[test]
    fn test_lsp_oversized_frame_rejected() {
        let declared = MAX_FRAME_BYTES + 1;
        let header = format!("Content-Length: {declared}\r\n\r\n");
        let mut decoder = FrameDecoder::new();
        decoder.feed(header.as_bytes());
        assert_eq!(
            decoder.next_frame(),
            Err(FrameError::Oversized { declared })
        );
        // The declared length was never used to size a buffer: only the
        // header bytes fed are held.
        assert!(decoder.pending_len() <= header.len());
    }

    #[test]
    fn test_lsp_partial_frame_at_eof_errors() {
        let mut decoder = FrameDecoder::new();
        decoder.feed(b"Content-Length: 100\r\n\r\n");
        decoder.feed(&[b'x'; 50]);
        assert_eq!(decoder.next_frame(), Ok(None), "partial body waits");
        assert_eq!(
            decoder.finish(),
            Err(FrameError::PartialAtEof { pending: 23 + 50 }),
            "header bytes and the half body are still buffered"
        );
    }

    #[test]
    fn test_lsp_frame_terminatorless_flood_is_capped() {
        // A byte flood that never produces a header terminator (binary
        // garbage, a bare-`\n` stream, a panic backtrace on stdout) must stop
        // buffering at the frame cap instead of growing without bound.
        let mut decoder = FrameDecoder::new();
        let chunk = vec![0xFF_u8; 1024 * 1024];
        let mut overflow = None;
        for _ in 0..=(MAX_FRAME_BYTES / chunk.len() + 4) {
            decoder.feed(&chunk);
            match decoder.next_frame() {
                Ok(Some(_) | None) => {}
                Err(error) => {
                    overflow = Some(error);
                    break;
                }
            }
        }
        assert_eq!(
            overflow,
            Some(FrameError::Oversized {
                declared: decoder.pending_len()
            }),
            "the flood is reported as an oversized frame at the watermark"
        );
        assert!(
            decoder.pending_len() <= MAX_FRAME_BYTES + chunk.len(),
            "the buffer stops at the cap plus at most one read chunk"
        );
    }

    #[test]
    fn test_lsp_frame_max_body_round_trip() {
        // A frame whose body is exactly the cap must still parse: its header
        // terminator is present, so the unframed-flood guard never applies.
        let body = vec![b'x'; MAX_FRAME_BYTES];
        let frame = encode_frame(&body);
        let mut decoder = FrameDecoder::new();
        decoder.feed(&frame);
        let restored = decoder
            .next_frame()
            .expect("max-size frame parses")
            .expect("max-size frame complete");
        assert_eq!(restored.len(), MAX_FRAME_BYTES);
        assert!(!decoder.has_pending());
        decoder.finish().expect("nothing buffered at EOF");
    }

    #[test]
    fn test_lsp_frame_batch_past_compaction_threshold() {
        // A batch past the compaction threshold drains fully with correct
        // pending accounting, and the compacted decoder keeps parsing.
        let body = vec![b'a'; 1024];
        let mut batch = Vec::new();
        for _ in 0..100 {
            batch.extend_from_slice(&encode_frame(&body));
        }
        let mut decoder = FrameDecoder::new();
        decoder.feed(&batch);
        for _ in 0..100 {
            let restored = decoder
                .next_frame()
                .expect("batch frame parses")
                .expect("batch frame complete");
            assert_eq!(restored.len(), body.len());
        }
        assert!(decoder.next_frame().expect("no residue").is_none());
        assert!(!decoder.has_pending());

        let tail = encode_frame(br#"{"jsonrpc":"2.0","method":"tail"}"#);
        decoder.feed(&tail[..10]);
        assert_eq!(decoder.pending_len(), 10, "compaction freed consumed bytes");
        decoder.feed(&tail[10..]);
        let restored = decoder
            .next_frame()
            .expect("tail frame parses")
            .expect("tail frame complete");
        assert_eq!(restored, br#"{"jsonrpc":"2.0","method":"tail"}"#);
        assert!(!decoder.has_pending());
    }
}
