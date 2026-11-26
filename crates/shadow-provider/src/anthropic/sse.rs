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
        tool_use: std::collections::BTreeMap::new(),
        usage_emitted: false,
        saw_stream_data: false,
        terminated: false,
        stop_reason: None,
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
                    match parse_data(
                        &data,
                        &mut state.tool_use,
                        &mut state.usage_emitted,
                        &mut state.stop_reason,
                    ) {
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
                    // A stream that ends before `message_stop` (EOF right after
                    // a content_block_delta) must still flush any open tool
                    // blocks: dropping the accumulated tool call silently loses
                    // the invocation (contract 052, same policy as the shared
                    // chat-completions parser).
                    if !state.tool_use.is_empty() {
                        let signal = crate::tool_args::FlushedSignal::from_finish_reason(
                            state.stop_reason.as_deref(),
                        );
                        for (index, acc) in std::mem::take(&mut state.tool_use) {
                            match tool_call_chunk(acc, index, &signal) {
                                Ok(chunk) => state.pending.push_back(chunk),
                                Err(e) => {
                                    state.terminated = true;
                                    return Some((Err(e), state));
                                }
                            }
                        }
                        if let Some(chunk) = state.pending.pop_front() {
                            return Some((Ok(chunk), state));
                        }
                    }
                    // Terminal usage guard (contract 093): a stream that
                    // delivered content but never a usage frame must not end
                    // as a silent success — the cache-diagnostics window would
                    // miss a turn (contract 052/020). Same family as the
                    // shared chat-completions parser's `require_usage`.
                    if !state.usage_emitted {
                        state.terminated = true;
                        return Some((Err(ProviderError::MissingUsage), state));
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
    /// Tool-use fragments by content-block index, flushed on
    /// `content_block_stop` (mirrors the OpenAI adapter's accumulator).
    tool_use: std::collections::BTreeMap<usize, ToolUseAccumulator>,
    /// Whether a Usage chunk was already emitted for this stream: the core
    /// loop records one `TurnUsage` per Usage chunk, so at most one may be
    /// emitted per turn (the `message_start` frame is authoritative; a full
    /// usage restatement in `message_delta` must not double-count).
    usage_emitted: bool,
    saw_stream_data: bool,
    terminated: bool,
    /// The last `stop_reason` the stream reported (`message_delta.delta`), if
    /// any. Anthropic's spelling of the chat-completions `finish_reason`; it
    /// separates a CUT (`max_tokens`) from the model's own malformed tool
    /// arguments (`tool_use`), which decides retryability (see
    /// [`crate::tool_args`]).
    stop_reason: Option<String>,
}

/// Minimal Anthropic streaming event shape.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum AnthropicEvent {
    /// `message_start.message.usage` is the authoritative input-side frame:
    /// it carries `input_tokens` / `cache_read_input_tokens` /
    /// `cache_creation_input_tokens` (the terminal `message_delta` usage only
    /// carries `output_tokens` on standard streams — see `parse_data`).
    #[serde(rename = "message_start")]
    MessageStart { message: Option<MessageBody> },
    #[serde(rename = "content_block_start")]
    ContentBlockStart {
        index: usize,
        content_block: Option<ContentBlock>,
    },
    #[serde(rename = "content_block_delta")]
    ContentBlockDelta { index: usize, delta: AnthropicDelta },
    #[serde(rename = "content_block_stop")]
    ContentBlockStop { index: usize },
    #[serde(rename = "message_delta")]
    MessageDelta {
        #[serde(default)]
        delta: Option<AnthropicDeltaStop>,
        usage: Option<AnthropicUsage>,
    },
    #[serde(rename = "message_stop")]
    MessageStop,
    #[serde(rename = "ping")]
    Ping,
    #[serde(untagged)]
    Unknown(Value),
}

