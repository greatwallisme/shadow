//! The submit-route command layer (opt-cli §2.2, batch B15).
//!
//! `submit_route` used to inline all twenty `SubmitRoute` handlers inside one
//! 1,118-line `match`, so every handler shared one locals set and adding a
//! slash command meant inserting another block into that scope.
//! [`dispatch_route`] is the whole of the routing decision now — one line per
//! variant, each forwarding to its own handler, each returning one
//! [`RouteOutcome`].
//!
//! The handler bodies are the original `match` blocks MOVED VERBATIM. The only
//! mechanical edits are the four-space de-indent and a trailing `return X;`
//! becoming the tail expression; the intra-arm contract commentary is
//! unchanged, so behaviour cannot drift without the diff showing it.
//!
//! Handlers take [`RouteCtx`] by value and open with a destructuring `let` of
//! exactly the collaborators their body mentions — that is why the moved
//! bodies need no `self.` prefix, the names stay the names. The compiler keeps
//! the field set honest: a missing field is an unresolved name, an extra
//! binding is an unused variable.

use crossterm::event::Event;
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_tui::render::{Activity, Model, Renderer};

use super::{
    AgentLoop, BangResult, COMPACT_SPINNER_TICK_MS, DreamBackground, ExperimentalAction,
    ResumeMatch, RouteOutcome, RouterState, SubmitRoute, UiAction, bang_busy_rejection,
    bang_rejection_event, bash_exec_event, busy_refusal_for, cli_effort_to_display,
    combined_help_line, dispatch_subagent_view_key_with, dispatch_task_panel_key, event_exit_code,
    event_output, event_timed_out, experimental_output, host_args_notice,
    hydrate_subagent_view_logs, hydrate_task_card_streams, is_bang_cancel_key, key_router,
    mcp_panel_from, mcp_pending_count, mcp_prompt_expansion, open_compact_pivot_picker,
    open_resume_picker, open_rewind_picker, persist_exit_batch, rearm_additional_watchers,
    reconcile_task_display, rename_session, render_filtered_dispatch, resolve_resume_arg,
    resume_into_session, resume_no_match_message, run_bang_command, run_clear_command,
    run_compact_command, run_remember_command, skill_line_override, skill_slash_activation_event,
    start_bang_guard, transient_error_event,
};

/// The route handlers' view of the interactive loop: one field per
/// collaborator `submit_route` takes as a parameter.
///
/// The borrows are disjoint by construction (`agent: &mut AgentLoop` and
/// `model: &mut Model` never alias), so a handler destructures the faces it
/// touches and leaves the rest to its caller. Fields carry no individual docs:
/// each keeps the parameter doc it had on `submit_route`, and this type is a
/// forwarding bag rather than a domain type.
pub(super) struct RouteCtx<'a> {
    pub(super) agent: &'a mut AgentLoop,
    pub(super) model: &'a mut Model,
    pub(super) terminal: &'a mut Terminal<CrosstermBackend<std::io::Stdout>>,
    pub(super) renderer: &'a Renderer,
    pub(super) store: Option<&'a shadow_rollout::SessionStore>,
    pub(super) session_id: &'a mut Option<String>,
    pub(super) runtime_effort: &'a mut shadow_tui::render::EffortLevel,
    pub(super) prompt: &'a mut crate::editing::LineEdit,
    pub(super) router: &'a mut RouterState,
    pub(super) exec_counter: &'a mut u64,
    pub(super) rx: &'a mut tokio::sync::mpsc::Receiver<Event>,
    pub(super) shutdown_rx: tokio::sync::watch::Receiver<bool>,
    pub(super) tool_context: &'a shadow_core::ToolContext,
    pub(super) recaller: Option<&'a shadow_core::memory::MemoryRecaller>,
    /// The detached manual dream slot (the 2026-10-14 revision): the route
    /// spawns into it and the idle loop polls it; the Quit arm stops a
    /// running pass before the session closes.
    pub(super) dream: &'a mut Option<DreamBackground>,
    pub(super) memory_tx: Option<&'a tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    pub(super) dispatcher: &'a shadow_commands::CommandDispatcher,
    pub(super) flags: Option<&'a shadow_flags::FlagState>,
    pub(super) command_profile: shadow_protocol::StartupProfile,
    pub(super) sources: &'a crate::completion::CompletionSources,
    pub(super) mcp_background: &'a mut crate::run::McpBackgroundWiring,
    pub(super) mcp_reports: &'a [shadow_mcp::McpServerReport],
    pub(super) mcp_failed: &'a [String],
    pub(super) mcp_face: &'a shadow_mcp::McpCapabilityFace,
    pub(super) resume_all: &'a mut Vec<shadow_rollout::SessionSummary>,
    pub(super) rename_target: &'a mut Option<String>,
    pub(super) rewind_checkpoints: &'a mut Vec<shadow_rollout::CheckpointFact>,
    pub(super) skills: &'a mut Vec<shadow_skills::Skill>,
    pub(super) config_text: &'a mut Option<String>,
    pub(super) local_config_text: &'a mut Option<String>,
    pub(super) hinted_config_text: &'a mut Option<String>,
    pub(super) no_approve: bool,
    pub(super) project_trusted: bool,
    pub(super) lua_hooks: &'a [shadow_hooks::HookSpec],
    pub(super) commands_baseline: &'a mut Vec<(String, u64)>,
    pub(super) runtime_mode: &'a shadow_tui::render::PermissionMode,
    pub(super) reload_signal_rx: &'a mut Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    pub(super) reload_watcher_stop: &'a mut Option<crate::reload::WatcherStop>,
    pub(super) additional_signal_tx: Option<&'a tokio::sync::mpsc::UnboundedSender<()>>,
    pub(super) additional_watcher_stops: &'a mut Vec<crate::reload::WatcherStop>,
    pub(super) watcher_supported: bool,
    /// The poller's reader face: the ONLY thing a route may do with the
    /// footer label is ask it to re-read (`/cd` moved the session cwd, and
    /// the poller's next beat would otherwise be up to `BRANCH_POLL_INTERVAL`
    /// away). The route cannot read the label — a snapshot for the old cwd
    /// is what the loop already has.
    pub(super) branch: &'a super::BranchShare,
    /// The IDE integration client handle (REQ-SHADOW-049-IDE-CMD): owns the
    /// cancel channel for the background WebSocket pump tasks. `None` when
    /// the IDE integration has never been activated in this session.
    pub(super) ide_client: &'a mut Option<shadow_ide::IdeClient>,
    /// The shared selection cache (REQ-SHADOW-049-CACHE): the WebSocket
    /// pump tasks write into it; the status bar and the prompt-injection
    /// path read from it.
    pub(super) ide_cache: &'a shadow_ide::CachedSelection,
}

/// Runs one routed line: the whole of the routing decision, one line per
/// variant.
///
/// [`SubmitRoute::Prompt`] is the only arm producing [`RouteOutcome::Turn`]
/// here — the original tail (`RouteOutcome::Turn(line.to_owned())` after the
/// `match`) becomes that arm's body, so a handled command still cannot be
/// re-submitted as a prompt (the control-plane boundary the
/// `test_handled_route_never_reaches_drive_turn` guard pins).
///
/// IDE-context injection happens HERE and nowhere else. The routing decision is
/// made first, then the resulting turn-driving outcome is wrapped once — a
/// skill line, a custom-command expansion and an MCP prompt all come back as
/// `Turn` / `TurnWithDisplay` from their own arms, and the same choke point
/// prefixes the IDE block for every one of them. Prefixing inside the Prompt
/// arm (the pre-fix shape) made the block a property of "how the operator
/// typed it" instead of "a turn is about to run", so `/commit fix it` carried
/// no selection while a bare prompt did.
pub(super) async fn dispatch_route(ctx: RouteCtx<'_>, line: &str) -> RouteOutcome {
    // Captured before the `match` consumes `ctx`: the injection is read at
    // submit time (REQ-SHADOW-049-CACHE), never at notification time. The
    // snapshot feeds BOTH the model block and the operator-facing digest, so
    // the two faces describe the same selection (REQ-SHADOW-049-PILL).
    let ide_snapshot = ctx.ide_cache.get();
    let ide_block = shadow_ide::render_ide_context(&ide_snapshot);
    let ide_summary = shadow_ide::timeline_summary(&ide_snapshot);
    // The cache is `Copy` (a shared handle); capture it before the match moves
    // `ctx` so the consume step below can still reach it.
    let ide_cache = ctx.ide_cache;
    let outcome = match super::route_submit(line) {
        SubmitRoute::Quit => on_quit(ctx),
        SubmitRoute::Prompt => on_prompt(ctx, line),
        SubmitRoute::CompactSelect => on_compact_select(ctx),
        SubmitRoute::Compact(instructions) => on_compact(ctx, instructions).await,
        SubmitRoute::Clear => on_clear(ctx),
        SubmitRoute::Dream => on_dream(ctx).await,
        SubmitRoute::Remember(text) => on_remember(ctx, text).await,
        SubmitRoute::Command(command) => on_command(ctx, command).await,
        SubmitRoute::Mcp => on_mcp(ctx).await,
        SubmitRoute::Vault => on_vault(ctx),
        SubmitRoute::Reload => on_reload(ctx).await,
        SubmitRoute::Cd(arg) => on_cd(ctx, arg).await,
        SubmitRoute::AddDir(arg) => on_add_dir(ctx, arg).await,
        SubmitRoute::Ide(arg) => on_ide(ctx, arg.as_deref()),
        SubmitRoute::Debug => on_debug(ctx),
        SubmitRoute::Resume(arg) => on_resume(ctx, arg.as_deref()),
        SubmitRoute::Rewind => on_rewind(ctx),
        SubmitRoute::Rename(title) => on_rename(ctx, &title),
        SubmitRoute::Experimental(parsed) => on_experimental(ctx, parsed).await,
        SubmitRoute::Effort(parsed) => on_effort(ctx, parsed),
        SubmitRoute::Bang { excluded, command } => on_bang(ctx, excluded, command).await,
    };
    let outcome = with_ide_context(outcome, &ide_block, &ide_summary);
    // REQ-SHADOW-049-PILL-CONSUME: one submission carries ONE selection. The
    // consumption happens ONLY on a turn-driving outcome — a `Handled`,
    // `Exit` or `Quit` line drives no turn, so throwing the selection away
    // there would silently detach context from a message the operator never
    // sent. The pill disappears because the cache (which both the pill and
    // this choke point read) no longer offers the snapshot; a later editor
    // event re-arms it.
    if matches!(
        outcome,
        RouteOutcome::Turn(_) | RouteOutcome::TurnWithDisplay { .. }
    ) {
        ide_cache.consume();
    }
    outcome
}

