//! Server-Sent-Events parsing for the Anthropic Messages streaming endpoint
//! (contract 028).
//!
//! Consumes `data:` payloads from `/v1/messages` and emits
//! [`crate::provider::ProviderChunk`] values. Wire framing (event boundaries,
//! multi-line `data:` reassembly, UTF-8 strictness, buffer cap) lives in
//! [`crate::sse_frame`], shared with the other adapters.
//!
//! Usage mapping: `cache_read_input_tokens` are cache hits and
//! `cache_creation_input_tokens` are misses (the capability model's
//! `usage_field_mapping` declares the same fields).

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
                return Some((Ok(chunk), state));
            }
            match sse_frame::read_event(&mut state.bytes, &mut state.buffer).await {
                Ok(Some(data)) => {
                    if !data.is_empty() {
                        state.saw_stream_data = true;
                    }
                    match parse_data(&data) {
                        Ok(chunks) => {
                            for chunk in chunks {
                                state.pending.push_back(chunk);
                            }
                        }
                        Err(e) => {
                            state.terminated = true;
                            return Some((Err(e), state));
                        }
                    }
                }
                Ok(None) => {
                    if !state.saw_stream_data {
                        state.terminated = true;
                        return Some((
                            Err(ProviderError::BadFrame(
                                "stream ended without any SSE data payload".to_owned(),
                            )),
                            state,
                        ));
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
    pending: std::collections::VecDeque<ProviderChunk>,
    saw_stream_data: bool,
    terminated: bool,
}

/// Minimal Anthropic streaming event shape.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum AnthropicEvent {
    #[serde(rename = "message_start")]
    MessageStart { message: Option<AnthropicMessage> },
    #[serde(rename = "content_block_delta")]
    ContentBlockDelta { delta: AnthropicDelta },
    #[serde(rename = "message_delta")]
    MessageDelta { usage: Option<AnthropicUsage> },
    #[serde(rename = "message_stop")]
    MessageStop,
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "error")]
    ErrorEvent { error: Option<Value> },
    #[serde(untagged)]
    Unknown,
}

#[derive(Debug, Deserialize)]
struct AnthropicMessage {
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

#[derive(Debug, Default, Deserialize)]
struct AnthropicDelta {
    #[serde(default)]
    text: Option<String>,
}

/// Anthropic usage: `cache_read` is the cache-hit count; `cache_creation`
/// plus the uncached `input` are misses.
#[derive(Debug, Default, Deserialize)]
struct AnthropicUsage {
    #[serde(default, rename = "input_tokens")]
    input: u64,
    #[serde(default, rename = "cache_read_input_tokens")]
    cache_read: u64,
    #[serde(default, rename = "cache_creation_input_tokens")]
    cache_creation: u64,
}

/// Parses one SSE `data:` payload into provider chunks.
fn parse_data(data: &str) -> Result<Vec<ProviderChunk>, ProviderError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = match serde_json::from_str(data) {
        Ok(value) => value,
        // Comment / keepalive lines from proxies are skipped.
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
    let event: AnthropicEvent = serde_json::from_value(value)
        .map_err(|e| ProviderError::BadFrame(format!("malformed Anthropic event: {e}")))?;
    let mut out = Vec::new();
    match event {
        AnthropicEvent::MessageStart { message } => {
            if let Some(usage) = message.and_then(|message| message.usage) {
                out.push(usage_chunk(&usage));
            }
        }
        AnthropicEvent::ContentBlockDelta { delta } => {
            if let Some(text) = delta.text
                && !text.is_empty()
            {
                out.push(ProviderChunk::Text { text });
            }
        }
        AnthropicEvent::MessageDelta { usage } => {
            if let Some(usage) = usage {
                out.push(usage_chunk(&usage));
            }
        }

        AnthropicEvent::MessageStop | AnthropicEvent::Ping | AnthropicEvent::Unknown => {}
        AnthropicEvent::ErrorEvent { error } => {
            return Err(ProviderError::Upstream {
                status: 200,
                message: error.map_or_else(
                    || "upstream reported an error event".to_owned(),
                    |value| value.to_string(),
                ),
            });
        }
    }
    Ok(out)
}

/// Maps Anthropic usage to the provider chunk's hit/miss fields.
fn usage_chunk(usage: &AnthropicUsage) -> ProviderChunk {
    ProviderChunk::Usage {
        prompt_cache_hit_tokens: usage.cache_read,
        prompt_cache_miss_tokens: usage.cache_creation.saturating_add(usage.input),
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use futures::StreamExt;

    use super::parse_sse;
    use crate::provider::ProviderChunk;

    fn stream_from(
        payloads: &[&str],
    ) -> futures::stream::Iter<std::vec::IntoIter<Result<Bytes, reqwest::Error>>> {
        let chunks = payloads
            .iter()
            .map(|p| Ok(Bytes::from(format!("data: {p}\n\n").to_owned())))
            .collect::<Vec<_>>();
        futures::stream::iter(chunks)
    }

    #[tokio::test]
    async fn test_anthropic_usage_mapping() {
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":100,"cache_read_input_tokens":900,"cache_creation_input_tokens":50}}}"#,
            r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"hi"}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let usage = chunks
            .iter()
            .find_map(|chunk| match chunk {
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                } => Some((*prompt_cache_hit_tokens, *prompt_cache_miss_tokens)),
                _ => None,
            })
            .expect("usage chunk present");
        assert_eq!(usage, (900, 150));
        assert!(
            chunks
                .iter()
                .any(|chunk| matches!(chunk, ProviderChunk::Text { text } if text == "hi"))
        );
    }
}
