//! The approval and question gates' interactive faces: the dialog-backed
//! approval gate (contract 153, queue revision 2026-10-23), the parked
//! question gate's key routing (contract 189), and the shared "promote the
//! queue's front into the model" resyncs.
//!
//! These are the two modal decision surfaces. Both are QUEUE-backed: the
//! dialog's source of truth is the gate's front, never the event stream, so a
//! rendered ask and a resolvable ask cannot diverge even with several parked.
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical.

use super::APPROVAL_ROWS;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use shadow_tui::render::{Model, QuestionKey};

/// Runs the interactive mode.
/// The dialog-backed approval gate (contract 153, revised 2026-08-30; queue
/// revision 2026-10-23): the dialog's source of truth is the PARK QUEUE, not
/// the event stream. `approve` appends the ask and notifies the interactive
/// loop over an unbounded mpsc in the same critical section; the loop renders
/// the FRONT ask and clears it the moment a decision is delivered. The
/// PermissionRequest / Granted / Denied EVENTS stay on the wire for audit
/// (JSONL, hooks, serve) but never drive the dialog.
///
/// WHY A QUEUE (2026-10-23): the original comment here claimed every
/// ask-capable tool is `is_concurrency_safe = false`, so the orchestrator's
/// barrier kept the slot to one occupant. That is false for `task`, which is
/// declared concurrency-safe and deliberately runs its children in parallel
/// segments (contract 188) — and every child inherits this very gate through
/// `child_context_for`. Two concurrent delegations could therefore park at
/// once, and the single slot REPLACED and DENIED the first, silently
/// refusing a delegation the operator never saw. A detached child parking
/// after its parent turn ended hit the same shape from the other side.
///
/// The queue is the fix for both: everyone who asks waits their turn and is
/// answered in arrival order, and an ask whose asker is GONE (dropped
/// receiver — see `ParkSlot`) is pruned instead of being mistaken for a live
/// one or displacing it.
#[derive(Debug)]
pub(crate) struct DialogApprovalGate {
    /// The parked asks awaiting decisions (the core `ParkSlot` FIFO
    /// primitive, 2026-10-23 queue revision: live askers queue in arrival
    /// order, a dropped receiver is pruned, and the FRONT is the ask on
    /// screen). The payload is the full dialog data — rendering from the
    /// queue front is what keeps "what you see" and "what you decide" the
    /// same ask when more than one is waiting.
    pub(crate) slot: shadow_core::toolkit::ParkSlot<
        shadow_tui::render::ApprovalDialog,
        shadow_core::toolkit::Approval,
    >,
    /// park -> loop notification ("the queue changed — resync the dialog").
    /// Deliberately payload-free: the queue is the single source of truth, so
    /// a stale or reordered signal can never paint a different ask than the
    /// one a decision will resolve. Unbounded on purpose: park/resolve happen
    /// at human cadence and `send` must not await -- `approve` polls inside
    /// an orchestrator JoinSet task.
    pub(crate) notify: tokio::sync::mpsc::UnboundedSender<ApprovalSignal>,
}

/// The loop-directed signal: the ask queue changed and the dialog must
/// resync from its front (2026-10-23 queue revision — it carries no payload,
/// so the rendered ask and the resolvable ask cannot diverge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalSignal {
    /// An ask parked: resync the dialog from the queue front.
    Changed,
}

/// The loop-directed question signal (contract 189): a question parked on
/// the shared question gate and the full-screen dialog must open. The same
/// park-driven discipline as [`ApprovalSignal`] — the audit wire carries the
/// ToolCall / ToolResult events, never the dialog state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuestionSignal {
    Opened {
        payload: shadow_protocol::QuestionPayload,
    },
}

/// Builds the interactive question gate (contract 189): the shared park gate
/// with the dialog-open signal on its notify channel.
pub(crate) fn question_gate_with(
    notify: tokio::sync::mpsc::UnboundedSender<QuestionSignal>,
) -> std::sync::Arc<shadow_core::toolkit::ParkQuestionGate> {
    std::sync::Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
        move |payload, _call_id| {
            let _unused = notify.send(QuestionSignal::Opened {
                payload: payload.clone(),
            });
        },
    )))
}

