//! OpenAI SSE parsing (contract 021 / 045).
//!
//! A thin wrapper over the shared Chat-Completions SSE parser: the OpenAI
//! `/chat/completions` streaming endpoint uses the same wire format as
//! DeepSeek, differing only in how `usage` reports cache hit/miss tokens
//! (`prompt_tokens_details.cached_tokens`). All framing and chunk semantics
//! live in [`crate::chat_completions_sse`], so the two adapters cannot drift.

use crate::chat_completions_sse::{openai_usage, parse_sse as shared_parse_sse};
use crate::error::ProviderError;
use crate::provider::ProviderChunk;

/// Parses an OpenAI-compatible SSE stream into provider chunks (shared
/// implementation).
pub fn parse_sse<S>(
    bytes: S,
) -> impl futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + Unpin + 'static,
{
    shared_parse_sse(bytes, openai_usage, true)
}
