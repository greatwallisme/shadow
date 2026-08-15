//! Server-Sent-Events parsing for the DeepSeek streaming endpoint.
//!
//! Consumes `data:` payloads from the Chat Completions SSE stream and emits
//! [`crate::provider::ProviderChunk`] values, accumulating fragmented tool-call
//! arguments and capturing the final usage chunk. Wire framing (event
//! boundaries, multi-line `data:` reassembly, UTF-8 strictness, buffer cap)
//! lives in [`crate::sse_frame`], shared with the OpenAI adapter.

use serde::Deserialize;
use serde_json::Value;

use crate::error::ProviderError;
use crate::provider::ProviderChunk;
use crate::sse_frame;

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
            match sse_frame::read_event(&mut state.bytes, &mut state.buffer).await {
                Ok(Some(data)) => match parse_data(&data, &mut state.tool_fragments) {
                    Ok(parsed) => {
                        for chunk in parsed {
                            state.pending.push_back(chunk);
                        }
                    }
                    Err(e) => return Some((Err(e), state)),
                },
                Ok(None) => {
                    // The stream closed without a finish_reason: flush any
                    // accumulated tool-call fragments so the model's requested
                    // call is not silently lost.
                    match flush_tool_fragments(&mut state.tool_fragments) {
                        Ok(leftover) => {
                            if leftover.is_empty() {
                                return None;
                            }
                            for chunk in leftover {
                                state.pending.push_back(chunk);
                            }
                        }
                        Err(e) => return Some((Err(e), state)),
                    }
                }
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
) -> Result<Vec<ParsedChunk>, ProviderError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    // The `[DONE]` marker is the only terminal: finish_reason chunks do not end
    // the stream, so a trailing usage chunk is still delivered. Any tool-call
    // fragments a server left without a finish_reason are flushed first so the
    // requested call is not silently lost.
    if data == "[DONE]" {
        let mut out = flush_tool_fragments(tool_fragments)?;
        out.push(ParsedChunk::Done);
        return Ok(out);
    }
    let chunk: SseChunk = serde_json::from_str(data).map_err(|e| {
        // A frame that is not valid JSON is a broken stream, not an empty
        // success: surface a BadFrame error carrying a content summary so the
        // caller can diagnose the upstream (contract 037).
        ProviderError::BadFrame(format!(
            "unparseable data frame: {e}; frame: {}",
            data.chars().take(120).collect::<String>()
        ))
    })?;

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
            out.extend(flush_tool_fragments(tool_fragments)?);
        }
    }
    Ok(out)
}

/// Converts accumulated tool-call fragments into emitted tool-call chunks.
///
/// Empty accumulated arguments mean the server sent no argument fragments
/// (a no-argument call) and dispatch as JSON null. Non-empty arguments that
/// fail to parse mean the stream was truncated mid-JSON; that surfaces as a
/// bad-frame error instead of a null-arguments invocation, so the caller
/// sees the truncation rather than dispatching a malformed tool call — the
/// same semantics as the OpenAI adapter.
fn flush_tool_fragments(
    tool_fragments: &mut std::collections::BTreeMap<usize, ToolCallAccumulator>,
) -> Result<Vec<ParsedChunk>, ProviderError> {
    std::mem::take(tool_fragments)
        .into_iter()
        .map(|(index, acc)| {
            let args: Value = if acc.arguments.is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&acc.arguments).map_err(|e| {
                    ProviderError::BadFrame(format!(
                        "tool `{}` arguments truncated or malformed: {e}",
                        acc.name
                    ))
                })?
            };
            Ok(ParsedChunk::Emit(ProviderChunk::ToolCall {
                call_id: acc.id.unwrap_or_else(|| format!("call_{index}")),
                tool_name: acc.name,
                arguments: args,
            }))
        })
        .collect()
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
    async fn test_truncated_tool_arguments_error() {
        // A stream cut mid-JSON must surface as a bad-frame error, not a
        // null-arguments invocation (same semantics as the OpenAI adapter).
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a\"}}]}}]}\n\n",
            "data: [DONE]\n\n",
        ];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(e) = item {
                error = Some(e);
                break;
            }
        }
        let error = error.expect("truncated arguments surface as an error");
        assert!(
            error.to_string().contains("truncated or malformed"),
            "bad-frame diagnostics: {error}"
        );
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

    #[tokio::test]
    async fn test_sse_bad_frame_errors() {
        // A non-JSON data frame must surface as a BadFrame error instead of
        // being silently dropped into an empty success (contract 037).
        let chunks = vec!["data: {this is not json}\n\n", "data: [DONE]\n\n"];
        let mut stream = Box::pin(parse_sse(stream_from_chunks(chunks)));
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(e) = item {
                error = Some(e);
                break;
            }
        }
        let error = error.expect("bad frame surfaces as an error");
        assert!(
            error.to_string().contains("unparseable data frame"),
            "bad-frame diagnostic: {error}"
        );
        assert!(
            matches!(error, super::ProviderError::BadFrame(_)),
            "typed as BadFrame: {error}"
        );
    }

    #[tokio::test]
    async fn test_sse_valid_frame_ok() {
        // A legal DeepSeek chat chunk parses into the expected text chunk.
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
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
        assert_eq!(texts, vec!["hi".to_owned()]);
    }
}
