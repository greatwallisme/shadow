//! Shared SSE wire framing for the streaming adapters (contracts 004 / 021).
//!
//! Both the DeepSeek and OpenAI-compatible adapters consume Chat Completions
//! SSE streams with the same framing rules; this module owns the byte layer —
//! event boundary detection, multi-line `data:` reassembly per the SSE spec,
//! strict UTF-8, and a buffer cap — so the adapters only differ in chunk
//! semantics.

use futures::StreamExt;

use crate::error::ProviderError;

/// Upper bound on a single buffered SSE event. A well-framed Chat Completions
/// event is a few KB; a peer that streams without a frame terminator must not
/// balloon the buffer without limit.
const MAX_EVENT_BYTES: usize = 4 * 1024 * 1024;

/// Reads one SSE event from `bytes` into `buffer`, returning the reassembled
/// `data:` payload (`Ok(None)` at clean stream end).
///
/// Per the SSE spec a data field may span several `data:` lines, concatenated
/// with `\n` between them; only the blank-line separator ends the event. A
/// trailing non-blank remainder at EOF is delivered as the final event, and a
/// non-UTF-8 payload is surfaced as an error instead of being silently
/// replaced with U+FFFD (which would corrupt model output).
pub async fn read_event<S>(
    bytes: &mut S,
    buffer: &mut Vec<u8>,
) -> Result<Option<String>, ProviderError>
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    // Bytes already scanned for a separator. A separator can span at most the
    // final 3 bytes of the previously scanned region, so each poll only scans
    // the new tail — an unframed peer streaming megabytes must not trigger a
    // quadratic rescan of the whole buffer.
    let mut scanned = 0_usize;
    loop {
        // The buffer cap is enforced before the terminator scan: a single
        // oversized event must be rejected even when it eventually carries a
        // frame terminator, so a peer cannot bypass the cap by framing every
        // byte (contract 052).
        if buffer.len() > MAX_EVENT_BYTES {
            return Err(ProviderError::BadFrame(
                "SSE event exceeds 4 MiB".to_owned(),
            ));
        }
        let start = scanned.saturating_sub(3);
        if let Some(offset) = find_event_end(&buffer[start..]) {
            let pos = offset + start;
            let event: Vec<u8> = buffer.drain(..=pos).collect();
            return Ok(Some(extract_data(&event)?));
        }
        scanned = buffer.len();
        match bytes.next().await {
            Some(Ok(chunk)) => buffer.extend_from_slice(&chunk),
            Some(Err(e)) => return Err(ProviderError::Network(e)),
            None => {
                if buffer.is_empty() {
                    return Ok(None);
                }
                let event: Vec<u8> = std::mem::take(buffer);
                return Ok(Some(extract_data(&event)?));
            }
        }
    }
}

/// Finds the index of the last byte of the blank-line separator (LF or CRLF).
fn find_event_end(buffer: &[u8]) -> Option<usize> {
    let lf = buffer.windows(2).position(|w| w == b"\n\n");
    let crlf = buffer.windows(4).position(|w| w == b"\r\n\r\n");
    match (lf, crlf) {
        // Whichever separator comes first wins; return its LAST byte index so
        // the caller drains the whole separator (`+1` for LF, `+3` for CRLF).
        (Some(a), Some(b)) if a <= b => Some(a + 1),
        (_, Some(b)) => Some(b + 3),
        (Some(a), None) => Some(a + 1),
        (None, None) => None,
    }
}

/// Reassembles every `data:` line of one event (joined with `\n`), validating
/// UTF-8 strictly.
fn extract_data(event: &[u8]) -> Result<String, ProviderError> {
    let text = std::str::from_utf8(event)
        .map_err(|e| ProviderError::BadFrame(format!("SSE payload is not valid UTF-8: {e}")))?;
    let mut data = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim());
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    fn stream_from_chunks(
        chunks: Vec<&str>,
    ) -> impl futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> {
        futures::stream::iter(
            chunks
                .into_iter()
                .map(|c| Ok(bytes::Bytes::copy_from_slice(c.as_bytes()))),
        )
    }

    #[tokio::test]
    async fn test_multi_line_data_reassembled() {
        // An event whose data spans two `data:` lines is joined with \n per the
        // SSE spec, not truncated to the first line.
        let mut stream = Box::pin(stream_from_chunks(vec!["data: {\"a\":\n", "data: 1}\n\n"]));
        let mut buffer = Vec::new();
        let event = super::read_event(&mut stream, &mut buffer)
            .await
            .expect("reads event")
            .expect("some event");
        assert_eq!(event, "{\"a\":\n1}");
    }

    #[tokio::test]
    async fn test_invalid_utf8_surfaces_error() {
        // Raw invalid UTF-8 bytes (a lone continuation byte) must surface an
        // error, not be silently replaced with U+FFFD.
        let raw: Vec<Result<bytes::Bytes, reqwest::Error>> =
            vec![Ok(bytes::Bytes::from(b"data: \xFExx\n\n".to_vec()))];
        let mut stream = Box::pin(futures::stream::iter(raw));
        let mut buffer = Vec::new();
        let error = super::read_event(&mut stream, &mut buffer)
            .await
            .expect_err("invalid UTF-8 surfaces");
        assert!(
            error.to_string().contains("UTF-8"),
            "names the encoding problem: {error}"
        );
    }

    #[tokio::test]
    async fn test_unframed_stream_capped() {
        // A stream that never sends a blank-line terminator hits the buffer cap
        // instead of growing without limit.
        let big = "x".repeat(1024);
        let chunks: Vec<String> = (0..5000).map(|_| big.clone()).collect();
        let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
        let mut stream = Box::pin(stream_from_chunks(refs));
        let mut buffer = Vec::new();
        let error = super::read_event(&mut stream, &mut buffer)
            .await
            .expect_err("unframed stream errors at the cap");
        assert!(
            error.to_string().contains("4 MiB"),
            "names the cap: {error}"
        );
    }

    #[tokio::test]
    async fn test_sse_terminated_huge_event_capped() {
        // A single oversized event that DOES carry a frame terminator is still
        // rejected at the cap: framing cannot bypass the 4 MiB bound (contract
        // 052).
        let big = "x".repeat(5 * 1024 * 1024);
        let framed = format!("data: {big}\n\n");
        let refs = vec![framed.as_str()];
        let mut stream = Box::pin(stream_from_chunks(refs));
        let mut buffer = Vec::new();
        let error = super::read_event(&mut stream, &mut buffer)
            .await
            .expect_err("terminated huge event is capped");
        assert!(
            error.to_string().contains("4 MiB"),
            "names the cap: {error}"
        );
    }
}
