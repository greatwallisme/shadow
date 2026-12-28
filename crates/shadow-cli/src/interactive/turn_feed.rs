//! The turn-driving cluster: one turn's snapshot, drive and settle phases,
//! plus the exit/rewake bookkeeping that rides the same event stream.
//!
//! This is the CLI's turn engine (`opt-cli` §2.3, batch B16). `drive_turn`
//! used to do four things in one body — submit, snapshot, drive the event
//! stream, settle — and `drive_loop` carried the whole select. The split is
//! along those seams: [`snapshot_turn`] captures the pre-turn faces,
//! [`drive_loop`] owns the select, [`turn_settle`] folds the outcome back into
//! the model.
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical. The `await` points keep their relative order, which
//! is what `pty_e2e` actually pins — a reordering would change frame timing
//! and that suite would go red for the right reason.

use crossterm::event::Event;
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_core::agent::AgentLoop;
use shadow_tui::render::{Activity, Model, Renderer};

use super::{
    ApprovalKey, DRAIN_BOUND, SubmitRoute, apply_approval_key, approval_confirmed, approval_step,
    approval_view_key, busy_refusal_for, dispatch_subagent_view_key_with, dispatch_task_panel_key,
    hydrate_subagent_view_logs, hydrate_task_card_streams, is_live_only, key_router,
    persist_user_prompt, route_question_key, route_submit, surface_diag_alert,
};
use super::{
    ApprovalSignal, DialogApprovalGate, DrawDecision, FlushLane, LiveTurnFlusher, MemoryArms,
    QuestionSignal, REWAKE_CHAIN_CAP, RouterState, UiAction, WakeKind, persist_turn_tail,
    refresh_stats, render_policy, restore_queue_into_editor, sync_approval_dialog,
    sync_question_dialog,
};

/// Builds the reminder bodies for the BLOCKING notices, enforcing the chain
/// cap (REQ-SHADOW-041): past [`REWAKE_CHAIN_CAP`] consecutive chain turns
/// the body is withheld and the named diagnostic goes to `warn`. Shared by
/// the idle face and the busy select arm so both degrade identically.
///
/// The body a finished detached delegation contributes to the next turn
/// (2026-10-19): it names the agent, the child id (the correlation key a
/// reader can find in the session tree) and the outcome, and wraps the
/// child's product in the reminder envelope so it is read as a harness fact
/// rather than as the operator speaking. The body itself is single-sourced
/// in core (`DelegationCompletion::reminder_body`) so every entry point
/// delivers identical bytes.
pub(crate) fn delegation_completion_body(
    completion: &shadow_core::toolkit::DelegationCompletion,
) -> String {
    completion.reminder_body()
}

pub(crate) fn rewake_bodies_from(
    notices: &[shadow_hooks::HookRewakeNotice],
    chain: &std::sync::atomic::AtomicU32,
    warn: &mut dyn FnMut(String),
) -> Vec<String> {
    use std::sync::atomic::Ordering;
    notices
        .iter()
        .filter(|notice| notice.blocking)
        .filter_map(|notice| {
            if chain.load(Ordering::Relaxed) >= REWAKE_CHAIN_CAP {
                warn(format!(
                    "rewake chain cap reached ({REWAKE_CHAIN_CAP} chained turns); background \
                     hook `{}` completion recorded without waking the agent",
                    notice.label
                ));
                return None;
            }
            chain.fetch_add(1, Ordering::Relaxed);
            Some(crate::run::hook_rewake_reminder_body(
                &notice.label,
                notice.event.as_str(),
                &notice.outcome,
                true,
                notice.output_tail.as_deref(),
            ))
        })
        .collect()
}

/// The delegation half of the rewake chain cap (2026-10-20 review, finding
/// 15): whether THIS wake may drain the runner's completion queue. At the
/// cap the queue stays put — unlike hook notices the completions persist in
/// the runner, so not draining is the lossless deferral — and the named
/// diagnostic fires once per wake. An empty queue short-circuits silently so
/// pure hook wakes never see this diagnostic. Split from the runner handle
/// so the gate is unit-testable; the arm owns the take and the per-body
/// counter increment (the admitted batch counts in full).
pub(crate) fn delegation_wake_admits(
    queued: usize,
    chain: &std::sync::atomic::AtomicU32,
    warn: &mut dyn FnMut(String),
) -> bool {
    use std::sync::atomic::Ordering;
    if queued == 0 {
        return false;
    }
    if chain.load(Ordering::Relaxed) >= REWAKE_CHAIN_CAP {
        warn(format!(
            "rewake chain cap reached ({REWAKE_CHAIN_CAP} chained turns); {queued} delegation \
             completion(s) stay queued until your next submission"
        ));
        return false;
    }
    true
}

/// Drains finished detached delegations into the MID-TURN body slot
/// (2026-10-29): the busy select's arm calls this on the completion notify,
/// and the queued-prompt source hands the bodies to the model at this turn's
/// NEXT tool boundary.
///
/// Split out of the select so the gate/drain/count triple is unit-testable:
/// the arm itself is a `select!` arm, and a guard that can only scan text
/// cannot prove the drain actually moves a body. The chain cap applies
/// exactly as on the idle arm — past it the completion stays IN THE QUEUE
/// (persistent, unlike hook notices), so not draining is lossless.
///
/// Returns the number of bodies moved into `slot`.
pub(crate) fn drain_mid_turn_completions(
    runner: &dyn shadow_core::toolkit::SubagentRunner,
    chain: &std::sync::atomic::AtomicU32,
    slot: &std::sync::Mutex<Vec<String>>,
    warn: &mut dyn FnMut(String),
) -> usize {
    use std::sync::atomic::Ordering;
    if !delegation_wake_admits(runner.queued_completions(), chain, warn) {
        return 0;
    }
    let completions = runner.take_completions();
    let taken = u32::try_from(completions.len()).unwrap_or(u32::MAX);
    chain.fetch_add(taken, Ordering::Relaxed);
    let bodies: Vec<String> = completions.iter().map(delegation_completion_body).collect();
    let moved = bodies.len();
    if let Ok(mut open) = slot.lock() {
        open.extend(bodies);
    }
    moved
}

/// Mints, persists and renders the `hook_rewake` events for `notices`
/// (REQ-SHADOW-041): the agent's own envelope (clock + turn attribution),
/// one `append_batch`, one model apply per event — the session JSONL, the
/// audit projection and the TUI activity row all consume that one event.
pub(crate) fn log_rewake_events(
    agent: &AgentLoop,
    model: &mut Model,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    notices: &[shadow_hooks::HookRewakeNotice],
) {
    if notices.is_empty() {
        return;
    }
    let events: Vec<shadow_protocol::Event> = notices
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, notice)| {
            agent.parent_envelope(
                index as u64 + 1,
                shadow_core::agent::rewake_notice_kind(notice),
            )
        })
        .collect();
    if let Some(session_id) = session_id
        && let Some(store) = store
        && let Err(e) = store.append_batch(session_id, &events)
    {
        model.warn_notice(format!("persist failed: {e}"));
    }
    for event in events {
        model.apply(event);
    }
    model.flush_text();
}

/// Envelopes one exit-harvest batch (contract 184 F4 / 187-F14): the kinds
/// ride the loop's own envelope face from `base` — positional carry-along
/// seqs, `append_batch` renumbers at the write boundary.
pub(crate) fn exit_event_batch(
    agent: &AgentLoop,
    kinds: Vec<shadow_protocol::EventKind>,
    base: u64,
) -> Vec<shadow_protocol::Event> {
    kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| agent.parent_envelope(base + index as u64, kind))
        .collect()
}

/// Persists one exit-harvest batch for the session faces that exit without
/// a turn stream (the /quit route, the idle key exit): one envelope walk,
/// one `append_batch`; a failed write is a warning notice, never a blocked
/// exit. Empty kinds are a no-op. A batch with only one of the two
/// persistence handles present warns the same way a failed write does — a
/// silent drop would bury background facts.
pub(crate) fn persist_exit_batch(
    agent: &AgentLoop,
    model: &mut Model,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    kinds: Vec<shadow_protocol::EventKind>,
) {
    if kinds.is_empty() {
        return;
    }
    match (session_id, store) {
        (Some(session_id), Some(store)) => {
            let batch = exit_event_batch(agent, kinds, 1);
            if let Err(e) = store.append_batch(session_id, &batch) {
                model.warn_notice(format!("persist failed: {e}"));
            }
        }
        _ => model.warn_notice("hook exit batch dropped: no session to persist it into".to_owned()),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the funnel is the hangup arm's discipline, named; every argument is a distinct select collaborator (the same shape drive_turn documents)"
)]
pub(super) async fn turn_exit_harvest(
    agent: &mut AgentLoop,
    model: &mut Model,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    flusher: &mut LiveTurnFlusher,
    flush_lane: &mut FlushLane,
    rewake_unlogged: &std::sync::Arc<std::sync::Mutex<Vec<shadow_hooks::HookRewakeNotice>>>,
    rewake_runner: Option<&std::sync::Arc<shadow_hooks::HookRunner>>,
    residue_cursor: u64,
) {
    flusher.settle_waiting(flush_lane).await;
    if let Some(store) = store {
        let mirror = agent.events_mirror();
        let residue = flusher.residue(&shadow_protocol::lock::read(&mirror));
        if !residue.is_empty() {
            flusher.cursor = persist_turn_tail(store, session_id, &residue, residue_cursor, model);
        }
    }
    let mut notices = rewake_unlogged
        .lock()
        .map(|mut slot| std::mem::take(&mut *slot))
        .unwrap_or_default();
    if let Some(runner) = rewake_runner {
        notices.extend(runner.take_rewake_notices());
    }
    let mut kinds = agent.exit_background_harvest();
    kinds.extend(
        notices
            .into_iter()
            .map(shadow_core::agent::rewake_notice_kind),
    );
    let events = exit_event_batch(agent, kinds, 1);
    if let (Some(session_id), Some(store)) = (session_id, store)
        && let Err(e) = store.append_batch(session_id, &events)
    {
        model.warn_notice(format!("persist failed: {e}"));
    }
    for event in events {
        model.apply(event);
    }
    model.flush_text();
}

