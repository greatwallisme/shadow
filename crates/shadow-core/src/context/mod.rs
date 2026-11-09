//! Context / cache discipline (contract 005).
//!
//! Prefix-stability is the first law: the system prompt is frozen per session,
//! the tool schema is serialized once per session (`AgentLoop::schema_memo`)
//! and byte-cached here, sent assistant messages are immutable, and mutable
//! flags are latched until `/clear`; `/compact` deliberately retains the latch
//! table (contract 190).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use shadow_provider::ChatMessage;
use thiserror::Error;

/// Upper CAP on the compaction summary reserve (contract 005) — NOT the
/// reserve itself (review CTX-15, batch 4b): the effective reserve is
/// [`reserve_for_summary`], `min(max_output_tokens, this)`, so it shrinks
/// with the model's resolved output ceiling instead of swallowing a small
/// window whole.
pub const RESERVED_FOR_SUMMARY: u64 = 20_000;
/// Guard below the effective window that triggers auto-compaction.
pub const AUTOCOMPACT_GUARD: u64 = 13_000;
/// Output tokens reserved per request.
pub const OUTPUT_RESERVE: u64 = 4_000;

/// The summary reserve for one resolved output ceiling — the SINGLE
/// arithmetic behind [`ContextBudget::new`] and
/// [`ContextBudget::minimum_supported_window`], so the budget and the
/// startup floor stay the same shape by construction (contract 005/144).
fn reserve_for_summary(max_output_tokens: u64) -> u64 {
    RESERVED_FOR_SUMMARY.min(max_output_tokens)
}
// There is deliberately NO default context window constant here (shadow-144):
// the session window resolves from the provider capability table, overridden
// by the `[provider.<name>] context_window` config key. `AgentLoop::new`
// reads `capability().context_window` and the assembly point feeds the SAME
// resolved value to `Compactor::truncating_with_window` — one resolution, two
// consumers, no core-side fallback literal to drift.

/// Context window budgeting (contract 005).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    pub context_window: u64,
    pub effective_window: u64,
    pub autocompact_threshold: u64,
    pub output_reserve: u64,
}

impl ContextBudget {
    /// Test-fixture stand-in for the deepseek-family output ceiling: mirrors
    /// `ProviderCapability::deepseek().max_output_tokens` (a test asserts the
    /// mirror so the two cannot drift). Production code resolves the (window,
    /// output) pair from the capability table and NEVER reads this constant
    /// (shadow-144).
    pub const TEST_MAX_OUTPUT_TOKENS: u64 = 384_000;

    /// Builds a budget from the RESOLVED session pair (contract 144): the
    /// context window and the model's resolved output ceiling. The summary
    /// reserve is `min(max_output_tokens, 20k)` (revision 2026-09-26, CC-true
    /// semantics per `contextWindowManager.ts:31-34`): a summary can never
    /// exceed what the model can output, so the reserve shrinks with the
    /// output cap instead of swallowing a small window whole (the previous
    /// `min(20k, window)` transcription made a ≤20k-window model reserve its
    /// entire context). It is capped — never proportional to the window.
    #[must_use]
    pub fn new(context_window: u64, max_output_tokens: u64) -> Self {
        let reserved = reserve_for_summary(max_output_tokens);
        let effective_window = context_window.saturating_sub(reserved);
        Self {
            context_window,
            effective_window,
            autocompact_threshold: effective_window.saturating_sub(AUTOCOMPACT_GUARD),
            output_reserve: OUTPUT_RESERVE,
        }
    }

    /// The minimum supported session window for a model whose resolved output
    /// ceiling is `max_output_tokens` (contract 144 revision 2026-09-26): the
    /// CC-true reserve plus the autocompact guard. A resolved window at or
    /// below this drives `autocompact_threshold` to zero — every turn would
    /// auto-compact — and production assembly rejects it.
    #[must_use]
    pub fn minimum_supported_window(max_output_tokens: u64) -> u64 {
        reserve_for_summary(max_output_tokens) + AUTOCOMPACT_GUARD
    }

    /// Rejects a resolved (window, output-ceiling) pair at or below the
    /// minimum supported window. Enforced at every production assembly point
    /// after `resolve_session_limits` (contract 144); core constructors stay
    /// permissive so tests can build degenerate budgets deliberately.
    ///
    /// # Errors
    ///
    /// Returns [`UnsupportedWindowError`] when `context_window` is at or
    /// below [`Self::minimum_supported_window`].
    pub fn ensure_supported_window(
        context_window: u64,
        max_output_tokens: u64,
    ) -> Result<(), UnsupportedWindowError> {
        let floor = Self::minimum_supported_window(max_output_tokens);
        if context_window <= floor {
            return Err(UnsupportedWindowError {
                context_window,
                max_output_tokens,
                floor,
            });
        }
        Ok(())
    }

    /// True when the used tokens sit at or above the auto-compaction threshold.
    #[must_use]
    pub fn over_threshold(&self, used_tokens: u64) -> bool {
        used_tokens >= self.autocompact_threshold
    }
}