/// Prefixes the IDE context block onto a turn-driving outcome.
///
/// The single place the block joins a submission (see [`dispatch_route`]):
/// only `Turn` / `TurnWithDisplay` carry it — a `Handled`, `Exit`, `Reloaded` or
/// `Quit` outcome drives no turn, so prefixing it would attach context to
/// something the model never sees. `TurnWithDisplay` keeps the caller's
/// operator-facing `display_text` (a skill body's expansion, the typed skill
/// line) so the block never leaks into the visible message.
fn with_ide_context(outcome: RouteOutcome, ide_block: &str, ide_summary: &str) -> RouteOutcome {
    if ide_block.is_empty() {
        // No selection to inject. An existing expansion keeps its own digest
        // slot empty; a plain turn stays a plain turn so a session with no IDE
        // context keeps its pre-pill byte shape
        // (REQ-SHADOW-049-PILL).
        return outcome;
    }
    match outcome {
        RouteOutcome::Turn(model_text) => {
            // The block is the model-facing prefix; the operator typed
            // `model_text` verbatim, so it is also the display text.
            RouteOutcome::TurnWithDisplay {
                model_text: format!("{ide_block}{model_text}"),
                display_text: model_text,
                ide_summary: ide_summary.to_owned(),
            }
        }
        RouteOutcome::TurnWithDisplay {
            model_text,
            display_text,
            ..
        } => {
            // An expansion already carries its own display text: keep it.
            RouteOutcome::TurnWithDisplay {
                model_text: format!("{ide_block}{model_text}"),
                display_text,
                ide_summary: ide_summary.to_owned(),
            }
        }
        other => other,
    }
}

/// The plain-prompt arm: an ordinary prompt drives a turn with its text
/// unchanged (the IDE block rides the [`with_ide_context`] choke point).
fn on_prompt(_ctx: RouteCtx<'_>, line: &str) -> RouteOutcome {
    RouteOutcome::Turn(line.to_owned())
}

fn on_quit(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        store,
        session_id,
        dream,
        ..
    } = ctx;
    // The 2026-10-14 detached-dream discipline: a running pass is
    // asked to stop BEFORE the session closes — the marker ends it
    // at its next round boundary with a full settle WHEN the funnel's
    // drains outlast the round; a pass still mid-round at teardown is
    // dropped instead (best-effort by design, the 2026-10-15 review
    // truthing): the consolidate lock releases through its Drop guard
    // either way, and the unpaired-half rule keeps the session file
    // clean.
    if let Some(bg) = dream.as_ref() {
        bg.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // Contract 184 F4 revision (exit reap): reap
    // completed / cancelled background hook dispatches
    // and persist the failure batch before the session
    // closes — a background failure never dies with the
    // process (CC finalizePendingAsyncHooks parity).
    // append_batch allocates the on-disk seqs itself;
    // the in-memory seq face here is just the event's
    // carry-along envelope.
    // Contract 184 F4 revision (exit reap) + REQ-SHADOW-041: the core
    // harvest reaps completed / cancelled background hook dispatches and
    // collects their pending failure kinds plus every asyncrewake
    // completion — a background failure or completion never dies with the
    // process (CC finalizePendingAsyncHooks parity; the run-mode exit
    // batch parity). persist_exit_batch lands it through the envelope
    // face (append_batch allocates the on-disk seqs itself; the in-memory
    // seqs here are carry-along only).
    let kinds = agent.exit_background_harvest();
    persist_exit_batch(agent, model, store, session_id.as_deref(), kinds);
    RouteOutcome::Exit
}

/// Slash commands route to the command layer (contract
/// 066): `/compact` drives the compaction path instead of
/// being injected as a prompt. The round runs under a
/// local spinner (contract 027 revision): the idle loop's
/// select has no ticker, so a bare await would freeze the
/// header for the whole round.
fn on_compact_select(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        model,
        store,
        session_id,
        ..
    } = ctx;
    // `/compact select` (contract 199): open the pivot picker over
    // the live conversation's stamped messages. Fewer than two
    // messages leaves nothing to keep AND nothing to summarize —
    // the error notice, never a picker.
    open_compact_pivot_picker(store, session_id.as_deref(), model);
    RouteOutcome::Handled
}

/// What one key press asks of a compaction spinner loop (the `/compact` round
/// and the `/compact select` direction round — one decision for both, so the
/// two cannot answer Esc differently).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactSpinKey {
    /// Keep waiting for the round.
    Continue,
    /// The operator asked to abandon the round (Esc / Ctrl-C).
    Cancel,
}

/// Routes one key press received while a compaction round owns the loop.
///
/// The spinner select used to expose NO key arm at all: keys piled up in the
/// channel and reached the idle loop only after the round returned, so Esc —
/// the key the footer advertises (`esc to interrupt`, since the round sets
/// `activity.running`) — did nothing until the provider answered. The arm
/// reads the SAME [`key_router`] the idle and turn loops read, so an Esc means
/// interrupt in every loop state and the editor keys keep working: typing
/// during a round still lands in the prompt instead of being swallowed by the
/// new arm (the bang-exec precedent, contract 141).
///
/// `Submit` hands the line to the queue rather than routing it inline: the
/// round owns `agent`, and the FIFO drain behind the round routes it exactly
/// as a submitted line (the 223 chain). `queue_drains` is the caller's
/// promise that the queue really is drained after this round (see
/// [`SpinnerFaces::queue_drains`]); without it the line stays in the editor,
/// where it is not lost.
pub(super) fn compact_spin_key(
    event: &Event,
    router: &mut RouterState,
    prompt: &mut crate::editing::LineEdit,
    model: &mut Model,
    queue_drains: bool,
) -> CompactSpinKey {
    // The ↑/↓ visual-row decision needs the same wrap width the last
    // draw used (community bug #3) — sync the router's view first.
    router.input_width = model.input_width;
    let action = key_router(event, router, true, prompt.text(), prompt.cursor());
    match action {
        UiAction::Interrupt => return CompactSpinKey::Cancel,
        UiAction::Scroll(delta) => model.scroll_by(delta),
        UiAction::ScrollPage(direction) => {
            model.scroll_by(direction.saturating_mul(model.page_scroll_step()));
        }
        UiAction::ScrollToBottom => model.scroll_to_bottom(),
        UiAction::ToggleLatestTool => {
            model.toggle_latest_tool();
        }
        UiAction::ToggleTaskPanel => model.toggle_tasks_panel(),
        UiAction::HelpToggle => model.help = !model.help,
        UiAction::Char(c) => prompt.insert(&c.to_string()),
        UiAction::Insert(text) => prompt.insert(&text),
        UiAction::Backspace => prompt.backspace(),
        UiAction::DeleteForward => prompt.delete_forward(),
        UiAction::CaretLeft => {
            prompt.left();
        }
        UiAction::CaretRight => {
            prompt.right();
        }
        UiAction::CaretUp => {
            // Visual rows (community bug #3): the layout the render draws.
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
        UiAction::CaretHome => prompt.line_home(),
        UiAction::CaretEnd => prompt.line_end(),
        UiAction::KillToLineStart => prompt.kill_to_line_start(),
        UiAction::Newline { eat_backslash } => prompt.newline(eat_backslash),
        // Nothing to do: recall and the completion menu belong to the idle
        // surface (the round never opened a menu, and re-reading the history
        // log mid-round would buy nothing while the editor is only a staging
        // area); `Exit` arms the double-Ctrl-C confirmation only while idle,
        // so `running = true` never yields it; mode cycling and the subagent
        // view need state this loop does not own.
        UiAction::HistoryPrevious
        | UiAction::HistoryNext
        | UiAction::Exit
        | UiAction::CycleMode
        | UiAction::OpenSubagentView
        | UiAction::None
        // The pill is not rendered on the compact-spin face (nor does this
        // loop own the model), so there is nothing to dismiss here
        // (REQ-SHADOW-049-PILL).
        | UiAction::DismissIdePill => {}
        UiAction::Submit(line) => {
            let line = line.trim().to_owned();
            prompt.clear();
            if line.is_empty() {
                // A blank Enter queues nothing (the mid-turn arm's rule).
            } else if let Some(refusal) = busy_refusal_for(&line) {
                // The idle-only host modals (`/compact select`, `/resume`,
                // `/rewind`, `/cd`, `/add-dir`) must never pop open from a
                // drain — the contract 223 F-12 rule, read through the SAME
                // single source the mid-turn arm reads. The text stays in the
                // editor instead of being queued and then executed.
                prompt.replace_text(&line);
                model.info_notice(refusal);
            } else if !queue_drains {
                // This round is a modal key handler: its return never
                // reaches the 223 drain chain, so a queued line would
                // strand. Keep it in the editor and say so.
                prompt.replace_text(&line);
                model.warn_notice(
                    "this round cannot queue input: the line stays in the editor".to_owned(),
                );
            } else if !model.queued.push(line.clone()) {
                // A full queue keeps the text in the editor (the queue's own
                // 32-line cap).
                prompt.replace_text(&line);
                model.warn_notice(
                    "queued-input queue is full: the line stays in the editor".to_owned(),
                );
            }
        }
    }
    // The round paints its own frames, so the render copy is synced here
    // instead of by the idle loop's per-frame `sync_frame`: otherwise the
    // text lands in the editor and stays invisible until the round ends.
    // Text AND caret, unconditionally — a caret-only key (Left/Home) moves
    // the `LineEdit` cursor without changing the text, and syncing only on
    // edits would leave the drawn cursor a column behind until the next
    // keystroke.
    model.prompt.clear();
    model.prompt.push_str(prompt.text());
    model.prompt_caret = prompt.cursor();
    CompactSpinKey::Continue
}

/// What one compaction spinner loop produced: the round's own result plus the
/// two facts only the loop knows — whether the OPERATOR asked to abandon it
/// (a cancel is not a failure, and the flag it set must be cleared), and
/// nothing else, since the shutdown face builds its own result.
pub(super) struct SpinnerOutcome<T> {
    /// The compaction round's result (its own `Err` on a cancel).
    pub result: T,
    /// The operator pressed Esc / Ctrl-C to abandon the round.
    pub operator_cancel: bool,
}

/// The round's own error text when the loop's cancel checkpoint unwound it:
/// [`shadow_core::agent::LoopError::Cancelled`]'s `Display` wording, which is
/// what both compaction faces (`compact_session` / `compact_partial_session`)
/// return on their cancel arm. A spinner outcome carrying this error on an
/// operator cancel is a real abandonment; any OTHER error is the round's own
/// failure and must reach the operator as one.
pub(super) const ROUND_CANCELLED: &str = "session cancelled";

/// The collaborators one spinner loop paints and listens through — a bag, so
/// the two call sites (`/compact` and the `/compact select` direction round)
/// cannot drift on which faces the loop drives.
pub(super) struct SpinnerFaces<'a> {
    pub model: &'a mut Model,
    pub terminal: &'a mut Terminal<CrosstermBackend<std::io::Stdout>>,
    pub renderer: &'a Renderer,
    pub rx: &'a mut tokio::sync::mpsc::Receiver<Event>,
    pub router: &'a mut RouterState,
    pub prompt: &'a mut crate::editing::LineEdit,
    pub shutdown_rx: tokio::sync::watch::Receiver<bool>,
    /// The round's OWN cancel token. Never the session-level handle: that flag
    /// is shared with the subagent runtime (contract 188), so cancelling a
    /// compaction round through it would also abort unrelated detached
    /// delegations that are meant to outlive their turn.
    pub round_cancel: &'a shadow_core::agent::RoundCancel,
    /// Whether the caller drains the queued-line FIFO (contract 223) once this
    /// round returns.
    ///
    /// The full `/compact` round is a submit route: it returns
    /// `RouteOutcome::Handled`, and the chain that routed it pops the queue
    /// head and routes it like any other submitted line. The direction round
    /// is a MODAL key handler — its `InputFlow::Consumed` never reaches that
    /// chain — so a line queued there would strand until the operator
    /// submitted something else. `false` keeps such a line in the editor
    /// instead (the text is never lost, the operator is told why).
    pub queue_drains: bool,
}