/// The nested `message` object of a `message_start` event; only its `usage`
/// matters to the provider stream.
#[derive(Debug, Default, Deserialize)]
struct MessageBody {
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

/// A `content_block_start` block header. Only `tool_use` blocks carry state;
/// text blocks stream through `content_block_delta` alone.
#[derive(Debug, Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

/// One `content_block_delta` payload: a text delta, a thinking delta
/// (`thinking_delta.thinking`, passthrough as Text — contract 093), or a
/// partial JSON-string of tool-call arguments (`input_json_delta.partial_json`).
#[derive(Debug, Default, Deserialize)]
struct AnthropicDelta {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    partial_json: Option<String>,
}

/// The `delta` object of a `message_delta` event: only `stop_reason` matters
/// to the provider stream's truncation verdict.
#[derive(Debug, Default, Deserialize)]
struct AnthropicDeltaStop {
    #[serde(default)]
    stop_reason: Option<String>,
}

/// Accumulates one tool-use block's fragments between `content_block_start`
/// and `content_block_stop` (same shape as the OpenAI adapter's accumulator).
#[derive(Debug, Default)]
struct ToolUseAccumulator {
    id: String,
    name: String,
    arguments: String,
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
    #[serde(default, rename = "output_tokens")]
    output: u64,
}

impl AnthropicUsage {
    /// Whether any input-side field is populated. Standard streams carry only
    /// `output_tokens` in `message_delta`; server-tool streams restate the
    /// full usage object there.
    fn has_input_fields(&self) -> bool {
        self.input > 0 || self.cache_read > 0 || self.cache_creation > 0
    }
}

/// Parses one SSE `data:` payload into provider chunks. `tool_use` carries
/// the cross-event tool-call accumulators (keyed by content-block index);
/// `usage_emitted` enforces the one-Usage-chunk-per-stream invariant.
fn parse_data(
    data: &str,
    tool_use: &mut std::collections::BTreeMap<usize, ToolUseAccumulator>,
    usage_emitted: &mut bool,
    stop_reason: &mut Option<String>,
) -> Result<Vec<ProviderChunk>, ProviderError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = match serde_json::from_str(data) {
        Ok(value) => value,
        // A non-JSON `data:` payload is a broken stream and must surface as a
        // BadFrame — never silently swallowed into an empty success (contract
        // 045/052, same policy as the shared chat-completions parser).
        Err(e) => {
            return Err(ProviderError::BadFrame(format!(
                "non-JSON Anthropic SSE data payload: {e}; frame: {}",
                data.chars().take(120).collect::<String>()
            )));
        }
    };
    // Sole error entry (review 2026-09-25 PR-8): both the well-formed
    // `{"type":"error","error":{...}}` frame and the bare malformed
    // `{"type":"error"}` shape surface as an Upstream error here — the
    // former `ErrorEvent` variant was unreachable for well-formed input and
    // is gone, so there is exactly one error path.
    // PN-6 (batch 4c2): a null `error` field is an explicit no-error, not
    // a failure — the value must BE an error object.
    let is_error_frame = value.get("error").is_some_and(|error| !error.is_null())
        || value.get("type").and_then(Value::as_str) == Some("error");
    if is_error_frame {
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
            // The input-side usage is authoritative here: on standard streams
            // the terminal `message_delta` usage only carries output tokens.
            if let Some(usage) = message.and_then(|body| body.usage)
                && usage.has_input_fields()
            {
                out.push(usage_chunk(&usage));
                *usage_emitted = true;
            }
        }
        AnthropicEvent::ContentBlockStart {
            index,
            content_block,
        } => {
            if let Some(block) = content_block
                && block.kind == "tool_use"
            {
                tool_use.entry(index).or_default().id = block.id.unwrap_or_default();
                tool_use.entry(index).or_default().name = block.name.unwrap_or_default();
            }
        }
        AnthropicEvent::ContentBlockDelta { index, delta } => {
            if let Some(text) = delta.text
                && !text.is_empty()
            {
                out.push(ProviderChunk::Text { text });
            }
            if let Some(thinking) = delta.thinking
                && !thinking.is_empty()
            {
                // Thinking content rides the Text channel in arrival order
                // (contract 093): the core has no first-class thinking
                // concept, and text passthrough is the minimal correct face.
                // `signature_delta` is intentionally ignored — signatures are
                // not user-visible content.
                out.push(ProviderChunk::Text { text: thinking });
            }
            if let Some(partial) = delta.partial_json {
                // Only accumulate fragments for blocks whose
                // `content_block_start` declared a tool use; a delta without
                // a start carries no tool identity to flush later.
                if let Some(acc) = tool_use.get_mut(&index) {
                    acc.arguments.push_str(&partial);
                }
            }
        }
        AnthropicEvent::ContentBlockStop { index } => {
            if let Some(acc) = tool_use.remove(&index) {
                // A block that closed normally is complete by construction, so
                // malformed arguments here are the model's own output.
                out.push(tool_call_chunk(
                    acc,
                    index,
                    &complete_signal(stop_reason.as_deref()),
                )?);
            }
        }
        AnthropicEvent::MessageDelta { delta, usage } => {
            // Record the termination signal first: a later `message_stop` flush
            // needs it to tell a cut (`max_tokens`) from a completed tool block.
            if let Some(stop) = delta.and_then(|d| d.stop_reason) {
                *stop_reason = Some(stop);
            }
            // Server-tool streams restate the full usage (including the
            // input-side cache fields) here. The restatement only becomes a
            // chunk when no earlier frame carried the input side — the core
            // loop records one TurnUsage per Usage chunk, so a second chunk
            // would double-count the turn.
            if let Some(usage) = usage
                && usage.has_input_fields()
                && !*usage_emitted
            {
                out.push(usage_chunk(&usage));
                *usage_emitted = true;
            }
        }
        // `message_stop` flushes any tool blocks still open when a stream is
        // truncated before their `content_block_stop`.
        AnthropicEvent::MessageStop => {
            let signal =
                crate::tool_args::FlushedSignal::from_finish_reason(stop_reason.as_deref());
            for (index, acc) in std::mem::take(tool_use) {
                out.push(tool_call_chunk(acc, index, &signal)?);
            }
        }
        // `ping` is a keep-alive and carries nothing the provider stream needs;
        // it must NOT flush open tool accumulators — a ping arriving in the
        // middle of a tool block would otherwise truncate the call (contract
        // 052).
        AnthropicEvent::Ping => {}
        AnthropicEvent::Unknown(raw) => {
            // Unknown event types (e.g. future block kinds) are dropped with
            // a breadcrumb instead of silently, so a degraded stream is
            // diagnosable.
            tracing::debug!(event = %raw, "dropping unknown Anthropic SSE event");
        }
    }
    Ok(out)
}

