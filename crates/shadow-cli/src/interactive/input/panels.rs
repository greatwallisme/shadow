//! The full-screen modal panels (opt-cli §2.4, batch B18).
//!
//! Each `if model.<panel>.is_some() { match <panel>_key(event) { ... } }`
//! block moved here VERBATIM out of `event_loop`: only the four-space
//! de-indent, the removal of the wrapper `if`, and the trailing `continue;`
//! (the caller's [`super::InputFlow::Consumed`] now carries it). The contract
//! commentary travelled with its block, so a behaviour change cannot hide in
//! the move.
//!
//! Every handler destructures [`super::KeyCtx`] for exactly the collaborators
//! its body names — the compiler keeps that field set honest.

use crossterm::event::Event;
use shadow_tui::render::Activity;

use super::super::{
    carry_then_refold, dispatch_subagent_view_key_with, execute_rewind, picker_refusal_notice,
    rearm_additional_watchers, reconcile_task_display, refresh_resume_rows, refresh_rewind_rows,
    resume_into_session, rewind_choice_options, rewind_mode, run_partial_compact_command,
    session_preview_lines,
};
use super::{InputFlow, KeyCtx, ModalKind};

/// Runs one modal's key handling.
///
/// The approval view is NOT here: it resolves parked asks through the gate
/// rather than moving its own display state, so it lives in [`super::overlays`]
/// beside the question dialog. Ask for it explicitly instead of letting this
/// function return a silent no-op for a live modal.
pub(super) async fn dispatch(
    ctx: KeyCtx<'_>,
    kind: ModalKind,
    event: &Event,
) -> std::io::Result<InputFlow> {
    // `key_owner` routes the approval modal to `overlays` and never reaches
    // this match with it; asking for it here is a routing defect, not a key.
    debug_assert!(
        !matches!(kind, ModalKind::Approval),
        "the approval modal dispatches through overlays (key_owner routing)"
    );
    let flow = match kind {
        ModalKind::CompactDirection => compact_direction(ctx, event).await?,
        ModalKind::CompactPivot => compact_pivot(ctx, event),
        ModalKind::RewindChoice => rewind_choice(ctx, event),
        ModalKind::RewindPicker => rewind_picker(ctx, event),
        ModalKind::SubagentView => subagent_view(ctx, event),
        ModalKind::ResumePicker => resume_picker(ctx, event),
        ModalKind::McpPanel => mcp_panel(ctx, event),
        ModalKind::VaultPanel => vault_panel(ctx, event),
        ModalKind::StatusPanel => status_panel(ctx, event),
        ModalKind::Approval => InputFlow::Consumed,
    };
    Ok(flow)
}