/// Drives one compaction round to a conclusion while the operator can still
/// see it and act on it.
///
/// The loop used to select ONLY over the round, the shutdown watch and the
/// frame tick: keys piled up in the channel until the provider answered, so
/// Esc — the key the footer advertises (`esc to interrupt`, since the round
/// sets `activity.running`) — did nothing for the whole round. Now the key arm
/// is part of the same select, and `round_cancel` is what makes the cancel
/// real: the round's own checkpoint returns `LoopError::Cancelled` so nothing is
/// persisted and the parent identity stands. The token is the round's own, not
/// the loop's session flag — see [`SpinnerFaces::round_cancel`].
///
/// The two shared here also keep the arm ORDER in one place — the round first
/// (a completed round never loses to a racing tick), then the shutdown watch,
/// then keys, then the paint tick — which is behaviour, not style
/// (the shadow-145 lesson that put the watch in this select at all).
///
/// The tick deadline is armed ONCE and re-armed only when it fires. A fresh
/// `sleep` inside the `select!` would restart on every key event, so key
/// auto-repeat (a held PageDown, ~30 events/s) would starve the paint arm
/// entirely and freeze the elapsed seconds for as long as the key was held.
pub(super) async fn drive_compaction_spinner<T, F>(
    round: F,
    abandon: impl FnOnce() -> T,
    cancel_notice: &str,
    faces: SpinnerFaces<'_>,
) -> SpinnerOutcome<T>
where
    F: std::future::Future<Output = T>,
{
    let SpinnerFaces {
        model,
        terminal,
        renderer,
        rx,
        router,
        prompt,
        mut shutdown_rx,
        round_cancel,
        queue_drains,
    } = faces;
    let started = std::time::Instant::now();
    tokio::pin!(round);
    let mut operator_cancel = false;
    let mut key_feed_open = true;
    let tick = tokio::time::sleep(std::time::Duration::from_millis(COMPACT_SPINNER_TICK_MS));
    tokio::pin!(tick);
    let result = loop {
        let elapsed = started.elapsed().as_secs();
        tokio::select! {
            biased;
            done = &mut round => break done,
            _ = shutdown_rx.changed() => {
                // The session is going down: abandon the round (the future
                // is dropped here; a round persists nothing until it
                // returns, so no half-persisted state exists).
                let _ = shutdown_rx.borrow();
                break abandon();
            }
            event = rx.recv(), if key_feed_open => {
                let Some(event) = event else {
                    // The reader task is gone: no more keys will ever
                    // arrive. Disable the arm instead of re-polling a
                    // closed channel, which would spin this select hot.
                    key_feed_open = false;
                    continue;
                };
                // The task panel closes with Esc/Ctrl-C here too (contract
                // 174 revision, the single-source dispatch): the router maps
                // a RUNNING Esc to Interrupt, so without this arm closing the
                // panel would cancel the whole compaction round — the same
                // defect the mid-turn loop fixed. Ctrl-T opens the panel from
                // THIS loop (`compact_spin_key`), so the panel really can be
                // open while the round runs.
                if dispatch_task_panel_key(model, &event, false) {
                    let _ = terminal.draw(|frame| renderer.draw(frame, model));
                    continue;
                }
                if compact_spin_key(&event, router, prompt, model, queue_drains)
                    == CompactSpinKey::Cancel
                {
                    // The round unwinds at its NEXT checkpoint, so a held Esc
                    // (or a second press) arrives while it is still in
                    // flight: the cancel and its notice are one-shot. A
                    // repeat would stack identical notices on the timeline
                    // for a round that is already unwinding.
                    if !operator_cancel {
                        operator_cancel = true;
                        round_cancel.cancel();
                        model.info_notice(format!("{cancel_notice}\u{2026}"));
                    }
                }
                let _ = terminal.draw(|frame| renderer.draw(frame, model));
            }
            () = &mut tick => {
                model.activity = model.activity.advance(elapsed);
                let _ = terminal.draw(|frame| renderer.draw(frame, model));
                tick.as_mut().reset(
                    tokio::time::Instant::now()
                        + std::time::Duration::from_millis(COMPACT_SPINNER_TICK_MS),
                );
            }
        }
    };
    SpinnerOutcome {
        result,
        operator_cancel,
    }
}

