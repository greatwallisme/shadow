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

use super::{AgentLoop, LoopError, RoundCancel, next_seq};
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
    let shared = match (parent.compaction.compactor(), child.compaction.compactor()) {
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
/// face rebuilds the one field set it owns. Every transport-side field must
/// be copied here or a retried attempt silently changes identity
/// (REQ-SHADOW-050 `session_id` is the one that would split a conversation
/// across two upstream routes).
pub(super) fn clone_request(request: &ChatRequest) -> ChatRequest {
    ChatRequest {
        model: request.model.clone(),
        messages: request.messages.clone(),
        tools: None,
        max_tokens: request.max_tokens,
        stream: request.stream,
        skip_cache_write: request.skip_cache_write,
        session_id: request.session_id.clone(),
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

/// Why one compaction round is running (contract 027 / 104 / 111 / 198 / 199).
///
/// This is the loop's dispatch vocabulary, deliberately distinct from the
/// wire's [`crate::compaction::CompactionReason`]: the wire enum carries only
/// the three labels the event schema allows (`threshold` / `manual` / `time`),
/// while the loop has to tell a whole-round manual request, an overflow
/// recovery, and a direction-bounded partial round apart internally — they
/// differ in which store slice they read, whether the unsent tail is preserved,
/// whether recent files are restored, and which counters they advance.
///
/// Distinct from `CompactionReason` on purpose: folding the extra arms into
/// the wire enum would either extend the event schema (a protocol change) or
/// collapse two behaviours into one label (a behaviour change).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactionTrigger {
    /// Operator-invoked whole round (`/compact`, `agent.compact`, SDK).
    Manual,
    /// Auto threshold round at the turn start.
    Threshold,
    /// Time-based micro housekeeping (idle past `TIME_BASED_IDLE`).
    Time,
    /// Reactive overflow recovery (contract 198).
    OverflowRecovery,
    /// Direction-bounded partial round around a pivot (contract 199).
    Partial {
        direction: crate::compaction::PartialDirection,
        pivot_seq: u64,
    },
}

/// Everything one compaction round needs before it executes: what triggered
/// it and the round inputs the finalizer reads back.
///
/// The round's compactor and file state are NOT here — they are caller
/// inputs on the two public faces (`compact_session` / `compact_partial_session`
/// take them by reference; the auto driver reads the installed one), and the
/// CLI derives `file_state` from the session directory. Carrying them in the
/// plan would silently shadow the caller's values.
#[derive(Debug, Clone)]
pub(super) struct CompactionPlan {
    /// Why this round runs.
    pub(super) trigger: CompactionTrigger,
    /// Re-append the unsent tail after the rebuild (contract 104).
    pub(super) preserve_unsent: bool,
    /// Restore the session's recent file bodies into the rebuilt tail
    /// (contract 179).
    pub(super) restore_files: bool,
    /// The on-disk session summary the round may reuse (contract 027).
    pub(super) session_summary_path: Option<std::path::PathBuf>,
    /// The operator's focus text for the manual round (contract 027 revision).
    pub(super) instructions: Option<String>,
    /// An outcome the decider already produced.
    ///
    /// The micro stage both decides and works (`micro_compact` drains stale
    /// spans), so a `Time` plan carries its result here and the executor hands
    /// it back instead of running the stage a second time — a second drain would
    /// compact the same spans twice. Every other trigger leaves this `None` and
    /// the executor does the work.
    pub(super) outcome: Option<crate::compaction::CompactionOutcome>,
}

/// Waits for a compaction round's OWN cancel token; parks forever when the
/// caller passed none (a round with no driver-side cancel — the rpc face
/// reaches the loop's session flag instead).
async fn wait_round_cancel(flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) {
    match flag {
        Some(flag) => super::turn::wait_cancelled(flag).await,
        None => std::future::pending::<()>().await,
    }
}

impl CompactionPlan {
    /// A manual whole round: no unsent preservation (the operator asked for a
    /// whole-conversation rewrite), file restore on (contract 179 b5a00b6 C5).
    pub(super) fn manual(
        session_summary_path: Option<std::path::PathBuf>,
        instructions: Option<&str>,
    ) -> Self {
        Self {
            trigger: CompactionTrigger::Manual,
            preserve_unsent: false,
            restore_files: true,
            session_summary_path,
            instructions: instructions.map(str::to_owned),
            outcome: None,
        }
    }

    /// The auto threshold round: sent prefix only, unsent tail preserved, file
    /// restore on (contract 104 + 179).
    pub(super) fn threshold(session_summary_path: Option<std::path::PathBuf>) -> Self {
        Self {
            trigger: CompactionTrigger::Threshold,
            preserve_unsent: true,
            restore_files: true,
            session_summary_path,
            instructions: None,
            outcome: None,
        }
    }

    /// Time-based micro housekeeping: sent prefix only, unsent preserved, NO
    /// file restore — a micro round drains staged spans in place and the
    /// conversation still carries its own read results (contract 111 + 225).
    pub(super) fn time(session_summary_path: Option<std::path::PathBuf>) -> Self {
        Self {
            trigger: CompactionTrigger::Time,
            preserve_unsent: true,
            restore_files: false,
            session_summary_path,
            instructions: None,
            outcome: None,
        }
    }

    /// Reactive overflow recovery: the WHOLE store goes in (the overflowed
    /// request carried the unsent live prompt too, and its retry face is
    /// 「边界+摘要+恢复段」 — the prompt folds into the summary exactly as the
    /// query does), file restore on (contract 198 + 179). No separate unsent
    /// tail is re-appended: there is none left to preserve, the store itself
    /// was the round's input.
    pub(super) fn overflow_recovery(session_summary_path: Option<std::path::PathBuf>) -> Self {
        Self {
            trigger: CompactionTrigger::OverflowRecovery,
            preserve_unsent: false,
            restore_files: true,
            session_summary_path,
            instructions: None,
            outcome: None,
        }
    }

    /// Attaches the outcome the decider already produced.
    ///
    /// Only the micro stage needs this: `micro_compact` both decides and drains,
    /// so its result must travel with the plan rather than being recomputed.
    pub(super) fn with_outcome(mut self, outcome: crate::compaction::CompactionOutcome) -> Self {
        self.outcome = Some(outcome);
        self
    }

    /// A direction-bounded partial round (contract 199): the caller supplies
    /// the conversation view and pivot, so the plan carries only the trigger
    /// identity; file restore follows the manual grade (the round rebuilds).
    pub(super) fn partial(direction: crate::compaction::PartialDirection, pivot_seq: u64) -> Self {
        Self {
            trigger: CompactionTrigger::Partial {
                direction,
                pivot_seq,
            },
            preserve_unsent: false,
            restore_files: true,
            session_summary_path: None,
            instructions: None,
            outcome: None,
        }
    }
}

/// Where a round's recent-file restore reads its records from (contract 179).
///
/// The two shapes are genuinely different and must not be unified: the auto
/// driver restores from the state the loop has accumulated, while the public
/// faces restore from the state their caller derived from the session
/// directory — that caller state is authoritative for the conversation the
/// round is about to install.
#[derive(Clone, Copy)]
pub(super) enum RestoreFrom<'a> {
    /// The loop's own installed file state.
    Loop,
    /// A caller-supplied state.
    Caller(&'a crate::compaction::FileState),
}

/// How a round's file state merges back into the loop (contract 114).
#[derive(Clone, Copy)]
pub(super) enum FileStateMerge<'a> {
    /// Adopt the caller's state wholesale: the public manual faces replace the
    /// conversation, so the caller's view of what it read is the one the loop
    /// must carry afterwards.
    Adopt(&'a crate::compaction::FileState),
    /// Adopt the outcome's state only when it carries records. A micro round
    /// carries none, and erasing the loop's earlier announcements would make
    /// the loop and the conversation disagree about what was read.
    OutcomeWhenRecorded,
}

/// What one assessment point's threshold round actually did. The two
/// assessment points (turn head, before every provider request) differ in ONE
/// way that the store cannot reveal: a FAILURE leaves the store untouched, so
/// the very next request is over the threshold again. The head has no further
/// chance in the turn and simply proceeds; the mid-turn gate must NOT
/// re-dispatch the same doomed summary request, or a single bad turn burns the
/// session's three-failure budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundVerdict {
    /// No round ran: below the threshold, breaker open, no compactor, or a
    /// concurrent holder (Busy — not a failure).
    Skipped,
    /// The round replaced the store.
    Ran,
    /// The round ran and failed; the store is unchanged.
    Failed,
}

impl AgentLoop {
    /// The installed auto-compaction driver's window (`None` without a
    /// compactor): embedders and tests verify it shares the resolved
    /// session window (shadow-147 single-source observability).
    #[must_use]
    pub fn compaction_window(&self) -> Option<u64> {
        self.compaction
            .compactor()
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
        self.compaction.set_compactor(Some(compactor));
        self.compaction
            .set_round_inputs(file_state, session_summary_path);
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
        self.compaction
            .set_round_inputs(file_state, session_summary_path);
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
            self.prefix.manager().reset_latches();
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
    /// The rebuild application mirrors the AUTO path
    /// ([`Self::finalize_compaction_store`], contract 179 revision
    /// 2026-09-02): a manual round is the same rebuild strategy, so it
    /// restores recent files identically — b5a00b6 review C5 (the spec's
    /// "含 auto 与 manual" was implemented for one path only).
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
        round_cancel: Option<&RoundCancel>,
    ) -> Result<Vec<Event>, LoopError> {
        // The whole round races the cancel flag (the 2026-10-15 review
        // closure of the connect-hang class in the summary path): connect,
        // stream and typed retries are one boxed future inside `compact` —
        // a hung endpoint must not hold the round hostage until the
        // OS-level error, and a cancel must surface as Cancelled, never as
        // CompactionFailed (a failure reads as the summary-fallback face; a
        // cancel is an interrupt).
        let cancel_flag = self.cancel.flag();
        let round_flag = round_cancel.map(RoundCancel::flag);
        let outcome = tokio::select! {
            biased;
            () = wait_round_cancel(round_flag) => {
                // The operator abandoned THIS round (the spinner's Esc): their
                // own token is armed, never the session flag, so a detached
                // delegation still in flight keeps running.
                self.compaction.clear_pending_compaction_turn();
                return Err(LoopError::Cancelled);
            }
            () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => {
                // Contract 229: the cancelled round consumes its own
                // announcement too. The `pre_compact` face already fired
                // under `compact-<n>`, and leaving the id in the pending
                // slot would let the next hook-less AUTO round adopt it —
                // labelling its Compaction event with an id allocated for a
                // round that wrote nothing. The auto driver's
                // `race_plan_with_cancel` clears it on the same arm.
                self.compaction.clear_pending_compaction_turn();
                return Err(LoopError::Cancelled);
            }
            outcome = compactor.compact(
                self.prefix.conversation(),
                file_state,
                session_summary_path,
                instructions,
            ) => outcome.map_err(|e| LoopError::CompactionFailed(e.to_string()))?,
        };
        // Apply through the SHARED finalizer (2026-09-25 review revision AG-3:
        // the former hand-rolled copy here omitted the collapse-store clear, so
        // staged spans survived the `/compact` rebuild and the next request
        // projected stale coordinates over the rebuilt store — silently
        // dropped keep segment, or an out-of-range panic past the shortened
        // store). The plan carries the manual grade's bits; the restore reads
        // the CALLER's file state (that is what this conversation is about to
        // carry) and the merge adopts it wholesale (contract 114).
        let plan = CompactionPlan::manual(
            session_summary_path.map(std::path::Path::to_path_buf),
            instructions,
        );
        self.finalize_compaction_store(
            &plan,
            &outcome,
            RestoreFrom::Caller(file_state),
            FileStateMerge::Adopt(file_state),
        );
        // The Compaction event carries a dedicated `compact-<n>` turn id, not
        // the next real turn's id (contract 075). Its seq comes from the
        // event-stream allocation: this round's returned stream starts empty,
        // so the first (and only) event takes seq 1 (contract 106).
        // Contract 229 review fix: a pending MANUAL announcement takes
        // precedence — the pre_compact face and this event share the one
        // id; a fresh allocation otherwise.
        let turn_id = self
            .compaction
            .take_pending_compaction_turn()
            .unwrap_or_else(|| self.compaction_turn_id());
        let events = crate::compaction::compaction_events(
            next_seq(&[]),
            &turn_id,
            self.deps.now(),
            &outcome,
            crate::compaction::CompactionReason::Manual,
        );
        // The next recorded turn is the post-compaction cold-cache re-warm
        // (excluded from the steady-state window, contract 062). Counters run
        // through the shared arm so the manual grade cannot advance a
        // different set than the auto grade.
        self.apply_compaction_counters(&plan);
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
                // The rpc face has no driver-side round token: its cancel
                // arrives as the session-level `agent.cancel`, which the round
                // races through the loop's own flag.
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
        self.compaction.announce_compaction_turn(pre_turn.clone());
        let context = shadow_hooks::HookContext {
            payload: shadow_hooks::EventPayload::Text("manual".to_owned()),
            ..self.hook_identity_context(self.deps.context().cwd().get())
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
            self.deps.context().request_session_id_snapshot(),
        )
    }

    /// The PARTIAL compact entry (contract 199): one direction-bounded
    /// round around `pivot_seq`. `messages` is the caller's authoritative
    /// conversation view (the seq-stamped reconstruction the picker
    /// rendered) with `seqs` as its parallel rollout-seq stamps — the pivot
    /// identity IS a rollout seq, and core never guesses the mapping.
    ///
    /// Application is ATOMIC (contract 199): the engine runs to completion
    /// before any state mutates; a failed or cancelled round leaves the
    /// store, the counters and the rollout untouched. A completed round
    /// applies the manual-grade bookkeeping (179 file restore included,
    /// head_len counted after it) and returns the wire event — the caller
    /// persists it into the forked child session. No session-summary path
    /// exists here: the on-disk session summary is a WHOLE-conversation
    /// artifact, never valid for a direction-bounded half-range round.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::CompactionFailed`] when the seq map does not
    /// match the view, the pivot is unknown or at an endpoint, or the
    /// summary generation fails, and [`LoopError::Cancelled`] when the
    /// loop's cancel flag flips while the summary request is in flight.
    #[expect(
        clippy::too_many_arguments,
        reason = "the caller's view, its seq stamps, the direction, the pivot and the round's own cancel token are all facts only the driver knows"
    )]
    pub async fn compact_partial_session(
        &mut self,
        compactor: &crate::compaction::Compactor,
        file_state: &crate::compaction::FileState,
        messages: Vec<ChatMessage>,
        seqs: &[u64],
        direction: crate::compaction::PartialDirection,
        pivot_seq: u64,
        round_cancel: Option<&RoundCancel>,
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
        // The whole round races the cancel flag, exactly like
        // [`Self::compact_session`]: a hung summary endpoint must not hold
        // the round hostage, and a cancel must surface as `Cancelled`
        // rather than as the `CompactionFailed` summary-fallback face. The
        // 2026-11-02 operator finding that added the spinner's key arm made
        // this arm load-bearing: the direction round's Esc arms the round's
        // own `RoundCancel` token, and without this race the flag was set but
        // never observed — the round finished, forked and committed while the
        // UI had already reported the cancel.
        let cancel_flag = self.cancel.flag();
        let round_flag = round_cancel.map(RoundCancel::flag);
        let outcome = tokio::select! {
            biased;
            () = wait_round_cancel(round_flag) => return Err(LoopError::Cancelled),
            () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => {
                return Err(LoopError::Cancelled);
            }
            outcome = compactor.compact_partial(&messages, direction, pivot_index) => {
                outcome.map_err(|e| LoopError::CompactionFailed(e.to_string()))?
            }
        };
        // Manual-grade application (compact_session same-weight): the rebuild
        // goes through the shared finalizer, so the partial face cannot drift
        // from the other store-replacing paths (contract 200: every staged
        // span's coordinate dies with the replaced store).
        //
        // `compact_partial` returns its own outcome type (it has no strategy
        // and no head segment — the whole output IS the rebuilt view), so it is
        // lifted into the shared shape here rather than teaching the finalizer
        // two outcome vocabularies.
        let lifted = crate::compaction::CompactionOutcome {
            strategy: crate::compaction::CompactionStrategy::Full,
            tokens_before: outcome.tokens_before,
            tokens_after: outcome.tokens_after,
            head_len: outcome.messages.len(),
            messages: outcome.messages.clone(),
            file_state: file_state.clone(),
        };
        let plan = CompactionPlan::partial(direction, pivot_seq);
        self.finalize_compaction_store(
            &plan,
            &lifted,
            RestoreFrom::Caller(file_state),
            FileStateMerge::Adopt(file_state),
        );
        self.apply_compaction_counters(&plan);
        self.publish_ctx_snapshot();
        let turn_id = self.compaction_turn_id();
        Ok(vec![Event {
            seq: next_seq(&[]),
            ts: self.deps.now(),
            turn_id,
            kind: EventKind::Compaction {
                reason: crate::compaction::CompactionReason::Manual
                    .as_str()
                    .to_owned(),
                // A direction-bounded round is a PARTIAL strategy, not full:
                // labeling it "full" would mis-attribute it on the audit face
                // (a partial round summarizes only one side of the pivot).
                // The `mode` field still carries the direction ("from" /
                // "up_to") so both faces stay distinct.
                strategy: "partial".to_owned(),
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
    /// The DECIDE layer (contracts 102 / 111 / 027 revision): answers "should a
    /// round run, and which one" without touching any state.
    ///
    /// Runs the round probes in the contract's arm order — micro housekeeping,
    /// then the threshold — and returns the plan for the first that fires. It
    /// mutates nothing: no counter, no idle anchor, no store, no event.
    ///
    /// The probes borrow `&self` in their own scoped blocks, so the no-trigger
    /// path (the common case) never deep-copies the store (contract 115 — a
    /// per-turn full `ChatMessage` clone is the R8-confirmed efficiency class).
    ///
    /// Returns `None` when no round should run: no compactor installed, no
    /// trigger fired, or the breaker is open. The breaker case is NOT a plan —
    /// the caller emits the open-breaker notice instead, which is an
    /// observability act, not a compaction one.
    pub(super) async fn decide_compaction_trigger(&mut self) -> Option<CompactionPlan> {
        self.compaction.compactor()?;
        // Micro housekeeping first, per the contract's arm order. The probe is
        // `micro_compact` itself — it both decides (the idle window) and does
        // the work (drains stale spans), returning `None` for an identity round.
        // It is called EXACTLY once per turn: running it again in the executor
        // would drain the same spans twice.
        let micro_fired = {
            let compactor = self.compaction.compactor_cloned()?;
            let sent = &self.prefix.conversation()[..self.prefix.messages().sent_count()];
            compactor
                .micro_compact(
                    sent,
                    self.last_assistant_at,
                    self.compaction.rebuild_head_len(),
                )
                .await
        };
        // An identity round (nothing cullable) and a Busy skip both fall through
        // to the threshold probe — the micro stage neither consumed the round
        // nor barred the next stage.
        if let Ok(Some(outcome)) = micro_fired {
            return Some(
                CompactionPlan::time(self.compaction.session_summary_path_cloned())
                    .with_outcome(outcome),
            );
        }
        // Then the auto threshold. The judgement reads the SAME projected usage
        // total the ctx snapshot publishes (contract 181 + 200 revision): any
        // other metering would resurrect the old dual-track drift through the
        // trigger side. Only the sent prefix is compacted.
        let compactor = self.compaction.compactor_cloned()?;
        if !compactor.should_compact(self.projected_used_tokens()) {
            return None;
        }
        Some(CompactionPlan::threshold(
            self.compaction.session_summary_path_cloned(),
        ))
    }

    /// The EXECUTE layer (contracts 027 revision / 104 / 111 / 198): produces
    /// the outcome for one planned round.
    ///
    /// It touches no loop state — no counter, no store, no cache, no event. The
    /// compactor's own mutex is what makes a concurrent round `Busy`, which
    /// every caller treats as a skip rather than a failure.
    ///
    /// A `Time` plan that already carries its outcome (the decider ran the stage
    /// and kept the result) returns it untouched — the round must not re-run.
    ///
    /// The `Threshold` arm reads the sent prefix; `Manual` and
    /// `OverflowRecovery` read the whole store (the operator asked for a whole
    /// round, and an overflowed request carried the unsent tail too).
    pub(super) async fn execute_compaction_plan(
        &mut self,
        plan: &CompactionPlan,
    ) -> Result<crate::compaction::CompactionOutcome, crate::compaction::CompactionError> {
        if let Some(outcome) = plan.outcome.clone() {
            return Ok(outcome);
        }
        let Some(compactor) = self.compaction.compactor_cloned() else {
            // No driver wired: nothing can run. `Busy` is the honest class (a
            // skip, never a breaker-advancing failure), and it is what the
            // recovery arm already maps a missing driver onto.
            return Err(crate::compaction::CompactionError::Busy);
        };
        let outcome = match plan.trigger {
            CompactionTrigger::Time => {
                // Unreachable in practice: the decider always attaches the
                // outcome a `Time` plan describes. Defensive because a future
                // caller could build the plan directly.
                let sent = &self.prefix.conversation()[..self.prefix.messages().sent_count()];
                compactor
                    .micro_compact(
                        sent,
                        self.last_assistant_at,
                        self.compaction.rebuild_head_len(),
                    )
                    .await?
                    .ok_or(crate::compaction::CompactionError::Busy)?
            }
            CompactionTrigger::Threshold => {
                let sent = &self.prefix.conversation()[..self.prefix.messages().sent_count()];
                compactor
                    .compact(
                        sent,
                        self.compaction.file_state(),
                        plan.session_summary_path.as_deref(),
                        None,
                    )
                    .await?
            }
            CompactionTrigger::Manual | CompactionTrigger::OverflowRecovery => {
                compactor
                    .compact(
                        self.prefix.conversation(),
                        self.compaction.file_state(),
                        plan.session_summary_path.as_deref(),
                        plan.instructions.as_deref(),
                    )
                    .await?
            }
            CompactionTrigger::Partial { .. } => {
                // Partial keeps its own executor: `compact_partial` owns the
                // pivot/span semantics and its own outcome type, and folding it
                // in here would either duplicate that arithmetic or flatten a
                // half-range round into a whole-range one.
                return Err(crate::compaction::CompactionError::Busy);
            }
        };
        Ok(outcome)
    }

    /// The Compaction event's `seq` comes from the turn stream's own
    /// allocation and its `turn_id` from the dedicated `compact-<n>` family
    /// (contract 106).
    // The arm order (micro housekeeping → breaker gate → threshold announce
    // → round → outcome match) is the contract's boundary sequence; the
    // former `#[expect(clippy::too_many_lines)]` retired with the dead
    // SessionMemory arm removal (contract 027 批3b修订 C-11) — keep the
    // ordering rationale here regardless of the line count.
    pub(super) async fn compact_for_turn(&mut self, events: &mut Vec<Event>) {
        // The triggers consume BORROWED slices, scoped inside their own
        // blocks: the no-trigger path (the common case) never deep-copies
        // the store — a per-turn full `ChatMessage` clone would be the
        // R8-confirmed efficiency class (contract 115). Only the restore path
        // clones the unsent tail once, after a round fired.
        //
        // The decide layer runs the micro stage EXACTLY ONCE and carries its
        // outcome on the plan: `micro_compact` both decides (the idle window)
        // and drains stale spans, so re-running it in the executor would
        // compact the same spans twice.
        let Some(plan) = self.decide_compaction_trigger().await else {
            // No turn-start trigger: the mid-turn gate still covers this turn
            // (a round can fire between provider phases).
            return;
        };
        // Time-based micro-compaction short-circuits the threshold round when
        // it fires (the decide layer already encoded that order).
        if matches!(plan.trigger, CompactionTrigger::Time) {
            // An identity round or a concurrent holder: the micro stage neither
            // consumed the round nor bars the next turn.
            let Ok(outcome) = self.execute_compaction_plan(&plan).await else {
                return;
            };
            self.finalize_compaction_store(
                &plan,
                &outcome,
                RestoreFrom::Loop,
                FileStateMerge::OutcomeWhenRecorded,
            );
            for event in crate::compaction::compaction_events(
                next_seq(events),
                &self.compaction_turn_id(),
                self.deps.now(),
                &outcome,
                crate::compaction::CompactionReason::Time,
            ) {
                self.emit_event(events, event).await;
            }
            // Counters last: `end_session_compact` marks the post-compact
            // re-warm AND resets the idle anchor (contract 118), so a
            // now-small session is not re-triggered by the OLD timestamp.
            self.apply_compaction_counters(&plan);
            return;
        }
        // Auto-compaction threshold (the shared round face below). At the turn
        // head the round is the FIRST chance this turn has to act; mid-turn the
        // same face runs again before every provider request
        // (`compact_before_round`), because a turn's own output is unbounded
        // (a single response may spend the model's whole output ceiling — 384k
        // on the deepseek family) and waiting for the next turn head can let a
        // turn walk past the hard window and kill the session.
        // A failure at the head leaves the store over the threshold, so the
        // gate below would re-dispatch the same doomed request before the very
        // next provider phase — one bad turn would then spend the session's
        // whole three-failure budget and open the breaker. Record it here: the
        // turn has already had its assessment.
        if self.run_threshold_round(events).await == RoundVerdict::Failed {
            self.compaction.note_mid_turn_failure();
        }
    }

    /// The threshold round itself — breaker gate, pre_compact face, the raced
    /// summary request, the store finalization and the counters.
    ///
    /// Shared by the turn-head trigger ([`Self::compact_for_turn`]) and the
    /// mid-turn gate ([`Self::compact_before_round`]) so the two cannot drift:
    /// a round is a round regardless of which assessment point fired it.
    ///
    /// Consecutive-failure circuit breaker (contract 027 revision
    /// 2026-09-02): after MAX_AUTO_COMPACTION_FAILURES consecutive failed
    /// AUTO rounds the trigger stops dispatching provider calls for the rest
    /// of the session (CC MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES=3 — without it
    /// a sustained provider outage turns every turn into one wasted summary
    /// request). A manual `/compact` never consults the breaker; any
    /// successful auto round resets the count.
    async fn run_threshold_round(&mut self, events: &mut Vec<Event>) -> RoundVerdict {
        if self.compaction.auto_compact_failures()
            >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES
        {
            self.notice_breaker_open(events).await;
            return RoundVerdict::Skipped;
        }
        let Some(compactor) = self.compaction.compactor_cloned() else {
            return RoundVerdict::Skipped;
        };
        if !compactor.should_compact(self.projected_used_tokens()) {
            return RoundVerdict::Skipped;
        }
        let plan = CompactionPlan::threshold(self.compaction.session_summary_path_cloned());
        // Contract 229: the round WILL run (threshold passed, breaker
        // closed) — announce it before the summary request. Micro
        // housekeeping (drop-stale-tails) deliberately has no pre face:
        // hooks attach to real compaction rounds.
        if self.hooks_installed() {
            let context = shadow_hooks::HookContext {
                payload: shadow_hooks::EventPayload::Text("auto threshold".to_owned()),
                ..self.hook_identity_context(self.deps.context().cwd().get())
            };
            let turn = self.compaction_turn_id();
            // Contract 229 review fix: the SAME id rides the round's
            // Compaction events below (pending slot — the round here builds
            // its events inline, so the local carries it).
            self.compaction.announce_compaction_turn(turn.clone());
            self.fire_face_awaited(super::hooks::HookFace::PreCompact, context, events, &turn)
                .await;
        }
        // The live feedback face (contract 027 revision 2026-09-29b): the flag
        // is lit for exactly the summary request's duration — the TUI ticker
        // reads it mid-turn and shows the dedicated `compacting` word instead
        // of the bare `run` one. Cleared on EVERY arm below (the match never
        // diverges): success, breaker-advancing failures and the Busy skip
        // alike — a stuck flag would freeze the word after the round.
        self.compaction.set_active(true);
        let round = self.race_plan_with_cancel(&plan).await;
        self.compaction.set_active(false);
        let Some(round) = round else {
            return RoundVerdict::Skipped;
        };
        match round {
            Ok(outcome) => {
                self.finalize_compaction_store(
                    &plan,
                    &outcome,
                    RestoreFrom::Loop,
                    FileStateMerge::OutcomeWhenRecorded,
                );
                // Contract 229 review fix: consume the announced id — the
                // pre_compact face and the Compaction events share it.
                let turn_id = self
                    .compaction
                    .take_pending_compaction_turn()
                    .unwrap_or_else(|| self.compaction_turn_id());
                for event in crate::compaction::compaction_events(
                    next_seq(events),
                    &turn_id,
                    self.deps.now(),
                    &outcome,
                    crate::compaction::CompactionReason::Threshold,
                ) {
                    self.emit_event(events, event).await;
                }
                // Counters last: a successful auto round resets the breaker
                // (contract 027 revision 2026-09-02) so the next failure streak
                // restarts from zero and a future re-trip re-notices.
                self.apply_compaction_counters(&plan);
                RoundVerdict::Ran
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
                self.compaction.note_auto_compact_failure();
                tracing::warn!(
                    actual,
                    cap = crate::compaction::COMPACT_BASE_MAX_TOKENS,
                    "auto-compaction aborted: rebuilt base exceeds the cap"
                );
                self.emit_compaction_failed(events, &err).await;
                RoundVerdict::Failed
            }
            Err(crate::compaction::CompactionError::Busy) => RoundVerdict::Skipped,
            Err(err @ crate::compaction::CompactionError::SummaryFailed(_)) => {
                self.compaction.note_auto_compact_failure();
                self.emit_compaction_failed(events, &err).await;
                RoundVerdict::Failed
            }
        }
    }

    /// The MID-TURN gate: the same threshold round, but assessed before every
    /// provider request instead of only at the turn head.
    ///
    /// A turn's own growth is unbounded — the model may spend its whole output
    /// ceiling (384k tokens on the deepseek family) in one response, and the
    /// tool loop may run hundreds of rounds — so a turn head that judged
    /// "there is room" can be followed by a turn that walks past the hard
    /// window and dies. Measured on session `01a19636`: turn-6 entered at
    /// 950,113 tokens (96.6% of the effective window), crossed the old
    /// threshold 58 seconds in, and ended at 995,510 with work still running.
    ///
    /// Assessment is CHEAP and mutation-free when the verdict is "no":
    /// `projected_used_tokens` reads the anchor plus one estimate, and the
    /// store is only copied once a round actually fires.
    ///
    /// A round replaces the prefix, so the next request is a full cache miss —
    /// the price of compaction itself, paid once per round rather than per
    /// request. The per-turn cap ([`crate::compaction::MAX_MID_TURN_ROUNDS`])
    /// bounds the pathological case where a rebuilt base is still over the
    /// line, so a bug in the size arithmetic cannot turn into a summary-request
    /// loop.
    pub(super) async fn compact_before_round(&mut self, events: &mut Vec<Event>) {
        if self.compaction.mid_turn_failed() {
            return;
        }
        if self.compaction.mid_turn_rounds() >= crate::compaction::MAX_MID_TURN_ROUNDS {
            return;
        }
        let Some(compactor) = self.compaction.compactor_cloned() else {
            return;
        };
        if !compactor.should_compact(self.projected_used_tokens()) {
            return;
        }
        self.compaction.note_mid_turn_round();
        if self.run_threshold_round(events).await == RoundVerdict::Failed {
            self.compaction.note_mid_turn_failure();
        }
    }

    /// Races one planned round against the cancel flag (the connect-hang
    /// closure shared with `compact_session`): connect, stream and typed
    /// retries are one boxed future inside `compact` — a hung endpoint must not
    /// hold the turn hostage until the OS-level error.
    ///
    /// The cancel arm clears the live-feedback word and the pending
    /// announcement, counts neither success nor breaker failure, and returns
    /// `None` — the turn's next checkpoint aborts. The mutations live OUTSIDE
    /// the `select!` because the executor future holds `&mut self` for the race
    /// duration.
    async fn race_plan_with_cancel(
        &mut self,
        plan: &CompactionPlan,
    ) -> Option<Result<crate::compaction::CompactionOutcome, crate::compaction::CompactionError>>
    {
        let cancel_flag = self.cancel.flag();
        let raced = tokio::select! {
            biased;
            () = super::turn::wait_cancelled(std::sync::Arc::clone(&cancel_flag)) => None,
            round = self.execute_compaction_plan(plan) => Some(round),
        };
        if raced.is_none() {
            self.compaction.set_active(false);
            self.compaction.clear_pending_compaction_turn();
        }
        raced
    }

    /// The give-up state stays OBSERVABLE (b5a00b6 review C4): one Error
    /// notice at trip time, then silence while the breaker holds (the
    /// timeline must not fill with per-turn spam). The turn itself proceeds
    /// normally — the pinned 027 scenario ("不发起 provider 调用直接跳过并
    /// 回合正常继续") is unchanged.
    async fn notice_breaker_open(&mut self, events: &mut Vec<Event>) {
        if !self.compaction.take_breaker_notice() {
            return;
        }
        let turn_id = self.compaction_turn_id();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.deps.now(),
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
                ts: self.deps.now(),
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
        if !self.compaction.collapse_enabled()
            || self.compaction.collapse_summary_failures() >= COLLAPSE_STAGE_FAILURE_LIMIT
        {
            return;
        }
        // The candidate scan, the threshold judgement and the request build
        // all consume BORROWED slices: the common no-candidate boundary never
        // deep-copies the store — a per-turn full `ChatMessage` clone would
        // be the R8-confirmed efficiency class (contract 115), the same
        // discipline the trigger path already pins.
        let (start, end, span_tokens) = {
            let messages = self.prefix.conversation();
            // 2026-09-25 review revision AG-4: a candidate overlapping an
            // already-staged span is skipped — the store holds ONE span per
            // range, so a repeated boundary neither re-pays the summary
            // request for the same body nor double-counts its savings into
            // `collapse_savings` (which dragged the ctx% estimate and the
            // auto-compact trigger point). Candidates are ascending and
            // mutually disjoint, so the first non-overlapping survivor is
            // the fresh-oldest eligible span.
            let staged = self.compaction.collapse().spans();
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
            let threshold = self.compaction.collapse_stage_tokens().unwrap_or_else(|| {
                self.prefix.manager().budget().autocompact_threshold
                    * COLLAPSE_STAGE_THRESHOLD_RATIO
                    / 100
            });
            let span_tokens = crate::compaction::estimate_tokens_messages(&messages[start..end]);
            if span_tokens < threshold {
                return;
            }
            (start, end, span_tokens)
        };
        let model = self
            .compaction
            .collapse_settings()
            .0
            .map_or_else(|| self.deps.provider().model().to_owned(), str::to_owned);
        // The instruction LEADS the request: a span starts at the assistant
        // tool-call announcement, so a trailing instruction would make the
        // request assistant-first — a hard 400 on the Anthropic Messages API
        // ("first message must use the \"user\" role"). One leading user
        // instruction keeps a single request shape legal on every provider.
        let mut request_messages: Vec<ChatMessage> = Vec::with_capacity(end - start + 1);
        request_messages.push(ChatMessage::text("user", COLLAPSE_STAGE_PROMPT));
        request_messages.extend_from_slice(&self.prefix.conversation()[start..end]);
        let request = ChatRequest {
            model,
            messages: request_messages,
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: true,
            session_id: self.deps.context().request_session_id_snapshot(),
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
                    self.compaction.collapse_mut().stage(CollapseSpan {
                        seq_range: (start, end),
                        summary,
                        savings: span_tokens.saturating_sub(marker),
                    });
                    self.compaction.clear_collapse_failures();
                    return;
                }
                None => {
                    self.compaction.note_collapse_failure();
                }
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
            streamed = super::stream_with_param_tolerance(self.deps.provider(), &request, |_| {}) => {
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
        if !self.compaction.collapse().has_spans() {
            return;
        }
        let spans = self.compaction.collapse().spans().to_vec();
        let old = self.prefix.conversation();
        let unsent = old.len() - self.prefix.messages().sent_count().min(old.len());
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
        self.prefix.replace_store(messages);
        let new_sent = self.prefix.conversation().len().saturating_sub(unsent);
        self.prefix.messages_mut().mark_prefix_sent(new_sent);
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
        if !self.compaction.collapse_enabled() {
            return 0;
        }
        crate::compaction::collapse::collapse_estimate_adjustment(
            self.compaction.collapse().spans(),
        )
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
        if self.compaction.auto_compact_failures()
            >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES
        {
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
        ) && self.compaction.collapse().has_spans()
            && self.compaction.take_collapse_drain()
        {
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
        ) && self.store_has_image_parts()
            && self.policy.recovery().media_stripped.take()
        {
            self.policy.recovery().strip_images.spend();
            return true;
        }
        // Compaction arm: one full-session compaction per turn, shared by
        // the PTL entry and the media escalation. A spent budget means the
        // retry after a recovery STILL overflowed — that failure counts
        // into the breaker (contract 198: 恢复后重试仍溢出).
        if !self.policy.recovery().compacted.take() {
            self.compaction.note_auto_compact_failure();
            if self.compaction.auto_compact_failures()
                >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES
            {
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
        match self.run_recovery_compaction(events).await {
            RecoveryCompaction::Retried => true,
            RecoveryCompaction::Exhausted(counted) => {
                if counted
                    && self.compaction.auto_compact_failures()
                        >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES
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
        let Some(compactor) = self.compaction.compactor_cloned() else {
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
                payload: shadow_hooks::EventPayload::Text("auto recovery".to_owned()),
                ..self.hook_identity_context(self.deps.context().cwd().get())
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
                    self.prefix.conversation(),
                    self.compaction.file_state(),
                    self.compaction.session_summary_path(),
                    None,
                ) => round,
            }
        };
        match round {
            Ok(outcome) => {
                // The recovery round goes through the SAME finalizer as the
                // other store-replacing faces. Its plan carries the overflow
                // grade: whole-store input (already folded into the outcome) and
                // file restore on (contract 198 + 179).
                let plan = CompactionPlan::overflow_recovery(
                    self.compaction.session_summary_path_cloned(),
                );
                self.finalize_compaction_store(
                    &plan,
                    &outcome,
                    RestoreFrom::Loop,
                    FileStateMerge::OutcomeWhenRecorded,
                );
                for event in crate::compaction::compaction_events(
                    next_seq(events),
                    &turn_id,
                    self.deps.now(),
                    &outcome,
                    crate::compaction::CompactionReason::Manual,
                ) {
                    self.emit_event(events, event).await;
                }
                self.apply_compaction_counters(&plan);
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
                self.compaction.note_auto_compact_failure();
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
                ts: self.deps.now(),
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
        self.prefix.conversation().iter().any(|message| {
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
            self.prefix.messages_mut().push(message);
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
        if head_len.is_some() {
            self.prefix.messages_mut().mark_sent();
        }
        self.compaction.forget_replaced_conversation(head_len);
        self.budget.drop_request_cache();
        // Contract 225 (2026-09-30b): a conversation whose read results are
        // gone must not keep a freshness ledger that vouches for them —
        // clearing here is what makes the compaction faces (auto threshold,
        // manual whole round, partial round, resume rebuild, session clear)
        // honor the CC compact-clear shape. The micro-drain face passes
        // `false`: it drains staged spans in place and the read results
        // stay in the conversation.
        if voids_read_observations && let Some(tracker) = self.deps.context().read_state() {
            tracker.clear();
        }
    }

    /// The single state write-back point of every compaction path (contracts
    /// 102 / 104 / 111 / 173 / 179 / 198 / 199 / 225).
    ///
    /// Every face that replaces the conversation — auto threshold, micro
    /// housekeeping, manual whole round, partial round and overflow recovery —
    /// runs its state mutation through here. The layers around it never write:
    /// the decider returns a [`CompactionPlan`], the executor only calls the
    /// compactor, and the emitter only produces events. Keeping the writes in
    /// one place is what stops one branch from forgetting one of the fields
    /// (the `/compact` copy that omitted the collapse-store clear is the
    /// recorded instance of exactly that failure).
    ///
    /// `restore` names where recent-file records come from and `merge` how the
    /// round's file state comes back; both are genuine caller differences, not
    /// redundancy (see their own docs).
    pub(super) fn finalize_compaction_store(
        &mut self,
        plan: &CompactionPlan,
        outcome: &crate::compaction::CompactionOutcome,
        restore: RestoreFrom<'_>,
        merge: FileStateMerge<'_>,
    ) {
        // 0) Capture the unsent tail BEFORE the store is replaced: the tail
        //    lives in the OLD store, and a fresh store carries none. Captured
        //    here so every preserving face gets it (contract 104).
        let unsent_tail = if plan.preserve_unsent {
            self.prefix.messages().unsent().to_vec()
        } else {
            Vec::new()
        };
        // 1) Rebuild the store from the outcome. A fresh store resets the
        //    revision, so the next phase builds from the compacted base
        //    (contract 066 / 068).
        self.prefix.replace_store(outcome.messages.iter().cloned());
        // 2) Post-compact file restore (contract 179): rebuild rounds re-read
        //    the session's recent files into the tail so the model continues
        //    from real bodies, not the summary's retelling. Micro rounds skip —
        //    their tail was dropped, never rebuilt. Bodies pass the canonical
        //    sanitize pipeline inside `restore_messages` (contract 033).
        //
        //    The messages are collected BEFORE pushing: `restore` may borrow
        //    `self.file_state`, which the push loop would otherwise conflict
        //    with.
        let mut restored = 0usize;
        if plan.restore_files && outcome.strategy != crate::compaction::CompactionStrategy::Micro {
            let records: &crate::compaction::FileState = match restore {
                RestoreFrom::Loop => self.compaction.file_state(),
                RestoreFrom::Caller(file_state) => file_state,
            };
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            let restored_messages: Vec<ChatMessage> =
                crate::compaction::restore::restore_messages(records, &reader);
            restored = restored_messages.len();
            for message in restored_messages {
                self.prefix.messages_mut().push(message);
            }
        }
        // 3) Record the head boundary the outcome carries: the head SEGMENT of
        //    the output (contract 173 review fix). The whole output is the head
        //    only for rebuild rounds — a micro round's output is head block +
        //    tail window, and recording its full length used to strip the
        //    boundary of head semantics so the alternation shift could drag it
        //    into appended territory (production 400). Restored bodies extend
        //    the protected head by the same rule.
        let head_len = outcome.head_len + restored;
        self.finish_store_replacement(Some(head_len), true);
        // 4) Merge the round's file state (contract 114) — see
        //    [`FileStateMerge`] for why the two shapes stay distinct.
        match merge {
            FileStateMerge::Adopt(file_state) => self.compaction.set_round_inputs(
                file_state.clone(),
                self.compaction.session_summary_path_cloned(),
            ),
            FileStateMerge::OutcomeWhenRecorded => {
                if !outcome.file_state.read.is_empty() || !outcome.file_state.modified.is_empty() {
                    self.compaction.set_round_inputs(
                        outcome.file_state.clone(),
                        self.compaction.session_summary_path_cloned(),
                    );
                }
            }
        }
        // 5) Re-append the unsent tail when the plan preserves it (contract
        //    104). Pushed AFTER the head boundary is recorded: the tail is
        //    ordinary unsent conversation, never part of the head. The helper
        //    is the pre-existing one (contract 115 pins its signature and its
        //    publish) — it re-publishes the ctx snapshot, so the tail path needs
        //    no second publish of its own.
        if unsent_tail.is_empty() {
            // 6) Publish once, last: the snapshot reports the post-replacement
            //    total, so a reader never sees the pre-compaction metering
            //    against the compacted store.
            self.publish_ctx_snapshot();
        } else {
            self.restore_unsent(unsent_tail);
        }
    }

    /// Advances the round's counters (contracts 027 revision / 111 / 118 /
    /// 198). Separate from [`Self::finalize_compaction_store`] because the
    /// auto driver advances counters on the SUCCESS arm only, after its own
    /// event emission, while the public faces count immediately.
    ///
    /// `end_session_compact` also marks the post-compact re-warm and clears the
    /// lazy dedup set — which is why no arm calls `mark_post_compact` again.
    pub(super) fn apply_compaction_counters(&mut self, plan: &CompactionPlan) {
        match plan.trigger {
            CompactionTrigger::Manual | CompactionTrigger::Partial { .. } => {
                self.end_session_compact(false);
            }
            CompactionTrigger::Threshold => {
                // A successful auto round resets the breaker (contract 027
                // revision 2026-09-02): the next failure streak restarts from
                // zero, and a future re-trip re-notices.
                self.compaction.reset_auto_compact_failures();
                self.compaction.rearm_breaker();
                self.last_assistant_at = Some(self.deps.now());
                self.end_session_compact(false);
            }
            CompactionTrigger::Time => {
                // Reset the idle anchor: a now-small session must not be
                // re-triggered by the OLD pre-compaction timestamp (contract
                // 118).
                self.last_assistant_at = Some(self.deps.now());
                self.end_session_compact(false);
            }
            CompactionTrigger::OverflowRecovery => {
                self.last_assistant_at = Some(self.deps.now());
                self.end_session_compact(false);
            }
        }
    }

    /// Allocates the next dedicated compaction turn id (`compact-<n>`): the
    /// Compaction event belongs to its own id family, so it never shares a
    /// turn id with the next real turn and the audit projection can tell a
    /// compaction apart from a user turn (contract 075). Non-`turn-` ids
    /// parse to 0 for the resume last-turn max, so a compaction never drags
    /// the resume counter (contract 075).
    fn compaction_turn_id(&mut self) -> String {
        self.budget.advance_compact()
    }

    /// Marks the next recorded turn's usage as post-compaction (contract 051):
    /// the cold-cache re-warm after a compaction round is excluded from the
    /// steady-state window instead of dragging the hit rate below the gate.
    pub fn mark_post_compact(&mut self) {
        let schema = self.schema_bytes();
        let prefix = self.prefix_fingerprint(&schema);
        self.budget
            .cache_diagnostics_mut()
            .mark_post_compact(&prefix);
    }
}
