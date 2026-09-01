//! The provider-backed summary generator (contract 027 revision).
//!
//! The 027 decision "全量压缩 = 缓存命中：摘要由 fork 子代理生成" is realized
//! here as a one-shot LLM request over the summarizable conversation: shadow's
//! frozen system prefix is injected by `AgentLoop::build_request` at
//! request-assembly time, so a summary request built directly on the
//! `Provider` trait cannot reuse those prefix bytes. What it CAN honor is the
//! anti-pollution half of the same decision — the request goes out with
//! `skip_cache_write` so it never leaves a cache tail in the main
//! conversation's cache namespace (027 红线：不把摘要请求写入主缓存命名空间).
//! The 027 contract revision records this precisely.

use std::sync::Arc;

use futures::StreamExt;
use shadow_provider::{ChatMessage, ChatRequest, Provider, ProviderChunk, ProviderError};

use super::{
    CompactionError, SUMMARY_CAP_TOKENS, SummaryGenerator, keep_eligible, truncate_tokens,
};
use crate::context::OUTPUT_RESERVE;
use crate::prompt::texts::{COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER, COMPACT_SUMMARY_PROMPT};

/// How many times the summary request retries with a halved input after a
/// conservative 400 (contract 027 revision). There is no provider-level
/// prompt-too-long classification (`ProviderError` has no such variant — the
/// shape lands in the generic `Upstream { 400 }`), so the retry is defensive
/// only: it must not retry other 400 causes forever.
pub const MAX_SUMMARY_ATTEMPTS: usize = 3;

/// Generates a compaction summary with a one-shot LLM request (contract 027
/// revision): the summarizable conversation (already filtered through
/// [`keep_eligible`]) plus the summary instruction, streamed to completion
/// and capped to the summary ceiling.
///
/// See the module docs for why this is NOT the fork-subagent-prefix shape.
#[derive(Debug)]
pub struct LlmSummaryGenerator {
    provider: Arc<dyn Provider>,
    context_window: u64,
}

impl LlmSummaryGenerator {
    /// Builds a generator over `provider`; the resolved window bounds the
    /// summary request's input budget the same way [`Compactor`](super::Compactor)
    /// bounds the live conversation (one resolution, both consumers).
    #[must_use]
    pub fn new(provider: Arc<dyn Provider>, context_window: u64) -> Self {
        Self {
            provider,
            context_window,
        }
    }

    /// The input token budget for the summary request: the resolved window
    /// minus the summary output ceiling (the answer must fit too) minus the
    /// per-request output reserve.
    #[must_use]
    fn input_budget(&self) -> u64 {
        self.context_window
            .saturating_sub(SUMMARY_CAP_TOKENS)
            .saturating_sub(OUTPUT_RESERVE)
    }

    /// Runs one streaming summary request; returns the collected text.
    async fn request_once(&self, messages: &[ChatMessage]) -> Result<String, CompactionError> {
        let request = ChatRequest {
            model: self.provider.model().to_owned(),
            messages: messages.to_vec(),
            tools: None,
            max_tokens: None,
            stream: true,
            // The anti-pollution contract travels on the wire request: the
            // anthropic adapter moves its message marker so this one-shot
            // request writes no cache tail (contract 027).
            skip_cache_write: true,
        };
        let mut streaming = self
            .provider
            .stream_chat(request)
            .await
            .map_err(|e| map_provider_error(&e))?;
        let mut text = String::new();
        while let Some(chunk) = streaming.as_mut().next().await {
            match chunk {
                Ok(ProviderChunk::Text { text: piece }) => text.push_str(&piece),
                // Usage is terminal bookkeeping; reasoning and tool calls
                // must not appear in a summary answer and are ignored the
                // same way (a misbehaving model's tool urges are dropped).
                Ok(
                    ProviderChunk::Usage { .. }
                    | ProviderChunk::Reasoning { .. }
                    | ProviderChunk::ToolCall { .. },
                ) => {}
                Err(ref e) => return Err(map_provider_error(e)),
            }
        }
        Ok(text)
    }
}