async fn on_compact(ctx: RouteCtx<'_>, instructions: Option<String>) -> RouteOutcome {
    let RouteCtx {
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
    // The production compactor resolves the loop's own (window,
    // output-ceiling) pair and carries the LLM summary generator
    // (contract 027 revision): one resolution, both consumers
    // (shadow-144 discipline).
    let compactor = agent.production_compactor();
    model.activity = Activity {
        running: true,
        compacting: true,
        // No text flows during a compaction round (contract 131
        // revision: never inherit a stale streaming glyph).
        streaming: false,
        ..model.activity
    };
    // The cancel route for a round the operator abandons: a token of THIS
    // round's own, taken before the future borrows `agent`. Flipping it makes
    // `compact_session`'s cancel arm return `LoopError::Cancelled`, so the round
    // unwinds through the real path (no half-applied store, nothing persisted)
    // instead of being dropped mid-flight here — and, because it is not the
    // session flag, detached delegations from earlier turns keep running.
    let round_cancel = shadow_core::agent::RoundCancel::new();
    // The session id is cloned so the outcome arm can
    // reassign the pointer after the future completes.
    let sid = session_id.clone();
    // The future is built in this expression so its `agent` borrow ends with
    // it: the outcome arm below reads the store through `agent` again (the
    // carry-failure fold, contract 174 revision).
    // Boxed: the round future is large (it owns the summary request), and the
    // enclosing TUI future is held on the main task's stack — the same
    // `Box::pin` trade `main` already makes for the turn driver.
    let spin = Box::pin(drive_compaction_spinner(
        run_compact_command(
            agent,
            store,
            sid.as_deref(),
            instructions.as_deref(),
            &compactor,
            Some(&round_cancel),
        ),
        || Err("compaction canceled.".to_owned()),
        "canceling compaction",
        SpinnerFaces {
            model,
            terminal,
            renderer,
            rx,
            router,
            prompt,
            shutdown_rx,
            round_cancel: &round_cancel,
            queue_drains: true,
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
            // The compacted continuation writes into the forked
            // child: switch the active session pointer so every
            // later persistence (prompt, turn batches, failed
            // turns, the next fork's parent) lands there
            // (contract 073). The switch only happens after the
            // events were persisted, so a failure keeps the
            // parent active with no half-switched state.
            if let Some(child) = outcome.session_id {
                *session_id = Some(child);
            }
            if let Some(warning) = &outcome.task_carry_warning {
                // A failed carry switched the identity onto an empty
                // child store: fold the child's on-disk truth so
                // display and store leave in lockstep — the same
                // semantics the rewind / picker refold carry
                // (contract 174 revision); the notice reports that
                // the list did not move.
                if let Some(active_id) = session_id.as_deref() {
                    // Contract 230 review fix: session-anchored root.
                    let cwd = agent.tool_context().task_root().clone();
                    reconcile_task_display(&cwd, model, active_id);
                }
                model.error_notice(format!(
                    "task list did not move to the compacted session: {warning}"
                ));
            }
            // The memory wiring follows the fork (contract 160
            // revision, the H-2 fix): the compacted continuation
            // owns the subsequent lifecycle persistence and is the
            // id the count gate excludes.
            crate::rewire_memory_session(recaller, store, session_id.as_deref(), memory_tx);
            for event in outcome.events {
                model.apply(event);
            }
            model.flush_text();
            // The token flow restarts at the compacted continuation
            // (178 revision 2026-09-23, user decision): the mirror is
            // zeroed with the accumulator, or refresh_stats would keep
            // serving the pre-compact totals until the next usage
            // event. ctx% stays on the real post-compaction size —
            // the round already dropped the anchor and republished.
            model.reset_usage_flow();
            if spin.operator_cancel {
                // Esc landed after the round's last checkpoint: the round
                // committed, and saying nothing would leave the
                // "canceling compaction…" notice as the last word on it.
                model.info_notice(
                    "the compaction round had already finished: its result stands".to_owned(),
                );
            }
        }
        // A cancel the OPERATOR asked for is not a failure: reporting it as
        // `Error compacting conversation: session cancelled` would read as a
        // broken round right after they pressed the key advertised for it.
        // The round really was abandoned (nothing was persisted, the parent
        // identity stands), so the honest face is the info notice.
        //
        // The WORD is the discriminator, not the flag: an Esc that lands
        // after the round already returned `Ok` (its checkpoint is behind
        // it) leaves `operator_cancel` set while the round fails for its own
        // reason — a disk-full `append_batch`, a fork error. Substituting the
        // benign notice there would erase a real failure with no diagnostic.
        Err(error) if spin.operator_cancel && error == ROUND_CANCELLED => {
            model.info_notice("compaction canceled".to_owned());
        }
        Err(e) => {
            model.error_notice(format!("Error compacting conversation: {e}"));
        }
    }
    RouteOutcome::Handled
}

/// Contract 178: `/clear` starts a fresh conversation —
/// a new session file when a store is present (the old
/// file stays resumable), a cleared message store and a
/// folded timeline either way.
fn on_clear(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        store,
        session_id,
        recaller,
        memory_tx,
        ..
    } = ctx;
    match run_clear_command(agent, store, session_id, recaller, memory_tx) {
        Ok(()) => {
            model.clear_timeline();
            model.reset_session_counters();
            // Contract 174 revision: the cleared fork starts with an
            // EMPTY store and emits nothing — fold the empty
            // snapshot so the panel, the activity row and the
            // completed-seen set drop the previous session's rows
            // instead of rendering a cleared list.
            model.apply_task_snapshot(&[]);
            model.info_notice("Context cleared");
        }
        Err(e) => model.error_notice(format!("Error clearing context: {e}")),
    }
    RouteOutcome::Handled
}

/// Contract 160 (180 revision; DETACHED since the 2026-10-14
/// revision): `/dream` spawns the LLM reflection pass under the
/// consolidate lock as a background task and returns to the idle
/// loop immediately — the operator keeps typing, submits new turns
/// and stops the pass with Esc while it runs. The DreamStarted /
/// DreamFinished events arm and clear the yellow `dreaming...`
/// status segment (event-projected — the TUI never infers dream
/// state itself); the pair lands in the session store (contract 180
/// second revision, three-surface decision) when the pass settles —
/// TOGETHER, so a process that leaves mid-pass never writes an
/// unpaired half. The idle select's completion arm applies the
/// finished event and the report; Esc sets the cooperative stop
/// marker and the pass self-terminates at its next round boundary,
/// settles and releases the lock through its RAII guard.
async fn on_dream(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        store,
        session_id,
        recaller,
        dream,
        dispatcher,
        command_profile,
        ..
    } = ctx;
    // Contract 207 review fix: the gate consumes the FROZEN command
    // face (`command_profile`, the value that built `dispatcher`),
    // never the live `model.startup_profile` marker — an in-session
    // `/resume` re-points the marker (205 review F4) while the
    // command face and the assembly stay the boot one. Reading the
    // marker here produced a lying acknowledgment: the filtered arm
    // rendered the Full dispatcher's success-shaped builtin output
    // for a name whose real body the guard had just skipped.
    if command_profile.is_minimal() {
        // Contract 207: the memory domain is filtered from the
        // Minimal command surface — the name reads as unregistered.
        render_filtered_dispatch(dispatcher, "dream", model).await;
        return RouteOutcome::Handled;
    }
    // The lifecycle halves ride the core single-source constructors
    // (2026-09-24 review L-4): the doc's "manual / exit / turn-end"
    // claim is now literal, and the hand-built Event — the exact
    // copy face the constructor review retired everywhere else — is
    // gone. Same turn_id ("dream"), same trigger ("manual").
    let started = shadow_core::memory::dream_started_event(
        shadow_core::agent::session_clock().now(),
        "manual",
    );
    model.apply(started.clone());
    model.flush_text();
    let Some(recaller) = recaller else {
        // Memory disabled: the paired finished half carries the same
        // face the synchronous driver reports, then the loop moves
        // on — nothing to spawn.
        let finished = shadow_core::memory::dream_finished_event(
            false,
            "dream: memory is disabled ([memory] enabled = false)",
        );
        model.apply(finished.clone());
        model.flush_text();
        if let (Some(store), Some(session_id)) = (store, session_id.as_deref())
            && let Err(error) = store.append_batch(session_id, &[started, finished])
        {
            model.error_notice(format!("Error persisting dream events: {error}"));
        }
        return RouteOutcome::Handled;
    };
    if dream.is_some() {
        // Single-flight: a second `/dream` while one runs refuses
        // immediately with the lock-busy face the pass itself would
        // have reported, instead of queueing a duplicate attempt.
        let finished = shadow_core::memory::dream_finished_event(
            false,
            "dream: busy (another consolidation holds the lock)",
        );
        model.apply(finished.clone());
        model.flush_text();
        if let (Some(store), Some(session_id)) = (store, session_id.as_deref())
            && let Err(error) = store.append_batch(session_id, &[started, finished])
        {
            model.error_notice(format!("Error persisting dream events: {error}"));
        }
        return RouteOutcome::Handled;
    }
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let task = shadow_core::memory::spawn_manual_dream(
        recaller,
        Some(agent),
        std::sync::Arc::clone(&stop),
    );
    *dream = Some(DreamBackground {
        stop,
        task,
        started,
        session_id: session_id.as_deref().map(str::to_owned),
    });
    RouteOutcome::Handled
}

/// Contract 160: `/remember <text>` appends one manual
/// entry through the SAME store the extractor writes;
/// the write reaches the prompt next session (snapshot
/// discipline), never mid-session.
async fn on_remember(ctx: RouteCtx<'_>, text: String) -> RouteOutcome {
    let RouteCtx {
        model,
        recaller,
        dispatcher,
        command_profile,
        ..
    } = ctx;
    // Same frozen-face gate as the Dream arm (contract 207 review
    // fix): the marker follows the resumed session's header, the
    // command face follows the boot assembly.
    if command_profile.is_minimal() {
        // Contract 207: filtered memory domain — unregistered shape.
        render_filtered_dispatch(dispatcher, "remember", model).await;
        return RouteOutcome::Handled;
    }
    let report = run_remember_command(recaller, &text);
    if text.trim().is_empty() {
        model.apply(transient_error_event("command", &report));
    } else {
        model.info_notice(report);
    }
    RouteOutcome::Handled
}

/// Contract 142: every other slash line dispatches through
/// the command registry — built-ins, markdown and Lua
/// commands finally serve the interactive loop. Output
/// renders as a notice; failures as a visible error. An
/// unknown command never leaks to the provider as a prompt.
async fn on_command(ctx: RouteCtx<'_>, line: String) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        terminal,
        renderer,
        store,
        session_id,
        prompt,
        dispatcher,
        command_profile,
        sources,
        mcp_face,
        ..
    } = ctx;
    // Contract 142 revision: a line whose command token names a
    // user-invocable skill — and neither a built-in route (this
    // arm sits behind route_submit's built-ins) nor the dispatcher
    // claims the name — expands to the skill body and drives a
    // turn: the prompt-type semantics (the expansion, never the
    // command line, is the user message). Priority built-ins >
    // dispatcher > skills keeps every existing name's meaning.
    let dispatcher_names: Vec<&str> = dispatcher.names().collect();
    if let Some(expanded) = skill_line_override(&line, dispatcher_names.iter().copied(), sources) {
        // Contract 217: the operator's explicit submit activates the
        // skill — the transition persists (session v23 vocabulary)
        // and renders before the expansion drives the turn. A
        // `disable-model-invocation` skill is reachable ONLY here.
        if let Some(event) = skill_slash_activation_event(agent, &line) {
            if let (Some(store), Some(sid)) = (store, session_id)
                && let Err(e) = store.append_batch(sid, std::slice::from_ref(&event))
            {
                model.warn_notice(format!("persist failed: {e}"));
            }
            model.apply(event);
            model.flush_text();
        }
        // Contract 229: the skill line IS an expansion — the
        // submit path routes the effective text through
        // `submit_expanded_prompt` so the expansion face fires at
        // the turn head before `user_prompt_submit`. The display
        // text is the operator's original line (e.g. `/commit args`),
        // not the expanded body.
        model.pending_expanded_submission = true;
        return RouteOutcome::TurnWithDisplay {
            model_text: expanded,
            display_text: line.clone(),
            ide_summary: String::new(),
        };
    }
    // Contract 183 revision: a host-only command submitted WITH
    // arguments gets the accurate "takes no arguments" notice — the
    // dispatcher's unknown-command error would deny a command the
    // host itself routes (`/mcp docs-rs` must not claim `/mcp` is
    // unknown while bare `/mcp` opens the panel).
    if let Some(notice) = host_args_notice(&line, dispatcher_names.iter().copied(), command_profile)
    {
        model.info_notice(notice);
        return RouteOutcome::Handled;
    }
    // Contract 226: a line naming an MCP prompt command expands
    // through the live server client — `prompts/get`, sanitized,
    // then the expansion (never the command line) drives the turn
    // as the user message, the same semantics as the skill arm.
    if let Some(outcome) = mcp_prompt_expansion(
        &line, mcp_face, dispatcher, model, terminal, renderer, prompt,
    )
    .await
    {
        // Contract 229: an MCP prompt expansion IS an expansion —
        // the same one-shot flag the skill arm arms. (The outcome
        // itself now carries `TurnWithDisplay`, the display text
        // being the operator's command line.)
        if matches!(
            outcome,
            RouteOutcome::Turn(_) | RouteOutcome::TurnWithDisplay { .. }
        ) {
            model.pending_expanded_submission = true;
        }
        return outcome;
    }
    // The operator-facing help face lists EVERY executable slash command —
    // dispatcher built-ins AND host-routed commands alike: the bare
    // dispatcher list omitted every host-routed name (`exit` / `clear` /
    // `mcp` / `vault` / `resume` / `rename`), so a hard-typed `/help`
    // described a smaller command surface than the menu offered. The same
    // single source the completion menu uses composes the universe, so
    // help and the menu cannot drift apart.
    if line
        .split_whitespace()
        .next()
        .is_some_and(|token| token == "/help")
    {
        model.info_notice(combined_help_line(
            &dispatcher
                .entries()
                .map(|(name, description)| (name.to_owned(), description.to_owned()))
                .collect::<Vec<_>>(),
            command_profile,
        ));
        return RouteOutcome::Handled;
    }
    match dispatcher.dispatch_line(&line).await {
        shadow_commands::CommandResult::Output(text) => {
            model.info_notice(text);
        }
        // REQ-SHADOW-043-CLI: a custom command's expansion drives a
        // turn — the rendered body is the user message, the same
        // submission path the skill-line and MCP prompt expansions
        // ride (contracts 142/226/229). No activation event rides a
        // command (that face belongs to skills, contract 217). The
        // display text is the operator's original line, the same
        // `TurnWithDisplay` shape the skill arm uses.
        shadow_commands::CommandResult::Expansion(text) => {
            model.pending_expanded_submission = true;
            return RouteOutcome::TurnWithDisplay {
                model_text: text,
                display_text: line,
                ide_summary: String::new(),
            };
        }
        shadow_commands::CommandResult::Error(e) => {
            model.apply(transient_error_event("command", &e.to_string()));
        }
    }
    RouteOutcome::Handled
}