/// The `/compact` direction overlay (contract 199) — the only modal that
/// runs a whole compaction round from the key handler.
///
/// It stacks on the pivot picker, so it takes the keyboard first; `1`/`2`
/// pick the direction and run the round under the same spinner the full
/// `/compact` uses, Esc pops back to the list.
#[allow(
    clippy::too_many_lines,
    reason = "one overlay's key script: the direction round's spinner loop and its outcome arms read as one sequence, and splitting them scatters the contract-199 reasoning"
)]
async fn compact_direction(ctx: KeyCtx<'_>, event: &Event) -> std::io::Result<InputFlow> {
    let KeyCtx {
        agent,
        model,
        terminal,
        renderer,
        store,
        session_id,
        shutdown_rx,
        recaller,
        memory_tx,
        rx,
        prompt,
        router,
        ..
    } = ctx;
    // The partial-compact direction overlay owns the keyboard FIRST
    // (contract 199): it stacks on top of the pivot picker. `1`/`2`
    // pick the direction and run the round under the same spinner the
    // full /compact uses; Esc pops back to the list.
    match shadow_tui::render::compact_direction_key(event) {
        Some(shadow_tui::render::CompactDirectionKey::Back) => {
            model.compact_direction = None;
        }
        Some(
            key @ (shadow_tui::render::CompactDirectionKey::From
            | shadow_tui::render::CompactDirectionKey::UpTo),
        ) => {
            let Some(pivot) = model.compact_direction.take().map(|panel| panel.seq) else {
                return Ok(InputFlow::Consumed);
            };
            let direction = match key {
                shadow_tui::render::CompactDirectionKey::From => {
                    shadow_core::compaction::PartialDirection::From
                }
                _ => shadow_core::compaction::PartialDirection::UpTo,
            };
            model.compact_pivot = None;
            model.activity = Activity {
                running: true,
                compacting: true,
                streaming: false,
                ..model.activity
            };
            // Same spinner (and the same key/cancel reach) as the full
            // `/compact` round: one driver, so the two cannot answer Esc
            // differently. The token is the round's own, never the session
            // flag (that one is shared with the subagent runtime).
            let round_cancel = shadow_core::agent::RoundCancel::new();
            let sid = session_id.clone();
            // Boxed for the same reason as the full `/compact` round: the
            // enclosing TUI future lives on the main task's stack.
            let spin = Box::pin(super::super::routes::drive_compaction_spinner(
                run_partial_compact_command(
                    agent,
                    store.as_ref(),
                    sid.as_deref(),
                    direction,
                    pivot,
                    Some(&round_cancel),
                ),
                || Err("partial compaction canceled.".to_owned()),
                "canceling partial compaction",
                super::super::routes::SpinnerFaces {
                    model,
                    terminal,
                    renderer,
                    rx,
                    router,
                    prompt,
                    shutdown_rx,
                    round_cancel: &round_cancel,
                    // A modal key handler's return never reaches the 223
                    // drain chain, so a line queued here would strand: the
                    // loop keeps such a line in the editor instead.
                    queue_drains: false,
                },
            ))
            .await;
            model.activity = Activity {
                running: false,
                compacting: false,
                ..model.activity
            };
            match spin.result {
                Ok(outcome) => {
                    if let Some(child) = outcome.session_id {
                        *session_id = Some(child);
                    }
                    // The memory wiring follows the fork (contract
                    // 160 revision, the H-2 fix): the compacted
                    // continuation owns the subsequent lifecycle
                    // persistence and is the id the count gate
                    // excludes.
                    crate::rewire_memory_session(
                        recaller,
                        store.as_ref(),
                        session_id.as_deref(),
                        memory_tx.as_ref(),
                    );
                    // A failed carry switched the identity onto an
                    // empty child store: fold the child's on-disk
                    // truth so display and store leave in lockstep —
                    // the same semantics the rewind / picker refold
                    // carry (contract 174 revision); the pivot notice
                    // already reports that the list did not move.
                    if outcome.task_carry_warning.is_some()
                        && let Some(active_id) = session_id.as_deref()
                    {
                        // Contract 230 review fix: session-anchored root.
                        let cwd = agent.tool_context().task_root().clone();
                        reconcile_task_display(&cwd, model, active_id);
                    }
                    shadow_tui::render::insert_pivot_notice(
                        &mut model.blocks,
                        pivot,
                        outcome.notice,
                    );
                    model.flush_text();
                    if spin.operator_cancel {
                        // Esc landed after the round's last checkpoint: the
                        // round committed, so the last word must not be the
                        // "canceling…" notice.
                        model.info_notice(
                            "the partial compaction round had already finished: its result stands"
                                .to_owned(),
                        );
                    }
                }
                // The same discriminator as the full round: only the loop's
                // own cancel word becomes the info notice, so a round that
                // fails for its own reason after an Esc still reports it.
                Err(error)
                    if spin.operator_cancel && error == super::super::routes::ROUND_CANCELLED =>
                {
                    model.info_notice("partial compaction canceled".to_owned());
                }
                Err(e) => {
                    model.error_notice(format!("Error compacting conversation: {e}"));
                }
            }
        }
        None => {}
    }
    Ok(InputFlow::Consumed)
}