/// Applies one approval-view decision (contract 169 revision): delivers it
/// to the parked ask, closes the dialog in the SAME step, applies the
/// session-allow side effect for the `a` key against exactly the judged
/// text, and leaves the decision on the timeline as an immediate notice
/// (operator-visible truth — not the later PermissionGranted/Denied audit
/// event, which rides the JSONL after the tool finishes).
pub(crate) fn apply_approval_key(
    approval_gate: &DialogApprovalGate,
    context: &shadow_core::ToolContext,
    model: &mut Model,
    key: ApprovalKey,
) {
    match key {
        ApprovalKey::Allow | ApprovalKey::AllowSession | ApprovalKey::Deny => {
            let decision = match key {
                ApprovalKey::Deny => shadow_core::toolkit::Approval::Deny,
                _ => shadow_core::toolkit::Approval::Allow,
            };
            // The resolved payload IS the ask the operator judged (the gate
            // returns the front it took), so the side effects and the notice
            // below cannot be applied to a neighbouring ask in the queue.
            let resolved = approval_gate.resolve(decision);
            let session_allow = key == ApprovalKey::AllowSession;
            if session_allow && let Some(dialog) = resolved.as_ref() {
                context
                    .permission()
                    .inspect(|gate| gate.approve_for_session(&dialog.text));
            }
            if let Some(dialog) = resolved {
                // Verdict marks are contract-literal (169 revision 决策留痕):
                // `✔ approved: …` / `✔ approved (session): …` / `✘ denied: …`.
                let verdict = match (decision, session_allow) {
                    (shadow_core::toolkit::Approval::Allow, true) => {
                        format!("✔ approved (session): {}", dialog.tool)
                    }
                    (shadow_core::toolkit::Approval::Allow, false) => {
                        format!("✔ approved: {}", dialog.tool)
                    }
                    (shadow_core::toolkit::Approval::Deny, _) => {
                        format!("✘ denied: {}", dialog.tool)
                    }
                };
                // Contract 177: the notice carries the single-line command
                // digest (first line + elision count), never the raw
                // multi-line text — a heredoc newline-stripped into one row
                // wrapped into the shadow6.png text wall. The full text was
                // already shown in the dialog and stays in the session log.
                model.info_notice(format!(
                    "{verdict} {}",
                    shadow_tui::render::command_digest(&dialog.text)
                ));
            }
            // Queue revision (2026-10-23): promoting the next ask is part of
            // the SAME key-handling step — the pane closes only when nothing
            // is left, otherwise it re-opens on the next front. This is what
            // makes a queued delegation answerable without waiting for a
            // fresh park signal.
            sync_approval_dialog(approval_gate, model);
        }
        // Handled by the caller before reaching here; unreachable arms stay
        // unrepresentable by construction (caller matches Navigate/Confirm
        // first).
        ApprovalKey::Confirm | ApprovalKey::CancelRequest | ApprovalKey::Navigate(_) => {}
    }
}

/// The idle loop's answer to `IdleWake::Approval` (2026-10-23 queue revision).
///
/// This is the D2 fix in one function. The defect was: a detached child parks
/// while no turn is running, the idle arm CLEARED the dialog and returned, and
/// the child hung silently until the operator's next keystroke denied it at
/// the next turn's reset.
///
/// The invariant the fix encodes — and the one line a growth-minded edit must
/// not undo — is that the idle wake renders the queue front. A background
/// ask is a live ask: "no turn owns the gate while idle" stopped being true
/// when detached delegations landed (2026-10-19).
pub(crate) fn idle_approval_wake(approval_gate: &DialogApprovalGate, model: &mut Model) {
    sync_approval_dialog(approval_gate, model);
}

/// Resyncs the approval dialog from the gate's queue FRONT (2026-10-23 queue
/// revision). ONE helper for both loops: the turn arm and the idle arm must
/// never disagree about what is on screen, or a decision could resolve an ask
/// the operator was not looking at.
///
/// `model.approval` is the render source and the decision target at once —
/// this function is the only writer besides the direct `None` cleanup paths,
/// and it always derives both from the same snapshot. When it closes the
/// dialog it also resets the row highlight, so the next ask starts on Yes
/// rather than inheriting the previous ask's row.
pub(crate) fn sync_approval_dialog(approval_gate: &DialogApprovalGate, model: &mut Model) {
    let Some((dialog, queued)) = approval_gate.front() else {
        model.approval = None;
        model.approval_selected = 0;
        model.approval_queued = 0;
        return;
    };
    let was_open = model.approval.is_some();
    model.approval = Some(dialog);
    model.approval_queued = queued;
    if !was_open {
        // A fresh ask always highlights Yes (the same rule the old open path
        // applied); an already-open pane keeps the row the operator moved to.
        model.approval_selected = 0;
    }
    // A parked ask owns the frame: stop the activity animation from implying
    // the turn is streaming while the operator decides.
    model.activity.streaming = false;
}

/// The question twin of [`sync_approval_dialog`] (contract 189, queue revision
/// 2026-10-23): renders the front question from the gate and closes the pane
/// when nothing live is parked. The question pane carries its own payload, so
/// it needs no depth marker — the dialog itself renders every sub-question.
pub(crate) fn sync_question_dialog(
    question_gate: &shadow_core::toolkit::ParkQuestionGate,
    model: &mut Model,
) {
    model.question = question_gate
        .pending()
        .map(|(_call_id, payload)| shadow_tui::render::QuestionView::new(payload));
}

