//! Server-Sent-Events parsing for the OpenAI streaming endpoint (contract 021).
//!
//! Consumes `data:` payloads from `/chat/completions` and emits
//! [`crate::provider::ProviderChunk`] values, accumulating fragmented tool-call
//! arguments and mapping usage to the OpenAI cache fields
//! (`usage.prompt_tokens_details.cached_tokens` for hits; `usage.prompt_tokens`
//! minus cached for misses).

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
                return match chunk {
                    ParsedChunk::Emit(provider_chunk) => Some((Ok(provider_chunk), state)),
                    ParsedChunk::Usage(hit, miss) => Some((
                        Ok(ProviderChunk::Usage {
                            prompt_cache_hit_tokens: hit,
                            prompt_cache_miss_tokens: miss,
                        }),
                        state,
                    )),
                    ParsedChunk::Done => None,
                };
            }
            match read_event(&mut state.bytes, &mut state.buffer).await {
                Ok(Some(data)) => match parse_data(&data, &mut state.tool_fragments) {
                    Ok(chunks) => {
                        for chunk in chunks {
                            state.pending.push_back(chunk);
                        }
                    }
                    Err(e) => return Some((Err(e), state)),
                },
                Ok(None) => {
                    // The stream ended without an explicit `finish_reason`
                    // (e.g. a server that sends `[DONE]` without one, or just
                    // closes): flush any accumulated tool-call fragments so the
                    // requested call is not silently lost.
                    let leftover = flush_tool_fragments(&mut state.tool_fragments);
                    if !leftover.is_empty() {
                        for chunk in leftover {
                            state.pending.push_back(chunk);
                        }
                        continue;
                    }
                    return None;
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

async fn read_event<S>(bytes: &mut S, buffer: &mut Vec<u8>) -> Result<Option<String>, ProviderError>
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    loop {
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
                let event: Vec<u8> = std::mem::take(buffer);
                return Ok(Some(extract_data(&event)));
            }
        }
    }
}

/// Finds the index of the blank-line separator (LF or CRLF framed).
fn find_event_end(buffer: &[u8]) -> Option<usize> {
    let lf = buffer.windows(2).position(|w| w == b"\n\n");
    let crlf = buffer.windows(4).position(|w| w == b"\r\n\r\n");
    match (lf, crlf) {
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

/// OpenAI usage: `prompt_tokens_details.cached_tokens` is the cache-hit count.
#[derive(Debug, Deserialize)]
struct SseUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: SsePromptDetails,
}

#[derive(Debug, Default, Deserialize)]
struct SsePromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

/// Parses one SSE `data:` payload into provider chunks.
///
/// # Errors
///
/// Returns an upstream error when the payload is malformed JSON or an upstream
/// error object (e.g. `{"error": {...}}` delivered over an HTTP 200), so a
/// gateway failure is surfaced instead of producing an empty successful stream.
fn parse_data(
    data: &str,
    tool_fragments: &mut std::collections::BTreeMap<usize, ToolCallAccumulator>,
) -> Result<Vec<ParsedChunk>, ProviderError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if data == "[DONE]" {
        // Flush any tool-call fragments a server left without a finish_reason.
        let mut out = flush_tool_fragments(tool_fragments);
        out.push(ParsedChunk::Done);
        return Ok(out);
    }
    let value: Value = serde_json::from_str(data).map_err(|e| ProviderError::Upstream {
        status: 200,
        message: format!("malformed SSE payload: {data} ({e})"),
    })?;
    if value.get("error").is_some() {
        return Err(ProviderError::Upstream {
            status: 200,
            message: value.get("error").map_or_else(
                || "upstream reported an error".to_owned(),
                ToString::to_string,
            ),
        });
    }
    let chunk: SseChunk = serde_json::from_value(value).map_err(|e| ProviderError::Upstream {
        status: 200,
        message: format!("malformed SSE chunk: {e}"),
    })?;

    let mut out = Vec::new();
    // Map OpenAI cache metrics: hit = cached_tokens, miss = total - cached.
    if let Some(usage) = chunk.usage {
        let hit = usage.prompt_tokens_details.cached_tokens;
        let miss = usage.prompt_tokens.saturating_sub(hit);
        out.push(ParsedChunk::Usage(hit, miss));
    }

    for choice in chunk.choices {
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
            out.extend(flush_tool_fragments(tool_fragments));
        }
    }
    Ok(out)
}

/// Converts accumulated tool-call fragments into emitted tool-call chunks.
fn flush_tool_fragments(
    tool_fragments: &mut std::collections::BTreeMap<usize, ToolCallAccumulator>,
) -> Vec<ParsedChunk> {
    std::mem::take(tool_fragments)
        .into_iter()
        .map(|(index, acc)| {
            let args: Value = match serde_json::from_str(&acc.arguments) {
                Ok(v) => v,
                Err(_) => Value::Null,
            };
            ParsedChunk::Emit(ProviderChunk::ToolCall {
                call_id: acc.id.unwrap_or_else(|| format!("call_{index}")),
                tool_name: acc.name,
                arguments: args,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use futures::StreamExt;

    use super::parse_sse;
    use crate::error::ProviderError;
    use crate::provider::ProviderChunk;

    /// Feeds complete SSE events (`data: <payload>\n\n`) into the parser and
    /// collects every produced chunk.
    async fn collect_sse(payloads: &[&str]) -> Vec<Result<ProviderChunk, ProviderError>> {
        let events: Vec<Result<Bytes, reqwest::Error>> = payloads
            .iter()
            .map(|p| Ok(Bytes::from(format!("data: {p}\n\n"))))
            .collect();
        let mut sse = Box::pin(parse_sse(futures::stream::iter(events)));
        let mut out = Vec::new();
        while let Some(item) = sse.next().await {
            out.push(item);
        }
        out
    }

    #[tokio::test]
    async fn test_upstream_error_surfaces() {
        // A gateway returning 200 with `data: {"error": {...}}` must surface
        // the failure instead of producing an empty successful stream.
        let chunks = collect_sse(&[r#"{"error":{"message":"model not found"}}"#]).await;
        assert_eq!(chunks.len(), 1);
        let error = chunks[0].as_ref().expect_err("error object surfaces");
        assert!(
            error.to_string().contains("model not found"),
            "names the upstream error: {error}"
        );
    }

    #[tokio::test]
    async fn test_malformed_payload_surfaces() {
        let chunks = collect_sse(&["not-json"]).await;
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].is_err(), "malformed payload errors");
    }

    #[tokio::test]
    async fn test_tool_call_flushed_without_finish_reason() {
        // A server streams the tool-call deltas and ends with [DONE] without a
        // finish_reason chunk; the accumulated call must still be emitted.
        let chunks = collect_sse(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"echo","arguments":"{\"x\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]}}]}"#,
            "[DONE]",
        ])
        .await;
        let tool_calls = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::ToolCall {
                    call_id,
                    tool_name,
                    arguments,
                } => Some((call_id.clone(), tool_name.clone(), arguments.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            tool_calls.len(),
            1,
            "the tool call is emitted despite no finish_reason"
        );
        assert_eq!(tool_calls[0].0, "call_1");
        assert_eq!(tool_calls[0].1, "echo");
        assert_eq!(tool_calls[0].2, serde_json::json!({"x": 1}));
    }
}
