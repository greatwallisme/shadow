//! Compaction face of [`AgentLoop`] (contracts 062 / 066 / 075 / 102 / 104 /
//! 115 / 117 / 179).
//!
//! Split from the loop file by the C1 decomposition. Distinct from the
//! `shadow-compaction` crate (`crate::compaction`): that crate owns the
//! driver, the strategies and the restore machinery; this file is the loop's
//! OWN application face — the session compaction entry points, the per-turn
//! trigger driver, the outcome application, the breaker observability and the
//! dedicated `compact-<n>` turn-id allocation.

use std::sync::Arc;

use shadow_protocol::{Event, EventKind};
use shadow_provider::ChatMessage;

use super::{AgentLoop, LoopError, next_seq};

impl AgentLoop {
    /// The installed auto-compaction driver's window (`None` without a
    /// compactor): embedders and tests verify it shares the resolved
    /// session window (shadow-147 single-source observability).
    #[must_use]
    pub fn compaction_window(&self) -> Option<u64> {
        self.compactor
            .as_ref()
            .map(|compactor| compactor.context_window())
    }

    /// Installs the production compaction driver (contract 102). With a
    /// compactor present, each `run_turn` start drives time-based
    /// micro-compaction then the auto-compaction threshold before the provider
    /// phase. `file_state` and `session_summary_path` feed the round; the CLI
    /// derives them from the session directory at the shared assembly point.
    #[must_use]
    pub fn with_compactor(
        mut self,
        compactor: Arc<crate::compaction::Compactor>,
        file_state: crate::compaction::FileState,
        session_summary_path: Option<std::path::PathBuf>,
    ) -> Self {
        self.compactor = Some(compactor);
        self.file_state = file_state;
        self.session_summary_path = session_summary_path;
        self
    }

    /// Re-wires the compaction round inputs after the session identity is
    /// known (contract 110): the embedder derives `file_state` from the
    /// session's persisted events and the summary path from the session
    /// directory, then attaches them here — the driver stays fully wired
    /// without re-building the loop.
    pub fn set_compaction_inputs(
        &mut self,
        file_state: crate::compaction::FileState,
        session_summary_path: Option<std::path::PathBuf>,
    ) {
        self.file_state = file_state;
        self.session_summary_path = session_summary_path;
    }

    /// Unified `/compact` + `/clear` wiring point (contract 062): marks the
    /// next recorded turn as the post-compaction cold-cache re-warm (excluded
    /// from the steady-state window), and when `clear_latches` is set (the
    /// `/clear` semantics) also resets every latched session flag so the
    /// fingerprint's `latches` section returns to the empty-set hash. The
    /// lazy instruction dedup set drops with the compacted tail (contract
    /// 172): the summary does not carry tail-injected reminders, so the
    /// set must not remember them either.
    pub fn end_session_compact(&mut self, clear_latches: bool) {
        if clear_latches {
            self.context_manager.reset_latches();
        }
        self.clear_lazy_injected();
        self.mark_post_compact();
    }