/// The `/compact select` pivot picker (contract 199).
fn compact_pivot(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx { model, .. } = ctx;
    // The partial-compact pivot picker owns the keyboard exclusively
    // (contract 199): up/down or j/k move, Enter opens the direction
    // overlay, Esc/Ctrl-C cancels, every unlisted key is swallowed.
    match shadow_tui::render::compact_pivot_key(event) {
        Some(shadow_tui::render::CompactPivotKey::Up) => {
            if let Some(picker) = model.compact_pivot.as_mut() {
                picker.move_up();
            }
        }
        Some(shadow_tui::render::CompactPivotKey::Down) => {
            if let Some(picker) = model.compact_pivot.as_mut() {
                picker.move_down();
            }
        }
        Some(shadow_tui::render::CompactPivotKey::Close) => {
            model.compact_pivot = None;
        }
        Some(shadow_tui::render::CompactPivotKey::Confirm) => {
            let selected = model
                .compact_pivot
                .as_ref()
                .and_then(shadow_tui::render::RewindPickerPanel::selected_seq);
            if let Some(seq) = selected {
                model.compact_direction = Some(shadow_tui::render::CompactDirectionPanel { seq });
            }
        }
        None => {}
    }
    InputFlow::Consumed
}

/// The `/rewind` three-choice view (contract 193).
fn rewind_choice(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx {
        agent,
        model,
        store,
        session_id,
        prompt,
        recaller,
        memory_tx,
        mcp_background,
        rewind_checkpoints,
        project_trusted,
        ..
    } = ctx;
    // The `/rewind` three-choice view owns the keyboard FIRST
    // (contract 193): it stacks on top of the picker, so its keys
    // outrank the list's. Up/Down navigate, Enter executes the
    // selected rewind, Esc pops back to the list, and every other key
    // is swallowed — the modal discipline.
    match shadow_tui::render::rewind_choice_key(event) {
        Some(shadow_tui::render::RewindChoiceKey::Up) => {
            if let Some(choice) = model.rewind_choice.as_mut() {
                choice.move_up();
            }
        }
        Some(shadow_tui::render::RewindChoiceKey::Down) => {
            if let Some(choice) = model.rewind_choice.as_mut() {
                choice.move_down();
            }
        }
        Some(shadow_tui::render::RewindChoiceKey::Back) => {
            model.rewind_choice = None;
        }
        Some(shadow_tui::render::RewindChoiceKey::Confirm) => {
            let selected = model.rewind_choice.as_ref().and_then(|choice| {
                choice
                    .selected_option()
                    .map(|label| (choice.seq, label.to_owned()))
            });
            model.rewind_choice = None;
            model.rewind_picker = None;
            let checkpoints = std::mem::take(rewind_checkpoints);
            if let Some((seq, label)) = selected {
                let mode = rewind_mode(&label);
                let refill = execute_rewind(
                    agent,
                    store.as_ref(),
                    session_id,
                    model,
                    &checkpoints,
                    seq,
                    mode,
                    recaller,
                    memory_tx.as_ref(),
                    project_trusted,
                    mcp_background.layers.as_ref(),
                );
                if let Some(text) = refill {
                    prompt.clear();
                    prompt.insert(&text);
                }
            }
        }
        None => {}
    }
    InputFlow::Consumed
}

/// The `/rewind` checkpoint picker (contract 193).
fn rewind_picker(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx {
        model,
        rewind_checkpoints,
        ..
    } = ctx;
    // The `/rewind` picker owns the keyboard exclusively (contract
    // 193): type-to-filter drives the row list, Enter opens the
    // three-choice view over the selected checkpoint, Esc/Ctrl-C
    // closes, and every unlisted key is swallowed.
    match shadow_tui::render::rewind_picker_key(event) {
        Some(shadow_tui::render::RewindPickerKey::Up) => {
            if let Some(picker) = model.rewind_picker.as_mut() {
                picker.move_up();
            }
        }
        Some(shadow_tui::render::RewindPickerKey::Down) => {
            if let Some(picker) = model.rewind_picker.as_mut() {
                picker.move_down();
            }
        }
        Some(shadow_tui::render::RewindPickerKey::FilterPush(c)) => {
            if let Some(picker) = model.rewind_picker.as_mut() {
                picker.filter.push(c);
            }
            refresh_rewind_rows(model, rewind_checkpoints);
        }
        Some(shadow_tui::render::RewindPickerKey::FilterPop) => {
            if let Some(picker) = model.rewind_picker.as_mut() {
                picker.filter.pop();
            }
            refresh_rewind_rows(model, rewind_checkpoints);
        }
        Some(shadow_tui::render::RewindPickerKey::Close) => {
            model.rewind_picker = None;
            rewind_checkpoints.clear();
        }
        Some(shadow_tui::render::RewindPickerKey::Confirm) => {
            let selected = model
                .rewind_picker
                .as_ref()
                .and_then(shadow_tui::render::RewindPickerPanel::selected_seq);
            if let Some(seq) = selected {
                let has_files = rewind_checkpoints
                    .iter()
                    .find(|checkpoint| checkpoint.seq == seq)
                    .is_some_and(|checkpoint| !checkpoint.files.is_empty());
                model.rewind_choice = Some(shadow_tui::render::RewindChoicePanel {
                    seq,
                    options: rewind_choice_options(has_files),
                    selected: 0,
                });
            }
        }
        None => {}
    }
    InputFlow::Consumed
}