/// Contract 183 revision: the local MCP panel — a navigable
/// floating card (server rows + expandable tools with descriptions,
/// anchored above the activity row per the 010 card-zone rule)
/// replacing the notice-line rendering. Everything the operator
/// sees comes from the wiring reports captured at startup; the
/// timeline never persists this and no provider round runs.
/// `/mcp` alone is the route (parameter forms retired).
async fn on_mcp(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        model,
        dispatcher,
        command_profile,
        mcp_background,
        mcp_reports,
        mcp_failed,
        ..
    } = ctx;
    // Same frozen-face gate (contract 207 review fix): zero servers
    // are wired on the boot Minimal assembly, so the panel arm never
    // runs there — and a Full assembly keeps its panel even after an
    // in-session `/resume` onto a Minimal-header session.
    if command_profile.is_minimal() {
        // Contract 207: the MCP domain is filtered — zero servers
        // are wired, so the panel arm never runs and the name reads
        // as unregistered.
        render_filtered_dispatch(dispatcher, "mcp", model).await;
        return RouteOutcome::Handled;
    }
    let connecting = mcp_pending_count(mcp_background, mcp_reports, mcp_failed);
    model.mcp_panel = Some(mcp_panel_from(mcp_reports, mcp_failed, connecting));
    RouteOutcome::Handled
}

/// REQ-SHADOW-040-TUI: the local vault panel — a read-only entry
/// inventory (scope / name / length; the values NEVER cross here)
/// plus the in-panel masked unlock input. The panel state rides the
/// session vault source installed at assembly: locked shows the
/// unlock face, unlocked lists the entries.
fn on_vault(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx { model, .. } = ctx;
    let panel = crate::vault_cmd::vault_panel_snapshot();
    model.vault_panel = Some(panel);
    RouteOutcome::Handled
}

/// Contract 228: the hot-reload apply face. The route runs the
/// whole apply round inline (file I/O + registry swaps are bounded;
/// the config_change hook fire is timeout-capped) and lands every
/// line as a timeline notice — no provider round, no session event.
/// Under Minimal the command is filtered like its host-driven
/// siblings (zero background faces to reload into).
async fn on_reload(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        tool_context,
        dispatcher,
        flags,
        command_profile,
        mcp_background,
        skills,
        config_text,
        local_config_text,
        hinted_config_text,
        no_approve,
        project_trusted,
        lua_hooks,
        commands_baseline,
        runtime_mode,
        ..
    } = ctx;
    if command_profile.is_minimal() {
        render_filtered_dispatch(dispatcher, "reload", model).await;
        return RouteOutcome::Handled;
    }
    // The diff refuses the same names the swap would: stock
    // built-ins (the scan single source) plus the live MCP prompt
    // routes (only the dispatcher knows them) — an unregistrable
    // file never becomes a phantom Added row.
    let reserved_command_names: Vec<String> = dispatcher
        .names()
        .filter(|name| {
            matches!(
                dispatcher.get(name),
                Some(shadow_commands::Command::McpPrompt { .. })
            )
        })
        .map(str::to_owned)
        .collect();
    let face = crate::reload::ReloadFace {
        agent,
        tool_context,
        final_registry: mcp_background
            .outcomes
            .is_none()
            .then(|| agent.registry().as_ref()),
        layers: mcp_background.layers.clone(),
        baseline_skills: skills.as_slice(),
        config_text: config_text.as_deref(),
        local_config_text: local_config_text.as_deref(),
        hinted_config_text: hinted_config_text.as_deref(),
        no_approve,
        runtime_mode: *runtime_mode,
        profile: command_profile,
        project_trusted,
        global_skills_dir: crate::completion::global_skills_dir(),
        global_agents_dir: crate::run::global_agents_dir(),
        global_commands_dir: crate::run::global_commands_dir(),
        reserved_command_names,
        lua_hooks: lua_hooks.to_vec(),
        flags,
        commands_baseline: commands_baseline.clone(),
        auto: false,
    };
    let outcome = crate::reload::apply_session_reload(face).await;
    for line in outcome.warnings {
        model.warn_notice(line);
    }
    for line in outcome.infos {
        model.info_notice(line);
    }
    // Contract 229 review fix: the patched layers adopt into the
    // live snapshot — without this, a later /cd rebuild recomposes
    // from the assembly-time listing while the gate holds the
    // reloaded set (the prompt face and the activation face fork).
    if let Some(layers) = outcome.applied_layers {
        mcp_background.layers = Some(layers);
    }
    // The baseline advances ONLY with an applied class — a
    // rejected round keeps the previous definitions as the diff
    // baseline (the auto arm takes the same discipline). The
    // config baselines advance over a clean apply round too, so a
    // second `/reload` diffs against the last APPLIED state
    // (2026-10-02 review fix).
    if let Some(applied) = outcome.applied_skills {
        *skills = applied;
    }
    let applied_clean = outcome.applied_config_text.is_some();
    if let Some(text) = outcome.applied_config_text {
        *config_text = Some(text);
    }
    if let Some(text) = outcome.applied_local_config_text {
        *local_config_text = Some(text);
    }
    if applied_clean {
        // A clean apply consumed the drift: the hint latch opens
        // for the next edit.
        *hinted_config_text = None;
    }
    // REQ-SHADOW-043-CLI: the command table swap belongs to the
    // caller (it owns the mutable dispatcher, the Lua bindings and
    // the diff baseline) — the variant carries the signal.
    RouteOutcome::Reloaded(outcome.rescanned_lua)
}

/// Contract 230: the /cd apply face. Validation and the move run
/// inline (a stat and an in-process slot swap; the awaited hook fire
/// is timeout-capped); the lines land as timeline notices — no
/// provider round, no session event. Under Minimal the command stays
/// available (a primitive, not a background face) but the watcher is
/// never armed, so no re-root happens and the /reload hint (a
/// filtered command there) is skipped.
async fn on_cd(ctx: RouteCtx<'_>, arg: Option<String>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        command_profile,
        mcp_background,
        skills,
        config_text,
        local_config_text,
        hinted_config_text,
        project_trusted,
        commands_baseline,
        reload_signal_rx,
        reload_watcher_stop,
        watcher_supported,
        branch,
        ..
    } = ctx;
    let session_cwd = agent.tool_context().cwd().get();
    match arg {
        None => {
            model.info_notice(format!("cwd: {}", session_cwd.display()));
        }
        Some(arg) => match crate::cd::resolve_cd_target(&session_cwd, &arg) {
            // Contract 230 review fix: the same-target spelling is a
            // no-op — zero fire, zero prompt rebuild, zero warm-up
            // (a billed warm-up request for zero change misreported
            // "rebuilt" to the operator).
            Ok(target) if target == session_cwd => {
                model.info_notice(format!("already in {}", session_cwd.display()));
            }
            Ok(target) => {
                let outcome =
                    crate::cd::apply_session_cd(agent, target, mcp_background.layers.as_ref())
                        .await;
                // Contract 230 review fix: the re-arm gate is the
                // PROFILE (the watcher belongs to the session shape),
                // not the liveness slot — a dead watcher retires with
                // its slot at None, and the pre-fix is_some() gate
                // then never re-armed for the new root.
                if outcome.reroot_watcher && watcher_supported {
                    if let Some(stop) = reload_watcher_stop.as_ref() {
                        stop.retire();
                    }
                    let (rx, stop) =
                        crate::reload::spawn_extension_reload_watcher(outcome.dir.clone());
                    *reload_signal_rx = Some(rx);
                    *reload_watcher_stop = Some(stop);
                    // Contract 230 review fix (discovery-only
                    // re-baseline): the drift baselines re-root with
                    // the watcher — the next new-tree event diffs
                    // against the NEW tree, not the startup one (a
                    // first touch would otherwise mass-swap the whole
                    // tree against stale baselines). Discovery only:
                    // nothing applies, nothing fires — the
                    // application stays the /reload domain.
                    // Contract 230 revision (2026-11-03) + off-thread pass:
                    // the footer label is derived by the POLLER thread, so
                    // `/cd` writes no label — it NUDGES. Without the nudge
                    // the new repository's branch would wait up to
                    // `BRANCH_POLL_INTERVAL`; with it the re-read is one
                    // thread wake away (microseconds). A `/cd` that lands on
                    // the same branch name publishes the same snapshot, so
                    // the loop is not woken for a no-op repaint.
                    branch.nudge();
                    let rescan = crate::run::skills_rescan(&outcome.dir, None, project_trusted);
                    *skills = rescan.skills;
                    *config_text = std::fs::read_to_string(outcome.dir.join("shadow.toml")).ok();
                    *local_config_text = std::fs::read_to_string(
                        outcome.dir.join(".shadow.local").join("shadow.toml"),
                    )
                    .ok();
                    *hinted_config_text = None;
                    // REQ-SHADOW-043-CLI: the command fingerprint
                    // baseline re-roots with the same discovery-only
                    // discipline — the next /reload diffs against the
                    // NEW tree, never a mass phantom of the old one's
                    // deletions. The table swap itself stays the
                    // /reload domain (the notice below says so).
                    let (payloads, command_warnings) = crate::run::scan_command_markdown_payloads(
                        crate::run::global_commands_dir().as_deref(),
                        &outcome.dir,
                        project_trusted,
                    );
                    for warning in command_warnings {
                        model.warn_notice(warning);
                    }
                    *commands_baseline = crate::run::command_fingerprints(&payloads);
                }
                for line in outcome.notices {
                    model.info_notice(line);
                }
                for line in outcome.warnings {
                    model.warn_notice(line);
                }
                if !command_profile.is_minimal() {
                    model.info_notice(
                            "run /reload to rescan skills, agents, permissions, hooks and commands for the new directory"
                                .to_owned(),
                        );
                }
            }
            Err(error) => {
                model.error_notice(format!("cd: {}", error.message()));
            }
        },
    }
    RouteOutcome::Handled
}