/// One key's meaning inside the open approval view (contract 169 revision).
/// The view owns the keyboard exclusively while it is open (mode exclusivity):
/// decision keys carry their decision, `CancelRequest` retires only the ask,
/// navigation moves the highlight, and EVERYTHING else is `None` — a key that
/// is not part of the view is ignored outright, never leaked into the prompt
/// editor (the v1 classification heuristic silently answered approvals with
/// characters the operator was typing into the input line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalKey {
    /// Allow this execution (`y`).
    Allow,
    /// Confirm the currently highlighted option with `Enter`.
    Confirm,
    /// Allow AND stop asking for this command for the session (`a`).
    AllowSession,
    /// Refuse this execution (`n`, or `Esc`, or `Enter` on the No option).
    Deny,
    /// Retire only this request (`Ctrl-C`): the turn keeps running.
    CancelRequest,
    /// Move the option highlight (`Up` / `Down`); carries the direction.
    Navigate(bool),
}

/// Classifies one event against the open approval view (contract 169
/// revision). Pure and directly testable. `dialog_open` gates everything:
/// with the view closed (no parked ask — they move together) every key takes
/// its ordinary route. Only Press-kind keys count — auto-repeat must not
/// double-answer (contract 130 discipline).
#[must_use]
pub(crate) fn approval_view_key(event: &Event, dialog_open: bool) -> Option<ApprovalKey> {
    if !dialog_open {
        return None;
    }
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match (key.code, key.modifiers) {
        (KeyCode::Char('y'), KeyModifiers::NONE) => Some(ApprovalKey::Allow),
        (KeyCode::Char('a'), KeyModifiers::NONE) => Some(ApprovalKey::AllowSession),
        (KeyCode::Char('n') | KeyCode::Esc, KeyModifiers::NONE) => Some(ApprovalKey::Deny),
        (KeyCode::Enter, KeyModifiers::NONE) => Some(ApprovalKey::Confirm),
        (KeyCode::Up, KeyModifiers::NONE) => Some(ApprovalKey::Navigate(false)),
        (KeyCode::Down, KeyModifiers::NONE) => Some(ApprovalKey::Navigate(true)),
        // Same modifier discipline as `is_ctrl_c` (.contains): a terminal
        // reporting CONTROL|SHIFT (kitty protocol forwards ctrl+shift+c) must
        // cancel the REQUEST here, not leak to the router as a turn interrupt.
        (KeyCode::Char('c'), mods) if mods.contains(KeyModifiers::CONTROL) => {
            Some(ApprovalKey::CancelRequest)
        }
        _ => None,
    }
}

/// Classifies one event against the open question dialog (contract 189):
/// the key semantics (including the Other-row typing capture) live on the
/// view's single-source `apply_key` handler.
/// Pure and directly testable; `dialog_open` gates everything. Only
/// Press-kind keys count (auto-repeat must not double-activate).
/// `other_focused` retargets ←/→ (community bug #3): ON the Other row
/// they move the text caret; OFF it they flip question pages as before.
#[must_use]
pub(crate) fn question_view_key(
    event: &Event,
    dialog_open: bool,
    other_focused: bool,
) -> Option<QuestionKey> {
    if !dialog_open {
        return None;
    }
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match (key.code, key.modifiers) {
        (KeyCode::Up, KeyModifiers::NONE) => Some(QuestionKey::Navigate(false)),
        (KeyCode::Down, KeyModifiers::NONE) => Some(QuestionKey::Navigate(true)),
        (KeyCode::Enter, KeyModifiers::NONE) => Some(QuestionKey::Enter),
        (KeyCode::Char(' '), KeyModifiers::NONE) => Some(QuestionKey::Space),
        (KeyCode::Esc, KeyModifiers::NONE) => Some(QuestionKey::Escape),
        // Tab / Shift+Tab / BackTab ALWAYS flip pages — the Other row
        // never captures them (community bug #3 scope: only ←/→ retarget).
        (KeyCode::Tab, KeyModifiers::SHIFT) | (KeyCode::BackTab, _) => Some(QuestionKey::PrevPage),
        (KeyCode::Tab, KeyModifiers::NONE) => Some(QuestionKey::NextPage),
        (KeyCode::Right, KeyModifiers::NONE) if !other_focused => Some(QuestionKey::NextPage),
        (KeyCode::Right, KeyModifiers::NONE) => Some(QuestionKey::CaretRight),
        (KeyCode::Left, KeyModifiers::NONE) if !other_focused => Some(QuestionKey::PrevPage),
        (KeyCode::Left, KeyModifiers::NONE) => Some(QuestionKey::CaretLeft),
        (KeyCode::Backspace, KeyModifiers::NONE) => Some(QuestionKey::Backspace),
        (KeyCode::Char(c @ '1'..='9'), KeyModifiers::NONE) => {
            Some(QuestionKey::Digit(c as usize - '0' as usize))
        }
        (KeyCode::Char(c), KeyModifiers::NONE) => Some(QuestionKey::Char(c)),
        // Same modifier discipline as the approval view: ctrl+c retires the
        // dialog, never a turn interrupt.
        (KeyCode::Char('c'), mods) if mods.contains(KeyModifiers::CONTROL) => {
            Some(QuestionKey::CancelRequest)
        }
        _ => None,
    }
}