/// A resolved session window at or below the supported minimum (contract 144
/// revision 2026-09-26): the threshold arithmetic lands at zero, so every
/// turn would auto-compact.
#[derive(Debug, Error, PartialEq, Eq)]
#[error(
    "context_window {context_window} is at or below the supported minimum {floor} \
     (min(max_output_tokens {max_output_tokens}, {reserve_cap}) + {guard} autocompact guard): \
     every turn would auto-compact; raise context_window or lower max_output_tokens",
    reserve_cap = RESERVED_FOR_SUMMARY,
    guard = AUTOCOMPACT_GUARD,
)]
pub struct UnsupportedWindowError {
    /// The rejected resolved window.
    pub context_window: u64,
    /// The resolved output ceiling the floor was derived from.
    pub max_output_tokens: u64,
    /// `min(max_output_tokens, RESERVED_FOR_SUMMARY) + AUTOCOMPACT_GUARD` —
    /// the required minimum.
    pub floor: u64,
}

/// A latch table. Two write shapes share one table and one fingerprint
/// section: [`Self::lock`] pins the first value written for a key until
/// reset, and [`Self::set`] (contract 190) overwrites tracked flags that
/// legitimately flip within a session.
#[derive(Debug, Default)]
pub struct Latch {
    values: RwLock<BTreeMap<String, String>>,
}

impl Latch {
    /// Returns the value for `key`, locking in `value` on first write. An
    /// EMPTY key never enters the table (batch 4c2, third-party review
    /// CTX-13): it would latch an unaddressable flag and poison the
    /// fingerprint's `latches` section. The AgentLoop face rejects it with
    /// a typed error; the table makes the dirty write unrepresentable, so
    /// a future caller bypassing that face cannot pollute the fingerprint
    /// either — the value echoes back as the first-write read would.
    #[must_use]
    pub fn lock(&self, key: &str, value: &str) -> String {
        if key.is_empty() {
            return value.to_owned();
        }
        let mut values = shadow_protocol::lock::write_verified(&self.values);
        values
            .entry(key.to_owned())
            .or_insert_with(|| value.to_owned())
            .clone()
    }

    /// Overwrites the value for `key` (contract 190): tracking flags — the
    /// reasoning-effort tier — legitimately flip several times per session,
    /// so first-write-wins would freeze the first tier and blind every later
    /// flip. Shares the one values table with `lock`, so locked and tracked
    /// flags land in the same `values_hash` fingerprint section.
    pub fn set(&self, key: &str, value: &str) {
        // Same CTX-13 face as `lock`: an empty key never enters the table.
        if key.is_empty() {
            return;
        }
        shadow_protocol::lock::write_verified(&self.values)
            .insert(key.to_owned(), value.to_owned());
    }

    /// The current value for `key`, if latched.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<String> {
        shadow_protocol::lock::write_verified(&self.values)
            .get(key)
            .cloned()
    }

    /// A deterministic hash over the latched key/value pairs (BTreeMap order),
    /// so a latch flip changes the prefix fingerprint and is attributable as
    /// `LatchFlipped` rather than falling into `ServerSide` (contract 051;
    /// review CTX-17, batch 4b — the old pointer named 052, the permission
    /// contract).
    #[must_use]
    pub fn values_hash(&self) -> u64 {
        let values = shadow_protocol::lock::write_verified(&self.values);
        // A BTreeMap<String, String> cannot fail to serialize; failing loud
        // (not into an empty-set hash) keeps every latch flip attributable.
        let bytes = serde_json::to_vec(&*values).expect("latch table serializes");
        shadow_protocol::fnv1a(&bytes)
    }

    /// Resets all latched flags. The production reset point is `/clear`
    /// ONLY — `/compact` deliberately RETAINS the table (contract 190); see
    /// [`PrefixLedger::reset_latches`].
    pub fn reset(&self) {
        shadow_protocol::lock::write_verified(&self.values).clear();
    }
}

/// Errors from message immutability enforcement.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ImmutabilityError {
    #[error("assistant message {index} is already sent and cannot be mutated")]
    SentMessageImmutable { index: usize },
    #[error("message index {index} is not an unsent assistant message and cannot be mutated")]
    NotAssistant { index: usize },
    #[error("message index {index} out of range")]
    OutOfRange { index: usize },
}

/// Conversation storage enforcing assistant-message immutability after send.
#[derive(Debug, Clone, Default)]
pub struct MessageStore {
    messages: Vec<ChatMessage>,
    /// Messages at indices below this boundary are frozen.
    sent_count: usize,
    /// Per-store revision bumped on the structural message changes (`push` /
    /// mutate / `prune`). Boundary freezes (`mark_sent` / `mark_prefix_sent`)
    /// do not bump it, and a rebuilt store restarts at zero — it detects
    /// staleness within ONE store instance; it is not monotonic across
    /// instances (contract 068).
    revision: u64,
}

