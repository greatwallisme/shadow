//! The editor layer: the pure router and every `UiAction` arm (opt-cli
//! §2.4, batch B18).
//!
//! `event_loop`'s editor half was one 500-odd-line `match` over
//! `key_router`'s [`UiAction`]. It moved here whole: the arms are the original
//! arms VERBATIM — only the four-space de-indent, `continue` becoming
//! [`InputFlow::Consumed`], the trailing `Ok(())` returning
//! [`InputFlow::Exit`], and the three collaborators the bag now holds as
//! `&mut`-behind-a-reference (`*menu = …`) spelled accordingly. The contract
//! commentary stayed with its arm, so a behaviour change cannot hide in the
//! move.
//!
//! The single function is deliberate: the arms share one 40-name locals set by
//! construction (every dropped slash command hands its state back through
//! them), and splitting it is exactly the change opt-cli §2.2 rejected as
//! `submit_route`'s disease — it is not the arms that are entangled, it is the
//! editor state, and that state is now one `KeyCtx` instead of nine loop
//! locals plus seven ambient ones.

use crossterm::event::Event;

use super::super::{
    DrawDecision, RouteOutcome, TurnDrive, UiAction, WakeKind, cycle_runtime_mode,
    delegation_completion_body, drive_turn, hydrate_subagent_view_logs, hydrate_task_card_streams,
    invalidate_history_recall, persist_exit_batch, record_drained_submission, render_policy,
    submit_route, swap_command_table,
};
use super::{InputFlow, KeyCtx};

