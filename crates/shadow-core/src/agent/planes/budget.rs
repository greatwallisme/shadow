//! Cluster D — the meter-and-budget plane ([`BudgetState`]).
//!
//! Everything that counts or prices a session: the turn / compaction id
//! counters, the request memo, the cache-usage recorder with its two live
//! publication handles, the turn's usage report and the output ceiling. The
//! cluster is one plane because the counters and the pricing faces share a
//! reset discipline — `/clear` restarts the ids AND drops the memo AND
//! rebuilds the recorder, and a caller that did one without the others would
//! reuse a `turn-N` id against a stale window. Here that reset is ONE method
//! ([`BudgetState::reset_session`]).
//!
//! The two snapshots ([`CtxSnapshot`] / [`HitRateSnapshot`]) are published
//! from OUTSIDE (the ctx publisher lives in `events.rs` and needs the
//! message store and the collapsing face to compute the number), so the
//! plane hands out the handles and takes the priced value back.

use crate::diagnostics::CacheDiagnostics;

use super::super::{CtxSnapshot, HitRateSnapshot, RequestCache};

/// The loop's meter-and-budget state (cluster D).
#[derive(Debug)]
pub(crate) struct BudgetState {
    /// The turn-id counter: `run_turn` increments it at the head so the id it
    /// mints is the one every event of the turn carries.
    turn_counter: usize,
    /// The dedicated `compact-<n>` counter (contract 075).
    compact_counter: usize,
    /// The session output ceiling override (`None` keeps `max_tokens` off the
    /// wire — shadow-144).
    max_output_tokens: Option<u64>,
    /// Tool names whose successful call ends the turn's tool-round loop.
    round_terminating_tools: Vec<String>,
    /// The per-turn request memo (contract 068).
    request_cache: Option<RequestCache>,
    /// The per-session cache usage recorder (contract 020).
    cache_diagnostics: CacheDiagnostics,
    /// This turn's provider usage report, consumed by `TurnCompleted`
    /// (shadow-162 review fix).
    last_turn_usage: Option<(u64, u64, u64)>,
    /// The live ctx-usage publication handle (contract 176).
    ctx_snapshot: CtxSnapshot,
    /// The live hit-rate publication handle (2026-09-10 revision of 176).
    hit_rate_snapshot: HitRateSnapshot,
}

impl BudgetState {
    /// A fresh session's budget state: counters at zero, no memo, an empty
    /// usage window, both snapshots un-published.
    pub(crate) fn new() -> Self {
        Self {
            turn_counter: 0,
            compact_counter: 0,
            max_output_tokens: None,
            round_terminating_tools: Vec::new(),
            request_cache: None,
            cache_diagnostics: CacheDiagnostics::new(),
            last_turn_usage: None,
            ctx_snapshot: CtxSnapshot::new(),
            hit_rate_snapshot: HitRateSnapshot::new(),
        }
    }

    /// The id the next turn will mint.
    pub(crate) fn next_turn_id(&self) -> String {
        format!("turn-{}", self.turn_counter + 1)
    }

    /// The id of the turn that just ran (or is in flight).
    pub(crate) fn last_turn_id(&self) -> String {
        format!("turn-{}", self.turn_counter)
    }

    /// Advances the turn counter and returns the id this turn owns: ONE
    /// operation, so a turn can never mint an id it did not also claim.
    pub(crate) fn advance_turn(&mut self) -> String {
        self.turn_counter += 1;
        format!("turn-{}", self.turn_counter)
    }

    /// Seeds the turn counter on resume (a continued session must not reissue
    /// a stored `turn-N`).
    pub(crate) fn set_turn_counter(&mut self, counter: usize) {
        self.turn_counter = counter;
    }

    /// Advances the compaction counter and returns the `compact-<n>` id this
    /// round owns (contract 075).
    pub(crate) fn advance_compact(&mut self) -> String {
        self.compact_counter += 1;
        format!("compact-{}", self.compact_counter)
    }

    /// Seeds the compaction counter on resume (contract 117).
    pub(crate) fn set_compact_counter(&mut self, counter: usize) {
        self.compact_counter = counter;
    }

