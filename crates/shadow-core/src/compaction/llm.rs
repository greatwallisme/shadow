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
//!
//! 027 修订 2026-09-02（三家对照取证，见
//! `doc/reference/compaction-mechanisms-comparison.md`）：
//! - 消息形态任何路径不拍平——请求 = keep-eligible 会话按原 role 逐条 +
//!   尾部摘要指令 user 消息；预截断自最旧整条丢弃保新（CC/codex 两家任何
//!   路径均不拍平）。
//! - PTL 重试消费类型化 `ProviderError::PromptTooLong { used, limit }`，
//!   按 gap 精确决定自最旧丢弃量（gap 不可用时回退丢 20%）；非 PTL 错误
//!   立即上抛。旧「contains("HTTP 400") 折半」废除。
//! - 生成正文经 `format_compact_summary` 后处理（CC formatCompactSummary
//!   同构）后才封顶。

use std::sync::Arc;

use futures::StreamExt;
use shadow_provider::{ChatMessage, ChatRequest, Provider, ProviderChunk, ProviderError};

use super::{CompactionError, SUMMARY_CAP_TOKENS, SummaryGenerator, truncate_tokens};
use crate::context::OUTPUT_RESERVE;
use crate::prompt::texts::{
    COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER, COMPACT_SUMMARY_PROMPT, format_compact_summary,
};

/// How many requests one summary generation may issue in total (contract
/// 027 revision): the initial attempt plus the typed prompt-too-long
/// retries. Each retry drops the OLDEST summary-eligible messages by an
/// exact token gap; the loop never re-dispatches on any other error.
pub const MAX_SUMMARY_ATTEMPTS: usize = 3;

/// The fallback drop when a typed PTL error carries no parseable gap: the
/// oldest 20% of the summarizable conversation (claude-code's
/// `truncateHeadForPTLRetry` same-shape fallback), always at least one
/// message and never the last one.
const PTL_FALLBACK_DROP_RATIO: f64 = 0.2;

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
    /// The conversation identity the summary request reports
    /// (REQ-SHADOW-050): a compaction summary belongs to the conversation
    /// it summarizes, so it rides that conversation's routing identity. A
    /// LIVE handle, not a snapshot: the production construction runs at
    /// loop-wire time, before the session id resolves, so a snapshot would
    /// report "no conversation" for every automatic summary.
    session_identity: crate::toolkit::RequestSessionIdentity,
}

impl LlmSummaryGenerator {
    /// Builds a generator over `provider`; the resolved window bounds the
    /// summary request's input budget the same way [`Compactor`](super::Compactor)
    /// bounds the live conversation (one resolution, both consumers).
    ///
    /// No conversation identity: use [`Self::with_session_id`] or
    /// [`Self::with_session_identity`] when the summary must report the
    /// conversation it belongs to on the wire (REQ-SHADOW-050). The production
    /// construction
    /// ([`Compactor::with_provider`](super::Compactor::with_provider))
    /// always does, through the live handle.
    #[must_use]
    pub fn new(provider: Arc<dyn Provider>, context_window: u64) -> Self {
        Self {
            provider,
            context_window,
            session_identity: crate::toolkit::RequestSessionIdentity::default(),
        }
    }

    /// Attaches the conversation identity the summary requests report
    /// (REQ-SHADOW-050) as a fixed value (tests and one-conversation
    /// embedders).
    #[must_use]
    pub fn with_session_id(self, session_id: Option<String>) -> Self {
        self.with_session_identity(crate::toolkit::RequestSessionIdentity::fixed(session_id))
    }