/// Routes one event through the pure reducer and executes the returned action
/// (contract 131: the loop is a thin shell, the router decides).
#[allow(
    clippy::too_many_lines,
    reason = "one match over the router's action vocabulary: every arm is a bounded handler and the shared editor state is a single KeyCtx, so the length is the vocabulary's, not an entanglement"
)]
pub(super) async fn dispatch(ctx: KeyCtx<'_>, event: &Event) -> std::io::Result<InputFlow> {
    let KeyCtx {
        agent,
        model,
        terminal,
        renderer,
        store,
        session_id,
        runtime_effort,
        runtime_mode,
        prompt,
        router,
        menu,
        completion_dirty,
        history_entries,
        history_entries_session,
        history_nav,
        history,
        exec_counter,
        rx,
        shutdown_rx,
        tool_context,
        recaller,
        recaller_shared,
        memory_arms,
        memory_tx,
        dream,
        dispatcher,
        flags,
        command_profile,
        sources,
        mcp_background,
        mcp_reports,
        mcp_failed,
        mcp_face,
        resume_all,
        rename_target,
        rewind_checkpoints,
        skills,
        config_text,
        local_config_text,
        hinted_config_text,
        lua_commands,
        lua_hooks,
        commands_baseline,
        no_approve,
        project_trusted,
        approval_gate,
        question_gate,
        notify_rx,
        question_rx,
        cancel,
        debug,
        title_pending,
        rewake_chain,
        diag,
        diag_alert_rx,
        reload_signal_rx,
        reload_watcher_stop,
        additional_signal_tx,
        additional_watcher_stops,
        branch,
        ide_client,
        ide_cache,
        ..
    } = ctx;
    // The bag keeps the model-side `cwd` for the completion refresh path; the
    // editor arms below need no path of their own beyond what the routes take
    // from `tool_context`.
    // The ↑/↓ visual-row DECISION needs the same wrap width the last draw
    // used (community bug #3) — sync the router's view before dispatch.
    router.input_width = model.input_width;
    let action = super::route_editor_key(router, prompt, event);
    match action {
        UiAction::Scroll(delta) => model.scroll_by(delta),
        UiAction::ScrollPage(direction) => {
            model.scroll_by(direction.saturating_mul(model.page_scroll_step()));
        }
        UiAction::ScrollToBottom => model.scroll_to_bottom(),
        UiAction::Exit => {
            // Contract 184 F4 + REQ-SHADOW-041 exit parity: the key exit runs
            // the same background harvest the /quit route does — a completion
            // or a failure racing the exit key would die with the process.
            // The detached dream is a stop face here too (the 2026-10-15
            // review): the marker asks the pass to settle. Best-effort —
            // a pass still mid-round at teardown is dropped, its lock
            // released through the Drop guard.
            if let Some(bg) = dream.as_ref() {
                bg.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let kinds = agent.exit_background_harvest();
            persist_exit_batch(agent, model, store.as_ref(), session_id.as_deref(), kinds);
            return Ok(InputFlow::Exit);
        }
        UiAction::Interrupt | UiAction::None => {}
        UiAction::ToggleLatestTool => {
            if let Some(call_id) = model.toggle_latest_tool() {
                hydrate_task_card_streams(model, store.as_ref(), session_id.as_deref(), &call_id);
            }
        }
        UiAction::ToggleTaskPanel => model.toggle_tasks_panel(),
        UiAction::OpenSubagentView => {
            // Open over the newest card's latest row. Only reachable
            // with the view CLOSED: while it is open, Ctrl-R classifies
            // as Close in the modal dispatch before this router
            // (contract 213).
            //
            // A refused open is REPORTED (2026-10-22 review fix): the
            // boolean used to be discarded, so a press that opened
            // nothing looked identical to a broken key — which is exactly
            // how this read during the background-band diagnosis.
            if !model.open_subagent_view() {
                model.info_notice(
                    "no delegation to show (Ctrl-R lists running subagents)".to_owned(),
                );
            }
            hydrate_subagent_view_logs(model, store.as_ref(), session_id.as_deref());
        }
        UiAction::CycleMode => {
            cycle_runtime_mode(tool_context, runtime_mode);
            model.permission_mode = *runtime_mode;
        }
        // A caret move changes WHICH `@` mention the completion menu is
        // about (contract 142 revision 2026-10-29b). Marking the buffer dirty
        // is what makes the debounced refresh re-rank for the token under the
        // new caret: without it the menu computed for the OLD token stays on
        // screen and keeps claiming Up/Down/Tab/Enter (`claims_keys`) for the
        // whole pause in which the operator reads it.
        UiAction::CaretLeft => {
            prompt.left();
            *completion_dirty = true;
        }
        UiAction::CaretRight => {
            prompt.right();
            *completion_dirty = true;
        }
        UiAction::CaretHome => {
            prompt.line_home();
            *completion_dirty = true;
        }
        UiAction::CaretEnd => {
            prompt.line_end();
            *completion_dirty = true;
        }
        UiAction::Newline { eat_backslash } => {
            prompt.newline(eat_backslash);
            *completion_dirty = true;
        }
        UiAction::CaretUp => {
            // Visual rows (community bug #3): the SAME layout the render
            // draws — width from the last frame, pill included — so the
            // caret moves along rows the operator actually sees.
            let rows = shadow_tui::render::input_visual_rows(
                prompt.text(),
                model.input_width,
                model.ide_pill.as_deref(),
            );
            prompt.caret_up(&rows);
            *completion_dirty = true;
        }
        UiAction::CaretDown => {
            let rows = shadow_tui::render::input_visual_rows(
                prompt.text(),
                model.input_width,
                model.ide_pill.as_deref(),
            );
            prompt.caret_down(&rows);
            *completion_dirty = true;
        }
        UiAction::KillToLineStart => {
            prompt.kill_to_line_start();
            *completion_dirty = true;
        }
        UiAction::HistoryPrevious | UiAction::HistoryNext => {
            // Contract 196: recall walks the session-scoped snapshot
            // (current session first); the installed text replaces the
            // whole buffer, caret at the tail (LineEdit::replace_text).
            // No log (no session store) degrades to a no-op.
            if let Some(log) = history.as_ref() {
                if history_entries_session.as_deref() != session_id.as_deref() {
                    *history_entries = log.recent(session_id.as_deref().unwrap_or(""));
                    history_entries_session.clone_from(session_id);
                }
                let installed = history_nav.walk(
                    &*history_entries,
                    matches!(action, UiAction::HistoryPrevious),
                    prompt.text(),
                );
                if let Some(text) = installed {
                    prompt.replace_text(&text);
                    // Recalled text is NOT typed input (contract 196
                    // revision 2026-09-29): it must not open the
                    // completion menu — a slash-command entry would open
                    // it, and with the menu open Up/Down belong to the
                    // menu (142), permanently trapping the recall walk.
                    // Closing an already-open menu keeps one owner for
                    // the keys until the next real edit.
                    *menu = None;
                    // The recall also VOIDS a pending edit-dirty (196
                    // revision 2026-09-29c): the Debounce wake (152) is
                    // armed while the flag lives, so a survivor from an
                    // edit inside the 120ms window before Up re-runs the
                    // completion refresh on the RECALLED text ~120ms
                    // later — a slash entry pops the menu with no further
                    // keystroke and the hijack returns.
                    *completion_dirty = false;
                }
            }
        }
        UiAction::DeleteForward => {
            prompt.delete_forward();
            *completion_dirty = true;
        }
        UiAction::HelpToggle => model.help = !model.help,
        UiAction::Submit(text) => {
            let text = text.trim().to_owned();
            prompt.clear();
            *menu = None;
            // Contract 223 2026-09-29b revision (review F-11): the
            // completion-dirty flag must not survive the turn boundary.
            // It arms the idle-loop head's auto-refresh (120ms after the
            // last key) — with 223's live mid-turn editor and interrupt
            // restore, slash-prefixed text can sit in the editor at turn
            // end, and a stale flag would pop the completion menu with
            // zero keystrokes (the 902d26d Up/Down hijack shape). The
            // 902d26d fix cleared the flag on the recall arm; the submit
            // is the other arm of the same discipline.
            *completion_dirty = false;
            // REQ-SHADOW-041: a real user submission resets the
            // chained-rewake counter (the shared atomic the turn
            // driver and the mid-turn source also see).
            rewake_chain.store(0, std::sync::atomic::Ordering::Relaxed);
            // The finding-15 deferral's other half: completions the idle
            // arm refused at the cap are still in the runner's queue, and
            // the counter just reset — drain them NOW behind the
            // operator's turn (attended delivery; the 223 chain drives
            // them after it). This wake-less path is the only guaranteed
            // delivery point once a wake was refused: the completion
            // notify already fired and will not fire again for what sits
            // in the queue.
            if let Some(runner) = agent.tool_context().subagent() {
                for body in runner
                    .take_completions()
                    .iter()
                    .map(delegation_completion_body)
                {
                    if !model.queued.push_harness(body) {
                        model.warn_notice(
                            "background completion dropped: the queued-input queue is full"
                                .to_owned(),
                        );
                    }
                }
            }
            // The submit leaves the input bar in the SAME frame: the
            // render copy syncs here, because the 176 rework removed the
            // turn-loop-head draw — the turn loop's only sync point is
            // the mid-turn input arm, so the submitted text would
            // otherwise sit in the bar for the whole turn (it read as a
            // missed Enter). The Input wake class keeps this an immediate
            // draw; one frame per submit, the tick discipline untouched.
            model.prompt.clear();
            model.prompt.push_str(prompt.text());
            model.prompt_caret = prompt.cursor();
            model.completion = None;
            if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
                terminal.draw(|frame| renderer.draw(frame, model))?;
            }
            if text.is_empty() {
                return Ok(InputFlow::Consumed);
            }
            // Contract 196: the accepted submission enters the project
            // history verbatim (before any slash/skill expansion), and
            // navigation resets to the draft position.
            crate::history::record(
                history.as_ref(),
                &text,
                session_id.as_deref(),
                chrono::Utc::now(),
            );
            // The snapshot is stale the moment the submission landed on
            // disk: the next recall re-reads it with the new newest
            // entry (contract 196 fix round; the ritual is the shared
            // `invalidate_history_recall` helper, review F-2).
            invalidate_history_recall(&mut *history_nav, &mut *history_entries_session);
            let outcome = submit_route(
                &text,
                agent,
                model,
                &mut *terminal,
                renderer,
                store.as_ref(),
                session_id,
                runtime_effort,
                &mut *prompt,
                &mut *router,
                &mut *exec_counter,
                &mut *rx,
                shutdown_rx.clone(),
                tool_context,
                recaller,
                &mut *dream,
                memory_tx.as_ref(),
                dispatcher,
                flags,
                command_profile,
                sources,
                &mut *mcp_background,
                mcp_reports,
                mcp_failed,
                mcp_face,
                &mut *resume_all,
                &mut *rename_target,
                &mut *rewind_checkpoints,
                &mut *skills,
                &mut *config_text,
                &mut *local_config_text,
                &mut *hinted_config_text,
                no_approve,
                project_trusted,
                lua_hooks,
                &mut *commands_baseline,
                runtime_mode,
                &mut *reload_signal_rx,
                &mut *reload_watcher_stop,
                additional_signal_tx.as_ref(),
                &mut *additional_watcher_stops,
                !model.startup_profile.is_minimal(),
                branch,
                &mut *ide_client,
                ide_cache,
            )
            .await;
            match outcome {
                RouteOutcome::Exit => {
                    // The 2026-10-15 review: an Exit outcome is a
                    // stop face too — the running pass is asked to
                    // settle before the funnel runs. Best-effort:
                    // the marker ends it at its next round boundary;
                    // a pass still mid-round at teardown is dropped,
                    // its lock released through the Drop guard.
                    if let Some(bg) = dream.as_ref() {
                        bg.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    return Ok(InputFlow::Exit);
                }
                // A host-handled line NEVER reaches the provider — the
                // control-plane boundary every reference harness draws
                // (codex `InputResult::Command` never becomes a
                // `Submitted` turn; CC's non-prompt command types never
                // reach the model). `/effort`, `/clear`, `/mcp`,
                // `/compact`, the memory pair, dispatcher commands and
                // `!` runs end here: no user_prompt event, no session
                // append, no turn. The submit-arm extraction regression
                // (2026-09-10) grouped this arm with `Turn`, so every
                // command's own text was re-submitted through
                // `drive_turn` — the shape is pinned by
                // test_handled_route_never_reaches_drive_turn.
                RouteOutcome::Reloaded(rescanned) => {
                    {
                        // REQ-SHADOW-043-CLI (2026-10-24): a manual /reload re-scanned
                        // `.shadow/lua/`, so an edited script finally reaches the command
                        // table and the hook runner. `None` keeps the boot bindings (auto
                        // face, disabled channel, or a broken script already warned).
                        if let Some(fresh) = rescanned {
                            {
                                *lua_commands = fresh.commands;
                                *lua_hooks = fresh.hooks;
                            }
                        }
                        *commands_baseline = swap_command_table(
                            &mut *dispatcher,
                            &agent.tool_context().cwd().get(),
                            project_trusted,
                            lua_commands,
                            skills,
                            command_profile,
                            model,
                            &mut *sources,
                            crate::run::global_commands_dir().as_deref(),
                        );
                    }
                }
                RouteOutcome::Handled => {}
                // A genuine Prompt route drives a turn: submission,
                // live broadcast consumption and terminal persistence
                // live in `drive_turn`. The carried text is the EFFECTIVE
                // prompt — a skill line arrives here already expanded
                // (contract 142 revision). `TurnWithDisplay` carries a
                // separate operator-facing display text for expansions
                // where the model text and the display text diverge
                // (skill body / `<ide-context>` injection).
                RouteOutcome::TurnWithDisplay {
                    model_text,
                    display_text,
                    ide_summary,
                } => {
                    let mut effective = model_text;
                    let mut chain_origin = shadow_core::toolkit::QueuedOrigin::User;
                    let mut chain_display = display_text;
                    let chain_summary = ide_summary;
                    'chain_display: loop {
                        match drive_turn(
                            &effective,
                            &chain_display,
                            &chain_summary,
                            chain_origin,
                            agent,
                            model,
                            &mut *terminal,
                            renderer,
                            store.as_ref(),
                            session_id.as_deref(),
                            branch,
                            approval_gate,
                            &mut *notify_rx,
                            question_gate,
                            &mut *question_rx,
                            tool_context,
                            recaller_shared.clone(),
                            memory_arms,
                            history.as_ref(),
                            &mut *rx,
                            shutdown_rx.clone(),
                            cancel,
                            &mut *router,
                            &mut *prompt,
                            &mut *history_nav,
                            debug,
                            &mut *title_pending,
                            rewake_chain,
                            diag.as_ref(),
                            &mut *diag_alert_rx,
                            ide_cache,
                        )
                        .await
                        {
                            TurnDrive::Exit => return Ok(InputFlow::Exit),
                            TurnDrive::Handled => break,
                            TurnDrive::Queued(next) => {
                                let mut next = next;
                                loop {
                                    record_drained_submission(
                                        history.as_ref(),
                                        session_id.as_deref(),
                                        &next,
                                        &mut *history_nav,
                                        &mut *history_entries_session,
                                    );
                                    if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
                                        terminal.draw(|frame| renderer.draw(frame, model))?;
                                    }
                                    let line = next.text.clone();
                                    chain_origin = next.origin;
                                    match submit_route(
                                        &line,
                                        agent,
                                        model,
                                        &mut *terminal,
                                        renderer,
                                        store.as_ref(),
                                        session_id,
                                        runtime_effort,
                                        &mut *prompt,
                                        &mut *router,
                                        &mut *exec_counter,
                                        &mut *rx,
                                        shutdown_rx.clone(),
                                        tool_context,
                                        recaller,
                                        &mut *dream,
                                        memory_tx.as_ref(),
                                        dispatcher,
                                        flags,
                                        command_profile,
                                        sources,
                                        &mut *mcp_background,
                                        mcp_reports,
                                        mcp_failed,
                                        mcp_face,
                                        &mut *resume_all,
                                        &mut *rename_target,
                                        &mut *rewind_checkpoints,
                                        &mut *skills,
                                        &mut *config_text,
                                        &mut *local_config_text,
                                        &mut *hinted_config_text,
                                        no_approve,
                                        project_trusted,
                                        lua_hooks,
                                        &mut *commands_baseline,
                                        runtime_mode,
                                        &mut *reload_signal_rx,
                                        &mut *reload_watcher_stop,
                                        additional_signal_tx.as_ref(),
                                        &mut *additional_watcher_stops,
                                        !model.startup_profile.is_minimal(),
                                        branch,
                                        &mut *ide_client,
                                        ide_cache,
                                    )
                                    .await
                                    {
                                        RouteOutcome::Exit => {
                                            if let Some(bg) = dream.as_ref() {
                                                bg.stop.store(
                                                    true,
                                                    std::sync::atomic::Ordering::Relaxed,
                                                );
                                            }
                                            return Ok(InputFlow::Exit);
                                        }
                                        RouteOutcome::Reloaded(rescanned) => {
                                            if let Some(fresh) = rescanned {
                                                *lua_commands = fresh.commands;
                                                *lua_hooks = fresh.hooks;
                                            }
                                            *commands_baseline = swap_command_table(
                                                &mut *dispatcher,
                                                &agent.tool_context().cwd().get(),
                                                project_trusted,
                                                lua_commands,
                                                skills,
                                                command_profile,
                                                model,
                                                &mut *sources,
                                                crate::run::global_commands_dir().as_deref(),
                                            );
                                        }
                                        RouteOutcome::Handled => match model.queued.pop_first() {
                                            Some(entry) => next = entry,
                                            None => break 'chain_display,
                                        },
                                        RouteOutcome::Turn(next_effective) => {
                                            effective = next_effective;
                                            chain_display = String::new();
                                            continue 'chain_display;
                                        }
                                        RouteOutcome::TurnWithDisplay {
                                            model_text,
                                            display_text,
                                            ..
                                        } => {
                                            effective = model_text;
                                            chain_display = display_text;
                                            continue 'chain_display;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    invalidate_history_recall(&mut *history_nav, &mut *history_entries_session);
                }
                RouteOutcome::Turn(effective) => {
                    // Contract 223: the drain chain. A turn that finishes
                    // with a non-empty queue hands its head line back and
                    // the SAME submit path runs it — history record,
                    // route_submit routing (commands route as commands,
                    // prompts drive turns) and the render sync all stay
                    // single-source with the idle Enter path.
                    // Contract 223 2026-09-29b revision (review F-1):
                    // "queue drained, then idle" is the hard exit — a
                    // drained COMMAND (`Handled`) does not strand the
                    // lines behind it; the chain keeps popping head
                    // lines until the queue is empty. The only exits are
                    // a session exit and an empty queue (`TurnDrive::
                    // Handled` implies an empty queue: every drive_turn
                    // exit that leaves lines queued carries the next
                    // head as `Queued` instead).
                    let mut effective = effective;
                    // The operator's own submission (the idle Enter arm
                    // reaches here) is a USER prompt: history was already
                    // recorded above and the memory faces run.
                    let mut chain_origin = shadow_core::toolkit::QueuedOrigin::User;
                    let mut chain_display = String::new();
                    // The digest belongs to the IDLE submission that started
                    // this chain; a drained queued line carries no selection
                    // of its own (REQ-SHADOW-049-PILL).
                    let chain_summary = String::new();
                    'chain: loop {
                        match drive_turn(
                            &effective,
                            &chain_display,
                            &chain_summary,
                            chain_origin,
                            agent,
                            model,
                            &mut *terminal,
                            renderer,
                            store.as_ref(),
                            session_id.as_deref(),
                            branch,
                            approval_gate,
                            &mut *notify_rx,
                            question_gate,
                            &mut *question_rx,
                            tool_context,
                            recaller_shared.clone(),
                            memory_arms,
                            history.as_ref(),
                            &mut *rx,
                            shutdown_rx.clone(),
                            cancel,
                            &mut *router,
                            &mut *prompt,
                            &mut *history_nav,
                            debug,
                            &mut *title_pending,
                            rewake_chain,
                            diag.as_ref(),
                            &mut *diag_alert_rx,
                            ide_cache,
                        )
                        .await
                        {
                            TurnDrive::Exit => return Ok(InputFlow::Exit),
                            TurnDrive::Handled => break,
                            TurnDrive::Queued(next) => {
                                // Only an OPERATOR line is an accepted
                                // submission: it enters the project
                                // history exactly like an Enter'd line
                                // (contract 196), and navigation resets
                                // to the draft position. A harness body
                                // (blocking rewake / delegation
                                // completion) rides the same chain to
                                // reach the model but records NOTHING —
                                // that record is what put multi-KB
                                // `<system-reminder>` blocks into
                                // history.jsonl and into Up recall (the
                                // 2026-10-22 user report).
                                let mut next = next;
                                loop {
                                    record_drained_submission(
                                        history.as_ref(),
                                        session_id.as_deref(),
                                        &next,
                                        &mut *history_nav,
                                        &mut *history_entries_session,
                                    );
                                    // The queue shrank: one Input frame
                                    // repaints the preview count before the
                                    // next turn occupies the loop (176).
                                    if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
                                        terminal.draw(|frame| renderer.draw(frame, model))?;
                                    }
                                    let line = next.text.clone();
                                    chain_origin = next.origin;
                                    match submit_route(
                                        &line,
                                        agent,
                                        model,
                                        &mut *terminal,
                                        renderer,
                                        store.as_ref(),
                                        session_id,
                                        runtime_effort,
                                        &mut *prompt,
                                        &mut *router,
                                        &mut *exec_counter,
                                        &mut *rx,
                                        shutdown_rx.clone(),
                                        tool_context,
                                        recaller,
                                        &mut *dream,
                                        memory_tx.as_ref(),
                                        dispatcher,
                                        flags,
                                        command_profile,
                                        sources,
                                        &mut *mcp_background,
                                        mcp_reports,
                                        mcp_failed,
                                        mcp_face,
                                        &mut *resume_all,
                                        &mut *rename_target,
                                        &mut *rewind_checkpoints,
                                        &mut *skills,
                                        &mut *config_text,
                                        &mut *local_config_text,
                                        &mut *hinted_config_text,
                                        no_approve,
                                        project_trusted,
                                        lua_hooks,
                                        &mut *commands_baseline,
                                        runtime_mode,
                                        &mut *reload_signal_rx,
                                        &mut *reload_watcher_stop,
                                        additional_signal_tx.as_ref(),
                                        &mut *additional_watcher_stops,
                                        !model.startup_profile.is_minimal(),
                                        branch,
                                        &mut *ide_client,
                                        ide_cache,
                                    )
                                    .await
                                    {
                                        RouteOutcome::Exit => {
                                            // The 2026-10-15 review: an Exit outcome is a
                                            // stop face too — the running pass is asked to
                                            // settle before the funnel runs. Best-effort:
                                            // the marker ends it at its next round boundary;
                                            // a pass still mid-round at teardown is dropped,
                                            // its lock released through the Drop guard.
                                            if let Some(bg) = dream.as_ref() {
                                                bg.stop.store(
                                                    true,
                                                    std::sync::atomic::Ordering::Relaxed,
                                                );
                                            }
                                            return Ok(InputFlow::Exit);
                                        }
                                        RouteOutcome::Reloaded(rescanned) => {
                                            // REQ-SHADOW-043-CLI (2026-10-24): a manual /reload re-scanned
                                            // `.shadow/lua/`, so an edited script finally reaches the command
                                            // table and the hook runner. `None` keeps the boot bindings (auto
                                            // face, disabled channel, or a broken script already warned).
                                            if let Some(fresh) = rescanned {
                                                *lua_commands = fresh.commands;
                                                *lua_hooks = fresh.hooks;
                                            }
                                            *commands_baseline = swap_command_table(
                                                &mut *dispatcher,
                                                &agent.tool_context().cwd().get(),
                                                project_trusted,
                                                lua_commands,
                                                skills,
                                                command_profile,
                                                model,
                                                &mut *sources,
                                                crate::run::global_commands_dir().as_deref(),
                                            );
                                        }
                                        RouteOutcome::Handled => {
                                            // Contract 223 2026-09-29b
                                            // revision (review F-1): a
                                            // command drained and ran —
                                            // the FIFO keeps flowing; the
                                            // queue's next head (when any)
                                            // takes the same path, empty
                                            // queue returns to idle.
                                            match model.queued.pop_first() {
                                                Some(entry) => next = entry,
                                                None => break 'chain,
                                            }
                                        }
                                        RouteOutcome::Turn(next_effective) => {
                                            effective = next_effective;
                                            chain_display = String::new();
                                            continue 'chain;
                                        }
                                        RouteOutcome::TurnWithDisplay {
                                            model_text,
                                            display_text,
                                            ..
                                        } => {
                                            effective = model_text;
                                            chain_display = display_text;
                                            continue 'chain;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Contract 224 review F-2 (+196): the turn and its
                    // drain chain are over — the recall snapshot went
                    // stale whenever a consumption point recorded
                    // history.jsonl behind this loop's back (the 224
                    // mid-turn injection records inside core's source
                    // closure). Invalidate here so the next Up re-reads
                    // the log: the injected line becomes recallable at
                    // the same face the idle submit and the drained
                    // line already had.
                    invalidate_history_recall(&mut *history_nav, &mut *history_entries_session);
                }
            }
        }
        UiAction::Char(c) => {
            prompt.insert(&c.to_string());
            *completion_dirty = true;
        }
        // Pasted text joins the prompt wholesale — newlines stay in the
        // string (Enter submits them; the input line renders them as
        // spaces so the box never grows).
        UiAction::Insert(text) => {
            prompt.insert(&text);
            *completion_dirty = true;
        }
        UiAction::Backspace => {
            // REQ-SHADOW-049-PILL: Backspace on an EMPTY buffer discards the
            // IDE pill instead of doing nothing. The pill is not in the
            // buffer, so this is the only "delete" it can ever answer — and
            // it is the gesture an operator reaches for after a mis-select.
            if prompt.text().is_empty() && model.ide_pill.is_some() {
                dismiss_ide_pill(model, ide_cache);
            } else {
                prompt.backspace();
            }
            *completion_dirty = true;
        }
        UiAction::DismissIdePill => {
            // Ctrl+X: discard at any time, buffer untouched (the pill was
            // never in it). No completion-dirty bump — the scan input did not
            // change (REQ-SHADOW-049-PILL-SCAN).
            dismiss_ide_pill(model, ide_cache);
        }
    }
    Ok(InputFlow::Consumed)
}

/// Discards the IDE pill (REQ-SHADOW-049-PILL).
///
/// The DISMISSAL lives on the selection cache, not here: the submit choke
/// point reads that same cache, so writing the suppression anywhere else
/// would let the row go blank while the block still entered the next request
/// (REQ-SHADOW-049-PILL-DISMISS). The cache also scopes the suppression to
/// the snapshot that was showing, so the next genuinely different selection
/// on that window re-arms the pill.
fn dismiss_ide_pill(
    model: &mut shadow_tui::render::Model,
    ide_cache: &shadow_ide::CachedSelection,
) {
    ide_cache.consume();
    model.ide_pill = None;
}
#[cfg(test)]
mod tests {
    use super::dismiss_ide_pill;
    use shadow_ide::{CachedSelection, SelectionChangedParams};
    use shadow_tui::render::Model;

    fn params(file: &str) -> SelectionChangedParams {
        SelectionChangedParams {
            text: "body".to_owned(),
            file_path: file.to_owned(),
            file_url: String::new(),
            selection: shadow_ide::protocol::SelectionRange {
                start: shadow_ide::protocol::Position {
                    line: 9,
                    character: 0,
                },
                end: shadow_ide::protocol::Position {
                    line: 14,
                    character: 0,
                },
                is_empty: false,
            },
        }
    }

    // REQ-SHADOW-049-PILL-DISMISS: dismissing clears the rendered pill AND
    // stops the cache from handing that selection to the injection path — the
    // two faces read ONE source, so a blanked row can never ride the next
    // request.
    #[test]
    fn test_dismiss_ide_pill_clears_and_suppresses_the_key() {
        let cache = CachedSelection::new();
        cache.update(57001, params("/p/main.rs"));
        let mut model = Model::new();
        model.ide_pill = Some("[\u{29C9} 6 lines selected] ".to_owned());
        assert!(cache.get().is_some(), "the selection starts visible");

        dismiss_ide_pill(&mut model, &cache);

        assert!(model.ide_pill.is_none(), "the pill is gone this frame");
        assert!(
            cache.get().is_none(),
            "and the INJECTION path no longer sees it — the block must not \
             still reach the model (REQ-SHADOW-049-PILL-DISMISS)"
        );
        assert!(
            !shadow_ide::render_ide_context(&cache.get()).contains("<ide-context>"),
            "no block is rendered from a dismissed selection"
        );
    }

    // REQ-SHADOW-049-PILL-SCAN: dismissal is a PURE DISPLAY action. The pill
    // was never in the buffer, so dropping it must not move a single byte of
    // text or the caret — anything else would mean the pill had leaked into
    // the input the scanners read.
    #[test]
    fn test_dismiss_ide_pill_leaves_buffer_untouched() {
        let cache = CachedSelection::new();
        cache.update(57001, params("/p/main.rs"));
        let mut model = Model::new();
        model.ide_pill = Some("[\u{29C9} 6 lines selected] ".to_owned());

        // A buffer with the caret parked mid-text.
        let mut prompt = crate::editing::LineEdit::default();
        prompt.insert("\u{89e3}\u{91ca}\u{4e00}\u{4e0b}\u{8fd9}\u{6bb5}");
        prompt.left();
        prompt.left();
        let text_before = prompt.text().to_owned();
        let caret_before = prompt.cursor();

        dismiss_ide_pill(&mut model, &cache);

        assert_eq!(prompt.text(), text_before, "the buffer is untouched");
        assert_eq!(prompt.cursor(), caret_before, "the caret is untouched");
        assert!(model.ide_pill.is_none(), "only the pill went away");
    }

    // REQ-SHADOW-049-PILL-DISMISS: dismissing one window leaves a DIFFERENT
    // window's selection alone — the operator threw away that range, not the
    // integration.
    #[test]
    fn test_dismiss_ide_pill_scopes_to_the_shown_window() {
        let cache = CachedSelection::new();
        cache.update(57001, params("/p/a.rs"));
        cache.update(57002, params("/p/b.rs"));
        let mut model = Model::new();
        model.ide_pill = Some("[\u{29C9} 6 lines selected] ".to_owned());

        // The aggregate shows the NEWEST write (57002); dismiss that one.
        dismiss_ide_pill(&mut model, &cache);

        let shown = cache.get_with_key().expect("the other window still shows");
        assert_eq!(shown.0, 57001, "the sibling window's selection survives");
        assert_eq!(shown.1.file_path, "/p/a.rs");
    }

    // REQ-SHADOW-049-PILL-CONSUME: a dismissal answers ONE snapshot. When the
    // editor reports a genuinely different selection on the same window, the
    // pill must come back — otherwise the operator could never attach
    // anything again for the rest of the process.
    #[test]
    fn test_dismissal_rearms_on_a_new_selection() {
        let cache = CachedSelection::new();
        cache.update(57001, params("/p/main.rs"));
        let mut model = Model::new();
        dismiss_ide_pill(&mut model, &cache);
        assert!(cache.get().is_none(), "dismissed");

        // The same snapshot re-broadcast (the extension re-pushes on every
        // focus change) must NOT resurrect it.
        cache.update(57001, params("/p/main.rs"));
        assert!(
            cache.get().is_none(),
            "an identical re-send stays dismissed"
        );

        // A different selection re-arms the pill.
        let mut moved = params("/p/main.rs");
        moved.selection.end.line = 20;
        cache.update(57001, moved);
        assert!(
            cache.get().is_some(),
            "a new selection on the same window shows again"
        );
    }
}
