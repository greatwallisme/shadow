//! Shared Chat-Completions SSE parser (contract 045).
//!
//! One implementation serves the DeepSeek and OpenAI-compatible
//! `/chat/completions` streaming endpoints. The two adapters differ only in
//! how they map the vendor's `usage` object to cache hit/miss counts; every
//! other behavior is single-sourced here so a fix (bad-frame errors,
//! non-stream-response guard, terminate-after-error) cannot be applied to one
//! copy and missed on the other.
//!
//! Wire framing (event boundaries, multi-line `data:` reassembly, UTF-8
//! strictness, buffer cap) lives in [`crate::sse_frame`].

use std::collections::{BTreeMap, VecDeque};

use serde::Deserialize;
use serde_json::Value;

use crate::error::ProviderError;
use crate::provider::ProviderChunk;
use crate::sse_frame;

/// Maps a vendor `usage` object's JSON value to `(cache_hit, cache_miss)`.
pub type UsageMapper = fn(&Value) -> (u64, u64, u64);

/// A stream of SSE data payloads converted into provider chunks.
///
/// `usage` maps each chunk's `usage` object to cache hit/miss counts, so the
/// DeepSeek (`prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`) and
/// OpenAI (`prompt_tokens_details.cached_tokens`) adapters share this single
/// implementation (contract 045).
pub fn parse_sse<S>(
    bytes: S,
    usage: UsageMapper,
    require_usage: bool,
) -> impl futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + Unpin + 'static,
{
    let state = SseState {
        bytes,
        buffer: Vec::new(),
        tool_fragments: BTreeMap::new(),
        pending: VecDeque::new(),
        saw_stream_data: false,
        usage_emitted: false,
        terminated: false,
        usage,
        require_usage,
        finish_reason: None,
    };
    futures::stream::unfold(state, |mut state| async move {
        loop {
            if state.terminated {
                return None;
            }
            if let Some(chunk) = state.pending.pop_front() {
                return match chunk {
                    ParsedChunk::Emit(provider_chunk) => Some((Ok(provider_chunk), state)),
                    ParsedChunk::Usage(hit, miss, completion) => Some((
                        Ok(ProviderChunk::Usage {
                            prompt_cache_hit_tokens: hit,
                            prompt_cache_miss_tokens: miss,
                            completion_tokens: completion,
                        }),
                        state,
                    )),
                    ParsedChunk::Done => {
                        // A stream the adapter said must report usage but never
                        // did is a silent cache-diagnostics gap: surface it
                        // instead of ending green (contract 052).
                        if state.require_usage && !state.usage_emitted {
                            state.terminated = true;
                            return Some((Err(ProviderError::MissingUsage), state));
                        }
                        None
                    }
                };
            }
            match sse_frame::read_event(&mut state.bytes, &mut state.buffer).await {
                Ok(Some(data)) => match parse_data(
                    &data,
                    &mut state.tool_fragments,
                    state.usage,
                    &mut state.usage_emitted,
                    &mut state.finish_reason,
                ) {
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
                    // `stream: true`): surface it instead of ending the stream
                    // with zero chunks and no error, which would silently lose
                    // the model reply.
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
                    let leftover = match flush_tool_fragments(
                        &mut state.tool_fragments,
                        &crate::tool_args::FlushedSignal::from_finish_reason(
                            state.finish_reason.as_deref(),
                        ),
                    ) {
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
                    if state.require_usage && !state.usage_emitted {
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
// The four flags are independent one-shot protocol states; grouping them into a
// bitset would obscure the per-flag semantics without reducing state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent one-shot stream flags (saw data / emitted usage / terminated / requires usage)"
)]
struct SseState<S> {
    bytes: S,
    buffer: Vec<u8>,
    tool_fragments: BTreeMap<usize, ToolCallAccumulator>,
    pending: VecDeque<ParsedChunk>,
    /// Whether any non-empty `data:` payload was seen, so an empty stream can
    /// be reported as a protocol error rather than a silent success.
    saw_stream_data: bool,
    /// Whether a Usage chunk was already emitted: mid-stream cached-token
    /// frames plus a final `include_usage` restatement must not double-count
    /// the turn (contract 052, same invariant as the Anthropic adapter).
    usage_emitted: bool,
    /// Set once a terminal error has been yielded; the stream must not be
    /// polled again afterwards (the underlying error state does not clear).
    terminated: bool,
    /// The adapter's usage-object mapper.
    usage: UsageMapper,
    /// Whether a stream that carries no usage frame is an error: adapters that
    /// request `include_usage` must not silently lose the cache-diagnostics
    /// turn (contract 052).
    require_usage: bool,
    /// The last `finish_reason` spelling the stream reported, if any.
    ///
    /// Carried so a flush at end-of-stream can tell a CUT (`length`, or none
    /// at all) from a COMPLETED-but-malformed tool call (`tool_calls`) — the
    /// distinction that decides whether the error is retryable (see
    /// [`crate::tool_args`]). Without it the two collapse into one permanent
    /// `BadFrame`, which is how a transport truncation used to be reported as
    /// an unretryable client defect.
    finish_reason: Option<String>,
}

/// A single SSE `data:` payload parse result.
#[derive(Debug)]
enum ParsedChunk {
    Emit(ProviderChunk),
    Usage(u64, u64, u64),
    Done,
}

/// Accumulates a tool-call delta across fragments.
#[derive(Debug, Default)]
struct ToolCallAccumulator {
    id: Option<String>,
    name: String,
    arguments: String,
}

/// Deserializes a field that a gateway may spell as JSON `null` into its
/// default instead of failing the whole frame.
///
/// `#[serde(default)]` alone only covers a MISSING key; an explicit null
/// still reaches the field's own `Deserialize` impl and kills the stream
/// ("invalid type: null, expected a sequence" — observed against gateway
/// backends that serialize empty sequences as null). This is the sequence
/// sibling of PN-6's `error: null` tolerance.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Minimal OpenAI-compatible streaming chunk shape.
///
/// `usage` stays as a raw [`Value`] so the adapter's usage mapper decides how
/// to read the vendor-specific cache fields.
#[derive(Debug, Deserialize)]
struct SseChunk {
    #[serde(default, deserialize_with = "null_as_default")]
    choices: Vec<SseChoice>,
    #[serde(default)]
    usage: Option<Value>,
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
    /// DeepSeek thinking-mode chain of thought (contract 136): captured as
    /// its own chunk, never merged into visible text — the core replays it
    /// on the assistant tool-call message.
    #[serde(default)]
    reasoning_content: Option<String>,
    /// The OpenAI-compatible deliberation spelling (contract 136 revision,
    /// 2026-10-19): some gateways serve thinking models under the
    /// `reasoning` key instead of `reasoning_content`. Both are the same
    /// wire fact — the chain of thought — so the parser accepts either
    /// spelling rather than losing the entire reasoning face on such an
    /// endpoint (the observed production shape: `reasoning` plus a
    /// `reasoning_details` mirror in every frame).
    #[serde(default)]
    reasoning: Option<String>,
    /// The structured mirror some gateways emit alongside `reasoning`
    /// (`[{"type":"reasoning.text","index":0,"text":"..."}]`). It carries the
    /// same text as its sibling, so it is read ONLY when neither of the two
    /// string fields is present — the fallback keeps one reasoning chunk per
    /// frame instead of double-counting the same deliberation.
    #[serde(default, deserialize_with = "null_as_default")]
    reasoning_details: Vec<SseReasoningDetail>,
    #[serde(default, deserialize_with = "null_as_default")]
    tool_calls: Vec<SseToolCallDelta>,
}

/// One entry of a gateway's `delta.reasoning_details` array.
#[derive(Debug, Default, Deserialize)]
struct SseReasoningDetail {
    #[serde(default)]
    text: Option<String>,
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

/// Parses one SSE `data:` payload into provider chunks.
///
/// # Errors
///
/// Returns an upstream error when the payload is an upstream error object
/// (e.g. `{"error": {...}}` delivered over an HTTP 200), and a [`ProviderError::BadFrame`]
/// when the payload is not valid JSON at all — a broken stream is surfaced,
/// never silently swallowed into an empty success (contract 037 / 045).
fn parse_data(
    data: &str,
    tool_fragments: &mut BTreeMap<usize, ToolCallAccumulator>,
    usage: UsageMapper,
    usage_emitted: &mut bool,
    finish_reason: &mut Option<String>,
) -> Result<Vec<ParsedChunk>, ProviderError> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if data == "[DONE]" {
        // Flush any tool-call fragments a server left without a finish_reason.
        // The recorded reason (if a chunk supplied one before `[DONE]`) is what
        // separates a cut from the model's own malformed output.
        let mut out = flush_tool_fragments(
            tool_fragments,
            &crate::tool_args::FlushedSignal::from_finish_reason(finish_reason.as_deref()),
        )?;
        out.push(ParsedChunk::Done);
        return Ok(out);
    }
    let value: Value = serde_json::from_str(data).map_err(|e| {
        ProviderError::BadFrame(format!(
            "unparseable data frame: {e}; frame: {}",
            data.chars().take(120).collect::<String>()
        ))
    })?;
    // PN-6 (batch 4c2): "key present" is not "error present" — a null
    // error field (an explicit no-error from a gateway that always emits
    // the key) turned every chunk into a fake upstream failure. The value
    // must BE an error object to count.
    let is_error = value.get("error").is_some_and(|error| !error.is_null());
    if is_error {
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
        // The excerpt mirrors the unparseable-JSON path above: a shape error
        // must name the offending frame so the field that broke the parse is
        // identifiable without a wire capture.
        message: format!(
            "malformed SSE chunk: {e}; frame: {}",
            data.chars().take(120).collect::<String>()
        ),
    })?;

    let mut out = Vec::new();
    if let Some(usage_value) = chunk.usage
        && !*usage_emitted
    {
        // At most one Usage chunk per stream: a mid-stream cached-token frame
        // plus a final `include_usage` restatement must not double-count the
        // turn (contract 052).
        let (hit, miss, completion) = usage(&usage_value);
        out.push(ParsedChunk::Usage(hit, miss, completion));
        *usage_emitted = true;
    }

    for choice in chunk.choices {
        // Read the chain of thought BEFORE the tool-call fragments move out of
        // the delta (the borrow checker enforces the single-pass read).
        let reasoning = reasoning_text_of(&choice.delta);
        // A delta may carry tool-call fragments AND text in the same frame;
        // both are processed — accumulating the tool call never drops the
        // text (contract 052).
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
        // Reasoning precedes content within a frame (thinking comes before
        // the answer), and all three delta kinds are processed — capturing
        // the chain of thought never drops text or tool calls (contract 136).
        // The wire spelling differs by endpoint (contract 136 revision):
        // `reasoning_content` on the vendor's native shape, `reasoning`
        // (often mirrored in `reasoning_details`) on OpenAI-compatible
        // gateways. Precedence is first-non-empty, so one frame yields ONE
        // reasoning chunk and the mirror never double-counts it.
        if let Some(reasoning) = reasoning
            && !reasoning.is_empty()
        {
            out.push(ParsedChunk::Emit(ProviderChunk::Reasoning {
                text: reasoning,
            }));
        }
        if let Some(text) = choice.delta.content
            && !text.is_empty()
        {
            out.push(ParsedChunk::Emit(ProviderChunk::Text { text }));
        }
        if let Some(reason) = choice.finish_reason {
            // Record before flushing: the verdict needs the reason, and a
            // later end-of-stream flush (no further chunk) must still see the
            // one an earlier chunk supplied.
            *finish_reason = Some(reason.clone());
            out.extend(flush_tool_fragments(
                tool_fragments,
                &crate::tool_args::FlushedSignal::from_finish_reason(Some(&reason)),
            )?);
        }
    }
    Ok(out)
}

/// The frame's chain-of-thought text under any of the wire spellings
/// (contract 136 revision, 2026-10-19): `reasoning_content` (the native
/// DeepSeek shape) wins, then `reasoning` (OpenAI-compatible gateways), then
/// the joined `reasoning_details[].text` mirror. Fewer than one non-empty
/// source means no reasoning chunk — an empty `reasoning` frame followed by
/// a populated one must not emit an empty delta.
fn reasoning_text_of(delta: &SseDelta) -> Option<String> {
    if let Some(text) = delta.reasoning_content.as_deref()
        && !text.is_empty()
    {
        return Some(text.to_owned());
    }
    if let Some(text) = delta.reasoning.as_deref()
        && !text.is_empty()
    {
        return Some(text.to_owned());
    }
    let joined: String = delta
        .reasoning_details
        .iter()
        .filter_map(|detail| detail.text.as_deref())
        .collect();
    (!joined.is_empty()).then_some(joined)
}

/// Converts accumulated tool-call fragments into emitted tool-call chunks.
///
/// Empty accumulated arguments mean the server sent no argument fragments
/// (a no-argument call) and dispatch as JSON null. Non-empty arguments that
/// fail to parse are classified through [`crate::tool_args::verdict`]: a
/// stream that COMPLETED (`finish_reason: "tool_calls"`) but carried bad JSON
/// is the model's own output ([`ProviderError::BadFrame`]); a stream cut by
/// `length` or with no finish reason at all had its output truncated mid-JSON
/// ([`ProviderError::TruncatedToolArguments`], retryable).
///
/// An accumulated call whose frames NEVER carried `function.name` is a
/// [`ProviderError::BadFrame`]: a nameless call cannot be dispatched, and
/// emitting it anyway turned the wire defect into a model-facing one. The
/// 2026-11-15 field report measured the cost: a gateway backend served 126
/// nameless calls, each answered `unknown tool: `, each replayed into the next
/// request as `"name": ""`, and the once-non-empty name left the model
/// convinced it had misspelled its own call — the tool channel stayed dead for
/// the rest of the session. The frame is malformed at the source; surfacing it
/// here is the only place that can still say so.
fn flush_tool_fragments(
    tool_fragments: &mut BTreeMap<usize, ToolCallAccumulator>,
    signal: &crate::tool_args::FlushedSignal,
) -> Result<Vec<ParsedChunk>, ProviderError> {
    std::mem::take(tool_fragments)
        .into_iter()
        .map(|(index, acc)| {
            if acc.name.is_empty() {
                return Err(ProviderError::BadFrame(format!(
                    "tool call fragment (index {index}, id {}) carried no function name; \
                     the stream cannot produce a dispatchable call",
                    acc.id.as_deref().unwrap_or("<none>")
                )));
            }
            let args: Value = if acc.arguments.is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&acc.arguments)
                    .map_err(|e| crate::tool_args::verdict(&acc.name, signal, &e.to_string()))?
            };
            Ok(ParsedChunk::Emit(ProviderChunk::ToolCall {
                call_id: acc.id.unwrap_or_else(|| format!("call_{index}")),
                tool_name: acc.name,
                arguments: args,
            }))
        })
        .collect()
}

/// Reads the completion (output) token count off a usage object.
fn completion_of(usage: &Value) -> u64 {
    usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

/// The DeepSeek usage mapper, three-tier priority (contract 150 second-round
/// revision):
/// 1. the vendor's own pair (`prompt_cache_hit_tokens` /
///    `prompt_cache_miss_tokens`) when BOTH are present (native shape; either
///    one absent falls through);
/// 2. the OpenAI shape's `prompt_tokens_details.cached_tokens` as hit with
///    `prompt_tokens - cached_tokens` as miss (gateway shape — e.g. Volcano
///    Ark serves a deepseek model behind an OpenAI-compatible usage object
///    that carries real cache hits this tier must surface);
/// 3. hit=0, miss=`prompt_tokens` total (minimal-compat shape), so the input
///    side never reads as a permanent zero.
#[must_use]
pub fn deepseek_usage(usage: &Value) -> (u64, u64, u64) {
    let native_hit = usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64);
    let native_miss = usage
        .get("prompt_cache_miss_tokens")
        .and_then(Value::as_u64);
    if let (Some(hit), Some(miss)) = (native_hit, native_miss) {
        return (hit, miss, completion_of(usage));
    }
    let cached = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .and_then(Value::as_u64);
    if let Some(hit) = cached {
        let total = usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return (hit, total.saturating_sub(hit), completion_of(usage));
    }
    let miss = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (0, miss, completion_of(usage))
}

/// The OpenAI usage mapper: hit = `prompt_tokens_details.cached_tokens`,
/// miss = `prompt_tokens` minus cached.
#[must_use]
pub fn openai_usage(usage: &Value) -> (u64, u64, u64) {
    let hit = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (hit, total.saturating_sub(hit), completion_of(usage))
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use futures::StreamExt;

    use super::{deepseek_usage, openai_usage, parse_sse};
    use crate::error::ProviderError;
    use crate::provider::ProviderChunk;

    /// Feeds complete SSE events (`data: <payload>\n\n`) into the parser and
    /// collects every produced chunk.
    async fn collect_sse(
        payloads: &[&str],
        usage: super::UsageMapper,
        require_usage: bool,
    ) -> Vec<Result<ProviderChunk, ProviderError>> {
        let events: Vec<Result<Bytes, reqwest::Error>> = payloads
            .iter()
            .map(|p| Ok(Bytes::from(format!("data: {p}\n\n"))))
            .collect();
        let mut sse = Box::pin(parse_sse(
            futures::stream::iter(events),
            usage,
            require_usage,
        ));
        let mut out = Vec::new();
        while let Some(item) = sse.next().await {
            out.push(item);
        }
        out
    }

    #[tokio::test]
    async fn test_null_error_field_is_not_an_error() {
        // Batch 4c2 (third-party review PN-6): "key present" is not "error
        // present" — a gateway that always emits the key with a null value
        // turned every chunk into a fake upstream failure.
        let out = collect_sse(
            &[r#"{"error":null,"choices":[{"delta":{"content":"hi"}}]}"#],
            super::openai_usage,
            false,
        )
        .await;
        assert_eq!(out.len(), 1);
        assert!(
            out[0].is_ok(),
            "the null error field is a no-error: {:?}",
            out[0]
        );
        // A REAL error object still fails the frame.
        let out = collect_sse(
            &[r#"{"error":{"message":"overloaded"}}"#],
            super::openai_usage,
            false,
        )
        .await;
        assert!(out[0].is_err(), "a real error object still errors");
    }

    #[tokio::test]
    async fn test_null_sequence_fields_are_not_fatal() {
        // Some backends in a gateway pool spell an empty sequence as JSON
        // null instead of omitting the field (`choices: null`,
        // `delta.tool_calls: null`, `delta.reasoning_details: null`). One
        // such frame killed whole turns in production with "invalid type:
        // null, expected a sequence"; the parser must read it as empty — the
        // same tolerance class as PN-6's `error: null`.
        let chunks = collect_sse(
            &[
                r#"{"choices":null}"#,
                r#"{"choices":[{"delta":{"content":"hi","tool_calls":null}}]}"#,
                r#"{"choices":[{"delta":{"reasoning":"thought","reasoning_details":null}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let texts: Vec<&str> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let reasoning: Vec<&str> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Reasoning { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            chunks.iter().all(Result::is_ok),
            "no null-sequence frame may fail the stream: {chunks:?}"
        );
        assert_eq!(texts, vec!["hi"]);
        assert_eq!(reasoning, vec!["thought"]);
    }

    #[tokio::test]
    async fn test_malformed_chunk_error_carries_frame_excerpt() {
        // A chunk that is valid JSON but the wrong SHAPE surfaces as Upstream
        // with the offending frame's excerpt, so the field that broke the
        // parse is identifiable on the spot — the unparseable-JSON path
        // already carries one; the shape-error path must not be quieter.
        let chunks = collect_sse(
            &[r#"{"choices":[{"delta":{"content":42}}]}"#],
            openai_usage,
            false,
        )
        .await;
        let error = chunks[0].as_ref().expect_err("shape error surfaces");
        let message = error.to_string();
        assert!(
            message.contains("malformed SSE chunk"),
            "names the malformed chunk face: {message}"
        );
        assert!(
            message.contains(r#""content":42"#),
            "carries the frame excerpt: {message}"
        );
    }

    #[test]
    fn test_openai_bad_frame_surfaces_error_45() {
        test_openai_bad_frame_surfaces_error();
    }

    #[tokio::test]
    async fn test_openai_bad_frame_surfaces_error() {
        // A non-JSON data frame must surface as a BadFrame error, not be
        // silently swallowed (contract 045).
        let chunks = collect_sse(&["{this is not json}", "[DONE]"], openai_usage, true).await;
        let error = chunks[0].as_ref().expect_err("bad frame errors");
        assert!(
            error.to_string().contains("unparseable data frame"),
            "bad-frame diagnostic: {error}"
        );
        assert!(matches!(error, ProviderError::BadFrame(_)));
    }

    #[tokio::test]
    async fn test_non_stream_response_rejected() {
        // A plain-JSON body with no `data:` payload (a gateway that ignored
        // stream:true) must surface an error, not an empty Ok stream.
        let events: Vec<Result<Bytes, reqwest::Error>> = vec![Ok(Bytes::from(
            "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"hi\"}}]}".to_owned(),
        ))];
        let mut sse = Box::pin(parse_sse(futures::stream::iter(events), openai_usage, true));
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

    #[tokio::test]
    async fn test_sse_error_terminates_stream() {
        // After the parser has produced one error, subsequent polls must end
        // the stream rather than continuing to emit chunks (contract 045).
        let chunks = collect_sse(&["{bad frame}", "data-not-evil"], openai_usage, true).await;
        assert_eq!(chunks.len(), 1, "a terminal error ends the stream");
    }

    #[tokio::test]
    async fn test_usage_mapping_parameterized() {
        // DeepSeek reads its two direct fields; OpenAI maps cached/derived.
        let ds = serde_json::json!({ "prompt_cache_hit_tokens": 7, "prompt_cache_miss_tokens": 3, "completion_tokens": 9 });
        assert_eq!(deepseek_usage(&ds), (7, 3, 9));
        let oa = serde_json::json!({ "prompt_tokens": 10, "prompt_tokens_details": { "cached_tokens": 6 }, "completion_tokens": 2 });
        assert_eq!(openai_usage(&oa), (6, 4, 2));
    }

    #[test]
    fn test_deepseek_usage_falls_back_to_prompt_tokens() {
        // Contract 150 tier 3: an OpenAI-shaped gateway response with no
        // DeepSeek cache pair AND no cached_tokens maps miss to the
        // prompt_tokens total so the input side never reads as a permanent
        // zero.
        let gateway = serde_json::json!({ "prompt_tokens": 2000, "completion_tokens": 500 });
        assert_eq!(deepseek_usage(&gateway), (0, 2000, 500));
    }

    #[test]
    fn test_deepseek_usage_reads_gateway_cached_tokens() {
        // Contract 150 second-round revision, tier 2: a gateway that serves
        // a deepseek model behind the OpenAI usage shape reports real cache
        // hits via prompt_tokens_details.cached_tokens (probe-verified shape
        // from Volcano Ark: prompt_tokens=4771, cached=4096/4608 across
        // repeat requests). The mapper must surface them — hit=0 here is
        // the exact regression this tier exists to fix.
        let gateway = serde_json::json!({
            "prompt_tokens": 4771,
            "prompt_tokens_details": { "cached_tokens": 4096 },
            "completion_tokens": 260,
        });
        assert_eq!(deepseek_usage(&gateway), (4096, 675, 260));
        // cached > prompt_tokens would underflow: saturating keeps miss at 0.
        let overflow = serde_json::json!({
            "prompt_tokens": 100,
            "prompt_tokens_details": { "cached_tokens": 150 },
        });
        assert_eq!(deepseek_usage(&overflow), (150, 0, 0));
    }

    #[test]
    fn test_deepseek_native_fields_take_precedence() {
        // Contract 150 tier 1: the native DeepSeek pair wins when present,
        // even alongside a tempting OpenAI-shape cached_tokens.
        let native = serde_json::json!({
            "prompt_cache_hit_tokens": 7,
            "prompt_cache_miss_tokens": 3,
            "prompt_tokens": 999,
            "prompt_tokens_details": { "cached_tokens": 999 },
        });
        assert_eq!(deepseek_usage(&native), (7, 3, 0));
        // A half-present native pair (hit only) falls through to the
        // gateway tier — never a zero-locked hit from tier 3.
        let half = serde_json::json!({
            "prompt_cache_hit_tokens": 7,
            "prompt_tokens": 100,
            "prompt_tokens_details": { "cached_tokens": 40 },
        });
        assert_eq!(deepseek_usage(&half), (40, 60, 0));
    }

    #[test]
    fn test_usage_all_absent_stays_zero() {
        // Neither shape present: all three counts read zero, no panic.
        let empty = serde_json::json!({ "foo": 1 });
        assert_eq!(deepseek_usage(&empty), (0, 0, 0));
    }

    #[tokio::test]
    async fn test_shared_parser_text_and_usage_deepseek() {
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"content":"Hello"}}]}"#,
                r#"{"choices":[],"usage":{"prompt_cache_hit_tokens":10,"prompt_cache_miss_tokens":5}}"#,
                "[DONE]",
            ],
            deepseek_usage,
            true,
        )
        .await;
        let mut texts = Vec::new();
        let mut usage = None;
        for chunk in chunks {
            match chunk.expect("parse succeeds") {
                ProviderChunk::Text { text } if !text.is_empty() => texts.push(text),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    ..
                } => usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens)),
                _ => {}
            }
        }
        assert_eq!(texts, vec!["Hello".to_owned()]);
        assert_eq!(usage, Some((10, 5)));
    }

    #[tokio::test]
    async fn test_shared_parser_usage_openai() {
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
                r#"{"choices":[],"usage":{"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":8}}}"#,
                "[DONE]",
            ],
            openai_usage,
            true,
        )
        .await;
        let mut usage = None;
        for chunk in chunks {
            if let ProviderChunk::Usage {
                prompt_cache_hit_tokens,
                prompt_cache_miss_tokens,
                ..
            } = chunk.expect("parse succeeds")
            {
                usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
            }
        }
        assert_eq!(usage, Some((8, 2)));
    }

    /// Collects the chunks of a fragment-only stream that ends WITHOUT a
    /// finish reason (a server that just closed after the fragments).
    #[tokio::test]
    async fn test_tool_arguments_truncated_without_finish_reason() {
        // The exact shape that killed a review finder in production: the
        // stream stops mid-JSON with no finish_reason at all. It must be the
        // RETRYABLE truncation, not the permanent BadFrame.
        let chunks = collect_sse(
            &[r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"report_findings","arguments":"{\"level\":\"high\",\"findings\":["}}]}}]}"#],
            openai_usage,
            false,
        )
        .await;
        let error = chunks
            .iter()
            .find_map(|chunk| chunk.as_ref().err())
            .expect("a cut argument payload surfaces");
        assert!(
            matches!(error, ProviderError::TruncatedToolArguments { .. }),
            "a stream cut without a finish reason is a truncation, got {error:?}"
        );
        assert!(
            crate::backoff::is_retryable(error),
            "a cut must be retryable: {error:?}"
        );
    }

    /// `finish_reason: "length"` is an explicit cut: retryable truncation.
    #[tokio::test]
    async fn test_tool_arguments_truncated_by_length_finish_reason() {
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"report_findings","arguments":"{\"level\":"}}]}}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
            ],
            openai_usage,
            false,
        )
        .await;
        let error = chunks
            .iter()
            .find_map(|chunk| chunk.as_ref().err())
            .expect("a length cut surfaces");
        assert!(
            matches!(
                error,
                ProviderError::TruncatedToolArguments {
                    finish_reason,
                    ..
                } if finish_reason == "length"
            ),
            "a length cut names its cause, got {error:?}"
        );
        assert!(crate::backoff::is_retryable(error));
    }

    /// `finish_reason: "tool_calls"` with bad JSON is the MODEL's own output:
    /// permanent, never retried.
    #[tokio::test]
    async fn test_malformed_tool_arguments_with_tool_calls_finish_is_bad_frame() {
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"report_findings","arguments":"{not json"}}]}}]}"#,
                r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            ],
            openai_usage,
            false,
        )
        .await;
        let error = chunks
            .iter()
            .find_map(|chunk| chunk.as_ref().err())
            .expect("malformed arguments surface");
        assert!(
            matches!(error, ProviderError::BadFrame(_)),
            "a completed-but-malformed call is BadFrame, got {error:?}"
        );
        assert!(
            !crate::backoff::is_retryable(error),
            "a model-side malformed call must never be retried"
        );
    }

    #[tokio::test]
    async fn test_upstream_error_surfaces() {
        let chunks = collect_sse(
            &[r#"{"error":{"message":"model not found"}}"#],
            openai_usage,
            true,
        )
        .await;
        assert_eq!(chunks.len(), 1);
        let error = chunks[0].as_ref().expect_err("error object surfaces");
        assert!(
            error.to_string().contains("model not found"),
            "names the upstream error: {error}"
        );
    }

    #[tokio::test]
    async fn test_keepalive_frame_skipped_not_fatal() {
        // One non-JSON frame without an error object is NOT skipped here: a
        // broken frame is surfaced (contract 045), unlike the old per-adapter
        // copies that swallowed it. A valid frame still parses.
        let chunks = collect_sse(&["keepalive", "[DONE]"], openai_usage, true).await;
        let error = chunks[0]
            .as_ref()
            .expect_err("non-JSON frame is a bad frame");
        assert!(matches!(error, ProviderError::BadFrame(_)));
    }

    #[tokio::test]
    async fn test_tool_call_flushed_without_finish_reason() {
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"echo","arguments":"{\"x\":"}}]}}]}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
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

    #[test]
    fn test_adapters_share_sse_parser() {
        // Every chat-completions-family adapter must delegate to the SAME
        // parser function (with a parameterized usage mapper), not carry
        // duplicate copies that can drift (contract 045). Family membership
        // is derived from content — the QUOTED endpoint literal
        // `"{}/chat/completions"` in an `impl Provider for` file — so a
        // future fourth member is guarded without registering it (review
        // 2026-09-25 PR-4) while a doc-comment mention of the bare path
        // cannot sweep a non-member in (review 2026-09-25 F-14: the free
        // substring probe did).
        let mut checked = Vec::new();
        let mut missing_sse = Vec::new();
        for (path, production) in crate::test_support::adapter_sources() {
            if !production.contains("\"{}/chat/completions\"") {
                continue;
            }
            let sse_path = path.parent().expect("adapter dir").join("sse.rs");
            let Ok(source) = std::fs::read_to_string(&sse_path) else {
                // A family member without a sibling sse.rs is a guard
                // failure, not a panic: report it with the family face.
                missing_sse.push(sse_path.display().to_string());
                continue;
            };
            assert!(
                source.contains("chat_completions_sse"),
                "{} must delegate to the shared parser",
                sse_path.display()
            );
            assert!(
                !source.contains("struct SseState")
                    && !source.contains("fn parse_data")
                    && !source.contains("fn flush_tool_fragments"),
                "{} must not carry a duplicate parser copy",
                sse_path.display()
            );
            assert!(
                source.contains("shared_parse_sse(bytes, ") && source.contains("_usage, true)"),
                "{} must reference the shared parse_sse entry point",
                sse_path.display()
            );
            checked.push(sse_path.display().to_string());
        }
        assert!(
            checked.len() >= 2 && missing_sse.is_empty(),
            "every chat-completions adapter needs a delegating sibling sse.rs \
             (family: {checked:?}, missing: {missing_sse:?})"
        );
    }

    #[tokio::test]
    async fn test_reasoning_delta_emits_reasoning_chunk() {
        // DeepSeek thinking mode streams the chain of thought as
        // delta.reasoning_content frames (contract 136): each frame becomes
        // its own Reasoning chunk, in arrival order.
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"reasoning_content":"step 1"}}]}"#,
                r#"{"choices":[{"delta":{"reasoning_content":" step 2"}}]}"#,
                r#"{"choices":[{"delta":{"content":"answer"}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let reasoning: Vec<String> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning,
            vec!["step 1".to_owned(), " step 2".to_owned()],
            "each reasoning frame becomes its own chunk in order"
        );
    }

    #[tokio::test]
    async fn test_reasoning_fragments_concatenate_in_order() {
        // The consumer accumulates Reasoning fragments by concatenation in
        // arrival order (contract 136): interleaved content frames never
        // reorder or drop reasoning fragments.
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"reasoning_content":"a"}}]}"#,
                r#"{"choices":[{"delta":{"content":"x"}}]}"#,
                r#"{"choices":[{"delta":{"reasoning_content":"b"}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let joined: String = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(joined, "ab", "fragments concatenate in arrival order");
    }

    #[tokio::test]
    async fn test_delta_reasoning_mixed_with_content_and_tool_calls() {
        // One delta carrying all three kinds emits all three — capturing the
        // chain of thought never drops text or tool calls (contract 136).
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"reasoning_content":"think","content":"visible","tool_calls":[{"index":0,"id":"call_1","function":{"name":"echo","arguments":"{}"}}]}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let ok: Vec<&ProviderChunk> = chunks.iter().filter_map(|c| c.as_ref().ok()).collect();
        assert!(
            ok.iter()
                .any(|c| matches!(c, ProviderChunk::Reasoning { text } if text == "think")),
            "reasoning is emitted: {ok:?}"
        );
        assert!(
            ok.iter()
                .any(|c| matches!(c, ProviderChunk::Text { text } if text == "visible")),
            "content is emitted: {ok:?}"
        );
        assert!(
            ok.iter().any(
                |c| matches!(c, ProviderChunk::ToolCall { tool_name, .. } if tool_name == "echo")
            ),
            "the tool call is emitted: {ok:?}"
        );
    }

    #[tokio::test]
    async fn test_reasoning_gateway_spelling_emits_reasoning_chunk() {
        // Contract 136 revision (2026-10-19): OpenAI-compatible gateways
        // stream the deliberation under `reasoning` and mirror it in
        // `reasoning_details`. Before this face those frames produced ZERO
        // reasoning events, so a whole session looked like it never thought
        // even though the tokens were billed as completion.
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"role":"assistant","reasoning":"","reasoning_details":[{"index":0,"type":"reasoning.text","text":""}]}}]}"#,
                r#"{"choices":[{"delta":{"reasoning":"We","reasoning_details":[{"index":0,"type":"reasoning.text","text":"We"}]}}]}"#,
                r#"{"choices":[{"delta":{"reasoning":" need","reasoning_details":[{"index":0,"type":"reasoning.text","text":" need"}]}}]}"#,
                r#"{"choices":[{"delta":{"content":" OK"}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let reasoning: Vec<String> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning,
            vec!["We".to_owned(), " need".to_owned()],
            "the gateway spelling emits one reasoning chunk per non-empty frame"
        );
    }

    #[tokio::test]
    async fn test_reasoning_details_fallback_when_strings_absent() {
        // The mirror is read only when neither string spelling is present:
        // one frame must never emit the same deliberation twice.
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"reasoning_details":[{"index":0,"type":"reasoning.text","text":"a"},{"index":1,"type":"reasoning.text","text":"b"}]}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let reasoning: Vec<String> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning,
            vec!["ab".to_owned()],
            "the details mirror joins into one chunk, not one per entry"
        );
    }

    #[tokio::test]
    async fn test_reasoning_content_precedes_gateway_spelling() {
        // Both spellings in one frame is a gateway quirk; precedence is
        // `reasoning_content` first, so the parser still yields one chunk.
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"reasoning_content":"native","reasoning":"gateway","reasoning_details":[{"text":"mirror"}]}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let reasoning: Vec<String> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning,
            vec!["native".to_owned()],
            "exactly one reasoning chunk, from the highest-precedence spelling"
        );
    }

    #[tokio::test]
    async fn test_chat_completions_usage_dedup() {
        // A mid-stream cached-token frame plus a final include_usage
        // restatement must emit exactly one Usage chunk, so the turn is not
        // double-counted (contract 052).
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
                r#"{"choices":[],"usage":{"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":6}}}"#,
                r#"{"choices":[],"usage":{"prompt_tokens":12,"prompt_tokens_details":{"cached_tokens":7}}}"#,
                "[DONE]",
            ],
            openai_usage,
            true,
        )
        .await;
        let usage_frames = chunks
            .iter()
            .filter(|c| matches!(c, Ok(ProviderChunk::Usage { .. })))
            .count();
        assert_eq!(usage_frames, 1, "usage frames are deduplicated");
    }

    #[tokio::test]
    async fn test_missing_usage_error_surfaced() {
        // A stream the adapter said must report usage but never does surfaces
        // MissingUsage instead of ending green (contract 052): the silent
        // cache-diagnostics gap becomes observable.
        let chunks = collect_sse(
            &[r#"{"choices":[{"delta":{"content":"hi"}}]}"#, "[DONE]"],
            openai_usage,
            true,
        )
        .await;
        let error = chunks
            .last()
            .expect("an error ends the stream")
            .as_ref()
            .expect_err("missing usage errors");
        assert!(
            matches!(error, ProviderError::MissingUsage),
            "surfaces MissingUsage, got {error}"
        );
    }

    #[test]
    fn test_delta_content_with_tool_calls_preserved_136() {
        test_delta_content_with_tool_calls_preserved();
    }

    #[tokio::test]
    async fn test_delta_content_with_tool_calls_preserved() {
        // A delta carrying both content and tool_calls must emit the text AND
        // accumulate the tool call — neither is dropped by an if/else
        // (contract 052).
        let chunks = collect_sse(
            &[
                r#"{"choices":[{"delta":{"content":"thinking...","tool_calls":[{"index":0,"id":"call_1","function":{"name":"echo","arguments":"{\"x\":1}"}}]}}]}"#,
                r#"{"choices":[{"delta":{"content":"done"}}]}"#,
                "[DONE]",
            ],
            openai_usage,
            false,
        )
        .await;
        let texts: Vec<String> = chunks
            .iter()
            .filter_map(|c| c.as_ref().ok())
            .filter_map(|c| match c {
                ProviderChunk::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("thinking")),
            "content in the mixed delta is emitted: {texts:?}"
        );
        assert!(
            chunks
                .iter()
                .filter_map(|c| c.as_ref().ok())
                .any(|c| matches!(c, ProviderChunk::ToolCall { .. })),
            "the tool call in the mixed delta is emitted"
        );
    }
}