impl LlmSummaryGenerator {
    /// Drives the retry loop for one summary generation: pre-truncated
    /// input, halving on a conservative 400, capped output.
    async fn generate_inner(
        &self,
        messages: &[ChatMessage],
        cap_tokens: u64,
        instructions: Option<&str>,
    ) -> Result<String, CompactionError> {
        let budget = self.input_budget();
        let mut candidate = filter_summarizable(messages);
        // Pre-flight truncation (contract 027 revision): keep the NEWEST
        // messages when the input would overflow the budget — the same
        // direction claude-code's truncate-head retry takes, resolved
        // locally instead of after a 400.
        let tokens = crate::compaction::estimate_tokens_messages(&candidate);
        if tokens > budget {
            let joined = candidate
                .iter()
                .map(|message| {
                    format!(
                        "{}: {}",
                        message.role,
                        message.content.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let capped = truncate_tokens(&joined, budget);
            candidate = vec![ChatMessage::text("user", capped)];
        }
        let mut current = summarize_instruction(candidate, instructions);
        let mut attempt = 0usize;
        loop {
            attempt += 1;
            match self.request_once(&current).await {
                Ok(text) => {
                    let trimmed = text.trim().to_owned();
                    if trimmed.is_empty() {
                        return Err(CompactionError::SummaryFailed(
                            "summary request returned no text".to_owned(),
                        ));
                    }
                    return Ok(truncate_tokens(&trimmed, cap_tokens));
                }
                // A conservative 400 MAY be a prompt-too-long: halve the
                // conversation input and retry, at most
                // [`MAX_SUMMARY_ATTEMPTS`] attempts in total (contract 027
                // revision). Any other error surfaces immediately.
                Err(CompactionError::SummaryFailed(ref message))
                    if message.contains("HTTP 400") && attempt < MAX_SUMMARY_ATTEMPTS =>
                {
                    let halved = halve_conversation(&current);
                    current = summarize_instruction(halved, None);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl SummaryGenerator for LlmSummaryGenerator {
    fn generate_with_instructions(
        &self,
        messages: &[ChatMessage],
        cap_tokens: u64,
        instructions: Option<&str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, CompactionError>> + Send + 'static>,
    > {
        // Clone the inputs the future needs: `self`'s provider handle plus
        // an owned copy of the conversation, so the returned future is
        // 'static (the trait's signature requires it) without borrowing
        // either.
        let provider = Arc::clone(&self.provider);
        let window = self.context_window;
        let owned = messages.to_vec();
        let extra = instructions.map(str::to_owned);
        Box::pin(async move {
            let generator = LlmSummaryGenerator {
                provider,
                context_window: window,
            };
            generator
                .generate_inner(&owned, cap_tokens, extra.as_deref())
                .await
        })
    }

    fn skip_cache_write(&self) -> bool {
        true
    }
}

/// Filters the conversation down to summary-eligible messages: the same
/// [`keep_eligible`] rule that governs the verbatim region (contract 173) —
/// tool payloads, system records, previous summaries and lazy reminder
/// wrappers must not spend summary budget.
fn filter_summarizable(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    messages
        .iter()
        .filter(|m| keep_eligible(m))
        .cloned()
        .collect()
}

/// Halves a request's conversation side (everything except the trailing
/// instruction message), keeping the NEWEST half.
fn halve_conversation(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    let conversation = messages.len().saturating_sub(1);
    if conversation <= 1 {
        return messages.to_vec();
    }
    messages[conversation - conversation / 2..].to_vec()
}

/// Appends the summary instruction (and optional operator instructions) as
/// the trailing user message of a summary request. Both prompt fragments are
/// prompt/texts.rs constants — no model-visible literal lives next to its
/// consumer.
#[must_use]
pub fn summarize_instruction(
    mut messages: Vec<ChatMessage>,
    instructions: Option<&str>,
) -> Vec<ChatMessage> {
    let mut prompt = COMPACT_SUMMARY_PROMPT.to_owned();
    if let Some(extra) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\n");
        prompt.push_str(COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER);
        prompt.push('\n');
        prompt.push_str(extra);
    }
    messages.push(ChatMessage::text("user", prompt));
    messages
}

/// Maps a provider error into the compaction error vocabulary without
/// leaking credential-shaped fragments (the message is already the
/// provider's redacted surface).
fn map_provider_error(error: &ProviderError) -> CompactionError {
    CompactionError::SummaryFailed(error.to_string())
}
