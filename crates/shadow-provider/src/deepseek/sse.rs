//! Server-Sent-Events parsing for the DeepSeek streaming endpoint.
//!
//! Consumes `data:` payloads from the Chat Completions SSE stream and emits
//! [`crate::provider::ProviderChunk`] values, accumulating fragmented tool-call
//! arguments and capturing the final usage chunk.

use futures::StreamExt;
use serde::Deserialize;
use serde_json::Value;

use crate::error::ProviderError;
use crate::provider::ProviderChunk;

/// A stream of SSE data payloads converted into provider chunks.
pub fn parse_sse<S>(
    bytes: S,
) -> impl futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + Unpin + 'static,
{
    let state = SseState {
        bytes,
        buffer: Vec::new(),
        tool_fragments: std::collections::BTreeMap::new(),
        pending: std::collections::VecDeque::new(),
    };
    futures::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(chunk) = state.pending.pop_front() {
                match chunk {
                    ParsedChunk::Emit(chunk) => return Some((Ok(chunk), state)),
                    ParsedChunk::Usage(hit, miss) => {
                        return Some((
                            Ok(ProviderChunk::Usage {
                                prompt_cache_hit_tokens: hit,
                                prompt_cache_miss_tokens: miss,
                            }),
                            state,
                        ));
                    }
                    // Done carries no payload and terminates the stream.
                    ParsedChunk::Done => return None,
                }
            }
            match read_event(&mut state.bytes, &mut state.buffer).await {
                Ok(Some(data)) => {
                    let parsed = parse_data(&data, &mut state.tool_fragments);
                    for chunk in parsed {
                        state.pending.push_back(chunk);
                    }
                }
                Ok(None) => return None,
                Err(e) => return Some((Err(e), state)),
            }
        }
    })
}

/// Streaming parse state held across `unfold` polls.
struct SseState<S> {
    bytes: S,
    buffer: Vec<u8>,
    tool_fragments: std::collections::BTreeMap<usize, ToolCallAccumulator>,
    pending: std::collections::VecDeque<ParsedChunk>,
}

/// A single SSE `data:` payload parse result.
#[derive(Debug)]
enum ParsedChunk {
    Emit(ProviderChunk),
    Usage(u64, u64),
    Done,
}

/// Accumulates a tool-call delta across fragments.
#[derive(Debug, Default)]
struct ToolCallAccumulator {
    id: Option<String>,
    name: String,
    arguments: String,
}

async fn read_event<S>(bytes: &mut S, buffer: &mut Vec<u8>) -> Result<Option<String>, ProviderError>
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    loop {
        // Look for the double newline separating SSE events.
        if let Some(pos) = find_event_end(buffer) {
            let event: Vec<u8> = buffer.drain(..=pos).collect();
            return Ok(Some(extract_data(&event)));
        }
        match bytes.next().await {
            Some(Ok(chunk)) => buffer.extend_from_slice(&chunk),
            Some(Err(e)) => return Err(ProviderError::Network(e)),
            None => {
                if buffer.is_empty() {
                    return Ok(None);
                }
                // Flush a trailing event if the stream closed mid-event.
                let event: Vec<u8> = std::mem::take(buffer);
                return Ok(Some(extract_data(&event)));
            }
        }
    }
}

/// Finds the index of the blank-line separator (LF or CRLF framed).
///
/// Returns the index of the last separator byte so the caller can drain the
/// whole separator.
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

/// Extracts the `data:` line value from an SSE event.
fn extract_data(event: &[u8]) -> String {
    let text = String::from_utf8_lossy(event);
    text.lines()
        .find_map(|line| line.strip_prefix("data:"))
        .unwrap_or("")
        .trim()
        .to_owned()
}

/// Minimal OpenAI-compatible streaming chunk shape.
#[derive(Debug, Deserialize)]
struct SseChunk {
    #[serde(default)]
    choices: Vec<SseChoice>,
    #[serde(default)]
    usage: Option<SseUsage>,
}

#[derive(Debug, Deserialize)]
struct SseChoice {
    #[serde(default)]
    delta: SseDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SseDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<SseToolCallDelta>,
}

#[derive(Debug, Deserialize)]
struct SseToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: SseFunction,
}

#[derive(Debug, Default, Deserialize)]
struct SseFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SseUsage {
    #[serde(default)]
    prompt_cache_hit_tokens: u64,
    #[serde(default)]
    prompt_cache_miss_tokens: u64,
}

