//! Context / cache discipline (contract 005).
//!
//! Prefix-stability is the first law: the system prompt is frozen per session,
//! the tool schema is serialized once and cached, sent assistant messages are
//! immutable, and mutable flags are latched until `/clear` or `/compact`.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use shadow_provider::ChatMessage;
use thiserror::Error;

/// Context reserved for the compaction summary (contract 005).
pub const RESERVED_FOR_SUMMARY: u64 = 20_000;
/// Guard below the effective window that triggers auto-compaction.
pub const AUTOCOMPACT_GUARD: u64 = 13_000;
/// Output tokens reserved per request.
pub const OUTPUT_RESERVE: u64 = 4_000;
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
    /// Builds a budget for a model context window.
    #[must_use]
    pub fn new(context_window: u64) -> Self {
        let reserved = RESERVED_FOR_SUMMARY.min(context_window);
        let effective_window = context_window.saturating_sub(reserved);
        Self {
            context_window,
            effective_window,
            autocompact_threshold: effective_window.saturating_sub(AUTOCOMPACT_GUARD),
            output_reserve: OUTPUT_RESERVE,
        }
    }

    /// True when the used tokens sit at or above the auto-compaction threshold.
    #[must_use]
    pub fn over_threshold(&self, used_tokens: u64) -> bool {
        used_tokens >= self.autocompact_threshold
    }
}

/// A latch: the first value written for a key sticks until reset.
#[derive(Debug, Default)]
pub struct Latch {
    values: RwLock<BTreeMap<String, String>>,
}

impl Latch {
    /// Returns the value for `key`, locking in `value` on first write.
    #[must_use]
    pub fn lock(&self, key: &str, value: &str) -> String {
        let mut values = self.values.write().expect("latch lock not poisoned");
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
        self.values
            .write()
            .expect("latch lock not poisoned")
            .insert(key.to_owned(), value.to_owned());
    }