/// Contract 232: the /add-dir apply face. Validation and the join
/// run inline (a stat, an in-process slot append, the awaited
/// dir_added fire, the sandbox root extension and the additional
/// instruction layer); the lines land as timeline notices — no
/// provider round beyond the rebuild warm-up, no session event
/// besides the wire snapshot. Under Minimal the command stays
/// available but no watcher is armed (the combiner channel is
/// None there).
async fn on_add_dir(ctx: RouteCtx<'_>, arg: Option<String>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        store,
        session_id,
        mcp_background,
        project_trusted,
        additional_signal_tx,
        additional_watcher_stops,
        watcher_supported,
        ..
    } = ctx;
    let session_cwd = agent.tool_context().cwd().get();
    match arg {
        None => {
            let held = agent.tool_context().additional_dirs().get();
            for line in crate::add_dir::working_dirs_lines(&session_cwd, &held) {
                model.info_notice(line);
            }
        }
        Some(arg) => {
            let held = agent.tool_context().additional_dirs().get();
            match crate::add_dir::resolve_add_dir_target(&session_cwd, &held, &arg) {
                Ok(target) => {
                    let outcome = crate::add_dir::apply_session_add_dir(
                        agent,
                        target,
                        mcp_background.layers.as_ref(),
                        project_trusted,
                    )
                    .await;
                    // The wire snapshot is the resume-time truth; a
                    // persistence failure is a warning, never a
                    // rollback (the in-memory set is already live).
                    // A pre-v28 header refuses with the reason
                    // instead of a success the next resume will
                    // not honor (2026-10-03 review F-2).
                    if let (Some(store), Some(sid)) = (store, session_id)
                        && let Err(e) = crate::add_dir::persist_workspace_dirs_snapshot(
                            store,
                            sid,
                            &outcome.dirs,
                        )
                    {
                        model.warn_notice(e);
                    }
                    // One extension watcher per added root; each
                    // forwarder feeds the shared combiner channel.
                    // The sender is BORROWED, not consumed
                    // (2026-10-03 review F-20): every join arms its
                    // own forwarder from the loop-owned channel.
                    if watcher_supported && let Some(tx) = additional_signal_tx {
                        let tx = tx.clone();
                        let (rx, stop) = crate::reload::spawn_extension_reload_watcher_tuned(
                            outcome.dir.clone(),
                            true,
                        );
                        additional_watcher_stops.push(stop);
                        tokio::spawn(async move {
                            let mut rx = rx;
                            while rx.recv().await.is_some() {
                                let _ = tx.send(());
                            }
                        });
                    }
                    for line in outcome.notices {
                        model.info_notice(line);
                    }
                    for line in outcome.warnings {
                        model.warn_notice(line);
                    }
                }
                Err(error) => {
                    model.error_notice(format!("add-dir: {}", error.message()));
                }
            }
        }
    }
    RouteOutcome::Handled
}

/// Contract 190: the cache-diagnostics panel — a purely local
/// floating-card snapshot fed by the live window's `status_text`
/// (steady hit rate plus the latest alert attribution). No provider
/// round, no session event; Esc closes.
/// How many newest event-log rows the `/debug` panel shows. The panel's
/// overflow window is tail-anchored, so an unbounded list would clip the
/// cache and resource sections above it.
const DEBUG_PANEL_ROWS: usize = 12;

fn on_debug(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx { agent, model, .. } = ctx;
    // Four sections, one card: the cache diagnostics, the resource readout
    // (from the tick-injected UiStats snapshot, never a provider round), the
    // skill/hook sections, and the event log's tail. `/status` is an alias
    // for this same face.
    let mut text = agent.cache_diagnostics().status_text();
    text.push_str(&crate::diag::resource_status_section(&model.stats));
    text.push_str(&crate::diag::skill_status_section(
        &agent.skill_activation_summary(),
    ));
    text.push_str(&crate::diag::hook_status_section(&agent.hook_diagnostics()));
    let rows = crate::diag::debug_rows(DEBUG_PANEL_ROWS);
    text.push_str(&crate::diag::debug_events_section(&rows, DEBUG_PANEL_ROWS));
    model.status_panel = Some(shadow_tui::render::StatusPanel::from_status_text(&text));
    RouteOutcome::Handled
}

/// REQ-SHADOW-049-IDE-CMD: `/ide` — three-state IDE integration control.
/// No lock file → install hint; not connected → connect; connected →
/// show current selection or disconnect on explicit argument.
fn on_ide(ctx: RouteCtx<'_>, arg: Option<&str>) -> RouteOutcome {
    let locks = shadow_ide::default_lock_dir()
        .map(|d| shadow_ide::scan_lock_directory(&d).unwrap_or_default())
        .unwrap_or_default();
    on_ide_with_locks(ctx, arg, locks)
}

/// The testable core of [`on_ide`]: `locks` is injected so a test can scan a
/// tempdir and drive the arms hermetically. No lock entries → install hint;
/// otherwise the connect / disconnect / show-state arms run.
pub(super) fn on_ide_with_locks(
    ctx: RouteCtx<'_>,
    arg: Option<&str>,
    locks: Vec<shadow_ide::DiscoveredLock>,
) -> RouteOutcome {
    let RouteCtx {
        model,
        ide_client,
        ide_cache,
        ..
    } = ctx;

    match arg {
        // Explicit teardown is ALWAYS available, even with no lock file: an
        // operator who turned the integration off must be able to say so again
        // (idempotent), and the resume arm below would otherwise treat a bare
        // `/ide` as "never connected" and re-spawn it.
        //
        // `off` is the everyday spelling; `disconnect` stays as the explicit
        // one. Both are the SAME semantics, so two separate arms would only
        // create a second place to forget a `clear_all`.
        Some("off" | "disconnect") => {
            if let Some(client) = ide_client.take() {
                client.disconnect();
            }
            ide_cache.clear_all();
            model.info_notice("IDE integration: disconnected.".to_owned());
            return RouteOutcome::Handled;
        }
        // Re-enable after an explicit disconnect: drop the stale handle (its
        // cancel channel is already flipped, so a pump spawned on it would exit
        // immediately) and fall through to the connect arm with the current
        // locks. This is what makes `/ide off` then `/ide` a real reconnect
        // instead of a one-way door.
        Some("on" | "enable" | "connect") => {
            if let Some(client) = ide_client.take() {
                client.disconnect();
            }
        }
        // Anything else is a usage error. The pre-fix code fell through to the
        // connect/status arm, so an `off` typo (`of`) silently did the OPPOSITE
        // of what it looked like: a bare `/ide` reconnects a channel the
        // operator believes they just closed. Refusing by name is the only
        // safe reading of an unrecognised token.
        Some(unknown) => {
            model.info_notice(format!(
                "IDE integration: unknown argument `{unknown}`. \
                 Usage: /ide | /ide off | /ide on"
            ));
            return RouteOutcome::Handled;
        }
        None => {}
    }

    if locks.is_empty() {
        model.info_notice(
            "IDE integration: no VSCode extension detected.\n\
             Install the shadow-ide extension from the VSCode marketplace, \
             then run /ide again."
                .to_owned(),
        );
        return RouteOutcome::Handled;
    }

    if let Some(client) = ide_client {
        // Already connected: show status.
        if ide_cache.connected_count() == 0 {
            // Connected but NO window has reported a selection yet. This is a
            // different state from "not connected" and needs a different next
            // action: open a file in the editor.
            model.info_notice(
                "IDE integration: connected, but no editor has reported a file yet. \
                 Open a file in the VSCode window to start sending its path."
                    .to_owned(),
            );
        } else if let Some(fragment) = ide_cache.status_bar_fragment() {
            let _ = &client;
            model.info_notice(format!("IDE integration: {fragment}"));
        } else if ide_cache.foreign_scope_selection().is_some() {
            // REQ-SHADOW-049-SCOPE + REQ-SHADOW-049-IDE-CMD: the windows are
            // reporting, but everything they report belongs to another
            // project. Saying "connected" alone left the operator to guess why
            // the pill never appears; naming the reason is the actionable
            // statement (and the foreign file itself stays unprinted).
            model.info_notice(
                "IDE integration: connected, but the current selection belongs to \
                 another project.\n\
                 Open a file under this session's working directory, or /add-dir \
                 that project's directory."
                    .to_owned(),
            );
        } else {
            model.info_notice("IDE integration: connected.".to_owned());
        }
    } else {
        // Not connected: connect from the same locks the caller scanned, so a
        // test injecting tempdir locks spawns real pumps.
        let client = shadow_ide::IdeClient::new();
        let spawned = shadow_ide::spawn_from_locks(&client, ide_cache, locks);
        *ide_client = Some(client);
        if spawned > 0 {
            model.info_notice(format!(
                "IDE integration: connected to {spawned} extension(s)."
            ));
        } else {
            model.info_notice(
                "IDE integration: lock file(s) found but no live connection. \
                 Is the VSCode window open?"
                    .to_owned(),
            );
        }
    }
    RouteOutcome::Handled
}

/// Contract 192: `/resume` — no argument opens the picker (the
/// open-time summaries ride back to the loop in `resume_all`);
/// an exact UUID/title hit swaps the running session in place;
/// an ambiguous title prefills the picker's filter.
fn on_resume(ctx: RouteCtx<'_>, arg: Option<&str>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        store,
        session_id,
        recaller,
        memory_tx,
        mcp_background,
        resume_all,
        project_trusted,
        additional_signal_tx,
        additional_watcher_stops,
        ..
    } = ctx;
    let Some(store) = store else {
        model.error_notice("Error resuming: no session store".to_owned());
        return RouteOutcome::Handled;
    };
    match arg.map(|a| (a, resolve_resume_arg(store, a))) {
        None => {
            *resume_all = open_resume_picker(store, model, None);
        }
        Some((_, ResumeMatch::Exact(id))) => {
            match resume_into_session(
                agent,
                store,
                session_id,
                model,
                &id,
                recaller,
                memory_tx,
                project_trusted,
                mcp_background.layers.as_ref(),
            ) {
                Ok(notice) => {
                    model.info_notice(notice);
                    rearm_additional_watchers(
                        agent,
                        additional_signal_tx,
                        additional_watcher_stops,
                    );
                }
                Err(e) => model.error_notice(format!("Error resuming: {e}")),
            }
        }
        Some((_, ResumeMatch::Ambiguous { title, .. })) => {
            *resume_all = open_resume_picker(store, model, Some(title.as_str()));
        }
        Some((_, ResumeMatch::Refused { reason })) => {
            // A present-but-unreadable exact reference: the store's
            // own classified refusal (too-new version, corruption)
            // — never the false "no session matches" (77ec1b2
            // review F-3). The operation label matches the sibling
            // failure arm above, so the notice names the step that
            // was refused (6f5c037 review F-10).
            model.error_notice(format!("Error resuming: {reason}"));
        }
        Some((text, ResumeMatch::NotFound)) => {
            model.error_notice(resume_no_match_message(text));
        }
    }
    RouteOutcome::Handled
}