impl MessageStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a message.
    pub fn push(&mut self, message: ChatMessage) {
        self.messages.push(message);
        self.revision += 1;
    }

    /// Freezes every already-stored message.
    pub fn mark_sent(&mut self) {
        self.sent_count = self.messages.len();
    }

    /// Widens the frozen prefix to cover at least `count` messages (contract
    /// 112): an alternation gap-filler inserted below the sent boundary joins
    /// the frozen prefix while the live unsent prompt above it stays unsent —
    /// the whole-store [`Self::mark_sent`] cannot express that split, and
    /// freezing the live prompt would let a compaction round fold it into a
    /// summary (the truncating generator keeps the OLDEST prefix and would
    /// cut it).
    ///
    /// Monotonic: the boundary only ever widens. A `count` below the current
    /// boundary is a no-op (bounded by `debug_assert` in debug builds) — sent
    /// bytes are immutable, so shrinking the frozen prefix is not a supported
    /// operation.
    pub fn mark_prefix_sent(&mut self, count: usize) {
        debug_assert!(
            count >= self.sent_count,
            "mark_prefix_sent is monotonic: {} must not sit below the frozen boundary {}",
            count,
            self.sent_count
        );
        self.sent_count = count.max(self.sent_count).min(self.messages.len());
    }

    /// The store revision: bumped on the structural message changes, so
    /// cached consumers can tell when a previously-derived view is stale
    /// (contract 068). Scoped to this store instance — see the field doc.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Attempts to mutate a stored assistant message.
    ///
    /// Only an unsent `assistant` message is mutable: user / tool messages are
    /// the wire record and are never rewritten in place, and a sent message is
    /// frozen (contract 005 / 044).
    ///
    /// # Errors
    ///
    /// Returns an error when the message is frozen, is not an assistant
    /// message, or the index is out of range.
    pub fn try_mutate(&mut self, index: usize, content: String) -> Result<(), ImmutabilityError> {
        let message = self
            .messages
            .get_mut(index)
            .ok_or(ImmutabilityError::OutOfRange { index })?;
        if index < self.sent_count {
            return Err(ImmutabilityError::SentMessageImmutable { index });
        }
        if message.role != "assistant" {
            return Err(ImmutabilityError::NotAssistant { index });
        }
        message.content = Some(content);
        // A mutated assistant message is a plain text reply: any stale
        // tool-call announcement is dropped so the message can re-enter the
        // request without dangling tool calls (contract 005, the immutability
        // boundary this API exercises; review CTX-17, batch 4b).
        message.tool_calls = None;
        // The reasoning replay goes WITH the calls (batch 4c2, third-party
        // review CTX-14): reasoning_content is a tool-call-message field
        // (contract 136 — "never set on plain rounds"), and a mutated
        // assistant message is a plain text reply by definition. Keeping
        // the chain made the next request carry reasoning_content on a
        // call-less assistant, the shape the deepseek thinking contract
        // rejects.
        message.reasoning_content = None;
        self.revision += 1;
        Ok(())
    }

    /// Removes or trims tool-call announcements that lost tool results.
    ///
    /// A whole-turn timeout can drop the tool-execution segment after an
    /// `assistant_tool_calls` message was pushed but before its `tool` results
    /// were backfilled, leaving an unsent announcement with dangling calls. The
    /// next request would send tool calls with no matching tool messages
    /// (provider 400, permanent). Three outcomes, so the store ALWAYS stays
    /// well-formed (contract 005 revision 2026-09-26):
    ///
    /// - fully answered: untouched;
    /// - zero results backfilled: a content-less announcement is removed, one
    ///   carrying assistant text keeps the text with its calls cleared
    ///   (contract 005 revision — the timeout-orphan chain this doc
    ///   describes; 064 pins the resume-time frozen face and bounds this
    ///   prune's unsent-only semantics — review CTX-17/F5, batch 4b);
    /// - PARTIAL backfill (a pre-tool-use hook denial landed, the rest of the
    ///   batch was lost to the timeout): the announcement's `tool_calls` are
    ///   REWRITTEN to the backfilled subset — text is kept — so no `tool`
    ///   message ever loses its assistant carrier. This is the resolution the
    ///   resume path applies (contract 064: keep the resolved calls). Scope
    ///   note (2026-09-26 review revision F5): the 064 pairing invariant
    ///   holds for every store leaving this function ON THE CONTIGUOUS-RUN
    ///   SHAPES the execution segment produces — the repair reads each
    ///   announcement's immediately-following `tool` run, and backfilled ids
    ///   are counted DISTINCTLY (a duplicated result for one call cannot
    ///   mask another unanswered call). A `tool` result separated from its
    ///   announcement by a non-tool message is outside this repair's scope;
    ///   no production push path produces that shape.
    pub fn prune_orphaned_tool_calls(&mut self) -> Vec<usize> {
        // Orphans live only AT OR ABOVE the sent boundary (batch 4c2,
        // third-party review CTX-11): the prefix below `sent_count` is
        // frozen and was pruned clean before it froze, so every preflight
        // re-scan started at index 0 and re-walked the whole sent history
        // for nothing — O(sent prefix) per turn on a long session, forever.
        // The scan starts at the boundary; the ORIGINAL-index bookkeeping
        // below is unaffected (indices were always absolute).
        let mut index = self.sent_count;
        let mut changed = false;
        // The ORIGINAL indices of the removed messages, ascending (2026-09-25
        // review revision AG-5): every removal shifts the remaining tail
        // left by one, so an element found at scan position `index` originally
        // sat at `index + removed_so_far`. The caller feeds these to the
        // collapse store's coordinate shift — spans must track the store's
        // shape, not silently go stale.
        let mut removed = Vec::new();
        while index < self.messages.len() {
            // Ids only on the scan path: the full `ToolCall` payloads
            // (arguments included) are cloned ONLY in the partial-backfill
            // rewrite arm below — cloning them per scanned message turned
            // the per-turn preflight into an O(store x payload) copy loop
            // (2026-09-26 review revision F4).
            let call_ids: Vec<String> = self.messages[index]
                .tool_calls
                .iter()
                .flatten()
                .map(|c| c.id.clone())
                .collect();
            // The DISTINCT ids the contiguous `tool` run actually backfilled.
            // A distinct count below the announcement's own call count marks
            // an orphan — counting messages instead of ids let a duplicated
            // `tool(a)` result hide a dangling `b` (revision F5).
            let mut backfilled_ids: Vec<String> = Vec::new();
            for id in self.messages[index + 1..]
                .iter()
                .take_while(|m| m.role == "tool")
                .filter_map(|m| m.tool_call_id.clone())
            {
                if call_ids.contains(&id) && !backfilled_ids.contains(&id) {
                    backfilled_ids.push(id);
                }
            }
            let is_orphan = index >= self.sent_count
                && self.messages[index].role == "assistant"
                && backfilled_ids.len() < call_ids.len();
            if !is_orphan {
                index += 1;
                continue;
            }
            if backfilled_ids.is_empty() {
                // Zero results: drop a bare announcement, keep text with the
                // calls cleared (contract 005 revision; 064 bounds the
                // unsent-only semantics — review CTX-17/F5, batch 4b).
                // Removals only ever sit at or
                // above the sent boundary (`is_orphan` requires
                // `index >= sent_count`), so the boundary never moves.
                if self.messages[index].content.is_some() {
                    self.messages[index].tool_calls = None;
                    // Same CTX-14 face as try_mutate: a kept-text orphan is
                    // a plain reply now — the chain replay goes with the
                    // calls.
                    self.messages[index].reasoning_content = None;
                    changed = true;
                    index += 1;
                } else {
                    self.messages.remove(index);
                    removed.push(index + removed.len());
                    changed = true;
                }
            } else {
                // Partial backfill: rewrite the announcement to the matched
                // subset (original call order) so every surviving `tool`
                // message keeps its carrier; text, if any, is kept.
                let matched: Vec<shadow_provider::ToolCall> = self.messages[index]
                    .tool_calls
                    .iter()
                    .flatten()
                    .filter(|c| backfilled_ids.contains(&c.id))
                    .cloned()
                    .collect();
                self.messages[index].tool_calls = Some(matched);
                changed = true;
                index += 1;
            }
        }
        if changed {
            self.revision += 1;
        }
        // CTX-12 (批4c1): the same 064 pairing invariant the resume
        // reconstruction asserts (shadow-cli `well_formed_tool_pairs`), pinned
        // on the live prune path too — a future store shape that strands an
        // unanswered call must fail HERE, not at the next provider round as
        // an upstream 400. Scoped to the unsent tail, the region this repair
        // owns: orphans were removed, cleared or subset-rewritten above, so
        // every surviving announcement keeps its carriers. The frozen prefix
        // is exempt (064 keeps those calls verbatim).
        debug_assert!(
            self.messages[self.sent_count..]
                .iter()
                .enumerate()
                .all(|(offset, message)| {
                    let Some(calls) = &message.tool_calls else {
                        return true;
                    };
                    if calls.is_empty() {
                        return true;
                    }
                    let index = self.sent_count + offset;
                    let answered: std::collections::HashSet<&str> = self.messages[index + 1..]
                        .iter()
                        .take_while(|m| m.role == "tool")
                        .filter_map(|m| m.tool_call_id.as_deref())
                        .collect();
                    calls.iter().all(|call| answered.contains(call.id.as_str()))
                }),
            "the unsent tail must pair every assistant tool call with its results after pruning"
        );
        removed
    }

    /// The stored messages.
    #[must_use]
    pub fn get(&self) -> &[ChatMessage] {
        &self.messages
    }

    /// The number of messages frozen into the wire prefix (contract 104). The
    /// tail beyond this boundary is unsent and must never be folded into a
    /// compaction summary — the auto-compaction driver reads it to preserve
    /// the just-injected user prompt as the final turn of the round.
    #[must_use]
    pub fn sent_count(&self) -> usize {
        self.sent_count
    }

    /// The unsent message tail (indices `[sent_count..)`), the single read
    /// point for the not-yet-frozen messages. Compaction inputs split at this
    /// boundary; a user prompt injected for the current turn lives here until
    /// the provider request freezes it (contract 104).
    #[must_use]
    pub fn unsent(&self) -> &[ChatMessage] {
        &self.messages[self.sent_count..]
    }
}