    /// The current value for `key`, if latched.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<String> {
        self.values
            .read()
            .expect("latch lock not poisoned")
            .get(key)
            .cloned()
    }

    /// A deterministic hash over the latched key/value pairs (BTreeMap order),
    /// so a latch flip changes the prefix fingerprint and is attributable as
    /// `LatchFlipped` rather than falling into `ServerSide` (contract 052).
    #[must_use]
    pub fn values_hash(&self) -> u64 {
        let values = self.values.read().expect("latch lock not poisoned");
        let bytes = serde_json::to_vec(&*values).unwrap_or_default();
        shadow_protocol::fnv1a(&bytes)
    }

    /// Resets all latched flags (`/clear` / `/compact`).
    pub fn reset(&self) {
        self.values
            .write()
            .expect("latch lock not poisoned")
            .clear();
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
    /// Monotonic revision bumped on every structural change (push / mutate /
    /// prune). Consumers cache derived state keyed on this so they can detect
    /// a changed conversation without re-deriving it (contract 068).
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

    /// Freezes the first `count` messages (contract 112): an alternation
    /// gap-filler inserted below the sent boundary joins the frozen prefix
    /// while the live unsent prompt above it stays unsent — the whole-store
    /// [`Self::mark_sent`] cannot express that split, and freezing the live
    /// prompt would let a compaction round fold it into a summary (the
    /// truncating generator keeps the OLDEST prefix and would cut it).
    pub fn mark_prefix_sent(&mut self, count: usize) {
        self.sent_count = count.max(self.sent_count).min(self.messages.len());
    }

    /// The store revision: bumped on every structural change, so cached
    /// consumers can tell when a previously-derived view is stale (contract
    /// 068).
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
        // request without dangling tool calls (contract 052).
        message.tool_calls = None;
        self.revision += 1;
        Ok(())
    }

    /// Removes tool-call announcements that lost their tool results.
    ///
    /// A whole-turn timeout can drop the tool-execution segment after an
    /// `assistant_tool_calls` message was pushed but before its `tool` results
    /// were backfilled, leaving an unsent announcement with dangling calls. The
    /// next request would send tool calls with no matching tool messages
    /// (provider 400, permanent). A content-less announcement is removed; one
    /// carrying assistant text keeps the text with its calls cleared, so the
    /// reply is preserved and the request stays well-formed (contract 052).
    pub fn prune_orphaned_tool_calls(&mut self) -> Vec<usize> {
        let mut index = 0usize;
        let mut changed = false;
        // The ORIGINAL indices of the removed messages, ascending (2026-09-25
        // review revision AG-5): every removal shifts the remaining tail
        // left by one, so an element found at scan position `index` originally
        // sat at `index + removed_so_far`. The caller feeds these to the
        // collapse store's coordinate shift — spans must track the store's
        // shape, not silently go stale.
        let mut removed = Vec::new();
        while index < self.messages.len() {
            let call_ids: Vec<String> = self.messages[index]
                .tool_calls
                .as_ref()
                .map(|calls| calls.iter().map(|c| c.id.clone()).collect())
                .unwrap_or_default();
            // An announcement is orphaned when not every call it made has a
            // matching tool result immediately after it (the contiguous run of
            // `tool` messages the execution segment backfills).
            let is_orphan = index >= self.sent_count
                && self.messages[index].role == "assistant"
                && !call_ids.is_empty()
                && {
                    let backfilled = self.messages[index + 1..]
                        .iter()
                        .take_while(|m| m.role == "tool")
                        .filter(|m| {
                            m.tool_call_id
                                .as_ref()
                                .is_some_and(|id| call_ids.contains(id))
                        })
                        .count();
                    backfilled < call_ids.len()
                };
            if !is_orphan {
                index += 1;
                continue;
            }
            if self.messages[index].content.is_some() {
                self.messages[index].tool_calls = None;
                changed = true;
                index += 1;
            } else {
                self.messages.remove(index);
                removed.push(index + removed.len());
                changed = true;
                if index < self.sent_count {
                    self.sent_count -= 1;
                }
            }
        }
        if changed {
            self.revision += 1;
        }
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

/// Manages prefix stability, latches and budgeting for one session.
#[derive(Debug)]
pub struct ContextManager {
    system_prompt: Arc<RwLock<Option<String>>>,
    current_date: DateTime<Utc>,
    schema_cache: Arc<RwLock<Option<Vec<u8>>>>,
    latches: Latch,
    budget: ContextBudget,
}

impl ContextManager {
    /// Creates a manager for a model context window, pinning `current_date`.
    #[must_use]
    pub fn new(context_window: u64) -> Self {
        Self {
            system_prompt: Arc::new(RwLock::new(None)),
            current_date: Utc::now(),
            schema_cache: Arc::new(RwLock::new(None)),
            latches: Latch::default(),
            budget: ContextBudget::new(context_window),
        }
    }

    /// Freezes the system prompt. A second call is a no-op: the prompt is
    /// session-frozen (contract 005).
    pub fn set_system_prompt(&self, prompt: String) {
        let mut slot = self
            .system_prompt
            .write()
            .expect("prompt lock not poisoned");
        if slot.is_none() {
            *slot = Some(prompt);
        }
    }

    /// Rebuilds the system prompt after a toolset change, replacing it.
    pub fn rebuild_system_prompt(&self, prompt: String) {
        *self
            .system_prompt
            .write()
            .expect("prompt lock not poisoned") = Some(prompt);
    }

    /// The frozen system prompt, if set.
    #[must_use]
    pub fn system_prompt(&self) -> Option<String> {
        self.system_prompt
            .read()
            .expect("prompt lock not poisoned")
            .clone()
    }

    /// The session-frozen current date; never drifts across turns.
    #[must_use]
    pub fn current_date(&self) -> DateTime<Utc> {
        self.current_date
    }

    /// Returns the byte-stable tool schema, computing it once per toolset.
    ///
    /// A changed toolset (new `schema` bytes) invalidates the cache.
    #[must_use]
    pub fn tool_schema(&self, schema: &[u8]) -> Vec<u8> {
        let mut cache = self.schema_cache.write().expect("schema lock not poisoned");
        match cache.as_deref() {
            Some(cached) if cached == schema => cached.to_vec(),
            _ => {
                *cache = Some(schema.to_vec());
                schema.to_vec()
            }
        }
    }

    /// The byte-stable request prefix: system prompt + current date + tool
    /// schema. Identical across turns while nothing changes (contract 005).
    #[must_use]
    pub fn wire_prefix(&self, schema: &[u8]) -> Vec<u8> {
        let mut prefix = Vec::new();
        if let Some(prompt) = self.system_prompt() {
            prefix.extend_from_slice(prompt.as_bytes());
        }
        prefix.extend_from_slice(self.current_date.to_rfc3339().as_bytes());
        prefix.extend_from_slice(&self.tool_schema(schema));
        prefix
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
    /// `LatchFlipped` instead of `ServerSide` (contract 052).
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
    use super::{ContextBudget, ContextManager, ImmutabilityError, Latch, MessageStore};
    use shadow_provider::ChatMessage;

    fn sample_schema() -> Vec<u8> {
        serde_json::json!({
            "tools": [ { "type": "function", "function": { "name": "read" } } ]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn test_wire_prefix_bytes_stable_across_turns() {
        let manager = ContextManager::new(128_000);
        manager.set_system_prompt("You are shadow.".to_owned());
        let schema = sample_schema();
        let a = manager.wire_prefix(&schema);
        let b = manager.wire_prefix(&schema);
        let c = manager.wire_prefix(&schema);
        assert_eq!(a, b);
        assert_eq!(b, c);
    }

    #[test]
    fn test_system_prompt_frozen_in_session() {
        let manager = ContextManager::new(128_000);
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
    fn test_toolset_change_rebuilds_prefix() {
        let manager = ContextManager::new(128_000);
        manager.set_system_prompt("You are shadow.".to_owned());
        let schema_a = sample_schema();
        let prefix_a = manager.wire_prefix(&schema_a);
        // A changed toolset produces a different schema → rebuilt prefix.
        let schema_b = serde_json::json!({ "tools": [ { "type": "function", "function": { "name": "edit" } } ] })
            .to_string()
            .into_bytes();
        let prefix_b = manager.wire_prefix(&schema_b);
        assert_ne!(prefix_a, prefix_b);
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
        let manager = ContextManager::new(128_000);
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
        let manager = ContextManager::new(128_000);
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
        let budget = ContextBudget::new(64_000);
        assert!(budget.effective_window < 64_000);
        assert!(budget.autocompact_threshold < budget.effective_window);
        assert_eq!(budget.output_reserve, super::OUTPUT_RESERVE);
    }

    #[test]
    fn test_schema_cache_hit_no_rebuild() {
        // The tool schema is serialized once per session: repeated requests
        // with the same toolset hit the cache and return the stored bytes
        // without recomputation (contract 039).
        let manager = ContextManager::new(128_000);
        let schema = sample_schema();
        let first = manager.tool_schema(&schema);
        let second = manager.tool_schema(&schema);
        let third = manager.tool_schema(&schema);
        assert_eq!(first, second, "second request is a cache hit");
        assert_eq!(second, third);
        // The cached prefix built from those bytes is stable too.
        assert_eq!(
            manager.wire_prefix(&schema),
            manager.wire_prefix(&schema),
            "wire prefix reuses the cached schema"
        );
    }

    #[test]
    fn test_schema_cache_invalidates_on_toolset_change() {
        // A changed toolset produces different schema bytes and therefore a
        // different prefix: the cache entry is replaced, never stale
        // (contract 039).
        let manager = ContextManager::new(128_000);
        manager.set_system_prompt("You are shadow.".to_owned());
        let schema_a = sample_schema();
        let prefix_a = manager.wire_prefix(&schema_a);
        let schema_b = serde_json::json!({ "tools": [ { "type": "function", "function": { "name": "edit" } } ] })
            .to_string()
            .into_bytes();
        let prefix_b = manager.wire_prefix(&schema_b);
        assert_ne!(prefix_a, prefix_b, "toolset change rebuilds the prefix");
        // Returning to the original toolset yields the original cached bytes.
        assert_eq!(manager.tool_schema(&schema_a), schema_a);
    }
}