/// The exit funnel's inputs, bundled so every terminal arm states the same
/// fact instead of repeating a nine-argument list.
///
/// The arms differ only in the residue cursor they settle at; everything else
/// is the loop's fixed cast. Bundling it is what lets the twelve exit sites be
/// one call each — the shape `turn_exit_harvest` always wanted, and the reason
/// `drive_loop`'s exit arms were three quarters of its bulk.
struct ExitCtx<'a, 'b> {
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    store: Option<&'a shadow_rollout::SessionStore>,
    session_id: Option<&'a str>,
    flusher: &'a mut LiveTurnFlusher,
    flush_lane: &'a mut FlushLane,
    rewake_unlogged: &'a std::sync::Arc<std::sync::Mutex<Vec<shadow_hooks::HookRewakeNotice>>>,
    rewake_runner: Option<&'b std::sync::Arc<shadow_hooks::HookRunner>>,
}

impl ExitCtx<'_, '_> {
    /// Settles the turn and returns the loop's terminal value, so an arm reads
    /// `return ctx.exit_turn(cursor).await;` — one line, one meaning.
    async fn exit_turn(self, residue_cursor: u64) -> TurnDrive {
        turn_exit_harvest(
            self.agent,
            self.model,
            self.store,
            self.session_id,
            self.flusher,
            self.flush_lane,
            self.rewake_unlogged,
            self.rewake_runner,
            residue_cursor,
        )
        .await;
        TurnDrive::Exit
    }
}

pub(crate) enum TurnDrive {
    /// The turn ran (or its submission failed): the caller `continue`s its
    /// idle loop.
    Handled,
    /// The session exits here; the caller returns `Ok(())`.
    Exit,
    /// The turn finished with a queued head line (contract 223): the caller
    /// runs it through the SAME submit chain (route_submit) instead of
    /// returning to idle — commands route as commands, prompts drive turns.
    /// The carried [`QueuedPrompt`] keeps its ORIGIN, so the chain records
    /// prompt history only for an operator line (contract 196): a harness
    /// body (hook rewake / delegation completion) is delivered as a turn but
    /// must never surface in Up recall (the 2026-10-22 user report).
    Queued(shadow_core::toolkit::QueuedPrompt),
}

/// The activity glyph's streaming flag for one event (contract 131
/// revision): text flowing marks streaming, a tool call interrupts it —
/// the glyph must reflect "silently working" (the visible blink) instead
/// of a stale streaming state. The flag previously reset ONLY on a
/// permission dialog, so a follow-up turn's silent tool run kept showing
/// the solid streaming glyph — the operator could not tell a working
/// session from a wedged one (the bug.md item). `None` leaves the flag
/// untouched.
pub(super) fn streaming_flag_for(kind: &shadow_protocol::EventKind) -> Option<bool> {
    match kind {
        shadow_protocol::EventKind::TextDelta { .. } => Some(true),
        shadow_protocol::EventKind::ToolCall { .. } => Some(false),
        _ => None,
    }
}

/// What the completion face of one turn tells the driver to do next.
pub(crate) enum TurnSettleOutcome {
    /// Exit the session: the driver still owes the shared exit funnel, and
    /// the draw-failure face needs the cursor the funnel persists from.
    Exit {
        /// The flusher's landed cursor at the moment the frame failed.
        residue_cursor: u64,
    },
    /// Carry the queued head line (contract 223); `None` lands idle.
    Next(Option<shadow_core::toolkit::QueuedPrompt>),
}

/// The completion face of one turn (opt-cli §2.3, batch B16): everything from
/// "the run future settled" to "the queue's next head is chosen".
///
/// Moved out of `drive_turn`'s completion arm VERBATIM. The mechanical edits
/// are: the twelve-space de-indent, the flusher/lane/notice-slot borrows the
/// arm no longer owns through the select's scope, and the two `break`s that
/// became [`TurnSettleOutcome`]. The exit funnel stays with the driver — every
/// terminal exit still rides ONE body, and `drive_turn` still owns the
/// twelve `return TurnDrive::Exit` faces the structural guard counts.
pub(super) struct SettleCtx<'a> {
    /// The run future's outcome: the turn's event list, or its failure.
    result: Result<Vec<shadow_protocol::Event>, shadow_core::LoopError>,
    /// The memory face (observation + turn close-out).
    recaller: Option<&'a shadow_core::memory::MemoryRecaller>,
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    terminal: &'a mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &'a Renderer,
    store: Option<&'a shadow_rollout::SessionStore>,
    session_id: Option<&'a str>,
    branch: &'a super::BranchShare,
    approval_gate: &'a DialogApprovalGate,
    notify_rx: &'a mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &'a shadow_core::toolkit::ParkQuestionGate,
    live_seq: u64,
    flusher: &'a mut LiveTurnFlusher,
    flush_lane: &'a mut FlushLane,
    rewake_unlogged: &'a std::sync::Arc<std::sync::Mutex<Vec<shadow_hooks::HookRewakeNotice>>>,
    rewake_bodies: &'a std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    prompt: &'a mut crate::editing::LineEdit,
    title_pending: &'a mut bool,
    diag: Option<&'a shadow_debug::DiagShare>,
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn's completion face: the persistence tail, the recall consumption, the auto-title spawn, the replay, the stats refresh and the 223 queue handoff all read the same per-turn state; splitting them would strand the contract commentary from the state it explains"
)]
pub(super) async fn turn_settle(ctx: SettleCtx<'_>) -> TurnSettleOutcome {
    let SettleCtx {
        result,
        agent,
        model,
        terminal,
        renderer,
        store,
        session_id,
        branch,
        approval_gate,
        notify_rx,
        question_gate,
        recaller,
        live_seq,
        flusher,
        flush_lane,
        rewake_unlogged,
        rewake_bodies,
        prompt,
        title_pending,
        diag,
    } = ctx;
    model.activity = Activity {
        running: false,
        streaming: false,
        ..model.activity
    };
    // Queue revision (2026-10-23): a finished turn cannot still
    // be asking FROM ITSELF, but a detached child may still be
    // parked on this same gate — that ask must survive its parent
    // turn (that is what "detached" means). Liveness decides, not
    // turn identity: prune the dead and resync from the front, so
    // the pane closes when the queue is empty and keeps showing a
    // live child's ask otherwise.
    approval_gate.reset(&mut *notify_rx);
    sync_approval_dialog(approval_gate, model);
    // The question twin (contract 189): questions never cross a
    // delegation boundary (a child context carries no question
    // gate), so anything left here is dead residue.
    question_gate.prune();
    sync_question_dialog(question_gate, model);
    // Contract 223 2026-09-29b revision (review F-2): the
    // failure face is tracked so the tail can hand the queue
    // back to the editor instead of draining it.
    let mut turn_failed = false;
    let events = match result {
        Ok(events) => {
            // Settle the mid-turn flush task FIRST,
            // WAITING OUT a still-running write (155
            // review fix; settle_waiting, 2026-09-21
            // review fix): a try-observe settle cannot
            // see a batch whose write has not reported,
            // and the tail predicate below would filter
            // a stale cursor and re-append its lines.
            flusher.settle_waiting(flush_lane).await;
            // Completion-side persistence (contracts
            // 149 + 155): the returned list is the
            // single source; the tail beyond the live
            // flusher's cursor lands here — whatever a
            // mid-turn window already wrote is not
            // duplicated, and any Lagged gap below the
            // cursor is healed from this same list.
            if let Some(store) = store {
                flusher.cursor =
                    persist_turn_tail(store, session_id, &events, flusher.cursor, model);
            }
            // Contract 160: a successful turn feeds the
            // auto-memory observer (fire-and-forget —
            // the derivation never blocks the loop).
            if let Some(recaller) = recaller {
                recaller.observe(agent, &events).await;
            }
            // Contract 192 auto-title: the first completed turn
            // of a fresh session spawns the title generation.
            // Fire-and-forget — the loop never waits on the
            // side request, and maybe_auto_title's own
            // existence check keeps a racing /rename the
            // winner. A provider failure is silent by contract.
            if *title_pending {
                *title_pending = false;
                if let (Some(store), Some(sid)) = (store, session_id) {
                    let tail = shadow_core::agent::conversation_tail_text(agent.messages());
                    let provider = agent.provider_handle();
                    let store = store.clone();
                    let sid = sid.to_owned();
                    tokio::spawn(async move {
                        crate::run::maybe_auto_title(provider, store, sid, tail).await;
                    });
                }
            }
            // Contract 160 (2026-11-03 revision): the recall payload is no
            // longer consumed here. The selector settles during the turn and
            // the TURN LOOP injects it at the next request head, so it lands
            // inside this turn's event batch instead of trailing it. Only
            // the close-out remains: an unsettled selector is aborted rather
            // than left to answer a prompt nobody is asking any more.
            if let Some(recaller) = recaller {
                recaller.finish_recall_prefetch();
            }
            events
        }
        Err(e) => {
            // A failed turn is visible: the loop's error
            // event is rendered and stderr carries the
            // diagnostic — never a silent no-op (contract
            // 052). The terminal events are persisted so
            // the prompt has a matching terminal event
            // and a resume stays well-formed (contract
            // 065).
            if let Some(store) = store {
                // The failed turn's retained view is
                // the single source here; settle —
                // waiting out an in-flight write —
                // first so the tail predicate sees
                // the flush task's true disk state.
                flusher.settle_waiting(flush_lane).await;
                flusher.cursor = persist_turn_tail(
                    store,
                    session_id,
                    agent.last_events(),
                    flusher.cursor,
                    model,
                );
            }
            let events = agent.last_events().to_vec();
            model.error_notice(format!("turn failed: {e}"));
            turn_failed = true;
            // Contract 160 (2026-11-03 revision): the close-out runs on the
            // FAILURE arm too. A selector left alive here settles after the
            // turn, and the next prompt — whose own selector cannot start
            // while one runs — would inherit a selection made for the words
            // of the failed turn.
            if let Some(recaller) = recaller {
                recaller.finish_recall_prefetch();
            }
            events
        }
    };
    for event in events {
        // Live-path dedup (contract 149): events the
        // broadcast arm already applied are skipped;
        // the tail (final events racing the future's
        // completion) still lands here.
        if event.seq <= live_seq {
            continue;
        }
        if let Some(streaming) = streaming_flag_for(&event.kind) {
            model.activity.streaming = streaming;
        }
        model.apply(event);
    }
    model.flush_text();
    refresh_stats(agent, model, branch, diag);
    // Draw the post-turn state BEFORE breaking: the
    // completion arm is the last guaranteed frame of
    // the turn — the idle loop only draws on keys, so
    // skipping this left the final replay invisible
    // until the next keystroke. RunDone is an
    // immediate wake (contract 176).
    if render_policy(WakeKind::RunDone) == DrawDecision::DrawNow
        && terminal.draw(|frame| renderer.draw(frame, model)).is_err()
    {
        let residue_cursor = flusher.cursor;
        return TurnSettleOutcome::Exit { residue_cursor };
    }
    // A cancelled / failed turn must not poison the next
    // prompt: reset clears the cancellation so the loop
    // can keep running (contract 052).
    agent.reset();
    if turn_failed {
        // Contract 223 2026-09-29b revision (review F-2): a
        // FAILED turn does not drain the queue — the remaining
        // lines restore into the editor (the interrupt shape,
        // the shared draft-preserving merge), so a dead provider
        // cannot burn the FIFO one `turn failed` notice per
        // line. After an interrupt the queue is already empty:
        // the restore is a no-op there. Spec 223 defines drain
        // on turn COMPLETION only; the failure face lands idle
        // with the text intact.
        restore_queue_into_editor(&model.queued, prompt);
        // REQ-SHADOW-041: a FAILED turn still logs the
        // completions the busy arm drained — the observability
        // events survive the failure face even though the 223
        // revision stops the body chain here (the same
        // no-auto-submit discipline the user FIFO follows; the
        // undelivered bodies drop with the slot, their facts
        // ride the events).
        if let Ok(mut slot) = rewake_unlogged.lock() {
            let drained = std::mem::take(&mut *slot);
            log_rewake_events(agent, model, store, session_id, &drained);
        }
        return TurnSettleOutcome::Next(None);
    }
    // Contract 223: a queued line becomes the next submission —
    // popped here so the preview count drops with the finished
    // turn, then handed to the idle submit chain by the tail.
    // REQ-SHADOW-041: the mid-turn completions log their events
    // here (the agent is free again — envelope clock + turn
    // attribution), and their undelivered bodies join BEHIND
    // any user lines as the next submissions.
    if let Ok(mut slot) = rewake_unlogged.lock() {
        let drained = std::mem::take(&mut *slot);
        log_rewake_events(agent, model, store, session_id, &drained);
    }
    if let Ok(mut slot) = rewake_bodies.lock() {
        for body in std::mem::take(&mut *slot) {
            if !model.queued.push_harness(body) {
                model.warn_notice("rewake body dropped: the queued-input queue is full".to_owned());
            }
        }
    }
    TurnSettleOutcome::Next(model.queued.pop_first())
}