/// Applies one question-dialog key (contract 189): drives the view state and
/// resolves the parked ask the moment the key concludes an action — the
/// dialog closes in the SAME step (the approval-view same-step discipline),
/// and the clarify feedback template is core's single source.
pub(crate) fn apply_question_key(
    question_gate: &shadow_core::toolkit::ParkQuestionGate,
    model: &mut Model,
    key: QuestionKey,
) {
    use shadow_tui::render::QuestionAction;
    let Some(view) = model.question.as_mut() else {
        return;
    };
    // The view owns the key semantics (the single-source handler,
    // 2026-09-11 review fix): idle and mid-turn sites route identically.
    let action = view.apply_key(key);
    match action {
        QuestionAction::None => {}
        QuestionAction::Submit => {
            // CC submitAnswers assembly is core's single source; the view
            // only projects its state into raw per-question inputs.
            let outcome = shadow_core::toolkit::build_outcome(&view.payload, &view.raw_answers());
            let _resolved = question_gate.resolve(outcome);
            model.question = None;
        }
        QuestionAction::Decline => {
            let _resolved = question_gate.resolve(shadow_protocol::QuestionOutcome::Declined);
            model.question = None;
        }
        QuestionAction::Clarify => {
            let feedback =
                shadow_core::toolkit::clarify_feedback(&view.payload, &view.answered_entries());
            let _resolved =
                question_gate.resolve(shadow_protocol::QuestionOutcome::Clarify { feedback });
            model.question = None;
        }
    }
}

/// Routes one event while the question dialog owns the keyboard (contract
/// 189 review fix): the ONE routing path shared by the idle and mid-turn
/// sites — behavior identical in both, the caller decides repainting.
/// Returns `true` when the event was consumed. A `Paste` event (clipboard
/// paste or a whole-phrase IME commit — bracketed paste is on, and the
/// main input's own test proves IME commits arrive as one Paste) is
/// captured by the Other input when the cursor sits there and swallowed
/// otherwise: the dialog keeps exclusive keyboard ownership, the text
/// never leaks into the suspended editor (2026-09-23 fix — the unhandled
/// Paste used to fall through to `key_router` and land in the hidden
/// prompt line, which is why Other looked untypable for IME input).
pub(crate) fn route_question_key(
    question_gate: &shadow_core::toolkit::ParkQuestionGate,
    model: &mut Model,
    event: &Event,
) -> bool {
    if model.question.is_none() {
        return false;
    }
    if let Event::Paste(text) = event {
        if let Some(view) = model.question.as_mut() {
            view.paste_text(text);
        }
        return true;
    }
    // The ←/→ split reads the live cursor row (community bug #3): on the
    // Other row the arrows move the TEXT caret, off it they flip pages.
    let other_focused = model
        .question
        .as_ref()
        .is_some_and(shadow_tui::render::QuestionView::other_row_focused);
    if let Some(key) = question_view_key(event, true, other_focused) {
        apply_question_key(question_gate, model, key);
        return true;
    }
    false
}

/// Moves the highlighted row, wrapping at both ends (codex Select behavior).
/// The single selection state is `Model.approval_selected` — the render
/// source itself — so the highlight the operator sees is exactly the row
/// `Enter` confirms. A detached loop-local copy would move the internal
/// selection invisibly while the pane's marker stayed on row 0 (the 169
/// review finding: up/down looked dead and Enter answered an unseen row).
#[must_use]
pub(crate) fn approval_step(row: usize, down: bool) -> usize {
    if down {
        (row + 1) % APPROVAL_ROWS
    } else {
        (row + APPROVAL_ROWS - 1) % APPROVAL_ROWS
    }
}

/// The decision the highlighted row carries when confirmed with `Enter`.
#[must_use]
pub(crate) fn approval_confirmed(row: usize) -> ApprovalKey {
    match row {
        0 => ApprovalKey::Allow,
        1 => ApprovalKey::AllowSession,
        _ => ApprovalKey::Deny,
    }
}