#[cfg(test)]
mod empty_tool_name_tests {
    use super::*;
    use futures::StreamExt;

    /// The 2026-11-15 field shape: every frame of one call carries `index`,
    /// `id` and `arguments`, and NONE carries `function.name`. Emitting that
    /// call as `tool_name: ""` moved a wire defect onto the model, which then
    /// saw `unknown tool: ` and replayed the empty name for the rest of the
    /// session.
    #[tokio::test]
    async fn test_tool_call_without_function_name_rejected() {
        let events: Vec<Result<bytes::Bytes, reqwest::Error>> = [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_00_abc","function":{"arguments":"{\"command\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"echo hi\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ]
        .iter()
        .map(|payload| Ok(bytes::Bytes::from(format!("data: {payload}\n\n"))))
        .collect();
        let mut sse = Box::pin(parse_sse(
            futures::stream::iter(events),
            openai_usage,
            false,
        ));
        let mut chunks = Vec::new();
        while let Some(item) = sse.next().await {
            chunks.push(item);
        }
        let error = chunks
            .iter()
            .find_map(|c| c.as_ref().err())
            .expect("a nameless tool call is a bad frame");
        assert!(
            matches!(error, ProviderError::BadFrame(_)),
            "nameless call surfaces BadFrame, got {error:?}"
        );
        assert!(
            !chunks
                .iter()
                .filter_map(|c| c.as_ref().ok())
                .any(|c| matches!(c, ProviderChunk::ToolCall { .. })),
            "no dispatchable call is emitted: {chunks:?}"
        );
    }

    /// The control: a frame that DOES carry `function.name` keeps working, so
    /// the rejection cannot be a blanket ban on tool calls.
    #[tokio::test]
    async fn test_tool_call_with_function_name_still_emitted() {
        let events: Vec<Result<bytes::Bytes, reqwest::Error>> = [
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"bash","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ]
        .iter()
        .map(|payload| Ok(bytes::Bytes::from(format!("data: {payload}\n\n"))))
        .collect();
        let mut sse = Box::pin(parse_sse(
            futures::stream::iter(events),
            openai_usage,
            false,
        ));
        let mut chunks = Vec::new();
        while let Some(item) = sse.next().await {
            chunks.push(item);
        }
        assert!(
            chunks
                .iter()
                .filter_map(|c| c.as_ref().ok())
                .any(|c| matches!(
                    c,
                    ProviderChunk::ToolCall { tool_name, .. } if tool_name == "bash"
                )),
            "a named call is still emitted: {chunks:?}"
        );
    }
}
