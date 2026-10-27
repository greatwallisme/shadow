//! The non-panel keyboard owners (opt-cli §2.4, batch B18).
//!
//! Beside the ten full-screen modals sit four owners that are NOT panels:
//!
//! - the **approval view** resolves parked asks through the gate, so its keys
//!   end in a gate decision rather than a display-state move;
//! - the **question dialog** classifies its own keys and hands anything else
//!   back down to the editor (contract 189 — that fallthrough is why it is not
//!   a plain modal);
//! - the **task panel** is a non-modal overlay whose Esc / Ctrl-C must mean
//!   "close", never "interrupt" (contract 174 revision);
//! - the **detached dream** stop key asks a running pass to settle.
//!
//! The bodies are the original `event_loop` blocks moved VERBATIM.

use crossterm::event::Event;

use super::super::{
    ApprovalKey, DrawDecision, WakeKind, apply_approval_key, approval_confirmed, approval_step,
    approval_view_key, render_policy, sync_approval_dialog,
};
use super::KeyCtx;

/// The approval view's key handling (contract 153 / 169 revision).
///
/// The dialog exists exactly while an ask is parked, so `model.approval` is
/// the single routing source, and while it is open it owns the keyboard
/// EXCLUSIVELY — unlisted keys are swallowed, never leaked into the editor or
/// any other handler.
pub(super) fn approval(
    approval_gate: &super::super::DialogApprovalGate,
    tool_context: &shadow_core::ToolContext,
    model: &mut shadow_tui::render::Model,
    event: &Event,
) {
    if let Some(view_key) = approval_view_key(event, true) {
        match view_key {
            ApprovalKey::Navigate(down) => {
                // The render source IS the selection state: the pane must
                // repaint the row this move produces, or Enter later answers
                // a row the operator never saw.
                model.approval_selected = approval_step(model.approval_selected, down);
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
                let _resolved = approval_gate.resolve(shadow_core::toolkit::Approval::Deny);
                // Queue revision (2026-10-23): retiring one ask promotes the
                // next from the same resync (closing the pane only when the
                // queue is empty).
                sync_approval_dialog(approval_gate, model);
            }
            other => {
                apply_approval_key(approval_gate, tool_context, model, other);
            }
        }
    }
}

/// The detached dream's stop key (the 2026-10-14 revision).
///
/// Esc stops the pass BEFORE the pure router: the pass is background, so the
/// idle router would read the key as inert — the same pre-router dispatch
/// shape the task panel and the bang cancel use. The marker ends the pass at
/// its next round boundary with a full settle; the completion arm lands the
/// canceled face.
///
/// The caller has already established ownership (`dream_running &&
/// is_bang_cancel_key`), so this function takes no event: the stop marker is
/// the only decision left, and re-testing the key here would be a second
/// judgement of the same fact.
pub(super) fn dream_stop(ctx: KeyCtx<'_>) -> std::io::Result<()> {
    let KeyCtx {
        model,
        terminal,
        renderer,
        dream,
        ..
    } = ctx;
    // The notice rides the false->true flip only (the 2026-10-15 review):
    // re-presses while a pass is already stopping stay quiet. The
    // load-then-store pair is benign — this loop is the marker's only
    // writer, and the worst race is one repeated notice.
    let fresh_stop = dream
        .as_ref()
        .is_some_and(|bg| !bg.stop.load(std::sync::atomic::Ordering::Relaxed));
    if let Some(bg) = dream.as_ref() {
        bg.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if fresh_stop {
        model.info_notice("dream: stopping (the pass will settle)".to_owned());
    }
    if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
        terminal.draw(|frame| renderer.draw(frame, model))?;
    }
    Ok(())
}
