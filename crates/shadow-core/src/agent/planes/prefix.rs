//! Cluster B — the conversation-and-prefix plane ([`PrefixState`]).
//!
//! The conversation itself plus every memo that keeps the wire prefix
//! byte-stable: the message store, the prefix manager, the serialized tool
//! table and the two session-frozen snapshots (environment, local date).
//!
//! Two invariants justify a type rather than five fields:
//!
//! 1. **The frozen memos never re-collect.** They are write-once for the
//!    session (contract 158 / 206): re-collecting would let an on-disk change
//!    flip a session-stable field mid-session and break the frozen prefix,
//!    which is the repo's first law. Collection therefore lives behind
//!    [`PrefixState::frozen_environment`] / [`PrefixState::frozen_date`],
//!    which take the collector as a closure — the only caller that may pass a
//!    fresh collection is [`PrefixState::recollect_environment`], the
//!    contract-230 `/cd` exception, so the exception is named once instead of
//!    being an ordinary-looking assignment any face could copy.
//! 2. **A store replacement resets the derived faces.** Rebuilding the store
//!    invalidates the tool-schema memo's conversation reading (contract 066 /
//!    068) and any request memo. [`PrefixState::replace_store`] is the only
//!    replacement point, so no round can forget one half.

use std::sync::Arc;
use std::sync::RwLock;

use shadow_provider::ChatMessage;

use crate::context::{ContextManager, MessageStore};
use crate::prompt::SessionPromptContext;

use super::super::SessionDateSlot;

/// The loop's conversation-and-prefix state (cluster B).
#[derive(Debug)]
pub(crate) struct PrefixState {
    /// The conversation store (contract 005 / 039: assistant messages freeze
    /// once sent).
    messages: MessageStore,
    /// The prefix-stability manager: system prompt, latches, budget and the
    /// tool-schema byte cache.
    context_manager: Arc<ContextManager>,
    /// The serialized tool table, computed once per session (contract 039).
    schema_memo: Arc<RwLock<Option<Vec<u8>>>>,
    /// The session-frozen environment snapshot (contract 158).
    environment_memo: Arc<RwLock<Option<SessionPromptContext>>>,
    /// The session-frozen LOCAL calendar day (review fix PR-3), shared with
    /// the subagent runtime so children freeze the SAME clock read.
    date_memo: SessionDateSlot,
}

impl PrefixState {
    /// A fresh plane around a budget-resolved prefix manager.
    pub(crate) fn new(context_manager: Arc<ContextManager>) -> Self {
        Self {
            messages: MessageStore::new(),
            context_manager,
            schema_memo: Arc::new(RwLock::new(None)),
            environment_memo: Arc::new(RwLock::new(None)),
            date_memo: Arc::new(RwLock::new(None)),
        }
    }

    /// The conversation store.
    pub(crate) fn messages(&self) -> &MessageStore {
        &self.messages
    }

    /// The conversation store, mutably (the append and boundary faces).
    pub(crate) fn messages_mut(&mut self) -> &mut MessageStore {
        &mut self.messages
    }

    /// The current conversation as a slice.
    pub(crate) fn conversation(&self) -> &[ChatMessage] {
        self.messages.get()
    }

    /// Replaces the conversation wholesale, re-arming the tail from `messages`.
    ///
    /// THE store-replacement point: every face that rebuilds the conversation
    /// (compaction rounds, resume restore, `/clear`, the alternation repair)
    /// goes through here, so the fresh store's revision starts at zero exactly
    /// once per replacement and no round can half-replace (contract 066 / 068).
    pub(crate) fn replace_store(&mut self, messages: impl IntoIterator<Item = ChatMessage>) {
        self.messages = MessageStore::new();
        for message in messages {
            self.messages.push(message);
        }
    }

    /// The prefix manager.
    pub(crate) fn manager(&self) -> &Arc<ContextManager> {
        &self.context_manager
    }

    /// Replaces the prefix manager (the `with_context_manager` builder and the
    /// budget rebuild — both assembly-time or budget-only).
    pub(crate) fn set_manager(&mut self, manager: Arc<ContextManager>) {
        self.context_manager = manager;
    }

    /// The serialized tool table, computing it once per session (contract
    /// 039): `serialize` runs only on a memo miss.
    pub(crate) fn schema_bytes(&self, serialize: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
        let mut memo = shadow_protocol::lock::write(&self.schema_memo);
        if let Some(bytes) = memo.as_ref() {
            return bytes.clone();
        }
        let bytes = serialize();
        *memo = Some(bytes.clone());
        bytes
    }

    /// Drops the schema memo: the next request re-serializes the (changed)
    /// tool table (the toolset-changed rebuild, contract 062).
    pub(crate) fn drop_schema_memo(&self) {
        *shadow_protocol::lock::write(&self.schema_memo) = None;
    }

    /// The session-frozen environment snapshot (contract 158): `collect` runs
    /// exactly once, on the first call.
    pub(crate) fn frozen_environment(
        &self,
        collect: impl FnOnce() -> SessionPromptContext,
    ) -> SessionPromptContext {
        shadow_protocol::lock::write(&self.environment_memo)
            .get_or_insert_with(collect)
            .clone()
    }

    /// Re-collects the environment snapshot for a NEW working directory: the
    /// ONE sanctioned write after the freeze (contract 230 `/cd`). Named for
    /// its exception status so a second caller has to mean it.
    pub(crate) fn recollect_environment(&self, context: SessionPromptContext) {
        *shadow_protocol::lock::write(&self.environment_memo) = Some(context);
    }

    /// The session-frozen LOCAL calendar day (review fix PR-3): `local_date`
    /// runs exactly once, on the first call.
    pub(crate) fn frozen_date(
        &self,
        local_date: impl FnOnce() -> chrono::NaiveDate,
    ) -> chrono::NaiveDate {
        let mut memo = shadow_protocol::lock::write(&self.date_memo);
        *memo.get_or_insert_with(local_date)
    }

    /// Mutable message access for tests that drive the store directly
    /// (seeding history, marking boundaries) — the production faces reach it
    /// only through the typed accessors above.
    #[cfg(test)]
    pub(crate) fn messages_test_mut(&mut self) -> &mut MessageStore {
        &mut self.messages
    }

    /// The date slot itself, shared with the subagent runtime so children
    /// freeze the same clock read.
    pub(crate) fn date_slot(&self) -> SessionDateSlot {
        Arc::clone(&self.date_memo)
    }
}
