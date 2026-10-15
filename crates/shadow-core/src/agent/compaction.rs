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

use futures::StreamExt;
use shadow_protocol::{Event, EventKind};
use shadow_provider::{ChatMessage, ChatRequest, ProviderChunk, ProviderError};

use super::{AgentLoop, LoopError, next_seq};
use crate::compaction::collapse::{
    COLLAPSE_MAX_SUMMARY_ATTEMPTS, COLLAPSE_STAGE_FAILURE_LIMIT, COLLAPSE_STAGE_THRESHOLD_RATIO,
    COLLAPSE_SUMMARY_CAP_TOKENS, CollapseSpan,
};
use crate::prompt::texts::{COLLAPSE_MARKER, COLLAPSE_STAGE_PROMPT};

/// The isolation-audit inventory (contract 201): the shared-state surfaces
/// a subagent compaction could theoretically reach, one row per report
/// section in `doc/reference/post-compact-isolation-audit.md`. The constant
/// is the single source — the guard tests cross-check report ↔ inventory.
pub const AUDITED_SHARED_SURFACES: [&str; 10] = [
    "memory(160)",
    "instructions-lazy(172)",
    "skills(171)",
    "agents(159)",
    "diagnostics(020)",
    "filehistory(193)",
    "flags(024)",
    "config-merge(008)",
    "mcp-registry(161/186)",
    "prompt-assembly(158)",
];

/// The surfaces a MAIN-loop compaction round rewrites (contract 201) — a
/// DIFFERENT enumeration from [`AUDITED_SHARED_SURFACES`]: these are the
/// loop's own state faces the compact paths (auto / manual / partial)
/// replace, never a shared-state inventory.
pub const MAIN_COMPACT_RESET_SURFACES: [&str; 9] = [
    "message-store",
    "request-cache",
    "usage-anchor",
    "rebuild-head-len",
    "file-state",
    "cache-diagnostics-baseline",
    "lazy-injected-set",
    "collapse-store",
    // Contract 225 (2026-09-30b): the compacted conversation no longer
    // holds the read results the ledger vouches for — a kept ledger would
    // admit blind writes from the model's post-compaction memory.
    "read-state-ledger",
];

/// The audit helper assertion (contract 201): a reusable detector that
/// reports a shared observation face whose value CHANGED across a
/// subagent-side compaction. `Ok` means the face stayed untouched.
///
/// # Errors
///
/// Returns the offending surface's name when the before/after values differ.
pub fn detect_shared_state_touch<T: PartialEq + std::fmt::Debug>(
    surface: &str,
    before: &T,
    after: &T,
) -> Result<(), String> {
    if before == after {
        Ok(())
    } else {
        Err(format!(
            "shared surface `{surface}` was touched: {before:?} -> {after:?}"
        ))
    }
}

/// The compactor-independence guard (contract 201): the child loop's
/// compaction driver must be its OWN instance — sharing the parent's
/// `Arc<Compactor>` is the mis-wiring the 201 guard exists to catch.
///
/// # Errors
///
/// Returns the assembly-site description when the two loops share one
/// compactor instance.
pub fn audit_compactor_independence(parent: &AgentLoop, child: &AgentLoop) -> Result<(), String> {
    let shared = match (parent.compactor.as_ref(), child.compactor.as_ref()) {
        (Some(parent_compactor), Some(child_compactor)) => {
            std::sync::Arc::ptr_eq(parent_compactor, child_compactor)
        }
        _ => false,
    };
    if shared {
        Err(
            "subagent loop shares the parent's compactor instance (mis-wiring at the              child assembly site, subagent/mod.rs spawn path)"
                .to_owned(),
        )
    } else {
        Ok(())
    }
}

/// Cross-checks the audit report against the inventory (contract 201): every
/// listed surface has exactly one report section with a three-state verdict;
/// a missing surface names itself.
///
/// # Errors
///
/// Returns the first missing/unverdicted surface.
pub fn crosscheck_audit_report(report: &str) -> Result<(), String> {
    for surface in AUDITED_SHARED_SURFACES {
        let section = format!("## {surface}");
        let Some(rest) = report.split(&section).nth(1) else {
            return Err(format!("audit report missing surface section: {surface}"));
        };
        let body = rest.split("\n## ").next().unwrap_or("");
        let verdict_ok = body
            .lines()
            .any(|line| line.trim_start().starts_with("verdict:"))
            && body.lines().any(|line| {
                matches!(
                    line.trim_start().trim_start_matches("verdict: ").trim(),
                    "immune" | "shared-safe" | "shared-risk"
                )
            });
        if !verdict_ok {
            return Err(format!(
                "audit report section lacks a three-state verdict: {surface}"
            ));
        }
        let shared_risk = body
            .lines()
            .any(|line| line.trim_start() == "verdict: shared-risk");
        if shared_risk && !body.contains("remediation:") {
            return Err(format!("shared-risk surface lacks remediation: {surface}"));
        }
    }
    Ok(())
}