fn parse_data(
    data: &str,
    tool_fragments: &mut std::collections::BTreeMap<usize, ToolCallAccumulator>,
) -> Vec<ParsedChunk> {
    if data.is_empty() {
        return Vec::new();
    }
    // The `[DONE]` marker is the only terminal: finish_reason chunks do not end
    // the stream, so a trailing usage chunk is still delivered.
    if data == "[DONE]" {
        return vec![ParsedChunk::Done];
    }
    let chunk: SseChunk = match serde_json::from_str(data) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    let mut out = Vec::new();
    // Usage may share a chunk with the finish_reason (include_usage).
    if let Some(usage) = chunk.usage {
        out.push(ParsedChunk::Usage(
            usage.prompt_cache_hit_tokens,
            usage.prompt_cache_miss_tokens,
        ));
    }

    for choice in chunk.choices {
        // Tool call fragments accumulate until a finish marker arrives.
        if !choice.delta.tool_calls.is_empty() {
            for tc in choice.delta.tool_calls {
                let acc = tool_fragments.entry(tc.index).or_default();
                if let Some(id) = tc.id {
                    acc.id = Some(id);
                }
                if let Some(name) = tc.function.name {
                    acc.name = name;
                }
                if let Some(args) = tc.function.arguments {
                    acc.arguments.push_str(&args);
                }
            }
        } else if let Some(text) = choice.delta.content
            && !text.is_empty()
        {
            out.push(ParsedChunk::Emit(ProviderChunk::Text { text }));
        }
        if choice.finish_reason.is_some() {
            // Flush accumulated tool calls in index order.
            for (index, acc) in std::mem::take(tool_fragments) {
                let args: Value = match serde_json::from_str(&acc.arguments) {
                    Ok(v) => v,
                    Err(_) => Value::Null,
                };
                out.push(ParsedChunk::Emit(ProviderChunk::ToolCall {
                    call_id: acc.id.unwrap_or_else(|| format!("call-{index}")),
                    tool_name: acc.name.clone(),
                    arguments: args,
                }));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::parse_sse;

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
    async fn test_parse_text_and_usage() {
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":10,\"prompt_cache_miss_tokens\":5}}\n\n",
            "data: [DONE]\n\n",
        ];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut texts = Vec::new();
        let mut usage = None;
        while let Some(item) = stream.next().await {
            let chunk = item.expect("parse succeeds");
            match chunk {
                super::ProviderChunk::Text { text } => {
                    if !text.is_empty() {
                        texts.push(text);
                    }
                }
                super::ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                } => {
                    usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
                }
                super::ProviderChunk::ToolCall { .. } => {}
            }
        }
        assert_eq!(texts, vec!["Hello".to_owned(), " world".to_owned()]);
        assert_eq!(usage, Some((10, 5)));
    }

    #[tokio::test]
    async fn test_parse_tool_call_fragments() {
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut tool = None;
        while let Some(item) = stream.next().await {
            let chunk = item.expect("parse succeeds");
            if let super::ProviderChunk::ToolCall {
                call_id,
                tool_name,
                arguments,
            } = chunk
            {
                tool = Some((call_id, tool_name, arguments));
            }
        }
        let (call_id, tool_name, arguments) = tool.expect("tool call emitted");
        assert_eq!(call_id, "call_1");
        assert_eq!(tool_name, "read");
        assert_eq!(arguments["path"], "a.txt");
    }
    #[tokio::test]
    async fn test_crlf_framing() {
        // CRLF-framed SSE events must split and parse like LF ones.
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"two\"}}]}\r\n\r\n",
            "data: [DONE]\r\n\r\n",
        ];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut texts = Vec::new();
        while let Some(item) = stream.next().await {
            if let super::ProviderChunk::Text { text } = item.expect("parse succeeds")
                && !text.is_empty()
            {
                texts.push(text);
            }
        }
        assert_eq!(texts, vec!["one".to_owned(), "two".to_owned()]);
    }

    #[tokio::test]
    async fn test_mixed_crlf_then_lf_framing() {
        // A buffer holding a CRLF-framed event before an LF-framed one must
        // drain the full CRLF separator (off-by-two regression guard).
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"two\"}}]}\n\n",
            "data: [DONE]\n\n",
        ];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut texts = Vec::new();
        while let Some(item) = stream.next().await {
            if let super::ProviderChunk::Text { text } = item.expect("parse succeeds")
                && !text.is_empty()
            {
                texts.push(text);
            }
        }
        assert_eq!(texts, vec!["one".to_owned(), "two".to_owned()]);
    }

    #[tokio::test]
    async fn test_usage_after_finish_reason() {
        // finish_reason must not swallow a trailing usage chunk (cache metrics),
        // and a chunk carrying both finish_reason and usage must still flush
        // tool calls.
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":3,\"prompt_cache_miss_tokens\":7}}\n\n",
            "data: [DONE]\n\n",
        ];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut tool = None;
        let mut usage = None;
        while let Some(item) = stream.next().await {
            match item.expect("parse succeeds") {
                super::ProviderChunk::ToolCall {
                    call_id, tool_name, ..
                } => {
                    tool = Some((call_id, tool_name));
                }
                super::ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                } => {
                    usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
                }
                super::ProviderChunk::Text { .. } => {}
            }
        }
        assert_eq!(tool, Some(("call_1".to_owned(), "read".to_owned())));
        assert_eq!(usage, Some((3, 7)), "usage survives a prior finish_reason");
    }
}