/// What one turn gathers BEFORE its run future is pinned (opt-cli §2.3, batch
/// B16): the wake handles, the mid-turn slots, the live-snapshot handles and
/// the per-turn persistence cursor.
///
/// These are exactly the values that MUST be taken before `run_turn` borrows
/// the agent mutably — a mid-turn reader cannot borrow it again, which is why
/// every handle here is a clone or an `Arc`. Returning them as one struct makes
/// that ordering a type, not a comment: `TurnLive::snapshot` runs first, and
/// only the caller can pin the future afterwards.
///
/// The body is `drive_turn`'s original opening MOVED VERBATIM (the submission,
/// the 224 injection-source installation and the prompt persistence included).
pub(crate) struct TurnLive {
    rewake_notify: Option<std::sync::Arc<tokio::sync::Notify>>,
    /// The detached-delegation completion wake (2026-10-29): armed in the
    /// BUSY select too, so a child finishing mid-turn reaches the model at
    /// this turn's next tool boundary instead of waiting for a boundary it
    /// may never see.
    delegation_notify: Option<std::sync::Arc<tokio::sync::Notify>>,
    rewake_runner: Option<std::sync::Arc<shadow_hooks::HookRunner>>,
    rewake_bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    rewake_unlogged: std::sync::Arc<std::sync::Mutex<Vec<shadow_hooks::HookRewakeNotice>>>,
    turn_history_entries: Vec<shadow_rollout::HistoryEntry>,
    ticker: tokio::time::Interval,
    turn_started: std::time::Instant,
    turn_rx: tokio::sync::broadcast::Receiver<shadow_protocol::Event>,
    live_seq: u64,
    lagged_total: u64,
    flusher: LiveTurnFlusher,
    flush_lane: FlushLane,
    ctx_snapshot: shadow_core::agent::CtxSnapshot,
    hit_rate_snapshot: shadow_core::agent::HitRateSnapshot,
    compaction_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    events_mirror: std::sync::Arc<std::sync::RwLock<Vec<shadow_protocol::Event>>>,
    subagent_runner: Option<std::sync::Arc<dyn shadow_core::toolkit::SubagentRunner>>,
}