/// The frozen wire prefix for one session: the system prompt, the tool-schema
/// cache, the latch table and the context budget.
///
/// Named for what it guarantees rather than `Manager` (M-CONCISE-NAMES): every
/// code manages something, so the moniker adds no information. The single
/// property this type exists to keep is that the bytes sent upstream are
/// STABLE — the prompt freezes once (contract 005), the schema is compared
/// byte-for-byte instead of re-serialized (contract 039), and the latches
/// record the values the prefix was built from (contract 104).
#[derive(Debug)]
pub struct PrefixLedger {
    system_prompt: Arc<RwLock<Option<String>>>,
    current_date: DateTime<Utc>,
    schema_cache: Arc<RwLock<Option<Vec<u8>>>>,
    latches: Latch,
    budget: ContextBudget,
}

impl PrefixLedger {
    /// Creates a ledger from the RESOLVED session pair (contract 144): the
    /// context window and the model's resolved output ceiling, both feeding
    /// [`ContextBudget::new`].
    #[must_use]
    pub fn new(context_window: u64, max_output_tokens: u64) -> Self {
        Self {
            system_prompt: Arc::new(RwLock::new(None)),
            current_date: Utc::now(),
            schema_cache: Arc::new(RwLock::new(None)),
            latches: Latch::default(),
            budget: ContextBudget::new(context_window, max_output_tokens),
        }
    }