/// Clones a staging request for its retry burst: [`ChatRequest`] is not
/// `Clone` (the tool table would be duplicated wholesale), so the staging
/// face rebuilds the one field set it owns.
fn clone_request(request: &ChatRequest) -> ChatRequest {
    ChatRequest {
        model: request.model.clone(),
        messages: request.messages.clone(),
        tools: None,
        max_tokens: request.max_tokens,
        stream: request.stream,
        skip_cache_write: request.skip_cache_write,
    }
}

/// The outcome of the recovery arm's one full-session compaction (contract
/// 198): `Retried` rebuilds the conversation and re-dispatches the main
/// request; `Exhausted` ends the chain, with the bool recording whether the
/// attempt advanced the breaker (a Busy round does not — 恢复不触发不计).
enum RecoveryCompaction {
    Retried,
    Exhausted(bool),
}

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
        // The whole round races the cancel flag (the 2026-10-15 review
        // closure of the connect-hang class in the summary path): connect,
        // stream and typed retries are one boxed future inside `compact` —
        // a hung endpoint must not hold the round hostage until the
        // OS-level error, and a cancel must surface as Cancelled, never as
        // CompactionFailed (a failure reads as the summary-fallback face; a
        // cancel is an interrupt).
        let cancel_flag = self.cancel.flag();
        let outcome = tokio::select! {
            biased;
            () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => {
                return Err(LoopError::Cancelled);
            }
            outcome = compactor.compact(
                self.messages.get(),
                file_state,
                session_summary_path,
                instructions,
            ) => outcome.map_err(|e| LoopError::CompactionFailed(e.to_string()))?,
        };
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
        // 2026-09-25 review revision AG-3: the rebuild's finalization runs
        // through the shared tail — the former hand-rolled copy here omitted
        // the collapse-store clear, so staged spans survived the `/compact`
        // rebuild and the next request projected stale coordinates over the
        // rebuilt store (silently dropped keep segment, or an out-of-range
        // panic past the shortened store).
        self.finish_store_replacement(Some(head_len), true);
        // The round's file state merges into the loop (contract 114): the
        // caller-provided state is what the restore read from — the loop must
        // agree with what the conversation now carries.
        self.file_state = file_state.clone();
        // The Compaction event carries a dedicated `compact-<n>` turn id, not
        // the next real turn's id (contract 075). Its seq comes from the
        // event-stream allocation: this round's returned stream starts empty,
        // so the first (and only) event takes seq 1 (contract 106).
        // Contract 229 review fix: a pending MANUAL announcement takes
        // precedence — the pre_compact face and this event share the one
        // id; a fresh allocation otherwise.
        let turn_id = self
            .pending_compaction_turn
            .take()
            .unwrap_or_else(|| self.compaction_turn_id());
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

    /// The MANUAL whole-round compaction face the `agent.compact` transports
    /// share (contract 022 SD-1 + 184 F3; the 2026-09-28 review sank the
    /// recipe that shadow-cli's rpc arm and shadow-sdk's `AgentHarness::compact`
    /// each hand-assembled): the production compactor over the loop's RESOLVED
    /// window pair, a round that never forks a session, with the returned
    /// events run through the emit anchor so a `post_compact` hook fires here
    /// exactly as on the automatic rounds. Both transports are thin
    /// consumers — the recipe lives here so they cannot drift. [027 修订
    /// 2026-09-29] the round's summary is the production LLM generator over
    /// this loop's provider (`production_compactor`), never the mechanical
    /// truncation the transports used to hand-assemble.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::CompactionFailed`] when the round cannot run.
    pub async fn manual_compaction_round(&mut self) -> Result<Vec<Event>, LoopError> {
        // Contract 229: the manual round announces itself before it runs —
        // the awaited pre_compact fire orders the face before the summary
        // request; its failure records (if any) lead the returned stream.
        let mut pre = Vec::new();
        self.announce_manual_compaction(&mut pre).await;
        let compactor = self.production_compactor();
        let result = self
            .compact_session(
                &compactor,
                &crate::compaction::FileState::default(),
                None,
                None,
            )
            .await;
        let mut wired = Vec::with_capacity(pre.len() + 4);
        wired.extend(pre);
        match result {
            Ok(events) => {
                // Contract 229 review fix: the Compaction events were
                // allocated against an EMPTY stream inside compact_session
                // (seq from 1) while the pre-face records already occupy
                // that range — renumber the tail against `wired` so the
                // returned batch stays unique and ascending. The TUI face
                // (shadow-cli interactive.rs manual-compaction arm) runs the
                // SAME announce → compact → renumber sequence inline because
                // it threads its own compactor/file-state/summary args —
                // keep the two faces in lockstep (review N7, batch 4b).
                let base = next_seq(&wired);
                let mut renumbered = events;
                for (index, event) in renumbered.iter_mut().enumerate() {
                    event.seq = base.saturating_add(u64::try_from(index).unwrap_or(u64::MAX));
                }
                self.emit_events_through_anchor(&mut wired, renumbered)
                    .await;
                Ok(wired)
            }
            // Contract 229 review fix (error face): the pre-face records
            // still go through the anchor — the pre-fix `?` discarded the
            // whole vector, so a failed round lost the hook-failure records
            // both live and persisted.
            Err(error) => {
                let batch = std::mem::take(&mut wired);
                self.emit_events_through_anchor(&mut wired, batch).await;
                Err(error)
            }
        }
    }

    /// Contract 229: announces a MANUAL grade compaction round — the awaited
    /// `pre_compact` fire, with the round's `compact-<n>` id stashed so the
    /// upcoming `compact_session` reuses it (single-source id, review fix).
    /// `manual_compaction_round` runs this internally; the interactive
    /// `/compact` face — which drives `compact_session` directly (the 184 F3
    /// production-caller pin) — arms the announcement through here, so every
    /// manual entry fires the same face on the same id.
    pub async fn announce_manual_compaction(&mut self, events: &mut Vec<Event>) {
        let pre_turn = self.compaction_turn_id();
        self.pending_compaction_turn = Some(pre_turn.clone());
        let context = shadow_hooks::HookContext {
            message: Some("manual".to_owned()),
            ..self.hook_identity_context(self.context.cwd.get())
        };
        self.fire_face_awaited(
            super::hooks::HookFace::PreCompact,
            context,
            events,
            &pre_turn,
        )
        .await;
    }

    /// The production compaction round's compactor (contract 027 revision):
    /// the LLM-backed summary generator over THIS loop's provider and RESOLVED
    /// (window, output-ceiling) pair — the manual faces (CLI `/compact`,
    /// `/compact select`, rpc `agent.compact`) build through here and the
    /// auto driver's assembly installs the same construction, so the
    /// generator choice has one owner (`Compactor::with_provider`).
    #[must_use]
    pub fn production_compactor(&self) -> crate::compaction::Compactor {
        crate::compaction::Compactor::with_provider(
            self.context_window(),
            self.resolved_max_output_tokens(),
            self.provider_handle(),
        )
    }

    /// The PARTIAL compact entry (contract 199): one direction-bounded
    /// round around `pivot_seq`. `messages` is the caller's authoritative
    /// conversation view (the seq-stamped reconstruction the picker
    /// rendered) with `seqs` as its parallel rollout-seq stamps — the pivot
    /// identity IS a rollout seq, and core never guesses the mapping.
    ///
    /// Application is ATOMIC (contract 199): the engine runs to completion
    /// before any state mutates; a failed round leaves the store, the
    /// counters and the rollout untouched. A completed round applies the
    /// manual-grade bookkeeping (179 file restore included, head_len
    /// counted after it) and returns the wire event — the caller persists
    /// it into the forked child session. No session-summary path exists
    /// here: the on-disk session summary is a WHOLE-conversation artifact,
    /// never valid for a direction-bounded half-range round.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::CompactionFailed`] when the seq map does not
    /// match the view, the pivot is unknown or at an endpoint, or the
    /// summary generation fails.
    pub async fn compact_partial_session(
        &mut self,
        compactor: &crate::compaction::Compactor,
        file_state: &crate::compaction::FileState,
        messages: Vec<ChatMessage>,
        seqs: &[u64],
        direction: crate::compaction::PartialDirection,
        pivot_seq: u64,
    ) -> Result<Vec<Event>, LoopError> {
        if seqs.len() != messages.len() {
            return Err(LoopError::CompactionFailed(format!(
                "stale seq stamps: {} for {} conversation messages",
                seqs.len(),
                messages.len()
            )));
        }
        let Some(pivot_index) = seqs.iter().position(|seq| *seq == pivot_seq) else {
            return Err(LoopError::CompactionFailed(format!(
                "pivot seq {pivot_seq} is not a live message"
            )));
        };
        let outcome = compactor
            .compact_partial(&messages, direction, pivot_index)
            .await
            .map_err(|e| LoopError::CompactionFailed(e.to_string()))?;
        // Manual-grade application (compact_session same-weight): replace
        // the store with the rebuild, restore recent files AFTER it, count
        // the head boundary over the whole output. The rebuild invalidates
        // every staged span's coordinate (contract 200) — finalized through
        // the shared [`Self::finish_store_replacement`] tail.
        self.messages = crate::context::MessageStore::new();
        for message in &outcome.messages {
            self.messages.push(message.clone());
        }
        let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
            Arc::new(crate::compaction::restore::FsRestoreReader);
        for message in crate::compaction::restore::restore_messages(file_state, &reader) {
            self.messages.push(message);
        }
        let head_len = self.messages.get().len();
        self.finish_store_replacement(Some(head_len), true);
        self.file_state = file_state.clone();
        self.end_session_compact(false);
        self.publish_ctx_snapshot();
        let turn_id = self.compaction_turn_id();
        Ok(vec![Event {
            seq: next_seq(&[]),
            ts: self.clock.now(),
            turn_id,
            kind: EventKind::Compaction {
                reason: crate::compaction::CompactionReason::Manual
                    .as_str()
                    .to_owned(),
                strategy: "full".to_owned(),
                tokens_before: outcome.tokens_before,
                tokens_after: outcome.tokens_after,
                summary: Some(outcome.summary),
                mode: Some(direction.as_str().to_owned()),
                pivot_seq: Some(pivot_seq),
            },
            origin: None,
        }])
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
    // The arm order (micro housekeeping → breaker gate → threshold announce
    // → round → outcome match) is the contract's boundary sequence; the
    // former `#[expect(clippy::too_many_lines)]` retired with the dead
    // SessionMemory arm removal (contract 027 批3b修订 C-11) — keep the
    // ordering rationale here regardless of the line count.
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
        // The threshold judgement reads the SAME projected usage total the ctx
        // snapshot publishes (contract 181 + 200 revision): the next request
        // face is the projected view, and any other metering would resurrect
        // the old dual-track drift through the trigger side. Only the sent
        // prefix is compacted.
        //
        // Consecutive-failure circuit breaker (contract 027 revision
        // 2026-09-02): after MAX_AUTO_COMPACTION_FAILURES consecutive failed
        // AUTO rounds the trigger stops dispatching provider calls for the
        // rest of the session (CC MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES=3 —
        // without it a sustained provider outage turns every turn into one
        // wasted summary request). A manual `/compact` never consults the
        // breaker; any successful auto round resets the count.
        let used_tokens = self.projected_used_tokens();
        if !compactor.should_compact(used_tokens) {
            return;
        }
        if self.auto_compact_failures >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES {
            self.notice_breaker_open(events).await;
            return;
        }
        // Contract 229: the round WILL run (threshold passed, breaker
        // closed) — announce it before the summary request. Micro
        // housekeeping (drop-stale-tails) deliberately has no pre face:
        // hooks attach to real compaction rounds.
        if self.hooks_installed() {
            let context = shadow_hooks::HookContext {
                message: Some("auto threshold".to_owned()),
                ..self.hook_identity_context(self.context.cwd.get())
            };
            let turn = self.compaction_turn_id();
            // Contract 229 review fix: the SAME id rides the round's
            // Compaction events below (pending slot — the round here builds
            // its events inline, so the local carries it).
            self.pending_compaction_turn = Some(turn.clone());
            self.fire_face_awaited(super::hooks::HookFace::PreCompact, context, events, &turn)
                .await;
        }
        let round = {
            // The live feedback face (contract 027 revision 2026-09-29b):
            // the flag is lit for exactly the summary request's duration —
            // the TUI ticker reads it mid-turn and shows the dedicated
            // `compacting` word instead of the bare `run` one.
            self.compaction_active
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let raced = self.auto_round_racing_cancel(compactor.as_ref()).await;
            // Cleared on EVERY arm below (the match never diverges): success,
            // breaker-advancing failures and the Busy skip alike — a stuck
            // flag would freeze the word after the round. The cancel arm of
            // the race cleared it already.
            self.compaction_active
                .store(false, std::sync::atomic::Ordering::Relaxed);
            match raced {
                Some(round) => round,
                None => return,
            }
        };
        // Cleared on EVERY arm below (the match never diverges): success,
        // breaker-advancing failures and the Busy skip alike — a stuck flag
        // would freeze the word after the round.
        self.compaction_active
            .store(false, std::sync::atomic::Ordering::Relaxed);
        match round {
            Ok(outcome) => {
                let unsent = self.messages.unsent().to_vec();
                self.apply_compaction_outcome(&outcome);
                self.restore_unsent(unsent);
                // Contract 229 review fix: consume the announced id — the
                // pre_compact face and the Compaction events share it.
                let turn_id = self
                    .pending_compaction_turn
                    .take()
                    .unwrap_or_else(|| self.compaction_turn_id());
                for event in crate::compaction::compaction_events(
                    next_seq(events),
                    &turn_id,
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
            // SummaryFailed advances the breaker (review round 2: the
            // dead SessionMemory variant retired with the dead-variant
            // removal); Busy is a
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
            Err(err @ crate::compaction::CompactionError::SummaryFailed(_)) => {
                self.auto_compact_failures += 1;
                self.emit_compaction_failed(events, &err).await;
            }
        }
    }

    /// Races the AUTO driver's summary round against the cancel flag (the
    /// connect-hang closure shared with `compact_session`): connect, stream
    /// and typed retries are one boxed future inside `compact` — a hung
    /// endpoint must not hold the turn hostage until the OS-level error.
    /// The cancel arm clears the live-feedback word and the pending
    /// announcement, counts neither success nor breaker failure, and returns
    /// `None` — the turn's next checkpoint aborts.
    async fn auto_round_racing_cancel(
        &mut self,
        compactor: &crate::compaction::Compactor,
    ) -> Option<Result<crate::compaction::CompactionOutcome, crate::compaction::CompactionError>>
    {
        let sent = &self.messages.get()[..self.messages.sent_count()];
        let cancel_flag = self.cancel.flag();
        tokio::select! {
            biased;
            () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => {
                self.compaction_active
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                self.pending_compaction_turn = None;
                None
            }
            round = compactor.compact(
                sent,
                &self.file_state,
                self.session_summary_path.as_deref(),
                None,
            ) => Some(round),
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

    // ------------------------------------------------------------------
    // Reactive overflow recovery (contract 198)
    // ------------------------------------------------------------------

    /// True when the loop's error is a typed context overflow the recovery
    /// arm owns (contract 198): the token-gap PTL and the payload-oversize
    /// family. Every other error keeps today's fail-the-turn behavior.
    pub(super) fn is_typed_context_overflow(error: &LoopError) -> bool {
        matches!(
            error,
            LoopError::Provider(
                ProviderError::PromptTooLong { .. } | ProviderError::RequestTooLarge { .. }
            )
        )
    }

    // ------------------------------------------------------------------
    // Context collapse (contract 200)
    // ------------------------------------------------------------------

    /// The turn-boundary staging (contract 200): the OLDEST aged span over
    /// the staging threshold gets ONE synchronous summary request — the
    /// configured model or the main model through its single source — and
    /// joins the in-memory store. No background task exists; the summary
    /// output caps at [`COLLAPSE_SUMMARY_CAP_TOKENS`]. Failures advance the
    /// LOCAL breaker only (never the 027 global one); one success clears it.
    pub(super) async fn collapse_stage_at_boundary(&mut self) {
        if !self.collapse_enabled || self.collapse_summary_failures >= COLLAPSE_STAGE_FAILURE_LIMIT
        {
            return;
        }
        // The candidate scan, the threshold judgement and the request build
        // all consume BORROWED slices: the common no-candidate boundary never
        // deep-copies the store — a per-turn full `ChatMessage` clone would
        // be the R8-confirmed efficiency class (contract 115), the same
        // discipline the trigger path already pins.
        let (start, end, span_tokens) = {
            let messages = self.messages.get();
            // 2026-09-25 review revision AG-4: a candidate overlapping an
            // already-staged span is skipped — the store holds ONE span per
            // range, so a repeated boundary neither re-pays the summary
            // request for the same body nor double-counts its savings into
            // `collapse_savings` (which dragged the ctx% estimate and the
            // auto-compact trigger point). Candidates are ascending and
            // mutually disjoint, so the first non-overlapping survivor is
            // the fresh-oldest eligible span.
            let staged = self.collapse_store.spans();
            let Some((start, end)) =
                crate::compaction::collapse::collapse_span_candidates(messages)
                    .into_iter()
                    .find(|(start, end)| {
                        !staged.iter().any(|span| {
                            let (staged_start, staged_end) = span.seq_range;
                            *start < staged_end && staged_start < *end
                        })
                    })
            else {
                return;
            };
            let threshold = self.collapse_stage_tokens.unwrap_or_else(|| {
                self.context_manager.budget().autocompact_threshold * COLLAPSE_STAGE_THRESHOLD_RATIO
                    / 100
            });
            let span_tokens = crate::compaction::estimate_tokens_messages(&messages[start..end]);
            if span_tokens < threshold {
                return;
            }
            (start, end, span_tokens)
        };
        let model = self
            .collapse_model
            .clone()
            .unwrap_or_else(|| self.provider.model().to_owned());
        // The instruction LEADS the request: a span starts at the assistant
        // tool-call announcement, so a trailing instruction would make the
        // request assistant-first — a hard 400 on the Anthropic Messages API
        // ("first message must use the \"user\" role"). One leading user
        // instruction keeps a single request shape legal on every provider.
        let mut request_messages: Vec<ChatMessage> = Vec::with_capacity(end - start + 1);
        request_messages.push(ChatMessage::text("user", COLLAPSE_STAGE_PROMPT));
        request_messages.extend_from_slice(&self.messages.get()[start..end]);
        let request = ChatRequest {
            model,
            messages: request_messages,
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: true,
        };
        // The span's summary gets a bounded retry burst (contract 200):
        // three consecutive failures stop staging for THIS turn — the flag
        // is turn-level, reset at the next turn start; one success clears
        // the streak. An interrupt is honored between attempts like any
        // other provider phase (contract 038 face).
        for _ in 0..COLLAPSE_MAX_SUMMARY_ATTEMPTS {
            if self.is_cancelled() {
                return;
            }
            match self.request_span_summary(clone_request(&request)).await {
                Some(summary) => {
                    // The savings are priced ONCE here and cached on the
                    // span — no metering call ever re-tokenizes the body.
                    let marker = crate::compaction::estimate_tokens(&format!(
                        "{COLLAPSE_MARKER}\n{summary}"
                    ));
                    self.collapse_store.stage(CollapseSpan {
                        seq_range: (start, end),
                        summary,
                        savings: span_tokens.saturating_sub(marker),
                    });
                    self.collapse_summary_failures = 0;
                    return;
                }
                None => self.collapse_summary_failures += 1,
            }
        }
    }

    /// Runs the small staging request and collects the capped summary text;
    /// `None` on any failure or an empty answer (the local breaker's input).
    async fn request_span_summary(&self, request: ChatRequest) -> Option<String> {
        // The staging connect races the cancel flag — the same shape the
        // provider phase races (the 2026-10-15 review closure of the
        // connect-hang class the provider phase fix rooted out): a hung
        // endpoint must not hold the turn hostage until the OS-level connect
        // error. `None` on cancel lands in the burst loop's `is_cancelled`
        // head check, which stops the staging within one attempt.
        let cancel_flag = self.cancel.flag();
        let mut streaming = tokio::select! {
            biased;
            () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => {
                return None;
            }
            // Zero-config endpoint tolerance (2026-10-15): a staging
            // summary request self-heals past a param discovery silently —
            // no operator face, the adapted wire shape is the outcome.
            streamed = super::stream_with_param_tolerance(&self.provider, &request, |_| {}) => {
                match streamed {
                    Ok(streaming) => streaming,
                    Err(_) => return None,
                }
            }
        };
        let mut text = String::new();
        while let Some(chunk) = streaming.as_mut().next().await {
            if self.is_cancelled() {
                return None;
            }
            match chunk {
                Ok(ProviderChunk::Text { text: piece }) => text.push_str(&piece),
                Ok(
                    ProviderChunk::Usage { .. }
                    | ProviderChunk::Reasoning { .. }
                    // A staging request must never announce tool work.
                    | ProviderChunk::ToolCall { .. },
                ) => {}
                Err(_) => return None,
            }
        }
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return None;
        }
        Some(crate::compaction::truncate_tokens(
            &trimmed,
            COLLAPSE_SUMMARY_CAP_TOKENS,
        ))
    }

    /// Commits every staged span into the STORE (contract 200): each span's
    /// range becomes its marker user message, the sent boundary preserved.
    /// Local — zero model calls and ZERO rollout events (the store is
    /// memory-only; the drain writes none either).
    pub(super) fn collapse_drain(&mut self) {
        if !self.collapse_store.has_spans() {
            return;
        }
        let spans = self.collapse_store.spans().to_vec();
        let old = self.messages.get();
        let unsent = old.len() - self.messages.sent_count().min(old.len());
        let mut messages: Vec<ChatMessage> = Vec::with_capacity(old.len());
        let mut cursor = 0usize;
        for span in &spans {
            let Some((start, end)) =
                crate::compaction::collapse::clamp_span_range(span.seq_range, old.len())
            else {
                continue;
            };
            if start > cursor {
                messages.extend_from_slice(&old[cursor..start]);
            }
            messages.push(ChatMessage::text(
                "user",
                format!("{COLLAPSE_MARKER}\n{}", span.summary),
            ));
            cursor = end.max(cursor);
        }
        if cursor < old.len() {
            messages.extend_from_slice(&old[cursor..]);
        }
        self.messages = crate::context::MessageStore::new();
        for message in messages {
            self.messages.push(message);
        }
        let new_sent = self.messages.get().len().saturating_sub(unsent);
        self.messages.mark_prefix_sent(new_sent);
        // 2026-09-26 review fix (AG-3 single-finalization completion): the
        // drain is a store replacement too — the recorded head boundary and
        // the priced anchor die with the replaced conversation. A surviving
        // head length would either sit inside the shortened store and
        // missegment the idle micro-compaction boundary, or overshoot it and
        // throw contract 173 back onto the lexical walk; a surviving anchor
        // would keep pricing a prefix that no longer exists. `None` selects
        // the reset arm of the shared tail; `mark_prefix_sent` above stays
        // the drain's own sent-boundary semantics.
        self.finish_store_replacement(None, false);
        self.publish_ctx_snapshot();
    }

    /// The projection's token savings (contract 200): staged spans count at
    /// their marker cost, not their original cost — the projected view's
    /// estimate sits below the raw store's.
    pub(super) fn collapse_savings(&self) -> u64 {
        if !self.collapse_enabled {
            return 0;
        }
        crate::compaction::collapse::collapse_estimate_adjustment(self.collapse_store.spans())
    }

    /// Runs one step of the reactive overflow-recovery chain (contract 198)
    /// after a typed overflow on the MAIN request. Returns `true` when an
    /// arm fired and the provider phase must be retried; `false` when the
    /// chain is exhausted and the turn finalizes as `context_overflow`
    /// (with the Stop/StopFailure hook faces suppressed).
    ///
    /// Arm order mirrors claude-code query.ts:1040-1160: breaker gate →
    /// media strip (payload recovery — a token compaction cannot fix an
    /// oversized image) → one full-session compaction shared by the PTL
    /// entry and the media escalation. Contract 200 inserts its
    /// staged-collapse drain at the single reserved trigger point directly
    /// above the compaction arm.
    pub(super) async fn recover_from_overflow(
        &mut self,
        events: &mut Vec<Event>,
        error: &LoopError,
    ) -> bool {
        // Breaker gate: with the auto breaker open the recovery arm
        // finalizes without attempting anything (contract 198) — a
        // compaction behind an open breaker would defeat the breaker.
        if self.auto_compact_failures >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES {
            self.emit_reactive_diagnostic(
                events,
                "reactive_breaker_open",
                "recovery skipped; the auto-compaction breaker is open",
            )
            .await;
            return false;
        }
        // Contract 200 drain (the reserved single trigger point): a real
        // PTL first commits every staged span into the storage — local, zero
        // model calls, zero rollout events — and retries. Media errors skip
        // the drain: collapsing text spans cannot shed image bytes.
        if matches!(
            error,
            LoopError::Provider(ProviderError::PromptTooLong { .. })
        ) && !self.collapse_drained_this_turn
            && self.collapse_store.has_spans()
        {
            self.collapse_drained_this_turn = true;
            self.collapse_drain();
            return true;
        }
        // Media arm: shed the request's image parts (a request-view
        // projection — the store keeps every image) at most once per turn.
        // A body with no image parts has nothing to strip; it escalates
        // straight to the compaction arm.
        if matches!(
            error,
            LoopError::Provider(ProviderError::RequestTooLarge { .. })
        ) && !self.media_strip_attempted
            && self.store_has_image_parts()
        {
            self.media_strip_attempted = true;
            self.strip_images_in_request = true;
            return true;
        }
        // Compaction arm: one full-session compaction per turn, shared by
        // the PTL entry and the media escalation. A spent budget means the
        // retry after a recovery STILL overflowed — that failure counts
        // into the breaker (contract 198: 恢复后重试仍溢出).
        if self.reactive_recovery_attempted {
            self.auto_compact_failures += 1;
            if self.auto_compact_failures >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES {
                self.notice_breaker_open(events).await;
            }
            self.emit_reactive_diagnostic(
                events,
                "reactive_retry_still_overflow",
                &error.to_string(),
            )
            .await;
            return false;
        }
        self.reactive_recovery_attempted = true;
        match self.run_recovery_compaction(events).await {
            RecoveryCompaction::Retried => true,
            RecoveryCompaction::Exhausted(counted) => {
                if counted
                    && self.auto_compact_failures >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES
                {
                    self.notice_breaker_open(events).await;
                }
                false
            }
        }
    }

    /// Runs the recovery arm's ONE full-session compaction (contract 198):
    /// the manual-grade round over the sent prefix with the unsent tail
    /// preserved and the same rebuild + file-restore shape as the auto
    /// driver (179 restore included), so the retry re-sends
    /// 「边界+摘要+恢复段+未发提示」. The wire reason stays the manual
    /// grade's label (contract 198 forbids wire-vocabulary changes); the
    /// reactive trace lives in this round's `compact-N` turn id and the
    /// `reactive_` diagnostics.
    async fn run_recovery_compaction(&mut self, events: &mut Vec<Event>) -> RecoveryCompaction {
        let Some(compactor) = self.compactor.clone() else {
            // Nothing can fire: finalize without advancing the breaker (no
            // round ran). Only bare test loops reach this — the production
            // assembly always wires a driver.
            self.emit_reactive_diagnostic(
                events,
                "reactive_compaction_unavailable",
                "no compaction driver is wired for this loop",
            )
            .await;
            return RecoveryCompaction::Exhausted(false);
        };
        // Contract 229 review fix: the recovery arm IS a real compaction
        // round — the pre_compact face announces it (message=auto recovery)
        // under the SAME `compact-<n>` id the round's Compaction events take
        // (the pre-fix shape fired no face and burned its id at emission).
        let turn_id = self.compaction_turn_id();
        if self.hooks_installed() {
            let context = shadow_hooks::HookContext {
                message: Some("auto recovery".to_owned()),
                ..self.hook_identity_context(self.context.cwd.get())
            };
            self.fire_face_awaited(
                super::hooks::HookFace::PreCompact,
                context,
                events,
                &turn_id,
            )
            .await;
        }
        let round = {
            // The WHOLE store goes in (manual-grade, compact_session
            // semantics): the overflowed request contained the unsent live
            // prompt too, and the spec's retry face is 「边界+摘要+恢复段」
            // — the prompt folds into the summary exactly as CC's reactive
            // compact folds the query.
            //
            // The cancel race (the same connect-hang closure as
            // `compact_session`): a cancelled recovery round takes the Busy
            // class — the retry does not fire and the breaker does not
            // count (contract 198: 恢复不触发不计) — and the turn's next
            // checkpoint aborts.
            let cancel_flag = self.cancel.flag();
            tokio::select! {
                biased;
                () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => {
                    return RecoveryCompaction::Exhausted(false);
                }
                round = compactor.compact(
                    self.messages.get(),
                    &self.file_state,
                    self.session_summary_path.as_deref(),
                    None,
                ) => round,
            }
        };
        match round {
            Ok(outcome) => {
                self.apply_compaction_outcome(&outcome);
                for event in crate::compaction::compaction_events(
                    next_seq(events),
                    &turn_id,
                    self.clock.now(),
                    &outcome,
                    crate::compaction::CompactionReason::Manual,
                ) {
                    self.emit_event(events, event).await;
                }
                self.end_session_compact(false);
                self.last_assistant_at = Some(self.clock.now());
                RecoveryCompaction::Retried
            }
            // A concurrent round holds the compaction mutex: the recovery
            // does not fire and does not count (contract 198: 恢复不触发不
            // 计 — the Busy skip class the auto driver established).
            Err(crate::compaction::CompactionError::Busy) => {
                self.emit_reactive_diagnostic(
                    events,
                    "reactive_compaction_skipped_busy",
                    "another compaction round holds the mutex",
                )
                .await;
                RecoveryCompaction::Exhausted(false)
            }
            Err(err) => {
                self.auto_compact_failures += 1;
                self.emit_reactive_diagnostic(
                    events,
                    "reactive_compaction_failed",
                    &err.to_string(),
                )
                .await;
                RecoveryCompaction::Exhausted(true)
            }
        }
    }

    /// Emits the shared `compaction_failed`-shaped diagnostic for one
    /// reactive recovery arm (contract 198): the same Error-event shape the
    /// auto driver's failure face uses, with the `reactive_` reason prefix
    /// naming the arm that produced it.
    async fn emit_reactive_diagnostic(
        &mut self,
        events: &mut Vec<Event>,
        reason: &str,
        detail: &str,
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
                    message: format!("{reason}: {detail}"),
                },
                origin: None,
            },
        )
        .await;
    }

    /// True when any stored message carries an image content part
    /// (contract 198): the media arm only spends its per-turn budget when
    /// there is something to strip.
    fn store_has_image_parts(&self) -> bool {
        self.messages.get().iter().any(|message| {
            message.content_parts.as_ref().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| matches!(part, shadow_provider::ContentPart::Image { .. }))
            })
        })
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
    /// The single finalization every store-replacing path runs (2026-09-25
    /// review revision AG-3; 2026-09-26 review fix — two-arm form): a
    /// replaced conversation invalidates every staged span's coordinate,
    /// the usage anchor's priced boundary, the request memo and the
    /// recorded head boundary — all at once, from one place. The compaction
    /// rebuilds previously carried hand-rolled copies of this tail and the
    /// manual `/compact` copy omitted the collapse-store clear, so stale
    /// spans survived into the next request view (silently dropped keep
    /// segment, or an out-of-range projection panic past the shortened
    /// store); `clear_session` and `restore_messages` carried two more.
    /// One helper, one invariant: a replaced store never leaves stale
    /// coordinates or stale derived metering behind.
    ///
    /// `Some(len)` is the REBUILD arm: the whole output IS the head
    /// (contract 173), so the boundary is recorded and the store marked
    /// fully sent. `None` is the RESET arm (clear / restore /
    /// collapse-drain): the replaced conversation carries no derivable head
    /// boundary and the caller owns the sent-boundary discipline
    /// (`mark_sent` / `mark_prefix_sent`). Publish stays at each call site
    /// — the paths differ in what runs between the tail and the
    /// publication.
    pub(super) fn finish_store_replacement(
        &mut self,
        head_len: Option<usize>,
        voids_read_observations: bool,
    ) {
        self.collapse_store.clear();
        self.usage_anchor = None;
        self.anchor_savings_baseline = 0;
        if let Some(len) = head_len {
            self.messages.mark_sent();
            self.rebuild_head_len = Some(len);
        } else {
            self.rebuild_head_len = None;
        }
        self.request_cache = None;
        // Contract 225 (2026-09-30b): a conversation whose read results are
        // gone must not keep a freshness ledger that vouches for them —
        // clearing here is what makes the compaction faces (auto threshold,
        // manual whole round, partial round, resume rebuild, session clear)
        // honor the CC compact-clear shape. The micro-drain face passes
        // `false`: it drains staged spans in place and the read results
        // stay in the conversation.
        if voids_read_observations && let Some(tracker) = self.context.read_state.as_ref() {
            tracker.clear();
        }
    }

    fn apply_compaction_outcome(&mut self, outcome: &crate::compaction::CompactionOutcome) {
        // The rebuild invalidates every staged span's coordinate (contract
        // 200): the shared [`Self::finish_store_replacement`] tail clears the
        // memory-only store together with the derived metering.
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
        let mut restored = 0usize;
        if outcome.strategy != crate::compaction::CompactionStrategy::Micro {
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            for message in crate::compaction::restore::restore_messages(&self.file_state, &reader) {
                self.messages.push(message);
                restored += 1;
            }
        }
        self.publish_ctx_snapshot();
        // Record the head boundary the outcome itself carries: the head
        // SEGMENT of the output (contract 173 review fix). The whole output
        // is the head only for rebuild rounds — a micro round's output is
        // head block + tail window, and recording its full length used to
        // strip the boundary of head semantics so the alternation shift
        // could drag it into appended territory (production 400,
        // 2026-10-15). Post-compact file restore messages extend the
        // protected head the same rule as before.
        let head_len = outcome.head_len + restored;
        // The rebuild REPLACES the conversation the anchor priced (contract
        // 181 revision): the shared finalization tail drops the anchor, the
        // request memo and the staged-span coordinates together. The memo
        // voiding (`request_cache = None`) lives INSIDE
        // `finish_store_replacement` — it is deliberately not repeated here
        // (review N7, batch 4b: the duplicated set was a second source of
        // truth about when the memo dies).
        self.finish_store_replacement(Some(head_len), true);
        // The round's file state merges back into the loop (contract 114): a
        // round that carried file records (full / session-memory rebuilds)
        // replaces the loop's state; a round without records (micro) leaves
        // the current state intact, so the file announcement a previous
        // round placed survives in the loop too — `self` and the outcome can
        // never disagree on what the conversation has read.
        if !outcome.file_state.read.is_empty() || !outcome.file_state.modified.is_empty() {
            self.file_state = outcome.file_state.clone();
        }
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
