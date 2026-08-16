//! DeepSeek SSE parsing (contract 045).
//!
//! A thin wrapper over the shared Chat-Completions SSE parser: the DeepSeek
//! streaming endpoint uses the same wire format as OpenAI-compatible endpoints,
//! differing only in how `usage` reports cache hit/miss tokens. All framing and
//! chunk semantics live in [`crate::chat_completions_sse`], so the two
//! adapters cannot drift.

use crate::chat_completions_sse::{deepseek_usage, parse_sse as shared_parse_sse};
use crate::error::ProviderError;
use crate::provider::ProviderChunk;

/// Parses a DeepSeek SSE stream into provider chunks (shared implementation).
pub fn parse_sse<S>(
    bytes: S,
) -> impl futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + Unpin + 'static,
{
    shared_parse_sse(bytes, deepseek_usage, true)
}