/// The subagent live view (contract 213).
fn subagent_view(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx { agent, model, .. } = ctx;
    // The subagent live view owns the keyboard exclusively (contract
    // 213): ↑/↓ and PageUp/PageDown scroll, Tab switches rows within
    // the owning card, `x` stops the selected delegation (2026-10-20),
    // Esc/Ctrl-C/Ctrl-R close — every other key is swallowed, the same
    // modal discipline the `/mcp` panel uses. The check sits before the
    // other modals' dispatch it stacks against: a modal outranks a
    // menu, and an open view outranks the router. The dispatch itself is
    // the single-source helper (one arm shared by the idle loop, the
    // bang exec loop and the turn loop); the runner is read here
    // because only the host holds it.
    dispatch_subagent_view_key_with(model, event, agent.tool_context().subagent());
    InputFlow::Consumed
}

/// The `/resume` session picker (contract 192) — the only panel that switches sessions.
#[allow(
    clippy::too_many_lines,
    reason = "the picker's whole key vocabulary (filter/navigate/preview/rename/fork/confirm) in one match: each arm is a distinct session action and the arms share the picker's display state"
)]
fn resume_picker(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx {
        agent,
        model,
        store,
        session_id,
        prompt,
        recaller,
        memory_tx,
        mcp_background,
        resume_all,
        rename_target,
        project_trusted,
        additional_signal_tx,
        additional_watcher_stops,
        ..
    } = ctx;
    // The `/resume` picker owns the keyboard exclusively (contract
    // 192): type-to-filter drives the row list, Ctrl-chords act
    // (Ctrl+V preview / Ctrl+R rename / Ctrl+F fork), Enter resumes,
    // Esc/Ctrl-C closes — and every unlisted key is swallowed, the
    // same modal discipline the `/mcp` panel uses. The check sits
    // BEFORE the completion menu: a modal outranks a menu.
    match shadow_tui::render::resume_picker_key(event) {
        Some(shadow_tui::render::ResumePickerKey::Up) => {
            if let Some(picker) = model.resume_picker.as_mut() {
                picker.move_up();
            }
        }
        Some(shadow_tui::render::ResumePickerKey::Down) => {
            if let Some(picker) = model.resume_picker.as_mut() {
                picker.move_down();
            }
        }
        Some(shadow_tui::render::ResumePickerKey::FilterPush(c)) => {
            if let Some(picker) = model.resume_picker.as_mut() {
                picker.filter.push(c);
            }
            refresh_resume_rows(model, resume_all);
        }
        Some(shadow_tui::render::ResumePickerKey::FilterPop) => {
            if let Some(picker) = model.resume_picker.as_mut() {
                picker.filter.pop();
            }
            refresh_resume_rows(model, resume_all);
        }
        Some(shadow_tui::render::ResumePickerKey::Preview) => {
            if let Some(picker) = model.resume_picker.as_mut()
                && picker.preview.take().is_none()
                && let Some(selected) = picker.selected_session_id()
            {
                picker.preview = store
                    .as_ref()
                    .and_then(|store| session_preview_lines(store, selected).ok());
            }
        }
        Some(shadow_tui::render::ResumePickerKey::Close) => {
            model.resume_picker = None;
            resume_all.clear();
        }
        Some(shadow_tui::render::ResumePickerKey::Rename) => {
            let selected = model
                .resume_picker
                .as_ref()
                .and_then(|picker| picker.selected_session_id().map(str::to_owned));
            model.resume_picker = None;
            resume_all.clear();
            if let Some(id) = selected {
                *rename_target = Some(id);
                prompt.clear();
                prompt.insert("/rename ");
            }
        }
        Some(shadow_tui::render::ResumePickerKey::Fork) => {
            let selected = model
                .resume_picker
                .as_ref()
                .and_then(|picker| picker.selected_session_id().map(str::to_owned));
            model.resume_picker = None;
            resume_all.clear();
            if let (Some(store), Some(parent_id)) = (store.as_ref(), selected) {
                let forked = store
                    .session_last_seq(&parent_id)
                    .map_err(|e| e.to_string())
                    .and_then(|last| {
                        store
                            .fork(&parent_id, agent.model(), Some(last))
                            .map_err(|e| e.to_string())
                    })
                    .and_then(|child| {
                        resume_into_session(
                            agent,
                            store,
                            session_id,
                            model,
                            &child,
                            recaller,
                            memory_tx.as_ref(),
                            project_trusted,
                            mcp_background.layers.as_ref(),
                        )
                        .map(|notice| {
                            // Contract 174 revision: resuming
                            // CONTINUES the work — the carry (and
                            // the display refold) lands only AFTER
                            // the resume fully succeeded (contract
                            // 073, no half-switched state).
                            carry_then_refold(
                                agent,
                                model,
                                &parent_id,
                                &child,
                                "the forked session",
                            );
                            // Contract 225 fork disposition: the
                            // resumed conversation's observations
                            // are void — the model re-reads before
                            // its next write.
                            agent.tool_context().clear_read_state();
                            let parent8: String = parent_id.chars().take(8).collect();
                            format!("Forked from {parent8} · {notice}")
                        })
                    });
                match forked {
                    Ok(notice) => {
                        model.info_notice(notice);
                        rearm_additional_watchers(
                            agent,
                            additional_signal_tx.as_ref(),
                            additional_watcher_stops,
                        );
                    }
                    Err(e) => model.error_notice(format!("Error forking: {e}")),
                }
            }
        }
        Some(shadow_tui::render::ResumePickerKey::Confirm) => {
            let selected = model
                .resume_picker
                .as_ref()
                .and_then(|picker| picker.selected_session_id().map(str::to_owned));
            // A degraded row refuses the resume (contract 194): the
            // picker stays open so the operator can pick another.
            if let Some(notice) = picker_refusal_notice(resume_all, selected.as_deref()) {
                model.error_notice(notice);
            } else {
                model.resume_picker = None;
                resume_all.clear();
                if let (Some(store), Some(id)) = (store.as_ref(), selected) {
                    match resume_into_session(
                        agent,
                        store,
                        session_id,
                        model,
                        &id,
                        recaller,
                        memory_tx.as_ref(),
                        project_trusted,
                        mcp_background.layers.as_ref(),
                    ) {
                        Ok(notice) => {
                            // Contract 225 fork disposition (the
                            // 2026-09-30b review fix): the Confirm
                            // arm switches the conversation to a
                            // session that never held the old
                            // reads — same void as the fork arm.
                            agent.tool_context().clear_read_state();
                            model.info_notice(notice);
                            rearm_additional_watchers(
                                agent,
                                additional_signal_tx.as_ref(),
                                additional_watcher_stops,
                            );
                        }
                        Err(e) => model.error_notice(format!("Error resuming: {e}")),
                    }
                }
            }
        }
        None => {}
    }
    InputFlow::Consumed
}

