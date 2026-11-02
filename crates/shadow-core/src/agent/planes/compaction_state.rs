//! Cluster E — the compaction-and-metering plane ([`CompactionState`]).
//!
//! The 19 fields the compaction face wrote back from seven different
//! branches (opt-core-agent §5.1). They fall into four groups, and each group
//! is here because its invariants only hold together:
//!
//! 1. **The round's inputs** — the driver, the file ledger and the summary
//!    path: what a round is executed against.
//! 2. **The head boundary and the priced anchor** — `rebuild_head_len`,
//!    `usage_anchor` and `anchor_savings_baseline`: produced where the shape
//!    is known exactly, consumed by micro-compaction's idle check and the ctx
//!    metering. They are dropped TOGETHER by [`CompactionState::drop_pricing`]
//!    because an anchor without its boundary prices the wrong face, which is
//!    exactly the double-count the 181 revision set out to kill.
//! 3. **The conversation node** — the sticky prefix fingerprint (contract 190
//!    batch 3b).
//! 4. **The collapse face** — the staged spans and their staging gates
//!    (contract 200).
//! 5. **The breaker and the live flag** — `auto_compact_failures` with its
//!    one-notice latch, the pending `compact-<n>` id and the TUI's
//!    `compaction_active` handle.
//!
//! ## The single finalizer's write set
//!
//! [`CompactionState::begin_round_reset`] and
//! [`CompactionState::finish_store_replacement`] are the two arms the B1
//! pipeline's finalizer calls: every compaction face ends in them, so no
//! branch can forget one derived field (the `/compact` copy that omitted the
//! collapse-store clear is the recorded instance of that failure class).

use std::sync::Arc;

use crate::compaction::FileState;
use crate::compaction::collapse::CollapseStore;

use super::super::OnceGate;

/// The usage anchor: the provider's own report paired with the covered store
/// length, retained across turns (contract 181 revision).
pub(crate) type UsageAnchor = (u64, u64, u64, usize);

/// The loop's compaction-and-metering state (cluster E).
#[derive(Debug)]
pub(crate) struct CompactionState {
    /// The production compaction driver (contract 102). `None` in loops that
    /// do not wire a compactor.
    compactor: Option<Arc<crate::compaction::Compactor>>,
    /// The file ledger a round restores from (contract 179).
    file_state: FileState,
    /// The session summary path the session-memory strategy consults.
    session_summary_path: Option<std::path::PathBuf>,
    /// The head-protected block length the last rebuild installed (contract
    /// 173 review fix) — PRIMARY source for micro-compaction's boundary.
    rebuild_head_len: Option<usize>,
    /// The durable usage anchor (contract 181 revision).
    usage_anchor: Option<UsageAnchor>,
    /// The collapse savings priced into the anchor when it was set (contract
    /// 200 batch 3b review C-14).
    anchor_savings_baseline: u64,
    /// The sticky prefix-fingerprint node (contract 190 batch 3b).
    conversation_node: u64,
    /// The anchored stable-prefix length feeding the node.
    conversation_anchor_len: usize,
    /// The rolling digest of `messages[..conversation_anchor_len]`.
    conversation_anchor_hash: u64,
    /// The staged collapse spans (contract 200): memory-only.
    collapse: CollapseStore,
    /// Whether the collapse face is installed on this loop (contract 200).
    collapse_enabled: bool,
    /// The span-summary model override (contract 200).
    collapse_model: Option<String>,
    /// The staging threshold override (contract 200).
    collapse_stage_tokens: Option<u64>,
    /// The LOCAL staging breaker (contract 200).
    collapse_summary_failures: u32,
    /// The one-shot drain transfer gate (contract 200).
    collapse_drained_this_turn: OnceGate,
    /// Consecutive failed AUTO-compaction rounds (contract 027 revision).
    auto_compact_failures: u32,
    /// Rounds the mid-turn gate has run in THIS turn (bounded by
    /// [`crate::compaction::MAX_MID_TURN_ROUNDS`]).
    mid_turn_rounds: u32,
    /// An automatic round already FAILED in THIS turn. A failure leaves the
    /// store untouched, so the next request is over the threshold again; a
    /// retry would re-dispatch the same doomed summary request and burn the
    /// session's three-failure budget inside one turn (breaker trips, all
    /// later compaction stops — the exact outage the breaker guards against).
    mid_turn_failed: bool,
    /// The one-notice breaker latch (contract 027 revision).
    auto_compact_breaker_notice: OnceGate,
    /// The announced `compact-<n>` id a pending manual round owns (contract
    /// 229 review fix).
    pending_compaction_turn: Option<String>,
    /// The TUI's live `compacting` flag (contract 027 revision 2026-09-29b).
    compaction_active: Arc<std::sync::atomic::AtomicBool>,
}