/// The operator-facing `display_text` a NON-expansion submission carries.
///
/// Three sources, in priority order:
///
/// 1. The caller's `display_text` when it passed one. An IDE-context injection
///    (or any other non-expansion prefix) supplies the operator's original line
///    here so the `<ide-context>` block never reaches the timeline.
/// 2. A real `@`-mention fold-in mints one (`operator_line`), so the timeline
///    shows what the operator typed rather than the appended file blocks.
/// 3. Otherwise empty — a line whose mentions all failed reads exactly as the
///    operator typed it, and labelling it an expansion would put a redundant
///    `display_text` on the wire and in the session file forever.
///
/// The pre-fix shape read ONLY source 2, so a caller-supplied display (the IDE
/// block's operator line) was silently dropped on the non-expansion path and the
/// raw `<ide-context>` text rendered as the visible user message.
#[must_use]
pub(crate) fn resolved_display_text<'a>(
    display_text: &'a str,
    operator_line: &'a str,
    expanded: bool,
) -> &'a str {
    if display_text.is_empty() {
        crate::mention::display_text_for(operator_line, expanded)
    } else {
        display_text
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn's pre-run face: the submission, the 224 injection-source installation, the live-handle captures and the prompt persistence are ONE ordered act — every handle must be taken before the run future pins `agent`, so splitting them would scatter that ordering and make the borrow rule invisible"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "the pre-run face touches exactly the collaborators the submission needs; a narrower signature would force the caller to re-borrow them"
)]
pub(super) async fn snapshot_turn(
    line: &str,
    display_text: &str,
    ide_summary: &str,
    origin: shadow_core::toolkit::QueuedOrigin,
    agent: &mut AgentLoop,
    model: &mut Model,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    approval_gate: &DialogApprovalGate,
    notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &shadow_core::toolkit::ParkQuestionGate,
    question_rx: &mut tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    tool_context: &shadow_core::ToolContext,
    recaller: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    memory_arms: &MemoryArms,
    history: Option<&shadow_rollout::HistoryLog>,
    rewake_chain: &std::sync::Arc<std::sync::atomic::AtomicU32>,
) -> Result<TurnLive, TurnDrive> {
    // REQ-SHADOW-041: the wake source and the runner handle, read PER TURN
    // — a /reload swaps the runner mid-session and an old handle would go
    // silent forever. The HANDLE (not the agent) is what the busy select
    // arm drains through: the turn future owns the exclusive `&mut`
    // borrow, and every drained operation is `&self`.
    let rewake_notify = agent.rewake_notify();
    let rewake_runner = agent.hook_runner_handle();
    // Re-read per turn for the same /reload reason as the handle above: a
    // swapped runner must not leave this arm listening on a dead notify.
    let delegation_notify = agent
        .tool_context()
        .subagent()
        .and_then(|runner| runner.completion_notify_internal());
    // REQ-SHADOW-041: the mid-turn rewake bodies slot — completions that
    // land WHILE the turn runs are drained by the busy select arm below and
    // ride THIS slot into the queued-prompt source, so the model sees them
    // at the next tool boundary. A body is a harness fact, never a user
    // prompt: no history record, no prose gate. Leftovers at turn end (the
    // turn never consulted the source again) return as the next submission.
    let rewake_bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    // The completions the busy arm drained: their `hook_rewake` EVENTS are
    // minted here at the completion arm, where the agent (envelope clock +
    // turn attribution) is free again — never inside the select.
    let rewake_unlogged: std::sync::Arc<std::sync::Mutex<Vec<shadow_hooks::HookRewakeNotice>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    // The 196 recall face MID-TURN (2026-10-15 用户报告修复): a per-turn
    // entries snapshot (the log holds at most 100 lines; `recent` reads the
    // file, so the snapshot — not a per-keypress re-read — is the idle
    // loop's own economy). The NAV is shared with the idle loop, so a walk
    // continues across the turn boundary instead of restarting per turn.
    // Entries recorded DURING the turn (a queued line lands at the next
    // tool boundary, the 224 injections likewise) surface next turn; the
    // session id cannot move inside a turn, so one snapshot per turn is
    // exact and no refresh guard is needed.
    let turn_history_entries: Vec<shadow_rollout::HistoryEntry> =
        history.map_or(Vec::new(), |log| log.recent(session_id.unwrap_or("")));
    // Contract 224: install the mid-turn injection source for THIS turn.
    // The closure drains the Model's shared queue (the single source — no
    // copy), keeps only `SubmitRoute::Prompt` lines (commands, `!` bang
    // runs and quit words stay for the 223 turn-end chain) and hands BOTH
    // consumption side effects to one spawned task per line — the core
    // request-assembly path never runs the blocking history I/O inline
    // (review F-4), and the handles land in the arms ledger so the exit
    // drain can join them (review F-5). Re-installed every turn so the
    // baked session id can never go stale across an in-session /resume.
    tool_context
        .queued_prompt_source()
        .set(Some(std::sync::Arc::new({
            let queue = model.queued.clone();
            let history = history.cloned();
            let session = session_id.map(str::to_owned);
            let recall = recaller.clone();
            let arms = memory_arms.clone();
            let bodies = std::sync::Arc::clone(&rewake_bodies);
            // REQ-SHADOW-041: the consumed lines are real user input — the
            // chain cap resets here too (the same discipline the idle
            // submit face applies).
            let chain = std::sync::Arc::clone(rewake_chain);
            // Captured on the driver's runtime: the spawned arm below rides
            // the session runtime even though core invokes the source inline.
            let spawner = tokio::runtime::Handle::current();
            move || {
                // REQ-SHADOW-041: harness reminder bodies FIRST — the
                // model reads the completion facts before any fresh
                // steering. Side-effect-free by design (see the slot doc).
                // Only a USER line resets the chain cap: core consults this
                // source at EVERY tool boundary, so an unconditional reset
                // would zero the counter mid-turn and a self-looping hook
                // could never trip the cap.
                let mut injected: Vec<String> = bodies
                    .lock()
                    .map(|mut slot| std::mem::take(&mut *slot))
                    .unwrap_or_default();
                let drained = queue
                    .drain_while(|entry| matches!(route_submit(&entry.text), SubmitRoute::Prompt));
                // Only an OPERATOR line resets the chain cap and feeds the
                // 196/160 consumption side effects. A harness entry draining
                // through this source is possible only if one was parked
                // here by a host — it is delivered, never recorded.
                let user_lines: Vec<String> = drained
                    .iter()
                    .filter(|entry| entry.is_user())
                    .map(|entry| entry.text.clone())
                    .collect();
                if !user_lines.is_empty() {
                    chain.store(0, std::sync::atomic::Ordering::Relaxed);
                }
                for line in &user_lines {
                    // Contract 224 review F-3: an injected line is an accepted
                    // user prompt — BOTH consumption effects fire at this one
                    // consumption point (the 196 history record and the 160
                    // prose gate; the 223 drain chain arms its lines at the
                    // drive_turn entry — this is the injection family's face
                    // of the same ritual). A rewake body (already in
                    // `injected`) skips both — it is not a user prompt.
                    let line = line.clone();
                    let history = history.clone();
                    let session = session.clone();
                    let recall = recall.clone();
                    let arms = arms.clone();
                    arms.arm(spawner.spawn(async move {
                        crate::history::record(
                            history.as_ref(),
                            &line,
                            session.as_deref(),
                            chrono::Utc::now(),
                        );
                        if let Some(recaller) = recall.as_deref() {
                            recaller.note_user_prompt(&line).await;
                        }
                    }));
                }
                injected.extend(drained.into_iter().map(|entry| entry.text));
                injected
            }
        })));
    // Submit the prompt through the single entry: inject plus the
    // matching UserPrompt event in one call (contract 076).
    // A HARNESS body (blocking rewake notice / delegation completion) is
    // delivered as a turn but is not an operator prompt (REQ-SHADOW-041:
    // 来源标注 harness). Neither memory face may fire on it: the 160 recall
    // side-query would run a selector round against a reminder block, and
    // the prose gate would arm a derivation off harness prose — a body of
    // >=3 words armed `prose_seen` on every completion, so memory could
    // derive from text the operator never wrote, so a harness turn starts no
    // selector and simply runs without a recall injection.
    // For a real operator prompt the selector starts HERE and settles during
    // the turn; the TURN LOOP takes its payload at the next request head
    // (contract 160, 2026-11-03 revision), so it rides this same turn.
    if origin == shadow_core::toolkit::QueuedOrigin::User
        && let Some(recaller) = recaller.as_deref()
    {
        let _started = recaller.start_recall_prefetch(agent, line);
    }
    // Contract 160 (2026-09-23 revision): the prose gate arms on real user
    // input — a prompt of >=3 words enables the next due derivation.
    if origin == shadow_core::toolkit::QueuedOrigin::User
        && let Some(r) = recaller.as_deref()
    {
        r.note_user_prompt(line).await;
    }
    // REQ-SHADOW-054-EXPAND: fold every `@` mention on the OPERATOR's line into
    // the model text. This sits at the one place a turn is created, so the
    // idle submit face, the queued-line drain and the rewake chain all get the
    // same behaviour without each remembering to call it.
    //
    // The scan runs over `display_text` when the caller supplied one: a skill
    // body or a command template may legitimately contain `@something`, and
    // attaching a file the operator never asked for would be the one way this
    // feature can surprise them. A line with no `@` costs one scan and no I/O.
    //
    // A HARNESS body is not an operator line at all (REQ-SHADOW-041): a
    // blocking rewake notice or a delegation completion embeds the subagent's
    // answer, which routinely carries `@path` prose, so scanning it would
    // attach files nobody typed.
    let operator_line = if display_text.is_empty() {
        line
    } else {
        display_text
    };
    let expansion = if crate::mention::expands_mentions(origin) {
        crate::mention::expand_mentions(tool_context, line, operator_line).await
    } else {
        crate::mention::MentionExpansion::unchanged(line)
    };
    for warning in &expansion.warnings {
        model.warn_notice(warning.clone());
    }
    let effective_line = expansion.model_text.as_str();
    // Contract 229: an expansion-product submission enters through
    // `submit_expanded_prompt` (the flag the interception arms set), so the
    // turn head fires `user_prompt_expansion` before `user_prompt_submit`.
    // `display_text` carries the operator-facing line (what the operator
    // actually typed) so the TUI renders that instead of the expanded body.
    let submit_result = if model.pending_expanded_submission {
        model.pending_expanded_submission = false;
        let display = if display_text.is_empty() {
            line
        } else {
            display_text
        };
        agent.submit_prompt_parts(effective_line, display, ide_summary, expansion.images, true)
    } else {
        let display = resolved_display_text(display_text, operator_line, expansion.expanded);
        agent.submit_prompt_parts(
            effective_line,
            display,
            ide_summary,
            expansion.images,
            false,
        )
    };
    let prompt_event = match submit_result {
        Ok(event) => event,
        Err(e) => {
            model.error_notice(format!("{e}"));
            // Contract 160 (2026-11-03 revision): the selector started a few
            // lines above, but no turn will run — close it out, or it settles
            // for a prompt that was never submitted and rides the NEXT one
            // (this early return bypasses turn_settle entirely).
            if let Some(recaller) = recaller.as_deref() {
                recaller.finish_recall_prefetch();
            }
            // Contract 223 2026-09-29b revision (review F-1): the failed
            // submission does not strand the lines queued behind it — the
            // next head rides the same drain chain (history record + route),
            // and an empty queue lands idle. `TurnDrive::Handled` therefore
            // always implies an empty queue (the drain chain relies on it).
            return Err(match model.queued.pop_first() {
                Some(next) => TurnDrive::Queued(next),
                None => TurnDrive::Handled,
            });
        }
    };
    // The prompt enters the session JSONL before the turn runs, so
    // the audit projection carries the user's input (contract 065).
    if let Some(store) = store {
        persist_user_prompt(
            store,
            session_id,
            &prompt_event,
            agent.tool_context().file_history(),
            model,
        );
    }
    // The prompt also enters the render timeline as its own `User` block
    // (contract 131) — but ONLY for a real operator submission: a harness
    // body (blocking rewake notice / delegation completion, QueuedOrigin::
    // Harness) is not operator input and must not wear the operator input's
    // dark `› ` block (the history-purity symmetry: it never enters
    // history.jsonl either). Exactly one fold for the operator case — the
    // same `prompt_event` the store persists is the one the model folds,
    // so persistence and rendering cannot drift. Applying before the turn
    // drives also closes the previous turn's assistant block at the visual
    // seam (the `User` block lands between the two turns' replies).
    if origin == shadow_core::toolkit::QueuedOrigin::User {
        model.apply(prompt_event);
    }
    // Drive the turn in a nested scope: the run future borrows the
    // agent mutably, and a cancel line interrupts it via the cloned
    // signal (contract 050). A 100ms tick drives the activity
    // animation and refreshes the live stats (contract 131).
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let turn_started = std::time::Instant::now();
    // Live event consumption (contract 149): every event the turn
    // produces is applied to the model the moment it is broadcast,
    // so deltas render while the turn is still running. The
    // completion arm below replays only the tail this receiver
    // never saw (seq cursor), keeping persistence sourced from
    // `run_turn`'s returned list — rendering and persistence stay
    // single-sourced on the same event stream. Subscribing before
    // the future is pinned keeps the immutable borrow clear of the
    // mutable borrow `run` holds on the agent.
    let turn_rx = agent.subscribe();
    let live_seq: u64 = 0;
    // The cumulative dropped-event count behind the coalesced lag notice
    // (2026-10-20): a long delegation's reasoning stream overflows the
    // 256-slot bus repeatedly, and one notice per `Lagged` filled the
    // timeline and evicted the `task` cards.
    let lagged_total: u64 = 0;
    // A fresh turn must not inherit queued decisions from a
    // cancelled/dead predecessor (contract 153).
    approval_gate.reset(notify_rx);
    // The question twin (contract 189): drain stale dialog-open signals and
    // decline any leftover park.
    while question_rx.try_recv().is_ok() {}
    let _resolved = question_gate.resolve(shadow_protocol::QuestionOutcome::Declined);
    // Mid-turn streaming persistence (contract 155): per-turn
    // cursor, so no state leaks across turns. The flush lane
    // carries each throttled batch to a blocking task, so the
    // fsync never stalls this loop (155 review fix).
    let flusher = LiveTurnFlusher::new(std::time::Duration::from_millis(500));
    let flush_lane = FlushLane::new();
    // Live ctx-usage handle (contract 176): cloned BEFORE the
    // turn future pins the `&mut agent` borrow — the clone
    // observes every publication the loop makes mid-turn, which
    // is how the footer's ctx% refreshes while the turn runs.
    let ctx_snapshot = agent.ctx_snapshot();
    // Live hit-rate handle (2026-09-10 revision): same handle shape, the
    // ticker reads the tenths-of-a-percent rate mid-turn instead of
    // waiting for the completion arm's full refresh_stats.
    let hit_rate_snapshot = agent.hit_rate_snapshot();
    // Live compaction flag (contract 027 revision 2026-09-29b): same handle
    // family again — the ticker lights the `compacting` word while an AUTO
    // threshold round's summary request is in flight mid-turn.
    let compaction_flag = agent.compaction_active_handle();
    // The producer-side event mirror (contract 213 revision): taken BEFORE
    // the turn future borrows the agent — after a broadcast lag it is the
    // only complete view of the running turn, and the flusher re-baselines
    // from it instead of freezing mid-turn persistence.
    let events_mirror = agent.events_mirror();
    // The mirror is the mid-turn persistence source and still holds the
    // PREVIOUS turn until `run_turn` clears it on its first poll; clear it
    // here so no flush window can ever read a stale turn's seqs 1..N
    // against this turn's fresh cursor.
    shadow_protocol::lock::write(&events_mirror).clear();
    // The delegation stop face (2026-10-20): the runner handle is taken
    // BEFORE the turn future pins `agent`'s `&mut`, so the live view's `x`
    // key can stop a child while the turn runs. A `Deref`-through context
    // read is impossible mid-turn for the same borrow reason the other
    // handles above are captured here.
    let subagent_runner = agent.tool_context().subagent().cloned();
    Ok(TurnLive {
        rewake_notify,
        delegation_notify,
        rewake_runner,
        rewake_bodies,
        rewake_unlogged,
        turn_history_entries,
        ticker,
        turn_started,
        turn_rx,
        live_seq,
        lagged_total,
        flusher,
        flush_lane,
        ctx_snapshot,
        hit_rate_snapshot,
        compaction_flag,
        events_mirror,
        subagent_runner,
    })
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the shutdown receiver and the cancel flag are cheap handles consumed by the select arms' ownership"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "documented above; the turn touches every loop collaborator by design"
)]
pub(crate) async fn drive_turn(
    line: &str,
    display_text: &str,
    ide_summary: &str,
    origin: shadow_core::toolkit::QueuedOrigin,
    agent: &mut AgentLoop,
    model: &mut Model,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &Renderer,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    branch: &super::BranchShare,
    approval_gate: &DialogApprovalGate,
    notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &shadow_core::toolkit::ParkQuestionGate,
    question_rx: &mut tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    tool_context: &shadow_core::ToolContext,
    recaller: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    memory_arms: &MemoryArms,
    history: Option<&shadow_rollout::HistoryLog>,
    rx: &mut tokio::sync::mpsc::Receiver<Event>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    cancel: &shadow_core::agent::CancelSignal,
    router: &mut RouterState,
    prompt: &mut crate::editing::LineEdit,
    history_nav: &mut crate::history::HistoryNav,
    debug: &shadow_core::agent::DebugEmitter,
    title_pending: &mut bool,
    rewake_chain: &std::sync::Arc<std::sync::atomic::AtomicU32>,
    // REQ-SHADOW-047: the diagnostics face — the ticker's resource readout
    // source and the mid-turn alert drain channel.
    diag: Option<&shadow_debug::DiagShare>,
    diag_alert_rx: &mut tokio::sync::mpsc::UnboundedReceiver<shadow_debug::AlertRecord>,
    // REQ-SHADOW-049-PILL: the live selection cache. The busy loop renders the
    // same input band, so its two dismissal gestures answer through the same
    // cache the idle editor uses — one owner, so the pill and the injection
    // path cannot disagree.
    ide_cache: &shadow_ide::CachedSelection,
) -> TurnDrive {
    match snapshot_turn(
        line,
        display_text,
        ide_summary,
        origin,
        agent,
        model,
        store,
        session_id,
        approval_gate,
        notify_rx,
        question_gate,
        question_rx,
        tool_context,
        recaller.clone(),
        memory_arms,
        history,
        rewake_chain,
    )
    .await
    {
        Ok(gathered) => {
            drive_loop(
                gathered,
                agent,
                model,
                terminal,
                renderer,
                store,
                session_id,
                branch,
                approval_gate,
                notify_rx,
                question_gate,
                question_rx,
                tool_context,
                recaller.as_ref(),
                rx,
                shutdown_rx,
                cancel,
                router,
                prompt,
                history_nav,
                debug,
                title_pending,
                rewake_chain,
                diag,
                diag_alert_rx,
                ide_cache,
            )
            .await
        }
        Err(outcome) => outcome,
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn's select: the nine wake arms share one state machine, and the contract commentary that explains each arm belongs beside it"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "each arm consumes a distinct collaborator; a facade struct would hide which arm touches what"
)]
pub(crate) async fn drive_loop(
    gathered: TurnLive,
    agent: &mut AgentLoop,
    model: &mut Model,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &Renderer,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    branch: &super::BranchShare,
    approval_gate: &DialogApprovalGate,
    notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &shadow_core::toolkit::ParkQuestionGate,
    question_rx: &mut tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    tool_context: &shadow_core::ToolContext,
    recaller: Option<&std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    rx: &mut tokio::sync::mpsc::Receiver<Event>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    cancel: &shadow_core::agent::CancelSignal,
    router: &mut RouterState,
    prompt: &mut crate::editing::LineEdit,
    history_nav: &mut crate::history::HistoryNav,
    debug: &shadow_core::agent::DebugEmitter,
    title_pending: &mut bool,
    rewake_chain: &std::sync::Arc<std::sync::atomic::AtomicU32>,
    diag: Option<&shadow_debug::DiagShare>,
    diag_alert_rx: &mut tokio::sync::mpsc::UnboundedReceiver<shadow_debug::AlertRecord>,
    // REQ-SHADOW-049-PILL: the busy select renders the input band too, so its
    // two dismissal gestures answer through the same cache the idle editor
    // uses (one owner: the cache, so the pill and the injection path cannot
    // disagree).
    ide_cache: &shadow_ide::CachedSelection,
) -> TurnDrive {
    let TurnLive {
        rewake_notify,
        delegation_notify,
        rewake_runner,
        rewake_bodies,
        rewake_unlogged,
        turn_history_entries,
        mut ticker,
        turn_started,
        mut turn_rx,
        mut live_seq,
        mut lagged_total,
        mut flusher,
        mut flush_lane,
        ctx_snapshot,
        hit_rate_snapshot,
        compaction_flag,
        events_mirror,
        subagent_runner,
    } = gathered;
    #[allow(
        unused_mut,
        reason = "the shutdown watch is polled by `changed()`, which takes `&mut self` through the select"
    )]
    let mut shutdown_rx = shutdown_rx;
    let mut run = Box::pin(agent.run_turn());
    model.activity = Activity {
        running: true,
        // Fresh turn: no text is flowing yet (contract 131 revision — the
        // glyph starts in the visible blink state, not a stale streaming
        // solid inherited from the previous turn).
        streaming: false,
        ..model.activity
    };
    // Render discipline (contract 176): the loop head no longer
    // draws unconditionally. Each wake marks the frame dirty or
    // paints by policy; the tick quantifies streaming bursts to
    // its 100ms cadence (the B6 fix — the probe baseline showed
    // ~900 paints/s per-event vs the ≤10/s cap here).
    let mut frame_dirty = false;
    // REQ-SHADOW-047: the alert arm's open gate (the 97afaf5 F2 lesson: a
    // closed receiver is instantly ready and would win every select).
    let mut diag_alerts_open = true;
    // The loop is value-bearing (contract 223): the completion arm breaks
    // with the queue's head line, and the tail turns it into
    // `TurnDrive::Queued` so the idle submit chain (history + route_submit)
    // stays the single drain point.
    /// Bundles the loop's fixed cast for `ExitCtx` and settles the turn.
    ///
    /// Every terminal arm of `drive_loop` needs the same eight-borrow bundle and
    /// differs only in the residue cursor; spelling the struct at each of the
    /// twelve sites was the bulk of the loop's exit code. A macro (not a function)
    /// because the bundle borrows `&mut agent` / `&mut model` / `&mut flusher`
    /// that the arms also hold: passing them through a call would move the borrows
    /// out of the arm's own scope, which the loop's `run` future forbids.
    macro_rules! exit_turn {
        ($cursor:expr) => {
            ExitCtx {
                agent,
                model,
                store,
                session_id,
                flusher: &mut flusher,
                flush_lane: &mut flush_lane,
                rewake_unlogged: &rewake_unlogged,
                rewake_runner: rewake_runner.as_ref(),
            }
            .exit_turn($cursor)
            .await
        };
    }
    // (see `exit_turn!` above: the arms all settle through one funnel.)

    let drained_next = loop {
        tokio::select! {
            // Biased with the run future first (155 review fix):
            // when the turn completes in the same wake window as
            // the shutdown watch flipping (or any other arm going
            // ready), the completion arm wins deterministically —
            // a random pick could drop a completed turn's
            // Ok(events) list on the shutdown arm's floor. While
            // the run future is pending the poll falls through to
            // the other arms as usual, so bias adds no starvation.
            biased;
            result = &mut run => {
                // The future has completed: dropping it releases
                // the mutable borrow so the agent can be reset.
                drop(run);
                let settled = turn_settle(SettleCtx {
                    result,
                    recaller: recaller.map(std::convert::AsRef::as_ref),
                    agent,
                    model,
                    terminal,
                    renderer,
                    store,
                    session_id,
                    branch,
                    approval_gate,
                    notify_rx,
                    question_gate,
                    live_seq,
                    flusher: &mut flusher,
                    flush_lane: &mut flush_lane,
                    rewake_unlogged: &rewake_unlogged,
                    rewake_bodies: &rewake_bodies,
                    prompt,
                    title_pending,
                    diag,
                })
                .await;
                let next = match settled {
                    TurnSettleOutcome::Next(next) => next,
                    TurnSettleOutcome::Exit { residue_cursor } => {
                        return exit_turn!(residue_cursor);
                    }
                };
                break next;
            }
            // Turn-loop hangup arm (shadow-145): drain and exit.
            _ = shutdown_rx.changed() => {
                // Terminal hangup mid-turn (contract 145): drop
                // the run borrow, then land whatever the turn
                // already STREAMED — the hangup must not eat the
                // streamed blocks (contract 155). The flush
                // source is the flusher's own residue (pending +
                // skipped), NEVER `agent.last_events()`: that
                // field is only assigned at a completed turn's
                // error tail, and a dropped future never reaches
                // it (155 review fix — a stale prior-failure list
                // here duplicated already-landed lines).
                drop(run);
                // REQ-SHADOW-041 residual closure: the hangup is one face of the
                // shared exit funnel — settle the flush lane, land the residue,
                // log the notices (slot + a final runner take) and persist the
                // pending failure batch (contract 184 F4), like every other
                // terminal exit.
                return exit_turn!(0);
            }
            // Park-driven dialog (contract 169 revision, queue revision
            // 2026-10-23): the signal carries no payload — it means "the ask
            // queue changed". The gate's FRONT is the single source, so the
            // rendered ask and the resolvable ask cannot diverge even with
            // several queued. Biased BEFORE the ticker/event arms so a parked
            // ask's dialog paints ahead of any delta backlog.
            signal = notify_rx.recv() => {
                if signal.is_none() {
                    // The gate's sender is gone (session teardown): nothing
                    // can park anymore. Keep the loop alive; the shutdown /
                    // completion arms remain the exits.
                }
                sync_approval_dialog(approval_gate, model);
                // Approval notify is an immediate wake (contract
                // 176): the dialog opening paints the same frame
                // (169's same-frame visibility, now explicit).
                if render_policy(WakeKind::ApprovalNotify) == DrawDecision::DrawNow {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                }
            }
            // Park-driven question dialog (contract 189): the dialog opens
            // from the gate's signal, never from the audit event stream —
            // and it paints the same frame it opens in.
            signal = question_rx.recv() => {
                if let Some(QuestionSignal::Opened { payload }) = signal {
                    model.question = Some(shadow_tui::render::QuestionView::new(payload));
                    model.activity.streaming = false;
                }
                if render_policy(WakeKind::ApprovalNotify) == DrawDecision::DrawNow {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                }
            }
            // REQ-SHADOW-041: a background asyncrewake completion while the
            // turn runs. Drained through the RUNNER HANDLE (the turn future
            // owns the exclusive agent borrow): the blocking completions'
            // reminder bodies ride the mid-turn slot — the queued-prompt
            // source delivers them at the NEXT tool boundary of THIS turn
            // (the CC busy attachment semantics) — and every notice lands
            // in the unlogged slot for the completion arm to mint, persist
            // and render with the agent's own envelope. The chain cap
            // counts here too: past it the completion degrades to the
            // event plus a named diagnostic, no body.
            () = async {
                match rewake_notify.as_ref() {
                    Some(notify) => notify.notified().await,
                    None => std::future::pending().await,
                }
            }, if rewake_notify.is_some() => {
                let drained = rewake_runner
                    .as_ref()
                    .map(|runner| runner.take_rewake_notices())
                    .unwrap_or_default();
                let mut warn = |line: String| model.warn_notice(line);
                for body in rewake_bodies_from(&drained, rewake_chain, &mut warn) {
                    if let Ok(mut slot) = rewake_bodies.lock() {
                        slot.push(body);
                    }
                }
                if let Ok(mut slot) = rewake_unlogged.lock() {
                    slot.extend(drained);
                }
            }
            // A DETACHED `task` delegation finished while this turn runs
            // (2026-10-29). The idle loop has always armed this notify, but
            // the BUSY select did not — so a child finishing mid-turn had
            // no consumer at all and its result waited for a turn boundary
            // that might be an hour away (measured: three children finished
            // at 23:51 / 23:59 / 00:12 inside ONE turn that started at
            // 23:23, and the delivered bodies only existed in the child run
            // logs). The body rides the SAME mid-turn slot the hook rewake
            // arm uses, so the queued-prompt source hands it to the model at
            // the next tool boundary of THIS turn instead of the next one.
            //
            // The chain cap applies here exactly as it does on the idle arm
            // and the submit arm: an unattended completion → follow-up-turn
            // chain must be bounded. Past the cap the completion stays IN
            // THE QUEUE (it is persistent, unlike the ephemeral hook
            // notices), so not draining is the lossless deferral, and the
            // operator's next submission drains it.
            () = async {
                match delegation_notify.as_ref() {
                    Some(notify) => notify.notified().await,
                    None => std::future::pending().await,
                }
            }, if delegation_notify.is_some() => {
                if let Some(runner) = subagent_runner.as_ref() {
                    let mut warn = |line: String| model.warn_notice(line);
                    drain_mid_turn_completions(
                        runner.as_ref(),
                        rewake_chain,
                        &rewake_bodies,
                        &mut warn,
                    );
                }
            }
            _ = ticker.tick() => {
                // Contract 176: the tick quantifies presentation.
                // It pulls the ctx snapshot first (the footer's
                // ctx% refreshes mid-turn instead of waiting for
                // the completion arm), then paints ONLY when
                // something visible changed: an event-dirtied
                // frame, a stats change, or the blink phase flip
                // (every ACTIVITY_BLINK_TICKS = 500ms, contract 131
                // revision). A silent tool run therefore paints 2
                // frames per second instead of every 100ms tick,
                // while the elapsed clock still advances at the
                // same 0.5s granularity — never frozen (the
                // 2026-09-01 field fix froze the `run Ns` clock for
                // a whole tool run and the operator read it as a
                // hang; 2fps keeps it visibly moving).
                //
                // The elapsed-seconds advance stays UNCONDITIONAL
                // (same field fix): a parked dialog (no events, no
                // keys) freezes both advance and paint — modal,
                // accepted.
                let stats_before = model.stats.clone();
                let (used, window) = ctx_snapshot.get();
                model.stats.ctx_used = used;
                model.stats.ctx_window = window;
                // Contract 230 revision (2026-11-03): the branch label is
                // refreshed mid-turn too. A tool can move HEAD mid-turn
                // (`git switch` run by the model or an `!` command's
                // successor), and waiting for the completion arm left the
                // footer naming the old branch for the rest of a long turn.
                // The read happens on the poller thread; this tick only
                // clones the published snapshot — `tool_context` is a shared
                // `&` here, so the run future's `&mut agent` borrow does not
                // cover it either.
                if let Some(label) = branch.label_for(&tool_context.cwd().get()) {
                    label.clone_into(&mut model.stats.branch);
                }
                // The background-delegation band's mid-turn data source
                // (2026-10-22): a detached child's records never reach the
                // model, so the row set is POLLED here — the same reconcile
                // `refresh_stats` runs for the idle loop. This arm is the
                // one mid-turn sync point that may touch the runner: the
                // run future holds `&mut agent`, but the runner handle was
                // cloned before it was pinned. A change flips the frame
                // dirty so the same tick's paint decision below catches it.
                let running = subagent_runner
                    .as_ref()
                    .map(|runner| runner.running_delegations())
                    .unwrap_or_default();
                if model.sync_running_delegations(&running) {
                    frame_dirty = true;
                }
                // The hit rate refreshes mid-turn too (2026-09-10 revision
                // of contract 176): the snapshot handle publishes after
                // every usage chunk, so the footer follows within one tick
                // instead of freezing until the completion arm.
                model.stats.cache_hit = hit_rate_snapshot.get();
                // REQ-SHADOW-047-TUI: the resource readout refreshes
                // mid-turn too — same snapshot-injection discipline as the
                // hit rate above (never an event).
                if let Some(diag) = diag
                    && let Some(sample) = diag.snapshot()
                {
                    model.stats.rss_bytes = Some(sample.rss_bytes);
                    model.stats.cpu_milli_pct = Some(sample.cpu_milli_pct);
                }
                // The auto-compaction round lights the dedicated spinner word
                // (contract 027 revision 2026-09-29b): read from the same
                // live-handle family — the run future pins `&mut agent`, so
                // the ticker reads the atomic.
                let compacting_before = model.activity.compacting;
                model.activity.compacting = compaction_flag
                    .load(std::sync::atomic::Ordering::Relaxed);
                let compacting_flip = model.activity.compacting != compacting_before;
                let dialog_parked = model.approval.is_some();
                if !dialog_parked {
                    model.activity = model
                        .activity
                        .advance(turn_started.elapsed().as_secs());
                }
                // The blink phase flip is the animation's own repaint
                // clock: tick just advanced, so the flip lands exactly on
                // multiples of ACTIVITY_BLINK_TICKS.
                let blink_flip = model
                    .activity
                    .tick
                    .is_multiple_of(shadow_tui::render::ACTIVITY_BLINK_TICKS);
                // Contract 236: the running tool cards' live elapsed advances
                // on that SAME 500ms flip rather than on every 100ms tick, so
                // a silent tool run still costs only the 2 frames/second
                // contract 176 budgets for it while the clock visibly counts.
                // The value is derived from the start record's ts, never
                // accumulated, so a skipped or parked tick cannot drift it. A
                // changed head text marks this frame dirty inside the same
                // paint decision below.
                let clocks_advanced = !dialog_parked
                    && blink_flip
                    && model.advance_live_tool_clocks(chrono::Utc::now());
                if render_policy(WakeKind::Ticker) == DrawDecision::DrawIfDirty
                    && !dialog_parked
                    && (frame_dirty
                        || clocks_advanced
                        || model.stats != stats_before
                        || blink_flip
                        || compacting_flip)
                {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                }
                // Throttled mid-turn flush (contract 155): the
                // session file grows in whole-block lines while
                // the turn streams. The fsync runs on the
                // dedicated blocking task — never on this loop
                // (155 review fix: a slow disk no longer stalls
                // rendering, keys or live consumption).
                flusher.settle(&mut flush_lane);
                // Single-flight discipline (2026-09-21 revision): a batch
                // whose outcome has not been reported yet is never
                // displaced — its write may land after a detach, and the
                // re-queued copy would append the landed lines twice. A
                // busy lane simply skips this window; the events land on a
                // later window or the completion tail (which WAITS the
                // port out before it filters — settle_waiting — so the
                // batch can never land twice).
                if let (Some(store), Some(sid)) = (store, session_id)
                    && flusher.due(std::time::Instant::now())
                    && !flush_lane.busy()
                {
                    // The producer mirror is the source (2026-10-21): the
                    // read lock is held only for the tail copy.
                    let batch =
                        flusher.take_batch(&shadow_protocol::lock::read(&events_mirror));
                    if !batch.is_empty() {
                        let task_store = store.to_owned();
                        let sid = sid.to_owned();
                        let tx = flush_lane.send(batch.clone());
                        tokio::spawn(async move {
                            let result =
                                tokio::task::spawn_blocking(move || {
                                    task_store.append_batch(&sid, &batch)
                                })
                                .await;
                            let ok = result.is_ok_and(|r| r.is_ok());
                            let _ = tx.send(ok);
                        });
                    }
                }
            }
            // The live bus arm (contract 149): apply each event as
            // it is produced. A `Lagged` receiver is NOT silent
            // (contract 175): the dropped events would poison the
            // `live_seq` cursor — the completion replay skips
            // `seq <= live_seq`, so a stale cursor after a lag
            // would permanently hide the dropped frames — the
            // exact shape of the field report "TUI 只显示到一半，
            // 日志里回答是完整的". The lag surfaces as a warn
            // notice, and the cursor re-anchors on the NEXT
            // received event (the replay then covers everything
            // from that anchor to the end, with no overlap: the
            // dropped events are below the anchor, the applied
            // ones at/above it). Closed means the loop is gone:
            // the turn future settling handles termination.
            // REQ-SHADOW-047-CLI: a diagnostics alert mid-turn — see
            // `surface_diag_alert`.
            alert = diag_alert_rx.recv(), if diag_alerts_open => {
                match alert {
                    Some(alert) => {
                        surface_diag_alert(model, &alert);
                        frame_dirty = true;
                    }
                    None => diag_alerts_open = false,
                }
            }
            received = turn_rx.recv() => {
                // Contract 176 batch drain: the FIRST event arrives
                // via `recv`, then `try_recv` drains up to
                // DRAIN_BOUND more so one wake applies a whole
                // backlog and yields back to the select (input can
                // never starve behind a long burst). Per-event
                // semantics are unchanged: the streaming flag, the
                // 155 flusher push (still per event) and the model
                // apply all run per event. The WAKE paints nothing:
                // it only marks the frame dirty — the next tick
                // quantifies the render (contract 175 lag handling
                // is untouched below).
                let mut drained = 0usize;
                match received {
                    Ok(first) => {
                        // Live-only rows never touch the cursor or the
                        // flusher (review fix): a DebugTrace's seq rides
                        // the process-wide debug counter, not the turn's
                        // positional one — booking it as `live_seq` rolls
                        // the replay dedup cursor BACKWARD (re-applying
                        // already-applied events), and pushing it into
                        // the flusher collides the two seq spaces in the
                        // residue sort/dedup. Live-only rows render and
                        // vanish; the store boundary never sees them.
                        let live_only = is_live_only(&first);
                        if !live_only {
                            live_seq = first.seq;
                            if let Some(streaming) = streaming_flag_for(&first.kind) {
                                model.activity.streaming = streaming;
                            }
                        }
                        crate::interactive::bridge_cache_usage(debug, &first.kind);
                        model.apply(first);
                        drained += 1;
                        loop {
                            if drained >= DRAIN_BOUND {
                                break;
                            }
                            match turn_rx.try_recv() {
                                Ok(event) => {
                                    // Same live-only gate as the first
                                    // event: live-only rows never move
                                    // `live_seq`.
                                    let live_only = is_live_only(&event);
                                    if !live_only {
                                        live_seq = event.seq;
                                        if let Some(streaming) =
                                            streaming_flag_for(&event.kind)
                                        {
                                            model.activity.streaming = streaming;
                                        }
                                    }
                                    crate::interactive::bridge_cache_usage(debug, &event.kind);
                                    model.apply(event);
                                    drained += 1;
                                }
                                Err(
                                    tokio::sync::broadcast::error::TryRecvError::Empty
                                        | tokio::sync::broadcast::error::TryRecvError::Closed,
                                ) => break,
                                Err(
                                    tokio::sync::broadcast::error::TryRecvError::Lagged(n),
                                ) => {
                                    // Contract 175 semantics stay the
                                    // single lag owner: surface the drop.
                                    // Persistence is unaffected — the
                                    // flusher reads the producer mirror,
                                    // never the bus (2026-10-21).
                                    lagged_total = lagged_total.saturating_add(n);
                                    model.note_live_view_lag(lagged_total);
                                    break;
                                }
                            }
                        }
                        // MarkDirty, never paint (contract 176):
                        // the applied batch waits for the tick.
                        if render_policy(WakeKind::TurnEvent)
                            == DrawDecision::MarkDirty
                        {
                            frame_dirty = true;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        // Presentation-only (2026-10-21): the flusher reads
                        // the producer mirror, so a lag cannot touch
                        // persistence.
                        lagged_total = lagged_total.saturating_add(n);
                        model.note_live_view_lag(lagged_total);
                        frame_dirty = true;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        // The bus sender lives in the agent loop,
                        // which outlives the turn future; Closed
                        // mid-turn cannot deliver more events.
                    }
                }
            }
            event = rx.recv() => {
                let Some(event) = event else {
                    // Input stream dead mid-turn (contract 145):
                    // land whatever the turn already streamed
                    // before leaving (contract 155). Same source
                    // rule as the hangup arm: the flusher's own
                    // residue, never the completed-turn view.
                    drop(run);
                    return exit_turn!(0);
                };
                // Dialog keys first (contract 153 / 169 revision):
                // the view owns the keyboard exclusively while
                // open — the router below is NOT reached (unlisted
                // keys are swallowed here: scroll/help/tool-toggle
                // must not act behind the view, and a modified
                // ctrl+c must not become a turn interrupt); a
                // decision closes the dialog in the same step — no
                // Granted-event wait.
                if model.approval.is_some() {
                    if let Some(view_key) = approval_view_key(&event, true) {
                        match view_key {
                            ApprovalKey::Navigate(down) => {
                                // Same render-source rule as the
                                // idle arm: move the model's row.
                                model.approval_selected =
                                    approval_step(model.approval_selected, down);
                            }
                            ApprovalKey::Confirm => {
                                apply_approval_key(
                                    approval_gate,
                                    tool_context,
                                    model,
                                    approval_confirmed(model.approval_selected),
                                );
                            }
                            ApprovalKey::CancelRequest => {
                                let _resolved = approval_gate
                                    .resolve(shadow_core::toolkit::Approval::Deny);
                                // Same promotion rule as the idle arm.
                                sync_approval_dialog(approval_gate, model);
                            }
                            other => {
                                apply_approval_key(
                                    approval_gate,
                                    tool_context,
                                    model,
                                    other,
                                );
                            }
                        }
                    }
                    // Dialog keys are an immediate wake (contract
                    // 176): navigation highlight and the decision's
                    // dialog close paint this frame.
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                    continue;
                }
                // The question dialog owns the keyboard exclusively while
                // open (contract 189): same discipline as the approval view
                // above — unlisted keys never reach the router.
                if route_question_key(question_gate, model, &event) {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                    continue;
                }
                // The subagent live view owns the keyboard exclusively while
                // open (contract 213) — MID-TURN this is not cosmetic: the
                // router maps a running Esc to Interrupt, so without this
                // dispatch closing the view with Esc would CANCEL the whole
                // turn and every running delegation with it (the 213 review
                // repro: two spawned children died as `cancelled`, 0 tokens).
                // While the view is open, Esc/Ctrl-C/Ctrl-R close it and
                // every other key is swallowed; `x` stops the selected
                // delegation (2026-10-20) — the one action inside the view
                // that must reach the runner while the turn future owns the
                // loop's `&mut`. The runner handle is read from the context
                // (shared, `&self`) before the dispatch.
                if model.subagent_view.is_some() {
                    dispatch_subagent_view_key_with(model, &event, subagent_runner.as_ref());
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                    continue;
                }
                // The task panel closes with Esc MID-TURN too (contract 174
                // revision, the single-source dispatch): the router maps a
                // running Esc to Interrupt, so without this arm closing the
                // panel would cancel the running turn with it.
                if dispatch_task_panel_key(model, &event, false) {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                    continue;
                }
                // The ↑/↓ visual-row decision needs the same wrap width
                // the last draw used (community bug #3) — sync first.
                router.input_width = model.input_width;
                let action = key_router(&event, router, true, prompt.text(), prompt.cursor());
                match action {
                    UiAction::Interrupt => {
                        cancel.cancel();
                        // A cancelled turn unwinds its parked ask
                        // as Deny (contract 153) instead of
                        // hanging on an unresolved dialog. No
                        // pre-decision injection: an ask that has
                        // not parked yet is settled by the
                        // cancel-aware wait (contract 169 revision):
                        // the signal wakes parked awaits directly.
                        approval_gate.cancel_all_deny();
                        // Every ask was just denied, so this necessarily
                        // clears the pane — but the resync is the single
                        // writer, which keeps the invariant true by
                        // construction rather than by assumption.
                        sync_approval_dialog(approval_gate, model);
                        // The cancelled turn's parked question declines
                        // (contract 189): the turn unwinds with the refusal
                        // backfilled, never hangs on the dialog.
                        let _resolved = question_gate
                            .resolve(shadow_protocol::QuestionOutcome::Declined);
                        sync_question_dialog(question_gate, model);
                        // Contract 223: the interrupt restores every queued
                        // line into the editor (the CC cancel shape). The
                        // 2026-09-29b revision (review F-5) keeps an
                        // unsubmitted mid-turn draft too — the merge puts
                        // the queue AHEAD of the draft (FIFO age order), so
                        // text typed mid-turn is never lost to a cancelled
                        // run. The render-copy sync below paints it this
                        // frame.
                        restore_queue_into_editor(&model.queued, prompt);
                    }
                    UiAction::Exit => {
                        drop(run);
                        return exit_turn!(0);
                    }
                    UiAction::Scroll(delta) => model.scroll_by(delta),
                    UiAction::ScrollPage(direction) => {
                        model.scroll_by(direction.saturating_mul(model.page_scroll_step()));
                    }
                    UiAction::ScrollToBottom => model.scroll_to_bottom(),
                    UiAction::ToggleLatestTool => {
                        if let Some(call_id) = model.toggle_latest_tool() {
                            hydrate_task_card_streams(model, store, session_id, &call_id);
                        }
                    }
                    // The task panel opens MID-TURN too (contract 174
                    // revision): the router emits the action in every loop
                    // state, so the busy match must arm it like idle/bang —
                    // a missing arm swallowed the key with zero feedback.
                    UiAction::ToggleTaskPanel => model.toggle_tasks_panel(),
                    UiAction::OpenSubagentView => {
                        // Mid-turn is exactly when the view matters
                        // (contract 213): watch the delegation run. Only
                        // reachable with the view closed — the modal
                        // dispatch above owns Ctrl-R while it is open.
                        if !model.open_subagent_view() {
                            model.info_notice(
                                "no delegation to show (Ctrl-R lists running subagents)"
                                    .to_owned(),
                            );
                        }
                        hydrate_subagent_view_logs(model, store, session_id);
                    }
                    UiAction::HelpToggle => model.help = !model.help,
                    // Contract 223 revision of the old NOT-an-editing-surface
                    // shape: the editor is a live surface MID-TURN (the CC
                    // editor is always active) — every edit action buffers
                    // into the prompt instead of dropping. 2026-10-15 用户
                    // 报告修复: Up/Down run the SAME semantics as idle
                    // (contract 195/196) — vertical caret dispatch on a
                    // multi-line buffer, prompt-history recall at the
                    // first/last line. The former scroll mapping fought the
                    // shipped help text (`↑/↓ 历史/光标`) and the 196 face;
                    // timeline scrolling keeps its dedicated keys
                    // (PageUp/PageDown, the wheel — the 195 contract).
                    UiAction::CaretUp => {
                        // Visual rows (community bug #3): the layout the
                        // render draws — width from the last frame.
                        let rows = shadow_tui::render::input_visual_rows(
                            prompt.text(),
                            model.input_width,
                            model.ide_pill.as_deref(),
                        );
                        prompt.caret_up(&rows);
                    }
                    UiAction::CaretDown => {
                        let rows = shadow_tui::render::input_visual_rows(
                            prompt.text(),
                            model.input_width,
                            model.ide_pill.as_deref(),
                        );
                        prompt.caret_down(&rows);
                    }
                    UiAction::HistoryPrevious | UiAction::HistoryNext => {
                        // The same walk the idle arm runs (contract 196):
                        // recall replaces the whole buffer with the caret
                        // at the tail. No log means an empty snapshot, and
                        // an empty walk is a no-op.
                        if let Some(text) = history_nav.walk(
                            &turn_history_entries,
                            matches!(action, UiAction::HistoryPrevious),
                            prompt.text(),
                        ) {
                            prompt.replace_text(&text);
                        }
                    }
                    // REQ-SHADOW-049-PILL: the pill is visible MID-TURN too
                    // (the input band renders in both regimes), so the busy
                    // loop must answer the same two dismissal gestures as the
                    // idle editor. Backspace on an EMPTY buffer discards the
                    // pill instead of a no-op.
                    UiAction::DismissIdePill => {
                        // The CACHE owns the dismissal, so the submit choke
                        // point honours it too — a row that stops drawing the
                        // pill must not keep injecting it
                        // (REQ-SHADOW-049-PILL-DISMISS).
                        ide_cache.consume();
                        model.ide_pill = None;
                    }
                    UiAction::CaretLeft => prompt.left(),
                    UiAction::CaretRight => prompt.right(),
                    UiAction::CaretHome => prompt.line_home(),
                    UiAction::CaretEnd => prompt.line_end(),
                    UiAction::KillToLineStart => prompt.kill_to_line_start(),
                    UiAction::DeleteForward => prompt.delete_forward(),
                    UiAction::Newline { eat_backslash } => prompt.newline(eat_backslash),
                    UiAction::Char(c) => prompt.insert(&c.to_string()),
                    UiAction::Insert(text) => prompt.insert(&text),
                    UiAction::Backspace => {
                        // Same pill rule as the idle editor: an empty buffer's
                        // Backspace answers the pill, never a silent no-op.
                        if prompt.text().is_empty() && model.ide_pill.is_some() {
                            ide_cache.consume();
                            model.ide_pill = None;
                        } else {
                            prompt.backspace();
                        }
                    }
                    UiAction::Submit(line) => {
                        // Contract 223 enqueue: an idle-only command refuses
                        // at enqueue time (the 192 refusal notice — the line
                        // stays for the idle submit), a blank Enter queues
                        // nothing, and any other line joins the FIFO. Never
                        // an interrupt, never a silent swallow.
                        // Contract 223 2026-09-29b revision (review F-4):
                        // the line TRIMS before queueing — the idle path
                        // submits `text.trim()`, so the queued form must be
                        // byte-identical or history.jsonl and the session
                        // JSONL diverge on whitespace depending on whether
                        // the line was queued.
                        let line = line.trim().to_owned();
                        if let Some(refusal) = busy_refusal_for(&line) {
                            model.info_notice(refusal);
                        } else if line.is_empty() {
                            // A blank Enter queues nothing mid-turn (the
                            // trimmed line is the emptiness test, matching
                            // the idle arm's empty `continue`).
                        } else if model.queued.push(line) {
                            prompt.clear();
                        } else {
                            model.warn_notice("prompt queue is full");
                        }
                    }
                    // CycleMode is router-guarded to idle presses (contract
                    // 182) and None carries the router's armed-then-disarmed
                    // Ctrl-C states — both stay no-ops here.
                    UiAction::CycleMode | UiAction::None => {}
                }
                // Input is an immediate wake (contract 176): the
                // echo (scroll, help, interrupt feedback) paints
                // this frame, never waiting for a tick. The prompt
                // text and caret sync here too — mid-turn typing
                // must stay visible (the 141 review-fix buffer).
                model.prompt.clear();
                model.prompt.push_str(prompt.text());
                model.prompt_caret = prompt.cursor();
                // REQ-SHADOW-049-PILL: this regime renders the input band too,
                // and a submit inside it CONSUMES the selection — without the
                // re-derive the row would keep drawing a pill the cache no
                // longer holds for the rest of the turn.
                super::sync_ide_pill(model, ide_cache);
                // The 清空复位 rule mid-turn too (contract 196 fix round): a
                // buffer the operator emptied by hand — or the busy Submit's
                // own clear after enqueue — returns the shared walk to the
                // draft position, exactly like the idle loop's
                // per-iteration sync. No-op at the draft position.
                history_nav.sync_input(prompt.text());
                if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        drop(run);
                        return exit_turn!(0);
                    }
                }
            }
        }
    };
    // Contract 223: the drained head line re-enters the idle submit chain
    // as `TurnDrive::Queued`; an empty queue resolves to the plain Handled.
    if let Some(next) = drained_next {
        return TurnDrive::Queued(next);
    }
    TurnDrive::Handled
}
