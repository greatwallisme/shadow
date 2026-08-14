//! Server-Sent-Events parsing for the OpenAI streaming endpoint (contract 021).
//!
//! Consumes `data:` payloads from `/chat/completions` and emits
//! [`crate::provider::ProviderChunk`] values, accumulating fragmented tool-call
//! arguments and mapping usage to the OpenAI cache fields
//! (`usage.prompt_tokens_details.cached_tokens` for hits; `usage.prompt_tokens`
//! minus cached for misses). Wire framing (event boundaries, multi-line
//! `data:` reassembly, UTF-8 strictness, buffer cap) lives in
//! [`crate::sse_frame`], shared with the DeepSeek adapter.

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
        saw_stream_data: false,
        terminated: false,
    };
    futures::stream::unfold(state, |mut state| async move {
        loop {
            if state.terminated {
                return None;
            }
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
            match sse_frame::read_event(&mut state.bytes, &mut state.buffer).await {
                Ok(Some(data)) => match parse_data(&data, &mut state.tool_fragments) {
                    Ok(chunks) => {
                        if !data.is_empty() {
                            state.saw_stream_data = true;
                        }
                        for chunk in chunks {
                            state.pending.push_back(chunk);
                        }
                    }
                    Err(e) => {
                        state.terminated = true;
                        return Some((Err(e), state));
                    }
                },
                Ok(None) => {
                    // A 200 whose body never carried a `data:` payload is a
                    // non-stream response (e.g. a gateway ignoring
                    // stream:true): surface it instead of ending the stream
                    // with zero chunks and no error, which would silently
                    // lose the model reply.
                    if !state.saw_stream_data && state.tool_fragments.is_empty() {
                        state.terminated = true;
                        return Some((
                            Err(ProviderError::BadFrame(
                                "stream ended without any SSE data payload (non-stream response?)"
                                    .to_owned(),
                            )),
                            state,
                        ));
                    }
                    // The stream ended without an explicit `finish_reason`
                    // (e.g. a server that sends `[DONE]` without one, or just
                    // closes): flush any accumulated tool-call fragments so the
                    // requested call is not silently lost.
                    let leftover = match flush_tool_fragments(&mut state.tool_fragments) {
                        Ok(leftover) => leftover,
                        Err(e) => {
                            state.terminated = true;
                            return Some((Err(e), state));
                        }
                    };
                    if !leftover.is_empty() {
                        for chunk in leftover {
                            state.pending.push_back(chunk);
                        }
                        continue;
                    }
                    return None;
                }
                Err(e) => {
                    state.terminated = true;
                    return Some((Err(e), state));
                }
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
    /// Whether any non-empty `data:` payload was seen, so an empty stream can
    /// be reported as a protocol error rather than a silent success.
    saw_stream_data: bool,
    /// Set once a terminal error has been yielded; the stream must not be
    /// polled again afterwards (the underlying error state does not clear).
    terminated: bool,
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
/// Returns an upstream error when the payload is an upstream error object
/// (e.g. `{"error": {...}}` delivered over an HTTP 200), so a gateway failure
/// is surfaced instead of producing an empty successful stream. A non-JSON
/// frame that carries no error object is skipped: proxies legitimately inject
/// keepalive/comment lines, and aborting a whole turn on one garbled frame
/// would drop any tool call already accumulated.
fn parse_data(
    data: &str,
    tool_fragments: &mut std::collections::BTreeMap<usize, ToolCallAccumulator>,
) -> Result<Vec<ParsedChunk>, ProviderError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if data == "[DONE]" {
        // Flush any tool-call fragments a server left without a finish_reason.
        let mut out = flush_tool_fragments(tool_fragments)?;
        out.push(ParsedChunk::Done);
        return Ok(out);
    }
    let value: Value = match serde_json::from_str(data) {
        Ok(value) => value,
        Err(_) => return Ok(Vec::new()),
    };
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
/// bad-frame error instead of a null-arguments invocation, so the caller sees
/// the truncation rather than dispatching a malformed tool call.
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
    async fn test_keepalive_frame_skipped_not_fatal() {
        // One non-JSON frame without an error object (a proxy keepalive) is
        // skipped; the turn continues and later chunks still parse.
        let chunks = collect_sse(&[
            "keepalive",
            r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
            "[DONE]",
        ])
        .await;
        let texts: Vec<_> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["hi".to_owned()]);
        assert!(
            chunks.iter().all(Result::is_ok),
            "no chunk errors: {chunks:?}"
        );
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

    #[tokio::test]
    async fn test_non_stream_body_errors_not_silently_swallowed() {
        // A plain-JSON body with no `data:` payload (a gateway that ignored
        // stream:true) must surface an error instead of an empty Ok stream.
        let events: Vec<Result<Bytes, reqwest::Error>> = vec![Ok(Bytes::from(
            "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"hi\"}}]}".to_owned(),
        ))];
        let mut sse = Box::pin(parse_sse(futures::stream::iter(events)));
        let mut items = Vec::new();
        while let Some(item) = sse.next().await {
            items.push(item);
        }
        assert_eq!(items.len(), 1, "exactly the error: {items:?}");
        let error = items[0].as_ref().expect_err("non-stream body errors");
        assert!(
            error.to_string().contains("non-stream"),
            "names the non-stream response: {error}"
        );
    }
}