/// Contract 193: `/rewind` — opens the checkpoint picker from the
/// ACTIVE session's stream. The open-time state (checkpoints +
/// events) rides back to the loop in the rewind staging slots; the
/// three-choice resolution consumes them.
fn on_rewind(ctx: RouteCtx<'_>) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        store,
        session_id,
        rewind_checkpoints,
        ..
    } = ctx;
    if let Some(checkpoints) = open_rewind_picker(agent, store, session_id.as_deref(), model) {
        *rewind_checkpoints = checkpoints;
    } else {
        rewind_checkpoints.clear();
    }
    RouteOutcome::Handled
}

/// Contract 192: `/rename` — the picker's Ctrl+R stages a target
/// session; without staging the ACTIVE session is renamed. Empty
/// text shows the current title.
fn on_rename(ctx: RouteCtx<'_>, title: &str) -> RouteOutcome {
    let RouteCtx {
        model,
        store,
        session_id,
        rename_target,
        ..
    } = ctx;
    let Some(store) = store else {
        model.error_notice("Error renaming: no session store".to_owned());
        return RouteOutcome::Handled;
    };
    let target = rename_target.take().or_else(|| session_id.clone());
    match target.as_deref() {
        Some(sid) => match rename_session(store, sid, title) {
            Ok(notice) => model.info_notice(notice),
            Err(e) => model.error_notice(e),
        },
        None => model.error_notice("rename: no active session".to_owned()),
    }
    RouteOutcome::Handled
}

/// Contract 182: the runtime effort swap. Session-only —
/// the provider carries the new level into the next
/// request body and the status bar mirrors it; the config
/// file is never touched. An absent argument shows the
/// current level and the valid set.
async fn on_experimental(
    ctx: RouteCtx<'_>,
    parsed: Result<ExperimentalAction, String>,
) -> RouteOutcome {
    let RouteCtx {
        model,
        dispatcher,
        flags,
        ..
    } = ctx;
    // Contract 207: the frozen filter face wins before anything
    // else — under Minimal the flag state is never built, so EVERY
    // form of the line (the parse-error usage text included) reads
    // as unregistered, the same face /dream and /remember get.
    // Contract 221: with the state present, the runtime flag
    // surface — a purely local state read/write, no model turn, no
    // session event; errors render as named notices, never silent
    // no-ops.
    let Some(state) = flags else {
        render_filtered_dispatch(dispatcher, "experimental", model).await;
        return RouteOutcome::Handled;
    };
    let outcome = match parsed {
        Err(usage) => Err(usage),
        Ok(action) => experimental_output(state, &action),
    };
    match outcome {
        Ok(text) => model.info_notice(text),
        Err(message) => model.apply(transient_error_event("experimental", &message)),
    }
    RouteOutcome::Handled
}

fn on_effort(
    ctx: RouteCtx<'_>,
    parsed: Result<Option<shadow_provider::EffortLevel>, String>,
) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        runtime_effort,
        ..
    } = ctx;
    match parsed {
        Err(usage) => {
            model.apply(transient_error_event("effort", &usage));
        }
        Ok(None) => {
            model.info_notice(format!(
                "effort: {} (valid: low / medium / high / max)",
                runtime_effort.label()
            ));
        }
        Ok(Some(level)) => {
            let display = cli_effort_to_display(level);
            agent.set_effort(level);
            *runtime_effort = display;
            model.effort = display;
            model.info_notice(format!(
                "Set effort level to {} (session only)",
                display.label()
            ));
        }
    }
    // Host-driven arms never fall through to the prompt
    // submission below — the same discipline as the
    // other command routes.
    RouteOutcome::Handled
}

async fn on_bang(ctx: RouteCtx<'_>, excluded: bool, command: String) -> RouteOutcome {
    let RouteCtx {
        agent,
        model,
        terminal,
        renderer,
        store,
        session_id,
        prompt,
        router,
        exec_counter,
        rx,
        mut shutdown_rx,
        tool_context,
        ..
    } = ctx;
    // Contract 141: a `!` line runs locally with user
    // explicit input as the authorization — no permission
    // gate, no sandbox, and by construction no provider
    // round (the run holds no agent handle). One command
    // at a time; Esc cancels the process group.
    if let Err(message) = start_bang_guard(&command) {
        model.apply(bang_rejection_event(&message));
        return RouteOutcome::Handled;
    }
    // Direct execs are their own id family (`exec-N`,
    // mirroring the `compact-*` precedent): they are not
    // model turns, so they neither consume nor fabricate
    // turn numbers (contract 141).
    let turn_id = format!("exec-{exec_counter}");
    *exec_counter += 1;
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    // The `!` face rides the SAME resolved budget as the
    // model's bash calls (contract 141 both-faces-alike,
    // 2026-09-01 review fix): `tool_context.timeout`
    // carries `[tools] exec_timeout_secs` (or the 120 s
    // default) resolved at assembly — the constant here
    // ignored the config key.
    let mut job = tokio::spawn(run_bang_command(
        command.clone(),
        tool_context.timeout(),
        cancel_rx,
    ));
    let mut cancel_tx = Some(cancel_tx);
    let started = std::time::Instant::now();
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    model.activity.running = true;
    // A direct exec never streams model text (contract 131
    // revision: never inherit a stale streaming glyph).
    model.activity.streaming = false;
    loop {
        model.prompt.clear();
        model.prompt.push_str(prompt.text());
        model.prompt_caret = prompt.cursor();
        if terminal.draw(|frame| renderer.draw(frame, model)).is_err() {
            return RouteOutcome::Exit;
        }
        tokio::select! {
            result = &mut job => {
                model.activity.running = false;
                bang_settle(
                    result,
                    BangSettleCtx {
                        agent,
                        model,
                        store,
                        session_id: session_id.as_deref(),
                        turn_id: &turn_id,
                        command: &command,
                        excluded,
                    },
                );
                break;
            }
            _ = shutdown_rx.changed() => return RouteOutcome::Exit,
            _ = ticker.tick() => {
                model.activity = model
                    .activity
                    .advance(started.elapsed().as_secs());
                if terminal
                    .draw(|frame| renderer.draw(frame, model))
                    .is_err()
                {
                    return RouteOutcome::Exit;
                }
            }
            raw = rx.recv() => {
                let Some(raw) = raw else { return RouteOutcome::Exit };
                match bang_handle_key(
                    &raw,
                    BangKeyCtx {
                        agent,
                        model,
                        store,
                        session_id: session_id.as_deref(),
                        prompt,
                        router,
                        cancel_tx: &mut cancel_tx,
                    },
                ) {
                    BangKeyOutcome::Continue => {}
                    BangKeyOutcome::Exit => return RouteOutcome::Exit,
                }
            }
        }
    }
    RouteOutcome::Handled
}
/// Which faces one live `!` exec key press may need to touch.
struct BangKeyCtx<'a> {
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    store: Option<&'a shadow_rollout::SessionStore>,
    session_id: Option<&'a str>,
    prompt: &'a mut crate::editing::LineEdit,
    router: &'a mut RouterState,
    cancel_tx: &'a mut Option<tokio::sync::oneshot::Sender<()>>,
}

/// What a live `!` exec key press asks of the exec loop.
enum BangKeyOutcome {
    /// Keep waiting: the command still runs (the key was handled, swallowed,
    /// or became a cancel request).
    Continue,
    /// The session exits here.
    Exit,
}

/// Dispatches one key while a `!` exec runs (contract 141).
///
/// Split out of [`on_bang`] (batch B15, opt-cli §2.2): the exec loop decides
/// WHICH face wins (job result, redraw tick, shutdown, key), and this function
/// decides what a winning key MEANS. The modal dispatch order is the contract —
/// the subagent view owns the keyboard first, then the task panel, and only
/// then the cancel key and the router.
/// The faces one `!` exec settles against when its job returns.
struct BangSettleCtx<'a> {
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    store: Option<&'a shadow_rollout::SessionStore>,
    session_id: Option<&'a str>,
    turn_id: &'a str,
    command: &'a str,
    excluded: bool,
}

/// Lands one `!` exec result (contract 141).
///
/// Split out of [`on_bang`] (batch B15, opt-cli §2.2): a spawn or join failure
/// is a diagnostic with NO terminal event (the event would fabricate a run
/// that never finished), a landed result mints the exec event, injects the
/// replay into the next prompt and persists the batch.
fn bang_settle(
    result: Result<Result<BangResult, String>, tokio::task::JoinError>,
    ctx: BangSettleCtx<'_>,
) {
    let BangSettleCtx {
        agent,
        model,
        store,
        session_id,
        turn_id,
        command,
        excluded,
    } = ctx;
    model.activity.running = false;
    // A spawn failure (no POSIX shell on the
    // platform) surfaces as a diagnostic; a
    // join failure means the runtime is going
    // away and the loop ends anyway.
    let event = match result {
        Ok(Ok(bang)) => bash_exec_event(turn_id, command, excluded, &bang),
        Ok(Err(spawn_error)) => {
            model.error_notice(format!("! failed: {spawn_error}"));
            return;
        }
        // A join failure means the task died
        // mid-run: surface it like a spawn
        // failure instead of fabricating a
        // terminal event that never happened
        // (contract 141 review fix).
        Err(join_error) => {
            model.error_notice(format!("! failed: task aborted: {join_error}"));
            return;
        }
    };
    // Live-path injection (contract 141): the
    // NEXT real prompt must see what the
    // operator ran — same replay text the
    // resume reconstruction builds, injected
    // into the active message store now.
    if !excluded {
        let replay = crate::run::bash_exec_replay_text(
            command,
            event_output(&event),
            event_exit_code(&event),
            event_timed_out(&event),
        );
        if let Err(e) = agent.inject_replay(&replay) {
            model.warn_notice(format!("inject failed: {e}"));
        }
    }
    if let (Some(store), Some(sid)) = (store, session_id)
        && let Err(e) = store.append_batch(sid, std::slice::from_ref(&event))
    {
        model.warn_notice(format!("persist failed: {e}"));
    }
    model.apply(event);
    model.flush_text();
}