    /// Attaches the LIVE conversation identity the summary requests report
    /// (REQ-SHADOW-050): the production face, so a session id resolved after
    /// this generator was built still reaches every summary request.
    #[must_use]
    pub fn with_session_identity(
        mut self,
        session_identity: crate::toolkit::RequestSessionIdentity,
    ) -> Self {
        self.session_identity = session_identity;
        self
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
    async fn request_once(&self, messages: &[ChatMessage]) -> Result<String, ProviderError> {
        let request = ChatRequest {
            model: self.provider.model().to_owned(),
            messages: messages.to_vec(),
            tools: None,
            max_tokens: None,
            stream: true,
            // The anti-pollution contract travels on the wire request: the
            // anthropic adapter places no message marker for it, so this
            // one-shot request writes no cache tail (contracts 027/190).
            skip_cache_write: true,
            session_id: self.session_identity.snapshot(),
        };
        // Zero-config endpoint tolerance (2026-10-15): the summary generator
        // is a full dispatch site — the strict-gateway 400 family must
        // self-heal here exactly as the turn path does, or the FIRST full
        // compaction on such an endpoint dies as SummaryFailed while the
        // capability ledger already holds the answer.
        let mut streaming =
            crate::agent::stream_with_param_tolerance(&self.provider, &request, |_| {}).await?;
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
                Err(e) => return Err(e),
            }
        }
        Ok(text)
    }
}