    /// Freezes the system prompt. A second call is a no-op: the prompt is
    /// session-frozen (contract 005).
    pub fn set_system_prompt(&self, prompt: String) {
        let mut slot = shadow_protocol::lock::write_verified_shared(&self.system_prompt);
        if slot.is_none() {
            *slot = Some(prompt);
        }
    }

    /// Rebuilds the system prompt after a toolset change, replacing it.
    pub fn rebuild_system_prompt(&self, prompt: String) {
        *shadow_protocol::lock::write_verified_shared(&self.system_prompt) = Some(prompt);
    }

    /// The frozen system prompt, if set.
    #[must_use]
    pub fn system_prompt(&self) -> Option<String> {
        shadow_protocol::lock::read_verified_shared(&self.system_prompt).clone()
    }

    /// The session-frozen current date; never drifts across turns.
    #[must_use]
    pub fn current_date(&self) -> DateTime<Utc> {
        self.current_date
    }

    /// Byte-equality cache over the caller-serialized tool schema: unchanged
    /// bytes return the stored copy, a changed toolset replaces the entry.
    ///
    /// Serialization itself happens once per session in
    /// `AgentLoop::schema_memo` (contract 039; 005 revision 2026-09-26) —
    /// this layer never serializes, it only compares bytes.
    ///
    /// There is deliberately NO `wire_prefix` accessor here (review CTX-10,
    /// batch 4b retirement): the fingerprint face is
    /// `AgentLoop::prefix_fingerprint` — system_prompt + tool_schema +
    /// model + latches + conversation node, NO current date — and no
    /// production request is built from a PrefixLedger-side concatenation.
    #[must_use]
    pub fn tool_schema(&self, schema: &[u8]) -> Vec<u8> {
        let mut cache = shadow_protocol::lock::write_verified_shared(&self.schema_cache);
        match cache.as_deref() {
            Some(cached) if cached == schema => cached.to_vec(),
            _ => {
                *cache = Some(schema.to_vec());
                schema.to_vec()
            }
        }
    }

    /// Locks a mutable flag (feature switches, beta headers).
    #[must_use]
    pub fn latch(&self, key: &str, value: &str) -> String {
        self.latches.lock(key, value)
    }

    /// Overwrites a tracked flag (contract 190): unlike `latch`'s
    /// first-write-wins, a tracking flag may legitimately flip many times in
    /// one session — each flip re-writes the same values table, so the
    /// fingerprint's `latches` section changes and a cache break attributes
    /// to `LatchFlipped` instead of `ServerSide`.
    pub fn latch_override(&self, key: &str, value: &str) {
        self.latches.set(key, value);
    }

    /// The latched value for `key`, if any.
    #[must_use]
    pub fn latched(&self, key: &str) -> Option<String> {
        self.latches.get(key)
    }

    /// Resets all latched flags (`/clear` only). `/compact` deliberately
    /// RETAINS the latch table (contract 005 revision 2026-09-12): the flags
    /// keep riding the request bytes across compaction, so resetting would
    /// flip the fingerprint's `latches` section back to the empty-set hash
    /// and misattribute every later break against the pre-compaction
    /// baseline to `LatchFlipped`. The gating lives in
    /// `AgentLoop::end_session_compact`.
    pub fn reset_latches(&self) {
        self.latches.reset();
    }

    /// A hash over the currently latched session-variable flags, so a latch
    /// flip between turns changes the prefix fingerprint and is attributed as
    /// `LatchFlipped` instead of `ServerSide` (contract 051; review CTX-17,
    /// batch 4b).
    #[must_use]
    pub fn latches_hash(&self) -> u64 {
        self.latches.values_hash()
    }

    /// The configured budget.
    #[must_use]
    pub fn budget(&self) -> ContextBudget {
        self.budget
    }