/// Converts one accumulated tool-use block into a tool-call chunk.
///
/// Empty accumulated arguments mean the server sent no argument fragments
/// (a no-argument call) and dispatch as JSON null. Non-empty arguments that
/// fail to parse mean the stream was truncated mid-JSON; that surfaces as a
/// bad-frame error instead of a null-arguments invocation (same policy as
/// the OpenAI adapter).
///
/// A block whose frames NEVER carried a `name` is a
/// [`ProviderError::BadFrame`] for the same reason the OpenAI adapter rejects
/// one: a nameless call cannot be dispatched, so emitting it moves the wire
/// defect onto the model's plate (see `chat_completions_sse::flush_tool_fragments`).
fn tool_call_chunk(
    acc: ToolUseAccumulator,
    index: usize,
    signal: &crate::tool_args::FlushedSignal,
) -> Result<ProviderChunk, ProviderError> {
    if acc.name.is_empty() {
        return Err(ProviderError::BadFrame(format!(
            "tool_use block (index {index}, id {}) carried no name; \
             the stream cannot produce a dispatchable call",
            if acc.id.is_empty() {
                "<none>"
            } else {
                acc.id.as_str()
            }
        )));
    }
    let args: Value = if acc.arguments.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&acc.arguments)
            .map_err(|e| crate::tool_args::verdict(&acc.name, signal, &e.to_string()))?
    };
    let call_id = if acc.id.is_empty() {
        format!("call_{index}")
    } else {
        acc.id
    };
    Ok(ProviderChunk::ToolCall {
        call_id,
        tool_name: acc.name,
        arguments: args,
    })
}