impl LlmSummaryGenerator {
    /// Drives the retry loop for one summary generation: pre-truncated
    /// input (newest kept, oldest messages dropped WHOLE — never flattened),
    /// exact-gap typed PTL retries, capped output.
    async fn generate_inner(
        &self,
        // Consumes its input (third-party review 2026-10-05, compaction
        // C-8): the former `&[ChatMessage]` + `messages.to_vec()` pair
        // deep-copied the summarizable conversation a second time after the
        // caller had already copied it to own it — one full copy per round
        // under the compaction mutex, for nothing.
        mut candidate: Vec<ChatMessage>,
        cap_tokens: u64,
        prompt_head: &str,
        instructions: Option<&str>,
    ) -> Result<String, CompactionError> {
        let budget = self.input_budget();
        // The ELIGIBILITY filter has ONE owner: `compact()` pre-filters the
        // conversation through `keep_eligible` before dispatching (contract
        // 173 review fix) — re-filtering here duplicated a full-conversation
        // clone and split the rule's ownership (b5a00b6 review C8). This
        // function documents the precondition instead of re-checking it:
        // callers that need the filter call `filter_summarizable` themselves.
        // The instruction prompt shares the input budget (third-party
        // review 2026-10-05, compaction C-9): the pre-flight truncation
        // measured only the conversation, but the request also carries the
        // instruction head (+ optional operator instructions) — a
        // conversation truncated to EXACTLY the budget plus the head made
        // the summary request itself the next PromptTooLong.
        let prompt_budget =
            prompt_head.len() as u64 / 4 + instructions.map_or(0, |extra| extra.len() as u64 / 4);
        let budget = budget.saturating_sub(prompt_budget);
        // Pre-flight truncation (contract 027 revision 2026-09-02): drop the
        // OLDEST whole messages until the estimate fits the budget — the
        // role structure NEVER flattens into a single user message (both
        // reference harnesses send the conversation with roles intact on
        // every path). At least the newest message always remains. The
        // running total is maintained INCREMENTALLY (b5a00b6 review C6):
        // re-estimating the whole remaining conversation per drop was O(n²)
        // char scans under the compaction mutex — and the drop itself is a
        // head DRAIN (third-party review C-9): `candidate.remove(0)` per
        // message shifted the whole tail once per dropped message, O(n²)
        // element moves on top of the scans.
        let mut tokens = crate::compaction::estimate_tokens_messages(&candidate);
        let mut drop_total = 0usize;
        while tokens > budget && candidate.len() - drop_total > 1 {
            let oldest = crate::compaction::estimate_tokens_messages(std::slice::from_ref(
                &candidate[drop_total],
            ));
            tokens -= oldest.min(tokens);
            drop_total += 1;
        }
        if drop_total > 0 {
            candidate.drain(..drop_total);
        }
        let mut current = summarize_instruction_with_head(candidate, prompt_head, instructions);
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
                    // Post-process BEFORE capping: the `<analysis>` drafting
                    // block carries no information once written (CC
                    // formatCompactSummary same-shape) — capping raw output
                    // could spend the entire ceiling on the scratchpad.
                    let formatted = format_compact_summary(&trimmed);
                    return Ok(truncate_tokens(&formatted, cap_tokens));
                }
                // Typed prompt-too-long (contract 027 revision 2026-09-02):
                // drop the oldest whole messages by the EXACT gap when the
                // adapter parsed one, else the 20% fallback — at most
                // [`MAX_SUMMARY_ATTEMPTS`] requests in total. Any other
                // error surfaces immediately (no string guessing, no
                // blind retry).
                Err(ProviderError::PromptTooLong { used, limit })
                    if attempt < MAX_SUMMARY_ATTEMPTS =>
                {
                    drop_ptl_gap(&mut current, used, limit);
                }
                Err(e) => return Err(map_provider_error(&e)),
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
        let session_identity = self.session_identity.clone();
        let owned = messages.to_vec();
        let extra = instructions.map(str::to_owned);
        Box::pin(async move {
            let generator = LlmSummaryGenerator {
                provider,
                context_window: window,
                session_identity,
            };
            generator
                .generate_inner(owned, cap_tokens, COMPACT_SUMMARY_PROMPT, extra.as_deref())
                .await
        })
    }

    fn generate_with_prompt_head(
        &self,
        messages: &[ChatMessage],
        cap_tokens: u64,
        prompt_head: &str,
        instructions: Option<&str>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, CompactionError>> + Send + 'static>,
    > {
        let provider = Arc::clone(&self.provider);
        let window = self.context_window;
        let session_identity = self.session_identity.clone();
        let owned = messages.to_vec();
        let head = prompt_head.to_owned();
        let extra = instructions.map(str::to_owned);
        Box::pin(async move {
            let generator = LlmSummaryGenerator {
                provider,
                context_window: window,
                session_identity,
            };
            generator
                .generate_inner(owned, cap_tokens, &head, extra.as_deref())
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
/// wrappers must not spend summary budget. The SINGLE eligibility owner for
/// summary requests: `compact()` applies it before dispatching (the only
/// call site), and [`LlmSummaryGenerator::generate_inner`] relies on that
/// precondition instead of re-filtering (b5a00b6 review C8).
#[cfg(test)]
pub(crate) fn filter_summarizable(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    use super::keep_eligible;
    messages
        .iter()
        .filter(|m| keep_eligible(m))
        .cloned()
        .collect()
}

/// Drops the OLDEST whole conversation messages from a summarize-instruction
/// request so the estimated input shrinks by the typed PTL `gap`
/// (`used - limit`); when either number is missing, the 20% fallback drops
/// instead. The trailing instruction message and the newest conversation
/// message always survive (claude-code's truncateHeadForPTLRetry shape:
/// keep at least one group so there is something left to summarize).
fn drop_ptl_gap(messages: &mut Vec<ChatMessage>, used: Option<u64>, limit: Option<u64>) {
    let conversation = messages.len().saturating_sub(1);
    if conversation <= 1 {
        // Nothing droppable without losing the whole conversation — leave
        // the request as-is; the attempt cap ends the loop.
        return;
    }
    let gap = if let (Some(used), Some(limit)) = (used, limit) {
        used.saturating_sub(limit)
    } else {
        let drop = ((conversation as f64) * PTL_FALLBACK_DROP_RATIO).floor() as usize;
        messages.drain(..drop.max(1).min(conversation - 1));
        return;
    };
    let mut removed = 0u64;
    let mut drop_count = 0usize;
    while drop_count < conversation - 1 && removed < gap {
        removed += crate::compaction::estimate_tokens_messages(std::slice::from_ref(
            &messages[drop_count],
        ));
        drop_count += 1;
    }
    messages.drain(..drop_count);
}

/// Appends the summary instruction (and optional operator instructions) as
/// the trailing user message of a summary request. Both prompt fragments are
/// prompt/texts.rs constants — no model-visible literal lives next to its
/// consumer. `prompt_head` selects the instruction family (contract 199:
/// the full-round asset or a partial direction's asset).
#[must_use]
pub fn summarize_instruction_with_head(
    mut messages: Vec<ChatMessage>,
    prompt_head: &str,
    instructions: Option<&str>,
) -> Vec<ChatMessage> {
    let mut prompt = prompt_head.to_owned();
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
/// provider's redacted surface). A typed [`ProviderError::PromptTooLong`]
/// that survives the retry cap is surfaced in the same vocabulary.
fn map_provider_error(error: &ProviderError) -> CompactionError {
    CompactionError::SummaryFailed(error.to_string())
}