fn bang_handle_key(raw: &Event, ctx: BangKeyCtx<'_>) -> BangKeyOutcome {
    let BangKeyCtx {
        agent,
        model,
        store,
        session_id,
        prompt,
        router,
        cancel_tx,
    } = ctx;
    // The subagent live view owns the keyboard first
    // (contract 213): without this arm a running Esc —
    // the bang exec's process-cancel key — would kill
    // the command instead of closing the view. `x` stops
    // the selected delegation (2026-10-20).
    if model.subagent_view.is_some() {
        dispatch_subagent_view_key_with(model, raw, agent.tool_context().subagent());
        return BangKeyOutcome::Continue;
    }
    // The task panel closes with Esc first (contract
    // 174 revision, the single-source dispatch): a
    // running Esc is the bang cancel key, so without
    // this arm an Esc meant for the panel kills the
    // running command.
    if dispatch_task_panel_key(model, raw, false) {
        return BangKeyOutcome::Continue;
    }
    if is_bang_cancel_key(raw)
        && let Some(tx) = cancel_tx.take()
    {
        let _ = tx.send(());
    }
    // The ↑/↓ visual-row decision needs the same wrap width the last
    // draw used (community bug #3) — sync the router's view first.
    router.input_width = model.input_width;
    let action = key_router(raw, router, true, prompt.text(), prompt.cursor());
    match action {
        UiAction::Interrupt => {
            if let Some(tx) = cancel_tx.take() {
                let _ = tx.send(());
            }
        }
        UiAction::Exit => return BangKeyOutcome::Exit,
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
        UiAction::ToggleTaskPanel => {
            model.toggle_tasks_panel();
        }
        UiAction::OpenSubagentView => {
            // Same open semantics as the idle loop
            // (contract 213); the busy exec loop only
            // reaches this between command batches, and
            // only with the view closed (an open view
            // closes in the modal dispatch above).
            if !model.open_subagent_view() {
                model.info_notice(
                    "no delegation to show (Ctrl-R lists running subagents)".to_owned(),
                );
            }
            hydrate_subagent_view_logs(model, store, session_id);
        }
        UiAction::CaretLeft => prompt.left(),
        UiAction::CaretRight => prompt.right(),
        UiAction::CaretUp => {
            // Visual rows (community bug #3): the layout the render draws.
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
        UiAction::Newline { eat_backslash } => {
            prompt.newline(eat_backslash);
        }
        UiAction::CaretHome => prompt.line_home(),
        UiAction::CaretEnd => prompt.line_end(),
        UiAction::KillToLineStart => {
            prompt.kill_to_line_start();
        }
        UiAction::DeleteForward => {
            prompt.delete_forward();
        }
        UiAction::HelpToggle => model.help = !model.help,
        // Keystrokes during a long command
        // buffer into the prompt instead of
        // vanishing (contract 141 review fix).
        UiAction::Char(c) => prompt.insert(&c.to_string()),
        UiAction::Insert(text) => prompt.insert(&text),
        UiAction::Backspace => {
            prompt.backspace();
        }
        UiAction::Submit(line) => {
            // Contract 192: host-modal commands are
            // idle-only — a mid-turn `/resume` is
            // refused with a notice and the line stays
            // buffered for the idle submit. Every other
            // submit is a plain swallow (the turn loop
            // owns the keyboard).
            if let Some(refusal) = busy_refusal_for(&line) {
                model.info_notice(refusal);
            }
            model.apply(bang_busy_rejection());
        }
        // No-ops here: the turn loop only runs while
        // running (CycleMode is router-guarded to idle
        // presses, contract 182) and history recall is
        // an idle-only surface — this exec loop buffers
        // keystrokes instead (contract 141 review fix
        // shape).
        UiAction::CycleMode
        | UiAction::None
        | UiAction::HistoryPrevious
        | UiAction::HistoryNext
        // The bang (shell) face renders no IDE pill — its input band is the
        // command line only (REQ-SHADOW-049-PILL).
        | UiAction::DismissIdePill => {}
    }
    BangKeyOutcome::Continue
}

#[cfg(test)]
mod tests {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use super::{CompactSpinKey, compact_spin_key};
    use crate::editing::LineEdit;
    use crate::interactive::RouterState;
    use shadow_tui::render::Model;

    fn press(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn spin(
        event: &Event,
        router: &mut RouterState,
        prompt: &mut LineEdit,
        model: &mut Model,
    ) -> CompactSpinKey {
        compact_spin_key(event, router, prompt, model, true)
    }

    #[test]
    fn test_compact_spin_key_esc_cancels_the_round() {
        // 2026-11-02 operator field finding: the `/compact` spinner select
        // exposed no key arm at all, so Esc — the key the footer advertises
        // while a round runs — did nothing until the provider answered. The
        // decision reads the SAME router the idle and turn loops read, so a
        // running Esc means interrupt in every loop state.
        let mut router = RouterState::default();
        let mut prompt = LineEdit::new();
        let mut model = Model::new();
        assert_eq!(
            spin(&press(KeyCode::Esc), &mut router, &mut prompt, &mut model),
            CompactSpinKey::Cancel,
            "Esc ends the round"
        );
        // Ctrl-C is the same interrupt face in every running loop.
        assert_eq!(
            spin(
                &Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                &mut router,
                &mut prompt,
                &mut model
            ),
            CompactSpinKey::Cancel,
            "Ctrl-C ends the round too"
        );
    }

    #[test]
    fn test_compact_spin_key_keeps_typing_and_queuing() {
        // The new key arm must not swallow the editor: typing during a round
        // lands in the prompt (the bang-exec precedent, contract 141), and a
        // submitted line JOIN THE QUEUE instead of being routed inline — the
        // round owns `agent`, so the FIFO drain behind the round is the only
        // place the line can be routed.
        let mut router = RouterState::default();
        let mut prompt = LineEdit::new();
        let mut model = Model::new();
        assert_eq!(
            spin(
                &press(KeyCode::Char('h')),
                &mut router,
                &mut prompt,
                &mut model
            ),
            CompactSpinKey::Continue
        );
        assert_eq!(prompt.text(), "h", "characters still reach the editor");
        assert_eq!(
            model.prompt, "h",
            "the render copy is synced inside the loop: the round paints \
             its own frames instead of the idle per-frame sync"
        );
        assert_eq!(
            spin(&press(KeyCode::Enter), &mut router, &mut prompt, &mut model),
            CompactSpinKey::Continue,
            "Enter during the round is not a cancel"
        );
        assert_eq!(prompt.text(), "", "the submitted line leaves the editor");
        let queued = model.queued.pop_first().expect("the line queued");
        assert_eq!(queued.text, "h");
        assert!(
            model.queued.pop_first().is_none(),
            "exactly one line was queued"
        );
    }

    #[test]
    fn test_compact_spin_key_never_cancels_on_navigation_keys() {
        // Navigation and paging keys reach the round too (the router maps a
        // RUNNING Up/Down to the caret and Page keys to a scroll); what they
        // must never do is end the round. On the empty single-line buffer the
        // caret moves are no-ops, so the assertion is on the decision and on
        // the prompt staying untouched.
        let mut router = RouterState::default();
        let mut prompt = LineEdit::new();
        let mut model = Model::new();
        for code in [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Tab,
        ] {
            assert_eq!(
                spin(&press(code), &mut router, &mut prompt, &mut model),
                CompactSpinKey::Continue,
                "{code:?} never cancels the round"
            );
        }
        assert!(
            prompt.text().is_empty(),
            "no navigation key edits the prompt"
        );
        assert!(model.queued.pop_first().is_none(), "nothing is queued");
    }

    #[test]
    fn test_compact_spin_key_syncs_the_caret_for_caret_only_keys() {
        // A caret move changes no TEXT, so a sync gated on "did this key edit"
        // leaves the drawn cursor a column behind until the next character:
        // type `abc`, press Left, and the frame would still place the caret
        // after `c` while the next Backspace deletes `b`.
        let mut router = RouterState::default();
        let mut prompt = LineEdit::new();
        let mut model = Model::new();
        for code in [KeyCode::Char('a'), KeyCode::Char('b'), KeyCode::Char('c')] {
            assert_eq!(
                spin(&press(code), &mut router, &mut prompt, &mut model),
                CompactSpinKey::Continue
            );
        }
        assert_eq!(model.prompt_caret, 3, "premise: the caret sits at the tail");
        spin(&press(KeyCode::Left), &mut router, &mut prompt, &mut model);
        assert_eq!(
            model.prompt_caret, 2,
            "the render copy follows a caret-only key"
        );
        spin(&press(KeyCode::Home), &mut router, &mut prompt, &mut model);
        assert_eq!(model.prompt_caret, 0, "Home syncs the render caret too");
        assert_eq!(model.prompt, "abc", "the text never changed");
    }

    #[test]
    fn test_compact_spin_key_refuses_idle_only_commands_mid_round() {
        // Contract 223 F-12: the idle-only host modals must never pop open
        // from a drain. The mid-turn arm refuses them at enqueue time through
        // `busy_refusal_for`; this round is the same busy state, so a line
        // like `/compact select` typed during it must stay in the editor with
        // the refusal notice instead of being queued and then executed.
        let mut router = RouterState::default();
        let mut prompt = LineEdit::new();
        let mut model = Model::new();
        prompt.insert("/compact select");
        assert_eq!(
            spin(&press(KeyCode::Enter), &mut router, &mut prompt, &mut model),
            CompactSpinKey::Continue
        );
        assert!(
            model.queued.pop_first().is_none(),
            "the idle-only command is never queued"
        );
        assert_eq!(
            prompt.text(),
            "/compact select",
            "the text stays in the editor, where it is not lost"
        );
    }

    #[test]
    fn test_compact_spin_key_keeps_the_line_when_the_queue_does_not_drain() {
        // The direction round is a MODAL key handler: its `InputFlow::Consumed`
        // never reaches the 223 drain chain, so a queued line would strand
        // until the operator submitted something else. `queue_drains: false`
        // keeps the line in the editor and says why.
        let mut router = RouterState::default();
        let mut prompt = LineEdit::new();
        let mut model = Model::new();
        prompt.insert("run the tests");
        assert_eq!(
            compact_spin_key(
                &press(KeyCode::Enter),
                &mut router,
                &mut prompt,
                &mut model,
                false
            ),
            CompactSpinKey::Continue
        );
        assert!(
            model.queued.pop_first().is_none(),
            "a round that cannot drain never queues"
        );
        assert_eq!(
            prompt.text(),
            "run the tests",
            "the line stays in the editor instead of stranding"
        );
    }
}