    /// The session output ceiling override.
    pub(crate) fn max_output_tokens(&self) -> Option<u64> {
        self.max_output_tokens
    }

    /// Installs the output ceiling override (`with_max_output_tokens`).
    pub(crate) fn set_max_output_tokens(&mut self, max_output_tokens: Option<u64>) {
        self.max_output_tokens = max_output_tokens;
    }

    /// Whether a tool call ends the dispatch round.
    pub(crate) fn terminates_round(&self, tool_name: &str) -> bool {
        self.round_terminating_tools
            .iter()
            .any(|armed| armed == tool_name)
    }

    /// Arms the round-terminating tools (`with_round_terminating_tools`).
    pub(crate) fn set_round_terminating_tools(&mut self, tools: Vec<String>) {
        self.round_terminating_tools = tools;
    }

    /// The per-turn request memo.
    pub(crate) fn request_cache(&self) -> Option<&RequestCache> {
        self.request_cache.as_ref()
    }

    /// Replaces the request memo with this phase's build.
    pub(crate) fn set_request_cache(&mut self, cache: RequestCache) {
        self.request_cache = Some(cache);
    }

    /// Drops the memo: a new turn starts from a full build (contract 068),
    /// and a compaction round's replaced store invalidates it.
    pub(crate) fn drop_request_cache(&mut self) {
        self.request_cache = None;
    }

    /// The cache usage recorder.
    pub(crate) fn cache_diagnostics(&self) -> &CacheDiagnostics {
        &self.cache_diagnostics
    }

    /// The cache usage recorder, mutably (the per-chunk `record` write).
    pub(crate) fn cache_diagnostics_mut(&mut self) -> &mut CacheDiagnostics {
        &mut self.cache_diagnostics
    }

    /// Replaces the recorder with a resumed session's rebuilt window.
    pub(crate) fn set_cache_diagnostics(&mut self, diagnostics: CacheDiagnostics) {
        self.cache_diagnostics = diagnostics;
    }

    /// Captures this turn's usage report for `TurnCompleted`.
    pub(crate) fn record_turn_usage(&mut self, usage: (u64, u64, u64)) {
        self.last_turn_usage = Some(usage);
    }

    /// Takes the usage report for the terminal event (a turn whose provider
    /// never reported carries `None`).
    pub(crate) fn take_turn_usage(&mut self) -> Option<(u64, u64, u64)> {
        self.last_turn_usage.take()
    }

    /// The live ctx-usage handle (contract 176).
    pub(crate) fn ctx_snapshot(&self) -> CtxSnapshot {
        self.ctx_snapshot.clone()
    }

    /// Publishes one ctx estimate onto the live handle.
    pub(crate) fn publish_ctx(&self, used: u64, window: u64) {
        self.ctx_snapshot.publish(used, window);
    }

    /// The live hit-rate handle (2026-09-10 revision of 176).
    pub(crate) fn hit_rate_snapshot(&self) -> HitRateSnapshot {
        self.hit_rate_snapshot.clone()
    }

    /// Republishes the steady-state rate from the recorder: the recorder
    /// stays the single computation source, the snapshot only its
    /// publication channel (2026-09-10 revision of contract 176). Both the
    /// recorder and the channel live here, so the two cannot be published
    /// out of step.
    pub(crate) fn publish_hit_rate(&self) {
        self.hit_rate_snapshot.publish(
            self.cache_diagnostics
                .steady_state_hit_rate()
                .map(|rate| ((rate * 1_000.0).round() as u32).min(1_000)),
        );
    }

    /// The current turn counter, for tests that pin the counter's own
    /// movement (resume seeding, the non-advancing compact faces).
    #[cfg(test)]
    pub(crate) fn turn_counter(&self) -> usize {
        self.turn_counter
    }

    /// The `/clear` reset of the id space and the usage window: the ids
    /// restart so a cleared session's turns never collide, and the recorder
    /// starts empty. ONE method because the three must move together.
    pub(crate) fn reset_session(&mut self) {
        self.turn_counter = 0;
        self.compact_counter = 0;
        self.cache_diagnostics = CacheDiagnostics::new();
    }
}