    /// Runs one explicit compaction round over the live conversation and
    /// replaces the session's messages with the compacted result (contract
    /// 066): the production caller for `Compactor::compact`, the Compaction
    /// event and the post-compact re-warm mark. `file_state` and
    /// `session_summary_path` are caller-constructed (the CLI derives them
    /// from the session directory); a missing disk summary passes `None` and
    /// the round falls back to the full strategy. `instructions` is the
    /// operator's `/compact` focus text, forwarded to the summary generator
    /// (contract 027 revision).
    ///
    /// The rebuild application mirrors the AUTO path (`apply_compaction_outcome`,
    /// contract 179 revision 2026-09-02): a manual round is the same rebuild
    /// strategy, so it restores recent files identically — b5a00b6 review C5
    /// (the spec's "含 auto 与 manual" was implemented for one path only).
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::CompactionFailed`] when the round cannot run
    /// (busy / summary failure), with the compactor's message attached.
    pub async fn compact_session(
        &mut self,
        compactor: &crate::compaction::Compactor,
        file_state: &crate::compaction::FileState,
        session_summary_path: Option<&std::path::Path>,
        instructions: Option<&str>,
    ) -> Result<Vec<Event>, LoopError> {
        let outcome = compactor
            .compact(
                self.messages.get(),
                file_state,
                session_summary_path,
                instructions,
            )
            .await
            .map_err(|e| LoopError::CompactionFailed(e.to_string()))?;
        // Replace the conversation with the compacted result and freeze it:
        // the summary is the new wire prefix base. The fresh store's revision
        // starts from zero and the request memo is dropped, so the next phase
        // builds from the compacted base (contract 066 / 068).
        self.messages = crate::context::MessageStore::new();
        for message in &outcome.messages {
            self.messages.push(message.clone());
        }
        // Post-compact file restore (contract 179, b5a00b6 review C5): the
        // manual round applies the same rebuild-shape restore as the auto
        // driver below — micro rounds are unreachable on this path (compact()
        // never returns them).
        if outcome.strategy != crate::compaction::CompactionStrategy::Micro {
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            for message in crate::compaction::restore::restore_messages(file_state, &reader) {
                self.messages.push(message);
            }
        }
        // Head length AFTER the restore so the head boundary covers the
        // restored messages too (same rule as apply_compaction_outcome).
        let head_len = self.messages.get().len();
        // The rebuild REPLACES the conversation the anchor priced (contract
        // 181 revision) — drop the stale anchor; the next provider report
        // re-anchors on the rebuilt conversation.
        self.usage_anchor = None;
        self.messages.mark_sent();
        self.rebuild_head_len = Some(head_len);
        self.request_cache = None;
        // The round's file state merges into the loop (contract 114): the
        // caller-provided state is what the restore read from — the loop must
        // agree with what the conversation now carries.
        self.file_state = file_state.clone();
        // The Compaction event carries a dedicated `compact-<n>` turn id, not
        // the next real turn's id (contract 075). Its seq comes from the
        // event-stream allocation: this round's returned stream starts empty,
        // so the first (and only) event takes seq 1 (contract 106).
        let turn_id = self.compaction_turn_id();
        let events = crate::compaction::compaction_events(
            next_seq(&[]),
            &turn_id,
            self.clock.now(),
            &outcome,
            crate::compaction::CompactionReason::Manual,
        );
        // The next recorded turn is the post-compaction cold-cache re-warm
        // (excluded from the steady-state window, contract 062).
        self.end_session_compact(false);
        self.publish_ctx_snapshot();
        Ok(events)
    }

    /// Drives the production compaction triggers at the start of a turn
    /// (contract 102): time-based micro-compaction first (short-circuiting the
    /// threshold round), then the auto-compaction threshold. Both reuse the
    /// caller-installed [`crate::compaction::Compactor`] — its mutex makes a
    /// concurrent/reentrant round `Busy`, which is skipped rather than
    /// aborting the turn. A triggered round replaces the session messages,
    /// emits the Compaction event, and marks the next recorded turn
    /// post-compaction. No-op when no compactor is installed (tests).
    ///
    /// Only the SENT prefix participates in a round (contract 104): the
    /// just-injected unsent user message is the live prompt of this turn and
    /// survives verbatim as the final user turn. Folding it into the summary
    /// would both cut it (the truncating generator keeps the OLDEST prefix)
    /// and leave a system-only request — a hard 400 on the Messages API.
    /// The Compaction event's `seq` comes from the turn stream's own
    /// allocation and its `turn_id` from the dedicated `compact-<n>` family
    /// (contract 106).
    pub(super) async fn compact_for_turn(&mut self, events: &mut Vec<Event>) {
        let Some(compactor) = self.compactor.clone() else {
            return;
        };
        // The triggers consume BORROWED slices, scoped inside their own
        // blocks: the no-trigger path (the common case) never deep-copies
        // the store — a per-turn full `ChatMessage` clone would be the
        // R8-confirmed efficiency class (contract 115). The borrow ends
        // before the `&mut self` outcome application below; only the
        // restore path clones the unsent tail once, after a round fired.
        //
        // Time-based micro-compaction runs first and short-circuits the
        // threshold round when it fires.
        let micro = {
            let sent = &self.messages.get()[..self.messages.sent_count()];
            compactor
                .micro_compact(sent, self.last_assistant_at, self.rebuild_head_len)
                .await
        };
        if let Ok(Some(outcome)) = micro {
            let unsent = self.messages.unsent().to_vec();
            self.apply_compaction_outcome(&outcome);
            self.restore_unsent(unsent);
            for event in crate::compaction::compaction_events(
                next_seq(events),
                &self.compaction_turn_id(),
                self.clock.now(),
                &outcome,
                crate::compaction::CompactionReason::Time,
            ) {
                self.emit_event(events, event).await;
            }
            self.end_session_compact(false);
            // A round just compacted the session: reset the idle anchor so a
            // now-small session is not re-triggered by the OLD pre-compaction
            // timestamp on the next long idle (contract 118).
            self.last_assistant_at = Some(self.clock.now());
            // Micro-compaction fired: short-circuit the threshold round.
            return;
        }
        // Auto-compaction threshold: at most ONE round per turn. A Busy mutex
        // or a summary failure is best-effort skipped (never aborts the turn).
        // The threshold judgement reads the SAME usage-anchored total the ctx
        // snapshot publishes (contract 181 revision): the anchored total IS
        // the full-store metering when no anchor exists, and a full local
        // re-estimate here would resurrect the old dual-track drift through
        // the trigger side. Only the sent prefix is compacted.
        //
        // Consecutive-failure circuit breaker (contract 027 revision
        // 2026-09-02): after MAX_AUTO_COMPACTION_FAILURES consecutive failed
        // AUTO rounds the trigger stops dispatching provider calls for the
        // rest of the session (CC MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES=3 —
        // without it a sustained provider outage turns every turn into one
        // wasted summary request). A manual `/compact` never consults the
        // breaker; any successful auto round resets the count.
        let used_tokens = self.anchored_used_tokens();
        if !compactor.should_compact(used_tokens) {
            return;
        }
        if self.auto_compact_failures >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES {
            self.notice_breaker_open(events).await;
            return;
        }
        let round = {
            let sent = &self.messages.get()[..self.messages.sent_count()];
            compactor
                .compact(
                    sent,
                    &self.file_state,
                    self.session_summary_path.as_deref(),
                    None,
                )
                .await
        };
        match round {
            Ok(outcome) => {
                let unsent = self.messages.unsent().to_vec();
                self.apply_compaction_outcome(&outcome);
                self.restore_unsent(unsent);
                for event in crate::compaction::compaction_events(
                    next_seq(events),
                    &self.compaction_turn_id(),
                    self.clock.now(),
                    &outcome,
                    crate::compaction::CompactionReason::Threshold,
                ) {
                    self.emit_event(events, event).await;
                }
                self.end_session_compact(false);
                // Same idle-anchor reset as the micro arm (contract 118).
                self.last_assistant_at = Some(self.clock.now());
                // A successful auto round resets the breaker (contract 027
                // revision 2026-09-02): the next failure streak restarts
                // from zero, and a future re-trip re-notices.
                self.auto_compact_failures = 0;
                self.auto_compact_breaker_notice_sent = false;
            }
            // A failed AUTO round must stay observable (contract 173 review
            // fix + b5a00b6 review C4): the store is left untouched and the
            // turn proceeds, and the Error event surfaces every failure to
            // all consumers (TUI/audit/server already render the Error
            // variant — no protocol vocabulary extension). BaseOverBudget,
            // SummaryFailed and SessionMemory advance the breaker; Busy is a
            // CONCURRENT round, not a failure — it keeps the established
            // best-effort skip and must not advance the breaker (contract
            // 027 revision 2026-09-02).
            Err(err @ crate::compaction::CompactionError::BaseOverBudget { actual }) => {
                self.auto_compact_failures += 1;
                tracing::warn!(
                    actual,
                    cap = crate::compaction::COMPACT_BASE_MAX_TOKENS,
                    "auto-compaction aborted: rebuilt base exceeds the cap"
                );
                self.emit_compaction_failed(events, &err).await;
            }
            Err(crate::compaction::CompactionError::Busy) => {}
            Err(
                err @ (crate::compaction::CompactionError::SessionMemory(_)
                | crate::compaction::CompactionError::SummaryFailed(_)),
            ) => {
                self.auto_compact_failures += 1;
                self.emit_compaction_failed(events, &err).await;
            }
        }
    }

    /// The give-up state stays OBSERVABLE (b5a00b6 review C4): one Error
    /// notice at trip time, then silence while the breaker holds (the
    /// timeline must not fill with per-turn spam). The turn itself proceeds
    /// normally — the pinned 027 scenario ("不发起 provider 调用直接跳过并
    /// 回合正常继续") is unchanged.
    async fn notice_breaker_open(&mut self, events: &mut Vec<Event>) {
        if self.auto_compact_breaker_notice_sent {
            return;
        }
        self.auto_compact_breaker_notice_sent = true;
        let turn_id = self.compaction_turn_id();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id,
                kind: EventKind::Error {
                    kind: "compaction_breaker_open".to_owned(),
                    message: format!(
                        "auto-compaction stopped after {MAX_AUTO_FAILURES} consecutive failed \
                         rounds; context will keep growing until a manual /compact or a session \
                         reset",
                        MAX_AUTO_FAILURES = crate::compaction::MAX_AUTO_COMPACTION_FAILURES,
                    ),
                },
                origin: None,
            },
        )
        .await;
    }

    /// Emits the shared `compaction_failed` Error event for one failed AUTO
    /// round (the b5a00b6 review C4 single shape for every breaker-advancing
    /// arm).
    async fn emit_compaction_failed(
        &mut self,
        events: &mut Vec<Event>,
        err: &crate::compaction::CompactionError,
    ) {
        let turn_id = self.compaction_turn_id();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id,
                kind: EventKind::Error {
                    kind: "compaction_failed".to_owned(),
                    message: err.to_string(),
                },
                origin: None,
            },
        )
        .await;
    }

    /// Re-appends the messages that were excluded from a compaction round
    /// (the unsent tail) so the round's live user prompt remains the final
    /// message of the store (contract 104). The messages stay unsent — the
    /// provider phase of the turn freezes them with its own `mark_sent`.
    fn restore_unsent(&mut self, unsent: Vec<ChatMessage>) {
        for message in unsent {
            self.messages.push(message);
        }
        self.publish_ctx_snapshot();
    }

    /// Replaces the session messages with a compaction outcome and resets the
    /// per-turn request memo so the next provider phase rebuilds from the
    /// compacted base (contract 066 / 068). Shared by the auto-compaction and
    /// micro-compaction drivers (contract 102).
    fn apply_compaction_outcome(&mut self, outcome: &crate::compaction::CompactionOutcome) {
        self.messages = crate::context::MessageStore::new();
        for message in &outcome.messages {
            self.messages.push(message.clone());
        }
        // Post-compact file restore (contract 179): rebuild rounds (full /
        // session-memory) re-read the session's recent files into the tail
        // so the model continues from real bodies, not the summary's
        // retelling. Micro rounds skip — their tail was dropped, never
        // rebuilt. Restored bodies pass the canonical sanitize pipeline
        // inside `restore_messages` (contract 033); each message is an
        // ordinary user message of the rebuilt conversation.
        if outcome.strategy != crate::compaction::CompactionStrategy::Micro {
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            for message in crate::compaction::restore::restore_messages(&self.file_state, &reader) {
                self.messages.push(message);
            }
        }
        self.publish_ctx_snapshot();
        // Record the exact head-protected length (contract 173 review fix):
        // the whole rebuild output IS the head ([file state] + summary +
        // keeps) — later turns append beyond it and the micro-compaction
        // boundary reads this instead of re-guessing it lexically.
        let head_len = self.messages.get().len();
        // The rebuild REPLACES the conversation the anchor priced (contract
        // 181 revision): the anchor's covered prefix no longer exists, so
        // it would under-count. Drop it — the rebuilt head estimates
        // locally until the next provider report re-anchors on the new
        // conversation.
        self.usage_anchor = None;
        self.messages.mark_sent();
        self.rebuild_head_len = Some(head_len);
        // The round's file state merges back into the loop (contract 114): a
        // round that carried file records (full / session-memory rebuilds)
        // replaces the loop's state; a round without records (micro) leaves
        // the current state intact, so the file announcement a previous
        // round placed survives in the loop too — `self` and the outcome can
        // never disagree on what the conversation has read.
        if !outcome.file_state.read.is_empty() || !outcome.file_state.modified.is_empty() {
            self.file_state = outcome.file_state.clone();
        }
        self.request_cache = None;
    }

    /// Allocates the next dedicated compaction turn id (`compact-<n>`): the
    /// Compaction event belongs to its own id family, so it never shares a
    /// turn id with the next real turn and the audit projection can tell a
    /// compaction apart from a user turn (contract 075). Non-`turn-` ids
    /// parse to 0 for the resume last-turn max, so a compaction never drags
    /// the resume counter (contract 075).
    fn compaction_turn_id(&mut self) -> String {
        self.compact_counter += 1;
        format!("compact-{}", self.compact_counter)
    }

    /// Marks the next recorded turn's usage as post-compaction (contract 051):
    /// the cold-cache re-warm after a compaction round is excluded from the
    /// steady-state window instead of dragging the hit rate below the gate.
    pub fn mark_post_compact(&mut self) {
        let schema = self.schema_bytes();
        let prefix = self.prefix_fingerprint(&schema);
        self.cache_diagnostics.mark_post_compact(&prefix);
    }
}