    /// True when `used_tokens` crosses the auto-compaction threshold.
    #[must_use]
    pub fn over_threshold(&self, used_tokens: u64) -> bool {
        self.budget.over_threshold(used_tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextBudget, ImmutabilityError, Latch, MessageStore, PrefixLedger};
    use shadow_provider::ChatMessage;

    fn sample_schema() -> Vec<u8> {
        serde_json::json!({
            "tools": [ { "type": "function", "function": { "name": "read" } } ]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn test_system_prompt_frozen_in_session() {
        let manager = PrefixLedger::new(128_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
        manager.set_system_prompt("v1".to_owned());
        // A second set is a no-op.
        manager.set_system_prompt("v2".to_owned());
        assert_eq!(manager.system_prompt().as_deref(), Some("v1"));
        // currentDate does not drift across turns of the same manager.
        let d1 = manager.current_date();
        let d2 = manager.current_date();
        assert_eq!(d1, d2);
    }

    #[test]
    fn test_latch_locks_flags() {
        let latch = Latch::default();
        assert_eq!(latch.lock("beta.header", "on"), "on");
        // A flip attempt is ignored.
        assert_eq!(latch.lock("beta.header", "off"), "on");
        assert_eq!(latch.get("beta.header").as_deref(), Some("on"));
        // `/clear` resets the table (`/compact` deliberately retains it,
        // contract 005 revision 2026-09-12); `reset()` is the primitive
        // `end_session_compact(true)` invokes on the clear path.
        latch.reset();
        assert_eq!(latch.lock("beta.header", "off"), "off");
    }

    #[test]
    fn test_tool_schema_serialized_once() {
        let manager = PrefixLedger::new(128_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
        let schema = sample_schema();
        let a = manager.tool_schema(&schema);
        let b = manager.tool_schema(&schema);
        assert_eq!(a, b);
        // JSON key order is fixed by construction.
        let text = String::from_utf8(a).expect("utf8");
        assert!(text.contains("\"tools\""));
    }

    #[test]
    fn test_assistant_message_immutable() {
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "hi"));
        store.push(ChatMessage::text("assistant", "hello"));
        store.mark_sent();
        let err = store
            .try_mutate(1, "mutated".to_owned())
            .expect_err("frozen");
        assert!(matches!(
            err,
            ImmutabilityError::SentMessageImmutable { .. }
        ));
        assert_eq!(
            store.get()[1].content.as_deref(),
            Some("hello"),
            "frozen content unchanged"
        );
    }

    #[test]
    fn test_timeout_store_recoverable_via_mutate() {
        // An orphaned assistant_tool_calls message (tool-call announcement
        // with no tool results, left by a dropped execution segment) is
        // recovered via try_mutate: content is replaced and the dangling calls
        // are cleared so the message can re-enter the request (contract 052).
        let mut store = MessageStore::new();
        store.push(ChatMessage::assistant_tool_calls(
            None,
            vec![shadow_provider::ToolCall {
                id: "call-1".to_owned(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        store
            .try_mutate(0, "recovered".to_owned())
            .expect("unsent assistant mutates");
        assert_eq!(store.get()[0].content.as_deref(), Some("recovered"));
        assert!(
            store.get()[0].tool_calls.is_none(),
            "mutating clears the dangling tool-call announcement"
        );
    }

    #[test]
    fn test_prune_drops_stale_reasoning_replay() {
        // Batch 4c2 (third-party review CTX-14): reasoning_content is a
        // tool-call-message field (contract 136 — never set on plain
        // rounds). An orphan whose text survives drops the chain replay
        // together with the calls, or the next request carries
        // reasoning_content on a call-less assistant — the shape the
        // deepseek thinking contract rejects.
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "go"));
        store.push(ChatMessage {
            reasoning_content: Some("chain".to_owned()),
            ..ChatMessage::assistant_tool_calls(
                Some("partial reply".to_owned()),
                vec![shadow_provider::ToolCall {
                    id: "call-9".to_owned(),
                    r#type: "function".to_owned(),
                    function: shadow_provider::ToolCallFunction {
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                }],
            )
        });
        store.prune_orphaned_tool_calls();
        let kept = store
            .get()
            .iter()
            .find(|m| m.content.as_deref() == Some("partial reply"))
            .expect("text-bearing orphan kept");
        assert!(kept.tool_calls.is_none(), "calls cleared");
        assert!(
            kept.reasoning_content.is_none(),
            "the stale replay goes with the calls"
        );
    }

    #[test]
    fn test_try_mutate_drops_stale_reasoning_replay() {
        // Same CTX-14 face on the try_mutate arm: a mutated assistant
        // message is a plain text reply — the calls AND the chain replay go.
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "go"));
        store.push(ChatMessage {
            reasoning_content: Some("chain".to_owned()),
            ..ChatMessage::assistant_tool_calls(
                Some("old".to_owned()),
                vec![shadow_provider::ToolCall {
                    id: "call-8".to_owned(),
                    r#type: "function".to_owned(),
                    function: shadow_provider::ToolCallFunction {
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                }],
            )
        });
        store
            .try_mutate(1, "rewritten".to_owned())
            .expect("mutates");
        let kept = &store.get()[1];
        assert_eq!(kept.content.as_deref(), Some("rewritten"));
        assert!(kept.tool_calls.is_none());
        assert!(kept.reasoning_content.is_none());
    }

    #[test]
    fn test_prune_scan_starts_at_sent_boundary() {
        // Batch 4c2 (third-party review CTX-11): the frozen prefix cannot
        // hold an orphan — it was pruned clean before it froze — so the
        // preflight scan starts at `sent_count` instead of re-walking the
        // whole sent history every turn. Structural: the skip has no
        // black-box observation.
        let source =
            std::fs::read_to_string(format!("{}/src/context/mod.rs", env!("CARGO_MANIFEST_DIR")))
                .expect("source readable");
        let scan = source
            .split("pub fn prune_orphaned_tool_calls")
            .nth(1)
            .and_then(|rest| rest.split("\n    pub fn ").next())
            .unwrap_or("");
        assert!(
            scan.contains("let mut index = self.sent_count;"),
            "the scan starts at the boundary: {scan}"
        );
    }

    #[test]
    fn test_latch_rejects_empty_keys_at_table() {
        // Batch 4c2 (third-party review CTX-13): the empty key never enters
        // the table — the AgentLoop face rejects it with a typed error, and
        // the table itself makes the dirty write unrepresentable.
        let latch = Latch::default();
        assert_eq!(latch.lock("", "x"), "x", "an empty key echoes the value");
        latch.set("", "y");
        assert_eq!(latch.get(""), None, "no dirty entry lands");
        assert_eq!(latch.lock("", "echo"), "echo");
        assert_eq!(latch.lock("real", "v"), "v");
        assert_eq!(latch.get("real").as_deref(), Some("v"));
    }

    #[test]
    fn test_prune_orphaned_tool_calls() {
        // A content-less orphaned announcement is removed; one carrying text
        // keeps its text with the calls cleared (contract 052).
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "go"));
        store.push(ChatMessage::assistant_tool_calls(
            None,
            vec![shadow_provider::ToolCall {
                id: "call-1".to_owned(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        store.push(ChatMessage::assistant_tool_calls(
            Some("partial reply".to_owned()),
            vec![shadow_provider::ToolCall {
                id: "call-2".to_owned(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        // A well-formed call with its tool result is untouched.
        store.push(ChatMessage::assistant_tool_calls(
            None,
            vec![shadow_provider::ToolCall {
                id: "call-3".to_owned(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        store.push(ChatMessage::tool_result("call-3", "done"));

        store.prune_orphaned_tool_calls();

        // The content-less announcement (call-1) was removed; the text-bearing
        // one (call-2) keeps its text but drops its calls; the well-formed
        // pair (call-3 + result) is unchanged.
        assert!(
            !store.get().iter().any(|m| m
                .tool_calls
                .as_ref()
                .is_some_and(|calls| { calls.iter().any(|c| c.id == "call-1") })),
            "the content-less orphaned announcement (call-1) is removed"
        );
        let partial = store
            .get()
            .iter()
            .find(|m| m.content.as_deref() == Some("partial reply"))
            .expect("text-bearing announcement kept");
        assert!(partial.tool_calls.is_none(), "its calls are cleared");
        let well_formed = store
            .get()
            .iter()
            .find(|m| m.tool_calls.as_ref().is_some_and(|c| !c.is_empty()))
            .expect("the call with a result is kept");
        assert_eq!(well_formed.content.as_deref(), None);
        assert!(
            store.get().iter().any(|m| m.role == "tool"),
            "the tool result is kept"
        );
    }

    #[test]
    fn test_context_over_threshold_compacts() {
        let manager = PrefixLedger::new(128_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
        let budget = manager.budget();
        // effective = 128k - 20k = 108k; threshold = 108k - 13k = 95k.
        assert_eq!(budget.effective_window, 108_000);
        assert_eq!(budget.autocompact_threshold, 95_000);
        assert!(!manager.over_threshold(94_000));
        assert!(manager.over_threshold(95_000));
        assert!(manager.over_threshold(200_000));
    }

    #[test]
    fn test_budget_constants() {
        let budget = ContextBudget::new(64_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
        assert!(budget.effective_window < 64_000);
        assert!(budget.autocompact_threshold < budget.effective_window);
        assert_eq!(budget.output_reserve, super::OUTPUT_RESERVE);
    }

    /// The 064 pairing invariant, asserted over a whole store: every
    /// assistant message carrying non-empty `tool_calls` is followed by a
    /// contiguous `tool` run covering ALL of its call ids, AND every `tool`
    /// message keeps a carrier announcement (CTX-16, 批4c1: the reverse face
    /// the 064 doc promises — a dangling tool result is as broken a wire
    /// shape as a dangling call).
    fn assert_wellformed(store: &MessageStore) {
        let messages = store.get();
        for (index, message) in messages.iter().enumerate() {
            let Some(calls) = message.tool_calls.as_ref() else {
                continue;
            };
            if calls.is_empty() {
                continue;
            }
            let covered: Vec<&str> = messages[index + 1..]
                .iter()
                .take_while(|m| m.role == "tool")
                .filter_map(|m| m.tool_call_id.as_deref())
                .collect();
            for call in calls {
                assert!(
                    covered.contains(&call.id.as_str()),
                    "call {} has no matching tool message",
                    call.id
                );
            }
        }
        let announced: std::collections::HashSet<&str> = messages
            .iter()
            .filter_map(|m| m.tool_calls.as_ref())
            .flatten()
            .map(|c| c.id.as_str())
            .collect();
        for message in messages {
            if message.role != "tool" {
                continue;
            }
            if let Some(id) = message.tool_call_id.as_deref() {
                assert!(
                    announced.contains(id),
                    "tool result {id} has no carrier announcement"
                );
            }
        }
    }

    #[test]
    fn test_prune_partial_backfill_keeps_wellformed() {
        // Partial backfill (a hook denial landed, the rest of the batch was
        // lost to a whole-turn timeout): the announcement must be REWRITTEN
        // to the backfilled subset — a carrier-less tool message must never
        // survive (contract 005 revision 2026-09-26; resume-path parity,
        // contract 064).
        let call = |id: &str| shadow_provider::ToolCall {
            id: id.to_owned(),
            r#type: "function".to_owned(),
            function: shadow_provider::ToolCallFunction {
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            },
        };
        // Content-less announcement: bare subset kept, tool(a) keeps carrier.
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "go"));
        store.push(ChatMessage::assistant_tool_calls(
            None,
            vec![call("a"), call("b")],
        ));
        store.push(ChatMessage::tool_result("a", "denied: policy"));
        store.prune_orphaned_tool_calls();
        assert_wellformed(&store);
        let calls = store.get()[1].tool_calls.as_ref().expect("subset kept");
        assert_eq!(calls.len(), 1, "the unmatched call is dropped");
        assert_eq!(calls[0].id, "a");
        assert_eq!(store.get()[2].tool_call_id.as_deref(), Some("a"));

        // Text-bearing announcement: BOTH the text and the subset survive.
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "go"));
        store.push(ChatMessage::assistant_tool_calls(
            Some("partial reply".to_owned()),
            vec![call("a"), call("b")],
        ));
        store.push(ChatMessage::tool_result("a", "denied: policy"));
        store.prune_orphaned_tool_calls();
        assert_wellformed(&store);
        assert_eq!(store.get()[1].content.as_deref(), Some("partial reply"));
        let calls = store.get()[1].tool_calls.as_ref().expect("subset kept");
        assert_eq!(
            calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );

        // A duplicated result for one call must not mask the other
        // unanswered call: backfilled ids count DISTINCTLY, so the doubled
        // `tool(a)` cannot hide the dangling `b` (revision F5).
        let mut store = MessageStore::new();
        store.push(ChatMessage::text("user", "go"));
        store.push(ChatMessage::assistant_tool_calls(
            None,
            vec![call("a"), call("b")],
        ));
        store.push(ChatMessage::tool_result("a", "denied: policy"));
        store.push(ChatMessage::tool_result("a", "denied: policy"));
        store.prune_orphaned_tool_calls();
        assert_wellformed(&store);
        let calls = store.get()[1].tool_calls.as_ref().expect("subset kept");
        assert_eq!(calls.len(), 1, "the duplicate did not mask call b");
        assert_eq!(calls[0].id, "a");
    }

    #[test]
    fn test_budget_reserve_follows_max_output() {
        // CC-true reserve (contract 144 revision 2026-09-26):
        // min(resolved max output, 20k). Both sides read the capability
        // table — no local literals.
        use shadow_provider::ProviderCapability;
        // The fixture constant mirrors the capability table — the two cannot
        // drift silently.
        assert_eq!(
            ContextBudget::TEST_MAX_OUTPUT_TOKENS,
            ProviderCapability::deepseek().max_output_tokens
        );
        let deepseek = ContextBudget::new(
            ProviderCapability::deepseek().context_window,
            ProviderCapability::deepseek().max_output_tokens,
        );
        assert_eq!(deepseek.effective_window, 980_000);
        assert_eq!(deepseek.autocompact_threshold, 967_000);
        let openai = ContextBudget::new(
            ProviderCapability::openai().context_window,
            ProviderCapability::openai().max_output_tokens,
        );
        assert_eq!(openai.effective_window, 111_616);
        assert_eq!(openai.autocompact_threshold, 98_616);
    }

    #[test]
    fn test_minimum_window_floor_rejects_degenerate_budget() {
        // Below the floor the threshold arithmetic lands at zero: every turn
        // would auto-compact (contract 144 revision 2026-09-26).
        let err = ContextBudget::ensure_supported_window(10_000, 16_384)
            .expect_err("below the openai-family floor");
        assert_eq!(err.context_window, 10_000);
        assert_eq!(err.floor, 29_384);
        let message = err.to_string();
        assert!(message.contains("10000"), "actual value in message");
        assert!(message.contains("29384"), "required minimum in message");
        // The floor rides the output cap: >=20k-output families floor at 33k.
        assert_eq!(ContextBudget::minimum_supported_window(16_384), 29_384);
        assert_eq!(
            ContextBudget::minimum_supported_window(ContextBudget::TEST_MAX_OUTPUT_TOKENS),
            33_000
        );
        ContextBudget::ensure_supported_window(29_385, 16_384).expect("just above the floor");
        ContextBudget::ensure_supported_window(128_000, 16_384).expect("openai default window");
        ContextBudget::ensure_supported_window(1_000_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS)
            .expect("deepseek defaults");
    }

    #[test]
    fn test_schema_cache_hit_no_rebuild() {
        // The tool schema is serialized once per session: repeated requests
        // with the same toolset hit the cache and return the stored bytes
        // without recomputation (contract 039). The request-prefix face
        // those bytes feed is pinned by the request-capture guards in
        // `agent` (005 revision CTX-3) — this layer pins the cache only,
        // `wire_prefix` retired with batch 4b CTX-10.
        let manager = PrefixLedger::new(128_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
        let schema = sample_schema();
        let first = manager.tool_schema(&schema);
        let second = manager.tool_schema(&schema);
        let third = manager.tool_schema(&schema);
        assert_eq!(first, second, "second request is a cache hit");
        assert_eq!(second, third);
    }

    #[test]
    fn test_schema_cache_invalidates_on_toolset_change() {
        // A changed toolset produces different schema bytes: the cache entry
        // is replaced, never stale (contract 039).
        let manager = PrefixLedger::new(128_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
        manager.set_system_prompt("You are shadow.".to_owned());
        let schema_a = sample_schema();
        let cached_a = manager.tool_schema(&schema_a);
        let schema_b = serde_json::json!({ "tools": [ { "type": "function", "function": { "name": "edit" } } ] })
            .to_string()
            .into_bytes();
        let cached_b = manager.tool_schema(&schema_b);
        assert_ne!(
            cached_a, cached_b,
            "toolset change replaces the cache entry"
        );
        // Returning to the original toolset yields the original cached bytes.
        assert_eq!(manager.tool_schema(&schema_a), schema_a);
        assert_eq!(manager.tool_schema(&schema_b), schema_b);
    }
}