/// The termination signal for a block that closed via `content_block_stop`.
///
/// A closed block is COMPLETE by construction: Anthropic's observed truncation
/// shape does not emit `content_block_stop` at all for a `max_tokens` cut
/// (the stream goes `message_delta` -> `message_stop`, which the other flush
/// arms cover), so reaching this arm with no reason means the model really did
/// emit the block and its arguments really are bad -> `Completed` (BadFrame).
///
/// The exception a stream could legitimately produce: `stop_reason` already
/// known (a server that reports the cut before closing the block). Then the
/// known reason wins, keeping a `max_tokens` cut retryable instead of blaming
/// the model for output the wire cut.
fn complete_signal(known: Option<&str>) -> crate::tool_args::FlushedSignal {
    match known {
        Some(reason) => crate::tool_args::FlushedSignal::from_finish_reason(Some(reason)),
        None => crate::tool_args::FlushedSignal::completed_block(),
    }
}

/// Maps Anthropic usage to the provider chunk's hit/miss fields.
fn usage_chunk(usage: &AnthropicUsage) -> ProviderChunk {
    ProviderChunk::Usage {
        prompt_cache_hit_tokens: usage.cache_read,
        prompt_cache_miss_tokens: usage.cache_creation.saturating_add(usage.input),
        completion_tokens: usage.output,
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

    /// A tool block cut by `max_tokens` is the RETRYABLE truncation.
    #[tokio::test]
    async fn test_anthropic_truncated_tool_arguments_is_retryable() {
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"report_findings"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"findings\":["}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":89}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        let error = chunks
            .iter()
            .find_map(|chunk| chunk.as_ref().err())
            .expect("a cut tool block surfaces");
        assert!(
            matches!(
                error,
                crate::error::ProviderError::TruncatedToolArguments {
                    finish_reason,
                    ..
                } if finish_reason == "max_tokens"
            ),
            "the Anthropic cut keeps its own spelling, got {error:?}"
        );
        assert!(crate::backoff::is_retryable(error));
    }

    /// A normally-closed tool block with bad JSON is the model's own output:
    /// permanent, never retried.
    #[tokio::test]
    async fn test_anthropic_malformed_tool_arguments_block_stop_is_bad_frame() {
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"report_findings"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{not json"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        let error = chunks
            .iter()
            .find_map(|chunk| chunk.as_ref().err())
            .expect("malformed arguments surface");
        assert!(
            matches!(error, crate::error::ProviderError::BadFrame(_)),
            "a completed-but-malformed block is BadFrame, got {error:?}"
        );
        assert!(!crate::backoff::is_retryable(error));
    }

    /// A `tool_use` block whose `content_block_start` carries no `name` is a
    /// bad frame: a nameless call cannot be dispatched, so emitting it moves
    /// a wire defect onto the model (the 2026-11-15 gateway shape, same
    /// policy as the shared OpenAI adapter's `flush_tool_fragments`).
    #[tokio::test]
    async fn test_anthropic_nameless_tool_block_is_bad_frame() {
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.rs\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        let error = chunks
            .iter()
            .find_map(|chunk| chunk.as_ref().err())
            .expect("a nameless tool block surfaces");
        assert!(
            matches!(error, crate::error::ProviderError::BadFrame(_)),
            "a nameless block is BadFrame, got {error:?}"
        );
        assert!(
            !chunks
                .iter()
                .filter_map(|chunk| chunk.as_ref().ok())
                .any(|chunk| matches!(chunk, ProviderChunk::ToolCall { .. })),
            "no dispatchable call is emitted: {chunks:?}"
        );
    }

    #[test]
    fn test_anthropic_usage_mapping_93() {
        test_anthropic_usage_mapping();
    }

    #[tokio::test]
    async fn test_anthropic_usage_mapping() {
        // A realistic standard stream (per the official streaming docs): the
        // input/cache fields live in message_start.message.usage; the terminal
        // message_delta usage only carries output_tokens. Exactly one Usage
        // chunk is emitted from the input-side frame (the core loop records
        // one TurnUsage per Usage chunk).
        let payloads = [
            r#"{"type":"message_start","message":{"id":"msg_1","role":"assistant","usage":{"input_tokens":100,"cache_read_input_tokens":900,"cache_creation_input_tokens":50,"output_tokens":1}}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let usage: Vec<_> = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    ..
                } => Some((*prompt_cache_hit_tokens, *prompt_cache_miss_tokens)),
                _ => None,
            })
            .collect();
        assert_eq!(usage.len(), 1, "exactly one usage chunk per turn");
        assert_eq!(usage[0], (900, 150), "hit=cache_read, miss=creation+input");
        assert!(
            chunks
                .iter()
                .any(|chunk| matches!(chunk, ProviderChunk::Text { text } if text == "hi"))
        );
    }

    #[tokio::test]
    async fn test_server_tool_message_delta_full_usage_not_duplicated() {
        // Server-tool streams restate the full usage in message_delta; the
        // restatement must not produce a second Usage chunk.
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":2679,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":10682,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":510}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let usage: Vec<_> = chunks
            .iter()
            .filter(|chunk| matches!(chunk, ProviderChunk::Usage { .. }))
            .collect();
        assert_eq!(usage.len(), 1, "message_start usage only, no duplicate");
    }

    #[tokio::test]
    async fn test_tool_use_blocks_emit_tool_call_chunks() {
        // content_block_start(tool_use) + input_json_delta fragments +
        // content_block_stop flush one ToolCall chunk with parsed arguments.
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"read"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"a.rs\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":89}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let tool_calls: Vec<_> = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                ProviderChunk::ToolCall {
                    call_id,
                    tool_name,
                    arguments,
                } => Some((call_id.clone(), tool_name.clone(), arguments.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(tool_calls.len(), 1, "one tool call flushed at block stop");
        assert_eq!(tool_calls[0].0, "toolu_1");
        assert_eq!(tool_calls[0].1, "read");
        assert_eq!(
            tool_calls[0].2,
            serde_json::json!({ "path": "a.rs" }),
            "fragmented JSON arguments reassembled"
        );
    }

    #[tokio::test]
    async fn test_truncated_tool_arguments_surface_as_error() {
        // Arguments truncated mid-JSON must surface as a bad-frame error
        // instead of dispatching a malformed call (same policy as OpenAI).
        let payloads = [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_2","name":"edit"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
        ];
        let result: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        assert!(
            result
                .iter()
                .any(|chunk| matches!(chunk, Err(crate::error::ProviderError::BadFrame(_)))),
            "truncated arguments surface as BadFrame, got {result:?}"
        );
    }

    #[tokio::test]
    async fn test_unknown_event_dropped_without_error() {
        // A future event type falls through to the untagged Unknown variant
        // and is dropped (with a debug log) instead of failing the stream.
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"some_future_event","payload":{"x":1}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        assert!(
            chunks
                .iter()
                .any(|chunk| matches!(chunk, ProviderChunk::Text { text } if text == "ok"))
        );
    }

    #[tokio::test]
    async fn test_truncated_stream_flushes_open_tool_blocks_at_message_stop() {
        // A stream cut before content_block_stop still flushes the
        // accumulated tool call at message_stop instead of silently dropping
        // it (truncated arguments surface as BadFrame per tool_call_chunk).
        let payloads = [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_3","name":"bash"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"cmd\":\"ls\"}"}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let result: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        assert!(
            result.iter().any(|chunk| matches!(
                chunk,
                Ok(ProviderChunk::ToolCall {
                    tool_name,
                    arguments,
                    ..
                }) if tool_name == "bash" && *arguments == serde_json::json!({"cmd": "ls"})
            )),
            "open tool block flushed at message_stop, got {result:?}"
        );
    }

    #[tokio::test]
    async fn test_delta_without_start_is_dropped() {
        // An input_json_delta for an index with no preceding tool_use
        // content_block_start must not create a nameless accumulator; the
        // fragment is dropped instead of flushing a zombie tool call.
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.rs\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        assert!(
            !chunks
                .iter()
                .any(|chunk| matches!(chunk, ProviderChunk::ToolCall { .. })),
            "no zombie tool call from delta-without-start, got {chunks:?}"
        );
    }

    #[tokio::test]
    async fn test_interleaved_tool_blocks_accumulate_independently() {
        // Interleaved blocks (start 0, start 1, delta 0, delta 1, stop 0,
        // stop 1) accumulate per index and flush with their own arguments.
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_a","name":"read"}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_b","name":"edit"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"b.rs\",\""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"a.rs\"}"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"old\":\"x\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"content_block_stop","index":1}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let calls: Vec<_> = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                ProviderChunk::ToolCall {
                    call_id, arguments, ..
                } => Some((call_id.clone(), arguments.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls.len(),
            2,
            "both interleaved calls flush, got {calls:?}"
        );
        assert!(calls.contains(&("toolu_a".to_owned(), serde_json::json!({"path": "a.rs"}))));
        assert!(calls.contains(&(
            "toolu_b".to_owned(),
            serde_json::json!({"path": "b.rs", "old": "x"})
        )));
    }

    #[test]
    fn test_anthropic_ping_keeps_tool_accumulator_93() {
        test_anthropic_ping_keeps_tool_accumulator();
    }

    #[tokio::test]
    async fn test_anthropic_ping_keeps_tool_accumulator() {
        // A keep-alive ping arriving mid-tool-block must NOT flush the open
        // accumulator: the call completes with its full arguments (contract
        // 052). Splitting `ping` away from `message_stop` is what preserves it.
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_p","name":"read"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            r#"{"type":"ping"}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"a.rs\"}"}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let calls: Vec<_> = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                ProviderChunk::ToolCall {
                    tool_name,
                    arguments,
                    ..
                } => Some((tool_name.clone(), arguments.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 1, "ping does not truncate the tool block");
        assert_eq!(
            calls[0],
            ("read".to_owned(), serde_json::json!({"path": "a.rs"})),
            "fragments after the ping still join the same call"
        );
    }

    #[tokio::test]
    async fn test_anthropic_eof_flushes_pending_tool_use() {
        // EOF after a content_block_delta but before content_block_stop /
        // message_stop still flushes the accumulated tool call instead of
        // silently dropping it (contract 052).
        let payloads = [
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_e","name":"bash"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"cmd\":\"ls\"}"}}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                Ok(ProviderChunk::ToolCall {
                    tool_name,
                    arguments,
                    ..
                }) if tool_name == "bash" && *arguments == serde_json::json!({"cmd": "ls"})
            )),
            "EOF flushes the open tool block, got {chunks:?}"
        );
    }

    #[tokio::test]
    async fn test_anthropic_bad_json_frame_errors() {
        // A truncated non-JSON `data:` payload surfaces as BadFrame, not a
        // silent empty success (contract 052).
        let payloads =
            [r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"x"}"#];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        assert!(
            chunks
                .iter()
                .any(|c| matches!(c, Err(crate::error::ProviderError::BadFrame(_)))),
            "bad JSON frame surfaces as BadFrame, got {chunks:?}"
        );
    }

    #[tokio::test]
    async fn test_anthropic_missing_usage_guard() {
        // A stream that delivered content but whose message_start carried no
        // usage must end with MissingUsage instead of a silent success — the
        // cache-diagnostics window would otherwise miss the turn (contract
        // 093, same family as the shared parser's require_usage).
        let payloads = [
            r#"{"type":"message_start","message":{}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        assert!(
            chunks
                .iter()
                .any(|chunk| matches!(chunk, Err(crate::error::ProviderError::MissingUsage))),
            "content without usage ends as MissingUsage, got {chunks:?}"
        );
    }

    #[tokio::test]
    async fn test_anthropic_empty_stream_badframe_first() {
        // A zero-data stream keeps the non-stream-response BadFrame error
        // first; MissingUsage never fires for it (contract 093).
        let payloads: [&str; 0] = [];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads)).collect().await;
        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                Err(crate::error::ProviderError::BadFrame(msg)) if msg.contains("without any SSE data")
            )),
            "empty stream is BadFrame, got {chunks:?}"
        );
        assert!(
            !chunks
                .iter()
                .any(|chunk| matches!(chunk, Err(crate::error::ProviderError::MissingUsage))),
            "MissingUsage must not preempt the empty-stream BadFrame"
        );
    }

    #[tokio::test]
    async fn test_anthropic_thinking_delta_text_passthrough() {
        // Thinking increments ride the Text channel in arrival order, and
        // the text deltas around them still flow (contract 093 shape per the
        // official thinking stream: thinking block, then a text block).
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"let me "}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"think"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqMC..."}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"text"}}"#,
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"answer"}}"#,
            r#"{"type":"content_block_stop","index":1}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        let text: String = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                ProviderChunk::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            text, "let me thinkanswer",
            "thinking deltas pass through in arrival order"
        );
    }

    #[tokio::test]
    async fn test_anthropic_signature_delta_silent() {
        // A signature-only stream produces no Text chunk for the signature
        // and ends normally (contract 093: signatures are not user-visible).
        let payloads = [
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":1}}}"#,
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqMC..."}}"#,
            r#"{"type":"content_block_stop","index":0}"#,
            r#"{"type":"message_stop"}"#,
        ];
        let chunks: Vec<_> = parse_sse(stream_from(&payloads))
            .map(Result::unwrap)
            .collect()
            .await;
        assert!(
            !chunks.iter().any(
                |chunk| matches!(chunk, ProviderChunk::Text { text } if text.contains("EqMC"))
            ),
            "signature produces no chunk, got {chunks:?}"
        );
    }

    #[tokio::test]
    async fn test_parsers_bad_frame_behavior_consistent() {
        // The shared chat-completions parser and the Anthropic parser agree
        // that a non-JSON `data:` frame is a BadFrame — neither silently
        // swallows it (contract 052).
        let shared_events: Vec<Result<Bytes, reqwest::Error>> =
            vec![Ok(Bytes::from("data: not-json\n\n".to_owned()))];
        let mut shared = Box::pin(crate::chat_completions_sse::parse_sse(
            futures::stream::iter(shared_events),
            crate::chat_completions_sse::openai_usage,
            true,
        ));
        let shared_err = shared
            .next()
            .await
            .expect("shared parser yields")
            .expect_err("shared parser bad frame");
        let anthropic: Vec<_> = parse_sse(stream_from(&["not-json"])).collect().await;
        let anthropic_err = anthropic[0]
            .as_ref()
            .expect_err("anthropic parser bad frame");
        assert!(
            matches!(shared_err, crate::error::ProviderError::BadFrame(_)),
            "shared parser: {shared_err}"
        );
        assert!(
            matches!(anthropic_err, crate::error::ProviderError::BadFrame(_)),
            "anthropic parser: {anthropic_err}"
        );
    }

    #[tokio::test]
    async fn test_null_error_field_is_not_an_error() {
        // Batch 4c2 (third-party review PN-6): a null `error` field is an
        // explicit no-error — the anthropic face shares the "key present is
        // not error present" rule with the chat-completions face.
        let chunks: Vec<_> = parse_sse(stream_from(&[
            r#"{"type":"content_block_delta","error":null,"delta":{"type":"text_delta","text":"hi"}}"#,
            r#"{"type":"message_start","message":{"usage":{"input_tokens":100,"cache_read_input_tokens":900,"cache_creation_input_tokens":50,"output_tokens":1}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}"#,
        ]))
        .collect()
        .await;
        assert!(
            chunks.iter().all(Result::is_ok),
            "the null error field is a no-error: {chunks:?}"
        );
    }

    #[tokio::test]
    async fn test_error_frame_surfaces_upstream() {
        // Both error shapes — the well-formed payload and the bare malformed
        // `type:"error"` — surface as Upstream through the single early-exit
        // entry (review 2026-09-25 PR-8); no dead event variant remains.
        let chunks: Vec<_> = parse_sse(stream_from(&[
            r#"{"type":"error","error":{"type":"overloaded_error","message":"overloaded"}}"#,
        ]))
        .collect()
        .await;
        assert!(
            chunks.iter().any(|chunk| matches!(
                chunk,
                Err(crate::error::ProviderError::Upstream { status: 200, message })
                    if message.contains("overloaded")
            )),
            "the well-formed error frame surfaces as Upstream: {chunks:?}"
        );
        let bare: Vec<_> = parse_sse(stream_from(&[r#"{"type":"error"}"#]))
            .collect()
            .await;
        assert!(
            bare.iter().any(|chunk| matches!(
                chunk,
                Err(crate::error::ProviderError::Upstream { status: 200, .. })
            )),
            "the bare malformed error frame still surfaces as Upstream: {bare:?}"
        );
    }
}
