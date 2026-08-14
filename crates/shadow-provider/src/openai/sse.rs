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

fn parse_data(
    data: &str,
    tool_fragments: &mut std::collections::BTreeMap<usize, ToolCallAccumulator>,
) -> Vec<ParsedChunk> {
    if data.is_empty() {
        return Vec::new();
    }
    if data == "[DONE]" {
        return vec![ParsedChunk::Done];
    }
    let chunk: SseChunk = match serde_json::from_str(data) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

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
            for (index, acc) in std::mem::take(tool_fragments) {
                let args: Value = match serde_json::from_str(&acc.arguments) {
                    Ok(v) => v,
                    Err(_) => Value::Null,
                };
                out.push(ParsedChunk::Emit(ProviderChunk::ToolCall {
                    call_id: acc.id.unwrap_or_else(|| format!("call_{index}")),
                    tool_name: acc.name,
                    arguments: args,
                }));
            }
        }
    }
    out
}