/// The `/mcp` server inventory panel (contract 183 revision).
fn mcp_panel(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx { model, .. } = ctx;
    // The `/mcp` panel owns the keyboard exclusively (contract 183
    // revision): while open, the existing menu vocabulary navigates it
    // (Up/Down move, Enter/Tab expand, Esc closes — plus Ctrl-C closing
    // so the modal can never trap the operator) and every other key is
    // swallowed, the same modal discipline the approval view uses. The
    // check sits BEFORE the completion menu: a modal outranks a menu.
    match shadow_tui::render::mcp_panel_key(event) {
        Some(shadow_tui::render::McpPanelKey::Up) => {
            if let Some(panel) = model.mcp_panel.as_mut() {
                panel.move_up();
            }
        }
        Some(shadow_tui::render::McpPanelKey::Down) => {
            if let Some(panel) = model.mcp_panel.as_mut() {
                panel.move_down();
            }
        }
        Some(shadow_tui::render::McpPanelKey::Toggle) => {
            if let Some(panel) = model.mcp_panel.as_mut() {
                panel.toggle();
            }
        }
        Some(shadow_tui::render::McpPanelKey::Close) => {
            model.mcp_panel = None;
        }
        None => {}
    }
    InputFlow::Consumed
}

/// The `/vault` inventory panel with its masked unlock row (REQ-SHADOW-040-TUI).
fn vault_panel(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx { model, .. } = ctx;
    // The `/vault` panel owns the keyboard exclusively while open
    // (REQ-SHADOW-040-TUI): while the unlock row is open every
    // printable key — SHIFT included — is passphrase input, Enter
    // submits (an empty buffer SKIPS, never a doomed attempt), Esc
    // cancels the row, a second Esc or Ctrl-C closes the panel; `l`
    // locks an unlocked store. The same modal discipline as `/mcp`,
    // so a passphrase character can never leak into the editor line,
    // the scrollback or the session log.
    let unlocking = model
        .vault_panel
        .as_ref()
        .is_some_and(|panel| panel.unlocking);
    match shadow_tui::render::vault_panel_key(event, unlocking) {
        Some(shadow_tui::render::VaultPanelKey::Close) => {
            model.vault_panel = None;
        }
        Some(shadow_tui::render::VaultPanelKey::CancelUnlock) => {
            if let Some(panel) = model.vault_panel.as_mut() {
                panel.cancel_unlock();
            }
        }
        Some(shadow_tui::render::VaultPanelKey::UnlockInput) => {
            if let Some(panel) = model.vault_panel.as_mut().filter(|panel| panel.locked) {
                panel.open_unlock_input();
            }
        }
        Some(shadow_tui::render::VaultPanelKey::Char(ch)) => {
            if let Some(panel) = model.vault_panel.as_mut().filter(|panel| panel.unlocking) {
                panel.push_passphrase_char(ch);
            }
        }
        Some(shadow_tui::render::VaultPanelKey::Backspace) => {
            if let Some(panel) = model.vault_panel.as_mut().filter(|panel| panel.unlocking) {
                panel.pop_passphrase_char();
            }
        }
        Some(shadow_tui::render::VaultPanelKey::Unlock) => {
            if let Some(panel) = model.vault_panel.as_mut().filter(|panel| panel.unlocking) {
                let passphrase = panel.take_passphrase();
                if passphrase.is_empty() {
                    // An empty submit is the skip face (the
                    // startup prompt's discipline), never a
                    // doomed decrypt attempt.
                    panel.cancel_unlock();
                } else {
                    crate::vault_cmd::vault_panel_unlock(panel, &passphrase);
                }
            }
        }
        Some(shadow_tui::render::VaultPanelKey::Lock) => {
            if let Some(panel) = model.vault_panel.as_mut().filter(|panel| !panel.locked) {
                crate::vault_cmd::vault_panel_lock(panel);
            }
        }
        None => {}
    }
    InputFlow::Consumed
}

/// The `/status` diagnostics snapshot (contract 190) — close-only vocabulary.
fn status_panel(ctx: KeyCtx<'_>, event: &Event) -> InputFlow {
    let KeyCtx { model, .. } = ctx;
    // The `/status` panel owns the keyboard exclusively (contract 190):
    // a static snapshot with a close-only vocabulary (Esc/Ctrl-C) — the
    // same modal discipline the `/mcp` panel uses, so every other key is
    // swallowed while it is open.
    if matches!(
        shadow_tui::render::status_panel_key(event),
        Some(shadow_tui::render::StatusPanelKey::Close)
    ) {
        model.status_panel = None;
    }
    InputFlow::Consumed
}