impl CompactionState {
    /// A fresh plane: no driver, no staged spans, the breaker closed.
    pub(crate) fn new() -> Self {
        Self {
            compactor: None,
            file_state: FileState::default(),
            session_summary_path: None,
            rebuild_head_len: None,
            usage_anchor: None,
            anchor_savings_baseline: 0,
            conversation_node: 0,
            conversation_anchor_len: 0,
            conversation_anchor_hash: 0,
            collapse: CollapseStore::new(),
            collapse_enabled: false,
            collapse_model: None,
            collapse_stage_tokens: None,
            collapse_summary_failures: 0,
            collapse_drained_this_turn: OnceGate::default(),
            auto_compact_failures: 0,
            mid_turn_rounds: 0,
            mid_turn_failed: false,
            auto_compact_breaker_notice: OnceGate::default(),
            pending_compaction_turn: None,
            compaction_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// The installed driver, if any.
    pub(crate) fn compactor(&self) -> Option<&Arc<crate::compaction::Compactor>> {
        self.compactor.as_ref()
    }

    /// A clone of the driver handle (`Arc`, so the round can hold it across
    /// the awaited execute phase without borrowing the loop).
    pub(crate) fn compactor_cloned(&self) -> Option<Arc<crate::compaction::Compactor>> {
        self.compactor.clone()
    }

    /// Installs the driver (`with_compactor` / the budget rebuild).
    pub(crate) fn set_compactor(&mut self, compactor: Option<Arc<crate::compaction::Compactor>>) {
        self.compactor = compactor;
    }

    /// Takes the driver out (the budget rebuild resizes it).
    pub(crate) fn take_compactor(&mut self) -> Option<Arc<crate::compaction::Compactor>> {
        self.compactor.take()
    }

    /// The file ledger a round restores from.
    pub(crate) fn file_state(&self) -> &FileState {
        &self.file_state
    }

    /// The file ledger, mutably (the outcome merge and the read tracker).
    pub(crate) fn file_state_mut(&mut self) -> &mut FileState {
        &mut self.file_state
    }

    /// Replaces the round inputs together (`set_compaction_inputs`): the file
    /// ledger and the summary path always travel as one pair, so a caller
    /// cannot install one and leave the other from the previous session.
    pub(crate) fn set_round_inputs(
        &mut self,
        file_state: FileState,
        session_summary_path: Option<std::path::PathBuf>,
    ) {
        self.file_state = file_state;
        self.session_summary_path = session_summary_path;
    }

    /// The session summary path.
    pub(crate) fn session_summary_path(&self) -> Option<&std::path::Path> {
        self.session_summary_path.as_deref()
    }

    /// A clone of the session summary path (the plan builders own theirs).
    pub(crate) fn session_summary_path_cloned(&self) -> Option<std::path::PathBuf> {
        self.session_summary_path.clone()
    }

    /// The recorded head boundary (contract 173 review fix).
    pub(crate) fn rebuild_head_len(&self) -> Option<usize> {
        self.rebuild_head_len
    }

    /// Records (or clears) the head boundary.
    pub(crate) fn set_rebuild_head_len(&mut self, head_len: Option<usize>) {
        self.rebuild_head_len = head_len;
    }

    /// The durable usage anchor.
    pub(crate) fn usage_anchor(&self) -> Option<UsageAnchor> {
        self.usage_anchor
    }

    /// Prices the anchor from a provider report (contract 181 revision) and
    /// re-snapshots the collapse savings it covers — ONE call, because an
    /// anchor set without its baseline subtracts the whole staged savings
    /// twice on the next projection.
    pub(crate) fn set_usage_anchor(&mut self, anchor: UsageAnchor, collapse_savings: u64) {
        self.usage_anchor = Some(anchor);
        self.anchor_savings_baseline = collapse_savings;
    }

    /// Widens the anchor's covered face by one message (the reply that just
    /// landed at the boundary): only when the anchor's covered length is
    /// exactly the pre-push tail, so a gap never over-covers.
    pub(crate) fn extend_usage_anchor(&mut self, store_len: usize) {
        let Some((hit, miss, completion, anchored)) = self.usage_anchor else {
            return;
        };
        if anchored == store_len - 1 {
            self.usage_anchor = Some((hit, miss, completion, anchored + 1));
        }
    }

    /// The collapse savings priced into the current anchor.
    pub(crate) fn anchor_savings_baseline(&self) -> u64 {
        self.anchor_savings_baseline
    }

    /// Drops the priced faces together: a store replacement voids both the
    /// anchor and the baseline it was priced with (and the head boundary when
    /// the caller says so). One method because a surviving half re-prices the
    /// wrong face.
    pub(crate) fn drop_pricing(&mut self) {
        self.usage_anchor = None;
        self.anchor_savings_baseline = 0;
    }

    /// The sticky prefix node (contract 190 batch 3b).
    pub(crate) fn conversation_node(&self) -> u64 {
        self.conversation_node
    }

    /// The anchored prefix state, as `(len, hash, node)`.
    pub(crate) fn conversation_anchor(&self) -> (usize, u64, u64) {
        (
            self.conversation_anchor_len,
            self.conversation_anchor_hash,
            self.conversation_node,
        )
    }

    /// Re-anchors the prefix node after the turn head's digest pass.
    pub(crate) fn set_conversation_anchor(&mut self, len: usize, hash: u64, node: u64) {
        self.conversation_anchor_len = len;
        self.conversation_anchor_hash = hash;
        self.conversation_node = node;
    }

    /// The staged collapse spans.
    pub(crate) fn collapse(&self) -> &CollapseStore {
        &self.collapse
    }

    /// The staged collapse spans, mutably (staging, draining, remapping).
    pub(crate) fn collapse_mut(&mut self) -> &mut CollapseStore {
        &mut self.collapse
    }

    /// Whether the collapse face is installed (contract 200 scope rule).
    pub(crate) fn collapse_enabled(&self) -> bool {
        self.collapse_enabled
    }

    /// The collapse settings as `(model override, staging threshold)`.
    pub(crate) fn collapse_settings(&self) -> (Option<&str>, Option<u64>) {
        (self.collapse_model.as_deref(), self.collapse_stage_tokens)
    }

    /// Installs the collapse face WITH its configuration as one atomic face
    /// (contract 200; the split pair is what let the rpc/serve/SDK entries
    /// stage on silent defaults).
    pub(crate) fn install_collapse(&mut self, settings: shadow_config::CollapseSettings) {
        self.collapse_enabled = true;
        self.collapse_model = settings.collapse_model;
        self.collapse_stage_tokens = settings.collapse_stage_tokens;
    }

    /// The staging threshold override.
    pub(crate) fn collapse_stage_tokens(&self) -> Option<u64> {
        self.collapse_stage_tokens
    }

    /// Whether the breaker-open notice shot is still available (test
    /// observability for the one-notice-per-trip rule).
    #[cfg(test)]
    pub(crate) fn breaker_notice_spent(&self) -> bool {
        self.auto_compact_breaker_notice.is_spent()
    }

    /// Seeds the AUTO breaker's failure count (tests that pin the trip
    /// boundary start one short of it).
    #[cfg(test)]
    pub(crate) fn set_auto_compact_failures(&mut self, failures: u32) {
        self.auto_compact_failures = failures;
    }

    /// Seeds the head boundary directly (tests that pin micro-compaction's
    /// boundary handling without running a full rebuild).
    #[cfg(test)]
    pub(crate) fn set_rebuild_head_len_test(&mut self, head_len: Option<usize>) {
        self.rebuild_head_len = head_len;
    }

    /// Seeds the usage anchor directly (tests that pin the projected-view
    /// arithmetic without a provider round).
    #[cfg(test)]
    pub(crate) fn set_usage_anchor_test(&mut self, anchor: UsageAnchor) {
        self.usage_anchor = Some(anchor);
    }

    /// Seeds the LOCAL staging breaker's failure count.
    #[cfg(test)]
    pub(crate) fn set_collapse_summary_failures(&mut self, failures: u32) {
        self.collapse_summary_failures = failures;
    }

    /// Overrides the collapse model / staging threshold (tests that pin the
    /// resolved-settings face).
    #[cfg(test)]
    pub(crate) fn set_collapse_overrides(
        &mut self,
        model: Option<String>,
        stage_tokens: Option<u64>,
    ) {
        self.collapse_model = model;
        self.collapse_stage_tokens = stage_tokens;
    }

    /// The LOCAL staging breaker's failure count (contract 200).
    pub(crate) fn collapse_summary_failures(&self) -> u32 {
        self.collapse_summary_failures
    }

    /// Counts one staging failure, returning the new count.
    pub(crate) fn note_collapse_failure(&mut self) -> u32 {
        self.collapse_summary_failures += 1;
        self.collapse_summary_failures
    }

    /// A successful stage clears the LOCAL breaker (contract 200).
    pub(crate) fn clear_collapse_failures(&mut self) {
        self.collapse_summary_failures = 0;
    }

    /// Re-arms the once-per-turn drain gate (the turn head).
    pub(crate) fn arm_collapse_drain(&mut self) {
        self.collapse_drained_this_turn.arm();
    }

    /// Takes the once-per-turn drain shot.
    pub(crate) fn take_collapse_drain(&mut self) -> bool {
        self.collapse_drained_this_turn.take()
    }

    /// Rounds the mid-turn gate has run in the current turn.
    pub(crate) fn mid_turn_rounds(&self) -> u32 {
        self.mid_turn_rounds
    }

    /// Counts one mid-turn round against this turn's budget.
    pub(crate) fn note_mid_turn_round(&mut self) {
        self.mid_turn_rounds += 1;
    }

    /// True when an automatic round already failed in this turn.
    pub(crate) fn mid_turn_failed(&self) -> bool {
        self.mid_turn_failed
    }

    /// Bars further automatic rounds in this turn after a failure.
    pub(crate) fn note_mid_turn_failure(&mut self) {
        self.mid_turn_failed = true;
    }

    /// Re-arms the mid-turn budget (each turn gets its own).
    pub(crate) fn reset_mid_turn_rounds(&mut self) {
        self.mid_turn_rounds = 0;
        self.mid_turn_failed = false;
    }

    /// The AUTO-compaction breaker's failure count (contract 027 revision).
    pub(crate) fn auto_compact_failures(&self) -> u32 {
        self.auto_compact_failures
    }

    /// Counts one failed AUTO round, returning the new count.
    pub(crate) fn note_auto_compact_failure(&mut self) -> u32 {
        self.auto_compact_failures += 1;
        self.auto_compact_failures
    }

    /// Resets the failure streak to zero WITHOUT touching the notice latch
    /// (the paths that already reset it in their own arm).
    pub(crate) fn reset_auto_compact_failures(&mut self) {
        self.auto_compact_failures = 0;
    }

    /// Re-arms the breaker notice alone (a success path that resets the
    /// counter elsewhere still lets a future trip re-notice).
    pub(crate) fn rearm_breaker(&mut self) {
        self.auto_compact_breaker_notice.arm();
    }

    /// Takes the breaker-open notice shot (one per trip).
    pub(crate) fn take_breaker_notice(&mut self) -> bool {
        self.auto_compact_breaker_notice.take()
    }

    /// Announces the round's id.
    pub(crate) fn announce_compaction_turn(&mut self, turn_id: String) {
        self.pending_compaction_turn = Some(turn_id);
    }

    /// Takes the announced id (the round consumes it).
    pub(crate) fn take_pending_compaction_turn(&mut self) -> Option<String> {
        self.pending_compaction_turn.take()
    }

    /// Clears the announcement (a cancelled round never consumed it).
    pub(crate) fn clear_pending_compaction_turn(&mut self) {
        self.pending_compaction_turn = None;
    }

    /// The TUI's live `compacting` handle (contract 027 revision).
    pub(crate) fn active_handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.compaction_active)
    }

    /// Lights or clears the live `compacting` flag.
    pub(crate) fn set_active(&self, active: bool) {
        self.compaction_active
            .store(active, std::sync::atomic::Ordering::Relaxed);
    }

    /// The store-replacement tail's PLANE HALF, called by
    /// [`AgentLoop::finish_store_replacement`] (the B1 pipeline's single
    /// finalizer): every compaction face ends there, and this is the part of
    /// it this plane owns — the staged spans, the priced anchor with its
    /// baseline, and the head boundary all die with the replaced
    /// conversation. The loop-side half adds the sent boundary, the request
    /// memo and the read-ledger clear, which reach planes this one must not
    /// know about.
    pub(crate) fn forget_replaced_conversation(&mut self, head_len: Option<usize>) {
        self.collapse.clear();
        self.drop_pricing();
        self.rebuild_head_len = head_len;
    }
}
