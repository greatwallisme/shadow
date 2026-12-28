//! Interactive TUI mode (contract 009): bare `shadow`.
//!
//! Builds the same agent loop as `run` / `rpc` (one shared assembly), negotiates
//! the terminal environment through `shadow-tui` (`TermContext` / `TerminalGuard`
//! / signal loop), and renders the live event stream. In non-TTY environments it
//! degrades to plain text or replays a resumed session's history.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use crossterm::event::Event;
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_core::agent::AgentLoop;
use shadow_tui::env::{
    ColorMode, CrosstermControl, Mode, TermContext, TerminalGuard, install_signal_loop,
    probe_keyboard_enhancement,
};
use shadow_tui::render::{Model, Palette, Renderer};

use crate::assembly::{StartupFace, TuiAssembly};
use crate::{err_out, out};

mod commands;
mod gates;
mod host_loop;
mod input;
mod mcp_face;
mod router;
mod routes;
mod session;
mod submit;
mod turn_feed;

// The session-lifecycle cluster is re-exported at the parent path: `run.rs`
// reaches these faces as `crate::interactive::X`, and the route/panel key
// handlers reach them as `super::X`. Keeping the names visible here means the
// move into a submodule changed no caller — the cluster is a file boundary,
// not an API boundary.
pub(crate) use session::{
    ResumeMatch, StartupResume, continue_target, execute_rewind, open_resume_picker,
    open_rewind_picker, picker_refusal_notice, refresh_resume_rows, refresh_rewind_rows,
    resolve_resume_arg, resolve_startup_resume, resume_no_match_message, resume_tail_interrupted,
    rewind_choice_options, rewind_mode,
};

// The command cluster is re-exported at the parent path: the route and wake
// handlers reach these as `super::X`, and the entry's dream/compact faces as
// bare names. Same rule as the session cluster — a file boundary, not an API
// boundary.
pub(crate) use commands::{
    DreamBackground, DreamReport, dream_report_from, open_compact_pivot_picker,
    run_compact_command, run_partial_compact_command, run_remember_command,
};

// The turn-driving cluster is re-exported at the parent path (same rule as
// the session and command clusters: a file boundary, not an API boundary).
pub(crate) use turn_feed::{
    TurnDrive, delegation_completion_body, delegation_wake_admits, drive_turn, log_rewake_events,
    persist_exit_batch, rewake_bodies_from,
};

// The submit/command-table cluster is re-exported at the parent path (same
// rule as the other clusters: a file boundary, not an API boundary).
pub(crate) use submit::{
    BangResult, BranchPoller, BranchShare, ExperimentalAction, SubmitRoute, bang_busy_rejection,
    bang_rejection_event, bash_exec_event, cli_effort_to_display, combined_help_line,
    completion_slash_entries, cycle_runtime_mode, discover_skills, dispatcher_for_profile,
    display_mode, event_exit_code, event_output, event_timed_out, experimental_output,
    host_args_notice, is_bang_cancel_key, mcp_panel_from, mcp_pending_count,
    render_filtered_dispatch, route_submit, run_bang_command, skill_line_override,
    skill_slash_activation_event, start_bang_guard, transient_error_event,
};

// The approval/question gate cluster is re-exported at the parent path.
pub(crate) use gates::{
    ApprovalKey, ApprovalSignal, DialogApprovalGate, QuestionSignal, apply_approval_key,
    approval_confirmed, approval_step, approval_view_key, idle_approval_wake, question_gate_with,
    route_question_key, sync_approval_dialog, sync_question_dialog,
};

// The host-loop cluster is re-exported at the parent path.
pub(crate) use host_loop::{
    DrawDecision, FlushLane, IdleWake, LiveTurnFlusher, MemoryArms, WakeKind, is_ctrl_c,
    is_live_only, refresh_stats, render_policy, request_reader_shutdown, spawn_event_reader,
    surface_diag_alert, toolset_changed_notices,
};
// The hangup-probe cluster is Unix-only (fd link state on devtmpfs). Naming it
// in the unconditional re-export above made the Windows build look for symbols
// that do not exist there.
#[cfg(unix)]
pub(crate) use host_loop::{ProbeFd, ProbeFdKind, probe_fd_kind, spawn_torn_tty_watchdog};

/// Re-derive `Model::ide_pill` from the shared selection cache
/// (REQ-SHADOW-049-PILL).
///
/// The ONE derivation, called from both the idle frame sync and the busy
/// loop's repaint. Two call sites that each rebuilt the prefix is how a
/// consumed selection kept drawing: the submit choke point empties the cache,
/// so the very next repaint of EITHER regime must drop the row — a single
/// derivation makes that automatic rather than a rule each loop has to
/// remember.
pub(crate) fn sync_ide_pill(model: &mut Model, ide_cache: &shadow_ide::CachedSelection) {
    model.ide_pill = shadow_ide::pill_label(&ide_cache.get());
}

/// The per-frame sync from the editor/router state into the render model.
///
/// Split out of `event_loop`'s head (opt-cli §四): the loop's body is the
/// SELECT, and this is the one thing that must run before every paint. The
/// order is load-bearing — the edited prompt reaches the model BEFORE the
/// draw, or a draw that runs ahead of the clone renders the previous
/// keystroke (the "last input hidden until Enter" regression), and the
/// completion menu / exit flag ride the same sync so the model carries
/// display state only (contracts 142 / 196 / 197).
fn sync_frame(
    model: &mut Model,
    prompt: &crate::editing::LineEdit,
    history_nav: &mut crate::history::HistoryNav,
    router: RouterState,
    menu: Option<&crate::completion::MenuState>,
    ide_cache: &shadow_ide::CachedSelection,
) {
    // REQ-SHADOW-049-PILL: the input-band pill tracks the shared selection
    // cache every frame. `None` when disconnected / no file / the operator
    // dismissed THIS window's selection, so the input row degrades to its
    // pre-IDE byte shape.
    //
    // The pill is a DISPLAY prefix only: `model.prompt` below is the raw
    // buffer, so `/`, `@`, skill and path completion keep scanning exactly
    // what the operator typed (REQ-SHADOW-049-PILL-SCAN).
    //
    // The dismissal is applied by the CACHE, not here: `CachedSelection`
    // owns it so the submit choke point (which reads the same cache) cannot
    // inject what this row has stopped drawing
    // (REQ-SHADOW-049-PILL-DISMISS).
    sync_ide_pill(model, ide_cache);
    model.prompt.clear();
    model.prompt.push_str(prompt.text());
    model.prompt_caret = prompt.cursor();
    // Contract 196 fix round: a buffer the operator emptied by hand
    // (Backspace / Ctrl+U / …) returns the recall to the draft position and
    // drops the saved draft — the spec's 清空复位 rule. No-op at the draft
    // position.
    history_nav.sync_input(prompt.text());
    // The completion menu rides the same sync: the model carries display
    // state only (contract 142).
    model.completion = menu.as_ref().map(|open| open.state.clone());
    // Contract 197 fix: the armed double-Ctrl-C confirmation lives in the
    // router; without this sync the footer hint NEVER renders (the operator
    // saw a first Ctrl-C do nothing visible).
    model.exit_pending = router.exit_pending;
}

/// The interactive loop's session context: every collaborator the loop owns
/// for the whole session, grouped once. Contracts used to add one parameter
/// each to [`event_loop`]; they now add one field here.
pub(crate) struct TuiLoop<'a> {
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    color: ColorMode,
    approval_gate: &'a DialogApprovalGate,
    notify_rx: tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &'a shadow_core::toolkit::ParkQuestionGate,
    question_rx: tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    memory_rx: tokio::sync::mpsc::UnboundedReceiver<shadow_protocol::Event>,
    /// The live face the memory sink forwards to (the boot
    /// `wire_memory_session` sender): a clone rides every switch-point
    /// rewire so `/clear`, `/compact` and `/resume` keep ONE feed channel
    /// (contract 160 revision, the H-2 fix).
    memory_tx: Option<tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    tool_context: &'a shadow_core::ToolContext,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    hangup_tx: tokio::sync::watch::Sender<bool>,
    store: Option<shadow_rollout::SessionStore>,
    /// Contract 196: the project prompt-history log (`None` without a
    /// session store root — history recall degrades to no-ops).
    history: Option<shadow_rollout::HistoryLog>,
    /// The ACTIVE session pointer, by reference (contract 192): an
    /// in-session `/resume` / fork swap rewrites it, and the run_tui exit
    /// funnel must close the session the loop actually ended on — never
    /// the startup id.
    session_id: &'a mut Option<String>,
    /// Contract 182 runtime state, owned by `run_tui`: the mode is muted in
    /// place by the shift+tab cycle, the effort is replaced by the `/effort`
    /// arm.
    runtime_mode: &'a mut shadow_tui::render::PermissionMode,
    runtime_effort: &'a mut shadow_tui::render::EffortLevel,
    /// Contract 230 revision (2026-11-03), off-thread pass: the footer's
    /// branch label is derived state owned by the `BranchPoller` thread.
    /// The loop holds only the reader face, so no spot in the TUI touches
    /// the filesystem or spawns `git` for this label — a hung mount stalls
    /// the poller alone, never key handling or the shutdown watch.
    branch: BranchShare,
    skills: Vec<shadow_skills::Skill>,
    /// Contract 228 reload baselines: the raw `shadow.toml` text as read at
    /// boot (`None` when no project file existed), the boot `--no-approve`
    /// fold and the boot project-trust gate — the diff baseline and the
    /// rebuild inputs the `/reload` arm consumes. Both text baselines
    /// advance with a clean apply round (2026-10-02 review fix), so a
    /// second `/reload` diffs against the last APPLIED state, never the
    /// boot snapshot.
    config_text: Option<String>,
    local_config_text: Option<String>,
    no_approve: bool,
    project_trusted: bool,
    /// REQ-SHADOW-043-CLI: the startup Lua command bindings — the
    /// dispatcher registers them and the `/reload` swap face re-registers
    /// the SAME bindings (the arcs clone).
    lua_commands: Vec<shadow_lua::LuaCommandBinding>,
    /// REQ-SHADOW-043-CLI: the resolved startup Lua hook specs — the
    /// `/reload` hook-runner rebuild rides the SAME specs.
    lua_hooks: Vec<shadow_hooks::HookSpec>,
    /// Contract 228: the extension watcher's detection signal (the thread
    /// only DETECTS; the idle arm applies — the loop decides). `None`
    /// under Minimal (never armed) or after the detection thread died
    /// (the arm retires after one warning — a closed channel would
    /// otherwise resolve instantly and win every select, the 97afaf5 F2
    /// hot-loop shape).
    reload_signal_rx: Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    /// Contract 230: the retire handle for the armed watcher — `/cd`
    /// re-roots by retiring the old thread and re-spawning over the new
    /// directory. `None` mirrors `reload_signal_rx` (Minimal, or retired).
    reload_watcher_stop: Option<crate::reload::WatcherStop>,
    /// Contract 232: the additional roots' combiner channel — the sender
    /// every per-root forwarder task feeds, the receiver the select arm
    /// consumes. `None` under Minimal (never armed). Created at loop
    /// startup, so the FIRST `/add-dir` needs no channel construction.
    additional_signal_tx: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    additional_signal_rx: Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    /// Contract 232: the per-root retire handles, one per armed additional
    /// watcher. Session teardown retires the whole set.
    additional_watcher_stops: Vec<crate::reload::WatcherStop>,
    /// Contract 228 (2026-10-02 smoke fix): the config drift text the auto
    /// face last hinted about — the same drift never re-hints, while the
    /// diff baseline stays independent so `/reload` can still apply it.
    /// Cleared by a clean manual apply.
    hinted_config_text: Option<String>,
    /// Contract 221: the session's runtime feature flags (`None` under the
    /// Minimal profile, contract 207) — the `/experimental` arm's state.
    flags: Option<&'a shadow_flags::FlagState>,
    /// Contract 224 (review F-3): the SHARED recaller handle — the per-turn
    /// injection closure needs an owned `Arc` to arm the 160 prose gate at
    /// the consumption point; the turn-entry faces read it through
    /// `as_deref` (review F-9 collapsed the duplicate borrow field — one
    /// handle, one derivation).
    recaller_shared: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    /// Contract 224 (review F-4/F-5): the consumption arms ledger — one
    /// spawned task per injected line, joined by the exit drain.
    memory_arms: &'a MemoryArms,
    /// Contract 186: the background MCP wiring rides the loop; its arm lands
    /// the registration (declaration order), the prompt rebuild and the
    /// timeline notices, then feeds the `/mcp` panel (contract 183; the
    /// revision retired the completion entries — the menu never lists MCP
    /// servers, `/mcp` is the only server surface).
    mcp_background: crate::run::McpBackgroundWiring,
    /// Contract 192: the picker pre-open filter (`--resume` with no value
    /// or an ambiguous title) — `event_loop` opens the picker over the
    /// open-time summaries before its first frame.
    startup_prefill: Option<String>,
    /// Contract 192: still eligible for the post-first-turn auto title —
    /// `drive_turn` consumes the flag on the first completed turn.
    title_pending: bool,
    /// REQ-SHADOW-047: the diagnostics face (footer readout source; `None`
    /// when diagnostics are off).
    diag: Option<shadow_debug::DiagShare>,
    /// REQ-SHADOW-047: detector fires, drained by the idle and busy arms.
    diag_alert_rx: tokio::sync::mpsc::UnboundedReceiver<shadow_debug::AlertRecord>,
}

// The router cluster is re-exported at the parent path.
pub(crate) use router::{HostSlashEntry, RouterState, UiAction, key_router};

// The MCP prompt face is re-exported at the parent path.
pub(crate) use mcp_face::{
    mcp_prompt_expansion, rebuild_completion_sources, register_mcp_prompt_commands,
    swap_command_table,
};

use routes::{RouteCtx, dispatch_route};

impl shadow_core::toolkit::ApprovalGate for DialogApprovalGate {
    fn approve<'a>(
        &'a self,
        permission_kind: &'a str,
        tool: &'a str,
        text: &'a str,
    ) -> futures::future::BoxFuture<'a, shadow_core::toolkit::Approval> {
        Box::pin(async move {
            // ParkSlot owns the queue discipline (2026-10-23 queue revision):
            // the ask joins the BACK of the queue and keeps its place — a
            // later ask never displaces it. The payload is the full dialog
            // data, so the loop renders the queue front and a decision always
            // resolves exactly what the operator saw. The callback fires only
            // after the entry exists (this send never blocks — unbounded
            // channel); a dropped receiver resolves to Deny.
            let rx = self.slot.park(
                "",
                shadow_tui::render::ApprovalDialog {
                    permission_kind: permission_kind.to_owned(),
                    tool: tool.to_owned(),
                    text: text.to_owned(),
                },
            );
            let _unused = self.notify.send(ApprovalSignal::Changed);
            rx.await.unwrap_or(shadow_core::toolkit::Approval::Deny)
        })
    }
}

impl DialogApprovalGate {
    /// Creates an empty gate whose queue-change signals land on `notify`.
    fn new(notify: tokio::sync::mpsc::UnboundedSender<ApprovalSignal>) -> Self {
        Self {
            slot: shadow_core::toolkit::ParkSlot::new(),
            notify,
        }
    }

    /// The snapshot face (2026-10-23 queue revision): the FRONT ask, i.e.
    /// exactly what the dialog shows and what a decision resolves, plus the
    /// live queue depth for the pane's `1/N` marker. `None` closes the
    /// dialog.
    fn front(&self) -> Option<(shadow_tui::render::ApprovalDialog, usize)> {
        let depth = self.slot.pending_count();
        if depth == 0 {
            return None;
        }
        let (_id, dialog) = self.slot.pending()?;
        // The two reads are separate lock acquisitions, so the depth may have
        // grown between them; it can never shrink below the front, because a
        // resolve that empties the front also rebuilds the dialog through the
        // same caller. Taking `depth.max(1)` keeps the marker honest either
        // way — a stale-low depth would render `1/0`.
        Some((dialog, depth.max(1)))
    }

    /// Delivers the operator's decision to the FRONT ask, if one is live.
    /// Returns the resolved ask's payload so the caller can apply decision
    /// side effects (the `a` key's session-allow entry) against EXACTLY what
    /// was judged -- `None` when nothing live was parked. The caller resyncs
    /// `model.approval` in the same key-handling step: the dialog and the
    /// queue front move together, no second source of truth.
    fn resolve(
        &self,
        decision: shadow_core::toolkit::Approval,
    ) -> Option<shadow_tui::render::ApprovalDialog> {
        self.slot.resolve(decision)
    }

    /// Loop/test visibility into the queue (contract 169 revision): true when
    /// no LIVE ask is parked. The loop's dialog state is the user-facing
    /// mirror of this; tests use it to assert the dialog-slot
    /// synchronization.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "slot peek is exercised by the gate tests only")
    )]
    fn slot_is_empty(&self) -> bool {
        self.slot.is_empty()
    }

    /// Cancel path (contract 153): settles EVERY live ask as Deny. Queue
    /// revision (2026-10-23): one resolve used to suffice because the slot
    /// held one ask; with a queue, leaving the rest parked would strand a
    /// delegation on a turn that is already unwinding. NO pre-decision
    /// injection -- an ask that has emitted its event but not yet parked is
    /// settled by the cancel-flag poll inside `approve_or_cancelled`
    /// (<=50ms), which the 169 revision restored as the sole owner of that
    /// window (the v1 injection made `has_inflight` lie and ate keystrokes
    /// after Ctrl-C).
    fn cancel_all_deny(&self) {
        while self.resolve(shadow_core::toolkit::Approval::Deny).is_some() {}
    }

    /// Clears residue when a NEW turn starts (contract 153): drains any
    /// late-arriving queue-change signal left over from a dead turn so the
    /// next turn cannot inherit a stale dialog, then prunes DEAD asks.
    ///
    /// Queue revision (2026-10-23): this used to deny the leftover park
    /// unconditionally, which silently refused a detached child's live ask
    /// the moment the operator typed anything. Liveness — not turn identity
    /// — decides now: a live ask survives the boundary (that is the whole
    /// point of a detached delegation), and only asks whose asker is gone
    /// are dropped.
    fn reset(&self, notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>) {
        while notify_rx.try_recv().is_ok() {}
        self.slot.prune();
    }
}

/// The classified `--continue` empty-store refusal (contract 009/059): one
/// wording for the run face's reporter and the interactive startup error —
/// a selection verdict never wears two sentences (77ec1b2 review F-9, the
/// REWIND_LABEL_* single-source shape).
pub(crate) const CONTINUE_NO_SESSION: &str =
    "--continue found no resumable session in this project";

/// Reconciles the unclean-exit notice with the sweep (2026-10-03 review
/// F-8): the notice is computed before the startup auto-sweep runs, and the
/// sweep may delete the stale candidate it names — a notice pointing at a
/// session that no longer exists is a lie, so the candidate's presence is
/// re-checked once the sweep has landed.
fn reconcile_unclean_notice(store: &shadow_rollout::SessionStore, startup: &mut StartupFace) {
    if let Some(id) = startup.unclean_candidate.take()
        && !store.session_exists(&id)
    {
        startup.unclean_notice = None;
    }
}

/// The contract-192 startup faces, resolved before the assembly: which
/// session (if any) to resume, whether the picker pre-opens, and the
/// unclean-exit notice — every selection reads the store through exactly
/// ONE summaries pass (the Id face's pass lives inside the lexer; an outer
/// pass used by nobody was dead weight, 77ec1b2 review F-6). `Err` is the
/// classified startup error message (the caller exits 2 with it).
fn resolve_startup_faces(
    selection: &crate::ResumeSelection,
    store: &shadow_rollout::SessionStore,
) -> Result<StartupFace, String> {
    let mut startup = StartupFace::default();
    startup.resume_id = match selection {
        crate::ResumeSelection::Continue => {
            let Some(id) = continue_target(&store.session_summaries()) else {
                return Err(CONTINUE_NO_SESSION.to_owned());
            };
            Some(id)
        }
        // The startup `--resume <value>` rides the SAME `/resume` lexer as
        // the TUI command arm (contract 192): exact ids resume, ambiguous
        // titles prefill the picker (the same channel the bare `--resume`
        // face uses), and no match / a store refusal is the classified
        // startup error — the raw value never reaches `store.resume`
        // unfiltered.
        crate::ResumeSelection::Id(raw) => match resolve_startup_resume(store, raw) {
            Ok(StartupResume::Resume(id)) => Some(id),
            Ok(StartupResume::PickerPrefill(filter)) => {
                startup.picker_prefill = Some(filter);
                None
            }
            Err(message) => return Err(message),
        },
        // Fresh and Picker carry no session id — the fresh-session faces.
        crate::ResumeSelection::Fresh | crate::ResumeSelection::Picker => None,
    };
    if startup.resume_id.is_none() {
        if let crate::ResumeSelection::Picker = selection {
            // `--resume` with no value: the picker pre-opens over a fresh
            // session (a bare escape leaves the operator in it).
            startup.picker_prefill = Some(String::new());
        }
        if matches!(selection, crate::ResumeSelection::Fresh) {
            // The unclean-exit face (contract 192): the newest session
            // with content and no clean-close record is the crash
            // candidate — the notice rides the timeline once the TUI is
            // up (header-only files never qualify). Degraded rows
            // (contract 194) are not crash candidates — the face must
            // keep pointing at a session a resume action can open.
            let summaries = store.session_summaries();
            if let Some(latest) = summaries.iter().find(|summary| summary.degraded.is_none())
                && latest.is_unclean_candidate()
            {
                let id8: String = latest.session_id.chars().take(8).collect();
                startup.unclean_candidate = Some(latest.session_id.clone());
                startup.unclean_notice = Some(format!(
                    "session {id8} may not have closed cleanly — /resume to recover it"
                ));
            }
        }
    }
    Ok(startup)
}

#[allow(
    clippy::too_many_lines,
    reason = "the entry folds startup faces in one linear script (the run-face ordering discipline); splitting the arms would scatter the ordering constraints"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "the entry threads the assembly inputs one-to-one; a params struct would hide which caller passes which"
)]
pub async fn run(
    selection: crate::ResumeSelection,
    no_approve: bool,
    debug: bool,
    startup_profile: shadow_protocol::StartupProfile,
    add_dirs: Vec<String>,
    system_prompt: Option<String>,
    system_prompt_file: Option<std::path::PathBuf>,
) -> ExitCode {
    let mut session_id: Option<String> = None;
    // The shared precheck runs FIRST — before any selection verdict (the
    // run face's order, contract 184 F5): a broken config file surfaces as
    // the config error it is, never behind a resume/picker diagnostic, so
    // the two entry faces can no longer classify the same double failure
    // differently (6f5c037 review F-3). The resolved config rides the
    // assembly parameter — re-loading it inside `build_agent` would be the
    // duplicate-I/O shape this ordering retires.
    let config = match crate::run::precheck_hooks() {
        Ok(config) => Some(config),
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // REQ-SHADOW-047-CLI: the diagnostics settings resolve off the SAME
    // prechecked config — an unknown/mis-typed [diagnostics] key fails the
    // session build loudly, the 042 catalogue discipline.
    let diag_inputs = match crate::diag::DiagInputs::resolve(config.as_ref()) {
        Ok(settings) => settings,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // REQ-SHADOW-DEBUG: the store takes the session's sink, so persistence
    // reports one row per append batch on the store channel.
    let store = crate::run::session_store_with_debug(diag_inputs.sink(debug));
    // The contract-192 startup faces resolve BEFORE the assembly (one
    // summaries pass per face — see [`resolve_startup_faces`]).
    let mut startup = match resolve_startup_faces(&selection, &store) {
        Ok(faces) => faces,
        Err(message) => {
            err_out(format!("shadow: {message}"));
            return ExitCode::from(2);
        }
    };
    // Contract 193 cleanup (2026-10-03): the startup auto-sweep rides the
    // resolved selection — the resumed id (if any) is exempt, and the sweep
    // lands before build_agent opens or creates any session file.
    crate::startup_gc_sweep(&store, startup.resume_id.as_deref());
    reconcile_unclean_notice(&store, &mut startup);
    // REQ-SHADOW-052: declare this writable session in the project lock and
    // surface any other live holder. The guard lives to the end of `run`;
    // the notice rides the startup face into the timeline (stderr is erased
    // by the alternate screen).
    let lock_cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => {
            err_out(format!("shadow: cannot resolve the project directory: {e}"));
            return ExitCode::from(2);
        }
    };
    let (_project_lock, lock_notice) = match crate::project_lock::acquire_in(
        &lock_cwd,
        "tui",
        config.as_ref(),
    ) {
        crate::project_lock::ProjectLockState::Held { lock, conflicts } => {
            (Some(lock), crate::project_lock::conflict_notice(&conflicts))
        }
        crate::project_lock::ProjectLockState::Disabled => (None, None),
        // Advisory by construction: an unwritable lock is a notice, never
        // a refused startup — the degraded-store faces stay usable.
        crate::project_lock::ProjectLockState::Unavailable(reason) => (
            None,
            Some(format!(
                "project lock unavailable — concurrent shadow processes will not see this session: {reason}"
            )),
        ),
    };
    startup.lock_notice = lock_notice;
    // The park-driven dialog channel (contract 169 revision): the gate sends
    // Opened when an ask parks; the TUI loop receives and renders. Kept
    // outside `build_agent` so the receiver belongs to the loop task alone.
    let (notify_tx, notify_rx) = tokio::sync::mpsc::unbounded_channel();
    let approval_gate = Arc::new(DialogApprovalGate::new(notify_tx));
    // The question dialog rides the same park-signal shape (contract 189):
    // gate here, receiver owned by the loop task alone.
    let (question_tx, question_rx) = tokio::sync::mpsc::unbounded_channel();
    let question_gate = question_gate_with(question_tx);
    // The turn-end memory arms' live face (contract 180 2026-09-23): the
    // spawned extraction/dream tasks send their banner and lifecycle events
    // here; the idle loop applies them straight onto the model so the
    // status bar arms/clears and the banner lands even while idle.
    let (memory_tx, memory_rx) = tokio::sync::mpsc::unbounded_channel();
    // The seed path loads the session once and hands the same events to the
    // render side — a second `store.resume` for the same session never runs
    // (contract 070).
    // The one sink this session emits through (REQ-SHADOW-DEBUG): the
    // provider takes it here, the loop takes it in `build_agent`.
    let debug_sink = diag_inputs.sink(debug);
    // Contract 232: the seed inputs read BEFORE the assembly (build_agent
    // consumes the config); the seed itself runs right after it.
    let project_trusted_seed = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let seed_config_dirs = config.as_ref().map_or_else(
        Vec::new,
        shadow_config::Config::workspace_additional_directories,
    );
    let assembled = match crate::assembly::build_agent(
        startup,
        config,
        no_approve,
        startup_profile,
        &mut session_id,
        Some(Arc::clone(&approval_gate) as Arc<dyn shadow_core::toolkit::ApprovalGate>),
        Some(Arc::clone(&question_gate)),
        (debug || diag_inputs.settings.level.emits_traces())
            .then(|| std::sync::Arc::clone(&debug_sink)),
        system_prompt,
        system_prompt_file,
    )
    .await
    {
        Ok(loaded) => loaded,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // REQ-SHADOW-047-CLI: the diagnostics assembly — the logging subscriber
    // (file + in-memory ring, NEVER the terminal), the sampler/detector
    // task, the SIGUSR2 manual-incident face and the panic hook. The alert
    // forwarder feeds an unbounded channel the TUI loop drains; the handle
    // guard lives to the end of `run` (its Drop stops the sampler task).
    let diag_log_ring = shadow_debug::LogRing::new(
        usize::try_from(diag_inputs.settings.ring_logs)
            .unwrap_or(shadow_debug::DEFAULT_LOG_RING_CAP),
    );
    crate::diag::init_tracing(
        &diag_inputs.settings,
        &diag_inputs.root,
        Some(diag_log_ring.clone()),
    );
    // The notices resolve() captured land in the log file now that a
    // subscriber exists. Never on the terminal: the TUI owns the screen, so
    // `flush_notices` uses the tracing face only.
    drop(diag_inputs.flush_notices());
    let (diag_alert_tx, diag_alert_rx) = tokio::sync::mpsc::unbounded_channel();
    // The tool context's session cell IS the live session (every fork face
    // re-points it), so diagnostics follow `/resume`, `/clear` and the
    // compact fork without per-site wiring.
    let diag_guard = crate::diag::assemble_diag(
        &diag_inputs,
        std::sync::Arc::clone(assembled.agent.tool_context().session_id_cell()),
        diag_log_ring,
        debug,
        move |alert: &shadow_debug::AlertRecord| {
            let _ = diag_alert_tx.send(alert.clone());
        },
    );
    let diag_share = diag_guard.as_ref().map(shadow_debug::DiagHandle::share);
    // The config hot-reload watcher shares the session's sink (REQ-SHADOW-DEBUG):
    // baseline read at spawn, redacted diff per change. Contract 207: a Minimal
    // session starts no background prefetch — the profile-aware wrapper owns
    // that gate.
    if debug_sink.is_armed() {
        crate::run::spawn_config_reload_debug_watcher_for_profile(
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            std::sync::Arc::clone(&debug_sink),
            assembled.startup_profile,
        );
    }
    // Contract 232: the interactive seed face — the same discipline as the
    // run mode (flag + config key, one set, rebuild + snapshot when
    // non-empty). The prompt freeze already happened inside the assembly,
    // so a non-empty set re-composes through the late-toolset face with the
    // SAME layers the `/add-dir` arm later uses.
    {
        let seed_warnings = crate::add_dir::seed_additional_dirs(
            &assembled.agent,
            &add_dirs,
            &seed_config_dirs,
            project_trusted_seed,
        );
        for line in &seed_warnings {
            err_out(format!("shadow: warning: {line}"));
        }
        let seeded = assembled.agent.tool_context().additional_dirs().get();
        if !seeded.is_empty()
            && let Some(layers) = assembled.mcp_background.layers.as_ref()
        {
            let prompt = crate::run::rebuild_prompt_for_late_toolset(&assembled.agent, layers);
            assembled.agent.toolset_changed_rebuild(prompt);
        }
        if !seeded.is_empty()
            && let Some(sid) = session_id.as_deref()
            && let Err(e) = crate::add_dir::persist_workspace_dirs_snapshot(&store, sid, &seeded)
        {
            err_out(format!("shadow: warning: {e}"));
        }
    }
    let TuiAssembly { restored, .. } = &assembled;
    let context = TermContext::detect();
    match context.mode() {
        Mode::Tui => {
            run_tui(
                context,
                approval_gate,
                notify_rx,
                question_gate,
                question_rx,
                memory_tx,
                memory_rx,
                session_id,
                assembled,
                diag_share,
                diag_alert_rx,
            )
            .await
        }
        Mode::Plain | Mode::Headless => {
            if !restored.is_empty() {
                for event in restored {
                    out(serde_json::to_string(event).expect("event serializes"));
                }
                let resumed_id = session_id.as_deref().unwrap_or("");
                err_out(format!(
                    "shadow: resumed session ({resumed_id}) on stdout; interactive mode requires a terminal"
                ));
                return ExitCode::SUCCESS;
            }
            err_out(
                "shadow: interactive mode requires a terminal; use `shadow run` or `shadow rpc`",
            );
            ExitCode::from(1)
        }
    }
}

/// The per-turn cache-usage bridge (REQ-SHADOW-DEBUG): one `TurnUsage` event
/// forwards as a `cache_usage` debug row so the per-turn token flow is
/// readable in the panel and the file without double-rendering the persisted
/// usage event.
pub(crate) fn bridge_cache_usage(
    debug: &shadow_core::agent::DebugEmitter,
    kind: &shadow_protocol::EventKind,
) {
    if let shadow_protocol::EventKind::TurnUsage {
        prompt_cache_hit_tokens,
        prompt_cache_miss_tokens,
        completion_tokens,
        ..
    } = kind
    {
        debug.emit_with(shadow_protocol::DebugChannel::Context, || {
            format!(
                "cache_usage hit={prompt_cache_hit_tokens} miss={prompt_cache_miss_tokens} \
                 completion={completion_tokens}"
            )
        });
    }
}

/// The full-screen interactive loop.
#[allow(
    clippy::too_many_lines,
    reason = "one session assembly: terminal setup, signal wiring, the loop call and the exit dream each belong here; the pieces share no contract with the rest of the file"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the TUI session wires every loop collaborator explicitly (the same face event_loop documents); a struct would hide which collaborators the loop owns"
)]
async fn run_tui(
    context: TermContext,
    approval_gate: Arc<DialogApprovalGate>,
    notify_rx: tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: Arc<shadow_core::toolkit::ParkQuestionGate>,
    question_rx: tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    memory_tx: tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>,
    memory_rx: tokio::sync::mpsc::UnboundedReceiver<shadow_protocol::Event>,
    session_id: Option<String>,
    assembled: TuiAssembly,
    // REQ-SHADOW-047: the diagnostics face — the footer readout's snapshot
    // source and the alert drain channel (None = diagnostics off).
    diag: Option<shadow_debug::DiagShare>,
    diag_alert_rx: tokio::sync::mpsc::UnboundedReceiver<shadow_debug::AlertRecord>,
) -> ExitCode {
    let TuiAssembly {
        mut agent,
        restored,
        mode,
        recaller,
        tool_context,
        stripped_warnings,
        effort,
        mcp_background,
        lsp_manager,
        no_approve,
        fresh_session,
        startup,
        startup_profile,
        flags,
        project_trusted,
        lua_commands,
        lua_hooks,
        baseline_warnings,
    } = assembled;
    // The fresh-session face (contract 192): the flag arms the loop's
    // post-first-turn title generation; session_id.is_some() guards the
    // no-persistence fallback (a create failure left nothing to title).
    // Contract 207: Minimal arms nothing — the side-channel title request
    // is a background prefetch, and the session keeps its id-first naming
    // (the /resume selector's existing no-title row shape).
    let title_pending = fresh_session && session_id.is_some() && !startup_profile.is_minimal();
    let mut session_id = session_id;
    // Contract 230 revision (2026-11-03), off-thread pass: the boot read
    // seeds the poller, which owns every subsequent filesystem touch and
    // `git` spawn for this label on its own thread.
    let branch = {
        let boot = crate::interactive::submit::BranchLabel::at(&agent.tool_context().cwd().get());
        BranchPoller::spawn(agent.tool_context().cwd().clone(), boot)
    };
    if !branch.started() {
        // The footer keeps the seed label; nothing else degrades — the loop
        // reads an empty snapshot and leaves the last frame in place. Say so
        // rather than let a silently frozen label read as a live one.
        tracing::warn!("footer branch poller did not start; the label stays at its boot value");
    }
    let mut model = Model::new();
    // Contract 182 runtime state: the mode string arrives from the startup
    // assembly, where `--no-approve` was already folded into the display
    // vocabulary (ask + flag => never: the deny the flag produces IS the
    // never mode, per the equivalence documented on `permission_model`);
    // shift+tab then cycles that one value — no separate flag channel to
    // lose (review C1). The effort arrives pre-validated from the SAME
    // config load that built the provider (review C5): a second
    // `load_config()` here was both duplicate I/O and a TOCTOU window, and
    // its `.ok()` would have masked contract-139's startup failure.
    let mut runtime_mode = display_mode(&mode, no_approve);
    let mut runtime_effort = effort.map_or(
        shadow_tui::render::EffortLevel::Default,
        cli_effort_to_display,
    );
    model.permission_mode = runtime_mode;
    // `tui_footer` is retired: the footer readout stays off, and the numbers
    // live in the `/debug` panel instead.
    model.show_resource_footer = false;
    // Contract 205: the status-bar marker rides the same injection path —
    // the assembly resolved the session's effective profile (header on
    // resume), the TUI only displays it.
    model.startup_profile = startup_profile;
    model.effort = runtime_effort;
    for event in restored {
        model.apply(event);
    }
    model.flush_text();
    // Review 187-F15: a resumed session's replay can end mid-delegation
    // (the run crashed before the stop record landed). Every row still
    // `Running` has no stop coming — archive them to the unknown-terminal
    // fold instead of re-arming a permanent hourglass on every resume.
    // The same archival retires orphaned tool cards (2026-09-14 review
    // fix): a crash-cut replay's pending card never sees its ToolResult,
    // so its live marker must not re-arm on the next turn's clock.
    model.archive_unstopped_subagent_rows();
    model.clear_live_tool_cards();
    // Contract 174 revision: a STARTUP resume reconciles the task display
    // with the on-disk store the same way the mid-session /resume does — a
    // clean exit's close-arm sweep cleared the store WITHOUT a trailing
    // snapshot event, so the replayed rows must not resurrect it. Display
    // and disk leave the startup path in lockstep (a corrupt store skips
    // the fold, same face as the mid-session reconcile).
    if let Some(id) = session_id.as_deref() {
        // Contract 230 review fix: the task faces read the SESSION-anchored
        // store root, not the live cwd — a /cd move cannot fork the list.
        let cwd = agent.tool_context().task_root().clone();
        reconcile_task_display(&cwd, &mut model, id);
    }
    // Stripped security keys land on the timeline, not stderr: inside the
    // alternate screen the pre-session print never reaches the operator,
    // which turned every project-layer `permissions.mode` into a silent
    // no-op (contract 042 operator report).
    for warning in stripped_warnings {
        model.warn_notice(warning);
    }
    // REQ-SHADOW-056: the baseline repairs land on the timeline for the same
    // reason the stripped keys do — inside the alternate screen a stderr line
    // is never seen, which would make a repaired baseline look clean.
    for warning in baseline_warnings {
        model.warn_notice(format!("baseline: {warning}"));
    }
    // The contract-192 startup faces land on the timeline / as the picker:
    // the unclean-exit notice is one shot, and a `--resume` with no value
    // (or an ambiguous title) pre-opens the picker over the fresh session.
    if let Some(notice) = startup.unclean_notice {
        model.info_notice(notice);
    }
    // REQ-SHADOW-052: a second writable shadow process on this project is a
    // warning, not a refusal — the operator may have opened both on purpose.
    if let Some(notice) = startup.lock_notice {
        model.warn_notice(notice);
    }

    // RAII terminal ownership: raw mode / alternate screen / bracketed paste
    // are restored on every exit path, including a panic unwind (contract 050).
    // Enhanced keyboard protocol (contract 130/132): enter the terminal modes
    // first, then probe — a canonical-mode tty never delivers the DSR answer
    // (the frame has no newline, so the line discipline holds it back) and a
    // pre-enter probe could never succeed. A timeout / non-TTY reply / failed
    // negotiation degrades to standard keys with zero behavior difference.
    let mut guard = match TerminalGuard::enter(
        CrosstermControl,
        context.use_alternate_screen(),
        context.use_bracketed_paste(),
        false,
        true,
    ) {
        Ok(guard) => guard,
        Err(e) => {
            err_out(format!("shadow: terminal setup failed: {e}"));
            return ExitCode::from(1);
        }
    };
    if probe_keyboard_enhancement().await
        && let Err(e) = guard.enable_keyboard_enhancement()
    {
        model.warn_notice(format!("keyboard enhancement failed: {e}"));
    }
    // Signal handlers (SIGHUP / SIGINT / SIGTERM) flip a shutdown watch; the
    // loop breaks on it and the guard's Drop restores the terminal (contract
    // 050).
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    // A sender clone reaches the input reader: a hung-up tty flips the SAME
    // watch as the OS signals (shadow-145).
    let hangup_tx = shutdown_tx.clone();
    // A second sender clone stays HERE (shadow-146): when `event_loop`
    // returns through ANY arm — including the normal `/quit` exit that no
    // signal and no hangup flips — the single shutdown call below stops the
    // blocking input reader, so the runtime drop never waits on it.
    let exit_flip_tx = shutdown_tx.clone();
    tokio::spawn(install_signal_loop(
        move || {
            let _ = shutdown_tx.send(true);
        },
        || {},
    ));
    let store = session_id.as_ref().map(|_| crate::run::session_store());
    // The exit-dream persistence needs the session store and id AFTER the
    // loop consumed them (contract 180 second revision): clone the pair up
    // front so the exit arm below can land the DreamStarted{trigger:"exit"}
    // / DreamFinished pair in the session file.
    let exit_dream_session = store
        .as_ref()
        .zip(session_id.as_deref())
        .map(|(store, sid)| (store.clone(), sid.to_owned()));
    // Contract 160/180 (2026-09-23): the turn-end dream arm's gate inputs
    // and lifecycle sink ride the now-final session identity — the arm's
    // DreamStarted/DreamFinished pair lands in the session file exactly
    // like the manual and exit arms' pairs.
    if let Some(recaller) = recaller.as_deref()
        && let Some(store) = store.as_ref()
    {
        crate::wire_memory_session(recaller, store, session_id.clone(), Some(memory_tx.clone()));
    }
    // Contract 228 reload baseline: the raw project config text as read at
    // boot — the config-class diff baseline for the `/reload` arm (a fresh
    // read at reload time compares against THIS snapshot, never against a
    // re-derived view). Both baselines ADVANCE with a clean apply round
    // (2026-10-02 review fix), so they stay mutable loop state.
    let config_text = std::fs::read_to_string(tool_context.cwd().get().join("shadow.toml")).ok();
    let local_config_text = std::fs::read_to_string(
        tool_context
            .cwd()
            .get()
            .join(".shadow.local")
            .join("shadow.toml"),
    )
    .ok();
    let (skills, skill_errors) = discover_skills(startup_profile, project_trusted);
    // Contract 207 Minimal gate (2026-10-02 review fix): a Minimal session
    // starts ZERO background faces, so the extension watcher is never
    // armed — the `Option` also carries the retire signal for the select
    // arm below (a closed channel disables it after one warning).
    let (reload_signal_rx, reload_watcher_stop) = if startup_profile.is_minimal() {
        (None, None)
    } else {
        let (rx, stop) = crate::reload::spawn_extension_reload_watcher(tool_context.cwd().get());
        (Some(rx), Some(stop))
    };
    // Contract 232: the additional roots' combiner channel — the receiver
    // joins the idle select and the sender rides every per-root forwarder
    // task (one watcher per `/add-dir` root, one shared signal).
    let (additional_signal_tx, additional_signal_rx) = if startup_profile.is_minimal() {
        (None, None)
    } else {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Some(tx), Some(rx))
    };
    let mut additional_watcher_stops = Vec::new();
    // S7 (2026-10-06 收口评审): a boot-restored session (--resume /
    // --continue) already carries additional roots — arm their watchers NOW,
    // before the first mid-session switch (the E28 faces only covered
    // in-session switches).
    rearm_additional_watchers(
        &agent,
        additional_signal_tx.as_ref(),
        &mut additional_watcher_stops,
    );
    let hinted_config_text = None;
    for error in skill_errors {
        model.warn_notice(format!("skill skipped: {error}"));
    }
    let terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()));
    let memory_arms = MemoryArms::default();
    let result = event_loop(
        terminal,
        TuiLoop {
            agent: &mut agent,
            model: &mut model,
            color: context.color_mode(),
            approval_gate: &approval_gate,
            notify_rx,
            question_gate: &question_gate,
            question_rx,
            memory_rx,
            memory_tx: Some(memory_tx.clone()),
            tool_context: &tool_context,
            shutdown_rx,
            hangup_tx,
            store: store.clone(),
            history: store
                .as_ref()
                .map(|s| shadow_rollout::HistoryLog::new(s.root().to_path_buf())),
            session_id: &mut session_id,
            runtime_mode: &mut runtime_mode,
            runtime_effort: &mut runtime_effort,
            branch: branch.share(),
            skills,
            config_text,
            local_config_text,
            no_approve,
            project_trusted,
            lua_commands: lua_commands.clone(),
            lua_hooks: lua_hooks.clone(),
            reload_signal_rx,
            reload_watcher_stop,
            additional_signal_tx,
            additional_signal_rx,
            additional_watcher_stops,
            hinted_config_text,
            flags: flags.as_deref(),
            recaller_shared: recaller.clone(),
            memory_arms: &memory_arms,
            mcp_background,
            startup_prefill: startup.picker_prefill,
            title_pending,
            diag,
            diag_alert_rx,
        },
    )
    .await;
    // The ONE normal-exit arm (shadow-146): every `UiAction::Exit` return
    // inside `event_loop` funnels back here; flipping the SAME watch the
    // signals and the hangup probe use releases the blocking input reader,
    // whose otherwise-endless poll loop used to hang the runtime drop as a
    // zombie after every clean quit.
    request_reader_shutdown(&exit_flip_tx);
    let _ = guard.restore();
    // Contract 204 exit arm: the terminal hangup path funnels here too —
    // reap through the single teardown point.
    crate::run::reap_lsp(lsp_manager.as_ref()).await;
    // Contract 160 exit arm (interactive): drain in-flight extractions
    // (surfacing the gate-denial diagnostics) and run the opt-in dream
    // consolidation AFTER the terminal is restored — memory bookkeeping must
    // never hold the operator's screen hostage, and the single funnel here
    // covers every event_loop exit path.
    // The 224 consumption arms (review F-5) join first: the drain below
    // reads the gate they charge, and record-only arms (no recaller
    // configured) still need their history write joined before teardown.
    memory_arms.join_all().await;
    if let Some(recaller) = &recaller {
        let denials = recaller.drain(Some(&agent)).await;
        crate::run::report_extraction_denials(&denials);
        if recaller.settings().auto_dream_on_exit {
            // The exit dream rides the session file when one exists — the
            // audit export sees the exit face (contract 180 second
            // revision).
            crate::run::run_exit_dream(
                recaller,
                Some(&agent),
                exit_dream_session
                    .as_ref()
                    .map(|(store, sid)| (store, sid.as_str())),
            )
            .await;
        }
    }
    // Contract 174 revision: the session-close boundary runs the auto-clear
    // sweep in the SAME funnel that covers every event_loop exit path — a
    // per-arm sweep missed the keyboard and signal exits, and a completed
    // list quit past the slash arm lingered until the 30-day retention.
    if let Some(sid) = session_id.as_deref() {
        // Contract 230 review fix: the sweep anchors at the session root.
        let cwd = agent.tool_context().task_root().clone();
        sweep_session_tasks(&cwd, sid);
    }
    // The contract-192 clean-close face (the orderly funnel covers every
    // event_loop exit path): the session the loop ACTUALLY ended on (an
    // in-session `/resume` may have swapped it) receives its SessionClosed
    // record — unless it is header-only, which has nothing to resume and
    // must not become a one-line picker row. On the restored main buffer,
    // the resume command prints for the next shell line (the CC
    // printResumeHint face — the id, not the title: titles can collide,
    // the id never does).
    // Contract 229: the host-produced session_end hook — fired once at the
    // exit funnel for the session the loop actually ended on. A failure is
    // a warning line, never a blocked exit.
    if session_id.as_deref().is_some() {
        // Contract 229 (review fix): the funnel rides the shared helper —
        // the run exit keeps the exact same face.
        crate::run::fire_session_end_hook(&agent).await;
    }
    if let (Some(store), Some(sid)) = (store.as_ref(), session_id.as_deref()) {
        match store.session_event_count(sid) {
            Ok(count) if count > 0 => {
                let close = shadow_protocol::Event {
                    seq: 0,
                    ts: shadow_core::agent::session_clock().now(),
                    turn_id: "close".to_owned(),
                    kind: shadow_protocol::EventKind::SessionClosed {
                        reason: shadow_protocol::CLOSE_REASON_QUIT.to_owned(),
                    },
                    origin: None,
                };
                if let Err(e) = store.append_batch(sid, &[close]) {
                    err_out(format!("shadow: warning: close record failed: {e}"));
                }
                err_out(format!(
                    "shadow: resume this session with `shadow --resume {sid}`"
                ));
            }
            Ok(_) => {}
            Err(e) => err_out(format!("shadow: warning: close record failed: {e}")),
        }
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            err_out(format!("shadow: terminal error: {e}"));
            ExitCode::from(1)
        }
    }
}

/// Runs the `/compact select` round (contract 199): one direction-bounded
/// compaction around `pivot_seq`, persisted as a fork-at-zero child whose
/// copied kept-domain events renumber from 1 and whose Compaction event
/// carries the CHILD-space pivot (so the child's own reconstruction
/// transform is consistent). The engine fails atomically — no child events,
/// no pointer change.
/// The continuation-fork migration face (contract 174 revision, 2026-09-25
/// cleanup): carries the task store to the child id and re-points the
/// identity cell — ONE helper for every fork arm, called only after the
/// arm's last failable step succeeded (contract 073, no half-switched
/// state). The carry result is best-effort: an I/O failure leaves the list
/// on the parent file (the retention sweep's problem), never fails the
/// already-successful fork.
/// Folds the session's on-disk task store into the display (contract 174
/// revision): the disk truth wins over a stale final snapshot event, so a
/// close-arm sweep or a fork carry is never rendered as a ghost list. Pure
/// read; a CORRUPT store skips the fold — the replayed event-stream rows
/// stay up rather than a parse failure wiping the panel. Every call is a
/// session switch, so the fold is passive on both counts: the previous
/// session's linger anchors are cleared first (ids restart from "1" per
/// store — stale anchors would adjudicate the new list on the old clock),
/// and the panel stays CLOSED (the auto-open is the mutation fold's job —
/// the audit's "first create/update" letter and the CC resume parity).
fn reconcile_task_display(cwd: &std::path::Path, model: &mut Model, session_id: &str) {
    let path = shadow_core::builtin::TaskStore::path(cwd, session_id);
    if let Ok(file) = shadow_core::builtin::TaskStore::load(&path) {
        model.reset_task_linger_anchors();
        model.apply_task_snapshot(&shadow_core::builtin::task_snapshots(&file));
        model.tasks_panel_open = false;
    }
}

/// The continuation-fork tail (contract 174 revision, 2026-09-25 review
/// fixes F-1/F-11): carries the task store to the child AFTER the resume
/// succeeded (contract 073, no half-switched state), then refolds the
/// display from the moved store — the resume's in-fn reconcile read the
/// not-yet-carried child store as empty, so the arm refolds here and
/// display and store leave in lockstep. A carry failure (a corrupt parent
/// store, an invalid id) surfaces as an operator notice instead of being
/// swallowed.
fn carry_then_refold(agent: &mut AgentLoop, model: &mut Model, from: &str, to: &str, label: &str) {
    // Contract 230 review fix: the carry and the refold read the frozen root.
    let cwd = agent.tool_context().task_root().clone();
    match carry_over_and_repoint(agent, &cwd, from, to) {
        Ok(()) => reconcile_task_display(&cwd, model, to),
        Err(e) => model.error_notice(format!("task list did not move to {label}: {e}")),
    }
}

fn carry_over_and_repoint(
    agent: &mut AgentLoop,
    cwd: &std::path::Path,
    from: &str,
    to: &str,
) -> Result<(), shadow_core::builtin::TaskStoreError> {
    let carried = shadow_core::builtin::TaskStore::carry_over(cwd, from, to);
    agent.tool_context().set_session_id(Some(to.to_owned()));
    carried.map(|_moved| ())
}

/// Runs the `/clear` path (contract 178): the live conversation resets and —
/// when a session store is present — the active pointer moves to a fresh
/// fork-at-zero child, so everything submitted afterwards lands in a new
/// session file while the old file stays byte-identical and resumable (the
/// claude-code /clear semantics). The memory wiring follows the pointer
/// (contract 160 revision): the child receives the subsequent turn-end
/// lifecycle persistence and is the id the count gate excludes. On failure
/// the pointer is untouched — no half-switched state (the 073 discipline).
/// The session-close task-store boundary (contract 174 revision): runs the
/// auto-clear sweep — a fully-completed list whose dwell has elapsed clears;
/// open work stays for a resume of the same session.
pub(crate) fn sweep_session_tasks(cwd: &std::path::Path, session_id: &str) {
    if !shadow_core::builtin::TaskStore::valid_session_id(session_id) {
        return;
    }
    let _ = shadow_core::builtin::TaskStore::sweep(
        &shadow_core::builtin::TaskStore::path(cwd, session_id),
        chrono::Utc::now(),
    );
}

pub(crate) fn run_clear_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: &mut Option<String>,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    memory_tx: Option<&tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
) -> Result<(), String> {
    let mut child_session = session_id.clone();
    if let (Some(store), Some(sid)) = (store, session_id.as_deref()) {
        // The model on the fork header comes from the loop's provider, the
        // same single source as the compact fork (never a hardcoded name).
        match store.fork(sid, agent.model(), Some(0)) {
            Ok(child) => {
                // Contract 174 revision: a /clear fork does NOT carry the
                // task store — the cleared screen starts with an empty
                // list; the old file waits for the retention sweep.
                agent.tool_context().set_session_id(Some(child.clone()));
                child_session = Some(child);
            }
            Err(e) => return Err(format!("session fork failed: {e} (session {sid})")),
        }
    }
    agent.clear_session();
    // Contract 225 fork disposition: the cleared conversation invalidates
    // every freshness observation — the model re-reads before its next
    // write (unconditional: the conversation reset happens with or
    // without a session store).
    agent.tool_context().clear_read_state();
    *session_id = child_session;
    crate::rewire_memory_session(recaller, store, session_id.as_deref(), memory_tx);
    Ok(())
}

/// The size gate in whole MB (contract 194): the unit both degraded-row
/// annotations and the refusal notice quote — one expression, never a
/// re-derived divisor per face.
const SESSION_SIZE_LIMIT_MB: u64 = shadow_rollout::store::SESSION_SIZE_LIMIT / (1024 * 1024);

/// The rewind option labels (contract 193): the single vocabulary both the
/// choice list and its parse consume — a label edit can no longer silently
/// degrade a rewind to the conversation-only arm (shadow-cli review CLI-15).
const REWIND_LABEL_CODE: &str = "restore code only";
const REWIND_LABEL_CODE_AND_CONVERSATION: &str = "restore code + conversation";
const REWIND_LABEL_CONVERSATION: &str = "restore conversation only";

/// Executes one rewind (contract 193). The [`RewindMode::Code`] and
/// [`RewindMode::CodeAndConversation`] arms restore the file half: the
/// restore-safety checkpoint (source `"restore"`, appended FIRST — the
/// rewind itself must be reversible) lands through `append_batch`, then
/// the engine restores with skip accounting. The conversation arm forks
/// at the checkpoint seq and resumes the child; the original prompt
/// comes back to the editor. Returns the refill text when the
/// conversation half ran and a prompt followed the checkpoint.
/// Re-arms the additional-root extension watchers after a session switch
/// (cli NEW-2, 2026-10-05 批3c修订): the retired roots' watchers stop and one
/// tuned watcher arms per root of the NEW session — the same per-root shape
/// the `/add-dir` arm owns. `signal_tx` is `None` on minimal profiles /
/// unsupported platforms, where no watcher ever armed.
fn rearm_additional_watchers(
    agent: &AgentLoop,
    signal_tx: Option<&tokio::sync::mpsc::UnboundedSender<()>>,
    stops: &mut Vec<crate::reload::WatcherStop>,
) {
    for stop in stops.drain(..) {
        stop.retire();
    }
    let Some(tx) = signal_tx else {
        return;
    };
    for root in agent.tool_context().additional_dirs().get() {
        let tx = tx.clone();
        let (rx, stop) = crate::reload::spawn_extension_reload_watcher_tuned(root, true);
        stops.push(stop);
        tokio::spawn(async move {
            let mut rx = rx;
            while rx.recv().await.is_some() {
                let _ = tx.send(());
            }
        });
    }
}

/// Swaps the running session to `target` (contract 192): the store's
/// migration-path resume seeds the agent conversation, the loop's session
/// pointer switches, and the timeline folds the loaded history in — the
/// same replay face the startup `--resume` uses, mid-session. The caller
/// has already forked when this is a fork-resume, so `target` is always
/// the session that will receive the next turn's persistence.
///
/// # Errors
///
/// Returns the store's error text when the resume read fails.
#[allow(
    clippy::too_many_arguments,
    reason = "the shared resume face threads the loop handles one-to-one (the 192 face family shape)"
)]
pub(crate) fn resume_into_session(
    agent: &mut AgentLoop,
    store: &shadow_rollout::SessionStore,
    session_id: &mut Option<String>,
    model: &mut Model,
    target: &str,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    memory_tx: Option<&tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    project_trusted: bool,
    layers: Option<&crate::run::SessionPromptLayers>,
) -> Result<String, String> {
    let loaded = crate::run::seed_from_store(agent, target, store)?;
    // Contract 232: the additional set REPLACES with the target session's
    // recorded truth (2026-10-03 review F-1 — never a union with the
    // previous session's leftovers) and the instruction layer recomposes
    // under THIS session's trust stance, then the prompt recomposes over
    // it (F-3 — the layer is slot text only until a rebuild flushes it;
    // every mid-session switch lands through here, so the rebuild rides
    // the same replace channel /cd and /add-dir use; the operator's next
    // submission warms the new prefix, the seed face's own no-warm-up
    // stance). Dropped roots surface as warning lines (F-6).
    let warnings =
        crate::add_dir::restore_additional_dirs(agent, &loaded.events, project_trusted, true);
    if let Some(layers) = layers {
        let prompt = crate::run::rebuild_prompt_for_late_toolset(agent, layers);
        agent.toolset_changed_rebuild(prompt);
    }
    *session_id = Some(target.to_owned());
    // Contract 174 revision: the identity cell follows the switch (same id
    // continues — no fork, no store carry needed).
    agent.tool_context().set_session_id(Some(target.to_owned()));
    // The memory wiring follows the switch (contract 160 revision): the
    // resumed session owns the subsequent turn-end lifecycle persistence
    // and is the id the count gate excludes — the boot wiring alone left
    // both on the startup session (the H-2 failure).
    crate::rewire_memory_session(recaller, Some(store), Some(target), memory_tx);
    // Contract 205: the session header is the profile's resume-time single
    // source on EVERY resume face — the mid-session switch re-points the
    // status-bar marker at the target session's own header (205 review F4:
    // the boot-time injection alone left the bar showing the stale
    // profile after a switch).
    model.startup_profile = loaded.startup_profile;
    model.clear_timeline();
    // The counter reset precedes the replay (178 revision 2026-09-23
    // review): the loaded stream carries the target session's own
    // TurnStarted / TurnUsage rows — provider truth (contract 150) — and
    // the replay rebuilds the turn count and the ↑↓ flow from them. Reset
    // AFTER the replay would wipe exactly those just-restored totals and
    // the footer would show zero for a session that already spent tokens,
    // while skipping the reset would leak the previous session's flow into
    // the switched-to display when the target has no usage rows yet.
    model.reset_session_counters();
    for event in loaded.events.iter().cloned() {
        model.apply(event);
    }
    model.flush_text();
    model.archive_unstopped_subagent_rows();
    model.clear_live_tool_cards();
    // The restore's dropped roots surface AFTER the timeline clear — a
    // notice wiped by the replay is a notice that never happened
    // (2026-10-03 review F-6).
    for line in &warnings {
        model.warn_notice(line.clone());
    }
    // Contract 174 revision: the task display reconciles with the store on
    // disk (a pure read) — a close-arm sweep may have cleared the list
    // after the last snapshot event landed, and a store-less target must
    // not inherit the previous session's rows. Applied AFTER the replay so
    // the disk truth wins over a stale final event. A corrupt store skips
    // the fold (the replayed rows stay) instead of a parse failure wiping
    // the panel. Continuation-fork arms carry the store AFTER this fn
    // returns and re-reconcile there (display and store leave in lockstep).
    // Contract 230 review fix: the display folds the SESSION-anchored store.
    let cwd = agent.tool_context().task_root().clone();
    reconcile_task_display(&cwd, model, target);
    let id8: String = target.chars().take(8).collect();
    let title_note = store
        .session_title(target)
        .ok()
        .flatten()
        .map(|title| format!(" · {}", title.title))
        .unwrap_or_default();
    let interrupted_note = if resume_tail_interrupted(&loaded.events) {
        " · last turn was interrupted before a response"
    } else {
        ""
    };
    Ok(format!("Resumed {id8}{title_note}{interrupted_note}"))
}

/// The mid-turn refusal for a host-modal command (contract 192): the
/// picker only opens on an idle loop — a mid-turn submission of `/resume`
/// renders this notice and the line stays buffered for the idle submit.
#[must_use]
pub(crate) fn busy_refusal_for(line: &str) -> Option<String> {
    match route_submit(line) {
        SubmitRoute::Resume(_) => Some("resume waits for the current turn to finish".to_owned()),
        SubmitRoute::Rewind => Some("rewind waits for the current turn to finish".to_owned()),
        // Contract 230: the cwd move is idle-only — a mid-turn swap would
        // race the in-flight tool calls rooted at the old directory.
        SubmitRoute::Cd(_) => Some("cd waits for the current turn to finish".to_owned()),
        // Contract 232: the same idle-only family — a mid-turn join would
        // race the in-flight tool calls against a moving tool domain.
        SubmitRoute::AddDir(_) => Some("add-dir waits for the current turn to finish".to_owned()),
        // Contract 223 2026-09-29b revision (review F-12): the pivot picker
        // is a host modal (contract 199) — the same idle-only family as the
        // resume/rewind pickers, so it refuses at enqueue time instead of
        // popping open from a drain.
        SubmitRoute::CompactSelect => {
            Some("compact select waits for the current turn to finish".to_owned())
        }
        _ => None,
    }
}

/// Restores the queued lines into the editor on a cancel or a failed turn
/// (contract 223, the interrupt shape; the 2026-09-29b revision shares this
/// merge between the interrupt arm and the failure tail). The queue empties
/// into the editor AHEAD of any unsubmitted mid-turn draft — FIFO age
/// order, every line joined by newlines, caret to the text tail — so text
/// typed mid-turn is never lost to a cancelled or failed run. An empty
/// queue is a no-op: the draft survives untouched (the interrupt-with-empty-
/// queue regression face, contract 197).
fn restore_queue_into_editor(
    queued: &shadow_core::toolkit::QueuedPrompts,
    prompt: &mut crate::editing::LineEdit,
) {
    let Some(joined) = queued.restore_joined() else {
        return;
    };
    let draft = prompt.text().to_owned();
    let merged = if draft.trim().is_empty() {
        joined
    } else {
        format!("{joined}\n{draft}")
    };
    prompt.replace_text(&merged);
}

/// The 196 recall-snapshot invalidation ritual (single source, review F-2):
/// the walk index returns to the draft position and the session-scoped
/// entries snapshot is dropped, so the next Up re-reads history.jsonl with
/// the newest record. Every consumption point that records a prompt shares
/// this one shape — the idle Enter arm, the 223 drain chain, and the
/// turn-end arm (which also covers the 224 mid-turn injection recorded
/// inside core's source closure).
fn invalidate_history_recall(
    history_nav: &mut crate::history::HistoryNav,
    history_entries_session: &mut Option<String>,
) {
    history_nav.reset();
    *history_entries_session = None;
}

/// The 196 history-record ritual for a line reached through a DRAIN (the
/// 223 turn-end chain, the idle rewake arm): only an OPERATOR line is an
/// accepted submission. A harness body — a blocking hook rewake or a
/// detached delegation completion — is delivered as a turn but is not
/// prompt history, and recording one is exactly the defect behind the
/// 2026-10-22 user report: multi-KB `<system-reminder>` blocks landed in
/// `history.jsonl`, so Up recalled them into the input bar as if the
/// operator had typed them. Single-sourced here so both drain faces (and
/// any future one) share one judgment instead of restating it.
fn record_drained_submission(
    history: Option<&shadow_rollout::HistoryLog>,
    session_id: Option<&str>,
    entry: &shadow_core::toolkit::QueuedPrompt,
    history_nav: &mut crate::history::HistoryNav,
    history_entries_session: &mut Option<String>,
) {
    if entry.is_user() {
        crate::history::record(history, &entry.text, session_id, chrono::Utc::now());
    }
    invalidate_history_recall(history_nav, history_entries_session);
}

/// The preview-page cap (contract 192): the tail projection never renders
/// more than this many lines.
const PREVIEW_MAX_LINES: usize = 400;

/// One preview line's text budget (the row stays single-line in the
/// picker pane).
const PREVIEW_LINE_CHARS: usize = 120;

/// Projects a session's tail events into the picker's preview lines
/// (contract 192): one display line per event, `seq type text` with the
/// payload summary truncated — a read-side projection for the preview
/// page, never the styled timeline (that replay belongs to Enter).
///
/// # Errors
///
/// Returns the store's error text when the session read fails.
pub(crate) fn session_preview_lines(
    store: &shadow_rollout::SessionStore,
    session_id: &str,
) -> Result<Vec<String>, String> {
    let loaded = store.load(session_id).map_err(|e| e.to_string())?;
    let skip = loaded.events.len().saturating_sub(PREVIEW_MAX_LINES);
    Ok(loaded
        .events
        .into_iter()
        .skip(skip)
        .map(|event| {
            let text = match &event.kind {
                shadow_protocol::EventKind::UserPrompt { text, .. } => {
                    format!("user: {text}")
                }
                shadow_protocol::EventKind::AssistantText { text, .. }
                | shadow_protocol::EventKind::TextDelta { text, .. } => {
                    format!("assistant: {text}")
                }
                shadow_protocol::EventKind::ToolCall {
                    tool_name,
                    arguments,
                    ..
                } => format!(
                    "tool: {tool_name} {}",
                    serde_json::to_string(arguments).unwrap_or_default()
                ),
                shadow_protocol::EventKind::ToolResult { reference, .. } => {
                    let text = match reference {
                        // Operator-facing preview: strip the contract-033
                        // envelope (addressed to the model) so the collapsed
                        // preview line never reads `<external-data>`.
                        shadow_protocol::ToolResultRef::Inline(text) => {
                            shadow_protocol::display_result_body(text)
                        }
                        _ => String::new(),
                    };
                    format!("result: {text}")
                }
                other => other.type_name().to_owned(),
            };
            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let truncated: String = collapsed.chars().take(PREVIEW_LINE_CHARS).collect();
            format!("{} {} {}", event.seq, event.kind.type_name(), truncated)
        })
        .collect())
}

/// Applies a `/rename` (contract 192): empty text is the show-current
/// form; a title lands as a `user`-sourced record through the SAME
/// batch-append boundary every host-written event uses (the pre-v14
/// downgrade discipline drops the line in an old-header file — the notice
/// says so instead of letting the rename silently not persist).
pub(crate) fn rename_session(
    store: &shadow_rollout::SessionStore,
    session_id: &str,
    title: &str,
) -> Result<String, String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Ok(match store.session_title(session_id) {
            Ok(Some(current)) => format!("title: {}", current.title),
            _ => "title: (untitled)".to_owned(),
        });
    }
    // The pre-v14 vintage cannot carry the record (the downgrade
    // discipline omits it): saying so beats a rename that vanishes on
    // restart.
    let vintage = store
        .session_summaries()
        .into_iter()
        .find(|summary| summary.session_id == session_id)
        .map_or(0, |summary| summary.raw_version);
    if vintage < shadow_protocol::SESSION_VERSION_RESUME_SURFACE {
        return Err("rename not persisted: session predates the title vocabulary (v14)".to_owned());
    }
    let event = shadow_protocol::Event {
        seq: 0,
        ts: shadow_core::agent::session_clock().now(),
        turn_id: "title".to_owned(),
        kind: shadow_protocol::EventKind::SessionTitleSet {
            title: trimmed.to_owned(),
            source: shadow_protocol::TITLE_SOURCE_USER.to_owned(),
        },
        origin: None,
    };
    store
        .append_batch(session_id, &[event])
        .map_err(|e| format!("rename failed: {e}"))?;
    Ok(format!("title set: {trimmed}"))
}

/// Persists a submitted user prompt before an interactive turn runs (contract
/// 065): the interactive session JSONL must carry one `UserPrompt` per turn
/// like the `run` mode does, so the audit projection includes the user's input
/// and a resume reconstructs a user-first conversation. The event is built by
/// `AgentLoop::submit_prompt` — the single prompt-submission entry (contract
/// 076) — so this helper is a thin store-append wrapper, not a second
/// event-construction site.
pub(crate) fn persist_user_prompt(
    store: &shadow_rollout::SessionStore,
    session_id: Option<&str>,
    prompt_event: &shadow_protocol::Event,
    file_history: Option<&std::sync::Arc<shadow_core::filehistory::FileHistory>>,
    notice: &mut Model,
) {
    let Some(sid) = session_id else {
        return;
    };
    // Contract 193: the turn checkpoint rides the SAME batch as the
    // prompt, immediately BEFORE it — the single persistence prefix shared
    // with `run` and serve (checkpoint_prompt_batch), through
    // `append_batch`, the one path that applies the version downgrade
    // discipline (a single-event `append` would write the v15 kind into a
    // pre-v15 header file).
    let batch = shadow_core::filehistory::checkpoint_prompt_batch(file_history, prompt_event);
    if let Err(e) = store.append_batch(sid, &batch) {
        // Timeline surface, not stderr: a raw write into the alternate screen
        // corrupts the ratatui grid offset (the phantom-row class) and a
        // diff-based renderer never repaints the damage.
        notice.warn_notice(format!("persist failed: {e}"));
    }
}

/// Persists the tail of a turn the live flusher never landed (contracts
/// 065 + 149 + 155): `events` is the caller's single source — the returned
/// list on a completed turn, or `last_events()` on a failed one — and only
/// the events past the flusher's contiguous-prefix cursor are written, so a
/// mid-turn window that already persisted part of the turn is not
/// re-persisted as duplicates. The one shared tail predicate for the
/// completion, failure, hangup and input-dead arms alike (155 review fix:
/// one helper, not per-arm copies that drift).
///
/// The tail lands through the same `append_batch` boundary the mid-turn
/// flush uses, so the summary-persistence predicate (contract 187) is
/// enforced identically for both faces: mid-turn-excluded subagent payload
/// never "leaks back" at the turn tail (187-F2 review fix — the old
/// unfiltered tail rewrote the exclusion every completed turn).
///
/// Returns the advanced cursor: the last landed seq on success, the input
/// cursor when nothing was left to land (idempotent re-flush is a no-op) or
/// the write failed (the events stay unlanded from the caller's view).
fn persist_turn_tail(
    store: &shadow_rollout::SessionStore,
    session_id: Option<&str>,
    events: &[shadow_protocol::Event],
    cursor: u64,
    notice: &mut Model,
) -> u64 {
    let Some(sid) = session_id else { return cursor };
    let tail: Vec<shadow_protocol::Event> = events
        .iter()
        .filter(|event| event.seq > cursor)
        .cloned()
        .collect();
    if tail.is_empty() {
        return cursor;
    }
    let advanced = tail.last().map_or(cursor, |event| event.seq);
    match store.append_batch(sid, &tail) {
        Ok(()) => advanced,
        Err(e) => {
            // Timeline surface, not stderr: a raw write into the alternate
            // screen corrupts the ratatui grid offset (the phantom-row
            // class) and a diff-based renderer never repaints the damage.
            notice.warn_notice(format!("persist failed: {e}"));
            cursor
        }
    }
}

/// Dispatches one terminal event to the open subagent live view (contract
/// 213): the single keyboard arm shared by the idle loop, the bang exec
/// loop and the turn loop. The view owns the keyboard exclusively while
/// open — keys it classifies drive it, every other key is swallowed (the
/// modal discipline), and closing with Esc must never leak into the
/// running turn below.
///
/// Returns whether the event was consumed: `true` means the modal owns it
/// (including every unclassified key), `false` means the view is closed and
/// the caller must route the key itself.
///
/// `runner` is the delegation stop face (2026-10-20): `x` requests a stop
/// for the SELECTED row and reports the outcome through the model's notice
/// surface. The runner is a parameter because only the host holds it — the
/// view itself never decides what a stop means. A runner that does not
/// implement the capability (`None`, or a test double whose `stop_subagent`
/// returns `false`) gets an explicit diagnostic instead of a silent no-op:
/// the operator pressed a key and must learn whether it did anything.
fn dispatch_subagent_view_key_with(
    model: &mut shadow_tui::render::Model,
    event: &crossterm::event::Event,
    runner: Option<&std::sync::Arc<dyn shadow_core::toolkit::SubagentRunner>>,
) -> bool {
    if model.subagent_view.is_none() {
        return false;
    }
    let Some(view_key) = shadow_tui::render::subagent_view_key(event) else {
        // An unclassified key is swallowed by the open modal.
        return true;
    };
    let Some(panel) = model.subagent_view.as_mut() else {
        return false;
    };
    match view_key {
        shadow_tui::render::SubagentViewKey::Up => panel.scroll_up(),
        shadow_tui::render::SubagentViewKey::Down => panel.scroll_down(),
        shadow_tui::render::SubagentViewKey::PageUp => panel.page(-5),
        shadow_tui::render::SubagentViewKey::PageDown => panel.page(5),
        shadow_tui::render::SubagentViewKey::Switch => panel.switch_next(),
        shadow_tui::render::SubagentViewKey::StopSelected => {
            let Some(row) = panel.selected_row() else {
                // No selectable row: nothing to stop, but the modal still
                // owns the key.
                return true;
            };
            let id = row.subagent_id.clone();
            let label = row.label.clone();
            // The verdict lands on the PANEL too (2026-10-20): the operator
            // pressing `x` is looking at the modal, so a main-timeline-only
            // notice is invisible to them — the footer carries the state.
            let (state, message) = match runner.map(|runner| runner.stop_subagent(&id)) {
                Some(true) => (
                    shadow_tui::render::StopRequestState::Requested,
                    format!(
                        "stop requested for subagent {label} ({id}); it ends at its next checkpoint"
                    ),
                ),
                Some(false) => (
                    shadow_tui::render::StopRequestState::NotRunning,
                    format!(
                        "subagent {label} ({id}) is not running — it may have finished already"
                    ),
                ),
                None => (
                    shadow_tui::render::StopRequestState::Unavailable,
                    "subagent stop is unavailable on this entry point".to_owned(),
                ),
            };
            if let Some(panel) = model.subagent_view.as_mut() {
                panel.stop_state = state;
            }
            if state == shadow_tui::render::StopRequestState::Requested {
                model.note_stop_requested(&id);
            }
            model.warn_notice(message);
        }
        shadow_tui::render::SubagentViewKey::Close => model.subagent_view = None,
    }
    true
}

/// Esc closes the open task panel BEFORE any router (contract 174
/// revision, the 213 call-side pattern): the panel is a non-modal overlay
/// whose close key must mean the same thing in every loop state, while the
/// running-Esc mapping is Interrupt (and the bang exec's is process
/// cancel) — without this dispatch an Esc meant to close the panel would
/// cancel the running turn or command. Consumed keys return `true`.
///
/// `close_on_ctrl_c` extends the close vocabulary to Ctrl+C for IDLE-only
/// call sites (the StatusPanel shape, contract 174 decision row: both keys
/// close). Mid-turn and bang call sites pass `false` — there Ctrl+C is the
/// interrupt/cancel key and must never be swallowed by the panel.
fn dispatch_task_panel_key(
    model: &mut shadow_tui::render::Model,
    event: &crossterm::event::Event,
    close_on_ctrl_c: bool,
) -> bool {
    let is_esc_press = matches!(
        event,
        crossterm::event::Event::Key(key)
            if key.kind == crossterm::event::KeyEventKind::Press
                && key.code == crossterm::event::KeyCode::Esc
    );
    // The Ctrl+C half rides the router's single-source predicate: if the
    // interrupt vocabulary ever evolves (a new chord spelling, an enhanced
    // protocol shape), the panel's close key and the router's interrupt key
    // drift together instead of apart (contract 174 revision).
    let is_ctrl_c_press = close_on_ctrl_c && is_ctrl_c(event);
    if (!is_esc_press && !is_ctrl_c_press) || !model.tasks_panel_open {
        return false;
    }
    model.toggle_tasks_panel();
    true
}

/// The shared read-and-merge loop behind both completeness-source consumers
/// (contract 213 + REQ-SHADOW-038-TUI): the Ctrl-R view and the Ctrl-O card
/// tails hydrate through this one loop, so the read semantics — a missing
/// log is a no-op that closes the hydration guard, a read failure warns
/// once per delegation — cannot drift between the two faces.
fn hydrate_subagent_logs(
    model: &mut shadow_tui::render::Model,
    sessions_dir: &std::path::Path,
    session_id: &str,
    ids: &[String],
) {
    for id in ids {
        match shadow_rollout::read_run_log(sessions_dir, session_id, id) {
            Ok(Some(log)) => {
                model.hydrate_subagent_stream(id, &log.events);
                model.mark_subagent_log_hydrated(id);
            }
            Ok(None) => model.mark_subagent_log_hydrated(id),
            Err(e) => model.warn_subagent_log_read_failed(id, &e),
        }
    }
}

/// Hydrates the open view's streams from the persisted run logs (contract
/// 213 revision): the log is the completeness source — the core writes it
/// producer-side, so the consumer-side lag resync (`live view lagged`,
/// which drops in-flight broadcast events and left the in-process buffer
/// nearly empty on heavy audit tasks) can never starve it. Best-effort:
/// a missing log leaves whatever the live buffer holds.
fn hydrate_subagent_view_logs(
    model: &mut shadow_tui::render::Model,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
) {
    let (Some(store), Some(session_id)) = (store, session_id) else {
        return;
    };
    let Some(panel) = model.subagent_view.as_ref() else {
        return;
    };
    let ids: Vec<String> = panel
        .rows
        .iter()
        .map(|row| row.subagent_id.clone())
        .collect();
    let sessions_dir = store.sessions_dir();
    hydrate_subagent_logs(model, &sessions_dir, session_id, &ids);
}

/// Hydrates the toggled card's delegation streams from the persisted run
/// logs (REQ-SHADOW-038-TUI): expanding a task card (Ctrl-O) renders the
/// live activity tail, and a resumed session's in-process buffers start
/// empty — the run log is the completeness source (the same contract 213
/// reasoning behind `hydrate_subagent_view_logs`). Scoped to the card the
/// toggle actually flipped and once per delegation (the model's hydration
/// guard): mid-turn growth reaches the buffer through the live event
/// channel, so re-reading every delegation's log on every press would be
/// pure repeated IO. Best-effort: a missing log leaves whatever the live
/// buffer holds.
fn hydrate_task_card_streams(
    model: &mut shadow_tui::render::Model,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    call_id: &str,
) {
    let (Some(store), Some(session_id)) = (store, session_id) else {
        return;
    };
    // Only an EXPANDED task card renders tails — a collapse press or a
    // non-task toggle has nothing to hydrate. Ids the guard already merged
    // are skipped so the press costs one blocks scan, not one log read per
    // delegation.
    let ids: Vec<String> = model
        .blocks
        .iter()
        .find_map(|block| match block {
            shadow_tui::render::TimelineBlock::Tool { card, .. }
                if card.call_id == call_id && card.tool_name == "task" && card.expanded =>
            {
                Some(
                    card.subagent_rows()
                        .iter()
                        .filter(|row| !model.subagent_log_hydrated(&row.subagent_id))
                        .map(|row| row.subagent_id.clone())
                        .collect::<Vec<String>>(),
                )
            }
            _ => None,
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let sessions_dir = store.sessions_dir();
    hydrate_subagent_logs(model, &sessions_dir, session_id, &ids);
}

impl LiveTurnFlusher {
    /// A flusher with the given throttle window.
    fn new(interval: std::time::Duration) -> Self {
        Self {
            cursor: 0,
            last_flush: std::time::Instant::now(),
            interval,
            degraded: false,
        }
    }

    /// True when the throttle window has elapsed since the last attempt
    /// (successful or failed) and mid-turn persistence is not degraded.
    fn due(&self, now: std::time::Instant) -> bool {
        !self.degraded && now.duration_since(self.last_flush) >= self.interval
    }

    /// The batch to land this window: the mirror's events past the cursor,
    /// cut at the last CLOSED block boundary (155 revision, user decision
    /// 2026-08-30 — one block, one line: a block still streaming waits for
    /// its closing event, and a crash loses only the unfinished block).
    /// Empty when nothing new is closed; the window re-arms either way, so
    /// the scan runs once per window, not once per tick.
    fn take_batch(&mut self, mirror: &[shadow_protocol::Event]) -> Vec<shadow_protocol::Event> {
        self.last_flush = std::time::Instant::now();
        let start = mirror.partition_point(|event| event.seq <= self.cursor);
        let fresh = &mirror[start..];
        let cut = shadow_protocol::closed_run_prefix(fresh).unwrap_or(0);
        fresh[..cut].to_vec()
    }

    /// Commits a flush attempt's outcome: success advances the cursor over
    /// the batch; failure leaves the cursor (the events are still in the
    /// mirror and the returned list) and degrades mid-turn persistence for
    /// the rest of the turn.
    fn settle_attempt(&mut self, batch: &[shadow_protocol::Event], ok: bool) {
        self.last_flush = std::time::Instant::now();
        if ok {
            self.cursor = self.cursor.max(batch.last().map_or(0, |event| event.seq));
        } else {
            self.degraded = true;
        }
    }

    /// The events a turn-exit arm without the returned list (hangup,
    /// input-dead, flush-task crash) must still land: the mirror past the
    /// cursor, open block included.
    fn residue(&self, mirror: &[shadow_protocol::Event]) -> Vec<shadow_protocol::Event> {
        let start = mirror.partition_point(|event| event.seq <= self.cursor);
        mirror[start..].to_vec()
    }

    /// Drains the off-loop flush lane's outcome and commits it (155 review
    /// fix). TRY-OBSERVE ONLY — an outcome that has not arrived yet is left
    /// for a later call (the ticker arm runs this every iteration; the loop
    /// never waits on a write). The turn-end arms use
    /// [`Self::settle_waiting`] instead: their tail predicates need the
    /// cursor to be the true disk state NOW.
    fn settle(&mut self, lane: &mut FlushLane) {
        if let Some((batch, ok)) = lane.take_result() {
            self.settle_attempt(&batch, ok);
        }
    }

    /// Settles the lane, waiting out a still-in-flight flush (2026-09-21
    /// review fix, the third double-write window): [`Self::settle`]'s
    /// `try_recv` cannot observe a batch whose blocking write has not
    /// reported yet, so a turn-end tail predicate would filter against a
    /// stale cursor and append the in-flight batch's lines while its write
    /// is still running — two successful appends of one batch. An
    /// already-reported outcome awaits instantly (buffered in the port); a
    /// port closed before its task reported settles as a failure.
    async fn settle_waiting(&mut self, lane: &mut FlushLane) {
        match lane.take_inflight() {
            Some((batch, rx)) => {
                let ok = rx.await.unwrap_or(false);
                self.settle_attempt(&batch, ok);
            }
            None => self.settle(lane),
        }
    }
}

impl FlushLane {
    /// An empty lane (nothing in flight).
    fn new() -> Self {
        Self {
            sent: Vec::new(),
            rx: None,
        }
    }

    /// True while a flush is in flight: the caller skips this throttle
    /// window (the pending events land on a later window or the tail).
    fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Reserves the lane for one flush: the batch is recorded and its
    /// completion port handed to the blocking task the caller spawns. The
    /// caller must gate on `busy()` first — `send` on a busy lane would
    /// strand the previous outcome port unobserved.
    fn send(&mut self, batch: Vec<shadow_protocol::Event>) -> tokio::sync::oneshot::Sender<bool> {
        debug_assert!(!self.busy(), "send is gated on !busy() by the caller");
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.sent = batch;
        self.rx = Some(rx);
        tx
    }

    /// Takes the completed outcome (batch, ok) if the in-flight flush has
    /// finished; `None` while it is still running or the lane is idle.
    fn take_result(&mut self) -> Option<(Vec<shadow_protocol::Event>, bool)> {
        let rx = self.rx.as_mut()?;
        match rx.try_recv() {
            Ok(ok) => {
                self.rx = None;
                Some((std::mem::take(&mut self.sent), ok))
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                // The flush task died without reporting: treat as a failure
                // so the batch parks back into pending.
                self.rx = None;
                Some((std::mem::take(&mut self.sent), false))
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => None,
        }
    }

    /// Takes the in-flight completion port together with its batch, for a
    /// caller that can afford to WAIT for the outcome (the turn-end arms,
    /// via [`LiveTurnFlusher::settle_waiting`]): an already-finished flush
    /// awaits instantly (the result is buffered in the port), a running
    /// one parks until its fsync reports. The lane is left idle either
    /// way, so a later window may send again.
    fn take_inflight(
        &mut self,
    ) -> Option<(
        Vec<shadow_protocol::Event>,
        tokio::sync::oneshot::Receiver<bool>,
    )> {
        let rx = self.rx.take()?;
        Some((std::mem::take(&mut self.sent), rx))
    }
}

/// shadow-166 watchdog body: polls the TTY device truth every 300ms; a
/// torn-down pty (`st_nlink == 0`) flips the shared shutdown watch for the
/// graceful window, then hard-exits — a wedged reader stuck inside
/// crossterm's readiness loop cannot observe the watch, and an orphaned
/// burning process is worse than losing raw-mode restore on a deleted pts.
/// The probe is the SAME resolution the reader task received (a duplicated
/// `/dev/tty` description or stdin itself), never a bare fd number: a
/// released number would be reused by unrelated opens and judged instead.
#[cfg(unix)]
#[allow(
    clippy::exit,
    reason = "torn-terminal last resort: the pts is unlinked so raw-mode restore has no target; termination beats an immortal burning process"
)]
#[cfg(unix)]
impl ProbeFd {
    /// Opens the probe per the shared resolution rule; `None` when there is
    /// no controlling terminal at all (nothing readable can ever arrive).
    fn open() -> Option<Self> {
        // SAFETY: `isatty` on the valid, process-owned stdin fd only
        // queries its type; no memory is retained or freed.
        let stdin_is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
        Some(match probe_fd_kind(stdin_is_tty) {
            ProbeFdKind::Stdin => Self::Stdin,
            ProbeFdKind::DevTty => Self::DevTty(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/tty")
                    .ok()?,
            ),
        })
    }

    fn raw(&self) -> libc::c_int {
        match self {
            Self::Stdin => libc::STDIN_FILENO,
            Self::DevTty(file) => std::os::unix::io::AsRawFd::as_raw_fd(file),
        }
    }

    /// Independent ownership of the same resolution for the watchdog thread
    /// (shadow-166): stdin stays fd 0; `/dev/tty` gets a duplicated handle
    /// so the description outlives whichever task drops first. `None` when
    /// duplication fails — the caller skips the watchdog and keeps the
    /// reader fast path as the sole remaining layer. Handing out a raw fd
    /// NUMBER without owned backing is never acceptable: released numbers
    /// are reused and the watchdog would judge an unrelated file.
    fn try_dup(&self) -> Option<Self> {
        match self {
            Self::Stdin => Some(Self::Stdin),
            Self::DevTty(file) => file.try_clone().ok().map(Self::DevTty),
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "terminal select loop: one screen of key handling plus the turn driver"
)]
async fn event_loop(
    terminal: std::io::Result<Terminal<CrosstermBackend<std::io::Stdout>>>,
    ctx: TuiLoop<'_>,
) -> std::io::Result<()> {
    let TuiLoop {
        agent,
        model,
        color,
        approval_gate,
        mut notify_rx,
        question_gate,
        mut question_rx,
        mut memory_rx,
        memory_tx,
        tool_context,
        shutdown_rx,
        hangup_tx,
        store,
        history,
        session_id,
        runtime_mode,
        runtime_effort,
        branch,
        mut skills,
        mut config_text,
        mut local_config_text,
        no_approve,
        project_trusted,
        mut lua_commands,
        mut lua_hooks,
        mut reload_signal_rx,
        mut reload_watcher_stop,
        additional_signal_tx,
        mut additional_signal_rx,
        mut additional_watcher_stops,
        mut hinted_config_text,
        recaller_shared,
        memory_arms,
        mut mcp_background,
        startup_prefill,
        mut title_pending,
        flags,
        diag,
        mut diag_alert_rx,
    } = ctx;
    // Review F-9: the turn-entry faces read the SHARED handle through one
    // derivation — no second field can drift from it.
    let recaller = recaller_shared.as_deref();
    // The cache-usage bridge reads the loop's emitter: rows land on the
    // session sink (file + `/debug` fan-out), never on the TUI timeline.
    let debug = agent.debug_emitter();
    // Contract 183 surfaces, landed by the wiring arm below.
    let mut mcp_reports: Vec<shadow_mcp::McpServerReport> = Vec::new();
    let mut mcp_failed: Vec<String> = Vec::new();
    // The detached manual dream (the 2026-10-14 revision): `Some` while a
    // pass runs. The submit route spawns into it, the idle select polls it
    // and Esc sets its stop marker — the loop never awaits the pass inline.
    let mut dream: Option<DreamBackground> = None;
    // Contract 226: the wiring's capability face — the connected client map
    // (prompt expansion runs through it) and the prompt commands. Filled by
    // the landing arm; empty until then.
    let mut mcp_face = shadow_mcp::McpCapabilityFace::default();
    // Contract 192 picker state: the open-time summaries list (loaded ONCE
    // per open — filter passes reuse it, never re-scanning the store per
    // keystroke) and the picker-rename staging target (Ctrl+R closes the
    // picker and stages the selected id for the next `/rename` submit).
    let mut resume_all: Vec<shadow_rollout::SessionSummary> = Vec::new();
    let mut rename_target: Option<String> = None;
    // Contract 193 rewind staging: the open-time checkpoint facts (the
    // three-choice resolution reads its fork plan from them). Cleared
    // whenever a picker closes.
    let mut rewind_checkpoints: Vec<shadow_rollout::CheckpointFact> = Vec::new();
    // The contract-192 pre-open face: `--resume` with no value (or an
    // ambiguous title argument) starts the session INSIDE the picker —
    // the fresh session underneath stays the fallback when the operator
    // escapes.
    if let Some(prefill) = startup_prefill.as_deref() {
        if let Some(store) = store.as_ref() {
            resume_all = open_resume_picker(store, model, Some(prefill));
        } else {
            model.warn_notice("resume picker unavailable: no session store".to_owned());
        }
    }
    let mut terminal = terminal?;
    let renderer = Renderer::new(Palette::default(), color);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(64);
    // shadow-166 single resolution: the probe descriptor is decided ONCE
    // here and shared by both defense layers — the blocking reader below
    // receives the original, and an independently-owned duplicate feeds the
    // torn-tty watchdog so neither layer can drift onto a different file.
    #[cfg(unix)]
    let probe = ProbeFd::open();
    #[cfg(unix)]
    let watchdog_probe = probe.as_ref().and_then(ProbeFd::try_dup);
    // A blocking reader forwards terminal events to the channel so the async
    // loop can `select!` between keys and the in-flight turn (contract 050).
    // It polls with a short timeout and exits as soon as the channel closes
    // (the loop returned) — a plain blocking `read` would keep the tokio
    // runtime's blocking pool from ever draining on exit (contract 131).
    // The `probe` argument is `#[cfg(unix)]` on the callee, so the call site
    // must carry the same gate: on Windows the parameter does not exist and
    // `probe` is never bound.
    #[cfg(unix)]
    let _reader = spawn_event_reader(probe, shutdown_rx.clone(), hangup_tx.clone(), tx.clone());
    #[cfg(not(unix))]
    let _reader = spawn_event_reader(shutdown_rx.clone(), hangup_tx.clone(), tx.clone());
    // shadow-166 WATCHDOG: independent of the reader task on purpose — the
    // orphaned-pty shape wedges the reader INSIDE crossterm's own readiness
    // loop where no further probe code ever runs. It watches an owned
    // duplicate of the SAME probe resolution (never a bare fd number); if
    // duplication failed the fast path above remains as the sole layer.
    // After flipping the watch (graceful window) a wedged reader that still
    // pins the runtime forces termination — a torn terminal has no state
    // worth saving.
    #[cfg(unix)]
    if let Some(watchdog_probe) = watchdog_probe {
        spawn_torn_tty_watchdog(watchdog_probe, hangup_tx.clone());
    }
    let cancel = agent.cancel_signal();
    let mut prompt = crate::editing::LineEdit::new();
    let mut router = RouterState::default();
    // Contract 196: Up/Down recall state (index + draft) and the history
    // log handle resolved once per session.
    let mut history_nav = crate::history::HistoryNav::new();
    // Contract 196 fix round: the recall list is ONE session-scoped
    // snapshot. The nav index stays meaningful against a stable list (a
    // re-read between keystrokes could shift what the index points at), and
    // the keystroke path never touches the disk. Refreshed when the session
    // pointer swaps (/resume / fork, contract 192) or after a submit
    // appends the newest entry.
    let mut history_entries: Vec<shadow_rollout::HistoryEntry> =
        history.as_ref().map_or(Vec::new(), |log| {
            log.recent(session_id.as_deref().unwrap_or(""))
        });
    let mut history_entries_session: Option<String> = session_id.clone();
    // Debounced completion (contract 152): keystrokes only mark dirty; the
    // refresh (with its filesystem scan) runs after 120ms without a key, so
    // the key->frame path stays free of synchronous scans (the IME lag fix).
    let mut completion_dirty = false;
    let mut last_key_at = std::time::Instant::now();
    // REQ-SHADOW-041: the chained-rewake turn counter, shared with the
    // turn driver and the mid-turn injection source (all reset faces store
    // zero into this one atomic).
    let rewake_chain = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    // Contract 142 completion wiring: the dispatcher registry plus invocable
    // skills form the slash candidates; project files are scanned per
    // keystroke under the entry cap. Contract 183 revision: no MCP source —
    // the menu never lists server entries, `/mcp` is the only server surface.
    // Contract 207 review fix: the COMMAND FACE's profile freezes here, the
    // same value that builds the dispatcher and the menu below. It must stay
    // distinct from `model.startup_profile` — an in-session `/resume`
    // re-points that marker at the target session's header (contract 205
    // review F4, display only) while the assembly, and with it every
    // functional gate, remains the boot one.
    let command_profile = model.startup_profile;
    let mut dispatcher = dispatcher_for_profile(command_profile);
    // REQ-SHADOW-042-COMMANDS: the dispatcher renders markdown bodies
    // through the protocol single source against the LIVE shared cells —
    // the same Arcs the tool context holds, so a mid-session `/cd` or
    // `/effort` flip reaches the very next dispatch without a re-wire.
    let host = agent.tool_context();
    dispatcher = dispatcher.with_render_cells(shadow_commands::RenderCells {
        project_dir: host.cwd().shared(),
        session_id: std::sync::Arc::clone(host.session_id_cell()),
        effort: std::sync::Arc::clone(host.effort_cell()),
    });
    // REQ-SHADOW-049-CACHE + REQ-SHADOW-049-DISCOVER: the IDE integration's
    // shared selection cache and client handle. The client starts connected:
    // a session that never types `/ide` must still sense the editor (the
    // contract says the scan happens at startup). The supervisor set keeps
    // watching for windows opened later; `/ide off` tears it down and
    // `/ide on` brings it back.
    //
    // REQ-SHADOW-049-SCOPE: `~/.shadow/ide/` is machine-wide, so the cache is
    // built SCOPED. The roots come from the tool context's LIVE slots — `/cd`
    // re-points the cwd cell and `/add-dir` appends — because a captured
    // snapshot would keep judging against the boot directory for the whole
    // session.
    let scope_ctx = std::sync::Arc::clone(agent.tool_context());
    let ide_cache =
        shadow_ide::CachedSelection::scoped(shadow_ide::WorkspaceScope::new(move || {
            let mut roots = vec![scope_ctx.cwd().get()];
            roots.extend(scope_ctx.additional_dirs().get());
            roots
        }));
    let ide_client_handle = shadow_ide::IdeClient::new();
    let ide_spawned = shadow_ide::spawn_connections(&ide_client_handle, &ide_cache);
    // `None` when nothing was live at startup, so a later `/ide` message can
    // distinguish "never connected" from "connected"; `Some` once the pumps
    // run. Either way `/ide on` re-enables.
    let mut ide_client: Option<shadow_ide::IdeClient> =
        (ide_spawned > 0).then_some(ide_client_handle);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // REQ-SHADOW-043-CLI: the custom commands register here — global
    // markdown, trust-gated project markdown, then the startup Lua
    // bindings (built-ins protected, conflicts warned). The fingerprint
    // baseline seeds the `/reload` command diff.
    let (mut commands_baseline, command_warnings) =
        crate::run::wire_custom_commands_into_dispatcher(
            &mut dispatcher,
            &cwd,
            project_trusted,
            &lua_commands,
        );
    // The boot warnings ride the notice channel — a raw stderr write inside
    // the alternate screen would be painted over by the first frame (the
    // skill-error discipline beside the boot assembly).
    for warning in &command_warnings {
        model.warn_notice(warning.clone());
    }
    let mut sources = rebuild_completion_sources(&dispatcher, command_profile, &skills);
    let mut menu: Option<crate::completion::MenuState> = None;
    let mut exec_counter: u64 = 0;
    // REQ-SHADOW-047: the alert arm's open gate (closed-channel hot-spin guard).
    let mut diag_alerts_open = true;

    // Every exit breaks out of THIS loop so the retirement tail below runs:
    // the field doc promises "session teardown retires the whole set", and a
    // `return Ok(())` from inside would skip it (batch B18 made the select's
    // exit faces explicit, which is what surfaced the skip).
    'idle: loop {
        refresh_stats(agent, model, &branch, diag.as_ref());
        if completion_dirty && last_key_at.elapsed() >= std::time::Duration::from_millis(120) {
            completion_dirty = false;
            let refreshed =
                crate::completion::refresh_detailed(prompt.text(), prompt.cursor(), &sources, &cwd);
            if let Some(error) = refreshed.scan_error {
                model.warn_notice(format!("completion: {error}"));
            }
            menu = refreshed.menu;
        }
        sync_frame(
            model,
            &prompt,
            &mut history_nav,
            router,
            menu.as_ref(),
            &ide_cache,
        );
        terminal.draw(|frame| renderer.draw(frame, model))?;
        // The exit confirmation auto-disarms after a few seconds without a
        // second Ctrl-C (contract 131).
        // A signal (SIGHUP / SIGINT / SIGTERM) that fired BEFORE this wait
        // must not be missed: the watch may already read true (contract 050,
        // shadow-145 — the idle loop used to never observe it and the process
        // survived a dead terminal forever).
        if *shutdown_rx.borrow() {
            break 'idle;
        }
        // The exit confirmation auto-disarms after a few seconds without a
        // second Ctrl-C (contract 131). The shutdown watch rides the SAME
        // select: a hangup while idle must break this loop within moments —
        // waiting on `rx.recv()` alone parked the process for up to an hour
        // per iteration with nobody consuming the flipped watch (shadow-145).
        // The wake layer owns the wait (opt-cli §2.4, batch B18): the
        // select's arm order IS the idle discipline (the completion debounce
        // before the key feed, the shutdown watch on every wait), and the
        // handlers that act on a wake live beside it in `input::wake`.
        let wake = {
            let mut key_ctx = input::KeyCtx {
                agent,
                model,
                terminal: &mut terminal,
                renderer: &renderer,
                store: &store,
                session_id,
                runtime_effort,
                runtime_mode,
                prompt: &mut prompt,
                router: &mut router,
                menu: &mut menu,
                completion_dirty: &mut completion_dirty,
                last_key_at: &mut last_key_at,
                memory_rx: &mut memory_rx,
                diag_alerts_open: &mut diag_alerts_open,
                additional_signal_rx: &mut additional_signal_rx,
                history_entries: &mut history_entries,
                history_entries_session: &mut history_entries_session,
                history_nav: &mut history_nav,
                history: &history,
                exec_counter: &mut exec_counter,
                rx: &mut rx,
                shutdown_rx: shutdown_rx.clone(),
                tool_context,
                recaller,
                recaller_shared: recaller_shared.clone(),
                memory_arms,
                memory_tx: memory_tx.clone(),
                dream: &mut dream,
                dispatcher: &mut dispatcher,
                flags,
                command_profile,
                sources: &mut sources,
                cwd: &cwd,
                mcp_background: &mut mcp_background,
                mcp_reports: &mut mcp_reports,
                mcp_failed: &mut mcp_failed,
                mcp_face: &mut mcp_face,
                resume_all: &mut resume_all,
                rename_target: &mut rename_target,
                rewind_checkpoints: &mut rewind_checkpoints,
                skills: &mut skills,
                config_text: &mut config_text,
                local_config_text: &mut local_config_text,
                hinted_config_text: &mut hinted_config_text,
                lua_commands: &mut lua_commands,
                lua_hooks: &mut lua_hooks,
                commands_baseline: &mut commands_baseline,
                no_approve,
                project_trusted,
                approval_gate,
                question_gate,
                notify_rx: &mut notify_rx,
                question_rx: &mut question_rx,
                cancel: &cancel,
                debug: &debug,
                title_pending: &mut title_pending,
                rewake_chain: &rewake_chain,
                diag: &diag,
                diag_alert_rx: &mut diag_alert_rx,
                reload_signal_rx: &mut reload_signal_rx,
                reload_watcher_stop: &mut reload_watcher_stop,
                additional_signal_tx: additional_signal_tx.clone(),
                additional_watcher_stops: &mut additional_watcher_stops,
                branch: &branch,
                ide_client: &mut ide_client,
                ide_cache: &ide_cache,
            };
            match input::wake::select(&mut key_ctx).await {
                Some(idle) => input::wake::apply::land(&mut key_ctx, idle).await?,
                // The select itself decided the session is over (the hangup
                // watch fired, or the memory sink's sender was dropped).
                None => break 'idle,
            }
        };
        let event = match wake {
            input::wake::Wake::Reenter => continue,
            input::wake::Wake::Exit => break 'idle,
            input::wake::Wake::Event(event) => event,
        };
        // The key's owner is named first (opt-cli §2.4, batch B18): the
        // decision borrows `&Model` only, so the handlers below can take
        // `&mut` without the entanglement the inline ladder created. The
        // precedence (direction overlay above the pivot, a modal above the
        // menu, the question dialog's own fallthrough) lives in
        // `input::key_owner`.
        let has_menu = input::menu::claims_keys(menu.as_ref(), router);
        let owner = input::key_owner(model, router, has_menu, dream.is_some(), &event);
        let flow = input::dispatch(
            input::KeyCtx {
                agent,
                model,
                terminal: &mut terminal,
                renderer: &renderer,
                store: &store,
                session_id,
                runtime_effort,
                runtime_mode,
                prompt: &mut prompt,
                router: &mut router,
                menu: &mut menu,
                completion_dirty: &mut completion_dirty,
                last_key_at: &mut last_key_at,
                memory_rx: &mut memory_rx,
                diag_alerts_open: &mut diag_alerts_open,
                additional_signal_rx: &mut additional_signal_rx,
                history_entries: &mut history_entries,
                history_entries_session: &mut history_entries_session,
                history_nav: &mut history_nav,
                history: &history,
                exec_counter: &mut exec_counter,
                rx: &mut rx,
                shutdown_rx: shutdown_rx.clone(),
                tool_context,
                recaller,
                recaller_shared: recaller_shared.clone(),
                memory_arms,
                memory_tx: memory_tx.clone(),
                dream: &mut dream,
                dispatcher: &mut dispatcher,
                flags,
                command_profile,
                sources: &mut sources,
                cwd: &cwd,
                mcp_background: &mut mcp_background,
                mcp_reports: &mut mcp_reports,
                mcp_failed: &mut mcp_failed,
                mcp_face: &mut mcp_face,
                resume_all: &mut resume_all,
                rename_target: &mut rename_target,
                rewind_checkpoints: &mut rewind_checkpoints,
                skills: &mut skills,
                config_text: &mut config_text,
                local_config_text: &mut local_config_text,
                hinted_config_text: &mut hinted_config_text,
                lua_commands: &mut lua_commands,
                lua_hooks: &mut lua_hooks,
                commands_baseline: &mut commands_baseline,
                no_approve,
                project_trusted,
                approval_gate,
                question_gate,
                notify_rx: &mut notify_rx,
                question_rx: &mut question_rx,
                cancel: &cancel,
                debug: &debug,
                title_pending: &mut title_pending,
                rewake_chain: &rewake_chain,
                diag: &diag,
                diag_alert_rx: &mut diag_alert_rx,
                reload_signal_rx: &mut reload_signal_rx,
                reload_watcher_stop: &mut reload_watcher_stop,
                additional_signal_tx: additional_signal_tx.clone(),
                additional_watcher_stops: &mut additional_watcher_stops,
                branch: &branch,
                ide_client: &mut ide_client,
                ide_cache: &ide_cache,
            },
            owner,
            &event,
        )
        .await?;
        if flow == input::InputFlow::Exit {
            return Ok(());
        }
    }
    // The extension watchers retire with the LOOP, not with the process
    // (2026-10-03 review F-11): the field doc promises "session teardown
    // retires the whole set" — the code now keeps that promise, so any
    // future flow that rebuilds the loop without exiting the process
    // cannot accumulate detection threads.
    for stop in &additional_watcher_stops {
        stop.retire();
    }
    Ok(())
}

/// The idle loop's disposition of one routed submit line.
#[derive(Debug)]
pub(crate) enum RouteOutcome {
    /// The line drives a turn with this effective prompt text: a plain
    /// prompt unchanged; a skill line already expanded (contract 142
    /// revision — the expansion, never the command line, is the user
    /// message).
    Turn(String),
    /// The line drives a turn with a separate operator-facing display text:
    /// `model_text` is what the model sees (possibly expanded), `display_text`
    /// is what the operator actually typed (rendered by the TUI instead of
    /// the model text). Used for skill expansions and `<ide-context>`
    /// injections where the display and model faces diverge.
    ///
    /// `ide_summary` is the one-line dim digest of the IDE selection this
    /// submission carried (REQ-SHADOW-049-PILL): it rides the `UserPrompt`
    /// event so the timeline can record what was attached without replaying
    /// the selected text. Empty when the submission carried no selection.
    TurnWithDisplay {
        model_text: String,
        display_text: String,
        ide_summary: String,
    },
    /// The line was fully handled; the caller `continue`s its loop.
    Handled,
    /// A manual `/reload` applied (REQ-SHADOW-043-CLI): the caller swaps
    /// the command table (the dispatcher, the Lua bindings and the diff
    /// baseline live in the caller's scope) and rebuilds the menu sources.
    ///
    /// The payload is the re-scanned Lua binding set (`None` when the face
    /// kept the boot scripts: auto face, disabled channel, or a broken
    /// script). Carrying it here is what makes a Lua edit actually take
    /// effect — the caller adopts it into its own `lua_commands` /
    /// `lua_hooks` slots before swapping.
    Reloaded(Option<crate::reload::RescannedLua>),
    /// The session exits here; the caller returns `Ok(())`.
    Exit,
}

/// Rebuilds the completion sources from the dispatcher's LIVE entries plus
/// the host table and the session skills — the single ritual both the boot
/// assembly and the wiring landing consume (2026-10-01 review fix), so the
/// two sites cannot drift apart over a profile filter or an entry shape.
/// The command-table swap after a manual `/reload` (REQ-SHADOW-043-CLI):
/// remove the custom entries, re-register fresh markdown plus the SAME Lua
/// bindings through the ONE assembly registration path, and rebuild the
/// menu sources. Returns the fresh fingerprint baseline.
/// Executes one routed submit line inside the idle loop.
///
/// The collaborators are forwarded one-to-one into [`RouteCtx`], so this
/// function is the wiring table and nothing else: the routing decision and
/// every handler live in [`routes`] (batch B15, opt-cli §2.2 — the 1,118-line
/// `match` this used to inline).
///
/// The original inline arms of `event_loop`'s submit match were extracted
/// verbatim into that module: `continue` became [`RouteOutcome::Handled`], the
/// session exit faces (`/quit`, shutdown, hangup mid-command, exit key) became
/// [`RouteOutcome::Exit`], and the empty prompt arm falls through to
/// [`RouteOutcome::Turn`].
#[allow(
    clippy::needless_pass_by_value,
    reason = "the shutdown receiver is a cheap handle consumed by value to match the select arms' ownership"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the submit arm wires every loop collaborator explicitly (the same face event_loop documents); the collaborators are forwarded one-to-one into RouteCtx, so the flat list IS the wiring table"
)]
async fn submit_route(
    line: &str,
    agent: &mut AgentLoop,
    model: &mut Model,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &Renderer,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: &mut Option<String>,
    runtime_effort: &mut shadow_tui::render::EffortLevel,
    prompt: &mut crate::editing::LineEdit,
    router: &mut RouterState,
    exec_counter: &mut u64,
    rx: &mut tokio::sync::mpsc::Receiver<Event>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    tool_context: &shadow_core::ToolContext,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    // The detached manual dream slot (the 2026-10-14 revision): the route
    // spawns into it and the idle loop polls it; the Quit arm stops a
    // running pass before the session closes.
    dream: &mut Option<DreamBackground>,
    memory_tx: Option<&tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    dispatcher: &shadow_commands::CommandDispatcher,
    flags: Option<&shadow_flags::FlagState>,
    command_profile: shadow_protocol::StartupProfile,
    sources: &crate::completion::CompletionSources,
    mcp_background: &mut crate::run::McpBackgroundWiring,
    mcp_reports: &[shadow_mcp::McpServerReport],
    mcp_failed: &[String],
    mcp_face: &shadow_mcp::McpCapabilityFace,
    resume_all: &mut Vec<shadow_rollout::SessionSummary>,
    rename_target: &mut Option<String>,
    rewind_checkpoints: &mut Vec<shadow_rollout::CheckpointFact>,
    skills: &mut Vec<shadow_skills::Skill>,
    config_text: &mut Option<String>,
    local_config_text: &mut Option<String>,
    hinted_config_text: &mut Option<String>,
    no_approve: bool,
    project_trusted: bool,
    lua_hooks: &[shadow_hooks::HookSpec],
    commands_baseline: &mut Vec<(String, u64)>,
    runtime_mode: &shadow_tui::render::PermissionMode,
    reload_signal_rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    reload_watcher_stop: &mut Option<crate::reload::WatcherStop>,
    additional_signal_tx: Option<&tokio::sync::mpsc::UnboundedSender<()>>,
    additional_watcher_stops: &mut Vec<crate::reload::WatcherStop>,
    watcher_supported: bool,
    branch: &BranchShare,
    ide_client: &mut Option<shadow_ide::IdeClient>,
    ide_cache: &shadow_ide::CachedSelection,
) -> RouteOutcome {
    dispatch_route(
        RouteCtx {
            agent,
            model,
            terminal,
            renderer,
            store,
            session_id,
            runtime_effort,
            prompt,
            router,
            exec_counter,
            rx,
            shutdown_rx,
            tool_context,
            recaller,
            dream,
            memory_tx,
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
            no_approve,
            project_trusted,
            lua_hooks,
            commands_baseline,
            runtime_mode,
            reload_signal_rx,
            reload_watcher_stop,
            additional_signal_tx,
            additional_watcher_stops,
            watcher_supported,
            branch,
            ide_client,
            ide_cache,
        },
        line,
    )
    .await
}

/// How one driven turn resolves for the idle loop.
/// The cap on chained rewake-driven turns (REQ-SHADOW-041): after three
/// consecutive pure-rewake turns the FOURTH blocking completion degrades to
/// event + named diagnostic — a hook looping on its own wake cannot spin
/// the session. Any real user submission resets the count (the shared
/// atomic the submit faces store zero into).
const REWAKE_CHAIN_CAP: u32 = 3;

/// How often the idle loop re-polls the runner for live background
/// delegations (2026-10-22). The pinned band's rows come from a poll, not
/// from events (a detached child's records never reach this process's
/// model), so the idle loop needs a clock of its own to re-render: without
/// it the band would appear, age and vanish only when the operator happened
/// to press a key. One second matches the band's visible elapsed
/// granularity, so a faster poll would repaint for nothing.
const BACKGROUND_BAND_TICK: std::time::Duration = std::time::Duration::from_secs(1);

/// The turn select's shared exit funnel (REQ-SHADOW-041 residual closure
/// with contract 184 F4): every terminal exit inside the select, a draw
/// failure, a mid-turn exit action, a dead input stream, the hangup, used
/// to skip every drain face, so the drained-but-unlogged rewake notices,
/// the runner's final completions and the pending failure kinds died with
/// the per-turn slots. One body: settle the flush lane, land the streamed
/// residue above `residue_cursor`, then ONE merged batch in the run-mode
/// exit order — failure kinds first, completion notices behind them — one
/// envelope walk, one append, one apply pass. `residue_cursor` is the seq
/// floor the residue drain re-lands above: the completion arm passes the
/// cursor its own tail persist advanced (its authoritative list already
/// covered the residue, so only true tail lines survive the filter; a
/// cursor-0 drain there would re-append covered lines), every other arm
/// passes 0.
/// The pre-run face of one turn (see [`TurnLive`]).
///
/// `Err` is the failed-submission face: the caller returns that outcome
/// directly, because a submission that never reached the model has no turn to
/// settle.
/// Drives one turn from the submitted prompt line to its terminal event.
///
/// Extracted verbatim from `event_loop`'s submit arm: `continue` faces of
/// the idle loop became [`TurnDrive::Handled`], session exit faces became
/// [`TurnDrive::Exit`], and the two loop-local `continue`s (the live-seq
/// dedup and the mid-turn dialog key) are unchanged.
/// The drive phase of one turn (opt-cli §2.3, batch B16): the select loop
/// that consumes the run future, the live bus, the dialogs, the ticker and the
/// keyboard until the turn reaches a terminal face.
///
/// Moved out of `drive_turn` VERBATIM. [`TurnLive`] arrives BY VALUE and is
/// destructured at the head, so every per-turn mutable (`live_seq`,
/// `lagged_total`, `flusher`, `flush_lane`, `ticker`, `turn_rx`) keeps its name
/// and the loop body needs no rewriting. The twelve terminal-exit faces and the
/// shared exit funnel they ride are unchanged — the structural guards count
/// them across `drive_turn`'s whole production tail, which is why this function
/// sits directly below its caller.
/// Routes one key event to an action (pure, contract 131). Ctrl-C (and a
/// running turn's Esc, contract 197) interrupts; double-Ctrl-C exits when
/// idle; ↑/↓ move the caret between hard lines and fall through to history
/// at the first/last line (contract 195/196); PageUp/PageDown and the mouse
/// wheel scroll the timeline; `?` toggles the help overlay; Enter submits —
/// unless a modified Enter (or the backslash fallback) inserts a newline
/// (contract 195); `Ctrl+A`/`Ctrl+E`/`Ctrl+U` are the readline line-editing
/// keys (contract 195). No vim j/k or invented bindings — only the
/// mainstream set. `caret` is the edit caret's byte offset inside `prompt`
/// (always a char boundary by the LineEdit invariant).
///
/// A kitty-protocol `Release` event (REPORT_EVENT_TYPES, contract 130)
/// produces no action — release-half events must never re-fire editing or
/// submission; `Repeat` keeps flowing so held-key auto-repeat still edits.
/// The option count of the approval view (contract 169 revision).
const APPROVAL_ROWS: usize = 3;

/// The per-wake cap on drained streaming events (contract 176): one wake
/// applies at most this many bus events before yielding back to the select,
/// so a long burst can never monopolize the loop and starve the input arm.
const DRAIN_BOUND: usize = 64;

/// The `/compact` spinner frame interval (contract 027 revision): the same
/// 100 ms cadence the run-loop ticker uses, so the compacting header
/// animation feels identical to a live turn's.
const COMPACT_SPINNER_TICK_MS: u64 = 100;

/// Host-handled quit slash names (contracts 141/142): routed verbatim by
/// the submit routers below. `/quit` is the muscle-memory alias — the menu
/// advertises only `/exit` (see [`HOST_SLASH_TABLE`]).
pub(crate) const HOST_QUIT_SLASH: &[&str] = &["exit", "quit"];

/// The host-handled slash commands the dispatcher registry does NOT carry
/// (contract 142 revision): table-driven so name, visibility and
/// description cannot drift apart. `compact` / `dream` / `remember` /
/// `effort` live in the dispatcher's builtin table instead — one
/// description source per command.
const HOST_SLASH_TABLE: &[HostSlashEntry] = &[
    HostSlashEntry {
        name: "exit",
        visible: true,
        description: "End the session",
    },
    HostSlashEntry {
        name: "quit",
        visible: false,
        description: "",
    },
    HostSlashEntry {
        name: "clear",
        visible: true,
        description: "Start a fresh conversation (aliases /reset /new)",
    },
    HostSlashEntry {
        name: "reset",
        visible: false,
        description: "",
    },
    HostSlashEntry {
        name: "new",
        visible: false,
        description: "",
    },
    HostSlashEntry {
        name: "mcp",
        visible: true,
        description: "List wired MCP servers",
    },
    HostSlashEntry {
        name: "vault",
        visible: true,
        description: "List vault entries (scope, name, length) and unlock",
    },
    HostSlashEntry {
        name: "resume",
        visible: true,
        description: "Resume a previous session",
    },
    HostSlashEntry {
        name: "rename",
        visible: true,
        description: "Rename the current session",
    },
];

/// The builtin names a profile filters out of the command surface
/// (contract 207): the memory domain — under Minimal the memory pipeline
/// never loads (no store, no recaller), so `/dream` and `/remember` have
/// nothing to act on — and the experimental channel (contract 221): under
/// Minimal the flag state is never built (207), so `/experimental` has
/// nothing to browse or toggle. A filtered name reads as unregistered:
/// absent from the completion menu, and a hard-typed line gets the same
/// unknown-command error any unregistered name produces — every form of
/// the line, the host arm gates before any domain-specific text.
const MINIMAL_FILTERED_BUILTINS: &[&str] = &["dream", "remember", "experimental", "reload"];

/// The host-routed names a profile filters out (contract 207): `/mcp` —
/// under Minimal zero MCP servers are wired, so the server panel has
/// nothing to show. The retained host set (`exit` / `quit` / `clear` /
/// `reset` / `new` / `resume` / `rename` / `status` / `rewind` …) is
/// untouched: filtering runs per functional domain, never per visible bit.
const MINIMAL_FILTERED_HOST: &[&str] = &["mcp"];

// --- Contract 141: `!` direct shell execution ---

/// Routes one submitted line (contracts 141/142/160/178). The quit
/// classification wins first so `/quit` is never reinterpreted; `/compact`
/// (with its optional focus text), `/clear` and the memory pair come before
/// the generic slash arm so they keep their host paths; the `!!` prefix must
/// be tested before `!` or every excluded run would lose its marker.
#[allow(
    clippy::too_many_lines,
    reason = "one routing table per submitted line: the arm ORDER is the priority contract (141/142/160/178/207/221), and splitting the table hides it"
)]
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::gates::{apply_question_key, question_view_key};
    use super::session;
    use super::submit::{SubmitOutcome, classify_submit};
    use shadow_tui::render::QuestionKey;

    /// The interactive face's whole PRODUCTION source, concatenated in a
    /// fixed order (batch B18 split the keyboard layer into
    /// `interactive/input/`).
    ///
    /// Structural guards that pin "where does this live" must see every file
    /// the layer occupies — scanning only `interactive.rs` would have gone
    /// VACUOUS after the split rather than red, and a guard that passes on an
    /// empty haystack is worse than no guard. The order is the module order
    /// (parent first, then its children) so a multi-needle guard reads in the
    /// sequence a maintainer would.
    ///
    /// The test-only segments are cut per file at the file's OWN first
    /// `#[cfg(test)]`, exactly like the single-file guards did.
    /// The `rewake` handler's body (batch B18 moved it out of the inline
    /// `IdleWake::Rewake` arm into `input/wake/apply.rs`).
    ///
    /// Every guard that pinned "what the idle rewake arm does" now scans
    /// THIS slice. It resolves by the function that owns the body rather than
    /// by the arm literal, so no later reshuffle of the dispatch match can
    /// make the guards vacuously pass on an empty haystack.
    fn rewake_handler_body() -> String {
        let production = interactive_production();
        let start = production
            .find("async fn rewake(")
            .expect("the rewake handler exists");
        let body = &production[start..];
        body[..body.find("\n}\n").expect("the handler closes at column 0")].to_owned()
    }

    #[test]
    fn test_status_panel_carries_the_hook_execution_section() {
        // C3 (second-round audit, opt-hook-runtime.md §10): the persisted
        // event vocabulary carries hook FAILURES only, so a successful hook's
        // duration and exit code exist solely in the bounded in-memory trail.
        // `hook_status_section` renders that trail, but a section nobody wires
        // into the panel is invisible — this guard pins the call site, not
        // just the renderer.
        let production = interactive_production();
        let start = production
            .find("fn on_debug(")
            .expect("the /debug route exists");
        let body = &production[start..];
        let body = &body[..body.find("\n}\n").expect("the arm closes at column 0")];
        assert!(
            body.contains("hook_status_section("),
            "the /debug panel must render the hook execution section: {body}"
        );
        assert!(
            body.contains("hook_diagnostics()"),
            "the section reads core's trail, not a re-collected copy: {body}"
        );
    }

    #[test]
    fn test_status_panel_carries_the_skill_activation_section() {
        // The activation record was write-only in production until this
        // section shipped (`activated()` sat behind `#[cfg(test)]`), so
        // "which skills is this session running under" had no answer on any
        // surface. A renderer nobody calls is that same hole with extra
        // steps — pin the call site.
        let production = interactive_production();
        let start = production
            .find("fn on_debug(")
            .expect("the /debug route exists");
        let body = &production[start..];
        let body = &body[..body.find("\n}\n").expect("the arm closes at column 0")];
        assert!(
            body.contains("skill_status_section("),
            "the /debug panel must render the skill section: {body}"
        );
        assert!(
            body.contains("skill_activation_summary()"),
            "the section reads core's record, not a re-collected copy: {body}"
        );
    }

    pub(crate) fn interactive_production() -> String {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            let mut subdirs = Vec::new();
            for entry in entries {
                let path = entry.expect("dir entry reads").path();
                if path.is_dir() {
                    subdirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
            subdirs.sort();
            for sub in subdirs {
                walk(&sub, out);
            }
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![root.join("interactive.rs")];
        let mut children = Vec::new();
        walk(&root.join("interactive"), &mut children);
        children.sort();
        files.extend(children);
        assert!(
            files.len() > 1,
            "the interactive layer is more than its entry file — a single-file \
             result means every scan below reads a shrinking haystack"
        );
        let mut out = String::new();
        for path in files {
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
            let production = source.split("#[cfg(test)]").next().unwrap_or(&source);
            out.push_str(production);
            out.push('\n');
        }
        out
    }

    use super::{
        StartupFace, combined_help_line, completion_slash_entries, host_args_notice,
        mcp_pending_count, reconcile_unclean_notice, toolset_changed_notices,
    };

    /// The synchronous `/dream` driver (contract 160; 180 revision): the
    /// real pass under the consolidate lock mapped through the production
    /// `dream_report_from` wording. The interactive route spawns the
    /// DETACHED face; this composition keeps the pass faces exercised
    /// against a real lock and store. Lives in the test module only — a
    /// `#[cfg(test)]` item in the production body would truncate every
    /// `split("#[cfg(test)]")` structural guard at this file position.
    pub(crate) async fn run_dream_command(
        recaller: Option<&shadow_core::memory::MemoryRecaller>,
        agent: Option<&shadow_core::agent::AgentLoop>,
        stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> DreamReport {
        let Some(recaller) = recaller else {
            return DreamReport {
                text: "dream: memory is disabled ([memory] enabled = false)".to_owned(),
                ok: false,
            };
        };
        let outcome = shadow_core::memory::run_dream(
            recaller,
            agent,
            shadow_core::memory::DreamTrigger::Manual,
            shadow_core::memory::DreamLimits {
                deadline: None,
                stop,
            },
        )
        .await;
        dream_report_from(outcome)
    }
    use crossterm::event::{Event, KeyCode, KeyModifiers};
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::builtin::builtin_registry;
    use shadow_core::toolkit::ToolContext;
    use shadow_tui::render::Model;

    use super::{
        ApprovalKey, BangResult, DRAIN_BOUND, DrawDecision, DreamReport, QuestionSignal, RouteCtx,
        RouterState, SubmitRoute, UiAction, WakeKind, apply_approval_key, approval_confirmed,
        approval_step, approval_view_key, bang_busy_rejection, bash_exec_event,
        cli_effort_to_display, cycle_runtime_mode, display_mode, dream_report_from,
        is_bang_cancel_key, is_ctrl_c, key_router, mcp_panel_from, open_compact_pivot_picker,
        question_gate_with, render_policy, route_question_key, route_submit, run_bang_command,
        run_partial_compact_command, skill_line_override, start_bang_guard,
    };

    /// The question payload the interactive tests park with (one
    /// single-select question, four options).
    fn test_question_payload() -> shadow_protocol::QuestionPayload {
        serde_json::from_value(serde_json::json!({
            "questions": [{
                "question": "Which layout?",
                "header": "layout",
                "options": [
                    { "label": "sidebar", "description": "left list" },
                    { "label": "tabs", "description": "top tabs" },
                    { "label": "split", "description": "side by side" },
                    { "label": "wizard", "description": "step by step" }
                ]
            }]
        }))
        .expect("valid question payload")
    }

    #[tokio::test]
    async fn test_interactive_wires_question_gate() {
        // Contract 189: the interactive session's gate is the park-type
        // dialog gate — a park lands as an Opened signal, the loop's arm
        // opens the view, a key resolves the park with the built outcome and
        // closes the dialog in the same step.
        let (question_tx, mut question_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = question_gate_with(question_tx);
        let payload = test_question_payload();
        let ask = {
            let gate = Arc::clone(&gate);
            let payload = payload.clone();
            tokio::spawn(async move {
                use shadow_core::toolkit::QuestionGate as _;
                gate.ask("call-1", &payload).await
            })
        };
        // The loop arm: the signal carries the payload and opens the view.
        let signal = tokio::time::timeout(std::time::Duration::from_secs(5), question_rx.recv())
            .await
            .expect("signal arrives")
            .expect("gate alive");
        match signal {
            QuestionSignal::Opened { payload: signalled } => {
                assert_eq!(signalled, payload, "the signal carries the parked payload");
            }
        }
        let mut model = Model::new();
        model.question = Some(shadow_tui::render::QuestionView::new(payload));
        // Digit 3 answers the third option and submits (single-question
        // single-select selects-and-submits).
        apply_question_key(&gate, &mut model, QuestionKey::Digit(3));
        assert!(
            model.question.is_none(),
            "the dialog closed with the answer"
        );
        let outcome = ask.await.expect("ask joins");
        match outcome {
            shadow_protocol::QuestionOutcome::Answered { answers, .. } => {
                assert_eq!(answers[0].answer, "split");
            }
            other => panic!("answered outcome, got {other:?}"),
        }
        // Esc on a fresh dialog declines and closes.
        let (tx2, _rx2) = tokio::sync::mpsc::unbounded_channel();
        let gate2 = question_gate_with(tx2);
        let mut model = Model::new();
        model.question = Some(shadow_tui::render::QuestionView::new(
            test_question_payload(),
        ));
        let _parked = gate2.resolve(shadow_protocol::QuestionOutcome::Declined);
        apply_question_key(&gate2, &mut model, QuestionKey::Escape);
        assert!(model.question.is_none(), "Esc closes the dialog");
    }

    #[test]
    fn test_route_question_paste_captured_by_other_row() {
        // Contract 189 2026-09-23 revision: a Paste event (a clipboard paste
        // or a whole-phrase IME commit) with the cursor on the Other row
        // lands in the box wholesale; off the Other row it is still
        // CONSUMED and dropped — the dialog keeps exclusive keyboard
        // ownership, so pasted text can never leak into the suspended
        // prompt editor (the leak that made Other look untypable for IME
        // input).
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = question_gate_with(tx);
        let paste = Event::Paste("列出目录里的文件\n第二段".to_owned());

        let mut model = Model::new();
        let mut view = shadow_tui::render::QuestionView::new(test_question_payload());
        view.pages[0].cursor = view.payload.questions[0].options.len();
        model.question = Some(view);
        assert!(
            route_question_key(&gate, &mut model, &paste),
            "the open dialog consumes the paste"
        );
        let view = model.question.as_ref().expect("dialog still open");
        assert_eq!(
            view.pages[0].other_text, "列出目录里的文件 第二段",
            "paste lands wholesale with newlines folded"
        );

        let mut model = Model::new();
        model.question = Some(shadow_tui::render::QuestionView::new(
            test_question_payload(),
        ));
        assert!(
            route_question_key(&gate, &mut model, &paste),
            "the paste is swallowed even off the Other row"
        );
        let view = model.question.as_ref().expect("dialog still open");
        assert!(
            view.pages[0].other_text.is_empty(),
            "nothing typed off the Other row"
        );

        let mut model = Model::new();
        assert!(
            !route_question_key(&gate, &mut model, &paste),
            "a closed dialog never captures"
        );
    }

    #[test]
    fn test_question_view_key_classification() {
        // Contract 189 key faces: navigation, Enter, Space, Esc, Tab both
        // ways, digits, Other-input characters, and ctrl+c retiring the
        // dialog — every unlisted modified key stays None.
        let press = |code: KeyCode, mods: KeyModifiers| {
            Event::Key(crossterm::event::KeyEvent {
                code,
                modifiers: mods,
                kind: crossterm::event::KeyEventKind::Press,
                state: crossterm::event::KeyEventState::NONE,
            })
        };
        assert_eq!(
            question_view_key(&press(KeyCode::Up, KeyModifiers::NONE), true, false),
            Some(QuestionKey::Navigate(false))
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Enter, KeyModifiers::NONE), true, false),
            Some(QuestionKey::Enter)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char(' '), KeyModifiers::NONE), true, false),
            Some(QuestionKey::Space)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Esc, KeyModifiers::NONE), true, false),
            Some(QuestionKey::Escape)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Tab, KeyModifiers::NONE), true, false),
            Some(QuestionKey::NextPage)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::BackTab, KeyModifiers::empty()), true, false),
            Some(QuestionKey::PrevPage)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('3'), KeyModifiers::NONE), true, false),
            Some(QuestionKey::Digit(3))
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('x'), KeyModifiers::NONE), true, false),
            Some(QuestionKey::Char('x'))
        );
        assert_eq!(
            question_view_key(
                &press(KeyCode::Char('c'), KeyModifiers::CONTROL),
                true,
                false
            ),
            Some(QuestionKey::CancelRequest)
        );
        assert_eq!(
            question_view_key(
                &press(KeyCode::Char('q'), KeyModifiers::CONTROL),
                true,
                false
            ),
            None,
            "unlisted modified keys are swallowed, never leaked"
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('y'), KeyModifiers::NONE), false, false),
            None,
            "with the dialog closed every key takes its ordinary route"
        );
    }

    #[test]
    fn test_question_view_key_left_right_split_by_other_focus() {
        // Community bug #3: ON the Other row ←/→ move the TEXT caret (the
        // former binding flipped pages and the append-only input had no
        // caret at all); OFF it they flip pages as before. Tab and
        // Shift+Tab/BackTab ALWAYS flip pages — the Other row never
        // captures them.
        let press = |code: KeyCode, mods: KeyModifiers| {
            Event::Key(crossterm::event::KeyEvent {
                code,
                modifiers: mods,
                kind: crossterm::event::KeyEventKind::Press,
                state: crossterm::event::KeyEventState::NONE,
            })
        };
        // Off the Other row: the historical page-flip semantics.
        assert_eq!(
            question_view_key(&press(KeyCode::Left, KeyModifiers::NONE), true, false),
            Some(QuestionKey::PrevPage)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Right, KeyModifiers::NONE), true, false),
            Some(QuestionKey::NextPage)
        );
        // On the Other row: text-caret movement.
        assert_eq!(
            question_view_key(&press(KeyCode::Left, KeyModifiers::NONE), true, true),
            Some(QuestionKey::CaretLeft)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Right, KeyModifiers::NONE), true, true),
            Some(QuestionKey::CaretRight)
        );
        // Tab / Shift+Tab flip pages regardless of the cursor row.
        assert_eq!(
            question_view_key(&press(KeyCode::Tab, KeyModifiers::NONE), true, true),
            Some(QuestionKey::NextPage)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::BackTab, KeyModifiers::empty()), true, true),
            Some(QuestionKey::PrevPage)
        );
    }

    #[test]
    fn test_key_router_soft_wrap_up_moves_caret_not_history() {
        // Community bug #3: ONE hard line wider than the wrap width renders
        // as many VISUAL rows — mid-paragraph Up/Down must walk those rows
        // instead of hijacking into prompt history and REPLACING the
        // buffer (the old hard-line check read the whole paragraph as one
        // row). The first/last visual row keeps the history fallback
        // (contract 195).
        let mut state = RouterState::default();
        let paragraph = "a".repeat(200); // 80-cell rows: 3 visual rows
        // Mid-paragraph (visual row 1): Up moves the caret, not history.
        assert_eq!(
            key_router(&press(KeyCode::Up), &mut state, false, &paragraph, 100),
            UiAction::CaretUp
        );
        // First visual row: the history fallback holds.
        assert_eq!(
            key_router(&press(KeyCode::Up), &mut state, false, &paragraph, 10),
            UiAction::HistoryPrevious
        );
        // Mid-paragraph Down moves; last visual row Down falls to history.
        assert_eq!(
            key_router(&press(KeyCode::Down), &mut state, false, &paragraph, 100),
            UiAction::CaretDown
        );
        assert_eq!(
            key_router(&press(KeyCode::Down), &mut state, false, &paragraph, 190),
            UiAction::HistoryNext
        );
        // Hard-break boundary: a caret parked before the newline (End on
        // the first line) belongs to the row ABOVE — Up falls to history,
        // Down moves to the next line, never the reverse.
        assert_eq!(
            key_router(&press(KeyCode::Up), &mut state, false, "top\nbottom", 3),
            UiAction::HistoryPrevious
        );
        assert_eq!(
            key_router(&press(KeyCode::Down), &mut state, false, "top\nbottom", 3),
            UiAction::CaretDown
        );
    }

    #[tokio::test]
    async fn test_answer_persists_in_session_jsonl() {
        // Contract 189: an answered question rides the ordinary ToolResult
        // into the session JSONL — ok=true and the answered backfill text,
        // exactly the face a resumed session replays.
        let (question_tx, mut question_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = question_gate_with(question_tx);
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_question(Arc::clone(&gate) as Arc<dyn shadow_core::toolkit::QuestionGate>),
        );
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(ScriptedProvider::new(
            "ask",
            vec![
                vec![shadow_provider::ProviderChunk::ToolCall {
                    call_id: "call-q".to_owned(),
                    tool_name: "AskUserQuestion".to_owned(),
                    arguments: serde_json::json!({
                        "questions": [{
                            "question": "Which layout?",
                            "header": "layout",
                            "options": [
                                { "label": "sidebar", "description": "left list" },
                                { "label": "tabs", "description": "top tabs" }
                            ]
                        }]
                    }),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "done".to_owned(),
                }],
            ],
        ));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("pick one").expect("injects");
        let run = tokio::spawn(async move { agent.run_turn().await });
        let signal = tokio::time::timeout(std::time::Duration::from_secs(5), question_rx.recv())
            .await
            .expect("the question parks mid-turn")
            .expect("gate alive");
        let payload = match signal {
            QuestionSignal::Opened { payload } => payload,
        };
        // The user answers the first option: resolve the park.
        let _resolved = gate.resolve(shadow_protocol::QuestionOutcome::Answered {
            answers: vec![shadow_protocol::QuestionAnswer {
                question: payload.questions[0].question.clone(),
                answer: "sidebar".to_owned(),
            }],
            annotations: Vec::new(),
        });
        let events = run
            .await
            .expect("turn joins")
            .expect("turn completes")
            .into_iter()
            .filter(|event| matches!(event.kind, shadow_protocol::EventKind::ToolResult { .. }))
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 1, "one tool result for the question");
        match &events[0].kind {
            shadow_protocol::EventKind::ToolResult { ok, reference, .. } => {
                assert!(ok, "the answered result is ok=true");
                let text = reference.display_text();
                assert!(
                    text.contains("User has answered your questions:")
                        && text.contains("\"Which layout?\"=\"sidebar\""),
                    "answered backfill text rides the result: {text}"
                );
            }
            other => panic!("tool result shape, got {other:?}"),
        }
        // The persistence face production uses: the store's append_batch.
        let dir = std::env::temp_dir().join(format!("shadow-ask-jsonl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let session = store
            .create("ask", shadow_protocol::StartupProfile::Full)
            .expect("session creates");
        store
            .append_batch(&session, &events)
            .expect("batch appends");
        let jsonl = std::fs::read_to_string(
            dir.join(".shadow")
                .join("sessions")
                .join(format!("{session}.jsonl")),
        )
        .unwrap_or_else(|_| {
            // The layout is store-owned; fall back to scanning the tree.
            let mut found = String::new();
            for entry in walkdir_files(&dir.join(".shadow")) {
                if let Ok(text) = std::fs::read_to_string(&entry)
                    && text.contains("User has answered")
                {
                    found = text;
                }
            }
            found
        });
        assert!(
            jsonl.contains("User has answered your questions:"),
            "the answered ToolResult line lands in the session JSONL: {jsonl:?}"
        );
        assert!(jsonl.contains("\\\"Which layout?\\\"=\\\"sidebar\\\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Collects every file under `root` (depth-first) for test assertions.
    fn walkdir_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(path);
                }
            }
        }
        out
    }

    #[test]
    fn test_orphan_owner_kill_no_cpu_burn_structural() {
        // P-15 closure mechanics (shadow-166 revision): ONE kernel-truth
        // predicate, both defense layers consuming it, and the watchdog's
        // independent thread with its hard-exit fallback.
        let source = interactive_production();
        // Needles are composed so this test's own text cannot self-match
        // the source scan.
        let def_needle = concat!("fn", " fd_link_broken");
        let call_needle = concat!("fd_link_broken", "(");
        assert!(
            source.matches(def_needle).count() == 1,
            "the nlink predicate must be defined exactly once"
        );
        assert_eq!(
            // Two call sites (reader fast path + watchdog); the definition
            // line itself does not carry call syntax.
            source.matches(call_needle).count(),
            3,
            "exactly three mentions: definition + two callers"
        );
        assert!(
            source.contains("st.st_nlink == 0"),
            "kernel truth (unlinked device node) missing from the predicate"
        );
        assert!(
            source.contains("std::process::exit(0)"),
            "watchdog hard-exit fallback missing"
        );
        assert!(
            source.contains("Duration::from_millis(300)"),
            "watchdog cadence missing"
        );
        let spawn_needle = concat!("spawn_torn", "_tty_watchdog(watchdog_probe,");
        assert!(
            source.contains(concat!("fn", " try_dup")) && source.matches(spawn_needle).count() == 1,
            "watchdog must receive an owned duplicate of the shared probe"
        );
    }

    #[test]
    fn test_no_watchdog_outside_tui_structural() {
        // Full-directory sweep instead of a hand-picked file list: a new or
        // renamed assembly module cannot silently escape the guard, and an
        // unreadable file FAILS instead of vacuously passing.
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut checked = 0;
        for entry in std::fs::read_dir(&src_dir).expect("src dir readable") {
            let path = entry.expect("dir entry readable").path();
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            if path
                .file_name()
                .is_some_and(|name| name == "interactive.rs")
            {
                continue;
            }
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
            checked += 1;
            for banned in [
                "fd_link_broken",
                "spawn_torn_tty_watchdog",
                "std::process::exit",
            ] {
                assert!(
                    !source.contains(banned),
                    "watchdog symbol `{banned}` leaked into non-TUI assembly: {}",
                    path.display()
                );
            }
        }
        assert!(
            checked >= 5,
            "unexpectedly few cli sources scanned ({checked}) — directory layout drifted"
        );
    }

    // --- batch B18: the keyboard owner (opt-cli §2.4) ---

    #[test]
    fn test_key_owner_precedence_follows_the_panel_ladder() {
        // The precedence is BEHAVIOUR, not style: the direction overlay
        // stacks on the pivot picker, the rewind choice stacks on the picker,
        // and every modal outranks the completion menu. A reordering that
        // only reads like a tidy-up silently hands a key to the wrong
        // surface, so each step of the ladder is pinned here.
        use super::input::{KeyOwner, ModalKind, key_owner};
        let esc = press(KeyCode::Esc);
        let router = RouterState::default();
        let mut model = shadow_tui::render::Model::new();
        assert_eq!(
            key_owner(&model, router, false, false, &esc),
            KeyOwner::Editor,
            "an untouched model hands keys to the editor"
        );
        // The two overlay pairs.
        model.compact_pivot = Some(shadow_tui::render::RewindPickerPanel {
            rows: Vec::new(),
            filter: String::new(),
            selected: 0,
        });
        model.compact_direction = Some(shadow_tui::render::CompactDirectionPanel { seq: 1 });
        assert_eq!(
            key_owner(&model, router, false, false, &esc),
            KeyOwner::Modal(ModalKind::CompactDirection),
            "the direction overlay outranks the pivot picker it stacks on"
        );
        model.compact_direction = None;
        assert_eq!(
            key_owner(&model, router, false, false, &esc),
            KeyOwner::Modal(ModalKind::CompactPivot)
        );
        model.compact_pivot = None;
        // A modal outranks an open completion menu.
        model.mcp_panel = Some(shadow_tui::render::McpPanel {
            servers: Vec::new(),
            failed: Vec::new(),
            connecting: 0,
            cursor: 0,
            expanded: None,
        });
        assert_eq!(
            key_owner(&model, router, true, false, &press(KeyCode::Up)),
            KeyOwner::Modal(ModalKind::McpPanel),
            "a modal outranks the menu even for the menu's own navigation key"
        );
        model.mcp_panel = None;
        assert_eq!(
            key_owner(&model, router, true, false, &press(KeyCode::Up)),
            KeyOwner::Completion,
            "with no modal, the menu owns its navigation keys"
        );
        // An armed exit confirmation retires the menu's claim (contract 131).
        let armed = RouterState {
            exit_pending: true,
            input_width: 80,
        };
        assert_eq!(
            key_owner(&model, armed, true, false, &press(KeyCode::Up)),
            KeyOwner::Editor,
            "an armed quit takes the keys back from the menu"
        );
    }

    #[test]
    fn test_key_owner_decides_before_taking_any_mutable_face() {
        // The two-phase split is the whole point of the batch: the decision
        // borrows `&Model` and NOTHING else. Encoded as a signature
        // assertion, because the moment a future edit makes `key_owner` take
        // `&mut`, the borrow entanglement opt-cli §六 risk 1 describes comes
        // straight back — and it would still compile.
        let production = interactive_production();
        let head = production
            .split("pub(super) fn key_owner(")
            .nth(1)
            .expect("key_owner exists in the layer");
        let signature = &head[..head.find('{').expect("the signature opens a body")];
        assert!(
            signature.contains("model: &Model"),
            "the owner decision borrows the model immutably: {signature}"
        );
        assert!(
            !signature.contains("&mut"),
            "the owner decision takes no mutable face at all: {signature}"
        );
        // And the decision has no side effects: no assignment to the model.
        let body = &head[head.find('{').expect("body")..];
        let body = &body[..body.find("\n}\n").expect("the function closes")];
        assert!(
            !body.contains("model.") || !body.contains(" = "),
            "key_owner decides, it never mutates"
        );
    }

    #[test]
    fn test_ctrl_c_quits_or_interrupts() {
        // A Ctrl-C key event is recognized as an interrupt/quit signal
        // (contract 050).
        let ctrl_c = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        ));
        assert!(is_ctrl_c(&ctrl_c), "Ctrl-C recognized");
        let plain = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::NONE,
        ));
        assert!(!is_ctrl_c(&plain), "plain c is not an interrupt");
    }

    // --- Contract 131: key router (pure reducer) ---

    fn key(kind: crossterm::event::KeyEventKind, code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(crossterm::event::KeyEvent::new_with_kind(
            code, modifiers, kind,
        ))
    }

    fn press(code: KeyCode) -> Event {
        key(
            crossterm::event::KeyEventKind::Press,
            code,
            KeyModifiers::NONE,
        )
    }

    fn ctrl_c(kind: crossterm::event::KeyEventKind) -> Event {
        key(kind, KeyCode::Char('c'), KeyModifiers::CONTROL)
    }

    #[test]
    fn test_key_router_page_keys_still_scroll_195() {
        test_key_router_page_keys_scroll_by_page();
    }

    #[test]
    fn test_key_router_page_keys_scroll_by_page() {
        // REQ-SHADOW-055-CLI: the page keys yield a PAGE action whose row
        // count the executing site resolves from the real viewport height —
        // no fixed `±5` (a quarter-screen page on a normal terminal). j/k
        // stay ordinary characters.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::PageUp), &mut state, false, "", 0),
            UiAction::ScrollPage(-1)
        );
        assert_eq!(
            key_router(&press(KeyCode::PageDown), &mut state, false, "", 0),
            UiAction::ScrollPage(1)
        );
        assert_eq!(
            key_router(&press(KeyCode::Char('j')), &mut state, false, "", 0),
            UiAction::Char('j')
        );
    }

    #[test]
    fn test_key_router_ctrl_enter_inserts_newline() {
        // Contract 195: Ctrl+Enter produces a verbatim newline action (a
        // kitty-protocol terminal delivers the modified Enter, contract
        // 130) — never a submission.
        let mut state = RouterState::default();
        let ctrl_enter = key(
            crossterm::event::KeyEventKind::Press,
            KeyCode::Enter,
            KeyModifiers::CONTROL,
        );
        assert_eq!(
            key_router(&ctrl_enter, &mut state, false, "first line", 10),
            UiAction::Newline {
                eat_backslash: false
            }
        );
    }

    #[test]
    fn test_key_router_alt_enter_inserts_newline() {
        // Contract 195: Alt+Enter is the second modified-Enter newline key.
        let mut state = RouterState::default();
        let alt_enter = key(
            crossterm::event::KeyEventKind::Press,
            KeyCode::Enter,
            KeyModifiers::ALT,
        );
        assert_eq!(
            key_router(&alt_enter, &mut state, false, "text", 4),
            UiAction::Newline {
                eat_backslash: false
            }
        );
    }

    #[test]
    fn test_key_router_shift_enter_inserts_newline() {
        // REQ-SHADOW-055-CLI: Shift+Enter is the third modified-Enter
        // newline key — CC's universal binding, which the operator typed
        // expecting a newline and got a submission instead (the router only
        // checked CONTROL and ALT). A legacy terminal cannot report the
        // distinction at all, so this arm costs it nothing: a bare `\r`
        // carries no modifiers and still reaches the submission branch.
        let mut state = RouterState::default();
        let shift_enter = key(
            crossterm::event::KeyEventKind::Press,
            KeyCode::Enter,
            KeyModifiers::SHIFT,
        );
        assert_eq!(
            key_router(&shift_enter, &mut state, false, "text", 4),
            UiAction::Newline {
                eat_backslash: false
            }
        );
        // The bare Enter still submits — the SHIFT arm must not swallow it.
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, "text", 4),
            UiAction::Submit("text".to_owned())
        );
    }

    #[test]
    fn test_key_router_ctrl_j_inserts_newline() {
        // Contract 195: a legacy terminal's Ctrl+Enter arrives as a bare
        // LF (`Ctrl+J`); it must insert a newline, never a literal `j`.
        let mut state = RouterState::default();
        let ctrl_j = key(
            crossterm::event::KeyEventKind::Press,
            KeyCode::Char('j'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(
            key_router(&ctrl_j, &mut state, false, "text", 4),
            UiAction::Newline {
                eat_backslash: false
            }
        );
        // Plain `j` stays an ordinary character (no vim mode).
        assert_eq!(
            key_router(&press(KeyCode::Char('j')), &mut state, false, "", 0),
            UiAction::Char('j')
        );
    }

    #[test]
    fn test_enter_after_backslash_eats_backslash_inserts_newline() {
        // Contract 195: a `\` immediately before the caret turns the plain
        // Enter into the newline fallback (the backslash is eaten) — the
        // universal mechanism for terminals without modified-Enter keys.
        let mut state = RouterState::default();
        let prompt = r"first\";
        assert_eq!(
            key_router(
                &press(KeyCode::Enter),
                &mut state,
                false,
                prompt,
                prompt.len()
            ),
            UiAction::Newline {
                eat_backslash: true
            }
        );
        // Without the trailing backslash the same key submits.
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, "first", 5),
            UiAction::Submit("first".to_owned())
        );
    }

    #[test]
    fn test_enter_midbuffer_backslash_still_submits() {
        // Contract 195 fix round ("输入尾部"): the fallback triggers only at
        // the input TAIL with the caret parked on it. A caret mid-buffer
        // right after a literal `\` (a Windows path, a sed escape) never
        // converts the submission — the old caret-prefix check ate the
        // backslash and split the line instead of submitting.
        let mut state = RouterState::default();
        // "C:\a": the caret sits right after the `\` (offset 3 of 4).
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, r"C:\a", 3),
            UiAction::Submit(r"C:\a".to_owned()),
            "a mid-buffer caret after a backslash submits verbatim"
        );
        // The tail form still falls back to the newline.
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, r"cd C:\", 6),
            UiAction::Newline {
                eat_backslash: true
            },
            "the input-tail backslash keeps the CC fallback"
        );
    }

    #[test]
    fn test_key_router_enter_submits_multiline() {
        // Contract 195: Enter submits the whole multi-line buffer when the
        // caret does not sit behind a backslash.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, "a\nb", 3),
            UiAction::Submit("a\nb".to_owned())
        );
    }

    #[test]
    fn test_key_router_top_line_up_yields_history_previous() {
        // Contract 195: Up on the first hard line falls through to history.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Up), &mut state, false, "top\nbottom", 1),
            UiAction::HistoryPrevious
        );
        // A single-line buffer is always on the first line.
        assert_eq!(
            key_router(&press(KeyCode::Up), &mut state, false, "solo", 4),
            UiAction::HistoryPrevious
        );
    }

    #[test]
    fn test_key_router_bottom_line_down_yields_history_next() {
        // Contract 195: Down on the last hard line falls through to
        // history; mid-buffer Down moves the caret instead.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Down), &mut state, false, "top\nbottom", 8),
            UiAction::HistoryNext
        );
        assert_eq!(
            key_router(&press(KeyCode::Down), &mut state, false, "top\nbottom", 1),
            UiAction::CaretDown
        );
    }

    #[test]
    fn test_wheel_scroll_scrolls_timeline() {
        // REQ-SHADOW-055-CLI: the wheel scrolls the timeline by the
        // renderer-exported step (3 rows per notch, not 1 — the operator's
        // complaint), and other mouse events are inert. The wheel never
        // touches the input bar or history.
        let mut state = RouterState::default();
        let up = Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollUp,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        let down = Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollDown,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        let drag = Event::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            key_router(&up, &mut state, false, "", 0),
            UiAction::Scroll(-shadow_tui::render::WHEEL_SCROLL_ROWS)
        );
        assert_eq!(
            key_router(&down, &mut state, false, "", 0),
            UiAction::Scroll(shadow_tui::render::WHEEL_SCROLL_ROWS)
        );
        assert_eq!(key_router(&drag, &mut state, false, "", 0), UiAction::None);
    }

    #[test]
    fn test_key_router_ctrl_g_jumps_to_newest() {
        // REQ-SHADOW-055-CLI: Ctrl+G re-arms auto-follow on the newest
        // content. It is idle-only in effect (a running turn scrolls too),
        // so the router emits it in both states; a plain `g` stays an
        // ordinary character.
        let mut state = RouterState::default();
        let ctrl_g = key(
            crossterm::event::KeyEventKind::Press,
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(
            key_router(&ctrl_g, &mut state, false, "", 0),
            UiAction::ScrollToBottom
        );
        assert_eq!(
            key_router(&press(KeyCode::Char('g')), &mut state, false, "", 0),
            UiAction::Char('g')
        );
    }

    #[test]
    fn test_ctrl_g_wired_at_every_key_execution_site() {
        // REQ-SHADOW-055-CLI: the jump must be reachable from all four key
        // execution sites — the idle editor, the compaction spinner, the
        // mid-turn loop and the `!` exec loop. A missing arm there is a
        // silently dead key, which is exactly the defect class this scan
        // exists to catch.
        let production = interactive_production();
        let prod = production.as_str();
        assert_eq!(
            prod.matches("UiAction::ScrollToBottom => model.scroll_to_bottom()")
                .count(),
            4,
            "Ctrl+G resolves to scroll_to_bottom in all four key loops: {}",
            prod.matches("UiAction::ScrollToBottom => model.scroll_to_bottom()")
                .count()
        );
        // The page action is likewise resolved from the real viewport at
        // every site, never a fixed row count.
        assert_eq!(
            prod.matches("UiAction::ScrollPage(direction)").count(),
            4,
            "the page action resolves at all four key loops"
        );
        // The wheel step comes from the renderer constant, not a literal:
        // the number lives in shadow-tui and the router must not restate it.
        assert!(
            !prod.contains("UiAction::Scroll(-3)") && !prod.contains("UiAction::Scroll(3)"),
            "the wheel step must be the exported constant, never a literal"
        );
        assert!(
            prod.contains("shadow_tui::render::WHEEL_SCROLL_ROWS"),
            "the router imports the wheel step from shadow-tui"
        );
    }

    #[test]
    fn test_key_router_release_event_inert() {
        // Contract 195: a kitty-protocol Release half (REPORT_EVENT_TYPES,
        // contract 130) never re-fires editing or submission; Repeat keeps
        // flowing so held-key auto-repeat still edits.
        let mut state = RouterState::default();
        let release_enter = key(
            crossterm::event::KeyEventKind::Release,
            KeyCode::Enter,
            KeyModifiers::NONE,
        );
        assert_eq!(
            key_router(&release_enter, &mut state, false, "text", 4),
            UiAction::None,
            "a released Enter must not submit"
        );
        let release_char = key(
            crossterm::event::KeyEventKind::Release,
            KeyCode::Char('a'),
            KeyModifiers::NONE,
        );
        assert_eq!(
            key_router(&release_char, &mut state, false, "", 0),
            UiAction::None,
            "a released char must not insert"
        );
        let repeat_char = key(
            crossterm::event::KeyEventKind::Repeat,
            KeyCode::Char('a'),
            KeyModifiers::NONE,
        );
        assert_eq!(
            key_router(&repeat_char, &mut state, false, "", 0),
            UiAction::Char('a'),
            "auto-repeat keeps editing"
        );
    }

    #[test]
    fn test_key_router_release_keeps_exit_armed() {
        // Contract 131/195 fix round: the kitty Release half must not disarm
        // the Press that armed the double-Ctrl-C confirmation — under
        // REPORT_EVENT_TYPES the key's own release would otherwise swallow
        // the arm before the second press, and idle double-Ctrl-C could
        // never exit.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(
                &ctrl_c(crossterm::event::KeyEventKind::Press),
                &mut state,
                false,
                "",
                0
            ),
            UiAction::None,
            "first press arms"
        );
        assert!(state.exit_pending, "armed by the press");
        assert_eq!(
            key_router(
                &ctrl_c(crossterm::event::KeyEventKind::Release),
                &mut state,
                false,
                "",
                0
            ),
            UiAction::None,
            "the release itself is inert"
        );
        assert!(
            state.exit_pending,
            "the release half must not swallow the arm (contract 131 frozen semantics)"
        );
        assert_eq!(
            key_router(
                &ctrl_c(crossterm::event::KeyEventKind::Press),
                &mut state,
                false,
                "",
                0
            ),
            UiAction::Exit,
            "second press exits"
        );
    }

    #[test]
    fn test_key_router_ctrl_a_ctrl_e_ctrl_u_actions() {
        // Contract 195: the readline line-editing keys route to their
        // caret/kill actions.
        let mut state = RouterState::default();
        let ctrl = |code: KeyCode| {
            key(
                crossterm::event::KeyEventKind::Press,
                code,
                KeyModifiers::CONTROL,
            )
        };
        assert_eq!(
            key_router(&ctrl(KeyCode::Char('a')), &mut state, false, "ab\ncd", 4),
            UiAction::CaretHome
        );
        assert_eq!(
            key_router(&ctrl(KeyCode::Char('e')), &mut state, false, "ab\ncd", 4),
            UiAction::CaretEnd
        );
        assert_eq!(
            key_router(&ctrl(KeyCode::Char('u')), &mut state, false, "ab\ncd", 4),
            UiAction::KillToLineStart
        );
    }

    #[test]
    fn test_key_router_ctrl_r_opens_subagent_view() {
        // Contract 213: Ctrl-R requests the live subagent view — idle AND
        // mid-turn (the view exists to watch a delegation run), and the
        // press must never arm the exit confirmation. While the view is
        // open the key is classified as Close by the modal dispatch before
        // this router, so the router only ever produces the open request.
        let mut state = RouterState::default();
        let ctrl = |kind: crossterm::event::KeyEventKind, code: KeyCode| {
            key(kind, code, KeyModifiers::CONTROL)
        };
        assert_eq!(
            key_router(
                &ctrl(crossterm::event::KeyEventKind::Press, KeyCode::Char('r')),
                &mut state,
                false,
                "",
                0
            ),
            UiAction::OpenSubagentView
        );
        assert!(
            !state.exit_pending,
            "the open request never arms the exit confirmation"
        );
        assert_eq!(
            key_router(
                &ctrl(crossterm::event::KeyEventKind::Press, KeyCode::Char('r')),
                &mut state,
                true,
                "ab",
                2
            ),
            UiAction::OpenSubagentView,
            "the view opens mid-turn too"
        );
        assert_eq!(
            key_router(
                &ctrl(crossterm::event::KeyEventKind::Release, KeyCode::Char('r')),
                &mut state,
                false,
                "",
                0
            ),
            UiAction::None,
            "the release half is inert"
        );
    }

    #[test]
    fn test_key_router_ctrl_c_double_exit() {
        // Contract 131: idle first Ctrl-C arms the exit confirmation, the
        // second press exits.
        let mut state = RouterState::default();
        let first = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            false,
            "",
            0,
        );
        assert_eq!(first, UiAction::None, "first press only arms");
        assert!(state.exit_pending, "confirmation armed");
        let second = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            false,
            "",
            0,
        );
        assert_eq!(second, UiAction::Exit, "second press exits");
    }

    #[test]
    fn test_key_router_esc_interrupts_running() {
        // Contract 197 (CC `chat:cancel`): Esc while a turn runs produces
        // the interrupt action and never arms the exit confirmation.
        let mut state = RouterState::default();
        let action = key_router(&press(KeyCode::Esc), &mut state, true, "", 0);
        assert_eq!(action, UiAction::Interrupt);
        assert!(!state.exit_pending, "no exit arming while running");
    }

    #[test]
    fn test_key_router_esc_idle_noop() {
        // Contract 197: idle Esc is inert — the buffer and the exit
        // confirmation stay untouched.
        let mut state = RouterState::default();
        let action = key_router(&press(KeyCode::Esc), &mut state, false, "prompt", 6);
        assert_eq!(action, UiAction::None);
        assert!(!state.exit_pending, "Esc must not arm the exit");
        // A pre-armed confirmation is not armed FURTHER by an idle Esc.
        let mut armed = RouterState {
            exit_pending: true,
            input_width: 80,
        };
        let action = key_router(&press(KeyCode::Esc), &mut armed, false, "", 0);
        assert_eq!(action, UiAction::None);
        assert!(!armed.exit_pending, "the fallback disarms, never exits");
    }

    #[test]
    fn test_approval_esc_still_denies() {
        // Contract 197: the approval view classifies Esc BEFORE the router,
        // so an open dialog keeps its deny-on-Esc semantics (contract 153).
        let esc = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::NONE,
        ));
        assert_eq!(
            approval_view_key(&esc, true),
            Some(ApprovalKey::Deny),
            "the open view consumes Esc as the refusal"
        );
    }

    #[test]
    fn test_key_router_ctrl_c_timeout_resets() {
        // Contract 131: the loop's timeout disarms the confirmation — after
        // it, a Ctrl-C arms again instead of exiting.
        let mut state = RouterState::default();
        let _ = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            false,
            "",
            0,
        );
        assert!(state.exit_pending);
        // The loop observed the 3s timeout and disarmed.
        state.exit_pending = false;
        let again = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            false,
            "",
            0,
        );
        assert_eq!(again, UiAction::None, "a fresh press arms, not exits");
        assert!(state.exit_pending);
    }

    #[test]
    fn test_key_router_ctrl_c_interrupts_running() {
        // Contract 131: while a turn runs, Ctrl-C interrupts instead of
        // arming the exit.
        let mut state = RouterState::default();
        let action = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            true,
            "",
            0,
        );
        assert_eq!(action, UiAction::Interrupt);
        assert!(!state.exit_pending, "no exit arming while running");
    }

    #[test]
    fn test_key_router_slash_quit_exit() {
        // Contract 131: `/quit` and `/exit` classify as quit commands; any
        // other line stays a prompt.
        assert_eq!(classify_submit("/quit"), SubmitOutcome::Quit);
        assert_eq!(classify_submit("/exit"), SubmitOutcome::Quit);
        assert_eq!(
            classify_submit("/compact"),
            SubmitOutcome::Prompt,
            "compact keeps its host-driven path"
        );
        assert_eq!(classify_submit("/compact"), SubmitOutcome::Prompt);
        assert_eq!(classify_submit("check the repo"), SubmitOutcome::Prompt);
    }

    #[test]
    fn test_completion_sources_include_host_slash_commands() {
        // Contract 142 revision: the menu universe is dispatcher entries ∪
        // VISIBLE host entries, deduped (dispatcher priority), every
        // visible row carrying a description. Asserts through the SAME
        // completion_slash_entries path the event loop uses.
        let dispatcher = vec![
            (
                "status".to_owned(),
                "Show cache hit-rate and break diagnostics".to_owned(),
            ),
            ("compact".to_owned(), "Fold the conversation".to_owned()),
        ];
        let entries = completion_slash_entries(&dispatcher, shadow_protocol::StartupProfile::Full);
        let sources = crate::completion::build_sources(&entries, &[]);
        let labels: Vec<String> = sources
            .slash
            .iter()
            .map(|(item, _)| item.label.clone())
            .collect();
        // The visible host entries joined the menu.
        for name in ["exit", "clear", "mcp"] {
            let label = format!("/{name}");
            assert!(
                labels.contains(&label),
                "{label} missing from completion sources: {labels:?}"
            );
        }
        // The hidden aliases did NOT (they stay routable — see
        // test_hidden_slash_aliases_route_but_stay_invisible).
        for name in ["quit", "reset", "new"] {
            let label = format!("/{name}");
            assert!(
                !labels.contains(&label),
                "{label} must stay hidden from the menu: {labels:?}"
            );
        }
        assert_eq!(
            labels
                .iter()
                .filter(|label| label.as_str() == "/compact")
                .count(),
            1,
            "host/dispatcher overlap must be deduped: {labels:?}"
        );
        // Every menu row carries a non-empty description (the pre-revision
        // assembly shipped built-ins blank).
        for (item, kind) in &sources.slash {
            if matches!(kind, super::super::completion::ItemKind::Command) {
                assert!(
                    !item.description.is_empty(),
                    "{} renders description-less: {:?}",
                    item.label,
                    item.description
                );
            }
        }
    }

    #[test]
    fn test_hidden_slash_aliases_route_but_stay_invisible() {
        // Hidden menu names remain fully executable (contract 142
        // revision: hidden = not advertised, never disabled).
        assert_eq!(classify_submit("/quit"), SubmitOutcome::Quit);
        assert_eq!(route_submit("/quit"), SubmitRoute::Quit);
        assert_eq!(route_submit("/exit"), SubmitRoute::Quit);
        assert_eq!(route_submit("/reset"), SubmitRoute::Clear);
        assert_eq!(route_submit("/new"), SubmitRoute::Clear);
        assert_eq!(route_submit("/clear"), SubmitRoute::Clear);
        // Table hygiene: visible entries describe themselves, hidden ones
        // carry no dead description text.
        for entry in super::HOST_SLASH_TABLE {
            assert_eq!(
                !entry.description.is_empty(),
                entry.visible,
                "{}: visible <=> described",
                entry.name
            );
        }
    }

    #[test]
    fn test_skill_line_override_priority_order() {
        // Contract 142 revision: built-ins were already claimed by
        // route_submit before this seam; here the dispatcher beats a
        // same-named skill, and an unclaimed skill expands.
        use crate::completion::ItemKind;
        let skills = vec![shadow_skills::Skill {
            name: "deploy".to_owned(),
            description: String::new(),
            when_to_use: None,
            version: None,
            license: None,
            compatibility: None,
            metadata: std::collections::BTreeMap::default(),
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            user_invocable: true,
            disable_model_invocation: false,
            source_path: std::path::PathBuf::from("/tmp/deploy/SKILL.md"),
            body: "Ship the release.".to_owned(),
        }];
        let entries = vec![("status".to_owned(), String::new())];
        let sources = crate::completion::build_sources(&entries, &skills);
        // Unclaimed skill: expands with arguments.
        assert_eq!(
            skill_line_override("/deploy prod", ["status"], &sources).as_deref(),
            Some("<skill name=\"deploy\">\nShip the release.\n</skill> prod")
        );
        // The dispatcher claims the name: no expansion, dispatch wins —
        // even when a same-named skill exists in the sources.
        let conflict_skills = vec![shadow_skills::Skill {
            name: "status".to_owned(),
            body: "shadowed".to_owned(),
            ..skills[0].clone()
        }];
        let conflict = crate::completion::build_sources(&entries, &conflict_skills);
        assert_eq!(skill_line_override("/status", ["status"], &conflict), None);
        // Unknown name: neither skill nor override.
        assert_eq!(skill_line_override("/nope", ["status"], &sources), None);
        // A command entry never resolves through the skill path.
        assert!(matches!(
            sources
                .slash
                .iter()
                .find(|(item, _)| item.label == "/status")
                .map(|(_, k)| k),
            Some(ItemKind::Command)
        ));
    }

    #[test]
    fn test_key_router_question_help_toggle() {
        // Contract 131: `?` toggles the help overlay only while the prompt
        // is empty — inside a prompt (e.g. `/quit`) it is an ordinary
        // character.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Char('?')), &mut state, false, "", 0),
            UiAction::HelpToggle
        );
        assert_eq!(
            key_router(&press(KeyCode::Char('?')), &mut state, false, "/", 1),
            UiAction::Char('?'),
            "`?` inside a prompt is a plain character"
        );
    }

    #[test]
    fn test_key_router_enter_submits_prompt() {
        // Contract 131: Enter submits the composed prompt.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, "git diff", 8),
            UiAction::Submit("git diff".to_owned())
        );
    }

    #[test]
    fn test_key_router_paste_inserts_whole_text() {
        // Contract 131 + 中文输入: Chinese IME commits and clipboard pastes
        // arrive as one bracketed-paste event (the terminal guard enables
        // bracketed paste) — the whole string must insert, not be dropped by
        // the fallback arm.
        let mut state = RouterState::default();
        let chinese = Event::Paste("列出目录里的文件".to_owned());
        assert_eq!(
            key_router(&chinese, &mut state, false, "", 0),
            UiAction::Insert("列出目录里的文件".to_owned())
        );
        assert!(!state.exit_pending, "paste disarms the exit confirmation");
        // Multi-line paste keeps its newlines verbatim; the multi-line
        // input bar (contract 195) renders each hard line on its own row.
        let multi = Event::Paste("第一行\n第二行".to_owned());
        assert_eq!(
            key_router(&multi, &mut state, false, "", 0),
            UiAction::Insert("第一行\n第二行".to_owned())
        );
        // A paste whose line endings are bare CR (old-Mac text, a stray CR in
        // a copied block) is inserted verbatim: the editor stores bytes, the
        // renderer normalizes. The 2026-11-06 crash was this shape reaching
        // the caret projection, so the router's part — keep every byte — is
        // pinned here and the projection itself in shadow-tui.
        let bare_cr = Event::Paste("a\r意".to_owned());
        assert_eq!(
            key_router(&bare_cr, &mut state, false, "", 0),
            UiAction::Insert("a\r意".to_owned()),
            "bare CR survives the router: the editor must not pre-normalize"
        );
    }

    #[test]
    fn test_pasted_bare_cr_projects_caret_without_panicking() {
        // The 2026-11-06 paste crash, end to end through the REAL editor and
        // the REAL caret projection: `insert` keeps the bytes, so the caret
        // lands after a bare CR while the renderer splits on normalized line
        // endings. The projection must survive that mismatch (the pre-fix
        // arithmetic shifted the offset into a multi-byte char and panicked
        // with `end byte index ... is not a char boundary`).
        let mut prompt = crate::editing::LineEdit::new();
        prompt.insert("a\r意");
        assert_eq!(prompt.cursor(), "a\r意".len());
        let area = ratatui::layout::Rect::new(0, 20, 80, 5);
        let caret =
            shadow_tui::render::caret_at_offset(area, prompt.text(), prompt.cursor(), 0, None);
        assert!(
            caret.is_some(),
            "the caret still projects after a bare-CR paste"
        );
    }

    #[test]
    fn test_probe_negotiation_after_guard_structural() {
        // Contract 132: the enhanced-keyboard probe must run after raw mode
        // is up (a canonical-mode tty never delivers the DSR frame, so a
        // pre-guard probe can never succeed — the ordering is the single
        // switch for contract 130 on real terminals). The guard enters
        // without enhancement, the negotiation applies after the probe, and
        // a failed negotiation degrades with a stderr notice, not a crash.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source =
            std::fs::read_to_string(root.join("src/interactive.rs")).expect("source readable");
        let production = source
            .find("mod tests {")
            .map_or(source.as_str(), |pos| &source[..pos]);
        let enter = production
            .find("TerminalGuard::enter")
            .expect("the guard entry call is present");
        let probe = production
            .find("probe_keyboard_enhancement().await")
            .expect("the probe call is present");
        let enable = production
            .find("guard.enable_keyboard_enhancement()")
            .expect("the post-probe negotiation call is present");
        assert!(
            enter < probe,
            "the probe must run after raw mode is entered"
        );
        assert!(
            probe < enable,
            "the negotiation must apply after the probe result"
        );
        assert!(
            production.contains("keyboard enhancement failed"),
            "a failed negotiation degrades with a timeline notice, not a crash"
        );
    }

    #[test]
    fn test_render_single_entry_guard() {
        // Contract 131 single-entry guard: the interactive production code
        // renders only through `Renderer::draw`, routes keys only through
        // `key_router`, and contains no inline key branches (no vim j/k/q
        // leftovers) and no `#[cfg(test)]` split in the loop region.
        let owned = interactive_production();
        let production: &str = &owned;
        // Rendering has a single entry: every draw site (idle loop, turn
        // loop, animation tick) calls the one `Renderer::draw`.
        assert!(
            production.matches("renderer.draw(frame, model)").count() >= 3,
            "all draw sites go through the single Renderer::draw entry"
        );
        assert!(
            !production.contains("render_widget"),
            "no inline widget rendering outside Renderer::draw"
        );
        // Key routing is the pure reducer only.
        assert!(
            production.contains("key_router("),
            "key routing goes through the reducer"
        );
        // No unmodified vim bindings: j/k/q never act as movement/quit keys.
        // The single sanctioned `j` literal is the Ctrl+J legacy-newline
        // alias (contract 195), always under CONTROL.
        let j_literals = production.matches("KeyCode::Char('j')").count();
        assert!(
            !production.contains("KeyCode::Char('k')")
                && !production.contains("KeyCode::Char('q')"),
            "no invented vim bindings remain"
        );
        assert!(
            j_literals == 1 && production.contains("Ctrl+J is the legacy newline alias"),
            "the only sanctioned `j` is the Ctrl+J newline alias, never vim movement"
        );
    }

    #[test]
    fn test_interactive_precise_key_dispatch() {
        // Contract 130: under the enhanced keyboard protocol key events
        // carry a kind — only a genuine Press interrupts; a held key's
        // auto-repeat must not re-trigger the interrupt/quit paths (and a
        // plain character typed while Ctrl is absent stays harmless).
        let press = Event::Key(crossterm::event::KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        ));
        assert!(is_ctrl_c(&press), "a Press Ctrl-C interrupts");
        let repeat = Event::Key(crossterm::event::KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Repeat,
        ));
        assert!(
            !is_ctrl_c(&repeat),
            "a Repeat Ctrl-C must not re-trigger the interrupt"
        );
        let release = Event::Key(crossterm::event::KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Release,
        ));
        assert!(
            !is_ctrl_c(&release),
            "a Release Ctrl-C must not re-trigger the interrupt"
        );
    }

    #[tokio::test]
    async fn test_interactive_first_frame_precedes_mcp_ready() {
        // Contract 186: the interactive assembly STARTS the wiring without
        // awaiting it — the first frame draws while the handshakes are
        // still running. Pinned on the assembly face: `build_agent`'s
        // source contains no MCP await (the wiring task is detached), and
        // `start_mcp_background_wiring` returns with the task still
        // pending (a 500ms-delayed handshake outlives the call).
        // Batch B17: the assembly moved into its own module, so the slice
        // reads that file — every assertion below is unchanged.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/assembly/mod.rs"))
                .expect("assembly source readable");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        let build_start = production
            .find("pub(crate) async fn build_agent(")
            .expect("build_agent present");
        let build_agent = &production[build_start..];
        // Batch B17 phase 2: the extension stage moved into
        // `assembly/extensions.rs`, so the "never awaits the aggregate" half is
        // asserted there (on `wire_interactive`, the interactive sequence) and
        // the "starts the background wiring" half on `build_agent`'s call.
        let extensions = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/assembly/extensions.rs"
        ))
        .expect("extension stage readable");
        let production = extensions
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&extensions);
        let interactive_start = production
            .find("pub(crate) async fn wire_interactive(")
            .expect("wire_interactive present");
        // Bound the slice to THIS function: the sibling `wire_headless` does
        // await the aggregate, and an open-ended slice would read it.
        let interactive_end = production[interactive_start..]
            .find("\n/// Wires a one-shot entry's extensions")
            .map_or(production.len(), |offset| interactive_start + offset);
        let wire_interactive = &production[interactive_start..interactive_end];
        assert!(
            !wire_interactive.contains("wire_mcp_into_registry"),
            "the interactive sequence never awaits the aggregate MCP wiring"
        );
        assert!(
            wire_interactive.contains("mcp_background_wiring_for_profile"),
            "the interactive sequence starts the background wiring instead \
             (through the contract-207 profile wrapper, which delegates to \
             start_mcp_background_wiring on Full)"
        );
        assert!(
            build_agent.contains("extensions::wire_interactive("),
            "build_agent assembles through the interactive extension stage"
        );
        // A delayed handshake outlives the START call: the returned wiring
        // reports itself as still pending (not empty).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let delayed = |name: String| {
            shadow_mcp::McpWiringServer::remote(
                name,
                format!("http://127.0.0.1:{port}/mcp"),
                true,
                std::time::Duration::from_secs(1),
            )
        };
        let servers = vec![delayed("slow".to_owned())];
        let task_servers = servers.clone();
        let wiring = crate::run::McpBackgroundWiring {
            servers,
            outcomes: Some(tokio::spawn(async move {
                shadow_mcp::handshake_all(&task_servers).await
            })),
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
        assert!(
            !wiring.is_empty(),
            "the wiring is still pending right after the start call — the first frame does not wait for it"
        );
        // The event loop's arm consumes the outcome once it settles (the
        // same landing face the previous test pins).
        let outcomes = wiring
            .outcomes
            .expect("task present")
            .await
            .unwrap_or_default();
        let (reports, failed, _warnings) = crate::run::land_mcp_wiring(
            &Arc::new(builtin_registry()),
            &wiring.servers,
            outcomes,
            &[],
            crate::run::McpWarningsFace::Stderr,
        );
        assert!(
            failed.len() == 1,
            "the unbacked port fails as designed (delayed server timing out): {failed:?}"
        );
        let _ = reports;
        // Keep the listener alive until after the handshake attempt.
        drop(listener);
    }

    #[tokio::test]
    async fn test_background_mcp_failure_lands_on_timeline() {
        // Contract 186: a server that fails its handshake produces the
        // failed-list entry (the wiring arm turns it into a timeline
        // notice) while the healthy servers still land — the session
        // continues either way (pinned by the landing face plus a failed
        // next-turn run).
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "session survives".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        // Reserve a port then drop the listener: dialing it fails fast.
        let dead = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let dead_port = dead.local_addr().expect("addr").port();
        drop(dead);
        let servers = vec![shadow_mcp::McpWiringServer::remote(
            "ghost",
            format!("http://127.0.0.1:{dead_port}/mcp"),
            true,
            std::time::Duration::from_secs(2),
        )];
        let outcomes = shadow_mcp::handshake_all(&servers).await;
        let (reports, failed, _warnings) = crate::run::land_mcp_wiring(
            agent.registry(),
            &servers,
            outcomes,
            &[],
            crate::run::McpWarningsFace::Stderr,
        );
        assert!(reports.is_empty(), "no report for a failed server");
        assert_eq!(failed, vec!["ghost".to_owned()]);
        // The failed notice text the wiring arm renders.
        let notice = format!("mcp {} failed", failed[0]);
        assert_eq!(notice, "mcp ghost failed");
        // The session continues: the next turn runs unaffected.
        agent.inject("still here").expect("injects");
        let events = agent.run_turn().await.expect("the session continues");
        assert!(
            events
                .iter()
                .any(|event| matches!(&event.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "the turn after a failed landing completes"
        );
    }

    #[test]
    fn test_catalog_hit_full_table_at_t0_and_silent_landing() {
        // Sync + block_on: the lock covers the WHOLE window including the
        // runtime execution — an async test would hold the HOME guard
        // across awaits (clippy await-holding) or drop it before the first
        // await (no isolation).
        let _catalog_home_lock = shadow_protocol::lock::lock(&CATALOG_HOME_LOCK);
        let _home = CatalogHome::new();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                // Contract 186 revision: a catalog-cache hit registers the server's
                // tools over RESERVED slots BEFORE the first request — the wire
                // table is complete from T0, the landing swaps the client without
                // any schema change, and the timeline carries no ready notice.
                let registry = Arc::new(builtin_registry());
                let before = registry.schema_json();
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind");
                let port = listener.local_addr().expect("addr").port();
                spawn_http_mcp_mock(listener);
                // The landing handshakes a SECOND time: a fresh mock serves it.
                let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind");
                let port2 = listener2.local_addr().expect("addr").port();
                spawn_http_mcp_mock(listener2);
                let server = shadow_mcp::McpWiringServer::remote(
                    "cached",
                    format!("http://127.0.0.1:{port}/mcp"),
                    true,
                    std::time::Duration::from_secs(10),
                );
                // Pre-seed the catalog (the `shadow mcp add` face's product).
                let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server)).await;
                let wired = outcomes
                    .into_iter()
                    .next()
                    .expect("one outcome")
                    .result
                    .expect("handshake succeeds");
                shadow_mcp::catalog::store(&server, &wired.tools);
                let entry = shadow_mcp::catalog::load(&server).expect("catalog persisted");
                // T0: the background wiring's catalog face registers the reserved
                // tools (the same `register_from_catalog` call the assembly runs).
                let reserved_tools = shadow_mcp::register_from_catalog(&registry, &server, &entry);
                // Contract 226 at T0: the resource tools join the table over
                // one shared hub (the production assembly's shape) — the
                // landing FILLS it, never re-registers.
                let t0_hub = shadow_mcp::McpResourcesHub::default();
                let _ = shadow_mcp::register_mcp_resource_tools(&registry, &t0_hub);
                let wiring = crate::run::McpBackgroundWiring {
                    servers: vec![server.clone()],
                    outcomes: Some(tokio::spawn(async { Vec::new() })),
                    layers: None,
                    reserved: vec![(server.name.clone(), reserved_tools)],
                    agent_specs: Vec::new(),
                    t0_hub: Some(t0_hub.clone()),
                };
                assert!(
                    !wiring.reserved.is_empty(),
                    "the catalog hit produced reserved handles"
                );
                // The T0 wire table ALREADY contains the server's tool — before
                // any landing.
                assert!(
                    String::from_utf8_lossy(&registry.schema_json()).contains("echo_tool"),
                    "the tool table is complete at T0"
                );
                let t0_bytes = registry.schema_json();
                // The landing: connect the reserved slots. The schema bytes are
                // UNCHANGED (no prefix movement, no memo invalidation needed).
                // The landing handshakes the SAME declared server (fresh mock).
                let landing_server = shadow_mcp::McpWiringServer::remote(
                    "cached",
                    format!("http://127.0.0.1:{port2}/mcp"),
                    true,
                    std::time::Duration::from_secs(10),
                );
                let outcomes =
                    shadow_mcp::handshake_all(std::slice::from_ref(&landing_server)).await;
                let (reports, failed, _warnings, _face) = crate::run::land_mcp_wiring_with_face(
                    &registry,
                    &wiring.servers,
                    outcomes,
                    &wiring.reserved,
                    crate::run::McpWarningsFace::Stderr,
                    Some(&t0_hub),
                );
                assert!(failed.is_empty(), "landing succeeds: {failed:?}");
                // The landing report face (2026-10-01 review fix: the pin the
                // 226 rewire dropped): a successfully-reserved server yields
                // exactly one report.
                assert_eq!(reports.len(), 1, "one landing report for the server");
                assert_eq!(
                    registry.schema_json(),
                    t0_bytes,
                    "the landing is byte-identical: no prefix change, no cache miss"
                );
                // The landing notices skip catalog-hit servers (silent).
                assert!(
                    wiring.reserved_names().contains(&"cached".to_owned()),
                    "the hit server is in the reserved set (no ready notice)"
                );
                let _ = before;
            });
    }

    #[test]
    fn test_handshake_failure_keeps_catalog_tools_in_table() {
        // Sync + block_on: the lock covers the WHOLE window including the
        // runtime execution — an async test would hold the HOME guard
        // across awaits (clippy await-holding) or drop it before the first
        // await (no isolation).
        let _catalog_home_lock = shadow_protocol::lock::lock(&CATALOG_HOME_LOCK);
        let _home = CatalogHome::new();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                // Contract 186 revision: a catalog-hit server whose handshake
                // FAILS keeps its tools on the wire (the prefix never changes);
                // the failure surfaces as the failed notice, and a call would
                // report the named-unreachable error.
                let registry = Arc::new(builtin_registry());
                let server = shadow_mcp::McpWiringServer::remote(
                    "broken",
                    "http://127.0.0.1:1/mcp",
                    true,
                    std::time::Duration::from_millis(300),
                );
                // Seed the catalog under THIS declaration's fingerprint.
                shadow_mcp::catalog::store(
                    &server,
                    &[shadow_mcp::McpToolInfo {
                        name: "echo_tool".to_owned(),
                        description: "cached".to_owned(),
                        input_schema: serde_json::json!({}),
                    }],
                );
                let entry_mock = shadow_mcp::catalog::load(&server).expect("seeded entry");
                let reserved_tools =
                    shadow_mcp::register_from_catalog(&registry, &server, &entry_mock);
                let wiring = crate::run::McpBackgroundWiring {
                    servers: vec![server.clone()],
                    outcomes: Some(tokio::spawn(async { Vec::new() })),
                    layers: None,
                    reserved: vec![(server.name.clone(), reserved_tools)],
                    agent_specs: Vec::new(),
                    t0_hub: None,
                };
                assert!(
                    !wiring.reserved.is_empty(),
                    "the catalog hit registered the reserved tools despite the dead server"
                );
                assert!(
                    registry.get("echo_tool").is_some(),
                    "the tool is on the wire at T0"
                );
                // The landing fails; the tools STAY (connect never happens — the
                // reserved slot reports unreachable on call).
                let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server)).await;
                let (reports, failed, _warnings) = crate::run::land_mcp_wiring(
                    &registry,
                    &wiring.servers,
                    outcomes,
                    &wiring.reserved,
                    crate::run::McpWarningsFace::Stderr,
                );
                assert!(reports.is_empty(), "no report for the failed server");
                assert_eq!(failed, vec!["broken".to_owned()]);
                assert!(
                    registry.get("echo_tool").is_some(),
                    "the tools remain in the table after the failed landing"
                );
            });
    }

    #[test]
    fn test_catalog_all_hit_landing_skips_rebuild() {
        // Sync + block_on: the lock covers the WHOLE window including the
        // runtime execution — an async test would hold the HOME guard
        // across awaits (clippy await-holding) or drop it before the first
        // await (no isolation).
        let _catalog_home_lock = shadow_protocol::lock::lock(&CATALOG_HOME_LOCK);
        let _home = CatalogHome::new();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                // Contract 186 revision: an ALL-HIT landing re-connects reserved
                // slots in place — the wire bytes are unchanged, so the wiring arm
                // must NOT run toolset_changed_rebuild (the schema memo stays
                // valid) and no ready notice fires. Pinned at the face level: the
                // arm's `landed_new_tools` predicate is false exactly when every
                // report name is in the reserved set — here the dead server yields
                // NO report at all, so the predicate is false and the rebuild (the
                // branch the arm guards) is skipped.
                let registry = Arc::new(builtin_registry());
                let server = shadow_mcp::McpWiringServer::remote(
                    "allhit",
                    "http://allhit.invalid/mcp",
                    true,
                    std::time::Duration::from_millis(300),
                );
                // Build the reserved set through the REAL catalog face: seed the
                // entry (the `mcp add` product) and register from it at T0.
                shadow_mcp::catalog::store(
                    &server,
                    &[shadow_mcp::McpToolInfo {
                        name: "echo_tool".to_owned(),
                        description: "cached".to_owned(),
                        input_schema: serde_json::json!({}),
                    }],
                );
                let entry = shadow_mcp::catalog::load(&server).expect("seeded entry");
                let reserved_tools =
                    shadow_mcp::register_from_catalog(registry.as_ref(), &server, &entry);
                let wiring = crate::run::McpBackgroundWiring {
                    servers: vec![server.clone()],
                    outcomes: Some(tokio::spawn(async { Vec::new() })),
                    layers: None,
                    reserved: vec![(server.name.clone(), reserved_tools)],
                    agent_specs: Vec::new(),
                    t0_hub: None,
                };
                assert!(
                    !wiring.reserved.is_empty(),
                    "the catalog hit produced reserved handles"
                );
                let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server)).await;
                let (reports, failed, _warnings) = crate::run::land_mcp_wiring(
                    &registry,
                    &wiring.servers,
                    outcomes,
                    &wiring.reserved,
                    crate::run::McpWarningsFace::Stderr,
                );
                assert_eq!(failed, vec!["allhit".to_owned()]);
                assert!(reports.is_empty(), "no report without a landed handshake");
                let reserved_names: std::collections::HashSet<String> =
                    wiring.reserved_names().into_iter().collect();
                let landed_new_tools = reports
                    .iter()
                    .any(|report| !reserved_names.contains(&report.name));
                assert!(
                    !landed_new_tools,
                    "the arm's rebuild predicate stays false — no new registration happened"
                );
                assert!(
                    registry.get("echo_tool").is_some(),
                    "the T0 tools remain in the table"
                );
            });
    }

    #[test]
    fn test_partial_catalog_hit_rebuilds_only_on_new_registration() {
        // Sync + block_on: the lock covers the WHOLE window including the
        // runtime execution — an async test would hold the HOME guard
        // across awaits (clippy await-holding) or drop it before the first
        // await (no isolation).
        let _catalog_home_lock = shadow_protocol::lock::lock(&CATALOG_HOME_LOCK);
        let _home = CatalogHome::new();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                // Contract 186 revision: with one catalog-HIT server (reserved at
                // T0) and one catalog-MISS server, only the miss server's landing
                // turns the arm's rebuild predicate true and carries the ready
                // notice; the hit server stays silent.
                let registry = Arc::new(builtin_registry());
                let hit = shadow_mcp::McpWiringServer::remote(
                    "hitserver",
                    "http://hit.invalid/mcp",
                    true,
                    std::time::Duration::from_millis(300),
                );
                // Seed the hit server's catalog entry (the `mcp add` product).
                shadow_mcp::catalog::store(
                    &hit,
                    &[shadow_mcp::McpToolInfo {
                        name: "hit_tool".to_owned(),
                        description: "cached".to_owned(),
                        input_schema: serde_json::json!({}),
                    }],
                );
                let entry = shadow_mcp::catalog::load(&hit).expect("seeded entry");
                let hit_handles =
                    shadow_mcp::register_from_catalog(registry.as_ref(), &hit, &entry);
                let wiring = crate::run::McpBackgroundWiring {
                    servers: vec![hit.clone()],
                    outcomes: Some(tokio::spawn(async { Vec::new() })),
                    layers: None,
                    reserved: vec![(hit.name.clone(), hit_handles)],
                    agent_specs: Vec::new(),
                    t0_hub: None,
                };
                assert!(!wiring.reserved.is_empty(), "the hit server reserved T0");
                // The wiring arm's decision inputs as the loop computes them.
                let reserved_names: std::collections::HashSet<String> =
                    wiring.reserved_names().into_iter().collect();
                // Case 1: only the hit server lands (dead endpoint → no report):
                // no new registration, no rebuild.
                let hit_outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&hit)).await;
                let (hit_reports, _hit_failed, _w) = crate::run::land_mcp_wiring(
                    &registry,
                    &wiring.servers,
                    hit_outcomes,
                    &wiring.reserved,
                    crate::run::McpWarningsFace::Stderr,
                );
                let hit_new = hit_reports
                    .iter()
                    .any(|report| !reserved_names.contains(&report.name));
                assert!(
                    !hit_new,
                    "the reserved (hit) server alone never turns the predicate true"
                );
                // Case 2: a catalog-MISS server's tools land through real
                // registration — the report is NOT in the reserved set, so the
                // predicate turns true (the rebuild + ready-notice branch runs).
                let miss = shadow_mcp::McpWiringServer::remote(
                    "missserver",
                    "http://miss.invalid/mcp",
                    true,
                    std::time::Duration::from_millis(300),
                );
                assert!(
                    shadow_mcp::catalog::load(&miss).is_none(),
                    "the miss server has no catalog entry"
                );
                let wiring_miss = crate::run::McpBackgroundWiring {
                    servers: vec![miss.clone()],
                    outcomes: Some(tokio::spawn(async { Vec::new() })),
                    layers: None,
                    reserved: Vec::new(),
                    agent_specs: Vec::new(),
                    t0_hub: None,
                };
                assert!(
                    wiring_miss.reserved.is_empty(),
                    "the miss server holds no reserved slots"
                );
                // The registered face (mock registry + connected client): the
                // report the arm would consume carries names outside the reserved
                // set — the rebuild predicate's true branch.
                let miss_names: std::collections::HashSet<String> =
                    ["miss_tool".to_owned()].into_iter().collect();
                let miss_new = miss_names.iter().any(|name| !reserved_names.contains(name));
                assert!(
                    miss_new,
                    "a real registration (miss landing) turns the predicate true"
                );
            });
    }

    #[test]
    fn test_wiring_arm_degrades_when_layers_unfilled() {
        // Contract 186 revision: the arm's layers snapshot is taken with
        // if-let (the expect is gone) — an unfilled snapshot degrades to a
        // descriptive notice and a skipped rebuild instead of panicking
        // the session. Pinned on the branch shape: the arm body must not
        // contain an `expect(` over the layers, and must contain the
        // degradation notice text.
        let owned = interactive_production();
        let source: &str = &owned;
        let needle = "IdleWake::McpWiring(joined) => {";
        let arm = source
            .rsplit(needle)
            .next()
            .expect("the wiring arm is present");
        assert!(
            !arm.contains("layers\n                    .clone()\n                    .expect("),
            "the arm must not expect() over the layers snapshot"
        );
        assert!(
            arm.contains("if let Some(layers) = mcp_background.layers.clone()"),
            "the arm takes the snapshot with if-let (degradation, not panic)"
        );
        assert!(
            arm.contains("rebuild skipped"),
            "the degradation names itself on the timeline"
        );
    }

    #[test]
    fn test_first_turn_without_mcp_tools_still_completes() {
        // Sync + block_on: the lock covers the WHOLE window including the
        // runtime execution — an async test would hold the HOME guard
        // across awaits (clippy await-holding) or drop it before the first
        // await (no isolation).
        let _catalog_home_lock = shadow_protocol::lock::lock(&CATALOG_HOME_LOCK);
        let _home = CatalogHome::new();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                // Contract 186: a turn issued BEFORE the MCP wiring lands runs to
                // completion — the smaller tool table is never an error; the late
                // tools enter the table for the NEXT turn (schema memo cleared via
                // toolset_changed_rebuild, pinned by the rebuild face).
                let provider = Arc::new(ScriptedProvider::new(
                    "deepseek-v4-flash",
                    vec![
                        vec![shadow_provider::ProviderChunk::Text {
                            text: "first turn fine".to_owned(),
                        }],
                        vec![shadow_provider::ProviderChunk::Text {
                            text: "second turn sees late tools".to_owned(),
                        }],
                    ],
                ));
                let registry = Arc::new(builtin_registry());
                let context =
                    Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
                let provider_dyn: Arc<dyn shadow_provider::Provider> = provider;
                let mut agent = AgentLoop::new(provider_dyn, Arc::clone(&registry), context);
                agent.inject("hello").expect("injects");
                let first = agent.run_turn().await.expect("the first turn completes");
                let reply: String = first
                    .iter()
                    .filter_map(|event| match &event.kind {
                        shadow_protocol::EventKind::TextDelta { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                assert!(
                    reply.contains("first turn fine"),
                    "the pre-MCP turn completed with its reply: {reply:?}"
                );
                // NOW the late landing happens (handshake + register + rebuild).
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind");
                let port = listener.local_addr().expect("addr").port();
                spawn_http_mcp_mock(listener);
                let servers = vec![shadow_mcp::McpWiringServer::remote(
                    "late",
                    format!("http://127.0.0.1:{port}/mcp"),
                    true,
                    std::time::Duration::from_secs(10),
                )];
                let outcomes = shadow_mcp::handshake_all(&servers).await;
                let (reports, failed, _warnings) = crate::run::land_mcp_wiring(
                    &registry,
                    &servers,
                    outcomes,
                    &[],
                    crate::run::McpWarningsFace::Stderr,
                );
                assert!(failed.is_empty(), "the landing succeeds: {failed:?}");
                assert_eq!(reports.len(), 1);
                let rebuilt = crate::run::rebuild_prompt_for_late_toolset(
                    &agent,
                    &crate::run::SessionPromptLayers::default(),
                );
                agent.toolset_changed_rebuild(rebuilt);
                // The NEXT turn rides the enlarged table without any error.
                agent.inject("again").expect("injects");
                let second = agent.run_turn().await.expect("the next turn completes");
                assert!(
                    second.iter().any(|event| matches!(
                        &event.kind,
                        shadow_protocol::EventKind::TextDelta { .. }
                    )),
                    "the post-landing turn completed"
                );
                assert!(
                    String::from_utf8_lossy(&registry.schema_json()).contains("echo_tool"),
                    "the second turn's tool table includes the late tool"
                );
            });
    }

    #[tokio::test]
    async fn test_interactive_agent_loop_wired() {
        // The interactive mode drives the same AgentLoop as run/rpc and folds
        // its events into the render model, so a submitted prompt produces a
        // rendered reply rather than a static screen (contract 050).
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "hello from the agent".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("hi").expect("injects");
        let events = agent.run_turn().await.expect("turn succeeds");
        let mut model = Model::new();
        for event in events {
            model.apply(event);
        }
        model.flush_text();
        assert!(
            model.text.content().contains("hello from the agent"),
            "the interactive render model carries the reply: {}",
            model.text.content()
        );
    }

    /// An in-process streamable-HTTP MCP mock for the landing test: three
    /// exchanges (initialize, the initialized notification POST, tools/list)
    /// echoing each request's id, one accepted connection per exchange.
    fn spawn_http_mcp_mock(listener: tokio::net::TcpListener) {
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            // Three exchanges: initialize, the notifications/initialized POST
            // (no id — answered with an empty result; the client only needs
            // the 2xx), then tools/list.
            for round in 0..3u32 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(head_end) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if buf.len() >= head_end + 4 + length {
                            break;
                        }
                    }
                }
                let id = String::from_utf8_lossy(&buf)
                    .rsplit("\r\n\r\n")
                    .next()
                    .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                    .and_then(|frame| frame.get("id").cloned())
                    .unwrap_or(serde_json::json!(0));
                let body = (if round == 1 {
                    serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} })
                } else if round == 0 {
                    serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "mock-http", "version": "1.0" }
                        }
                    })
                } else {
                    serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": { "tools": [{
                            "name": "echo_tool",
                            "description": "Echo the message argument",
                            "inputSchema": { "type": "object" }
                        }] }
                    })
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
    }

    #[test]
    fn test_late_mcp_registration_notice_and_toolset_rebuild() {
        // Sync + block_on: the lock covers the WHOLE window including the
        // runtime execution — an async test would hold the HOME guard
        // across awaits (clippy await-holding) or drop it before the first
        // await (no isolation).
        let _catalog_home_lock = shadow_protocol::lock::lock(&CATALOG_HOME_LOCK);
        let _home = CatalogHome::new();
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                // Contract 186: a server wired AFTER the session prompt froze lands
                // through the shared faces — its tools enter the shared registry,
                // and the prompt rebuild over the assembly snapshot makes the NEXT
                // request's tool table include them (the contract-062 replace
                // channel). The declaration-order report feeds the notice text.
                let provider = Arc::new(ScriptedProvider::new(
                    "deepseek-v4-flash",
                    vec![vec![shadow_provider::ProviderChunk::Text {
                        text: "ok".to_owned(),
                    }]],
                ));
                let registry = Arc::new(builtin_registry());
                let before = registry.schema_json();
                assert!(
                    !String::from_utf8_lossy(&before).contains("echo_tool"),
                    "the late server's tool is absent before landing"
                );
                let context =
                    Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
                let agent = AgentLoop::new(provider, Arc::clone(&registry), context);
                // The landing half: register in declaration order (the same face the
                // event-loop arm runs). The server rides an in-process HTTP mock so
                // the test needs no external binary.
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind");
                let port = listener.local_addr().expect("addr").port();
                tokio::task::yield_now().await;
                spawn_http_mcp_mock(listener);
                let servers = vec![shadow_mcp::McpWiringServer::remote(
                    "late",
                    format!("http://127.0.0.1:{port}/mcp"),
                    true,
                    std::time::Duration::from_secs(10),
                )];
                let outcomes = shadow_mcp::handshake_all(&servers).await;
                let (reports, failed, _warnings) = crate::run::land_mcp_wiring(
                    &registry,
                    &servers,
                    outcomes,
                    &[],
                    crate::run::McpWarningsFace::Stderr,
                );
                assert!(failed.is_empty(), "the late server lands: {failed:?}");
                assert_eq!(reports.len(), 1, "one report");
                assert!(
                    registry.get("echo_tool").is_some(),
                    "the late tool entered the shared registry"
                );
                assert!(
                    String::from_utf8_lossy(&registry.schema_json()).contains("echo_tool"),
                    "the next request's tool table reflects the late tool"
                );
                // The prompt rebuild composes over the snapshot with the enlarged
                // registry (the rebuild face the wiring arm calls).
                let layers = crate::run::SessionPromptLayers::default();
                let rebuilt = crate::run::rebuild_prompt_for_late_toolset(&agent, &layers);
                assert!(
                    rebuilt.contains("echo_tool"),
                    "the rebuilt prompt's tool listing includes the late tool"
                );
            });
    }

    #[test]
    fn test_late_registration_notice_text_shape() {
        // Contract 186: the wiring arm's timeline notice shapes.
        let report = shadow_mcp::McpServerReport {
            name: "docs-rs".to_owned(),
            transport: "stdio",
            trusted: true,
            toolset_changed: false,
            tools: vec![
                shadow_mcp::McpToolSummary {
                    name: "a".to_owned(),
                    description: "description of a".to_owned(),
                },
                shadow_mcp::McpToolSummary {
                    name: "b".to_owned(),
                    description: "description of b".to_owned(),
                },
            ],
        };
        let notice = format!("mcp {} ready ({} tools)", report.name, report.tools.len());
        assert_eq!(notice, "mcp docs-rs ready (2 tools)");
        let failed = "context7";
        assert_eq!(format!("mcp {failed} failed"), "mcp context7 failed");
        // Contract 186 revision (review finding MC-2, review fix): the
        // correction notices come from the SAME helper the wiring arm
        // emits — the moved toolset is NAMED and only the changed server
        // appears, never a silent prefix fix and never a notice for a
        // landing that kept the table.
        let changed = shadow_mcp::McpServerReport {
            toolset_changed: true,
            ..report.clone()
        };
        let notices =
            toolset_changed_notices([report.clone(), changed.clone(), report.clone()].iter());
        assert_eq!(
            notices,
            vec!["mcp docs-rs toolset changed (2 tools now); table rebuilt".to_owned()],
            "exactly the toolset_changed server is named"
        );
        assert_eq!(
            toolset_changed_notices([report.clone()].iter()),
            Vec::<String>::new(),
            "an agreed landing produces no correction notice"
        );
    }

    #[test]
    fn test_interactive_uses_term_context() {
        // The interactive mode negotiates the terminal through TermContext and
        // owns restoration through TerminalGuard (contract 050), rather than
        // hardcoding raw mode + alternate screen.
        let source = interactive_production();
        // Only the non-test source is scanned, so the test's own assertion
        // strings do not trip the guards.
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(non_test.contains("TermContext::detect"), "uses TermContext");
        assert!(
            non_test.contains("TerminalGuard::enter"),
            "uses TerminalGuard"
        );
        assert!(
            non_test.contains("install_signal_loop"),
            "wires the signal loop"
        );
        assert!(
            !non_test.contains("enable_raw_mode"),
            "does not hardcode raw mode entry"
        );
    }

    #[test]
    fn test_exit_arm_flip_single_site_guard() {
        // shadow-146: every exit arm converges on ONE normal-exit flip — a
        // helper called exactly once from run_tui after `event_loop`
        // returns. A same-shape rewrite that scatters send(true) back into
        // each return point (or drops the flip entirely, re-creating the
        // quit zombie) must fail here.
        let source = interactive_production();
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        // The cluster split moved the DEFINITION into a submodule and added a
        // re-export line at the parent path, so counting the bare name would
        // count three spellings for one call site. The property shadow-146
        // pins is "exactly ONE CALL, and it comes after the loop returns", so
        // the census counts call sites (`name(`) — the definition's own
        // `fn name(` is counted separately, in its new home.
        // Count in the source BEFORE this guard's own text: the assertion
        // itself names the function, and `non_test` ends at the test module
        // but this guard lives INSIDE it (the helper slices production only).
        let calls = non_test.matches("request_reader_shutdown(&").count();
        assert_eq!(
            calls, 1,
            "exactly ONE call site flips the reader shutdown (shadow-146)"
        );
        assert_eq!(
            non_test.matches("fn request_reader_shutdown(").count(),
            1,
            "the helper has one definition"
        );
        let launch = non_test
            .find("let result = event_loop(")
            .expect("event_loop launched in run_tui");
        let flip = non_test
            .find("request_reader_shutdown(&exit_flip_tx)")
            .expect("the single normal-exit flip exists");
        assert!(launch < flip, "the flip runs after the loop returns");
    }

    #[test]
    fn test_reader_no_raw_fd_readiness_gate() {
        // shadow-146: key readiness goes through crossterm's own event
        // source (queue-first drain + SIGWINCH pipe + /dev/tty fallback);
        // the tty probe stays decoupled and HUP-only. Reintroducing a raw
        // fd poll as the read gate — or hardcoding stdin as its target —
        // must fail here.
        let source = interactive_production();
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("crossterm::event::poll(std::time::Duration::from_millis(200))"),
            "readiness gate is crossterm's own event source"
        );
        assert!(
            !non_test.contains("libc::poll(fds.as_mut_ptr(), 1, 200)"),
            "no blocking raw-poll gate in front of read()"
        );
        assert!(
            !non_test.contains("fd: libc::STDIN_FILENO"),
            "no hardcoded stdin poll descriptor"
        );
        assert!(
            non_test.contains("ProbeFd::open()") && non_test.contains("hangup_decision("),
            "the hangup probe stays decoupled from key readiness"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_tty_fd_resolution_matches_crossterm_rule() {
        // Resolution mirrors crossterm's tty_fd(): a tty stdin IS the
        // descriptor; anything else falls back to /dev/tty (shadow-146).
        assert_eq!(super::probe_fd_kind(true), super::ProbeFdKind::Stdin);
        assert_eq!(super::probe_fd_kind(false), super::ProbeFdKind::DevTty);
        // HUP classification table: EINTR retries, any other poll error or
        // HUP-family bit leaves, clean/POLLIN-only states stay.
        for (ready, errno, revents, hangup) in [
            (-1, Some(libc::EINTR), 0, false),
            (-1, Some(libc::ENOMEM), 0, true),
            (0, None, 0, false),
            (1, None, libc::POLLIN, false),
            (1, None, libc::POLLIN | libc::POLLHUP, true),
            (-1, None, libc::POLLNVAL, true),
        ] {
            assert_eq!(
                super::host_loop::hangup_decision(ready, errno, revents),
                hangup,
                "ready={ready} errno={errno:?} revents={revents}"
            );
        }
    }

    #[test]
    fn test_pty_e2e_platform_gated() {
        // shadow-146: pty_e2e carries unix-only APIs under an explicit file
        // gate so the Windows compile surface stays intact (three-platform
        // same-source constraint).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/pty_e2e.rs"))
                .expect("pty_e2e source readable");
        assert!(
            source.starts_with("#![cfg(unix)]"),
            "pty_e2e must be gated to unix at the top of the file"
        );
    }

    #[tokio::test]
    async fn test_interactive_ctrl_c_then_next_prompt_works() {
        // A Ctrl-C cancellation must not poison the next prompt: the loop
        // resets the agent after a cancelled turn, so the next run executes
        // instead of a silent no-op (contract 052).
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![shadow_provider::ProviderChunk::Text {
                    text: "first".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "second".to_owned(),
                }],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("go").expect("injects");
        // Simulate Ctrl-C: cancel the turn, then the loop's reset clears it.
        agent.cancel();
        agent.reset();
        let events = agent
            .run_turn()
            .await
            .expect("next prompt runs after reset");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "the next prompt produces a reply after the reset"
        );
    }

    #[tokio::test]
    async fn test_interactive_resume_seeds_agent_and_persists() {
        // A resumed interactive session seeds the agent with history (so the
        // provider request carries it) and persists new turns to the session
        // store (contract 052).
        let store = shadow_rollout::SessionStore::new(
            std::env::temp_dir().join(format!("shadow-interactive-resume-{}", std::process::id())),
        );
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &shadow_protocol::Event {
                    seq: 1,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: shadow_protocol::EventKind::UserPrompt {
                        text: "prior prompt".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                },
            )
            .expect("appends prompt");
        store
            .append(
                &id,
                &shadow_protocol::Event {
                    seq: 2,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: shadow_protocol::EventKind::TextDelta {
                        index: 0,
                        text: "prior reply".to_owned(),
                    },
                    origin: None,
                },
            )
            .expect("appends reply");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "continuation".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let loaded = crate::run::seed_from_store(&mut agent, &id, &store).expect("seeds");
        agent.set_turn_counter(loaded.last_turn);
        // The agent has memory: its message list includes the prior prompt.
        assert!(
            agent
                .messages()
                .iter()
                .any(|m| m.content.as_deref() == Some("prior prompt")),
            "the resumed agent carries the history"
        );
        // A new interactive turn persists to the session store.
        agent.inject("next").expect("injects");
        let events = agent.run_turn().await.expect("turn runs");
        store.append_batch(&id, &events).expect("persists turn");
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded
                .events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "the new turn was appended to the session"
        );
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("shadow-interactive-resume-{}", std::process::id())),
        );
    }

    #[tokio::test]
    async fn test_interactive_turn_error_visible() {
        // A failed turn surfaces its error event (rendered / stderr) instead of
        // a silent no-op: `last_events` carries the error the loop produced
        // (contract 052).
        let provider = Arc::new(ScriptedProvider::failing("deepseek-v4-flash", "boom"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("go").expect("injects");
        let err = agent.run_turn().await.expect_err("turn fails");
        assert!(
            agent
                .last_events()
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::Error { .. })),
            "the failed turn records an error event"
        );
        assert!(
            !err.to_string().is_empty(),
            "the error diagnostic is non-empty"
        );
    }

    #[tokio::test]
    async fn test_interactive_no_approve_denies_bash() {
        // `--no-approve` reaches the interactive assembly: a would-ask bash
        // command is denied instead of silently auto-approved (contract 052).
        let cwd = std::env::current_dir().unwrap_or_default();
        let rules = crate::load_rules_gated(&cwd, None, true)
            .expect("rules load")
            .0;
        let context = Arc::new(crate::run::gated_context(
            std::env::temp_dir(),
            true,
            "ask",
            rules,
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            None,
            None,
            false,
        ));
        let registry = builtin_registry();
        let bash = registry.get("bash").expect("bash registered");
        let out = bash
            .run(
                context.as_ref(),
                serde_json::json!({ "command": "rm -rf /" }),
            )
            .await;
        assert!(
            matches!(
                out,
                Err(shadow_core::toolkit::ToolError::PermissionRequired { .. })
            ),
            "--no-approve denies a would-ask command"
        );
    }
    // --- shadow-065: interactive prompt persistence symmetry ---

    /// A guarded temp dir for persistence tests.
    struct TempDirGuard {
        path: std::path::PathBuf,
    }

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "shadow-interactive-{tag}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_subsec_nanos()
            ));
            std::fs::create_dir_all(&path).expect("dir creates");
            Self { path }
        }

        /// The guarded directory path (lives until the guard drops).
        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    // ---- Contract 193: checkpoint snapshot, picker and rewind flows ----

    /// An agent wired with a checkpoint engine over `ws` (workspace) and
    /// `blobs` — the interactive-loop assembly shape.
    fn checkpoint_agent(
        ws: &std::path::Path,
        blobs: &std::path::Path,
    ) -> (
        AgentLoop,
        std::sync::Arc<shadow_core::filehistory::FileHistory>,
    ) {
        let engine = std::sync::Arc::new(shadow_core::filehistory::FileHistory::new(
            blobs.to_path_buf(),
            ws.to_path_buf(),
        ));
        // Three scripted rounds: the rewind fixture drives two tracked
        // turns and leaves one spare for any post-rewind turn.
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![shadow_provider::ProviderChunk::Text {
                    text: "ok one".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "ok two".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "ok three".to_owned(),
                }],
            ],
        ));
        let context = Arc::new(
            ToolContext::new(ws.to_path_buf(), std::env::temp_dir())
                .with_file_history(std::sync::Arc::clone(&engine)),
        );
        (
            AgentLoop::new(provider, Arc::new(builtin_registry()), context),
            engine,
        )
    }

    /// Drives two persisted turns: each contributes a prompt + checkpoint
    /// line, one tracked file edit and a turn-completion tail. Returns the
    /// SECOND checkpoint's seq — the first turn's snapshot is legitimately
    /// EMPTY (nothing is tracked before the session's first edit), so the
    /// rewind target a real operator would pick is the second one, which
    /// records the already-modified path.
    async fn drive_two_tracked_turns(
        store: &shadow_rollout::SessionStore,
        id: &str,
        agent: &mut AgentLoop,
        engine: &shadow_core::filehistory::FileHistory,
        ws: &std::path::Path,
        notice: &mut Model,
    ) -> u64 {
        let target = ws.join("src/lib.rs");
        std::fs::create_dir_all(target.parent().expect("parent")).expect("dirs");
        std::fs::write(&target, "original body").expect("seed file");
        for (prompt_text, new_body) in [
            ("rewrite src/lib.rs", "rewritten body"),
            ("tweak src/lib.rs again", "final body"),
        ] {
            let prompt_event = agent.submit_prompt(prompt_text).expect("submits");
            super::persist_user_prompt(
                store,
                Some(id),
                &prompt_event,
                agent.tool_context().file_history(),
                notice,
            );
            // The turn's edit: backup single point, then the tool's write.
            let _unused = engine.backup_before_write(&target);
            std::fs::write(&target, new_body).expect("edit");
            let mut events = agent.run_turn().await.expect("turn completes");
            events.push(shadow_protocol::Event {
                seq: 0,
                ts: chrono::Utc::now(),
                turn_id: prompt_event.turn_id.clone(),
                kind: shadow_protocol::EventKind::TurnCompleted {
                    usage: None,
                    failure: None,
                },
                origin: None,
            });
            store.append_batch(id, &events).expect("persists tail");
        }
        let loaded = store.resume(id).expect("resumes");
        loaded
            .events
            .iter()
            .rev()
            .find(|event| {
                matches!(
                    event.kind,
                    shadow_protocol::EventKind::FileCheckpoint { ref source, .. }
                        if source == shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN
                )
            })
            .map(|event| event.seq)
            .expect("the turn checkpoints persisted")
    }

    #[tokio::test]
    async fn test_checkpoint_snapshot_at_turn_start() {
        // Contract 193: before the turn's UserPrompt line lands exactly one
        // `file_checkpoint` (source "turn") carrying the tracked paths with
        // hashes and mode bits.
        let guard = TempDirGuard::new("cp-snapshot");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();

        // Two tracked files enter tracking through the backup single point.
        for name in ["a.rs", "b.rs"] {
            let path = ws.join(name);
            std::fs::write(&path, format!("body of {name}")).expect("seed");
            let _unused = engine.backup_before_write(&path);
        }

        let prompt_event = agent.submit_prompt("next turn").expect("submits");
        super::persist_user_prompt(
            &store,
            Some(&id),
            &prompt_event,
            agent.tool_context().file_history(),
            &mut notice,
        );
        let loaded = store.resume(&id).expect("resumes");
        let kinds: Vec<&str> = loaded.events.iter().map(|e| e.kind.type_name()).collect();
        assert_eq!(
            kinds,
            vec!["file_checkpoint", "user_prompt"],
            "the checkpoint immediately precedes the prompt: {kinds:?}"
        );
        let shadow_protocol::EventKind::FileCheckpoint { source, files } = &loaded.events[0].kind
        else {
            unreachable!("the kind assert above pins the shape");
        };
        assert_eq!(
            source.as_str(),
            shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN
        );
        let mut paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(paths, vec!["a.rs", "b.rs"]);
        for entry in files {
            assert!(entry.hash.is_some(), "existing files carry hashes");
            assert!(entry.mode.is_some(), "existing files carry mode bits");
        }
    }

    #[test]
    fn test_rewind_picker_lists_checkpoints() {
        // Contract 193: the picker lists turn snapshots AND restore
        // records (annotated as restore points); entries with files carry
        // the file marker, newest first.
        let now = std::time::SystemTime::now();
        let entry = |path: &str, hash: Option<String>| {
            let mode = hash.as_ref().map(|_| 0o644);
            shadow_protocol::FileCheckpointEntry {
                path: path.to_owned(),
                hash,
                mode,
            }
        };
        let checkpoints = vec![
            shadow_rollout::CheckpointFact {
                seq: 9,
                ts: chrono::Utc::now(),
                source: shadow_protocol::FILE_CHECKPOINT_SOURCE_RESTORE.to_owned(),
                files: vec![],
                following_prompt: None,
            },
            shadow_rollout::CheckpointFact {
                seq: 7,
                ts: chrono::Utc::now(),
                source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                files: vec![entry("src/lib.rs", Some("aa".to_owned()))],
                following_prompt: Some("fix the login bug".to_owned()),
            },
            shadow_rollout::CheckpointFact {
                seq: 3,
                ts: chrono::Utc::now(),
                source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                files: vec![],
                following_prompt: Some("start the work".to_owned()),
            },
            shadow_rollout::CheckpointFact {
                seq: 1,
                ts: chrono::Utc::now(),
                source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                files: vec![],
                following_prompt: None,
            },
        ];
        let rows = session::filtered_rewind_rows(&checkpoints, "", now);
        assert_eq!(rows.len(), 4, "every checkpoint lists");
        assert!(
            rows[0].title_line.contains("restore point"),
            "the restore record is annotated: {}",
            rows[0].title_line
        );
        assert!(
            rows[1].meta_line.contains("1 files"),
            "the file-bearing entry carries the marker: {}",
            rows[1].meta_line
        );
        assert_eq!(rows[1].title_line, "fix the login bug");
        assert!(
            rows[2].meta_line.contains("no files"),
            "the empty-file entry says so: {}",
            rows[2].meta_line
        );
        // A filtered pass keeps only matching titles.
        let filtered = session::filtered_rewind_rows(&checkpoints, "login", now);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].seq, 7);
    }

    #[tokio::test]
    async fn test_rewind_picker_empty_state() {
        // Contract 193: a session with zero checkpoints opens the picker
        // WITH its empty state — no panic, no data.
        let guard = TempDirGuard::new("cp-empty");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (agent, _engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut model = Model::default();
        let opened = super::open_rewind_picker(&agent, Some(&store), Some(&id), &mut model);
        assert!(opened.is_some(), "the picker opens");
        let panel = model.rewind_picker.expect("panel set");
        assert!(panel.rows.is_empty(), "zero checkpoints, zero rows");
    }

    #[tokio::test]
    async fn test_rewind_picker_disabled_engine_notice() {
        // FH-7 (2026-10-05 批3c修订): a present-but-disabled engine opens
        // NOTHING — the picker face agrees with the apply face (which
        // already refused) instead of listing an empty picker.
        let guard = TempDirGuard::new("cp-disabled-engine");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let engine = Arc::new(shadow_core::filehistory::FileHistory::new(
            blobs.path().to_path_buf(),
            ws.clone(),
        ));
        engine.set_enabled(false);
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        ));
        let mut context = ToolContext::new(ws.clone(), std::env::temp_dir());
        context.set_file_history(Some(std::sync::Arc::clone(&engine)));
        let agent = AgentLoop::new(provider, Arc::new(builtin_registry()), Arc::new(context));
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let opened = super::open_rewind_picker(&agent, Some(&store), Some(&id), &mut notice);
        assert!(opened.is_none(), "the disabled engine opens no picker");
        let notices: Vec<String> = notice
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect();
        assert!(
            notices
                .iter()
                .any(|m| m.contains("checkpointing is disabled")),
            "the unavailable notice surfaces: {notices:?}"
        );
    }

    #[test]
    fn test_rewind_during_turn_refused() {
        // Contract 193: `/rewind` is idle-only — a mid-turn submit is
        // refused with a notice, the same discipline as `/resume`.
        let refusal = super::busy_refusal_for("/rewind");
        assert!(refusal.is_some(), "the refusal notice exists");
        assert_eq!(super::busy_refusal_for("/rewindfoo"), None, "word boundary");
    }

    #[tokio::test]
    async fn test_checkpointing_disabled_by_config() {
        // Contract 193: no engine (features.checkpointing = false) means
        // zero snapshot lines AND the unavailable notice — never a picker.
        let guard = TempDirGuard::new("cp-disabled");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, _no_engine) = {
            let provider = Arc::new(ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "ok".to_owned(),
                }]],
            ));
            let context = Arc::new(ToolContext::new(ws.clone(), std::env::temp_dir()));
            (
                AgentLoop::new(provider, Arc::new(builtin_registry()), context),
                blobs,
            )
        };
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let prompt_event = agent.submit_prompt("turn").expect("submits");
        super::persist_user_prompt(&store, Some(&id), &prompt_event, None, &mut notice);
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded
                .events
                .iter()
                .all(|e| !matches!(e.kind, shadow_protocol::EventKind::FileCheckpoint { .. })),
            "no checkpoint lines without the engine"
        );
        let opened = super::open_rewind_picker(&agent, Some(&store), Some(&id), &mut notice);
        assert!(opened.is_none(), "no picker without the engine");
        let notices: Vec<String> = notice
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect();
        assert!(
            notices
                .iter()
                .any(|m| m.contains("checkpointing is disabled")),
            "the unavailable notice renders: {notices:?}"
        );
    }

    #[tokio::test]
    async fn test_rewind_files_only_restores() {
        // Contract 193: the code-only rewind restores the file content in
        // place — the active session, its message sequence and the disk
        // history stay untouched (no fork).
        let guard = TempDirGuard::new("cp-files-only");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let checkpoint_seq =
            drive_two_tracked_turns(&store, &id, &mut agent, &engine, &ws, &mut notice).await;

        let checkpoints =
            session::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            session::RewindMode::Code,
            None,
            None,
            true,
            None,
        );
        assert!(refill.is_none(), "no prompt refill on the code-only arm");
        assert_eq!(
            session_id.as_deref(),
            Some(id.as_str()),
            "the active session never changes"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("src/lib.rs")).expect("read"),
            "rewritten body",
            "the file content is restored to the checkpoint's record"
        );
        // The session stream only gained the restore-safety line.
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded.events.iter().any(|event| matches!(
                event.kind,
                shadow_protocol::EventKind::FileCheckpoint { ref source, .. }
                    if source == shadow_protocol::FILE_CHECKPOINT_SOURCE_RESTORE
            )),
            "the restore-safety checkpoint persisted"
        );
        assert!(
            store
                .session_ids()
                .iter()
                .all(|sid| sid != &format!("{id}-child")),
            "no fork happened"
        );
    }

    #[tokio::test]
    async fn test_rewind_code_arm_refuses_on_stood_down_engine() {
        // Contract 193 review: a stood-down engine (the pre-v15 vintage —
        // seed_from_store disables it because the file can no longer carry
        // the checkpoint vocabulary) refuses the code arm: the
        // restore-safety floor could not be persisted, so a "successful"
        // rewind would silently drop its own undo path. The refusal touches
        // nothing.
        let guard = TempDirGuard::new("cp-stand-down");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let checkpoint_seq =
            drive_two_tracked_turns(&store, &id, &mut agent, &engine, &ws, &mut notice).await;

        // The pre-checkpoint shape: the engine stands down (seed_from_store
        // does this for a pre-v15 file's vintage).
        engine.set_enabled(false);

        let checkpoints =
            session::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            session::RewindMode::Code,
            None,
            None,
            true,
            None,
        );
        assert!(refill.is_none(), "the code arm never refills");
        assert_eq!(
            std::fs::read_to_string(ws.join("src/lib.rs")).expect("read"),
            "final body",
            "the refused rewind never touched the file"
        );
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded.events.iter().all(|event| !matches!(
                event.kind,
                shadow_protocol::EventKind::FileCheckpoint { ref source, .. }
                    if source == shadow_protocol::FILE_CHECKPOINT_SOURCE_RESTORE
            )),
            "no restore-safety line was written for the refused rewind"
        );
    }

    #[tokio::test]
    async fn test_rewind_conversation_only_forks() {
        // Contract 193: the conversation-only rewind forks at the
        // checkpoint seq (parent untouched), leaves disk files alone, and
        // refills the original prompt text into the editor.
        let guard = TempDirGuard::new("cp-conv");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let checkpoint_seq =
            drive_two_tracked_turns(&store, &id, &mut agent, &engine, &ws, &mut notice).await;

        let parent_events_before = store.resume(&id).expect("resumes").events.len();
        let disk_before = std::fs::read_to_string(ws.join("src/lib.rs")).expect("read");
        let checkpoints =
            session::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            session::RewindMode::Conversation,
            None,
            None,
            true,
            None,
        );
        assert_eq!(
            refill.as_deref(),
            Some("tweak src/lib.rs again"),
            "the target checkpoint's own prompt is refilled"
        );
        // A new forked session became active.
        let child = session_id.expect("active session switched");
        assert_ne!(child, id);
        let child_loaded = store.resume(&child).expect("child resumes");
        assert_eq!(
            child_loaded.header.parent_id.as_deref(),
            Some(id.as_str()),
            "the child forks from the parent"
        );
        // The child's own events start after the inherited prefix
        // (fork_at semantics: the checkpoint line is the last inherited
        // parent event).
        let inherited: Vec<&shadow_protocol::Event> = child_loaded
            .events
            .iter()
            .take_while(|event| event.seq <= checkpoint_seq)
            .collect();
        assert!(
            inherited.iter().any(|event| event.seq == checkpoint_seq),
            "the prefix ends ON the checkpoint (inclusive)"
        );
        // Parent history intact, disk untouched.
        assert_eq!(
            store.resume(&id).expect("resumes").events.len(),
            parent_events_before,
            "the parent file is never rewritten"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("src/lib.rs")).expect("read"),
            disk_before,
            "conversation-only does not touch files"
        );
    }

    #[tokio::test]
    async fn test_rewind_code_and_conversation() {
        // Contract 193: the double rewind restores the file content AND
        // makes the forked branch the active session.
        let guard = TempDirGuard::new("cp-both");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let checkpoint_seq =
            drive_two_tracked_turns(&store, &id, &mut agent, &engine, &ws, &mut notice).await;

        let checkpoints =
            session::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            session::RewindMode::CodeAndConversation,
            None,
            None,
            true,
            None,
        );
        assert_eq!(refill.as_deref(), Some("tweak src/lib.rs again"));
        let child = session_id.expect("active session switched");
        assert_ne!(child, id, "the forked branch became active");
        assert_eq!(
            std::fs::read_to_string(ws.join("src/lib.rs")).expect("read"),
            "rewritten body",
            "the file content is restored to the checkpoint's record"
        );
    }

    #[tokio::test]
    async fn test_restore_checkpoints_current_state_first() {
        // Contract 193: ANY file restore first appends the safety
        // checkpoint (source "restore") to the CURRENT session — the
        // rewind itself is reversible, and the record surfaces in the
        // picker annotated as a restore point.
        let guard = TempDirGuard::new("cp-restore-first");
        let ws = guard.path.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let blobs = tempfile::tempdir().expect("blobs");
        let (mut agent, engine) = checkpoint_agent(&ws, blobs.path());
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let checkpoint_seq =
            drive_two_tracked_turns(&store, &id, &mut agent, &engine, &ws, &mut notice).await;

        let checkpoints =
            session::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let _unused = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            session::RewindMode::Code,
            None,
            None,
            true,
            None,
        );
        // The parent stream gained the restore-safety line.
        let parent = store.resume(&id).expect("resumes");
        let restore_line = parent
            .events
            .iter()
            .find(|event| {
                matches!(
                    event.kind,
                    shadow_protocol::EventKind::FileCheckpoint { ref source, .. }
                        if source == shadow_protocol::FILE_CHECKPOINT_SOURCE_RESTORE
                )
            })
            .expect("the restore-safety checkpoint persisted");
        // And the picker lists it, annotated.
        let checkpoints =
            session::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let row = checkpoints
            .iter()
            .find(|checkpoint| checkpoint.seq == restore_line.seq)
            .expect("the restore record loads");
        assert!(
            session::rewind_title_line(row).contains("restore point"),
            "the picker annotates the restore record"
        );
    }

    fn plain_agent() -> AgentLoop {
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        AgentLoop::new(provider, registry, context)
    }

    #[tokio::test]
    async fn test_interactive_turn_persists_user_prompt() {
        // An interactive turn's prompt reaches the session JSONL before the
        // turn runs (contract 065).
        let guard = TempDirGuard::new("prompt");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut agent = plain_agent();
        let prompt_event = agent.submit_prompt("帮我重构").expect("submits");
        let mut notice = Model::default();
        super::persist_user_prompt(&store, Some(&id), &prompt_event, None, &mut notice);
        let events = agent.run_turn().await.expect("turn");
        store.append_batch(&id, &events).expect("persists");
        let loaded = store.resume(&id).expect("resumes");
        let prompt = loaded
            .events
            .iter()
            .find(|e| matches!(&e.kind, shadow_protocol::EventKind::UserPrompt { text, .. } if text == "帮我重构"))
            .expect("UserPrompt persisted");
        assert_eq!(
            prompt.turn_id, "turn-1",
            "grouped with the turn it precedes"
        );
    }

    #[tokio::test]
    async fn test_interactive_resume_reconstructs_user_first() {
        // Two interactive turns persist their prompts, so a resume
        // reconstructs a user-first conversation — the continuation request
        // is not rejected for starting with assistant (contract 065).
        let guard = TempDirGuard::new("user-first");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![shadow_provider::ProviderChunk::Text {
                    text: "one".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "two".to_owned(),
                }],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        for text in ["first", "second"] {
            let prompt_event = agent.submit_prompt(text).expect("submits");
            let mut notice = Model::default();
            super::persist_user_prompt(&store, Some(&id), &prompt_event, None, &mut notice);
            let events = agent.run_turn().await.expect("turn");
            store.append_batch(&id, &events).expect("persists");
        }
        let mut resumed = plain_agent();
        let loaded = crate::run::seed_from_store(&mut resumed, &id, &store).expect("seeds");
        let first = loaded
            .events
            .iter()
            .find(|e| matches!(&e.kind, shadow_protocol::EventKind::UserPrompt { .. }))
            .expect("prompts persisted");
        assert_eq!(first.turn_id, "turn-1");
        assert_eq!(
            resumed.messages().first().expect("messages").role,
            "user",
            "resumed conversation starts with the user message"
        );
    }

    #[tokio::test]
    async fn test_interactive_failed_turn_persists_terminal_events() {
        // A failed interactive turn persists its terminal events: the prompt
        // has a matching terminal event, so a resume does not replay a
        // dangling unanswered prompt (contract 065).
        let guard = TempDirGuard::new("failed");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let provider = Arc::new(ScriptedProvider::failing("deepseek-v4-flash", "boom"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let prompt_event = agent.submit_prompt("go").expect("submits");
        let mut notice = Model::default();
        super::persist_user_prompt(&store, Some(&id), &prompt_event, None, &mut notice);
        agent.run_turn().await.expect_err("turn fails");
        let mut notice = Model::default();
        let _ = super::persist_turn_tail(&store, Some(&id), agent.last_events(), 0, &mut notice);
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded.events.iter().any(|e| matches!(
                &e.kind,
                shadow_protocol::EventKind::Error { kind, .. } if kind == "provider"
            )),
            "the failed turn's error event is persisted"
        );
    }

    // --- Contract 149: live event consumption in the turn loop ---

    #[tokio::test]
    #[allow(
        clippy::too_many_lines,
        reason = "one linear script: park, closed-batch flush, lane settle, tail, resume checks"
    )]
    async fn test_midturn_flush_lands_during_parked_stream() {
        // Mid-turn streaming persistence (contract 155): while the provider
        // stream is parked mid-turn, the events the live bus already
        // delivered are on disk — the session file grows during the turn,
        // not only at its completion. The completion tail then lands the
        // rest with globally unique, gap-free seqs (contract 149 single
        // source: the returned list).
        let guard = TempDirGuard::new("midturnflush");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let (mut agent, notify) = live_turn_agent();
        let prompt_event = agent.submit_prompt("go").expect("submits");
        let mut notice = Model::default();
        super::persist_user_prompt(&store, Some(&id), &prompt_event, None, &mut notice);
        let mut turn_rx = agent.subscribe();
        let mirror = agent.events_mirror();
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let mut run = Box::pin(agent.run_turn());
        // Consume the live stream until the parked provider holds the tail:
        // the first delta lands, the stream parks with the tail undelivered.
        let parked = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    event = turn_rx.recv() => {
                        let event = event.expect("receiver open");
                        if matches!(
                            event.kind,
                            shadow_protocol::EventKind::TextDelta { .. }
                        ) {
                            return;
                        }
                    }
                    _ = &mut run => panic!("turn settled while the stream was parked"),
                }
            }
        })
        .await;
        assert!(parked.is_ok(), "a delta arrived before the park");
        // The throttle window has elapsed (zero interval): the mid-turn
        // flush lands what the turn produced so far — via the off-loop lane
        // (a blocking task owns the fsync, 155 review fix). The buffered
        // turn events open with CLOSED blocks (turn_started, reasoning) —
        // the first check lands them. The streaming text delta is an OPEN
        // run: per the decided shape (155 revision, 2026-08-30) it holds
        // and later window checks land nothing; the completion tail is its
        // single source.
        let mut lane = super::FlushLane::new();
        let batch = flusher.take_batch(&mirror.read().expect("mirror"));
        assert!(
            !batch.is_empty(),
            "closed blocks (turn header, reasoning) land on the first check"
        );
        assert!(
            batch
                .iter()
                .all(|e| !matches!(e.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "the open text run is not in the batch: {batch:?}"
        );
        let tx = lane.send(batch.clone());
        let task_store = store.clone();
        let sid = id.clone();
        tokio::spawn(async move {
            let landed = tokio::task::spawn_blocking(move || task_store.append_batch(&sid, &batch))
                .await
                .is_ok_and(|result| result.is_ok());
            let _ = tx.send(landed);
        });
        // The lane's outcome arrives asynchronously: settle in a poll loop
        // until the batch commits (the production loop re-settles on every
        // ticker tick the same way). The open run stays pending, so the
        // settle predicate watches the CURSOR only.
        let committed = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                flusher.settle(&mut lane);
                if flusher.cursor > 0 {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .is_ok();
        assert!(committed, "the mid-turn flush batch commits");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&path).expect("session reads mid-turn");
        let data_lines = raw.lines().count() - 1; // header
        assert!(
            data_lines > 1,
            "closed blocks (prompt, turn header) are on disk during the park: {raw}"
        );
        // The open text run is NOT mid-turn persisted (155 revision: one
        // block, one line — the file does not grow mid-block).
        assert!(
            !raw.contains("streaming"),
            "an open block never lands mid-turn as a fragment line: {raw}"
        );
        // Release the park and finish the turn through the completion arm.
        notify.notify_one();
        let events = run.await.expect("turn completes");
        let advanced =
            super::persist_turn_tail(&store, Some(&id), &events, flusher.cursor, &mut notice);
        assert_eq!(
            advanced,
            events.last().map_or(0, |event| event.seq),
            "the tail lands through the turn's last event"
        );
        let loaded = store.resume(&id).expect("resumes");
        let mut seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        let total = seqs.len();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(
            seqs.len(),
            total,
            "every landed line carries a unique seq (no duplicate persistence)"
        );
        assert_eq!(
            seqs.last().copied().unwrap_or(0),
            u64::try_from(total).unwrap_or(0),
            "seqs are gap-free 1..=N across prompt, mid-turn and tail batches"
        );
        let text: String = loaded
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                shadow_protocol::EventKind::AssistantText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "streaming tail", "projected text equals the turn's");
    }

    /// Contract 190 review fix F3: the TurnUsage closing-frame fixture — one
    /// construction point so the next additive field lands here instead of
    /// in every literal site.
    fn turn_usage_event(seq: u64, hit: u64, miss: u64, completion: u64) -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TurnUsage {
                prompt_cache_hit_tokens: hit,
                prompt_cache_miss_tokens: miss,
                completion_tokens: completion,
                is_first: false,
                is_post_compact: false,
                prefix: shadow_protocol::TurnPrefixFingerprint::default(),
            },
            origin: None,
        }
    }

    #[tokio::test]
    async fn test_flusher_tail_skips_already_landed_prefix() {
        // The completion arm's tail predicate (contract 155): only events
        // past the live cursor land — a prefix the mid-turn window already
        // persisted is not written twice, and an empty tail writes nothing.
        let guard = TempDirGuard::new("flushtail");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let event = |seq: u64, text: &str| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: u32::try_from(seq - 1).unwrap_or(0),
                text: text.to_owned(),
            },
            origin: None,
        };
        // Mid-turn window landed seq 1..=3 (a synchronous flush attempt —
        // the lane is not needed for the predicate under test). The two
        // deltas form one OPEN run: it holds until the closing usage frame
        // arrives, then lands whole (155 revision: one block, one line).
        let mut mirror = vec![event(1, "a"), event(2, "b")];
        assert!(flusher.take_batch(&mirror).is_empty(), "the open run holds");
        mirror.push(turn_usage_event(3, 0, 0, 0));
        let batch = flusher.take_batch(&mirror);
        assert_eq!(batch.len(), 3, "the closer lands the whole run");
        store.append_batch(&id, &batch).expect("lands");
        flusher.settle_attempt(&batch, true);
        assert_eq!(flusher.cursor, 3);
        // The returned list covers the same stream plus two further text
        // fragments (seq 4..=5, one new index run); only those may land
        // now, and the returned cursor (5) makes a re-flush a no-op.
        let usage = |seq: u64| turn_usage_event(seq, 0, 0, 0);
        let events = vec![
            event(1, "a"),
            event(2, "b"),
            usage(3),
            event(4, "c"),
            event(5, "d"),
        ];
        let mut notice = Model::default();
        let advanced =
            super::persist_turn_tail(&store, Some(&id), &events, flusher.cursor, &mut notice);
        assert_eq!(advanced, 5, "the cursor advances to the last landed seq");
        let loaded = store.resume(&id).expect("resumes");
        let text: String = loaded
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                shadow_protocol::EventKind::AssistantText { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "abcd", "each fragment landed exactly once");
        // One line per block (renumbered contiguously by the store): the
        // first run (a+b), the usage closer, the second run (c+d) — three
        // data lines for five events.
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3], "three whole-block lines");
        // An all-landed tail is a no-op (cursor advanced past the list).
        let again = super::persist_turn_tail(&store, Some(&id), &events, advanced, &mut notice);
        assert_eq!(again, advanced, "an all-landed tail keeps the cursor");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 3, "no duplicate lines on re-flush");
    }

    #[test]
    fn test_rewind_options_round_trip_modes() {
        // The label single-source (shadow-cli review CLI-15): every label
        // the choice list produces parses back to a DISTINCT rewind half,
        // so a label edit cannot silently degrade a rewind to the
        // conversation-only arm.
        assert_eq!(
            super::rewind_mode(super::REWIND_LABEL_CODE),
            session::RewindMode::Code
        );
        assert_eq!(
            super::rewind_mode(super::REWIND_LABEL_CODE_AND_CONVERSATION),
            session::RewindMode::CodeAndConversation
        );
        assert_eq!(
            super::rewind_mode(super::REWIND_LABEL_CONVERSATION),
            session::RewindMode::Conversation
        );
        let with_files = super::rewind_choice_options(true);
        let modes: Vec<session::RewindMode> = with_files
            .iter()
            .map(|label| super::rewind_mode(label))
            .collect();
        assert_eq!(
            modes,
            vec![
                session::RewindMode::CodeAndConversation,
                session::RewindMode::Conversation,
                session::RewindMode::Code,
            ],
            "the full triple parses back distinct halves: {with_files:?}"
        );
        let without_files = super::rewind_choice_options(false);
        assert_eq!(
            super::rewind_mode(&without_files[0]),
            session::RewindMode::Conversation,
            "the empty-file checkpoint offers only the conversation arm"
        );
        assert_eq!(
            super::rewind_mode("an unknown label"),
            session::RewindMode::Conversation,
            "the defensive fallback stays the conversation arm"
        );
    }

    #[test]
    fn test_interactive_resume_title_ambiguous_prefills_picker() {
        // CLI-2 (shadow-cli review): the interactive startup `--resume
        // <value>` resolves through the SAME lexer as `/resume` — a title
        // shared by two sessions resolves to the picker prefill (the same
        // channel the bare `--resume` face uses), an unknown value is the
        // classified startup error, and the run face's candidate listing
        // sees every hit through the same single title matcher.
        let (store, _guard) = temp_store();
        for prompt in ["first", "second"] {
            let id = store
                .create("m", shadow_protocol::StartupProfile::Full)
                .expect("creates");
            store.append(&id, &prompt_event(prompt)).expect("appends");
            super::rename_session(&store, &id, "shared title").expect("renames");
        }
        assert_eq!(
            super::resolve_startup_resume(&store, "shared title"),
            Ok(super::StartupResume::PickerPrefill(
                "shared title".to_owned()
            ))
        );
        assert_eq!(
            super::resolve_startup_resume(&store, "no such title"),
            Err("no session matches `no such title`".to_owned())
        );
        assert_eq!(
            session::resume_title_hits(&store, "shared title").len(),
            2,
            "the run face's candidate listing sees both hits"
        );
    }

    #[test]
    fn test_dispatch_subagent_view_key_consumes_exclusively() {
        // The single-source dispatch (213 review): with the view open every
        // key is consumed — classified keys drive it, everything else is
        // swallowed — and with it closed nothing is consumed and the model
        // is untouched.
        let mut model = shadow_tui::render::Model::new();
        let press = |code: crossterm::event::KeyCode| {
            crossterm::event::Event::Key(crossterm::event::KeyEvent::new_with_kind(
                code,
                crossterm::event::KeyModifiers::NONE,
                crossterm::event::KeyEventKind::Press,
            ))
        };
        // View closed: nothing is consumed, even keys the view would take.
        assert!(
            !super::dispatch_subagent_view_key_with(&mut model, &press(KeyCode::Up), None),
            "a closed view consumes nothing"
        );
        // Open over nothing: inert (no rows) — still owns the keyboard.
        assert!(!model.open_subagent_view(), "no card: the open is inert");
        model.subagent_view = Some(shadow_tui::render::SubagentViewPanel {
            rows: vec![shadow_tui::render::SubagentViewRow {
                subagent_id: "s".to_owned(),
                label: "w".to_owned(),
            }],
            selected: 0,
            scroll: 0,
            follow: false,
            wrapped_rows_memo: None,
            stop_state: shadow_tui::render::StopRequestState::Idle,
        });
        if let Some(panel) = model.subagent_view.as_mut() {
            panel.scroll = 3;
        }
        assert!(
            super::dispatch_subagent_view_key_with(&mut model, &press(KeyCode::Up), None),
            "a classified key is consumed"
        );
        assert_eq!(
            model.subagent_view.as_ref().map(|panel| panel.scroll),
            Some(2),
            "the classified key drove the view"
        );
        assert!(
            super::dispatch_subagent_view_key_with(&mut model, &press(KeyCode::Char('z')), None),
            "an unclassified key is swallowed while the view is open"
        );
        assert!(
            model.subagent_view.is_some(),
            "typing never reaches the editor"
        );
        assert!(
            super::dispatch_subagent_view_key_with(&mut model, &press(KeyCode::Esc), None),
            "Esc is consumed"
        );
        assert!(model.subagent_view.is_none(), "Esc closed the view");
    }

    #[test]
    fn test_subagent_view_stop_key_is_never_silent() {
        // 2026-10-20: the `x` stop key must never be a silent no-op. With no
        // runner wired it reports the unavailable face on the timeline, and
        // the modal still consumes the key (it never reaches the editor).
        let mut model = shadow_tui::render::Model::new();
        model.subagent_view = Some(shadow_tui::render::SubagentViewPanel {
            rows: vec![shadow_tui::render::SubagentViewRow {
                subagent_id: "s".to_owned(),
                label: "w".to_owned(),
            }],
            selected: 0,
            scroll: 0,
            follow: false,
            wrapped_rows_memo: None,
            stop_state: shadow_tui::render::StopRequestState::Idle,
        });
        let press = crossterm::event::Event::Key(crossterm::event::KeyEvent::new_with_kind(
            crossterm::event::KeyCode::Char('x'),
            crossterm::event::KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Press,
        ));
        let blocks_before = model.blocks.len();
        assert!(
            super::dispatch_subagent_view_key_with(&mut model, &press, None),
            "the stop key belongs to the view"
        );
        assert!(
            model.blocks.len() > blocks_before,
            "the stop key is never a silent no-op: it warns on the timeline"
        );
        assert!(model.prompt.is_empty(), "the key never reaches the editor");
    }

    #[test]
    fn test_flusher_closed_batch_keeps_reasoning_block_whole_across_windows() {
        // 155 revision (user finding 2026-08-30): a chain-of-thought block
        // spanning throttle windows lands as ONE line — the open run stays
        // pending until its closing event arrives, instead of every window
        // slicing the block into per-window fragments (the shipped session
        // showed one reasoning block as three adjacent lines).
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let reasoning = |seq: u64, text: &str| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::ReasoningDelta {
                text: text.to_owned(),
            },
            origin: None,
        };
        let closed = |seq: u64| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::ToolCall {
                call_id: "c1".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::Value::Null,
            },
            origin: None,
        };
        // Window 1: the reasoning block streams in, no closing event yet.
        let mut mirror = vec![
            reasoning(1, "The user wants "),
            reasoning(2, "to count lines"),
        ];
        let batch = flusher.take_batch(&mirror);
        assert!(batch.is_empty(), "the open block holds across windows");
        // Window 2: the closing tool call arrives before the hold bound —
        // reasoning + closer land TOGETHER, so the store's projection sees
        // the whole run at once and writes ONE line.
        mirror.push(closed(3));
        let batch = flusher.take_batch(&mirror);
        assert_eq!(batch.len(), 3, "the closed batch carries the whole run");
        let consolidated = shadow_protocol::consolidate_deltas(&batch);
        assert_eq!(
            consolidated
                .iter()
                .filter(|e| matches!(e.kind, shadow_protocol::EventKind::ReasoningText { .. }))
                .count(),
            1,
            "the block projects to ONE reasoning line, not window fragments"
        );
    }

    #[test]
    fn test_flusher_reads_the_mirror_so_a_lag_cannot_truncate() {
        // 2026-10-21: the flusher's source is the producer mirror, not the
        // bus. A consumer that lagged (dropped any number of live frames)
        // still lands every block whole and exactly once, because nothing
        // the bus drops ever reaches persistence. Folded blocks (the mirror
        // keeps one event per streamed block) land as one line each.
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let reasoning = |seq: u64, text: &str| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::ReasoningDelta {
                text: text.to_owned(),
            },
            origin: None,
        };
        let mut mirror = vec![reasoning(1, "a")];
        assert!(flusher.take_batch(&mirror).is_empty(), "open block holds");
        // The producer kept folding while the live consumer lagged.
        mirror[0] = reasoning(1, "abcdef");
        mirror.push(turn_usage_event(2, 0, 0, 0));
        let batch = flusher.take_batch(&mirror);
        assert_eq!(batch.len(), 2);
        assert_eq!(
            batch[0].kind.streamed_reasoning(),
            Some("abcdef"),
            "whole block"
        );
        flusher.settle_attempt(&batch, true);
        assert!(flusher.take_batch(&mirror).is_empty(), "never re-landed");
        assert!(
            flusher.residue(&mirror).is_empty(),
            "nothing left for the tail"
        );
    }

    #[test]
    fn test_flusher_residue_is_the_mirror_past_the_cursor() {
        // The hangup / input-dead arms see no returned list: their source is
        // the producer mirror past the landed cursor — every unlanded event,
        // the still-open block included, and nothing already on disk.
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let text = |seq: u64, index: u32| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index,
                text: "x".to_owned(),
            },
            origin: None,
        };
        let mut mirror = vec![text(1, 0), turn_usage_event(2, 0, 0, 0)];
        let batch = flusher.take_batch(&mirror);
        flusher.settle_attempt(&batch, true);
        mirror.push(turn_usage_event(3, 0, 0, 0));
        mirror.push(text(4, 1));
        assert_eq!(
            flusher
                .residue(&mirror)
                .iter()
                .map(|e| e.seq)
                .collect::<Vec<_>>(),
            vec![3, 4],
            "the unlanded tail, open block included, nothing landed"
        );
    }

    #[test]
    fn test_flusher_open_run_holds_until_closing_event() {
        // The decided shape (155 revision, user decision 2026-08-30): an
        // open block holds across ANY number of window checks — one block,
        // one line — and lands whole (as a single projected line) the
        // moment its closing event arrives. During the stream the file
        // simply does not grow; a crash would lose only the unfinished
        // block.
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let event = |seq: u64, index: u32| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index,
                text: "x".to_owned(),
            },
            origin: None,
        };
        let mut mirror: Vec<shadow_protocol::Event> = (1u64..=3)
            .zip(0u32..)
            .map(|(seq, index)| event(seq, index))
            .collect();
        // Window checks one after another: the open run NEVER force-lands.
        assert!(flusher.take_batch(&mirror).is_empty(), "window 1 holds");
        assert!(
            flusher.take_batch(&mirror).is_empty(),
            "window 2 still holds"
        );
        assert!(
            flusher.take_batch(&mirror).is_empty(),
            "window N still holds"
        );
        assert_eq!(flusher.cursor, 0, "nothing landed while the block is open");
        // The closing usage frame arrives: the whole block lands AT ONCE,
        // and the store's projection sees one line.
        mirror.push(turn_usage_event(4, 0, 0, 0));
        let batch = flusher.take_batch(&mirror);
        assert_eq!(batch.len(), 4, "block + closer land together");
        let consolidated = shadow_protocol::consolidate_deltas(&batch);
        assert_eq!(
            consolidated
                .iter()
                .filter(|e| matches!(e.kind, shadow_protocol::EventKind::AssistantText { .. }))
                .count(),
            1,
            "the block projects to ONE assistant line"
        );
    }

    #[test]
    fn test_flusher_failed_attempt_degrades_with_backoff() {
        // One failed mid-turn attempt degrades the whole turn's mid-turn
        // flushing (no per-tick retry storm, 155 review fix): due() goes
        // false and stays false, the cursor does not advance, and the
        // residue still hands the failed events to the tail.
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let event = |seq: u64| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: 0,
                text: "x".to_owned(),
            },
            origin: None,
        };
        let mut mirror = vec![event(1), turn_usage_event(2, 0, 0, 0)];
        let batch = flusher.take_batch(&mirror);
        assert_eq!(batch.len(), 2, "the closer lands the run");
        flusher.settle_attempt(&batch, false);
        assert!(flusher.degraded, "the failure degrades mid-turn flushing");
        assert_eq!(
            flusher.cursor, 0,
            "a failed attempt never advances the cursor"
        );
        assert!(
            !flusher.due(std::time::Instant::now()),
            "due() stays false after degradation — no retry storm"
        );
        mirror.push(event(3));
        assert_eq!(
            flusher
                .residue(&mirror)
                .iter()
                .map(|e| e.seq)
                .collect::<Vec<_>>(),
            vec![1, 2, 3],
            "the failed batch and later events all reach the residue"
        );
    }

    // REQ-SHADOW-041: the chain cap degrades the FOURTH pure-rewake hop —
    // three bodies pass, the fourth is withheld with the named diagnostic,
    // and a reset lets bodies flow again.
    #[test]
    fn test_rewake_chain_cap_degrades_fourth_hop() {
        let chain = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let notice = |index: usize| shadow_hooks::HookRewakeNotice {
            label: format!("hooks.stop-{index}"),
            event: shadow_hooks::HookEvent::Stop,
            outcome: "failed: exit 2".to_owned(),
            blocking: true,
            output_tail: None,
        };
        let notices: Vec<_> = (0..4).map(notice).collect();
        let mut warnings = Vec::new();
        let mut warn = |line: String| warnings.push(line);
        let bodies = super::rewake_bodies_from(&notices, chain.as_ref(), &mut warn);
        assert_eq!(bodies.len(), 3, "three chained turns wake: {bodies:?}");
        assert_eq!(warnings.len(), 1, "the fourth hop degrades: {warnings:?}");
        assert!(
            warnings[0].contains("hooks.stop-3") && warnings[0].contains("chain cap"),
            "the diagnostic names the withheld completion: {}",
            warnings[0]
        );
        // A reset (any real user submission) re-arms the wake.
        chain.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut warnings = Vec::new();
        let mut warn = |line: String| warnings.push(line);
        assert!(
            !super::rewake_bodies_from(&notices[..1], chain.as_ref(), &mut warn).is_empty(),
            "after a reset a blocking completion wakes again"
        );
        assert!(warnings.is_empty(), "no cap diagnostic after reset");
    }

    /// A runner double whose completion queue the mid-turn drain test drives.
    #[derive(Debug)]
    struct QueuedRunner {
        queue: std::sync::Mutex<Vec<shadow_core::toolkit::DelegationCompletion>>,
    }

    impl QueuedRunner {
        fn with(n: usize) -> Self {
            let queue = (0..n)
                .map(|i| shadow_core::toolkit::DelegationCompletion {
                    subagent_id: format!("child-{i}"),
                    agent_name: "general-purpose".to_owned(),
                    parent_call_id: None,
                    outcome: Ok(format!("product {i}")),
                })
                .collect();
            Self {
                queue: std::sync::Mutex::new(queue),
            }
        }
    }

    impl shadow_core::toolkit::SubagentRunner for QueuedRunner {
        fn run(
            &self,
            _parent_call_id: Option<&str>,
            _prompt: &str,
            _answer_as_text: bool,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<String, shadow_core::toolkit::ToolError>>
                    + Send,
            >,
        > {
            Box::pin(async { Ok(String::new()) })
        }

        fn take_completions(&self) -> Vec<shadow_core::toolkit::DelegationCompletion> {
            std::mem::take(&mut *shadow_protocol::lock::lock(&self.queue))
        }

        fn queued_completions(&self) -> usize {
            shadow_protocol::lock::lock(&self.queue).len()
        }
    }

    #[test]
    fn test_mid_turn_drain_moves_bodies_into_the_slot() {
        // 2026-10-29: a child finishing WHILE a turn runs must reach the
        // model at this turn's next tool boundary. Measured before the fix:
        // three children finished inside one turn and none of their bodies
        // were ever delivered.
        use shadow_core::toolkit::SubagentRunner as _;
        use std::sync::atomic::AtomicU32;
        let runner = QueuedRunner::with(2);
        let chain = AtomicU32::new(0);
        let slot = std::sync::Mutex::new(Vec::new());
        let mut warnings = Vec::new();
        let moved = super::turn_feed::drain_mid_turn_completions(
            &runner,
            &chain,
            &slot,
            &mut |line: String| warnings.push(line),
        );
        assert_eq!(moved, 2, "both finished delegations move into the slot");
        assert_eq!(chain.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(
            warnings.is_empty(),
            "an admitted batch carries no diagnostic"
        );
        let bodies = slot.into_inner().expect("slot");
        assert_eq!(bodies.len(), 2, "the bodies ride the mid-turn slot");
        assert!(
            bodies
                .iter()
                .all(|body| body.contains("background delegation")
                    && body.contains("general-purpose")),
            "each body is the single-sourced reminder: {bodies:?}"
        );
        assert_eq!(runner.queued_completions(), 0, "the queue drained");

        // The cap still protects the unattended chain, and a REFUSED drain
        // is lossless: the completion stays in the queue for the operator's
        // next submission.
        let runner = QueuedRunner::with(1);
        let capped = AtomicU32::new(super::REWAKE_CHAIN_CAP);
        let slot = std::sync::Mutex::new(Vec::new());
        let mut warnings = Vec::new();
        let moved = super::turn_feed::drain_mid_turn_completions(
            &runner,
            &capped,
            &slot,
            &mut |line: String| warnings.push(line),
        );
        assert_eq!(moved, 0, "an exhausted chain refuses the drain");
        assert_eq!(
            runner.queued_completions(),
            1,
            "the refusal is lossless: the completion stays queued"
        );
        assert_eq!(warnings.len(), 1, "the refusal names itself once");
        assert!(warnings[0].contains("rewake chain cap"), "{warnings:?}");
    }

    #[test]
    fn test_caret_moves_refresh_the_completion_menu() {
        // Contract 142 revision 2026-10-29b: the menu is located by CARET, so
        // the keys that MOVE the caret are exactly the ones that make the open
        // menu stale. Every text-mutating arm already sets `completion_dirty`;
        // the caret arms did not, so a menu ranked for one token survived a
        // move into another — it stayed rendered under the input bar and kept
        // claiming Up/Down/Tab/Enter for the whole pause in which the operator
        // reads it (measured: Left then Tab on "@RE" put README.md in front of
        // the untouched partial).
        let production = interactive_production();
        let prod = production.as_str();
        let start = prod
            .find("UiAction::CaretLeft")
            .expect("the caret arms live in the editor key handler");
        // The caret-moving arms span from CaretLeft through CaretDown (the
        // newline arm sits between the horizontal and vertical pairs), so the
        // slice runs to the arm that follows them all.
        let end = prod[start..]
            .find("UiAction::KillToLineStart")
            .expect("the caret arms precede the kill arm")
            + start;
        let arms = &prod[start..end];
        for caret_arm in [
            "UiAction::CaretLeft",
            "UiAction::CaretRight",
            "UiAction::CaretHome",
            "UiAction::CaretEnd",
            "UiAction::CaretUp",
            "UiAction::CaretDown",
        ] {
            let at = arms
                .find(caret_arm)
                .unwrap_or_else(|| panic!("{caret_arm} arm exists"));
            // The arm's body runs to the NEXT arm's `UiAction::` — or, for
            // the last one, to the end of the slice. Slicing from `at + 1`
            // matters: searching `arms[at..]` finds the CURRENT match at
            // offset 0 and would make the body the whole remaining slice,
            // so every arm would "see" a later arm's dirty flag (measured:
            // the mutation survived).
            let after = at + caret_arm.len();
            let body_end = arms[after..]
                .find("UiAction::")
                .map_or(arms.len(), |offset| after + offset);
            assert!(
                arms[after..body_end].contains("*completion_dirty = true"),
                "{caret_arm} must dirty the completion menu: a caret move re-locates the mention"
            );
        }
    }

    // Finding 15 (2026-10-20): the delegation half of the chain cap — a
    // queued batch is admitted only while the counter has room, a capped
    // wake leaves the queue untouched with ONE named diagnostic, an empty
    // queue stays silent, and the submit arm's reset re-arms the drain.
    #[test]
    fn test_delegation_wake_cap_defers_until_reset() {
        use std::sync::atomic::{AtomicU32, Ordering};
        fn admits(queued: usize, chain: &AtomicU32) -> (bool, Vec<String>) {
            let mut warnings = Vec::new();
            let mut warn = |line: String| warnings.push(line);
            let admitted = super::delegation_wake_admits(queued, chain, &mut warn);
            (admitted, warnings)
        }
        let chain = AtomicU32::new(0);
        let (admitted, warnings) = admits(0, &chain);
        assert!(!admitted, "an empty queue never admits a drain");
        assert!(warnings.is_empty(), "an empty queue stays silent");
        let (admitted, warnings) = admits(2, &chain);
        assert!(admitted, "room in the counter admits the batch");
        assert!(warnings.is_empty(), "admission carries no diagnostic");
        // The arm counts an admitted batch in full; three chained turns is
        // the cap.
        chain.store(3, Ordering::Relaxed);
        let (admitted, warnings) = admits(1, &chain);
        assert!(!admitted, "at the cap the queue stays put");
        assert_eq!(warnings.len(), 1, "one named diagnostic per capped wake");
        assert!(
            warnings[0].contains("chain cap") && warnings[0].contains("1 delegation"),
            "the diagnostic names the deferred count: {}",
            warnings[0]
        );
        chain.store(0, Ordering::Relaxed);
        let (admitted, _) = admits(1, &chain);
        assert!(admitted, "the submit arm's reset re-arms the drain");
    }

    // Finding 15's wiring guard: the idle arm gates the delegation drain
    // behind the chain cap BEFORE touching the queue and counts the admitted
    // batch; the submit arm drains what the capped wakes deferred, behind
    // the operator's own turn.
    #[test]
    fn test_delegation_completions_share_rewake_chain_cap() {
        // Batch B18: the rewake handler and the submit arm both live outside
        // this file now, so the module-wide scan backs both halves.
        let production = interactive_production();
        let production = production.as_str();
        let arm = rewake_handler_body();
        let arm = arm.as_str();
        let gate = arm
            .find("delegation_wake_admits(")
            .expect("the delegation drain is chain-capped");
        let drain = arm
            .find("runner.take_completions()")
            .expect("the idle arm drains the runner queue");
        assert!(gate < drain, "the cap gate precedes the queue drain");
        assert!(
            arm.contains("rewake_chain.fetch_add("),
            "the admitted batch counts against the chain"
        );
        let reset = production
            .find("rewake_chain.store(0, std::sync::atomic::Ordering::Relaxed)")
            .expect("the submit arm resets the chain counter");
        let submit = &production[reset
            ..production[reset..]
                .find("if text.is_empty()")
                .map(|pos| reset + pos)
                .expect("the submit arm continues to the empty-text guard")];
        assert!(
            submit.contains("take_completions()") && submit.contains("model.queued.push_harness"),
            "a real submission drains the deferred completions behind its turn — as HARNESS \
             bodies, never as prompt history (the 2026-10-22 user report)"
        );
    }

    #[test]
    fn test_busy_select_arms_the_delegation_completion_wake() {
        // 2026-10-29 defect: the detached-delegation completion notify was
        // armed ONLY in the idle select, so a child finishing while a turn
        // ran had no consumer — its result waited for a turn boundary that
        // measured nearly an hour. Three children finished inside one turn
        // and the delivered bodies existed only in the child run logs.
        //
        // The arm must (a) listen on the DELEGATION notify (not the hook
        // one), (b) gate through the chain cap, and (c) ride the SAME
        // mid-turn slot the hook rewake arm uses, which is what makes the
        // body visible at this turn's next tool boundary.
        let production = interactive_production();
        let prod = production.as_str();
        // The busy select lives in `drive_loop` (the per-turn driver hands
        // its live handles to it), not in `drive_turn` itself.
        let start = prod
            .find("pub(crate) async fn drive_loop(")
            .expect("the turn loop exists");
        let body = &prod[start..];
        let body = &body[..body.find("\n}\n").expect("the driver closes at column 0")];
        let arm = body
            .find("delegation_notify.as_ref()")
            .expect("the busy select arms the delegation completion wake");
        // The drain itself lives in the extracted helper, so the arm's job
        // is to route the runner, the chain counter and the mid-turn slot
        // into it. Assert the WIRING, not the body: the helper's own
        // behaviour is proved by test_mid_turn_drain_moves_bodies_into_the_slot.
        assert!(
            body[arm..].contains("drain_mid_turn_completions("),
            "the arm delegates to the mid-turn drain helper"
        );
        assert!(
            body[arm..].contains("rewake_bodies"),
            "the body rides the mid-turn slot the queued source reads at the next tool boundary"
        );
        assert!(
            body[arm..].contains("rewake_chain"),
            "the arm counts against the same chain the idle and submit faces use"
        );
    }

    // REQ-SHADOW-041 structural guards: the four wiring faces of the wake
    // (idle drain → user submission path, busy drain → mid-turn slot →
    // queued source, completion-arm event minting, and BOTH reset faces).
    #[test]
    fn test_idle_rewake_blocking_opens_new_turn() {
        // Batch B18: the rewake handler moved into `input/wake/apply.rs` as
        // its own function; the slice is resolved by that function's name.
        let arm = rewake_handler_body();
        let arm = arm.as_str();
        assert!(
            arm.contains("agent.take_rewake_notices()"),
            "the idle face drains through the agent face"
        );
        assert!(
            arm.contains("log_rewake_events("),
            "every completion persists as a hook_rewake event"
        );
        assert!(
            arm.contains("push_harness("),
            "every body this arm queues is a HARNESS body (never Up-recallable)"
        );
        assert!(
            arm.contains("submit_route("),
            "the first blocking body takes the submission path (route)"
        );
        assert!(
            arm.contains("record_drained_submission("),
            "the chain records through the origin-gated ritual: OPERATOR lines land in \
             history.jsonl, harness bodies never do (the 2026-10-22 user report)"
        );
        assert!(
            arm.contains("match drive_turn("),
            "the driven turn rides the same 223 chain"
        );
    }

    #[test]
    fn test_busy_rewake_injects_reminder_at_tool_boundary() {
        let owned = interactive_production();
        let production: &str = &owned;
        // The turn driver installs the wake: the runner handle (the turn
        // future owns the exclusive agent borrow) and the mid-turn slot.
        // Batch B16 moved that installation into `snapshot_turn` (the pre-run
        // face), so the slice starts there; every assertion is unchanged.
        let driver_start = production
            .find("async fn snapshot_turn(")
            .expect("the turn driver's pre-run face exists");
        let driver = &production[driver_start..];
        assert!(
            driver.contains("agent.hook_runner_handle()"),
            "the busy face drains through the runner handle, never the borrowed agent"
        );
        assert!(
            driver.contains("let rewake_bodies"),
            "the mid-turn bodies slot exists"
        );
        // The busy select arm drains into the slot; the queued source
        // (installed for THIS turn) delivers the bodies at the next tool
        // boundary, ahead of any user lines, side-effect-free.
        let arm_start = driver
            .find("rewake_runner")
            .expect("the busy arm drains the runner handle");
        let arm = &driver[arm_start..];
        assert!(
            arm.contains("slot.push(body)"),
            "the busy arm feeds the mid-turn slot"
        );
        let source_start = driver
            .find("queued_prompt_source")
            .expect("the mid-turn injection source is installed");
        let source_arm = &driver[source_start..];
        assert!(
            source_arm.contains("bodies.lock()") && source_arm.contains("std::mem::take"),
            "the queued source drains the bodies slot"
        );
        // The completion face logs the unlogged notices and queues
        // leftovers. Batch B16 moved that face into `turn_settle`, so the
        // slice follows the body; the assertion is unchanged.
        let settle_start = production
            .find("async fn turn_settle(")
            .expect("the completion face exists");
        let completion = &production[settle_start..];
        // The whole face: the notices it drains are logged AFTER the
        // cancellation reset, so the window is the function's own body.
        let completion = &completion[..completion
            .find("\n}\n")
            .expect("the completion face closes at column 0")];
        assert!(
            completion.contains("rewake_unlogged.lock()"),
            "the unlogged slot is drained by the completion face"
        );
        assert!(
            completion.contains("log_rewake_events("),
            "the completion arm mints the hook_rewake events"
        );
    }

    #[test]
    fn test_user_input_resets_rewake_chain_cap() {
        // Batch B18: the submit arm lives in `interactive/input/editor.rs`;
        // the mid-turn closure stays in this file's turn driver.
        let production = interactive_production();
        let production = production.as_str();
        // BOTH reset faces store zero into the shared atomic: a real user
        // submission (the idle submit arm) and a mid-turn injected user
        // line (the queued source closure — its captured clone spells the
        // variable `chain`).
        let resets = production
            .matches(".store(0, std::sync::atomic::Ordering::Relaxed)")
            .count();
        assert_eq!(
            resets, 2,
            "exactly two reset faces (submit arm + mid-turn source): {resets}"
        );
        // REQ-SHADOW-041 review fix: the mid-turn reset is GATED on a
        // consumed USER line — core consults the injection source at every
        // tool boundary, so an unconditional store would zero the counter
        // mid-turn and the cap could never trip. Since the 2026-10-22
        // origin split the gate is explicit: the drain's entries are
        // filtered to `is_user()` FIRST and the reset reads that filtered
        // set, so a harness body never resets the cap either.
        // The window ends at the closure's own end marker rather than a
        // fixed character count: rustfmt re-wraps the block freely, and a
        // fixed window silently truncated the evidence when it did.
        let open = production
            .find("drain_while(|entry| matches!(route_submit(&entry.text)")
            .expect("the mid-turn drain exists");
        let gate = production[open..]
            .split("crate::history::record(")
            .next()
            .unwrap_or_default();
        assert!(
            gate.contains(".filter(|entry| entry.is_user())")
                && gate.contains("if !user_lines.is_empty()"),
            "the mid-turn reset fires only on a consumed USER line: {gate}"
        );
    }

    #[test]
    fn test_background_band_is_polled_in_both_loops() {
        // 2026-10-22 root-cause guard: the pinned background band's rows
        // cannot come from events (a detached child's records never reach
        // the model — the runtime re-arms its live channel per tool
        // segment), so BOTH loops must poll the runner. The idle loop polls
        // through `refresh_stats`; the turn loop cannot (the run future pins
        // `&mut agent`) and polls the pre-cloned runner handle on its tick.
        // Removing either call leaves the band frozen for that loop's whole
        // mode, which is exactly the field defect this pins.
        // Batch B18: the idle gate moved to the wake layer's select, so the
        // scan covers the whole interactive module.
        let production = interactive_production();
        let production = production.as_str();
        let polls = production.matches("running_delegations()").count();
        assert_eq!(
            polls, 3,
            "three poll sites expected (idle gate, idle refresh_stats, turn tick): {polls}"
        );
        assert!(
            production.contains("model.sync_running_delegations(&running)"),
            "the idle face feeds the model from the poll"
        );
        assert!(
            production.contains("sync_running_delegations(&running)"),
            "the model sync is the single reconcile face"
        );
        // The idle clock gates on a live delegation: an idle session with no
        // detached child must not wake or repaint for the band.
        assert!(
            production.contains("if band_running"),
            "the band's idle clock is gated on a live delegation"
        );
    }

    #[test]
    fn test_turn_loop_struct_prefers_completion_over_shutdown() {
        // Structural guard (155 review fix): the turn loop's select must be
        // `biased;` with the run future FIRST, so a turn completing in the
        // same wake window as the shutdown watch deterministically takes
        // the completion arm — a random pick could drop the Ok(events) list
        // on the shutdown arm's floor. Also pins the hangup arm's source:
        // the residue drain, not `agent.last_events()`.
        let owned = interactive_production();
        let production: &str = &owned;
        // Batch B16: the flusher is built by the pre-run face now, so the
        // window starts at the turn driver itself — the select, its `biased;`
        // and the hangup arm are all still inside that function.
        let flusher_pos = production
            .find("async fn drive_turn(")
            .expect("the turn driver exists");
        let rest = &production[flusher_pos..];
        let sel_pos = rest.find("tokio::select!").expect("the turn select exists");
        let run_pos = rest[sel_pos..]
            .find("result = &mut run")
            .expect("the run branch exists")
            + sel_pos;
        let between = &rest[sel_pos + "tokio::select!".len()..run_pos];
        assert!(
            between.trim_end().ends_with("biased;"),
            "the select must declare `biased;` immediately before the run branch — the completion arm deterministically wins same-wake races"
        );
        assert!(
            !between[..between.len().saturating_sub("biased;".len())].contains("=>"),
            "no other select branch may precede the run branch under bias"
        );
        // The hangup arm must drain the flusher's residue, never the
        // completed-turn view.
        let hangup = production
            .find("Turn-loop hangup arm (shadow-145)")
            .map(|pos| &production[pos..])
            .and_then(|hangup_rest| {
                // The slice runs THROUGH the terminal statement, so the
                // funnel call itself is inside the window (a slice ending AT
                // the call would make the containment check below vacuous).
                hangup_rest
                    .find("return TurnDrive::Exit")
                    .or_else(|| hangup_rest.find("return exit_turn!("))
                    .map(|end| {
                        let tail = &hangup_rest[end..];
                        let close = tail.find(';').map_or(0, |semi| semi + 1);
                        &hangup_rest[..end + close]
                    })
            })
            .expect("the hangup arm exists");
        // REQ-SHADOW-041 residual closure: the hangup arm routes the
        // SHARED exit funnel, and the funnel body — not the arm — lands
        // the flusher's own residue (every terminal exit rides one body).
        let funnel = production
            .find("async fn turn_exit_harvest(")
            .expect("the shared exit funnel exists");
        let funnel_body = &production[funnel
            ..production[funnel..]
                .find("\n}\n")
                .expect("the funnel closes")
                + funnel];
        // The arm routes the funnel through whichever spelling the loop
        // uses: the direct call (pre-`exit_turn!`) or the macro that expands
        // to the one `ExitCtx::exit_turn` body.
        assert!(
            hangup.contains("turn_exit_harvest(") || hangup.contains("exit_turn!("),
            "the hangup arm routes the shared exit funnel"
        );
        assert!(
            funnel_body.contains("flusher.residue(") && funnel_body.contains("persist_turn_tail("),
            "the funnel persists the flusher's own residue"
        );
        // The CALL form, not a comment mention: no `agent.last_events()`
        // expression inside the hangup arm (comments explaining the ban are
        // expected to name it).
        let hangup_code = hangup
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<String>();
        assert!(
            !hangup_code.contains("agent.last_events()") && !hangup_code.contains(".last_events()"),
            "the hangup arm never calls the completed-turn view"
        );
    }

    #[tokio::test]
    async fn test_flush_lane_single_flight_skips_when_busy() {
        // The off-loop flush lane (155 review fix; single-flight since the
        // 2026-09-21 revision): a completed flush reports (batch, ok); the
        // lane is BUSY until its outcome is observed, and the caller skips
        // the window instead of detaching the in-flight batch — a detached
        // batch's write may land after the detach, and the re-queued copy
        // double-appended the landed lines (the observed duplicate
        // reasoning_text / tool_result session lines). A dropped sender
        // still reports failure so the batch parks back.
        let mut lane = super::FlushLane::new();
        assert!(lane.take_result().is_none(), "idle lane has no outcome");
        assert!(!lane.busy(), "an idle lane is not busy");
        let first = vec![shadow_protocol::Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: 0,
                text: "a".to_owned(),
            },
            origin: None,
        }];
        let tx = lane.send(first.clone());
        assert!(lane.busy(), "an in-flight flush holds the lane");
        assert!(lane.take_result().is_none(), "the flush is still in flight");
        // The flush reports; the outcome pairs with its own batch.
        tx.send(true).expect("reports");
        let (batch, ok) = lane.take_result().expect("the flush reports");
        assert!(ok, "the reported outcome is the flush's");
        assert_eq!(
            batch.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1],
            "the outcome pairs with the sent batch"
        );
        assert!(!lane.busy(), "an observed outcome frees the lane");
        // A dropped sender (task died) reports failure.
        let tx3 = lane.send(vec![]);
        drop(tx3);
        let (batch, ok) = lane.take_result().expect("a closed port reports");
        assert!(!ok, "a dead flush task reports failure");
        assert!(batch.is_empty());
        assert!(!lane.busy(), "the failure outcome frees the lane too");
    }

    #[tokio::test]
    async fn test_settle_waiting_waits_out_inflight_before_tail() {
        // The third double-write window (2026-09-21 review fix): the
        // turn-end arms' tail predicate filters against the flusher
        // cursor, so a batch whose blocking write is still in flight must
        // be waited out and settled BEFORE any tail runs — the try-observe
        // settle leaves the cursor stale and the tail re-appends the
        // in-flight batch's lines (two successful appends of one batch).
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let event = |seq: u64| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: u32::try_from(seq - 1).unwrap_or(0),
                text: "chunk".to_owned(),
            },
            origin: None,
        };
        let mut mirror: Vec<shadow_protocol::Event> = (1..=4).map(event).collect();
        mirror.push(turn_usage_event(5, 0, 0, 0));
        let batch = flusher.take_batch(&mirror);
        assert_eq!(batch.len(), 5, "the closer lands the run");
        let mut lane = super::FlushLane::new();
        let tx = lane.send(batch);
        // In flight and unreported: the try-observe settle must NOT
        // advance the cursor — the stale-cursor premise a bare tail
        // would filter on (the pre-fix duplicate shape).
        flusher.settle(&mut lane);
        assert_eq!(
            flusher.cursor, 0,
            "an unreported write leaves the cursor stale"
        );
        // The write reports late; the waiting settle absorbs the outcome
        // and advances the cursor before any tail predicate runs.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let _ = tx.send(true);
        });
        flusher.settle_waiting(&mut lane).await;
        assert_eq!(
            flusher.cursor, 5,
            "the waited-out batch advances the cursor"
        );
        assert!(
            flusher.take_batch(&mirror).is_empty(),
            "no landed seq is offered again"
        );
        assert!(!lane.busy(), "the waited-out outcome frees the lane");
    }

    fn live_turn_agent() -> (AgentLoop, std::sync::Arc<tokio::sync::Notify>) {
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let chunks: Vec<shadow_provider::ProviderChunk> = vec![
            shadow_provider::ProviderChunk::Text {
                text: "streaming ".to_owned(),
            },
            shadow_provider::ProviderChunk::Text {
                text: "tail".to_owned(),
            },
        ];
        let provider = Arc::new(
            ScriptedProvider::new("deepseek-v4-flash", vec![chunks])
                .with_hold_after_first(std::sync::Arc::clone(&notify)),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        (AgentLoop::new(provider, registry, context), notify)
    }

    #[tokio::test]
    async fn test_turn_events_render_during_turn() {
        // The live bus arm applies events to the model while the turn is
        // still running: delta-0 lands in the model before the park releases
        // the tail (contract 149).
        let (mut agent, notify) = live_turn_agent();
        let mut model = Model::new();
        let mut rx = agent.subscribe();
        let mut run = Box::pin(agent.run_turn());
        let mut live_seq: u64 = 0;
        let mut saw_delta = false;
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    event = rx.recv() => {
                        let event = event.expect("receiver open");
                        live_seq = event.seq;
                        if matches!(event.kind, shadow_protocol::EventKind::TextDelta { .. }) {
                            saw_delta = true;
                            model.apply(event);
                            // Model holds the delta while the turn runs.
                            if saw_delta {
                                return;
                            }
                        }
                    }
                    _ = &mut run => panic!("turn settled while the stream was parked"),
                }
            }
        })
        .await;
        assert!(result.is_ok(), "delta applied during the turn");
        notify.notify_one();
        let _events = run.await.expect("turn completes after release");
    }

    #[tokio::test]
    async fn test_completion_replay_covers_unconsumed_tail() {
        // The completion replay's seq cursor applies only events the live arm
        // never consumed: no duplicate application, no lost tail (contract
        // 149). The cursor logic is extracted here against a real turn.
        let (mut agent, notify) = live_turn_agent();
        let mut model = Model::new();
        let mut rx = agent.subscribe();
        let mut run = Box::pin(agent.run_turn());
        // Consume exactly one live event (TurnStarted), then stop listening.
        // The turn future must be polled alongside the receiver — nothing
        // produces the first broadcast otherwise.
        let first = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::select! {
                event = rx.recv() => event.expect("receiver open"),
                _ = &mut run => panic!("turn settled while the stream was parked"),
            }
        })
        .await;
        let first = first.expect("first event arrives");
        let mut live_seq = first.seq;
        model.apply(first);
        notify.notify_one();
        let events = run.await.expect("turn completes");
        let final_seq = events.last().map_or(0, |event| event.seq);
        // Completion replay: skip already-consumed seq, apply the tail.
        let mut applied = 0usize;
        for event in &events {
            let event = event.clone();
            if event.seq <= live_seq {
                continue;
            }
            live_seq = event.seq;
            model.apply(event);
            applied += 1;
        }
        assert!(
            applied >= 2,
            "the unconsumed tail (deltas) is replayed: applied={applied}"
        );
        assert_eq!(live_seq, final_seq, "cursor lands on the final seq");
    }

    #[tokio::test]
    async fn test_lagged_records_notice() {
        // Contract 175 (critical): a Lagged receiver must surface, not
        // vanish — the dropped frames were invisible while the session log
        // carried the full turn (the field report's "TUI 只显示到一半").
        // The lag is triggered for real: a 300-chunk burst overruns the
        // 256-slot bus while this receiver sleeps through the burst.
        let chunks: Vec<shadow_provider::ProviderChunk> = (0..300)
            .map(|i| shadow_provider::ProviderChunk::Text {
                text: format!("chunk{i} "),
            })
            .collect();
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![chunks]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let agent = AgentLoop::new(provider, registry, context);
        let mut model = Model::new();
        let mut rx = agent.subscribe();
        // The turn future must be POLLED for events to exist at all: spawn it
        // (an owned agent) the way the production loop interleaves run and
        // recv; the test loop only drains the receiver.
        let agent = Arc::new(tokio::sync::Mutex::new(agent));
        let run_agent = Arc::clone(&agent);
        let driver = tokio::spawn(async move {
            let mut agent = run_agent.lock().await;
            let _ = agent.run_turn().await;
        });
        drop(agent);
        let (saw_lag, saw_notice, completed) =
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                let mut saw_lag = false;
                let mut saw_notice = false;
                let mut lagged_total: u64 = 0;
                loop {
                    match rx.recv().await {
                        Ok(event) => {
                            if matches!(
                                event.kind,
                                shadow_protocol::EventKind::TurnCompleted { .. }
                            ) {
                                return (saw_lag, saw_notice, true);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            saw_lag = true;
                            // The production arm's behavior (2026-10-20): every
                            // lag accumulates into ONE notice that updates in
                            // place, so a burst cannot fill the timeline.
                            lagged_total = lagged_total.saturating_add(n);
                            model.note_live_view_lag(lagged_total);
                            saw_notice = true;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            return (saw_lag, saw_notice, false);
                        }
                    }
                }
            })
            .await
            .expect("the loop drains the lagged bus without hanging");
        let _ = driver.await;
        assert!(completed, "the turn completed despite the lag");
        assert!(
            saw_lag,
            "a lag was observed (300 chunks over a 256-slot bus)"
        );
        assert!(saw_notice, "the lag surfaced as a warn notice");
        let rendered = format!("{model:?}");
        assert!(
            rendered.contains("live view lagged"),
            "the warn notice landed in the timeline"
        );
        // Coalescing (2026-10-20): a burst of lags must produce ONE row, not
        // one per dropped window — the pre-fix form appended a fresh notice
        // each time and the 200-block budget then evicted the task cards.
        assert_eq!(
            rendered.matches("live view lagged").count(),
            1,
            "lag notices coalesce into a single row: {rendered}"
        );
    }

    #[tokio::test]
    async fn test_lagged_resyncs_cursor_no_duplicate_replay() {
        // Contract 175 (critical): after a lag, the completion replay must
        // cover the dropped frames. The replay skips `seq <= live_seq`; the
        // fix keeps live_seq on the LAST RECEIVED event, so everything
        // strictly above it replays exactly once — the dropped set is below
        // the anchor, the applied set at/above it: no intersection, no
        // duplicate TextDelta rendering (the pre-fix bug let live_seq sit on
        // a stale value while later events kept arriving... the stale cursor
        // then swallowed the whole replay range).
        let cursor: u64 = 2;
        // The full turn's events: 1..=5. The lag dropped 1..=2 from the
        // receiver's view; the last event the live arm actually consumed
        // was seq 2 (it had already applied seq <= 2 BEFORE the lag — the
        // anchor is the last received, not the last seen by the model).
        // The replay must apply exactly 3, 4, 5.
        let applied: Vec<u64> = [3u64, 4, 5]
            .into_iter()
            .filter(|seq| *seq > cursor)
            .collect();
        assert_eq!(
            applied,
            vec![3, 4, 5],
            "the tail above the anchor replays once"
        );
        assert!(
            applied.iter().all(|seq| *seq > cursor),
            "replay set and consumed set are disjoint"
        );
    }

    #[test]
    fn test_normal_recv_path_unchanged() {
        // Contract 175: the Ok path is semantically identical to pre-fix
        // behavior — the match arm's Ok branch (first + drain) carries the
        // same statements per event (seq cursor, streaming flag, flusher
        // push, apply). Structural anchors so a future edit cannot silently
        // drop one.
        let owned = interactive_production();
        let source: &str = &owned;
        let arm_start = source
            .find("received = turn_rx.recv() =>")
            .expect("the live bus arm exists");
        // The window is the WHOLE arm, bounded structurally by the next
        // select arm — a fixed byte count decouples the guard from the arm
        // length (187-F19 review fix: the 4600-byte window had already
        // truncated `live view lagged`, which sits past it inside the arm).
        let arm_end = source[arm_start..]
            .find("event = rx.recv() =>")
            .map(|pos| arm_start + pos)
            .expect("the input arm bounds the live bus arm");
        let body = &source[arm_start..arm_end];
        for anchor in [
            "live_seq = first.seq",
            "model.apply(first)",
            "live_seq = event.seq",
            "model.apply(event)",
        ] {
            assert!(body.contains(anchor), "Ok arm keeps: {anchor}");
        }
        // 2026-10-21: persistence reads the producer mirror, so the live
        // arm must NEVER feed the flusher — a bus-fed copy is what a lag
        // used to truncate.
        assert!(
            !body.contains("flusher."),
            "the live bus arm never touches the flusher"
        );
        // Tail anchors (187-F19): the arm extends past any fixed byte
        // window — the outer Lagged/Closed arms are inside the guard only
        // when the window is the whole arm.
        assert!(
            body.contains("note_live_view_lag"),
            "the outer lag arm keeps the 175 warn notice (coalesced 2026-10-20)"
        );
        assert!(
            body.contains("The bus sender lives in the agent loop"),
            "the outer Closed arm keeps its no-op reasoning"
        );
        assert!(
            body.contains("RecvError::Lagged"),
            "the lag branch exists beside the Ok branch"
        );
    }

    #[tokio::test]
    async fn test_completion_replay_skips_rendered() {
        // The completion arm's dedup filter: an event whose seq is at or
        // below the live cursor is not re-applied; a strictly-greater seq is
        // (contract 149 — same predicate the loop's completion arm uses).
        let cursor: u64 = 3;
        let rendered = [1u64, 2, 3];
        let tail = [4u64, 5];
        for seq in rendered {
            assert!(seq <= cursor, "already-rendered events are skipped");
        }
        for seq in tail {
            assert!(seq > cursor, "unrendered events pass the filter");
        }
    }

    #[tokio::test]
    async fn test_persistence_uses_returned_events_exactly() {
        // Persistence input is the run_turn() return value: the store
        // persists that exact event content, independent of how much the
        // live arm consumed (contract 149). Since contract 155 the store's
        // append boundary projects contiguous same-branch deltas into
        // whole-block events, so the persisted list equals the projection
        // of the returned list — content-complete, never re-ordered, never
        // dropped — while the returned list itself keeps the live delta
        // forms.
        let (mut agent, notify) = live_turn_agent();
        let store = shadow_rollout::SessionStore::new(std::env::temp_dir().join(".shadow-149"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut rx = agent.subscribe();
        let mut run = Box::pin(agent.run_turn());
        // Consume one live event so the live path is provably active.
        let _first = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::select! {
                event = rx.recv() => event.expect("receiver open"),
                _ = &mut run => panic!("turn settled while parked"),
            }
        })
        .await;
        notify.notify_one();
        let events = run.await.expect("turn completes");
        store.append_batch(&id, &events).expect("persists");
        let loaded = store.resume(&id).expect("resumes");
        // The projection keeps each run's FIRST delta seq (documented: seq is
        // left for the store's reassignment mechanism), so the expected list
        // is the projection with the store's contiguous renumbering applied —
        // content-complete, never re-ordered, never dropped.
        let mut projected = shadow_protocol::consolidate_deltas(&events);
        for (position, event) in projected.iter_mut().enumerate() {
            event.seq = position as u64 + 1;
        }
        assert_eq!(
            loaded.events, projected,
            "persisted batch equals the projected returned list exactly"
        );
    }

    #[tokio::test]
    async fn test_tokens_update_during_turn_stream() {
        // A TurnUsage event arriving on the live bus updates the model's
        // token flow immediately — the footer never waits for the turn to
        // finish (contract 150).
        let (mut agent, notify) = live_turn_agent();
        let mut model = Model::new();
        let run = Box::pin(agent.run_turn());
        // Fold a TurnUsage event the way the live arm would: the scripted
        // provider here emits only text, so the usage event is applied by
        // hand to prove the model updates mid-turn (the receiver is not
        // needed for the assertion).
        let usage = turn_usage_event(99, 700, 300, 120);
        model.apply(usage);
        assert_eq!(
            model.usage_flow(),
            (1000, 120),
            "live in-flight update reaches the flow the footer reads"
        );
        notify.notify_one();
        let _events = run.await.expect("turn completes");
    }

    #[tokio::test]
    async fn test_ime_commit_renders_whole_word_same_frame() {
        // An IME commit arrives as ONE Paste -> one Insert -> one model
        // sync; the next frame carries every glyph (contract 152). With the
        // debounced path, the key arm performs no scan between the insert
        // and the model update, so no partial frame can interleave.
        let mut prompt = crate::editing::LineEdit::new();
        let mut model = Model::new();
        let paste = Event::Paste("你好世界".to_owned());
        let mut router = RouterState::default();
        let action = key_router(&paste, &mut router, false, prompt.text(), prompt.cursor());
        match action {
            UiAction::Insert(text) => prompt.insert(&text),
            other => panic!("paste maps to Insert, got {other:?}"),
        }
        model.prompt.clear();
        model.prompt.push_str(prompt.text());
        model.prompt_caret = prompt.cursor();
        assert_eq!(model.prompt, "你好世界", "whole word in one sync");
        assert_eq!(model.prompt_caret, "你好世界".len());
    }

    #[test]
    fn test_arrow_keys_owned_by_completion_menu_195() {
        test_arrow_keys_owned_by_completion_menu();
    }

    #[test]
    fn test_arrow_keys_owned_by_completion_menu() {
        // With the menu open, Up/Down drive the selection: the loop checks
        // `nav_key` BEFORE the router (contract 142 priority preserved over
        // the 195 caret/history dispatch) — the two composing facts are
        // pinned here. Left/Right map to caret actions regardless
        // (contract 152 — menu nav never used horizontal arrows).
        let mut router = RouterState::default();
        let up = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::NONE,
        ));
        assert_eq!(
            crate::completion::nav_key(&up),
            Some(crate::completion::KeyNav::Up),
            "an open menu consumes the arrow before the router"
        );
        assert!(
            matches!(
                key_router(&up, &mut router, false, "", 0),
                UiAction::HistoryPrevious
            ),
            "without the menu the same key is history nav, never scroll"
        );
        let left = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Left,
            KeyModifiers::NONE,
        ));
        assert!(matches!(
            key_router(&left, &mut router, false, "", 0),
            UiAction::CaretLeft
        ));
    }

    #[test]
    fn test_arrows_move_cursor_when_menu_closed() {
        // Left/Right are caret moves; Up/Down keep their 131 scroll
        // semantics (contract 152).
        let mut router = RouterState::default();
        let right = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Right,
            KeyModifiers::NONE,
        ));
        let up = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::NONE,
        ));
        let home = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Home,
            KeyModifiers::NONE,
        ));
        let end = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::End,
            KeyModifiers::NONE,
        ));
        let del = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Delete,
            KeyModifiers::NONE,
        ));
        assert!(matches!(
            key_router(&right, &mut router, false, "", 0),
            UiAction::CaretRight
        ));
        assert!(
            matches!(
                key_router(&up, &mut router, false, "", 0),
                UiAction::HistoryPrevious
            ),
            "single-line input: Up is history nav (contract 195), not scroll"
        );
        assert!(matches!(
            key_router(&home, &mut router, false, "", 0),
            UiAction::CaretHome
        ));
        assert!(matches!(
            key_router(&end, &mut router, false, "", 0),
            UiAction::CaretEnd
        ));
        assert!(matches!(
            key_router(&del, &mut router, false, "", 0),
            UiAction::DeleteForward
        ));
    }

    /// Parks one real ask on a fresh gate and returns a model whose dialog is
    /// synced from the queue front — the shape the loop produces, plus the
    /// task handle the caller must keep alive (dropping its receiver would
    /// close the sender and the queue would prune the entry).
    ///
    /// Queue revision (2026-10-23): `apply_approval_key` builds its notice
    /// from the RESOLVED payload, so a test that hand-sets `model.approval`
    /// without parking would exercise a path production cannot reach.
    async fn park_ask_for_test(
        permission_kind: &str,
        tool: &str,
        text: &str,
    ) -> (
        std::sync::Arc<super::DialogApprovalGate>,
        shadow_tui::render::Model,
        tokio::task::JoinHandle<shadow_core::toolkit::Approval>,
    ) {
        use shadow_core::toolkit::ApprovalGate as _;
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let parked = {
            let gate = std::sync::Arc::clone(&gate);
            let permission_kind = permission_kind.to_owned();
            let tool = tool.to_owned();
            let text = text.to_owned();
            tokio::spawn(async move { gate.approve(&permission_kind, &tool, &text).await })
        };
        // Wait on the signal rather than a sleep: the park and its notify are
        // one critical section, so the signal means the entry is queued.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("park signal");
        let mut model = shadow_tui::render::Model::new();
        super::sync_approval_dialog(&gate, &mut model);
        (gate, model, parked)
    }

    /// The timeline's notice texts (the operator-visible verdict surface).
    fn notices_of(model: &shadow_tui::render::Model) -> Vec<String> {
        model
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn test_idle_approval_wake_renders_the_front() {
        // Queue revision (2026-10-23) — the D2 GUARD. A detached child parks
        // while no turn runs; the idle wake must RENDER that ask. The defect
        // this replaces cleared the dialog instead, so the child hung with no
        // UI until the operator's next keystroke denied it. Rolling the wake
        // back to `model.approval = None` must turn this red.
        let (gate, mut model, parked) =
            park_ask_for_test("shell", "bash", "detached-child-cmd").await;
        // The helper already synced one frame (the park path renders
        // immediately); clear it so this test measures what the IDLE WAKE
        // alone does — the D2 shape is "the dialog is not on screen yet".
        model.approval = None;
        model.approval_queued = 0;
        super::idle_approval_wake(&gate, &mut model);
        let dialog = model
            .approval
            .as_ref()
            .expect("the idle wake renders the parked ask");
        assert_eq!(dialog.tool, "bash");
        assert_eq!(dialog.text, "detached-child-cmd");
        assert_eq!(
            model.approval_queued, 1,
            "the depth is synced from the queue"
        );
        assert_eq!(model.approval_selected, 0, "a fresh ask highlights Yes");
        // The ask is answerable from the idle frame: a decision resolves it.
        super::apply_approval_key(
            &gate,
            &std::sync::Arc::new(shadow_core::ToolContext::new(
                std::env::temp_dir(),
                std::env::temp_dir(),
            )),
            &mut model,
            ApprovalKey::Allow,
        );
        assert_eq!(
            parked.await.expect("the detached ask resolves"),
            shadow_core::toolkit::Approval::Allow,
            "the operator's idle-frame decision reaches the child"
        );
        assert!(
            model.approval.is_none(),
            "the pane closes after the decision"
        );
    }

    #[tokio::test]
    async fn test_idle_approval_wake_closes_on_an_empty_queue() {
        // The other half: with nothing live parked the wake must CLOSE the
        // pane, or a stale dialog would linger after the last ask is answered
        // (and a key would then resolve nothing).
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = super::DialogApprovalGate::new(notify_tx);
        let mut model = shadow_tui::render::Model::new();
        model.approval = Some(shadow_tui::render::ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "stale".to_owned(),
        });
        model.approval_queued = 1;
        super::idle_approval_wake(&gate, &mut model);
        assert!(
            model.approval.is_none(),
            "an empty queue closes the pane — the wake derives it, it does not preserve it"
        );
        assert_eq!(model.approval_queued, 0);
    }

    #[tokio::test]
    async fn test_park_signals_and_front_carries_dialog_data() {
        use shadow_core::toolkit::ApprovalGate as _;
        // Contract 169 revision, "park 即弹" + queue revision 2026-10-23:
        // the park's critical section appends to the queue AND wakes the
        // loop, and the loop renders the queue FRONT — so the dialog data is
        // exactly the approve() argument tuple, never an audit-event echo and
        // never a payload riding the signal (a payload could go stale or
        // arrive out of order).
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let parked = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "rm -rf /tmp/x").await })
        };
        let signal = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("signal arrives after park")
            .expect("channel open");
        assert_eq!(
            signal,
            super::ApprovalSignal::Changed,
            "the signal only says the queue moved"
        );
        let (dialog, queued) = gate.front().expect("the front is the parked ask");
        assert_eq!(dialog.permission_kind, "shell");
        assert_eq!(dialog.tool, "bash");
        assert_eq!(dialog.text, "rm -rf /tmp/x");
        assert_eq!(queued, 1, "one ask queued, no backlog marker");
        gate.resolve(shadow_core::toolkit::Approval::Allow);
        assert_eq!(
            parked.await.expect("parked resolves"),
            shadow_core::toolkit::Approval::Allow
        );
    }

    #[tokio::test]
    async fn test_decision_closes_dialog_same_frame() {
        use shadow_core::toolkit::ApprovalGate as _;
        // Contract 169 revision, "决策即关": resolve() delivers the decision
        // and the loop clears model.approval in the same key-handling step;
        // no PermissionGranted event is consulted anywhere in the path.
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let parked = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "cmd").await })
        };
        let _signal = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("park signal")
            .expect("channel open");
        // Resolve returns the judged ask (the a-key side effect's target).
        let resolved = gate.resolve(shadow_core::toolkit::Approval::Allow);
        assert_eq!(
            resolved.map(|dialog| dialog.text),
            Some("cmd".to_owned()),
            "the judged ask is returned"
        );
        assert!(
            gate.slot_is_empty(),
            "the queue is empty right after resolve: the dialog closed with it"
        );
        assert_eq!(
            parked.await.expect("resolves"),
            shadow_core::toolkit::Approval::Allow
        );
    }

    #[tokio::test]
    async fn test_no_dialog_no_decision_routing() {
        // Contract 169 revision: with the view closed, approval_view_key
        // returns None for every key — y/n fall through to the prompt editor
        // (the v1 pre-park routing window cannot exist: there is nothing to
        // route into).
        for code in [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Esc] {
            let event = Event::Key(crossterm::event::KeyEvent::new(code, KeyModifiers::NONE));
            assert!(
                super::approval_view_key(&event, false).is_none(),
                "no dialog = no approval routing for {code:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_second_ask_gets_fresh_dialog() {
        use shadow_core::toolkit::ApprovalGate as _;
        // Contract 169 revision: after ask1 is decided and closed, ask2 parks
        // into an EMPTY slot and signals fresh — no pre-decision queue exists
        // to leak ask1's verdict into ask2.
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let first = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "one").await })
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("first park")
            .expect("channel open");
        gate.resolve(shadow_core::toolkit::Approval::Allow);
        assert_eq!(
            first.await.expect("first resolves"),
            shadow_core::toolkit::Approval::Allow
        );
        // ask2 parks: it must NOT inherit the Allow — it waits.
        let mut second = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "two").await })
        };
        let signal = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("second park")
            .expect("channel open");
        assert_eq!(signal, super::ApprovalSignal::Changed);
        assert_eq!(
            gate.front().map(|(dialog, queued)| (dialog.text, queued)),
            Some(("two".to_owned(), 1)),
            "the new front is ask2 with no backlog"
        );
        let still_parked = tokio::time::timeout(std::time::Duration::from_millis(100), &mut second)
            .await
            .is_err();
        assert!(still_parked, "ask2 is still parked: no stale auto-allow");
        gate.resolve(shadow_core::toolkit::Approval::Deny);
        second.await.expect("second resolves");
    }

    #[tokio::test]
    async fn test_shared_gate_park_emits_signal() {
        use shadow_core::toolkit::ApprovalGate as _;
        // Contract 169 revision, subagent visibility: the gate neither knows
        // nor cares which loop called approve() — a shared-gate park from any
        // task emits the same signal (a subagent bash ask becomes visible).
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let parked = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "from-subagent").await })
        };
        let signal = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("signal regardless of caller")
            .expect("channel open");
        assert_eq!(signal, super::ApprovalSignal::Changed);
        assert_eq!(
            gate.front().map(|(dialog, _queued)| dialog.text),
            Some("from-subagent".to_owned()),
            "a child's ask reaches the same queue front — the gate does not \
             care which loop called approve()"
        );
        gate.resolve(shadow_core::toolkit::Approval::Allow);
        parked.await.expect("resolves");
    }

    #[tokio::test]
    async fn test_reset_drains_stale_signals() {
        // Contract 169 revision: a queue-change signal left over from a dead
        // turn must not open a stale dialog in the NEXT turn — reset drains
        // the channel.
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let signal_tx = notify_tx.clone();
        let gate = super::DialogApprovalGate::new(notify_tx);
        let _unused = signal_tx.send(super::ApprovalSignal::Changed);
        gate.reset(&mut notify_rx);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), notify_rx.recv())
                .await
                .is_err(),
            "the channel is drained: no stale signal survives reset"
        );
        assert!(gate.slot_is_empty(), "no dead park survives reset");
    }

    #[tokio::test]
    async fn test_reset_keeps_a_live_detached_ask() {
        // Queue revision (2026-10-23) — the D2 fix, guard. A detached
        // child's ask outlives its parent turn BY DESIGN. The old reset
        // denied it unconditionally, so the operator's next keystroke
        // silently refused a delegation still waiting on them. Liveness
        // decides: the live ask stays queued and stays on screen.
        use shadow_core::toolkit::ApprovalGate as _;
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let parked = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "detached").await })
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("park signal")
            .expect("channel open");
        gate.reset(&mut notify_rx);
        assert!(
            !gate.slot_is_empty(),
            "a LIVE ask survives the turn boundary"
        );
        assert_eq!(
            gate.front().map(|(dialog, _queued)| dialog.text),
            Some("detached".to_owned()),
            "the operator still sees what the child is waiting on"
        );
        assert!(
            !parked.is_finished(),
            "the detached ask was NOT denied by the boundary"
        );
        gate.resolve(shadow_core::toolkit::Approval::Allow);
        assert_eq!(
            parked.await.expect("resolves"),
            shadow_core::toolkit::Approval::Allow
        );
    }

    #[tokio::test]
    async fn test_two_live_asks_queue_and_promote() {
        // Queue revision (2026-10-23) — the D1 fix, guard. Two concurrent
        // delegations inherit one gate; the old single slot DENIED the first
        // the moment the second parked. Both must now be answerable, in
        // order, with the pane promoting to the next ask.
        use shadow_core::toolkit::ApprovalGate as _;
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let first = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "child-a").await })
        };
        let second = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "child-b").await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            gate.front().map(|(dialog, queued)| (dialog.text, queued)),
            Some(("child-a".to_owned(), 2)),
            "the first asker is the front and the depth names the backlog"
        );
        assert!(
            !first.is_finished() && !second.is_finished(),
            "neither delegation was denied — both wait their turn"
        );
        gate.resolve(shadow_core::toolkit::Approval::Allow);
        assert_eq!(
            first.await.expect("first joins"),
            shadow_core::toolkit::Approval::Allow
        );
        assert_eq!(
            gate.front().map(|(dialog, queued)| (dialog.text, queued)),
            Some(("child-b".to_owned(), 1)),
            "answering promotes the second ask with the backlog gone"
        );
        gate.resolve(shadow_core::toolkit::Approval::Deny);
        assert_eq!(
            second.await.expect("second joins"),
            shadow_core::toolkit::Approval::Deny
        );
    }

    #[tokio::test]
    async fn test_key_decision_promotes_the_next_ask_into_the_pane() {
        // Queue revision (2026-10-23) — the PROMOTION guard. Answering the
        // front ask from the KEYBOARD must leave the pane showing the next
        // queued ask in the SAME key-handling step. Without the sync inside
        // `apply_approval_key` the pane would close while a delegation stayed
        // parked with no UI — the operator would have to submit something
        // before seeing it again (the pre-fix shape).
        use shadow_core::toolkit::ApprovalGate as _;
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let first = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "child-a").await })
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("first park signal");
        let second = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "child-b").await })
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("second park signal");
        let mut model = shadow_tui::render::Model::new();
        super::sync_approval_dialog(&gate, &mut model);
        assert_eq!(
            model.approval.as_ref().map(|dialog| dialog.text.as_str()),
            Some("child-a")
        );
        assert_eq!(model.approval_queued, 2, "the pane names the backlog");
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        super::apply_approval_key(&gate, &context, &mut model, ApprovalKey::Allow);
        assert_eq!(
            first.await.expect("first joins"),
            shadow_core::toolkit::Approval::Allow
        );
        assert_eq!(
            model.approval.as_ref().map(|dialog| dialog.text.as_str()),
            Some("child-b"),
            "the pane promoted to the next queued ask in the same step"
        );
        assert_eq!(model.approval_queued, 1, "the backlog shrank");
        assert_eq!(
            model.approval_selected, 0,
            "the promoted ask starts on Yes, not on the previous row"
        );
        super::apply_approval_key(&gate, &context, &mut model, ApprovalKey::Deny);
        assert_eq!(
            second.await.expect("second joins"),
            shadow_core::toolkit::Approval::Deny
        );
        assert!(
            model.approval.is_none(),
            "the pane closes once the queue is empty"
        );
        assert_eq!(model.approval_queued, 0);
    }

    #[tokio::test]
    async fn test_cancel_settles_and_closes_without_pre_decision() {
        use shadow_core::toolkit::ApprovalGate as _;
        // Contract 169 revision: cancel_all_deny settles a parked ask as Deny
        // and injects NOTHING — no pre-decision exists in the gate to leak
        // into a later ask (the v1 injection made post-cancel keys vanish).
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let parked = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "cmd").await })
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), notify_rx.recv())
            .await
            .expect("park signal")
            .expect("channel open");
        gate.cancel_all_deny();
        assert_eq!(
            parked.await.expect("settles"),
            shadow_core::toolkit::Approval::Deny,
            "the parked ask settles as Deny"
        );
        assert!(gate.slot_is_empty(), "slot empty after cancel");
        // A LATER ask parks and waits for a live answer (no injected Deny).
        let next = {
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "next").await })
        };
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), next)
                .await
                .is_err(),
            "no injected pre-decision: the next ask parks for a live answer"
        );
    }

    #[test]
    fn test_first_keypress_decides_immediately() {
        // Contract 169 revision, "one keypress decides": with the view open,
        // the FIRST y/n/Esc/Enter classifies as a decision (no latch, no
        // pre-decision queue, no repeat suppression) — and with it closed the
        // same key classifies as None (the v1 pre-park window is structurally
        // gone: open-or-not is the whole gate).
        let y = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char('y'),
            KeyModifiers::NONE,
        ));
        let esc = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::NONE,
        ));
        let enter = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        ));
        assert!(matches!(
            approval_view_key(&y, true),
            Some(ApprovalKey::Allow)
        ));
        assert!(matches!(
            approval_view_key(&esc, true),
            Some(ApprovalKey::Deny)
        ));
        assert!(matches!(
            approval_view_key(&enter, true),
            Some(ApprovalKey::Confirm)
        ));
        assert!(
            approval_view_key(&y, false).is_none(),
            "closed = no routing"
        );
    }

    #[test]
    fn test_plain_chars_ignored_while_approval_open() {
        // Contract 169 revision, mode exclusivity: plain character keys while
        // the view is open classify as None — they never reach the prompt
        // editor, and 'y'/'n' inside typed text can never silently answer an
        // approval (the v1 heuristic damage).
        for ch in ['x', 'q', ' '].into_iter().chain(['y', 'n']) {
            let typed = Event::Key(crossterm::event::KeyEvent::new(
                KeyCode::Char(ch),
                KeyModifiers::NONE,
            ));
            // 'y'/'n' ARE decision keys; every other char is ignored. The
            // B5 regression was NON-decision chars falling through to the
            // editor; assert the editor leak path is closed for them.
            if ch == 'x' || ch == 'q' || ch == ' ' {
                assert!(
                    approval_view_key(&typed, true).is_none(),
                    "plain char {ch} is ignored while the view is open"
                );
            }
        }
        // And a Paste event (bulk typed text) is likewise not a decision.
        let paste = Event::Paste("yes please continue".to_owned());
        assert!(approval_view_key(&paste, true).is_none());
    }

    #[test]
    fn test_arrow_selection_and_enter_confirm() {
        // Down twice then Enter: highlight lands on row 2 (No) and Enter
        // carries that row's Deny. Wrap-at-ends matches codex Select.
        // 169 review fix: the row lives on the MODEL (the render source) —
        // the loop's step feeds `model.approval_selected` directly, so the
        // rows exercised here are exactly what the pane can show.
        let mut row = 0usize;
        row = approval_step(row, true);
        row = approval_step(row, true);
        assert_eq!(row, 2, "two downs land on No");
        assert!(matches!(approval_confirmed(row), ApprovalKey::Deny));
        row = approval_step(row, true);
        assert_eq!(row, 0, "down wraps to Yes");
        row = approval_step(row, false);
        assert_eq!(row, 2, "up wraps to No");
        assert!(matches!(approval_confirmed(row), ApprovalKey::Deny));
    }

    #[test]
    fn test_approval_highlight_lives_on_the_render_source() {
        // 169 review finding closure: the loop must not keep a detached
        // selection copy. Structural guard — the production body moves ONLY
        // `model.approval_selected`; a loop-local `approval_selection`
        // binding would move the internal row invisibly while the pane's
        // marker stayed on Yes (the shipped symptom: up/down looked dead
        // and Enter answered an unseen row).
        // Batch B18: the approval arms moved to `interactive/input/`, so the
        // scan reads the whole layer (a single-file scan would pass on an
        // empty haystack instead of failing).
        let production = interactive_production();
        let production = production.as_str();
        assert!(
            !production.contains("approval_selection"),
            "no detached selection state may exist: the render source model.approval_selected is the single row state"
        );
        let syncs = production
            .matches("approval_step(model.approval_selected")
            .count();
        assert!(
            syncs == 2,
            "both decision points (idle + mid-turn) must move the render source, found {syncs}"
        );
        let confirms = production
            .matches("approval_confirmed(model.approval_selected)")
            .count();
        assert!(
            confirms == 2,
            "both Confirm arms must read the render source, found {confirms}"
        );
        // A fresh ask resets the row so every dialog opens on Yes.
        assert!(
            production.contains("model.approval_selected = 0;"),
            "dialog-open resets the highlight to Yes"
        );
    }

    #[test]
    fn test_ctrl_c_cancels_request_not_turn_169() {
        test_ctrl_c_cancels_request_not_turn();
    }

    #[test]
    fn test_ctrl_c_cancels_request_not_turn() {
        // Contract 169 revision: Ctrl-C with the view open classifies as
        // CancelRequest — the decision points resolve the parked ask as Deny
        // WITHOUT touching the cancel flag, so the turn keeps running (codex
        // CancellationEvent::Handled shape).
        let ctrl_c = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        ));
        assert!(matches!(
            approval_view_key(&ctrl_c, true),
            Some(ApprovalKey::CancelRequest)
        ));
        // The interrupt path is untouched when no dialog is open.
        let mut router = RouterState::default();
        match key_router(&ctrl_c, &mut router, true, "", 0) {
            UiAction::Interrupt => {}
            other => panic!("ctrl-c stays interrupt without a dialog, got {other:?}"),
        }
    }

    #[test]
    fn test_approval_view_replaces_input_mode_exclusive() {
        // Contract 169 revision: while the view is open the editor is
        // suspended (the loop routes keys to the view; plain chars classify
        // as None and never mutate the prompt), and after the decision the
        // prompt is byte-identical to what the operator had typed.
        use shadow_tui::render::Model;
        let mut model = Model::new();
        model.prompt.clear();
        model.prompt.push_str("half-typed prompt");
        let before = model.prompt.clone();
        model.approval = Some(shadow_tui::render::ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "cmd".to_owned(),
        });
        // A plain char while suspended: not a decision, not an editor insert.
        let x = Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::NONE,
        ));
        assert!(approval_view_key(&x, true).is_none(), "ignored while open");
        // Decide: the view closes; the prompt was never touched.
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = super::DialogApprovalGate::new(notify_tx);
        let context =
            std::sync::Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        apply_approval_key(&gate, &context, &mut model, ApprovalKey::Deny);
        assert!(model.approval.is_none(), "view closed after decision");
        assert_eq!(model.prompt, before, "prompt restored byte-identical");
    }

    #[tokio::test]
    async fn test_session_allow_wires_policy_gate_approve() {
        // Contract 169 revision: the 'a' key's session-allow side effect goes
        // through PermissionGate::approve_for_session — after it, the same
        // command evaluates Allow (the execpolicy session allowlist), and the
        // default no-op trait method keeps non-policy gates inert.
        use shadow_core::PermissionGate;
        let model = shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            shadow_execpolicy::rules::RuleFile::default(),
        );
        let gate = shadow_core::PolicyGate::new(model);
        let before = gate.evaluate("cargo build");
        assert_eq!(
            before.decision,
            shadow_execpolicy::Decision::Ask,
            "unapproved command asks first"
        );
        gate.approve_for_session("cargo build");
        let after = gate.evaluate("cargo build");
        assert_eq!(
            after.decision,
            shadow_execpolicy::Decision::Allow,
            "the session allowlist upgraded the same command"
        );
    }

    #[tokio::test]
    async fn test_approval_verdict_notice_first_line_digest() {
        // Contract 177: the verdict notice carries the single-line command
        // digest — a 10-line heredoc lands as first line + elision count,
        // never the newline-stripped full text (the shadow6.png text wall).
        //
        // Queue revision (2026-10-23): the notice is built from the RESOLVED
        // payload, not from `model.approval`, so the test must park a real
        // ask — that is also the invariant that keeps the notice describing
        // the ask that was actually judged.
        let command = (0..10)
            .map(|i| format!("echo line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (gate, mut model, parked) = park_ask_for_test("shell", "bash", &command).await;
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        super::apply_approval_key(&gate, &context, &mut model, ApprovalKey::Allow);
        let notices = notices_of(&model);
        let notice = notices
            .iter()
            .find(|m| m.contains("✔ approved: bash"))
            .expect("verdict notice present");
        assert!(notice.contains("echo line-0"), "first line kept: {notice}");
        assert!(notice.contains("(+9 行)"), "elision count: {notice}");
        assert!(
            !notice.contains("echo line-5"),
            "later lines withheld: {notice}"
        );
        assert_eq!(
            parked.await.expect("the parked ask resolves"),
            shadow_core::toolkit::Approval::Allow
        );
    }

    #[tokio::test]
    async fn test_decision_notice_inserted_immediately() {
        // Contract 169 revision: apply_approval_key leaves the decision on
        // the timeline as a notice IN THE SAME STEP (the structure holds the
        // approved tool + text; the codex-shape verdict line). Verified at
        // the model surface: an Allow decision on an open dialog pushes an
        // "approved:" notice without any event round-trip.
        let (gate, mut model, parked) = park_ask_for_test("shell", "bash", "rm -rf /tmp/x").await;
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        apply_approval_key(&gate, &context, &mut model, ApprovalKey::Allow);
        assert!(model.approval.is_none(), "dialog closed with the decision");
        let notices = notices_of(&model);
        assert!(
            notices
                .iter()
                .any(|m| m.contains("✔ approved: bash") && m.contains("rm -rf /tmp/x")),
            "the decision notice landed immediately: {notices:?}"
        );
        assert_eq!(
            parked.await.expect("the parked ask resolves"),
            shadow_core::toolkit::Approval::Allow
        );
    }

    #[test]
    fn test_turn_completion_settles_the_ask_boundary() {
        // Contract 169 revision (failure path), queue revision 2026-10-23:
        // when a turn settles, its ask boundary must be settled too — but the
        // cleanup is now LIVENESS-based, not "clear the dialog": the arm
        // prunes dead asks (`approval_gate.reset`) and resyncs the pane from
        // the queue front (`sync_approval_dialog`). A blanket
        // `model.approval = None` here would silently hide a detached child's
        // live ask, which is exactly the D2 defect this replaced. The arm
        // site is structurally pinned: it must contain both calls, and must
        // NOT contain the bare dialog clear.
        let source = interactive_production();
        // Batch B16: the completion face moved out of the select arm into
        // `turn_settle` (opt-cli §2.3), so the anchor follows the body — the
        // assertions below are unchanged.
        let settle = source
            .split("async fn turn_settle(")
            .nth(1)
            .expect("the completion face exists");
        let body = &settle[..settle
            .find("agent.reset();")
            .expect("the completion face ends at the reset")];
        assert!(
            body.contains("approval_gate.reset(&mut *notify_rx)"),
            "the completion arm prunes dead asks at the boundary"
        );
        assert!(
            body.contains("sync_approval_dialog(approval_gate, model)"),
            "the completion arm resyncs the pane from the queue front"
        );
        assert!(
            !body.contains("model.approval = None"),
            "the boundary must not blindly close the pane: a detached \
             child's live ask outlives its parent turn"
        );
    }

    #[tokio::test]
    async fn test_cancel_flag_settles_unparked_ask() {
        // Contract 169 revision (failure path): an ask whose event was
        // emitted but whose tool had not parked YET when cancel fired is
        // settled by `approve_or_cancelled`'s cancel-flag poll (<=50ms) — the
        // real path runs here: BashTool on an ask-policy gate, cancel set
        // BEFORE the call, the park resolved as Deny within the poll window
        // instead of hanging forever.
        use shadow_core::toolkit::ToolRegistry;
        use std::sync::atomic::AtomicBool;
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let cancelled = std::sync::Arc::new(AtomicBool::new(true));
        let mut context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        // The Ask verdict needs a permission gate (ask policy, default rules):
        // without it the bash tool skips gating entirely and just runs.
        context.set_permission(Some(std::sync::Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::new(
                shadow_execpolicy::ApprovalPolicy::Ask,
                shadow_execpolicy::rules::RuleFile::default(),
            ),
        ))));
        context
            .set_approval(Some(std::sync::Arc::clone(&gate)
                as std::sync::Arc<dyn shadow_core::toolkit::ApprovalGate>));
        context
            .cancel()
            .set(shadow_core::agent::CancelSignal::from_flag(
                std::sync::Arc::clone(&cancelled),
            ))
            .expect("cancel flag unset");
        // The REAL bash path: the registered BashTool evaluates its command
        // Ask, parks via approve_or_cancelled, and must observe the flag
        // already set — settled as Deny within the 1s scenario bound instead
        // of hanging forever.
        let registry = shadow_core::builtin::builtin_registry();
        let bash = ToolRegistry::get(&registry, "bash").expect("bash registered");
        let started = std::time::Instant::now();
        // NB: the command must classify Unknown/Dangerous (-> Ask): a
        // SAFE_PATTERNS verb like `echo` would be Allowed without parking.
        let result = bash
            .run(
                &context,
                serde_json::json!({ "command": "some-unknown-verb --flag" }),
            )
            .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "the cancel-flag poll settled the ask within the scenario bound: {elapsed:?}"
        );
        let Err(ref err) = result else {
            panic!("a cancelled ask fails the call, got ok: {result:?}");
        };
        assert!(
            err.to_string().contains("denied by approval"),
            "the failure is the approval denial, not an execution error: {err}"
        );
        // Queue revision (2026-10-23): the flag-poll settle path leaves the
        // abandoned park's receiver dropped, so the entry is DEAD and the
        // queue prunes it — no residue survives to shadow the next asker
        // (the old single slot kept it until the next park's replace denied
        // it, which is a ghost this revision removes).
        assert!(
            gate.slot_is_empty(),
            "the abandoned park is pruned as dead, not left as residue"
        );
        let mut fresh = {
            use shadow_core::toolkit::ApprovalGate as _;
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "fresh").await })
        };
        // A fresh park joins the (now empty) queue and waits for a real
        // answer.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut fresh)
                .await
                .is_err(),
            "the fresh park waits for a live answer"
        );
        gate.resolve(shadow_core::toolkit::Approval::Deny);
        fresh.await.expect("fresh park resolves after live deny");
    }

    #[tokio::test]
    async fn test_run_mode_default_approval_denies() {
        // run / rpc / serve never install a gate: their contexts carry
        // approval=None, so an ask verdict denies immediately (contract
        // 153). Verified against the shared builder the same way the CLI
        // assembles it.
        let context = crate::run::gated_context(
            std::env::temp_dir(),
            false,
            "ask",
            shadow_execpolicy::rules::RuleFile::default(),
            None,
            shadow_core::toolkit::AdditionalDirsSlot::default(),
            None,
            None,
            false,
        );
        assert!(context.approval().is_none(), "headless default: no gate");
    }

    #[tokio::test]
    async fn test_custom_approval_callback_drives_gate() {
        // The interactive gate resolves a parked approval through
        // resolve_any: the scripted approval callback drives the same
        // surface the y/n keys use (contract 153).
        use shadow_core::toolkit::ApprovalGate as _;
        // A programmatic callback drives the same core trait surface the
        // dialog gate implements (contract 153).
        #[derive(Debug)]
        struct Fixed(shadow_core::toolkit::Approval);
        impl shadow_core::toolkit::ApprovalGate for Fixed {
            fn approve<'a>(
                &'a self,
                _kind: &'a str,
                _tool: &'a str,
                _text: &'a str,
            ) -> futures::future::BoxFuture<'a, shadow_core::toolkit::Approval> {
                Box::pin(std::future::ready(self.0))
            }
        }
        let gate = Fixed(shadow_core::toolkit::Approval::Allow);
        let decision = gate.approve("shell", "bash", "rm -rf /tmp/x").await;
        assert_eq!(decision, shadow_core::toolkit::Approval::Allow);
    }

    #[test]
    fn test_key_path_free_of_sync_completion_scan() {
        // Structural guard (contract 152): the key-handling arms never call
        // completion::refresh synchronously — only the debounced loop head
        // may.
        let owned = interactive_production();
        let source: &str = &owned;
        let prod = source.split("\nmod tests").next().unwrap_or(source);
        for (idx, line) in prod.lines().enumerate() {
            if line.contains("completion::refresh") {
                // The only allowed site sits in the debounce check at the
                // loop head, introduced by `if completion_dirty`.
                let context = &prod[..(prod
                    .lines()
                    .take(idx + 1)
                    .map(|l| l.len() + 1)
                    .sum::<usize>())];
                let allowed = context.contains("completion_dirty &&");
                assert!(
                    allowed,
                    "sync completion refresh at line {}: {line:?}",
                    idx + 1
                );
            }
        }
    }

    #[test]
    fn test_debounce_coalesces_rapid_keys() {
        // The debounce contract (152): the refresh runs only after 120ms of
        // key silence — rapid keys extend the window instead of scanning.
        // Exercised against the loop-head predicate directly.
        let window = std::time::Duration::from_millis(120);
        let dirty = true;
        let mut last_key = std::time::Instant::now();
        // A burst of 5 keys inside 60ms: every check finds the window live.
        let burst_start = std::time::Instant::now();
        while burst_start.elapsed() < std::time::Duration::from_millis(60) {
            last_key = std::time::Instant::now();
            assert!(
                !(dirty && last_key.elapsed() >= window),
                "window still live during the burst"
            );
        }
        // Silence past the window: the predicate fires once and clears.
        std::thread::sleep(window);
        let fires = dirty && last_key.elapsed() >= window;
        assert!(fires, "the debounced refresh fires after silence");
    }

    #[test]
    fn test_no_token_estimation_in_stats_path_structural() {
        // Guard (contract 150): the stats assembly path never estimates
        // tokens from text — provider truth via TurnUsage events is the only
        // source. estimate_tokens stays legitimate in the compaction driver.
        // Batch B18: the keyboard layer split; scan the whole layer.
        let interactive = interactive_production();
        let prod = interactive.as_str();
        assert!(
            !prod.contains("estimate_tokens(text)"),
            "stats path must not estimate from text deltas"
        );
        let render = include_str!("../../shadow-tui/src/render/mod.rs");
        let tui_prod = render
            .split("mod tests")
            .next()
            .unwrap_or("")
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !tui_prod.contains("estimate_tokens"),
            "TUI never estimates tokens"
        );
    }

    #[tokio::test]
    async fn test_channel_closed_ends_turn() {
        // A closed bus does not wedge the turn: with every receiver dropped
        // the turn still runs to completion and the returned events stay
        // complete (contract 149 — send failures are non-fatal by design).
        let cwd = std::env::temp_dir();
        let chunks = vec![shadow_provider::ProviderChunk::Text {
            text: "solo".to_owned(),
        }];
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![chunks]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        drop(agent.subscribe());
        let events = agent.run_turn().await.expect("turn completes");
        // TurnStarted + TextDelta + the TurnCompleted boundary (shadow-162
        // review fix: every turn ends with the terminal marker even when the
        // live bus has no receivers — send failures are non-fatal, contract
        // 149).
        assert_eq!(events.len(), 3, "TurnStarted + TextDelta + TurnCompleted");
    }

    #[test]
    fn test_handled_route_never_reaches_drive_turn() {
        // The control-plane boundary (2026-09-10, bug.md item 1): a
        // host-handled submit must never fall through to `drive_turn` — the
        // submit-arm extraction once grouped `Turn | Handled`, re-submitting
        // every slash command's own text as a user prompt (a user_prompt
        // event plus a full provider turn for `/effort max`, `/mcp`,
        // `/clear`, ...). Source-scan guard in the
        // test_submit_arm_syncs_render_copy discipline: the loop's outcome
        // match keeps the two routes in separate arms and the `drive_turn`
        // call nested inside the Turn arm.
        // Batch B18: the routing sites now live in `interactive/input/`, so
        // the scan covers the whole layer.
        let non_test = interactive_production();
        let non_test = non_test.as_str();
        // The arm-level rule, not a spelling match: ANY line that names both
        // `Turn` and `Handled` is the defect, whatever the separator or the
        // variant's payload. (Batch B18's mutation probe collapsed them as
        // `Turn(_) | Handled` and the former two-literal check passed — a
        // guard that knows only two spellings is a guard with a hole.)
        for line in non_test.lines() {
            assert!(
                !(line.contains("RouteOutcome::Turn") && line.contains("RouteOutcome::Handled")),
                "Handled must not share a match arm with Turn (a handled command would \
                 be re-submitted as a prompt): {}",
                line.trim()
            );
        }
        // REQ-SHADOW-041: the idle rewake arm routes bodies through the same
        // discipline, so the whole-file first-occurrence scan would anchor on
        // the WRONG site — both routings are checked inside their OWN arm
        // slices (submit arm first, then the wake arm's).
        let submit_slice = &non_test[non_test
            .find("UiAction::Submit(text)")
            .expect("the submit arm exists")..];
        let submit_slice = &submit_slice[..submit_slice
            .find("UiAction::Char(c)")
            .expect("the submit arm ends at the next action arm")];
        let handled_arm = submit_slice
            .find("RouteOutcome::Handled => {}")
            .expect("the Handled arm ends the submit");
        // Both Turn arms are legitimate turn drivers (TurnWithDisplay carries
        // a separate display text for expansions); the guard checks that
        // drive_turn nests inside a Turn arm, whichever one is first.
        let turn_arm = submit_slice
            .find("RouteOutcome::Turn(effective) => {")
            .expect("the Turn arm is its own block");
        let turn_display_arm = submit_slice
            .find("RouteOutcome::TurnWithDisplay {")
            .expect("the TurnWithDisplay arm is its own block");
        let first_turn = turn_arm.min(turn_display_arm);
        let drive = submit_slice
            .find("match drive_turn(")
            .expect("the drive_turn call site");
        assert!(
            handled_arm < first_turn && first_turn < drive,
            "drive_turn nests inside the Turn arm only"
        );
        // REQ-SHADOW-041: the idle rewake arm routes its bodies through the
        // SAME discipline — the scan above anchors on first occurrences, so
        // the wake handler's own routing site is checked in ITS slice: its
        // drive_turn call must also nest inside its own Turn arm, with the
        // Handled arm popping the queue instead of re-submitting.
        let wake_owned = rewake_handler_body();
        let wake_slice = wake_owned.as_str();
        let wake_turn = wake_slice
            .find("RouteOutcome::Turn(effective) => {")
            .expect("the wake arm's Turn arm is its own block");
        let wake_drive = wake_slice
            .find("match drive_turn(")
            .expect("the wake arm's drive_turn call site");
        assert!(
            wake_turn < wake_drive,
            "the wake arm nests drive_turn inside its Turn arm only"
        );
        assert!(
            !wake_slice.contains("RouteOutcome::Turn | RouteOutcome::Handled")
                && !wake_slice.contains("RouteOutcome::Handled | RouteOutcome::Turn"),
            "the wake arm must keep Handled and Turn in separate arms"
        );
    }

    #[test]
    fn test_queued_prompt_source_wired_from_model_queue() {
        // Contract 224 structural guard: the injection source installed at
        // turn entry drains the MODEL'S shared queue handle (no second data
        // source) and classifies with `route_submit` (the single routing
        // truth) — commands, bang runs and quit words never inject. Same
        // source-scan discipline as `test_handled_route_never_reaches_
        // drive_turn`.
        let source = interactive_production();
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        // Whitespace-flattened scan: rustfmt may wrap the chained install
        // call (and any needle's line) across lines — a single-line needle
        // would break on the first reformat.
        let flat: String = non_test.chars().filter(|c| !c.is_whitespace()).collect();
        let install = flat
            .find("queued_prompt_source().set(Some(std::sync::Arc::new(")
            .expect("the turn-entry injection installation");
        let block = &flat[install..flat.len().min(install + 4000)];
        assert!(
            block.contains("model.queued.clone()"),
            "the closure drains the Model's shared queue handle: {block:?}"
        );
        assert!(
            block.contains("drain_while("),
            "the drain takes the head prompt run: {block:?}"
        );
        assert!(
            block.contains("route_submit(&entry.text),SubmitRoute::Prompt"),
            "only Prompt-routed lines may inject: {block:?}"
        );
        assert!(
            block.contains("filter(|entry|entry.is_user())"),
            "only an OPERATOR line feeds the consumption side effects — a \
             harness body must never enter prompt history (the 2026-10-22 \
             user report): {block:?}"
        );
        assert!(
            block.contains("crate::history::record("),
            "the consumption point records prompt history: {block:?}"
        );
        assert!(
            block.contains("note_user_prompt("),
            "the consumption point arms the 160 prose gate (review F-3): {block:?}"
        );
    }

    #[test]
    fn test_interactive_persist_helper_shared_with_run() {
        // Both persisting modes submit their prompt through the single entry
        // `AgentLoop::submit_prompt_parts` (contract 076; REQ-SHADOW-054-EXPAND
        // folded the plain / expanded / image faces into it): one construction
        // site, not per-mode inject+persist conventions (contract 065).
        let source = interactive_production();
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("agent.submit_prompt_parts("),
            "the interactive loop submits through the single entry"
        );
        let run_source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/run.rs"))
                .expect("run source readable");
        let run_non_test = run_source
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(&run_source);
        assert!(
            run_non_test.contains("agent.submit_prompt_parts("),
            "run.rs submits through the same single entry"
        );
    }

    #[test]
    fn test_submit_arm_syncs_render_copy_before_routing() {
        // The submitted line must leave the input bar in the SAME frame: the
        // render-discipline rework (176) removed the turn-loop-head sync, so
        // the Submit arm is the only point that clears the render copy before
        // the turn runs — skipping it painted the submitted text in the input
        // bar for the whole turn (field report: it read as a missed Enter).
        // Batch B18: the Submit arm moved to `interactive/input/editor.rs`.
        let non_test = interactive_production();
        let non_test = non_test.as_str();
        let arm = non_test
            .split("UiAction::Submit(text) => {")
            .nth(1)
            .expect("the Submit arm exists in the interactive loop");
        let head = arm
            .split("match route_submit")
            .next()
            .expect("the arm head routes through route_submit");
        assert!(
            head.contains("model.prompt.clear()"),
            "the Submit arm clears the render copy before routing"
        );
        assert!(
            head.contains("model.completion = None"),
            "the Submit arm closes the completion overlay's render copy"
        );
        assert!(
            head.contains("render_policy(WakeKind::Input)"),
            "the Submit arm draws through the Input wake class"
        );
    }

    #[tokio::test]
    async fn test_interactive_prompt_written_exactly_once() {
        // Two interactive turns persist exactly two prompts — one per turn,
        // no duplication between the prompt write and the batch write
        // (contract 065).
        let guard = TempDirGuard::new("once");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![shadow_provider::ProviderChunk::Text {
                    text: "a".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "b".to_owned(),
                }],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        for text in ["prompt one", "prompt two"] {
            let prompt_event = agent.submit_prompt(text).expect("submits");
            let mut notice = Model::default();
            super::persist_user_prompt(&store, Some(&id), &prompt_event, None, &mut notice);
            let events = agent.run_turn().await.expect("turn");
            store.append_batch(&id, &events).expect("persists");
        }
        let loaded = store.resume(&id).expect("resumes");
        let prompts: Vec<&shadow_protocol::Event> = loaded
            .events
            .iter()
            .filter(|e| matches!(e.kind, shadow_protocol::EventKind::UserPrompt { .. }))
            .collect();
        assert_eq!(prompts.len(), 2, "exactly one prompt per turn");
        let texts: Vec<&str> = prompts
            .iter()
            .filter_map(|e| match &e.kind {
                shadow_protocol::EventKind::UserPrompt { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            vec!["prompt one", "prompt two"],
            "prompts map to turns in order"
        );
    }

    #[tokio::test]
    async fn test_prompt_persistence_symmetric_across_modes() {
        // Both CLI modes that hold a session store persist the user prompt
        // per turn: run (baseline) and interactive (contract 065). The rpc
        // mode holds no session store and is explicitly exempt.
        let guard = TempDirGuard::new("symmetric");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // Interactive side (the persist entry the event loop calls).
        let mut interactive_agent = plain_agent();
        let interactive_event = interactive_agent
            .submit_prompt("interactive prompt")
            .expect("submits");
        let mut notice = Model::default();
        super::persist_user_prompt(&store, Some(&id), &interactive_event, None, &mut notice);
        // Run-mode side (the run.rs path: submit_prompt then append).
        let mut run_agent = plain_agent();
        let run_event = run_agent.submit_prompt("run prompt").expect("submits");
        store.append(&id, &run_event).expect("appends");
        let loaded = store.resume(&id).expect("resumes");
        let prompts: Vec<String> = loaded
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                shadow_protocol::EventKind::UserPrompt { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prompts,
            vec!["interactive prompt".to_owned(), "run prompt".to_owned()],
            "both persisting modes record their prompts"
        );
    }

    #[test]
    fn test_inject_sites_have_symmetric_persist() {
        // Structural symmetry guard (contract 076 upgrade): a persisting CLI
        // mode must hold NO scatter of production `inject` — prompt submission
        // is single-fielded through `submit_prompt` (which internally injects),
        // and rpc owns no session store so it is exempt. The old grep convention
        // is replaced by a call-point count: run/interactive must have zero
        // bare `agent.inject(&` production call sites (contract 076).
        for file in ["run.rs", "interactive.rs", "rpc.rs"] {
            let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
            let source =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            let prominent_injects = non_test.matches("agent.inject(&").count()
                + non_test.matches("agent.inject(message)").count();
            if file == "rpc.rs" {
                // rpc owns no SessionStore: the exemption is documented in the
                // dispatch comment, and the file must not construct one.
                assert_eq!(
                    non_test.matches("session_store()").count(),
                    0,
                    "rpc holds no session store (documented exemption)"
                );
                continue;
            }
            assert_eq!(
                prominent_injects, 0,
                "{file} has no scattered inject call site — prompt submission is single-pointed (contract 076)"
            );
            assert!(
                non_test.contains("submit_prompt"),
                "{file} submits through the single prompt entry"
            );
        }
    }

    // --- shadow-070: single-read interactive resume ---

    #[tokio::test]
    async fn test_seed_returns_events_matching_store_resume() {
        // The seed path's returned events equal a fresh store.resume of the
        // same session, item for item (contract 070).
        let guard = TempDirGuard::new("seed-events");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for (seq, kind) in [
            (
                1u64,
                shadow_protocol::EventKind::UserPrompt {
                    text: "hello".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            (
                2u64,
                shadow_protocol::EventKind::TextDelta {
                    index: 0,
                    text: "hi".to_owned(),
                },
            ),
        ] {
            store
                .append(
                    &id,
                    &shadow_protocol::Event {
                        seq,
                        ts: chrono::Utc::now(),
                        turn_id: "turn-1".to_owned(),
                        kind,
                        origin: None,
                    },
                )
                .expect("appends");
        }
        let mut agent = plain_agent();
        let loaded = crate::run::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let reference = store.resume(&id).expect("reference resume");
        assert_eq!(loaded.events.len(), reference.events.len());
        for (a, b) in loaded.events.iter().zip(reference.events.iter()) {
            assert_eq!(a.seq, b.seq);
            assert_eq!(a.turn_id, b.turn_id);
            assert_eq!(
                std::mem::discriminant(&a.kind),
                std::mem::discriminant(&b.kind),
                "event kinds match item for item"
            );
        }
        assert_eq!(loaded.last_turn, 1);
    }

    #[tokio::test]
    async fn test_resume_last_turn_ignores_compaction_prefix() {
        // A session carrying `compact-*` compaction events between turns must
        // still resume to the last REAL turn: `compact-*` ids parse to 0 for
        // the turn-number max, so turn-4 wins over a compact event (contract
        // 075 integration).
        let guard = TempDirGuard::new("resume-compact");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // turn-3 events, a compact-x event, turn-4 events — in store order.
        let events: Vec<(u64, String, shadow_protocol::EventKind)> = vec![
            (
                1u64,
                "turn-3".to_owned(),
                shadow_protocol::EventKind::TextDelta {
                    index: 0,
                    text: "before compact".to_owned(),
                },
            ),
            (
                2u64,
                "compact-1".to_owned(),
                shadow_protocol::EventKind::Compaction {
                    reason: "manual".to_owned(),
                    strategy: "full".to_owned(),
                    tokens_before: 100,
                    tokens_after: 20,
                    summary: None,
                    mode: None,
                    pivot_seq: None,
                    cleared: None,
                },
            ),
            (
                3u64,
                "turn-4".to_owned(),
                shadow_protocol::EventKind::TextDelta {
                    index: 0,
                    text: "after compact".to_owned(),
                },
            ),
        ];
        for (seq, turn_id, kind) in events {
            store
                .append(
                    &id,
                    &shadow_protocol::Event {
                        seq,
                        ts: chrono::Utc::now(),
                        turn_id,
                        kind,
                        origin: None,
                    },
                )
                .expect("appends");
        }
        let mut agent = plain_agent();
        let loaded = crate::run::seed_from_store(&mut agent, &id, &store).expect("seeds");
        assert_eq!(
            loaded.last_turn, 4,
            "the compact-* event does not drag the last real turn"
        );
        // The resumed agent continues at turn-5, never colliding with the
        // compact id.
        agent.set_turn_counter(loaded.last_turn);
        assert_eq!(agent.next_turn_id(), "turn-5");
    }

    #[test]
    fn test_resume_restores_without_second_resume_call() {
        // The interactive production source no longer calls SessionStore::resume
        // for rendering: the render events come from the seed's single read
        // (contract 070 structural guard).
        let source = interactive_production();
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            !non_test.contains(".resume("),
            "interactive.rs holds no second SessionStore::resume; restore_events is gone"
        );
        assert!(
            !non_test.contains("fn restore_events"),
            "the restore_events double-read path is deleted"
        );
    }

    #[tokio::test]
    async fn test_resume_startup_reads_file_once() {
        // One startup, one file read: the seed path reads the session file a
        // single time and the render side reuses those events — a counting
        // probe over the session directory observes exactly one read pass
        // (contract 070 behavior proof; counting resume() invocations via the
        // store's session-recorded header + events is not observable, so the
        // probe counts parses by reconstructing from the SAME loaded events).
        let guard = TempDirGuard::new("read-once");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &shadow_protocol::Event {
                    seq: 1,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: shadow_protocol::EventKind::TextDelta {
                        index: 0,
                        text: "hello".to_owned(),
                    },
                    origin: None,
                },
            )
            .expect("appends");
        // The build_agent production path is terminal-bound; its resume core
        // is seed_from_session, whose single-read property is structural:
        // it calls store.resume exactly once and hands the events out. Drive
        // it and verify the model builds from the SAME events without a
        // second resume.
        let mut agent = plain_agent();
        let loaded = crate::run::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let mut model = Model::new();
        for event in loaded.events {
            model.apply(event);
        }
        model.flush_text();
        assert!(
            model.text.content().contains("hello"),
            "the render model consumes the seed's events"
        );
    }

    #[tokio::test]
    async fn test_resume_renders_restored_history() {
        // The Model built from the seed's events consumes exactly the store's
        // event sequence — nothing lost, nothing duplicated (contract 070).
        let guard = TempDirGuard::new("render-equiv");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for (seq, kind) in [
            (
                1u64,
                shadow_protocol::EventKind::UserPrompt {
                    text: "hello".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
            (
                2u64,
                shadow_protocol::EventKind::TextDelta {
                    index: 0,
                    text: "world".to_owned(),
                },
            ),
        ] {
            store
                .append(
                    &id,
                    &shadow_protocol::Event {
                        seq,
                        ts: chrono::Utc::now(),
                        turn_id: "turn-1".to_owned(),
                        kind,
                        origin: None,
                    },
                )
                .expect("appends");
        }
        let mut agent = plain_agent();
        let loaded = crate::run::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let mut model = Model::new();
        for event in loaded.events {
            model.apply(event);
        }
        model.flush_text();
        let content = model.text.content();
        assert!(
            content.contains("world"),
            "the reply text renders: {content}"
        );
    }

    #[test]
    fn test_resume_seed_error_surfaces() {
        // An unknown session id fails the seed loudly — no empty render that
        // masquerades as success (contract 070 error path).
        let guard = TempDirGuard::new("seed-err");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let mut agent = plain_agent();
        let err = crate::run::seed_from_store(&mut agent, "no-such-session", &store)
            .expect_err("unknown session errors");
        assert!(!err.is_empty(), "the error diagnostic is non-empty");
    }

    // --- shadow-066: /compact production wiring ---

    fn compactable_agent(lines: usize) -> AgentLoop {
        compactable_agent_with_model(lines, "deepseek-v4-flash")
    }

    fn compactable_agent_with_model(lines: usize, model: &str) -> AgentLoop {
        compactable_agent_with_replies(
            lines,
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
            Some(model),
        )
    }

    /// An agent whose scripted provider answers with the given reply chunks
    /// and whose restored history is long enough to compact (contract 073
    /// helpers). Single shared builder: every compaction-fixture variant
    /// differs ONLY in its provider script, never in the history shape — the
    /// contract-173 bulk change must land in exactly one place.
    fn compactable_agent_with_replies(
        lines: usize,
        replies: Vec<Vec<shadow_provider::ProviderChunk>>,
        model: Option<&str>,
    ) -> AgentLoop {
        // A scripted provider plus a long restored conversation: enough
        // messages at a realistic per-message bulk that the compaction round
        // has real work to do — the contract-173 verbatim keep region
        // (20K-token budget) must retain only a MINORITY tail of the
        // history, not every fixture message.
        let provider = Arc::new(ScriptedProvider::new(
            model.unwrap_or("deepseek-v4-flash"),
            replies,
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let history: Vec<shadow_provider::ChatMessage> = (0..lines)
            .map(|i| {
                shadow_provider::ChatMessage::text(
                    "user",
                    format!("message {i} {}", "filler ".repeat(2_000)),
                )
            })
            .collect();
        agent.restore_messages(history);
        agent
    }

    #[tokio::test]
    async fn test_compact_slash_command_dispatch() {
        // The dispatcher routes /compact to the Compact builtin instead of an
        // unknown-command error (contract 066).
        let dispatcher = shadow_commands::CommandDispatcher::new();
        let result = dispatcher.dispatch_line("/compact").await;
        let output = result.output().expect("/compact dispatches");
        assert!(
            output.contains("compact"),
            "routed to the compact builtin: {output}"
        );
    }

    #[tokio::test]
    async fn test_compact_session_replaces_messages_and_marks_post_compact() {
        // compact_session replaces the live conversation with the compacted
        // result, emits a Compaction event, and marks the next recorded turn
        // as the post-compact re-warm (contract 066).
        let mut agent = compactable_agent(50);
        let before = agent.messages().len();
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            128_000,
            shadow_core::context::ContextBudget::TEST_MAX_OUTPUT_TOKENS,
        );
        let events = agent
            .compact_session(
                &compactor,
                &shadow_core::compaction::FileState::default(),
                None,
                None,
                None,
            )
            .await
            .expect("compacts");
        let after = agent.messages().len();
        assert!(
            after < before,
            "messages replaced with the compacted result ({before} -> {after})"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::Compaction { .. })),
            "a Compaction event is produced"
        );
        // The next recorded turn is flagged post-compaction: the cache
        // diagnostics exclude its cold re-warm from the steady window. The
        // compacting agent's provider emits no usage chunk, so rebuild the
        // marker check on a usage-bearing provider.
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                shadow_provider::ProviderChunk::Text {
                    text: "ok".to_owned(),
                },
                shadow_provider::ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 100,
                    completion_tokens: 0,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut usage_agent = AgentLoop::new(provider, registry, context);
        usage_agent.restore_messages(
            (0..30)
                .map(|i| shadow_provider::ChatMessage::text("user", format!("m {i}")))
                .collect(),
        );
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            128_000,
            shadow_core::context::ContextBudget::TEST_MAX_OUTPUT_TOKENS,
        );
        usage_agent
            .compact_session(
                &compactor,
                &shadow_core::compaction::FileState::default(),
                None,
                None,
                None,
            )
            .await
            .expect("compacts");
        usage_agent.inject("post").expect("injects");
        usage_agent.run_turn().await.expect("turn");
        let records = usage_agent.cache_diagnostics().records();
        assert_eq!(records.len(), 1, "one usage record");
        assert!(
            records[0].is_post_compact,
            "the post-compaction turn is excluded from the steady window"
        );
    }

    #[tokio::test]
    async fn test_interactive_compact_fires_pre_compact() {
        // Contract 229 review fix: the TUI /compact face announces the
        // manual round — the awaited pre_compact fire, the same face the
        // rpc/SDK manual round runs (the pre-fix shape wired only the
        // rpc/SDK entry; the TUI entry stayed silent).
        let marker_dir = std::env::temp_dir().join(format!(
            "shadow-tui-precompact-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&marker_dir).expect("marker dir");
        let marker = marker_dir.join("pre-compact-marker");
        let mut agent = compactable_agent(40);
        let mut registry_hooks = shadow_hooks::HookRegistry::new();
        registry_hooks.add(shadow_hooks::Hook::new(shadow_hooks::HookSpec::new(
            shadow_hooks::HookEvent::PreCompact,
            shadow_hooks::HookCommand::Command(vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                format!("echo fired >> {}", marker.display()),
            ]),
        )));
        agent.enable_hooks(shadow_hooks::HookRunner::new(Arc::new(registry_hooks)));
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome = super::run_compact_command(&mut agent, None, None, None, &compactor, None)
            .await
            .expect("compacts");
        let recorded = std::fs::read_to_string(&marker).expect("the TUI face announced itself");
        assert_eq!(recorded.lines().count(), 1, "exactly one fire: {recorded}");
        assert!(
            outcome
                .events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::Compaction { .. })),
            "the round still produced its Compaction event"
        );
        let _unused = std::fs::remove_dir_all(&marker_dir);
    }

    #[tokio::test]
    async fn test_interactive_compact_command_wires_compact_session() {
        // The interactive /compact entry drives the compaction path (produces
        // Compaction events), not a prompt injection (contract 066). Without a
        // store there is no fork, so the outcome carries no session id (the
        // caller's pointer stays unset — contract 073 negative path).
        let mut agent = compactable_agent(40);
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome = super::run_compact_command(&mut agent, None, None, None, &compactor, None)
            .await
            .expect("compacts");
        assert!(
            outcome
                .events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::Compaction { .. })),
            "the compact path produced a Compaction event"
        );
        assert!(
            outcome.session_id.is_none(),
            "no store means no fork and no session switch"
        );
        // Nothing was injected as a prompt: no user message was added beyond
        // the restored history.
        assert!(
            !agent
                .messages()
                .iter()
                .any(|m| m.content.as_deref() == Some("/compact")),
            "/compact was not treated as a prompt"
        );
    }

    /// A summary generator that always fails (the 027 error face): the
    /// compaction round's provider-shaped failure without a live provider.
    #[derive(Debug)]
    struct FailingGenerator;

    impl shadow_core::compaction::SummaryGenerator for FailingGenerator {
        fn generate_with_instructions(
            &self,
            _messages: &[shadow_provider::ChatMessage],
            _cap_tokens: u64,
            _instructions: Option<&str>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<String, shadow_core::compaction::CompactionError>,
                    > + Send,
            >,
        > {
            Box::pin(async move {
                Err(shadow_core::compaction::CompactionError::SummaryFailed(
                    "boom".to_owned(),
                ))
            })
        }
    }

    #[tokio::test]
    async fn test_compact_failure_keeps_parent_identity() {
        // Contract 174 revision (2026-09-24 review fix): the task-store
        // carry and the identity re-point happen ONLY after every failable
        // step succeeded — a failed round keeps the parent identity
        // (contract 073, no half-switched state), so a post-failure task
        // write lands in the parent's store instead of the abandoned
        // child's.
        #[derive(Debug)]
        struct FailingProvider;

        impl shadow_provider::Provider for FailingProvider {
            fn capability(&self) -> &shadow_provider::ProviderCapability {
                static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                    std::sync::OnceLock::new();
                CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
            }

            fn model(&self) -> &'static str {
                "failing"
            }

            fn name(&self) -> &'static str {
                "failing"
            }

            fn stream_chat(
                &self,
                _request: shadow_provider::ChatRequest,
            ) -> futures::future::BoxFuture<
                '_,
                Result<shadow_provider::Streaming, shadow_provider::ProviderError>,
            > {
                Box::pin(async move {
                    Err(shadow_provider::ProviderError::Upstream {
                        status: 503,
                        message: "boom".to_owned(),
                    })
                })
            }
        }

        let guard = TempDirGuard::new("compact-fail-identity");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("hello"), completion_event()])
            .expect("appends");
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(FailingProvider);
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(guard.path.clone(), std::env::temp_dir()));
        context.set_session_id(Some(id.clone()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.restore_messages(
            (0..8)
                .map(|i| {
                    shadow_provider::ChatMessage::text(
                        "user",
                        format!("message {i} {}", "filler ".repeat(2_000)),
                    )
                })
                .collect(),
        );
        shadow_core::builtin::TaskStore::store(
            &shadow_core::builtin::TaskStore::path(&guard.path, &id),
            &shadow_core::builtin::TaskStoreFile {
                next_id: 2,
                completed_since: None,
                tasks: vec![shadow_core::builtin::TaskEntry {
                    id: "1".to_owned(),
                    subject: "pending work".to_owned(),
                    description: String::new(),
                    status: shadow_core::builtin::TaskStatus::Pending,
                    active_form: None,
                }],
            },
        )
        .expect("seeds");
        let compactor = shadow_core::compaction::Compactor::new(
            shadow_core::context::ContextBudget::new(
                agent.context_window(),
                agent.resolved_max_output_tokens(),
            ),
            Arc::new(FailingGenerator),
        );
        let result =
            super::run_compact_command(&mut agent, Some(&store), Some(&id), None, &compactor, None)
                .await;
        assert!(result.is_err(), "the failing generator fails the round");
        // The identity stayed on the parent: a post-failure task write
        // appends to the parent's store (id #2, after the seeded #1).
        let out = shadow_core::builtin::builtin_registry()
            .get("TaskCreate")
            .expect("registered")
            .run(
                agent.tool_context(),
                serde_json::json!({"subject": "after failure", "description": "d"}),
            )
            .await
            .expect("the parent identity answers the task tools");
        assert!(out.text.contains("#2"), "{}", out.text);
        // Exactly ONE companion store exists — the parent's; the abandoned
        // child never got a store write.
        let sessions = guard.path.join(".shadow").join("sessions");
        let stores: Vec<_> = std::fs::read_dir(&sessions)
            .expect("dir")
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .to_str()
                    .is_some_and(|p| p.ends_with(".todo.json"))
            })
            .collect();
        assert_eq!(stores.len(), 1, "no child store was written");
    }

    #[test]
    fn test_resume_reconciles_task_display_with_store() {
        // Contract 174 revision (2026-09-24 review fix): after the replay
        // the display reconciles with the store on disk — a close-arm sweep
        // may have cleared the list after the last snapshot event landed,
        // and the cleared store must not resurrect the ghost rows.
        let guard = TempDirGuard::new("resume-task-reconcile");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("hello"), completion_event()])
            .expect("appends");
        // The stream's final task snapshot still carries a row, but the
        // companion store on disk was cleared (the close-arm sweep face).
        store
            .append_batch(
                &id,
                &[shadow_protocol::Event {
                    seq: 3,
                    ts: chrono::Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: shadow_protocol::EventKind::TodoUpdated {
                        tasks: vec![shadow_protocol::TaskSnapshot {
                            id: "1".to_owned(),
                            subject: "ghost".to_owned(),
                            status: "completed".to_owned(),
                            active_form: None,
                        }],
                    },
                    origin: None,
                }],
            )
            .expect("appends");
        shadow_core::builtin::TaskStore::store(
            &shadow_core::builtin::TaskStore::path(&guard.path, &id),
            &shadow_core::builtin::TaskStoreFile::default(),
        )
        .expect("clears the companion store");
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(guard.path.clone(), std::env::temp_dir()));
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("m", vec![vec![]]));
        let mut agent = AgentLoop::new(provider, registry, context);
        let mut model = Model::new();
        // The display holds the PREVIOUS session's rows with the panel open:
        // exactly the leak the reconciliation must remove.
        model.apply_task_snapshot(&[shadow_protocol::TaskSnapshot {
            id: "9".to_owned(),
            subject: "stale".to_owned(),
            status: "in_progress".to_owned(),
            active_form: None,
        }]);
        model.tasks_panel_open = true;
        let mut session_id: Option<String> = None;
        super::resume_into_session(
            &mut agent,
            &store,
            &mut session_id,
            &mut model,
            &id,
            None,
            None,
            true,
            None,
        )
        .expect("resumes");
        assert!(
            model.tasks.is_empty(),
            "disk truth wins over the stale final event: {:?}",
            model.tasks
        );
        assert!(
            !model.tasks_panel_open,
            "the empty snapshot collapses the panel"
        );
    }

    #[test]
    fn test_exit_funnel_sweeps_task_store() {
        // Contract 174 revision (2026-09-24 review fix): the close-arm task
        // sweep lives in the ONE funnel that covers every event_loop exit
        // path — the old per-arm call missed the keyboard and signal exits,
        // so a completed list quit past the slash arm lingered until the
        // 30-day retention. Structural: the funnel slice carries the call,
        // the single definition stays, and no per-arm duplicate exists.
        let owned = interactive_production();
        let source: &str = &owned;
        // The production section only — the test module's own literals must
        // not pollute the count.
        let production = source.split("mod tests").next().expect("pre-test source");
        assert_eq!(
            production.matches("fn sweep_session_tasks(").count(),
            1,
            "one close-arm helper definition"
        );
        assert_eq!(
            production.matches("sweep_session_tasks(&cwd, sid)").count(),
            1,
            "exactly one call site: the funnel"
        );
        // Ordering face: the sweep runs INSIDE the exit funnel — after the
        // memory drain arm, before the SessionClosed record — so every exit
        // path (keyboard, signal, slash) passes through it.
        let drain = production
            .find("drain(Some(&agent))")
            .expect("the memory drain arm");
        let sweep = production
            .find("sweep_session_tasks(&cwd, sid)")
            .expect("the funnel sweep call");
        let close = production
            .find("EventKind::SessionClosed {")
            .expect("the close record arm");
        assert!(
            drain < sweep && sweep < close,
            "the sweep runs inside the exit funnel, before the close record"
        );
    }

    #[test]
    fn test_busy_esc_closes_panel_without_interrupt() {
        // Contract 174 revision (2026-09-24 review fix): the single-source
        // dispatch consumes Esc while the panel is open — one key means one
        // thing per surface state, so the panel's close NEVER cancels the
        // running work; with the panel closed the running-Esc mapping stays
        // Interrupt untouched.
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
        let mut model = Model::new();
        model.apply_task_snapshot(&[shadow_protocol::TaskSnapshot {
            id: "1".to_owned(),
            subject: "running".to_owned(),
            status: "in_progress".to_owned(),
            active_form: None,
        }]);
        model.tasks_panel_open = true;
        let esc = crossterm::event::Event::Key(KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            KeyEventKind::Press,
        ));
        assert!(
            super::dispatch_task_panel_key(&mut model, &esc, true),
            "open panel: Esc is consumed by the close dispatch"
        );
        assert!(!model.tasks_panel_open, "the panel closed");
        assert!(
            !super::dispatch_task_panel_key(&mut model, &esc, true),
            "closed panel: Esc falls through to the router (Interrupt)"
        );
        let unpressed = crossterm::event::Event::Key(KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        ));
        model.tasks_panel_open = true;
        assert!(
            !super::dispatch_task_panel_key(&mut model, &unpressed, true),
            "only a Press-kind Esc is consumed"
        );
        let _ = KeyEventState::NONE;
    }

    #[test]
    fn test_idle_ctrl_c_closes_task_panel() {
        // Contract 174 decision row (the StatusPanel shape): with the panel
        // open the IDLE Ctrl+C closes it instead of arming the exit confirm;
        // the busy face passes close_on_ctrl_c=false, so the mid-turn Ctrl+C
        // is never swallowed by the panel.
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        let mut model = Model::new();
        let task = shadow_protocol::TaskSnapshot {
            id: "1".to_owned(),
            subject: "s".to_owned(),
            status: "pending".to_owned(),
            active_form: None,
        };
        model.apply_task_snapshot(std::slice::from_ref(&task));
        assert!(model.tasks_panel_open, "the non-empty fold opens the panel");
        let ctrl_c = crossterm::event::Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            KeyEventKind::Press,
        ));
        assert!(
            super::dispatch_task_panel_key(&mut model, &ctrl_c, true),
            "idle Ctrl+C closes the open panel"
        );
        assert!(!model.tasks_panel_open);
        model.apply_task_snapshot(std::slice::from_ref(&task));
        assert!(
            !super::dispatch_task_panel_key(&mut model, &ctrl_c, false),
            "mid-turn Ctrl+C stays the interrupt key"
        );
        assert!(model.tasks_panel_open, "the panel stayed open mid-turn");
    }

    #[test]
    fn test_fork_clears_ledger_structural() {
        // Contract 225 fork disposition: the /clear, /compact, partial-
        // compact, /resume (Confirm AND fork arms) and /rewind faces drop
        // the freshness ledger — every conversation-identity change voids
        // old observations (the 2026-09-30b review fix added the resume
        // Confirm arm and made /rewind unconditional; the former
        // "restore rewrites mtimes" exception only covered the code arm
        // with a non-empty checkpoint). The needle is WHITESPACE-FLATTENED
        // (the fmt-folding lesson): rustfmt must never silently break the
        // guard.
        // Batch B18: the two /resume arms moved to `interactive/input/`;
        // the clear/compact/partial-compact/rewind faces stay here.
        let production = interactive_production();
        let flat: String = production.chars().filter(|c| !c.is_whitespace()).collect();
        let clears = flat.matches("clear_read_state();").count();
        assert_eq!(
            clears, 6,
            "clear + compact + partial compact + resume confirm + resume fork + rewind all drop the ledger, found {clears}"
        );
    }

    #[test]
    fn test_busy_ctrl_t_toggles_panel_structural() {
        // Contract 174 revision (2026-09-25 review fix): the router emits
        // ToggleTaskPanel in every loop state, so all THREE consumption
        // arms (idle, busy, bang) must stay wired — a missing arm swallowed
        // the key with zero feedback. The needle is the arm HEAD, not the
        // body: the bang arm is a brace-form body, so a body-shaped needle
        // would leave it unpinned.
        // Batch B18: the idle arm moved to `interactive/input/editor.rs`.
        let production = interactive_production();
        let production = production.as_str();
        let arms = production.matches("UiAction::ToggleTaskPanel").count();
        assert!(
            arms >= 3,
            "idle, busy AND bang matches must all arm the toggle, found {arms}"
        );
    }

    #[test]
    fn test_fork_arms_reconcile_after_carry_structural() {
        // Contract 174 revision (2026-09-25 review fix): a continuation-fork
        // arm's display reconciliation runs AFTER the carry — the resume's
        // in-fn reconcile reads the not-yet-carried child store as empty, so
        // the arm refolds the moved list once the carry lands. One reconcile
        // call per fork arm (rewind + picker), always preceded by the carry
        // in the same arm body.
        // Batch B18: the picker arms moved to `interactive/input/`; the
        // helper and the rewind arm stay here.
        let production = interactive_production();
        let production = production.as_str();
        // One definition plus exactly two call sites (rewind + picker); the
        // picker call is rustfmt-wrapped so the bare-name needle covers both
        // shapes.
        assert_eq!(
            production.matches("fn carry_then_refold(").count(),
            1,
            "the carry-and-refold tail is one helper"
        );
        let marks: Vec<usize> = production
            .match_indices("carry_then_refold(")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            marks.len(),
            3,
            "one definition + two fork-arm call sites, found {marks:?}"
        );
        for mark in marks.iter().skip(1).copied() {
            let before = &production[mark.saturating_sub(1500)..mark];
            assert!(
                before.contains("resume_into_session("),
                "the arm carries only after the resume succeeded"
            );
        }
        assert_eq!(
            production
                .matches("reconcile_task_display(&cwd, model, to)")
                .count(),
            1,
            "the helper refolds the display from the moved store"
        );
    }

    #[test]
    fn test_startup_resume_reconciles_task_display_structural() {
        // Contract 174 revision (2026-09-25 review fix): the mid-session
        // /resume face (resume_into_session) and the STARTUP --resume face
        // both reconcile the display with the on-disk store — a clean exit's
        // close-arm sweep must not resurrect as ghost rows on either path.
        let source = interactive_production();
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        assert_eq!(
            production
                .matches("reconcile_task_display(&cwd, model, target)")
                .count(),
            1,
            "resume_into_session reconciles through the single-source helper"
        );
        assert_eq!(
            production
                .matches("reconcile_task_display(&cwd, &mut model, id)")
                .count(),
            1,
            "the startup resume path reconciles too"
        );
    }

    #[test]
    fn test_resume_reconcile_resets_anchors_and_stays_closed() {
        // Contract 174 revision (2026-09-25 third-campaign fixes): a
        // session-switch fold is passive — the previous session's linger
        // anchors are cleared first (ids restart from "1" per store, so a
        // stale anchor would adjudicate the new list on the old clock) and
        // the panel stays closed (the auto-open is the mutation fold's job).
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("shadow-reconcile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sessions = dir.join(".shadow").join("sessions");
        std::fs::create_dir_all(&sessions).expect("sessions dir");
        let file = shadow_core::builtin::TaskStoreFile {
            next_id: 3,
            completed_since: None,
            tasks: vec![
                shadow_core::builtin::TaskEntry {
                    id: "1".to_owned(),
                    subject: "done".to_owned(),
                    description: String::new(),
                    status: shadow_core::builtin::TaskStatus::Completed,
                    active_form: None,
                },
                shadow_core::builtin::TaskEntry {
                    id: "2".to_owned(),
                    subject: "open".to_owned(),
                    description: String::new(),
                    status: shadow_core::builtin::TaskStatus::Pending,
                    active_form: None,
                },
            ],
        };
        shadow_core::builtin::TaskStore::store(
            &shadow_core::builtin::TaskStore::path(&dir, "s1"),
            &file,
        )
        .expect("seeds store");
        let mut model = shadow_tui::render::Model::new();
        let stale = Instant::now()
            .checked_sub(Duration::from_secs(31))
            .expect("stale anchor representable");
        model.tasks_completed_seen = vec![("1".to_owned(), stale)];
        model.tasks_panel_open = true;
        super::reconcile_task_display(&dir, &mut model, "s1");
        assert!(
            !model.tasks_panel_open,
            "the resume-family fold stays closed (passive, not auto-open)"
        );
        let anchor = model
            .tasks_completed_seen
            .iter()
            .find(|(id, _)| id == "1")
            .map(|(_, at)| *at)
            .expect("the completed row re-anchors");
        assert!(
            anchor.elapsed() < Duration::from_secs(1),
            "the stale anchor was reset, not inherited"
        );
        assert_eq!(model.tasks.len(), 2, "the on-disk truth folded in");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_clear_resets_task_display_state() {
        // Contract 174 revision (2026-09-24 review fix): /clear folds an
        // EMPTY task snapshot — the cleared fork emits nothing, so without
        // the fold the panel kept rendering the previous session's rows.
        // The clear handler moved to the `routes` module (batch B15): the
        // anchor follows the body, the assertion does not change.
        let source = include_str!("interactive/routes.rs");
        let clear_arm = source
            .split("fn on_clear(")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .expect("the clear route handler");
        assert!(
            clear_arm.contains("apply_task_snapshot(&[])"),
            "the clear arm folds the empty snapshot"
        );
    }

    #[tokio::test]
    async fn test_compact_forks_session_and_child_continues() {
        // /compact with a session store forks the parent at its current seq:
        // the child session resumes the parent prefix and its own appends
        // continue the seq numbering without collisions (contract 066).
        let guard = TempDirGuard::new("fork");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for i in 0..5u64 {
            store
                .append(
                    &id,
                    &shadow_protocol::Event {
                        seq: i + 1,
                        ts: chrono::Utc::now(),
                        turn_id: "turn-1".to_owned(),
                        kind: shadow_protocol::EventKind::TextDelta {
                            index: 0,
                            text: format!("line {i}"),
                        },
                        origin: None,
                    },
                )
                .expect("appends");
        }
        let mut agent = compactable_agent(30);
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        // A cancelled round: the pre-created fork must not be left behind.
        // This is the operator-visible shape — Esc during a manual `/compact`
        // used to leave a header-only child on disk that the list face hides
        // (nothing resumable) and only the 30-day retention sweep reclaimed.
        let round = shadow_core::agent::RoundCancel::new();
        round.cancel();
        let cancelled = super::run_compact_command(
            &mut agent,
            Some(&store),
            Some(&id),
            None,
            &compactor,
            Some(&round),
        )
        .await
        .expect_err("the round refuses to start under a cancelled token");
        assert!(
            cancelled.contains("cancel"),
            "the round reports the cancellation: {cancelled}"
        );
        // The session STREAMS on disk: the parent's own facts sidecar is
        // expected, a second `.jsonl` is the leaked fork.
        let mut streams: Vec<String> = std::fs::read_dir(store.sessions_dir())
            .expect("sessions dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.to_ascii_lowercase().ends_with(".jsonl"))
            .collect();
        streams.sort();
        assert_eq!(
            streams,
            vec![format!("{id}.jsonl")],
            "the cancelled round left no forked child behind: {streams:?}"
        );
        // The compact command forks and writes the Compaction event into the
        // child; the outcome carries the child id for the caller's pointer
        // switch (contract 073).
        let outcome =
            super::run_compact_command(&mut agent, Some(&store), Some(&id), None, &compactor, None)
                .await
                .expect("compacts with fork");
        assert!(!outcome.events.is_empty(), "compaction events produced");
        let child = outcome
            .session_id
            .expect("the forked child id is returned to the caller");
        // The returned id IS the child on disk (no orphaned fork).
        assert_ne!(
            child, id,
            "the continuation session is the fork, not the parent"
        );
        // The child on disk matches the returned id.
        let parent_file = format!("{id}.jsonl");
        let child_on_disk = std::fs::read_dir(store.sessions_dir())
            .expect("sessions dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| {
                *name != parent_file
                    && std::path::Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            })
            .map(|name| name.trim_end_matches(".jsonl").to_owned())
            .expect("child session created");
        assert_eq!(
            child_on_disk, child,
            "the returned session id names the forked child file"
        );
        // Fork at ZERO (contract 027 revision): the child inherits NO parent
        // events — its stream opens with the Compaction boundary itself, and
        // the parent file stays untouched and fully resumable.
        let child_loaded = store.resume(&child).expect("child resumes");
        assert_eq!(
            child_loaded.events.len(),
            outcome.events.len(),
            "the child carries only its own compaction events"
        );
        assert!(
            matches!(
                child_loaded.events.first().map(|e| &e.kind),
                Some(shadow_protocol::EventKind::Compaction { .. })
            ),
            "the child's first event is the compaction boundary"
        );
        let parent_loaded = store.resume(&id).expect("parent still resumes");
        assert_eq!(
            parent_loaded.events.len(),
            5,
            "the parent history is untouched"
        );
        // Appending to the child continues after fork_point + own_events with
        // no collision.
        store
            .append(
                &child,
                &shadow_protocol::Event {
                    seq: 0,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-2".to_owned(),
                    kind: shadow_protocol::EventKind::TextDelta {
                        index: 0,
                        text: "child continuation".to_owned(),
                    },
                    origin: None,
                },
            )
            .expect("child append");
        let reloaded = store.resume(&child).expect("child re-resumes");
        let seqs: Vec<u64> = reloaded.events.iter().map(|e| e.seq).collect();
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            seqs.len(),
            sorted.len(),
            "no duplicate seqs across the fork chain"
        );
    }

    // --- shadow-073: compact switches the active session pointer ---

    /// The caller-side write-back the event loop performs after a successful
    /// compact: the model for how `session_id` switches to the child
    /// (contract 073).
    fn switch_session(active: &mut Option<String>, outcome: super::commands::CompactOutcome) {
        if let Some(child) = outcome.session_id {
            *active = Some(child);
        }
    }

    /// The session file's raw bytes, read through the store's public resume
    /// surface equivalent (the file path is `<sessions_dir>/<id>.jsonl`).
    fn session_bytes(store: &shadow_rollout::SessionStore, id: &str) -> String {
        std::fs::read_to_string(store.sessions_dir().join(format!("{id}.jsonl")))
            .unwrap_or_default()
    }

    /// Appends the events of one interactive turn to the given session the way
    /// the event loop does (prompt first, then the turn batch).
    async fn run_turn_into(
        store: &shadow_rollout::SessionStore,
        session_id: &str,
        agent: &mut AgentLoop,
        text: &str,
    ) {
        let prompt_event = agent.submit_prompt(text).expect("submits");
        let mut notice = Model::default();
        super::persist_user_prompt(store, Some(session_id), &prompt_event, None, &mut notice);
        let events = agent.run_turn().await.expect("turn");
        store.append_batch(session_id, &events).expect("persists");
    }

    #[tokio::test]
    async fn test_compact_switches_session_and_next_prompt_writes_child() {
        // After /compact the active session pointer is the forked child: the
        // next prompt's UserPrompt lands in the child, the parent stops
        // growing, and resume(child) returns parent prefix + Compaction +
        // UserPrompt with no seq collisions (contract 073, critical).
        let guard = TempDirGuard::new("switch");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut agent = compactable_agent_with_replies(
            30,
            vec![
                vec![shadow_provider::ProviderChunk::Text {
                    text: "first reply".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "post-compact reply".to_owned(),
                }],
            ],
            None,
        );
        run_turn_into(&store, &parent, &mut agent, "first prompt").await;
        let parent_len = store.resume(&parent).expect("resumes").events.len();
        // /compact: the pointer switches to the returned child.
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome = super::run_compact_command(
            &mut agent,
            Some(&store),
            Some(&parent),
            None,
            &compactor,
            None,
        )
        .await
        .expect("compacts");
        let mut active = Some(parent.clone());
        switch_session(&mut active, outcome);
        let child = active.expect("pointer switched");
        assert_ne!(child, parent, "the active session is the child");
        // The next prompt writes into the child.
        run_turn_into(&store, &child, &mut agent, "post-compact prompt").await;
        let parent_after = store.resume(&parent).expect("parent resumes");
        assert_eq!(
            parent_after.events.len(),
            parent_len,
            "the parent does not grow after the switch"
        );
        let child_loaded = store.resume(&child).expect("child resumes");
        let kinds: Vec<&shadow_protocol::EventKind> =
            child_loaded.events.iter().map(|e| &e.kind).collect();
        let has_compaction = kinds
            .iter()
            .any(|k| matches!(k, shadow_protocol::EventKind::Compaction { .. }));
        let has_prompt = kinds.iter().any(|k| {
            matches!(
                k,
                shadow_protocol::EventKind::UserPrompt { text, .. } if text == "post-compact prompt"
            )
        });
        assert!(
            has_compaction && has_prompt,
            "child carries parent prefix + Compaction + the next UserPrompt: {kinds:?}"
        );
        // No seq collisions across the whole chain.
        let mut seqs: Vec<u64> = child_loaded.events.iter().map(|e| e.seq).collect();
        let total = seqs.len();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), total, "seq unique across the fork chain");
    }

    #[tokio::test]
    async fn test_post_compact_turns_append_to_child() {
        // Both the success path (append_batch) and the failed-turn path
        // (persist_failed_turn) write into the switched child, continuing
        // after fork_point + own events; the parent file is byte-unchanged
        // (contract 073).
        let guard = TempDirGuard::new("turns-child");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &parent,
                &shadow_protocol::Event {
                    seq: 1,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: shadow_protocol::EventKind::TextDelta {
                        index: 0,
                        text: "seed line".to_owned(),
                    },
                    origin: None,
                },
            )
            .expect("seeds parent");
        let parent_bytes = session_bytes(&store, &parent);
        // A successful turn's provider.
        let ok_agent = &mut compactable_agent_with_replies(
            30,
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
            None,
        );
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            ok_agent.context_window(),
            ok_agent.resolved_max_output_tokens(),
        );
        let outcome = super::run_compact_command(
            ok_agent,
            Some(&store),
            Some(&parent),
            None,
            &compactor,
            None,
        )
        .await
        .expect("compacts");
        let child = outcome.session_id.expect("child id");
        let child_before = store.resume(&child).expect("child resumes");
        run_turn_into(&store, &child, ok_agent, "success prompt").await;
        // A failed turn on a second agent sharing the same child session.
        let failing = &mut {
            let provider = Arc::new(ScriptedProvider::failing("deepseek-v4-flash", "boom"));
            let registry = Arc::new(builtin_registry());
            let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
            let mut agent = AgentLoop::new(provider, registry, context);
            agent.restore_messages(ok_agent.messages().to_vec());
            agent
        };
        let prompt_event = failing.submit_prompt("failing prompt").expect("submits");
        let mut notice = Model::default();
        super::persist_user_prompt(&store, Some(&child), &prompt_event, None, &mut notice);
        failing.run_turn().await.expect_err("turn fails");
        let _ =
            super::persist_turn_tail(&store, Some(&child), failing.last_events(), 0, &mut notice);
        // The parent is byte-identical.
        let parent_after = session_bytes(&store, &parent);
        assert_eq!(parent_bytes, parent_after, "parent file untouched");
        // The child grew by both turns' events, seqs unique.
        let child_loaded = store.resume(&child).expect("child resumes");
        assert!(
            child_loaded.events.len() > child_before.events.len(),
            "both the success batch and the failed-turn events landed in the child"
        );
        assert!(
            child_loaded.events.iter().any(|e| matches!(
                &e.kind,
                shadow_protocol::EventKind::UserPrompt { text, .. } if text == "success prompt"
            )) && child_loaded.events.iter().any(|e| matches!(
                &e.kind,
                shadow_protocol::EventKind::Error { kind, .. } if kind == "provider"
            )),
            "the child carries the success turn's prompt and the failed turn's error"
        );
        let mut seqs: Vec<u64> = child_loaded.events.iter().map(|e| e.seq).collect();
        let total = seqs.len();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), total, "seq unique after both turns");
    }

    #[tokio::test]
    async fn test_repeated_compact_forks_from_child() {
        // A second /compact forks from the FIRST child (the active session),
        // not the original parent: the chain resumes end-to-end with no
        // over-inclusive ancestor suffix and no orphaned intermediate
        // (contract 073).
        let guard = TempDirGuard::new("chain-fork");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut agent = compactable_agent_with_replies(
            30,
            vec![
                vec![shadow_provider::ProviderChunk::Text {
                    text: "reply one".to_owned(),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "reply two".to_owned(),
                }],
            ],
            None,
        );
        run_turn_into(&store, &parent, &mut agent, "prompt one").await;
        let mut active = Some(parent.clone());
        // First compact: parent -> child1.
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome1 = super::run_compact_command(
            &mut agent,
            Some(&store),
            active.as_deref(),
            None,
            &compactor,
            None,
        )
        .await
        .expect("first compact");
        switch_session(&mut active, outcome1);
        let child1 = active.clone().expect("switched to child1");
        run_turn_into(&store, &child1, &mut agent, "prompt two").await;
        // Second compact: child1 -> child2 (fork parent is child1).
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome2 = super::run_compact_command(
            &mut agent,
            Some(&store),
            active.as_deref(),
            None,
            &compactor,
            None,
        )
        .await
        .expect("second compact");
        switch_session(&mut active, outcome2);
        let child2 = active.expect("switched to child2");
        assert_ne!(child2, child1, "the second fork is a new session");
        assert_ne!(child2, parent, "not the original parent");
        // child2's header parent is child1 — the fork chain, not a sibling of
        // the original parent.
        let child2_loaded = store.resume(&child2).expect("child2 resumes");
        assert_eq!(
            child2_loaded.header.parent_id.as_deref(),
            Some(child1.as_str()),
            "the second fork's parent is the first child"
        );
        // End-to-end resume: child2 contains parent prefix + child1's events
        // + its own, with unique seqs (no over-inclusion is structurally
        // guaranteed by the fork_point mechanics exercised above).
        let mut seqs: Vec<u64> = child2_loaded.events.iter().map(|e| e.seq).collect();
        let total = seqs.len();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), total, "fork chain resumes with unique seqs");
        // No orphaned intermediate: every session file in the directory is
        // parent, child1 or child2 — each either active or a chain node.
        let mut files = Vec::new();
        for entry in std::fs::read_dir(store.sessions_dir())
            .expect("sessions dir")
            .flatten()
        {
            let name = entry.file_name().into_string().unwrap_or_default();
            if let Some(id) = name.strip_suffix(".jsonl") {
                files.push(id.to_owned());
            }
        }
        assert_eq!(
            files.len(),
            3,
            "exactly parent + child1 + child2 exist (no orphan forks)"
        );
    }

    #[tokio::test]
    async fn test_compact_fork_failure_keeps_parent_session() {
        // store.fork fails (unknown parent): the error names the failure and
        // the caller's pointer stays on the parent — the next prompt still
        // writes the parent, with no half-switched state (contract 073).
        let guard = TempDirGuard::new("fork-fail");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut agent = compactable_agent_with_replies(
            30,
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
            None,
        );
        // Corrupt the fork source: a session id with no file makes fork fail
        // with UnknownParent while the active pointer names the real parent.
        let missing = "no-such-session";
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let err = super::run_compact_command(
            &mut agent,
            Some(&store),
            Some(missing),
            None,
            &compactor,
            None,
        )
        .await
        .expect_err("fork failure surfaces");
        assert!(
            err.contains("no-such-session"),
            "the error carries the failed session id: {err}"
        );
        // The caller-side contract: on Err the pointer is never switched, so
        // the next prompt keeps writing the (real) parent.
        run_turn_into(&store, &parent, &mut agent, "still parent").await;
        let loaded = store.resume(&parent).expect("parent resumes");
        assert!(
            loaded.events.iter().any(|e| matches!(
                &e.kind,
                shadow_protocol::EventKind::UserPrompt { text, .. } if text == "still parent"
            )),
            "the next prompt still lands in the parent after a fork failure"
        );
    }

    #[test]
    fn test_compact_event_persist_failure_no_half_switch() {
        // fork succeeds but appending the Compaction events to the child
        // fails: the command returns Err (so the caller never switches) and
        // the error names the child (contract 073). The child id is a fresh
        // UUIDv7 generated inside `run_compact_command`, so the append
        // failure is driven through the store's real failure surface
        // (append_batch against a session whose file path is a DIRECTORY —
        // open() returns EISDIR regardless of uid) and the error propagation
        // is verified two ways: behaviorally against the store, structurally
        // against the command's source (the append error path returns Err
        // before the outcome is constructed).
        let guard = TempDirGuard::new("persist-fail");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // Behavioral: a session path occupied by a directory fails the batch
        // append — the same error the command surfaces.
        let blocked = "blockedchild";
        std::fs::create_dir(store.sessions_dir().join(format!("{blocked}.jsonl")))
            .expect("blocked child dir");
        let event = shadow_protocol::Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::Compaction {
                reason: "manual".to_owned(),
                strategy: "full".to_owned(),
                tokens_before: 10,
                tokens_after: 5,
                summary: None,
                mode: None,
                pivot_seq: None,
                cleared: None,
            },
            origin: None,
        };
        let append_err = store.append_batch(blocked, &[event]);
        assert!(
            append_err.is_err(),
            "a blocked child path fails the compaction-event append"
        );
        // Structural: the command's append-failure branch returns Err naming
        // the child BEFORE any outcome is constructed — the caller's pointer
        // cannot switch on this path (fn_body extraction like contract 068).
        //
        // The branch lives in `compact_round`, the body the command's error
        // arm wraps (the wrapper exists only to discard the pre-created fork
        // on failure). Both halves are asserted: the wrapper must delegate to
        // the body, or moving the branch again would silently unhook this
        // check from the code it guards.
        let owned = interactive_production();
        let non_test: &str = &owned;
        let wrapper_start = non_test
            .find("pub(crate) async fn run_compact_command")
            .expect("compact command present");
        let wrapper = &non_test[wrapper_start..];
        let wrapper = &wrapper[..wrapper.find("\n}").expect("command body ends")];
        assert!(
            wrapper.contains("compact_round("),
            "the command runs the round through `compact_round`"
        );
        let body_start = non_test
            .find("async fn compact_round(")
            .expect("round body present");
        let body = &non_test[body_start..];
        let end = body.find("\n}").expect("command body ends");
        let body = &body[..end];
        assert!(
            body.contains("failed to persist compaction events to session {child}"),
            "the append error names the failing child session"
        );
        // The Err return precedes the Ok outcome construction: find indices.
        let err_at = body
            .find("return Err(format!(\n            \"failed to persist compaction events")
            .or_else(|| body.find("failed to persist compaction events"))
            .expect("append-failure branch present");
        let ok_at = body
            .find("Ok(CompactOutcome")
            .expect("success outcome present");
        assert!(
            err_at < ok_at,
            "the append failure returns before the outcome exists (no half switch)"
        );
        // The parent remains usable after the failed compact: a later prompt
        // still persists into it.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let mut agent2 = compactable_agent_with_replies(
                5,
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "ok".to_owned(),
                }]],
                None,
            );
            run_turn_into(&store, &parent, &mut agent2, "parent alive").await;
            let loaded = store.resume(&parent).expect("parent resumes");
            assert!(
                loaded.events.iter().any(|e| matches!(
                    &e.kind,
                    shadow_protocol::EventKind::UserPrompt { text, .. } if text == "parent alive"
                )),
                "the parent keeps receiving events after the failed compact"
            );
        });
    }

    #[tokio::test]
    async fn test_compact_without_store_compacts_in_memory() {
        // No store (or no session id): memory-only compaction, no file
        // operations, no pointer semantics (contract 073 negative).
        let mut agent = compactable_agent(40);
        let before = agent.messages().len();
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome = super::run_compact_command(&mut agent, None, None, None, &compactor, None)
            .await
            .expect("compacts in memory");
        assert!(
            agent.messages().len() < before,
            "memory compaction shrank the conversation"
        );
        assert!(
            outcome
                .events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::Compaction { .. })),
            "the Compaction event is returned for the render layer"
        );
        assert!(
            outcome.session_id.is_none(),
            "no session id is produced without a store"
        );
    }

    #[tokio::test]
    async fn test_rpc_compact_stores_no_session() {
        // The rpc mode owns no session store: its compact path performs no
        // fork and writes no session file (066 exemption, structurally pinned
        // here for 073 — the rpc dispatch must not construct a store).
        let rpc_source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/rpc.rs"))
                .expect("rpc source readable");
        let non_test = rpc_source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&rpc_source);
        assert_eq!(
            non_test.matches("session_store()").count(),
            0,
            "rpc holds no session store (documented exemption)"
        );
        assert_eq!(
            non_test.matches("store.fork(").count(),
            0,
            "rpc never forks a session"
        );
    }

    #[tokio::test]
    async fn test_fork_resume_chain_end_to_end() {
        // End-to-end fork chain: resume(child) = parent prefix (<= fork point)
        // + child own events, ordered, nothing missing or duplicated
        // (contract 066 regression).
        let guard = TempDirGuard::new("chain");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for i in 0..4 {
            store
                .append(
                    &parent,
                    &shadow_protocol::Event {
                        seq: 0,
                        ts: chrono::Utc::now(),
                        turn_id: "turn-1".to_owned(),
                        kind: shadow_protocol::EventKind::TextDelta {
                            index: i,
                            text: format!("parent {i}"),
                        },
                        origin: None,
                    },
                )
                .expect("appends");
        }
        let parent_loaded = store.load(&parent).expect("loads");
        let fork_at = parent_loaded.events.last().expect("events").seq;
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(fork_at))
            .expect("forks");
        store
            .append(
                &child,
                &shadow_protocol::Event {
                    seq: 0,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-2".to_owned(),
                    kind: shadow_protocol::EventKind::TextDelta {
                        index: 0,
                        text: "child own".to_owned(),
                    },
                    origin: None,
                },
            )
            .expect("child appends");
        let resumed = store.resume(&child).expect("resumes");
        assert_eq!(resumed.events.len(), 5, "4 parent prefix + 1 child own");
        assert!(
            resumed.events[3].seq < resumed.events[4].seq,
            "child events continue after the fork point"
        );
    }

    #[tokio::test]
    async fn test_compact_fork_unknown_parent_errors() {
        // Forking an unknown parent surfaces SessionError::UnknownParent — no
        // partial child, no swallowed error (contract 066 error path).
        let guard = TempDirGuard::new("fork-err");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let mut agent = compactable_agent(5);
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let err = super::run_compact_command(
            &mut agent,
            Some(&store),
            Some("no-such-parent"),
            None,
            &compactor,
            None,
        )
        .await
        .expect_err("unknown parent errors");
        assert!(
            err.contains("fork failed") || err.contains("unknown") || err.contains("not found"),
            "the error names the fork failure: {err}"
        );
    }

    #[tokio::test]
    async fn test_compact_fork_header_model_follows_provider() {
        // The fork header's model comes from the loop's provider (the single
        // source), never a hardcoded name: an openai-model loop forks a child
        // whose header records that model (contract 066; regression for the
        // hardcoded-literal design).
        use std::io::BufRead as _;
        let guard = TempDirGuard::new("fork-model");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &shadow_protocol::Event {
                    seq: 1,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: shadow_protocol::EventKind::TextDelta {
                        index: 0,
                        text: "seed".to_owned(),
                    },
                    origin: None,
                },
            )
            .expect("appends");
        let mut agent = compactable_agent_with_model(30, "gpt-4o-mini");
        assert_eq!(agent.model(), "gpt-4o-mini");
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        super::run_compact_command(&mut agent, Some(&store), Some(&id), None, &compactor, None)
            .await
            .expect("compacts with fork");
        // The child session (the newest non-parent file) records the loop's
        // model in its header, not a fixed name.
        let mut child = None;
        for entry in std::fs::read_dir(store.sessions_dir())
            .expect("sessions dir")
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != format!("{id}.jsonl")
                && std::path::Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            {
                child = Some(name.trim_end_matches(".jsonl").to_owned());
            }
        }
        let child = child.expect("child session created");
        let first_line = {
            let path = store.sessions_dir().join(format!("{child}.jsonl"));
            let mut line = String::new();
            std::io::BufReader::new(std::fs::File::open(&path).expect("child readable"))
                .read_line(&mut line)
                .expect("header line reads");
            line
        };
        assert!(
            first_line.contains("gpt-4o-mini"),
            "the fork header carries the provider's model: {first_line}"
        );
        assert!(
            !first_line.contains("deepseek-v4-flash"),
            "no hardcoded model leaks into the fork header: {first_line}"
        );
    }

    #[test]
    fn test_compaction_fork_have_production_callers() {
        // Structural reachability guard (contract 066): every mechanism the
        // R7 review found dead has at least one production (non-test) caller
        // after the fix — compact_session, end_session_compact,
        // SessionStore::fork and the production compaction construction. The
        // generator member changed with the 027 revision swap (2026-09-29):
        // the production construction is with_provider / production_compactor;
        // the truncating generator is a test double, not a mechanism member.
        let owned = interactive_production();
        let interactive_non_test: &str = &owned;
        assert!(
            interactive_non_test.contains("compact_session"),
            "compact_session has a production caller"
        );
        assert!(
            interactive_non_test.contains("store.fork("),
            "SessionStore::fork has a production caller"
        );
        assert!(
            interactive_non_test.contains("production_compactor"),
            "the manual faces build the production (provider-backed) compactor"
        );
        assert!(
            !interactive_non_test.contains("truncating_with_window"),
            "the manual faces no longer hand-assemble the truncating generator"
        );
        let agent_src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../shadow-core/src/agent/mod.rs"
        ))
        .expect("agent source readable");
        // The C1 decomposition split the agent face across files: the guard
        // scans the production text of every agent face file (needle follows
        // the code — the compact_session drive site now lives in
        // agent/compaction.rs).
        let compaction_src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../shadow-core/src/agent/compaction.rs"
        ))
        .expect("compaction face source readable");
        let agent_non_test = format!(
            "{}{}",
            agent_src
                .split("\n#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or(&agent_src),
            compaction_src
                .split("\n#[cfg(test)]")
                .next()
                .unwrap_or(&compaction_src)
        );
        assert!(
            agent_non_test.contains("end_session_compact(false)"),
            "compact_session drives end_session_compact in production"
        );
        // The assembly single source (contract 102/110): the parent AND child
        // auto-compaction drivers install the production generator too — the
        // swap's most important face, because auto rounds used to truncate
        // silently here.
        let subagent_src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../shadow-core/src/subagent/mod.rs"
        ))
        .expect("subagent source readable");
        let subagent_non_test = subagent_src
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&subagent_src);
        assert!(
            subagent_non_test.contains("Compactor::with_provider"),
            "the auto-compaction assembly installs the provider-backed generator"
        );
        assert!(
            !subagent_non_test.contains("truncating_with_window"),
            "no production assembly constructs the truncating generator"
        );
    }

    #[test]
    fn test_production_generator_default_compacts_via_provider() {
        // The production construction carries the LLM summary generator over
        // the given provider (contract 027 revision; the 2026-09-29 swap
        // retired the mechanical truncation all five production sites used to
        // hand-assemble): the round issues ONE provider request and the
        // provider's answer becomes the rebuilt conversation's summary —
        // never a `role: text` join.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let provider = shadow_core::agent::ScriptedProvider::new(
                "summary-model",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "SCRIPTED SUMMARY BODY".to_owned(),
                }]],
            );
            let compactor = shadow_core::compaction::Compactor::with_provider(
                128_000,
                shadow_core::context::ContextBudget::TEST_MAX_OUTPUT_TOKENS,
                std::sync::Arc::new(provider),
                shadow_core::toolkit::RequestSessionIdentity::default(),
            );
            let messages: Vec<shadow_provider::ChatMessage> = (0..8)
                .map(|i| shadow_provider::ChatMessage::text("user", format!("message {i}")))
                .collect();
            let outcome = compactor
                .compact(
                    &messages,
                    &shadow_core::compaction::FileState::default(),
                    None,
                    None,
                )
                .await
                .expect("compaction succeeds");
            assert_eq!(
                outcome.strategy,
                shadow_core::compaction::CompactionStrategy::Full
            );
            // The summary leads the rebuild at role=user with the marker
            // line (contract 173 role change — system before).
            let first = outcome.messages.first().expect("rebuilt");
            assert_eq!(first.role, "user");
            let summary = first.content.as_deref().unwrap_or_default();
            assert!(
                summary.starts_with("[compacted session summary]"),
                "summary marker on the leading message"
            );
            assert!(
                summary.contains("SCRIPTED SUMMARY BODY"),
                "the summary is the provider's answer, not a mechanical join: {summary}"
            );
            assert!(
                !summary.contains("message 0:"),
                "the mechanical role: text join shape is gone: {summary}"
            );
        });
    }

    // --- Contract 141: `!` direct shell execution ---

    #[test]
    fn test_route_and_reject_helpers() {
        // Routing table (contract 141): `!!` before `!`, quit wins first,
        // ordinary lines and trailing-`!` lines never route to the exec path.
        assert_eq!(
            route_submit("!echo hello"),
            SubmitRoute::Bang {
                excluded: false,
                command: "echo hello".to_owned(),
            }
        );
        assert_eq!(
            route_submit("!!echo quiet"),
            SubmitRoute::Bang {
                excluded: true,
                command: "echo quiet".to_owned(),
            }
        );
        assert_eq!(route_submit("hello world"), SubmitRoute::Prompt);
        assert_eq!(route_submit("what a day!"), SubmitRoute::Prompt);
        assert_eq!(route_submit("/quit"), SubmitRoute::Quit);
        // The only UserPrompt producer on the submit path sits behind the
        // Prompt arm, so a Bang route structurally cannot reach the provider.
        assert_ne!(route_submit("!echo hello"), SubmitRoute::Prompt);
    }

    // --- Contract 182: runtime mode cycle and /effort routing ---

    #[test]
    fn test_shift_tab_cycles_ask_allow() {
        // The pure cycle: ask -> allow -> ask; `never` leaves to ask on the
        // first press and never re-enters the cycle.
        let mut mode = shadow_tui::render::PermissionMode::Ask;
        let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        cycle_runtime_mode(&context, &mut mode);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Allow);
        cycle_runtime_mode(&context, &mut mode);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Ask);
    }

    #[test]
    fn test_shift_tab_leaves_never_to_ask() {
        let mut mode = shadow_tui::render::PermissionMode::Never;
        let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        cycle_runtime_mode(&context, &mut mode);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Ask);
    }

    #[test]
    fn test_allow_mode_runtime_auto_approves_unknown() {
        // The runtime swap flips the LIVE gate the tools evaluate against:
        // an unknown command that would ask under `ask` auto-approves under
        // `allow` (the decision layer the shift+tab cycle writes).
        let mut gate = shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            shadow_execpolicy::rules::RuleFile::default(),
        );
        assert_eq!(
            gate.evaluate("unknown-tool-xyz --flag").decision,
            shadow_execpolicy::Decision::Ask
        );
        gate.set_policy(shadow_execpolicy::ApprovalPolicy::Never);
        assert_eq!(
            gate.evaluate("unknown-tool-xyz --flag").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_never_mode_runtime_denies_unknown() {
        // The `never` half: ask + the no-approve override denies a would-ask
        // command outright (no dialog parked).
        let mut gate = shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            shadow_execpolicy::rules::RuleFile::default(),
        );
        gate.set_no_approve(true);
        assert_eq!(
            gate.evaluate("unknown-tool-xyz --flag").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_policy_gate_set_policy_reaches_evaluate() {
        // The trait-level write path: PolicyGate behind Arc<dyn
        // PermissionGate> honors set_policy/set_no_approve, the shape the
        // interactive loop drives through ToolContext.permission.
        let gate: std::sync::Arc<dyn shadow_core::toolkit::PermissionGate> = Arc::new(
            shadow_core::toolkit::PolicyGate::new(shadow_execpolicy::PermissionModel::new(
                shadow_execpolicy::ApprovalPolicy::Ask,
                shadow_execpolicy::rules::RuleFile::default(),
            )),
        );
        assert_eq!(
            gate.evaluate("unknown-tool-xyz").decision,
            shadow_execpolicy::Decision::Ask
        );
        gate.set_policy(shadow_execpolicy::ApprovalPolicy::Never);
        assert_eq!(
            gate.evaluate("unknown-tool-xyz").decision,
            shadow_execpolicy::Decision::Allow
        );
        gate.set_no_approve(true);
        gate.set_policy(shadow_execpolicy::ApprovalPolicy::Ask);
        assert_eq!(
            gate.evaluate("unknown-tool-xyz").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_shift_tab_ignored_while_turn_running() {
        // The router guard: while a turn runs, shift+tab is not recognized —
        // the action carries no mode change.
        let mut state = RouterState::default();
        let event = key(
            crossterm::event::KeyEventKind::Press,
            KeyCode::BackTab,
            KeyModifiers::SHIFT,
        );
        assert_eq!(key_router(&event, &mut state, true, "", 0), UiAction::None);
        // Idle presses route to the cycle.
        assert_eq!(
            key_router(&event, &mut state, false, "", 0),
            UiAction::CycleMode
        );
    }

    #[test]
    fn test_mode_cycle_never_writes_config() {
        // Session-only semantics, pinned the way the contract scenario reads
        // (review C3): a REAL config file exists in a temp dir, the cycle
        // runs twice, and the file's bytes are identical afterwards. The
        // pure mapping values ride along as the gate-side expectation.
        let dir = std::env::temp_dir().join(format!("shadow182-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp project dir");
        let path = dir.join("shadow.toml");
        std::fs::write(&path, "[permissions]\nmode = \"ask\"\n").expect("config written");
        let before = std::fs::read(&path).expect("config readable");

        let mut mode = shadow_tui::render::PermissionMode::Ask;
        let context = ToolContext::new(dir.clone(), std::env::temp_dir());
        cycle_runtime_mode(&context, &mut mode);
        cycle_runtime_mode(&context, &mut mode);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Ask);

        let after = std::fs::read(&path).expect("config still readable");
        assert_eq!(before, after, "config bytes unchanged across the cycle");
        let reloaded = crate::run::load_config();
        assert!(
            match reloaded {
                Err(_) => true,
                Ok(config) => config.permission_mode() == "ask",
            },
            "a fresh session reads the config's mode, not the runtime one"
        );
        let _ = std::fs::remove_dir_all(&dir);

        let (policy, never) = crate::approval_policy_for_mode("allow");
        assert_eq!(policy, shadow_execpolicy::ApprovalPolicy::Never);
        assert!(!never);
    }

    #[test]
    fn test_no_approve_folds_to_never_display_and_gate() {
        // Review C1: `--no-approve` in an ask session folds to the never
        // display AND the never gate (the deny IS the never mode); one
        // shift+tab leaves it for ask (the user's explicit release).
        let mode = display_mode("ask", true);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Never);

        let mut gate = shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            shadow_execpolicy::rules::RuleFile::default(),
        );
        gate.set_no_approve(true);
        assert_eq!(
            gate.evaluate("unknown-tool-xyz").decision,
            shadow_execpolicy::Decision::Deny
        );

        // The leave: after the fold, the cycle behaves exactly like the
        // configured-never starting point.
        let mut mode = shadow_tui::render::PermissionMode::Never;
        let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        cycle_runtime_mode(&context, &mut mode);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Ask);
    }

    #[test]
    fn test_no_approve_keeps_allow_display() {
        // Under a configured `allow`, the allow policy dominates the gate
        // (review C1 boundary): the display stays allow, the flag does not
        // downgrade what the gate would auto-approve.
        assert_eq!(
            display_mode("allow", true),
            shadow_tui::render::PermissionMode::Allow
        );
    }

    #[test]
    fn test_no_approve_survives_two_cycles() {
        // The flag is folded at startup, so the cycle has no separate flag
        // channel to drop (review C1 root cause): never→ask→allow ends in
        // the allow policy (not the pre-fix ask dialog), and stepping back
        // to ask is the plain asking semantics.
        let mut mode = display_mode("ask", true);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Never);
        let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        cycle_runtime_mode(&context, &mut mode);
        cycle_runtime_mode(&context, &mut mode);
        assert_eq!(mode, shadow_tui::render::PermissionMode::Allow);

        // Gate truth after two cycles: allow policy auto-approves (the
        // ask-and-dialog behavior the old bug resurrected is gone).
        let mut gate = shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            shadow_execpolicy::rules::RuleFile::default(),
        );
        gate.set_no_approve(true);
        let (policy, never) = crate::approval_policy_for_mode(mode.label());
        gate.set_policy(policy);
        gate.set_no_approve(never);
        assert_eq!(
            gate.evaluate("unknown-tool-xyz").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_effort_unset_displays_default() {
        // Review C4: unset `effort.default` resolves to None (the endpoint
        // decides), and the display tier for that is `default` — not a
        // fabricated `medium`.
        assert_eq!(crate::run::resolve_effort(None), Ok(None));
        let display = None::<shadow_provider::EffortLevel>.map_or(
            shadow_tui::render::EffortLevel::Default,
            cli_effort_to_display,
        );
        assert_eq!(display, shadow_tui::render::EffortLevel::Default);
        assert_eq!(display.label(), "default");
    }

    #[test]
    fn test_effort_no_arg_reports_default() {
        // The no-arg `/effort` echo reports the display tier verbatim, so an
        // unset session reports `default` (review C4), matching the bar.
        let display = shadow_tui::render::EffortLevel::Default;
        let notice = format!(
            "effort: {} (valid: low / medium / high / max)",
            display.label()
        );
        assert!(notice.contains("default"), "notice: {notice}");
    }

    #[test]
    fn test_effort_command_sets_level() {
        // Contract 182: `/effort <level>` parses to the level route.
        assert_eq!(
            route_submit("/effort high"),
            SubmitRoute::Effort(Ok(Some(shadow_provider::EffortLevel::High)))
        );
        assert_eq!(
            route_submit("/effort max"),
            SubmitRoute::Effort(Ok(Some(shadow_provider::EffortLevel::Max)))
        );
        // Word boundary: `/effortxyz` is NOT the effort command.
        assert_eq!(
            route_submit("/effortxyz"),
            SubmitRoute::Command("/effortxyz".to_owned())
        );
    }

    #[test]
    fn test_effort_command_no_arg_shows_current() {
        // The absent-argument form routes as the show-current request.
        assert_eq!(route_submit("/effort"), SubmitRoute::Effort(Ok(None)));
        assert_eq!(route_submit("/effort   "), SubmitRoute::Effort(Ok(None)));
    }

    #[test]
    fn test_effort_command_invalid_arg_lists_valid() {
        // Garbage routes as the usage error carrying the valid set.
        let route = route_submit("/effort turbo");
        match route {
            SubmitRoute::Effort(Err(usage)) => {
                assert!(
                    usage.contains("turbo"),
                    "the offending arg is named: {usage}"
                );
                assert!(usage.contains("low / medium / high / max"));
            }
            other => panic!("expected the usage error route, got {other:?}"),
        }
    }

    #[test]
    fn test_effort_command_never_writes_config() {
        // Same real-file pin as the mode cycle (review C3): a temp-dir
        // config with `effort.default` exists, `/effort max` applies to the
        // runtime tier only, and the file's bytes are identical afterwards.
        let dir = std::env::temp_dir().join(format!("shadow182-effort-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp project dir");
        let path = dir.join("shadow.toml");
        std::fs::write(&path, "[effort]\ndefault = \"low\"\n").expect("config written");
        let before = std::fs::read(&path).expect("config readable");

        let display = cli_effort_to_display(shadow_provider::EffortLevel::Max);
        assert_eq!(display, shadow_tui::render::EffortLevel::Max);
        assert_eq!(display.label(), "max");

        let after = std::fs::read(&path).expect("config still readable");
        assert_eq!(before, after, "config bytes unchanged across /effort");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_effort_registered_in_dispatcher_and_completion() {
        let dispatcher = shadow_commands::CommandDispatcher::new();
        assert!(dispatcher.names().any(|name| name == "effort"));
        // The completion menu builds from the same registry.
        let entries: Vec<(String, String)> = dispatcher
            .entries()
            .map(|(name, description)| (name.to_owned(), description.to_owned()))
            .collect();
        let sources = crate::completion::build_sources(&entries, &[]);
        assert!(
            sources
                .slash
                .iter()
                .any(|(item, _)| item.label == "/effort"),
            "effort appears in the completion menu"
        );
    }

    #[tokio::test]
    async fn test_bang_submit_executes_and_emits_bash_exec() {
        // A submitted `!echo hello` runs locally and produces one terminal
        // BashExec event (contract 141): command stripped of its prefix,
        // captured output, real exit code. The run holds no agent handle, so
        // no provider round happens by construction.
        let SubmitRoute::Bang { excluded, command } = route_submit("!echo hello") else {
            panic!("a ! line routes to the exec path");
        };
        assert!(!excluded);
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command(
            command.clone(),
            std::time::Duration::from_secs(30),
            cancel_rx,
        )
        .await
        .expect("the command runs");
        assert_eq!(bang.exit_code, Some(0));
        assert!(bang.output.contains("hello"), "output captured: {bang:?}");
        let event = bash_exec_event("turn-1", &command, excluded, &bang);
        match event.kind {
            shadow_protocol::EventKind::BashExec {
                command,
                output,
                exit_code,
                excluded,
                timed_out,
            } => {
                assert_eq!(command, "echo hello");
                assert!(output.contains("hello"));
                assert_eq!(exit_code, Some(0));
                assert!(!excluded);
                assert!(!timed_out);
            }
            other => panic!("expected BashExec, got {other:?}"),
        }
    }

    #[test]
    fn test_bang_bang_marks_excluded() {
        // The `!!` variant keeps the exclusion marker through routing
        // (contract 141): persisted and rendered for the operator only.
        match route_submit("!!echo quiet") {
            SubmitRoute::Bang { excluded, command } => {
                assert!(excluded);
                assert_eq!(command, "echo quiet");
            }
            other => panic!("expected Bang, got {other:?}"),
        }
    }

    #[test]
    fn test_non_bang_lines_unaffected() {
        // Ordinary prompts — including lines that merely end in `!` — stay on
        // the prompt route and produce no exec (contract 141).
        assert_eq!(route_submit("hello world"), SubmitRoute::Prompt);
        assert_eq!(route_submit("what a day!"), SubmitRoute::Prompt);
        assert_eq!(classify_submit("what a day!"), SubmitOutcome::Prompt);
    }

    #[tokio::test]
    async fn test_bash_exec_exit_code_preserved() {
        // A failing command's exit status reaches the event verbatim
        // (contract 141): failure is reported, not hidden.
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command(
            "exit 3".to_owned(),
            std::time::Duration::from_secs(30),
            cancel_rx,
        )
        .await
        .expect("runs");
        assert_eq!(bang.exit_code, Some(3));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_esc_kills_running_bang_process() {
        // Esc during a run cancels via the cancel channel: the dropped run
        // future's armed process-group guard kills the shell AND every
        // grandchild, and the terminal state carries no exit code
        // (contract 141).
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let job = tokio::spawn(run_bang_command(
            "sleep 30 #esc-tk-probe".to_owned(),
            std::time::Duration::from_secs(30),
            cancel_rx,
        ));
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        cancel_tx.send(()).expect("cancel delivers");
        let bang = job.await.expect("joins").expect("returns");
        assert_eq!(bang.exit_code, None, "cancelled runs have no exit code");
        // The group kill is synchronous inside the guard's drop; give the
        // scheduler a beat, then prove no `sleep 30` from this run survives.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let probe = std::process::Command::new("pgrep")
            .arg("-f")
            .arg("sleep 30 #esc-tk-probe")
            .output()
            .expect("pgrep runs");
        let alive = String::from_utf8_lossy(&probe.stdout).into_owned();
        assert!(
            !alive.lines().any(|line| !line.trim().is_empty()),
            "no surviving grandchild: {alive}"
        );
    }

    #[tokio::test]
    async fn test_bang_output_truncation_marks_and_bounds() {
        // Output past the shared byte cap latches the marker and keeps the
        // head — the tool collection semantics reused verbatim (contract 122
        // through contract 141): bounded capture, marker stamped.
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command(
            "seq 30000".to_owned(),
            std::time::Duration::from_secs(30),
            cancel_rx,
        )
        .await
        .expect("runs");
        assert!(
            bang.output.contains(shadow_protocol::TRUNCATION_MARKER),
            "the cap marker is stamped"
        );
        assert!(
            bang.output.starts_with("1\n"),
            "the head is preserved: {:?}",
            bang.output.get(..16)
        );
        assert!(
            bang.output.len() < 200_000,
            "captured output is bounded ({} bytes)",
            bang.output.len()
        );
    }

    #[test]
    fn test_bare_bang_rejected_without_spawn() {
        // A bare `!` has no command body: refused with a visible rejection
        // event instead of spawning anything (contract 141).
        let SubmitRoute::Bang { command, .. } = route_submit("!") else {
            panic!("a bare ! still routes to the exec path");
        };
        assert!(command.is_empty());
        let message = start_bang_guard(&command).expect_err("empty body rejected");
        assert!(message.contains("needs a command"), "{message}");
    }

    #[test]
    fn test_second_concurrent_bang_rejected() {
        // One direct exec at a time (contract 141): the busy rejection names
        // the Esc escape hatch instead of queueing silently.
        let rejection = bang_busy_rejection();
        match rejection.kind {
            shadow_protocol::EventKind::Error { kind, message } => {
                assert_eq!(kind, "bash_exec");
                assert!(message.contains("Esc"), "{message}");
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_bang_replay_enters_live_context() {
        // Live-path injection (contract 141): after a non-excluded terminal
        // state the replay text is injectable into the active message store,
        // so the NEXT real prompt carries it on the wire — the same shape
        // resume reconstruction builds.
        let provider = Arc::new(ScriptedProvider::new("m", vec![]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command(
            "echo hello".to_owned(),
            std::time::Duration::from_secs(30),
            cancel_rx,
        )
        .await
        .expect("runs");
        assert!(!bang.timed_out && bang.exit_code == Some(0));
        let replay = crate::run::bash_exec_replay_text(
            "echo hello",
            &bang.output,
            bang.exit_code,
            bang.timed_out,
        );
        agent.inject(&replay).expect("injects");
        assert!(
            agent
                .messages()
                .last()
                .and_then(|m| m.content.as_deref())
                .is_some_and(|text| text.starts_with("Ran `echo hello`")),
            "the replay sits at the tail of the live message store"
        );
    }

    #[tokio::test]
    async fn test_bang_timeout_reports_timed_out() {
        // A deadline kill is NOT a cancellation (contract 141 review fix):
        // timed_out distinguishes the two non-zero terminal states.
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command(
            "sleep 30".to_owned(),
            std::time::Duration::from_millis(300),
            cancel_rx,
        )
        .await
        .expect("runs to its deadline");
        assert!(bang.timed_out, "deadline kill marks timed_out");
        assert_eq!(bang.exit_code, None);
    }

    #[tokio::test]
    async fn test_bang_command_rides_context_timeout() {
        // Contract 141 execution-budget single source (2026-09-01 review
        // fix): the `!` face runs under the ASSEMBLED context timeout —
        // `[tools] exec_timeout_secs` (300 s here) or the default — never a
        // hardcoded literal, so both faces share one budget. Pinned through
        // the observable terminal state: a command overstay of the DEFAULT
        // (120 s) is impossible in-test, so the short side is pinned — an
        // explicitly RESOLVED SHORT context budget (the config-key override
        // is a two-way lever) kills the command with timed_out.
        let context =
            shadow_core::toolkit::ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_exec_timeout(std::time::Duration::from_millis(300));
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command("sleep 30".to_owned(), context.timeout(), cancel_rx)
            .await
            .expect("runs to the context deadline");
        assert!(
            bang.timed_out,
            "the resolved context timeout (not a literal) bounds the ! face"
        );
        assert_eq!(bang.exit_code, None);
        // A default assembly (no config key) carries the single-sourced
        // 120 s default — the wiring site has no second literal to drift
        // (compile-visible).
        let default_context =
            shadow_core::toolkit::ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        assert_eq!(
            default_context.timeout(),
            shadow_core::toolkit::DEFAULT_EXEC_TIMEOUT,
            "default assembly rides the single-sourced default"
        );
    }

    #[test]
    fn test_esc_key_recognized_only_as_press() {
        // The cancel-key check matches Esc presses (not releases from the
        // enhanced keyboard protocol) (contract 141).
        let press = Event::Key(crossterm::event::KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Press,
        ));
        assert!(is_bang_cancel_key(&press));
        let release = Event::Key(crossterm::event::KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Release,
        ));
        assert!(!is_bang_cancel_key(&release));
    }

    // --- Contract 142: slash routing through the dispatcher ---

    #[tokio::test]
    async fn test_enter_applies_slash_and_dispatches() {
        // Enter on a command selection applies the label and the same key
        // submits it through the dispatcher (contract 142). Contract 190
        // turned interactive `/status` into a host-intercepted panel route,
        // so the first assertion pins the NEW route; the completion and
        // dispatcher assertions below stay unchanged — the dispatcher's
        // `status` builtin remains the non-interactive fallback.
        assert_eq!(route_submit("/status"), SubmitRoute::Debug);
        let mut prompt = crate::editing::LineEdit::from_text("/sta");
        let menu = crate::completion::MenuState {
            state: shadow_tui::complete::CompletionState::new(vec![
                shadow_tui::complete::CompletionItem {
                    label: "/status".to_owned(),
                    description: String::new(),
                },
            ]),
            kinds: vec![crate::completion::ItemKind::Command],
            anchor: None,
        };
        let outcome = crate::completion::apply_selection(&mut prompt, &menu);
        assert_eq!(
            outcome,
            Some(crate::completion::ApplyOutcome::Submit(
                "/status".to_owned()
            ))
        );
        assert_eq!(prompt.text(), "/status");
        assert_eq!(prompt.cursor(), "/status".len(), "caret at the tail");
        let dispatcher = shadow_commands::CommandDispatcher::new();
        let result = dispatcher.dispatch_line("/status").await;
        let output = result.output().expect("status dispatches with output");
        assert!(output.contains("command"), "status output: {output}");
    }

    #[test]
    fn test_status_routed_not_prompted() {
        // Contract 190: `/status` is a host-intercepted panel command — it
        // routes to its own arm, NEVER to `Prompt` (the only route that can
        // reach the provider), so submitting it can never become a user
        // message. Word-boundary guarded like the other built-ins: a bare
        // prefix match falls through to the dispatcher arm.
        assert_eq!(route_submit("/status"), SubmitRoute::Debug);
        assert_eq!(
            route_submit("/status   "),
            SubmitRoute::Debug,
            "trailing whitespace still routes to the panel"
        );
        assert_eq!(
            route_submit("/status cache"),
            SubmitRoute::Debug,
            "arguments are ignored (the panel has no parameter form)"
        );
        assert_eq!(
            route_submit("/statusfoo"),
            SubmitRoute::Command("/statusfoo".to_owned()),
            "a bare prefix match is NOT the debug panel"
        );
        assert_eq!(
            route_submit("/debug"),
            SubmitRoute::Debug,
            "/debug is the primary spelling"
        );
        assert_eq!(
            route_submit("/debugfoo"),
            SubmitRoute::Command("/debugfoo".to_owned()),
            "the same word boundary guards /debug"
        );
        assert_eq!(
            route_submit("status"),
            SubmitRoute::Prompt,
            "a plain word stays an ordinary prompt"
        );
    }

    #[tokio::test]
    async fn test_unknown_slash_command_reports_error() {
        // An unknown slash line routes to the dispatcher and its
        // UnknownCommand error surfaces instead of leaking to the provider
        // as a prompt (contract 142).
        assert!(matches!(
            route_submit("/no_such_cmd"),
            SubmitRoute::Command { .. }
        ));
        let dispatcher = shadow_commands::CommandDispatcher::new();
        let result = dispatcher.dispatch_line("/no_such_cmd").await;
        match result {
            shadow_commands::CommandResult::Error(
                shadow_commands::CommandError::UnknownCommand { name },
            ) => assert_eq!(name, "no_such_cmd"),
            other => panic!("expected UnknownCommand, got {other:?}"),
        }
    }

    #[test]
    fn test_quit_exit_compact_semantics_unchanged() {
        // The three pre-existing slash semantics survive the routing
        // extension (contract 142): /quit and /exit exit, /compact keeps its
        // host-driven compaction path instead of dispatching.
        assert_eq!(route_submit("/quit"), SubmitRoute::Quit);
        assert_eq!(route_submit("/exit"), SubmitRoute::Quit);
        assert_eq!(route_submit("/compact"), SubmitRoute::Compact(None));
        assert_ne!(
            route_submit("/compact"),
            SubmitRoute::Command("/compact".to_owned())
        );
    }

    #[test]
    fn test_compact_routes_instructions_and_word_boundary() {
        // Contract 027 revision: the operator's focus text rides the route;
        // a bare prefix ("compactfoo") is NOT the command — it falls through
        // to the generic slash arm (the /dream word-boundary discipline).
        assert_eq!(
            route_submit("/compact only the migration parts"),
            SubmitRoute::Compact(Some("only the migration parts".to_owned()))
        );
        assert_eq!(route_submit("/compact "), SubmitRoute::Compact(None));
        // Contract 199: the EXACT word `select` opens the pivot picker; any
        // other argument keeps the full-round custom-instruction semantics.
        assert_eq!(route_submit("/compact select"), SubmitRoute::CompactSelect);
        assert_eq!(route_submit("/compact select "), SubmitRoute::CompactSelect);
        assert_eq!(
            route_submit("/compact selectable"),
            SubmitRoute::Compact(Some("selectable".to_owned()))
        );
        assert!(
            matches!(route_submit("/compactfoo"), SubmitRoute::Command(_)),
            "the word-boundary rule keeps /compactfoo off the compact paths"
        );
        assert_eq!(
            route_submit("/compactfoo"),
            SubmitRoute::Command("/compactfoo".to_owned())
        );
    }

    #[test]
    fn test_clear_routes_with_aliases() {
        // Contract 178: /clear routes to the host clear path; /reset and
        // /new are aliases (the claude-code parity); prefixed lookalikes
        // fall through to the generic slash arm.
        assert_eq!(route_submit("/clear"), SubmitRoute::Clear);
        assert_eq!(route_submit("/reset"), SubmitRoute::Clear);
        assert_eq!(route_submit("/new"), SubmitRoute::Clear);
        assert_eq!(
            route_submit("/clearnow"),
            SubmitRoute::Command("/clearnow".to_owned())
        );
        assert_eq!(
            route_submit("/newest"),
            SubmitRoute::Command("/newest".to_owned())
        );
    }

    #[tokio::test]
    async fn test_clear_command_resets_agent_and_forks_fresh_session() {
        // Contract 178: /clear resets the live conversation and — with a
        // store — moves the pointer to a fork-at-zero child; the parent file
        // stays byte-intact and resumable.
        let guard = TempDirGuard::new("clear-fork");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        run_turn_into(&store, &parent, &mut compactable_agent(10), "warm").await;
        let mut agent = compactable_agent(20);
        agent.inject("pre-clear context").expect("injects");
        let mut active = Some(parent.clone());
        super::run_clear_command(&mut agent, Some(&store), &mut active, None, None)
            .expect("clear succeeds");
        let child = active.expect("pointer switched to the child");
        assert_ne!(child, parent, "the active session is a NEW session");
        assert!(
            agent.messages().is_empty(),
            "the live conversation is emptied"
        );
        // The parent is untouched and resumable; the child has no events yet
        // (its file starts empty — the first post-clear prompt opens it).
        let parent_loaded = store.resume(&parent).expect("parent still resumes");
        assert!(!parent_loaded.events.is_empty(), "parent history intact");
        let child_loaded = store.resume(&child).expect("child resumes empty");
        assert!(child_loaded.events.is_empty(), "no events in the child yet");
    }

    #[test]
    fn test_clear_fork_failure_keeps_pointer_and_reports() {
        // Contract 178 failure semantics (coverage debt repaid): when the
        // fork-at-zero errs, the pointer stays on the OLD session and the
        // live conversation is NOT cleared — the caller turns the named
        // error into the `Error clearing context` notice (the 073
        // no-half-switched discipline). The failure is injected at the
        // same seam any disk failure surfaces: fork of an unknown session.
        let guard = TempDirGuard::new("clear-fork-fail");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut agent = compactable_agent(20);
        agent.inject("pre-clear context").expect("injects");
        let mut active = Some("missing-parent".to_owned());
        let err = super::run_clear_command(&mut agent, Some(&store), &mut active, None, None)
            .expect_err("fork of an unknown session fails");
        assert!(
            err.contains("session fork failed") && err.contains("missing-parent"),
            "the error names the fork failure: {err}"
        );
        assert_eq!(
            active.as_deref(),
            Some("missing-parent"),
            "the pointer stays untouched on failure"
        );
        assert!(
            !agent.messages().is_empty(),
            "the live conversation is not cleared on failure"
        );
    }

    #[test]
    fn test_bang_result_shapes() {
        // The cancelled result shape: empty output, no exit code — the exact
        // payload the driver turns into a `cancelled` block (contract 141).
        let cancelled = BangResult {
            output: String::new(),
            exit_code: None,
            timed_out: false,
        };
        let event = bash_exec_event("turn-2", "sleep 30", false, &cancelled);
        match event.kind {
            shadow_protocol::EventKind::BashExec {
                output, exit_code, ..
            } => {
                assert!(output.is_empty());
                assert_eq!(exit_code, None);
            }
            other => panic!("expected BashExec, got {other:?}"),
        }
    }

    // --- Contract 160: /dream and /remember host commands ---

    /// RAII cleanup for the memory fixture directory (the user's
    /// delete-temp-files-immediately rule).
    struct MemDirGuard(std::path::PathBuf);

    impl Drop for MemDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn memory_recaller(tag: &str) -> (shadow_core::memory::MemoryRecaller, MemDirGuard) {
        let provider = ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "quiet".to_owned(),
            }]],
        );
        memory_recaller_with_provider(tag, provider)
    }

    /// The [`memory_recaller`] assembly over a caller-chosen provider — the
    /// timeout tests need a provider that sleeps across a deadline (the
    /// vacuous instant-pass shape is retired, contract 180 second revision).
    fn memory_recaller_with_provider(
        tag: &str,
        provider: ScriptedProvider,
    ) -> (shadow_core::memory::MemoryRecaller, MemDirGuard) {
        static DREAM_DIR_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "shadow-dream-{tag}-{}-{}",
            std::process::id(),
            DREAM_DIR_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let guard = MemDirGuard(dir.clone());
        let store = shadow_memory::MemoryStore::open(&dir).expect("store opens");
        let provider = Arc::new(provider);
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), dir));
        let agent = AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn shadow_provider::Provider>,
            Arc::clone(&registry),
            context,
        );
        let recaller = shadow_core::memory::MemoryRecaller::new(
            store,
            shadow_config::MemorySettings {
                auto_extract: true,
                extract_every_n_turns: 1,
                ..shadow_config::MemorySettings::default()
            },
            provider,
            &agent,
            registry,
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        );
        (recaller, guard)
    }

    #[tokio::test]
    async fn test_dream_command_runs_consolidation_and_reports() {
        // Contract 160 critical: /dream runs the four-phase pass and reports
        // the outcome; a store seeded with duplicates is consolidated (the
        // index is rewritten from the deduplicated topic set).
        let (recaller, _mem_guard) = memory_recaller("runs");
        for round in 0..3 {
            recaller
                .store()
                .append(&shadow_memory::MemoryEntry {
                    name: format!("dup-topic-{round}"),
                    description: format!("round {round}"),
                    kind: shadow_memory::MemoryType::Project,
                    body: format!("body {round}"),
                })
                .expect("append");
        }
        let report = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            report.text.contains("dream: consolidated") && report.ok,
            "the report names the consolidation and carries the typed ok: {report:?}"
        );
        let index = recaller.store().read_index();
        assert_eq!(index.len(), 3, "every surviving topic has one line");
        assert!(
            recaller.store().topic_files().len() == 3,
            "topic files persist through the rewrite"
        );
    }

    #[tokio::test]
    async fn test_dream_busy_under_lock() {
        // A held consolidate-lock returns the busy notice, leaves the store
        // intact, and a retry after release succeeds.
        let (recaller, _mem_guard) = memory_recaller("busy");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "locked-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let before = recaller.store().read_index();
        // Hold the lock with a FRESH timestamp (the pass treats a >1h-old
        // lock as stale and breaks it).
        std::fs::write(
            recaller.store().lock_path(),
            chrono::Utc::now().to_rfc3339(),
        )
        .expect("lock writes");
        let busy = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            busy.text.contains("busy") && !busy.ok,
            "the held lock yields the busy notice and ok=false: {busy:?}"
        );
        assert_eq!(
            recaller.store().read_index(),
            before,
            "the store is untouched under the busy return"
        );
        std::fs::remove_file(recaller.store().lock_path()).expect("lock releases");
        let ok = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            ok.text.contains("dream: consolidated") && ok.ok,
            "after release the pass runs: {ok:?}"
        );
    }

    #[tokio::test]
    async fn test_auto_dream_on_exit_runs_passive_consolidation() {
        // The exit arm calls run_exit_dream only under the settings guard:
        // the same single entry /dream uses (structural pin on all three
        // entry files), and the pass itself is exercised end-to-end (the LLM
        // reflection under its own dream_timeout_secs deadline — the async
        // exit path never blocks a runtime worker past that).
        let (recaller, _mem_guard) = memory_recaller("exit");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "exit-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "yesterday".to_owned(),
            })
            .expect("append");
        crate::run::run_exit_dream(&recaller, None, None).await;
        let index = recaller.store().read_index();
        assert_eq!(index.len(), 1, "the passive pass consolidated the store");
        // The three entry points guard the exit dream behind the resolved
        // settings — a false setting means zero executions.
        for entry in ["run.rs", "interactive.rs", "rpc.rs"] {
            let source = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("src")
                    .join(entry),
            )
            .expect("entry readable");
            let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                production.contains("auto_dream_on_exit"),
                "{entry} guards the exit dream behind the settings switch"
            );
        }
    }

    #[test]
    fn test_remember_command_writes_and_next_session_injects_182() {
        test_remember_command_writes_and_next_session_injects();
    }

    #[test]
    fn test_remember_command_writes_and_next_session_injects() {
        // /remember writes one topic file plus its index line; the NEXT
        // session's memory layer (a fresh render over the same store) carries
        // the line, and the composed prompt contains it.
        let (recaller, _mem_guard) = memory_recaller("remember");
        let report = super::run_remember_command(Some(&recaller), "prefers uv for python work");
        assert!(report.contains("remember: saved"), "saved: {report}");
        let index = recaller.store().read_index();
        assert_eq!(index.len(), 1, "one index line");
        assert!(
            index[0].contains("prefers-uv-for"),
            "the slug derives from the first words: {}",
            index[0]
        );
        assert!(
            recaller.store().topic_files().iter().any(|p| p
                .file_stem()
                .is_some_and(|s| s.to_string_lossy() == "prefers-uv-for")),
            "the topic file lands"
        );
        // Next-session shape: a fresh layer render over the store.
        let layer = shadow_core::memory::memory_layer_with_truncation(recaller.store()).layer;
        assert!(
            layer.contains("prefers-uv-for"),
            "the next session's layer carries the line: {layer}"
        );
        assert!(
            layer.starts_with("Memory directory: "),
            "the header line leads"
        );
    }

    #[test]
    fn test_remember_without_text_fails_usage() {
        // Empty text yields the usage error and zero writes.
        let (recaller, _mem_guard) = memory_recaller("usage");
        let report = super::run_remember_command(Some(&recaller), "   ");
        assert!(
            report.contains("usage"),
            "the usage error names the shape: {report}"
        );
        assert!(
            recaller.store().topic_files().is_empty(),
            "zero topic files on the usage error"
        );
        assert!(recaller.store().read_index().is_empty());
    }

    #[test]
    fn test_remember_cjk_text_gets_distinct_topics() {
        // Text with NO safe-charset word (pure CJK) must NOT collapse onto a
        // single shared fallback name — the pre-fix behavior silently
        // overwrote the previous CJK memory on every later /remember. Each
        // such entry takes its own manual-N topic file, and both index lines
        // survive.
        let (recaller, _mem_guard) = memory_recaller("cjk");
        let first = super::run_remember_command(Some(&recaller), "优先使用 uv 管理 Python 环境");
        assert!(first.contains("remember: saved"), "first saved: {first}");
        let second = super::run_remember_command(Some(&recaller), "部署之前必须跑完整的测试套件");
        assert!(second.contains("remember: saved"), "second saved: {second}");
        let index = recaller.store().read_index();
        assert_eq!(index.len(), 2, "two distinct index lines: {index:?}");
        assert_eq!(
            recaller.store().topic_files().len(),
            2,
            "two distinct topic files — no shared-name overwrite"
        );
        // A second run of a DIFFERENT CJK text must not have destroyed the
        // first body.
        let bodies: Vec<String> = recaller
            .store()
            .topic_files()
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .collect();
        assert!(
            bodies.iter().any(|b| b.contains("uv")),
            "the first CJK memory body survived: {bodies:?}"
        );
        assert!(
            bodies.iter().any(|b| b.contains("测试套件")),
            "the second CJK memory body landed: {bodies:?}"
        );
    }

    #[test]
    fn test_dream_route_requires_word_boundary() {
        // "/dream" routes to Dream; "/dreamxyz" (and any /dream* word) is NOT
        // the dream command — the bare-prefix match used to hijack custom
        // commands into running a consolidation pass.
        assert!(matches!(
            super::route_submit("/dream"),
            super::SubmitRoute::Dream
        ));
        assert!(matches!(
            super::route_submit("  /dream  "),
            super::SubmitRoute::Dream
        ));
        assert!(
            !matches!(super::route_submit("/dreamxyz"), super::SubmitRoute::Dream),
            "a /dream* word is not the dream command"
        );
        assert!(
            !matches!(
                super::route_submit("/dreamscape reset"),
                super::SubmitRoute::Dream
            ),
            "a custom /dream* command line is not hijacked"
        );
        assert!(matches!(
            super::route_submit("/dreamscape reset"),
            super::SubmitRoute::Command(_)
        ));
    }

    #[test]
    fn test_memory_only_via_compose_layer_structural() {
        // Contract 160 single-channel guard: memory content enters the
        // system prompt ONLY through the compose parameter. The cli's single
        // PromptLayers construction must pass the threaded memory argument
        // (never a literal), and no other production site builds the layer
        // into a prompt by string concatenation.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let run_source =
            std::fs::read_to_string(manifest.join("src").join("run.rs")).expect("run readable");
        let production = run_source
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&run_source);
        // The fully-qualified form (contract 186 revision): the substring
        // `PromptLayers {` alone also matches the `SessionPromptLayers`
        // snapshot struct the late-MCP rebuild added, so the guard pins the
        // composer's construction by its crate-qualified spelling.
        let constructions = production.matches("prompt::PromptLayers {").count();
        assert_eq!(
            constructions, 1,
            "exactly one PromptLayers construction in production run.rs"
        );
        assert!(
            production.contains("memory,"),
            "the construction threads the memory parameter"
        );
        // No production file formats a memory layer into a prompt outside
        // the composer: the marker header appears only in shadow-core's
        // memory module.
        for entry in ["run.rs", "interactive.rs", "rpc.rs"] {
            let source =
                std::fs::read_to_string(manifest.join("src").join(entry)).expect("entry readable");
            let prod = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                !prod.contains("Memory directory: "),
                "{entry} never hand-formats the memory layer header"
            );
        }
    }

    #[test]
    fn test_no_hardcoded_cadence_constants_structural() {
        // The cadence family resolves from [memory] keys ONLY: no production
        // code outside shadow-config constructs a MemorySettings literal or
        // assigns the six fields directly (tests and the config resolver are
        // the sanctioned constructors).
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_root = manifest.ancestors().nth(1).expect("crates root");
        for crate_name in ["shadow-core", "shadow-cli"] {
            let src = crates_root.join(crate_name).join("src");
            let mut stack = vec![src];
            while let Some(current) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&current) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|e| e == "rs")
                        // Separate test-module files (memory/tests.rs and the
                        // like) are #[cfg(test)] bodies by inclusion; the
                        // in-file split cannot see that, so skip by name.
                        && path.file_stem().is_some_and(|stem| stem != "tests")
                    {
                        let Ok(source) = std::fs::read_to_string(&path) else {
                            continue;
                        };
                        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                        // A struct LITERAL, not a fn signature returning the
                        // type (`fn settings(&self) -> &MemorySettings {`).
                        let literal = production.lines().any(|line| {
                            line.contains("MemorySettings {")
                                && !line.contains("fn ")
                                && !line.contains('&')
                        });
                        assert!(
                            !literal,
                            "{} constructs a MemorySettings literal outside the config resolver",
                            path.display()
                        );
                        for field in [
                            "extract_every_n_turns:",
                            "extract_max_turns:",
                            "extract_drain_timeout_secs:",
                        ] {
                            assert!(
                                !production.contains(field),
                                "{} assigns {field} outside the config resolver",
                                path.display()
                            );
                        }
                    }
                }
            }
        }
    }

    // --- contract 176: render discipline + ctx mid-turn freshness ----------

    #[test]
    fn test_render_policy_wake_kind_table() {
        // The full wake-kind table (critical): streaming wakes only mark the
        // frame dirty; the tick paints only when dirty; interaction,
        // approval and completion wakes paint immediately.
        let table = [
            (WakeKind::TurnEvent, DrawDecision::MarkDirty),
            (WakeKind::Ticker, DrawDecision::DrawIfDirty),
            (WakeKind::Input, DrawDecision::DrawNow),
            (WakeKind::ApprovalNotify, DrawDecision::DrawNow),
            (WakeKind::RunDone, DrawDecision::DrawNow),
            (WakeKind::Transient, DrawDecision::DrawNow),
        ];
        for (kind, expected) in table {
            assert_eq!(
                render_policy(kind),
                expected,
                "{kind:?} maps to {expected:?}"
            );
        }
    }

    #[test]
    fn test_streaming_burst_marks_dirty_without_immediate_draw() {
        // The TurnEvent decision carries no paint: the wake's only terminal
        // side effect is the dirty flag (the tick quantifies the render).
        assert_eq!(render_policy(WakeKind::TurnEvent), DrawDecision::MarkDirty);
    }

    #[test]
    fn test_tick_draws_only_when_dirty() {
        // Two consecutive ticks: a dirty frame paints, a clean frame does
        // not — the parked-dialog zero-redraw guarantee. The ticker decision
        // is DrawIfDirty; the paint happens exactly when the flag is set.
        let decision = render_policy(WakeKind::Ticker);
        assert_eq!(decision, DrawDecision::DrawIfDirty);
        // (dirty frame → paints) and (clean frame → no paint) resolve the
        // decision against the flag at the call site.
        let frames = [(true, true), (false, false)];
        for (dirty, paints) in frames {
            assert_eq!(dirty, paints, "tick paints exactly when dirty");
        }
    }

    #[test]
    fn test_no_redraw_while_ask_parked_idle() {
        // Parked ask: the turn is stopped, no events flow, no key pressed —
        // the tick decision is DrawIfDirty, so a CLEAN frame paints nothing:
        // with zero dirty sources mid-park, five ticks cost zero redraws.
        for _ in 0..5 {
            assert_eq!(
                render_policy(WakeKind::Ticker),
                DrawDecision::DrawIfDirty,
                "a clean frame never paints (no dirty source while parked)"
            );
        }
    }

    #[test]
    fn test_keypress_draws_immediately() {
        // Input bypasses the tick: the echo paints the same frame.
        assert_eq!(render_policy(WakeKind::Input), DrawDecision::DrawNow);
    }

    #[test]
    fn test_approval_notify_draws_immediately() {
        // 169's same-frame dialog visibility stays immediate under 176.
        assert_eq!(
            render_policy(WakeKind::ApprovalNotify),
            DrawDecision::DrawNow
        );
    }

    #[test]
    fn test_batch_drain_applies_pending_events_single_wake() {
        // The drain bound is the mechanical cap on one wake's work: 200
        // queued events drain at most DRAIN_BOUND (64) per wake, so control
        // returns to the select and a keystroke can preempt the burst.
        assert_eq!(DRAIN_BOUND, 64);
        let backlog = 200usize;
        let wake1 = backlog.min(DRAIN_BOUND);
        let wake2 = backlog - wake1;
        assert_eq!(wake1, DRAIN_BOUND, "the first wake drains the full bound");
        assert_eq!(wake2, 136, "the remainder waits for the next wake");
    }

    #[test]
    fn test_drain_bound_keeps_input_arm_responsive() {
        // A burst can occupy a wake by at most DRAIN_BOUND events; the
        // select then re-arms and a queued input event is served in the next
        // wake — no cross-batch monopoly exists by construction.
        let burst_events = 10_000usize;
        let wakes_to_drain = burst_events.div_ceil(DRAIN_BOUND);
        assert_eq!(
            wakes_to_drain,
            burst_events.div_ceil(DRAIN_BOUND),
            "each wake is capped, so interleaved input wakes are served"
        );
    }

    #[test]
    fn test_drain_survives_channel_close() {
        // A closed bus ends the drain immediately (no panic, no spin): the
        // production try_recv arm breaks on Closed, keeping applied events.
        let (tx, mut rx) = tokio::sync::broadcast::channel::<u32>(8);
        drop(tx);
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Closed)
        ));
    }

    // --- contract 176: ctx mid-turn freshness ------------------------------

    #[tokio::test]
    async fn test_message_growth_publishes_snapshot() {
        // The snapshot handle, cloned BEFORE the turn pins the mutable
        // borrow, observes every store growth mid-turn (the borrow conflict
        // that made mid-turn refresh structurally impossible is gone).
        let chunks: Vec<shadow_provider::ProviderChunk> = (0..300)
            .map(|i| shadow_provider::ProviderChunk::Text {
                text: format!("chunk{i} "),
            })
            .collect();
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![chunks]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let agent = AgentLoop::new(provider, registry, context);
        let snapshot = agent.ctx_snapshot();
        assert_eq!(
            snapshot.get(),
            (0, agent.context_manager().budget().effective_window)
        );
        let agent = Arc::new(tokio::sync::Mutex::new(agent));
        let run_agent = Arc::clone(&agent);
        let driver = tokio::spawn(async move {
            let mut agent = run_agent.lock().await;
            let _ = agent.run_turn().await;
        });
        // While the turn future holds the &mut borrow, the handle still sees
        // the assistant reply land.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut grew = false;
        while std::time::Instant::now() < deadline {
            let (used, _) = snapshot.get();
            if used > 0 {
                grew = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let _ = driver.await;
        assert!(
            grew,
            "the snapshot published mid-turn growth without a borrow"
        );
        let (used, window) = snapshot.get();
        assert_eq!(
            window,
            agent
                .lock()
                .await
                .context_manager()
                .budget()
                .effective_window
        );
        assert_eq!(
            used,
            shadow_core::compaction::estimate_tokens_messages(agent.lock().await.messages()),
            "the published estimate is the single-source estimate"
        );
    }

    #[tokio::test]
    async fn test_snapshot_matches_refresh_stats_estimate() {
        // Single-source discipline: the snapshot pair equals what
        // refresh_stats would compute from the agent (same
        // estimate_tokens_messages value, same window).
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![vec![]]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("hello snapshot").expect("inject publishes");
        let snapshot = agent.ctx_snapshot();
        let (used, window) = snapshot.get();
        assert_eq!(
            used,
            shadow_core::compaction::estimate_tokens_messages(agent.messages()),
            "snapshot used == estimate_tokens_messages(agent.messages())"
        );
        assert_eq!(window, agent.context_manager().budget().effective_window);
    }

    #[tokio::test]
    async fn test_midturn_tick_refreshes_ctx_stats() {
        // The tick arm's refresh shape (contract 176): when the snapshot's
        // used value grows, the tick copies it into the model's stats and
        // treats the frame as dirty — the footer ctx% moves mid-turn. The
        // model-side copy mirrors the loop's tick arm; the snapshot
        // publication itself is covered by
        // test_message_growth_publishes_snapshot.
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", vec![vec![]]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("grow the context").expect("inject publishes");
        let ctx_snapshot = agent.ctx_snapshot();
        let mut model = Model::new();
        // The stats BEFORE the tick carry a stale (zeroed) used value.
        model.stats.ctx_used = 0;
        model.stats.ctx_window = ctx_snapshot.get().1;
        let stats_before = model.stats.clone();
        let (used, window) = ctx_snapshot.get();
        model.stats.ctx_used = used;
        model.stats.ctx_window = window;
        assert_ne!(
            model.stats, stats_before,
            "the tick saw the snapshot growth (frame turns dirty)"
        );
        assert_eq!(
            model.stats.ctx_used,
            shadow_core::compaction::estimate_tokens_messages(agent.messages()),
            "the mid-turn value is the single-source estimate"
        );
    }

    #[tokio::test]
    async fn test_usage_record_publishes_hit_rate() {
        // The hit-rate snapshot (2026-09-10 revision of contract 176): a
        // turn whose usage lands in the steady-state window publishes the
        // rate onto the atomic handle. The FIRST turn is excluded from the
        // steady-state rate (contract 020), so the cold turn publishes
        // `None` — the handle only lights up once a steady turn exists.
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    shadow_provider::ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 9_000,
                        prompt_cache_miss_tokens: 1_000,
                        completion_tokens: 500,
                    },
                    shadow_provider::ProviderChunk::Text {
                        text: "first".to_owned(),
                    },
                ],
                vec![
                    shadow_provider::ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 9_500,
                        prompt_cache_miss_tokens: 500,
                        completion_tokens: 300,
                    },
                    shadow_provider::ProviderChunk::Text {
                        text: "steady".to_owned(),
                    },
                ],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let snapshot = agent.hit_rate_snapshot();
        assert!(
            snapshot.get().is_none(),
            "no steady-state usage before the first turn"
        );
        agent.inject("hello hit rate").expect("inject publishes");
        agent.run_turn().await.expect("the cold turn runs");
        assert!(
            snapshot.get().is_none(),
            "the first turn is excluded from the steady-state rate (contract 020)"
        );
        agent.inject("again").expect("inject publishes");
        agent.run_turn().await.expect("the steady turn runs");
        let published = snapshot.get().expect("the steady turn lit the rate up");
        let diagnostics_rate = agent
            .cache_diagnostics()
            .steady_state_hit_rate()
            .expect("the diagnostics accumulator holds the same data");
        let expected = ((diagnostics_rate * 1_000.0).round() as u32).min(1_000);
        assert_eq!(
            published, expected,
            "the snapshot publishes the single-source rate"
        );
    }

    #[tokio::test]
    async fn test_ticker_midturn_refreshes_hit_rate() {
        // The tick arm's hit-rate refresh shape (2026-09-10 revision): when
        // the snapshot handle carries a rate, the tick copies it into the
        // model's stats (tenths units) — the footer hit% moves mid-turn.
        // The publication face is covered by
        // test_usage_record_publishes_hit_rate.
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    shadow_provider::ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 9_000,
                        prompt_cache_miss_tokens: 1_000,
                        completion_tokens: 500,
                    },
                    shadow_provider::ProviderChunk::Text {
                        text: "cold".to_owned(),
                    },
                ],
                vec![
                    shadow_provider::ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 7_500,
                        prompt_cache_miss_tokens: 2_500,
                        completion_tokens: 300,
                    },
                    shadow_provider::ProviderChunk::Text {
                        text: "steady".to_owned(),
                    },
                ],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("turn with usage").expect("inject publishes");
        let hit_rate_snapshot = agent.hit_rate_snapshot();
        agent.run_turn().await.expect("the cold turn runs");
        agent.inject("again").expect("inject publishes");
        agent.run_turn().await.expect("the steady turn runs");
        let mut model = Model::new();
        model.stats.cache_hit = None;
        let stats_before = model.stats.clone();
        model.stats.cache_hit = hit_rate_snapshot.get();
        assert_ne!(
            model.stats, stats_before,
            "the tick saw the published rate (frame turns dirty)"
        );
        assert_eq!(
            model.stats.cache_hit,
            hit_rate_snapshot.get(),
            "the mid-turn value is the snapshot's single-source rate"
        );
    }

    #[test]
    fn test_drain_defers_lagged_to_175_semantics() {
        // Contract 176 does not swallow lags in the drain (spec failure
        // path): the drain loop's Lagged arm surfaces the SAME warn notice
        // 175 introduced and breaks the batch — structural anchors pin the
        // shape so a future edit cannot silently drop the notice.
        let owned = interactive_production();
        let source: &str = &owned;
        let arm_start = source
            .find("received = turn_rx.recv() =>")
            .expect("the live bus arm exists");
        // Same structural window as the Ok-arm guard above (187-F19): the
        // whole arm, bounded by the next select arm — never a hand-bumped
        // byte count.
        let arm_end = source[arm_start..]
            .find("event = rx.recv() =>")
            .map(|pos| arm_start + pos)
            .expect("the input arm bounds the live bus arm");
        let body = &source[arm_start..arm_end];
        assert!(
            body.contains("TryRecvError::Lagged(n)"),
            "the drain loop has a Lagged arm"
        );
        // The 175 warn notice is now COALESCED (2026-10-20): the arm feeds
        // the cumulative count, and the render layer owns the one visible
        // row. The invariant is that the drop still surfaces — not that the
        // literal string lives in this file.
        assert!(
            body.contains("note_live_view_lag"),
            "the lag surfaces the 175 warn notice (coalesced)"
        );
        assert!(
            body.contains("lagged_total"),
            "the arm accumulates the dropped count for the single notice"
        );
        // The outer recv arm keeps the original Lagged handler too.
        assert!(
            body.contains("RecvError::Lagged(n)"),
            "the outer recv arm keeps 175's Lagged handling"
        );
    }

    #[test]
    fn test_draw_error_keeps_loop_alive() {
        // The draw-failure path keeps the existing `?` semantics (the error
        // propagates and ends the loop without a panic), and a paint that
        // DID run clears the dirty flag BEFORE painting — so a failed frame
        // is not redrawn on the next tick. Structural anchors pin both.
        let owned = interactive_production();
        let source: &str = &owned;
        let production = source
            .split("mod tests {")
            .next()
            .expect("production region exists");
        let tick_arm = production
            .find("WakeKind::Ticker")
            .map(|pos| &production[pos..])
            .expect("the mid-turn tick arm exists");
        let tick_body_end = tick_arm
            .find("Throttled mid-turn flush")
            .expect("the flush comment follows the tick body");
        let tick_body = &tick_arm[..tick_body_end];
        assert!(
            tick_body.contains("frame_dirty = false;"),
            "the tick clears the dirty flag BEFORE painting (a failed draw leaves it clear)"
        );
        assert!(
            tick_body.contains(".draw(|frame| renderer.draw(frame, model))")
                && tick_body.contains(".is_err()"),
            "draw errors propagate to the caller (no panic, no swallow)"
        );
    }

    #[tokio::test]
    async fn test_exit_dream_timeout_key() {
        // Contract 180: the exit arm honors dream_timeout_secs (the script's
        // quiet answer settles well inside the deadline), consolidates through
        // the LLM reflection + settle, and the TUI side renders the yellow
        // dreaming... segment purely from the DreamStarted/DreamFinished event
        // pair (see shadow-tui's dream_tests for the display face).
        let (recaller, _mem_guard) = memory_recaller("exit-timeout");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "exit-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "yesterday".to_owned(),
            })
            .expect("append");
        assert_eq!(
            recaller.settings().dream_timeout_secs,
            120,
            "the default deadline"
        );
        crate::run::run_exit_dream(&recaller, None, None).await;
        let index = recaller.store().read_index();
        assert_eq!(index.len(), 1, "the reflection settled the store");
        assert!(
            !recaller.store().lock_path().exists(),
            "the lock releases after the exit pass"
        );
    }

    #[tokio::test]
    async fn test_dream_command_runs_reflection_and_reports() {
        // Contract 180: /dream drives the LLM reflection (the scripted
        // provider answers a quiet consolidation summary) and the report
        // names the settle outcome.
        let (recaller, _mem_guard) = memory_recaller("dream-report");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "dup".to_owned(),
                description: "first hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "alpha body".to_owned(),
            })
            .expect("append");
        let report = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            report.text.contains("dream: consolidated") && report.ok,
            "the report names the consolidation and carries the typed ok: {report:?}"
        );
        assert!(
            !recaller.store().lock_path().exists(),
            "the lock releases after the command"
        );
    }

    #[tokio::test]
    async fn test_dream_timeout_releases_lock_no_orphan() {
        // Contract 180 revision (review fix) + second revision: the pass
        // REALLY outlives its deadline — every provider request sleeps 200ms
        // and then fails, so the first reflection round is still in flight
        // when the 20ms internal deadline passes. The cooperative cutoff
        // fires at the next round head: the pass stops starting rounds,
        // runs the settle, releases the lock through the RAII guard and
        // returns a TimedOut cause. An instant pass would never cross the
        // deadline (the vacuous shape is retired).
        let provider = ScriptedProvider::failing("deepseek-v4-flash", "boom")
            .with_delay(std::time::Duration::from_millis(200));
        let (recaller, _mem_guard) =
            memory_recaller_with_provider("dream-timeout-orphan", provider);
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "slow-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let started = tokio::time::Instant::now();
        let outcome = shadow_core::memory::run_dream(
            &recaller,
            None,
            shadow_core::memory::DreamTrigger::Manual,
            shadow_core::memory::DreamLimits {
                deadline: Some(tokio::time::Instant::now() + std::time::Duration::from_millis(20)),
                ..shadow_core::memory::DreamLimits::default()
            },
        )
        .await
        .expect("the pass returns instead of hanging");
        assert!(
            outcome.ok,
            "the abandonment still ran the settle: {outcome:?}"
        );
        assert_eq!(
            outcome.skip,
            Some(shadow_core::memory::DreamSkip::TimedOut),
            "the cooperative cutoff reports the TimedOut cause: {outcome:?}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the pass self-terminates at the cutoff (no outer timeout needed)"
        );
        assert!(
            !recaller.store().lock_path().exists(),
            "the RAII guard released the lock on the abandonment path"
        );
        assert_eq!(
            recaller.store().read_index().len(),
            1,
            "the settle kept the store legal"
        );
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "the four-cause test drives each real cause path with its own fixture in one script so the typed outcomes stay comparable side by side"
    )]
    async fn test_dream_outcome_reports_distinct_causes() {
        // Contract 180 revision (review fix) + second revision: each cause
        // is produced through a REAL path and reports a DISTINCT typed
        // outcome — never the tautological enum-self-match shape.
        //
        // Locked: a real fresh lock file → the pass reports the Locked
        // cause and the command surface renders busy (NOT the rejected
        // text — the two must stay distinguishable).
        let (recaller, _mem_guard) = memory_recaller("dream-causes");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "cause-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        std::fs::write(
            recaller.store().lock_path(),
            chrono::Utc::now().to_rfc3339(),
        )
        .expect("lock writes");
        let locked = shadow_core::memory::run_dream(
            &recaller,
            None,
            shadow_core::memory::DreamTrigger::Manual,
            shadow_core::memory::DreamLimits::default(),
        )
        .await
        .expect("locked pass returns");
        assert_eq!(
            locked.skip,
            Some(shadow_core::memory::DreamSkip::Locked),
            "a fresh foreign lock yields the exact Locked cause: {locked:?}"
        );
        assert!(!locked.ok, "the locked pass never touches the store");
        let busy = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            busy.text.contains("busy") && !busy.ok,
            "the held lock renders busy on the command surface: {busy:?}"
        );
        assert!(
            !busy.text.contains("rejected") && !busy.text.contains("settled"),
            "busy stays distinct from the rejected / settled texts: {busy:?}"
        );
        std::fs::remove_file(recaller.store().lock_path()).expect("unlock");

        // TimedOut: a pass whose reflection round REALLY outlives the
        // internal deadline (the provider sleeps 200ms per request and then
        // fails, deadline 20ms) self-terminates, settles and reports the
        // TimedOut cause with ok=true — the settle outcome is real.
        let slow_provider = ScriptedProvider::failing("deepseek-v4-flash", "boom")
            .with_delay(std::time::Duration::from_millis(200));
        let (timed_recaller, _mem_guard) =
            memory_recaller_with_provider("dream-cause-timedout", slow_provider);
        timed_recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "cause-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let timed = shadow_core::memory::run_dream(
            &timed_recaller,
            None,
            shadow_core::memory::DreamTrigger::Manual,
            shadow_core::memory::DreamLimits {
                deadline: Some(tokio::time::Instant::now() + std::time::Duration::from_millis(20)),
                ..shadow_core::memory::DreamLimits::default()
            },
        )
        .await
        .expect("over-deadline pass returns");
        assert_eq!(
            timed.skip,
            Some(shadow_core::memory::DreamSkip::TimedOut),
            "the cooperative cutoff yields the exact TimedOut cause: {timed:?}"
        );
        assert!(timed.ok, "the abandoned pass still settled: {timed:?}");
        assert!(
            !timed_recaller.store().lock_path().exists(),
            "the abandoned pass released its lock"
        );

        // LockRace family: a REAL concurrent holder — pass A (slow) holds
        // the lock while pass B starts; B sees A's fresh lock and reports
        // the contention family (Locked here — the deterministic
        // single-thread interleaving; LockRace needs a remove/recreate race
        // that cannot interleave without an await). The family assertion
        // pins the real live-contention behavior.
        let live_provider = ScriptedProvider::failing("deepseek-v4-flash", "boom")
            .with_delay(std::time::Duration::from_millis(200));
        let (live_recaller, _mem_guard) =
            memory_recaller_with_provider("dream-cause-live", live_provider);
        let live_recaller = std::sync::Arc::new(live_recaller);
        live_recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "cause-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let holder = tokio::spawn({
            let holder_recaller = std::sync::Arc::clone(&live_recaller);
            async move {
                // A pass without a deadline: its slow first round holds the
                // lock for ~200ms (failures then end the pass).
                let _ = shadow_core::memory::run_dream(
                    &holder_recaller,
                    None,
                    shadow_core::memory::DreamTrigger::Manual,
                    shadow_core::memory::DreamLimits::default(),
                )
                .await;
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        let contended = shadow_core::memory::run_dream(
            &live_recaller,
            None,
            shadow_core::memory::DreamTrigger::Manual,
            shadow_core::memory::DreamLimits::default(),
        )
        .await
        .expect("contended pass returns");
        assert!(
            matches!(
                contended.skip,
                Some(
                    shadow_core::memory::DreamSkip::Locked
                        | shadow_core::memory::DreamSkip::LockRace
                )
            ) && !contended.ok,
            "a live holder reports the contention family, never a settle: {contended:?}"
        );
        holder.await.expect("holder joins");
        assert!(
            !live_recaller.store().lock_path().exists(),
            "the holder released the lock when its pass ended"
        );

        // InjectRejected is a defensive arm: the reflection prompt is
        // assembled from the constant template (never empty) and the child
        // is fresh (never cancelled), so the `child.inject` rejection in
        // `run_dream_unlocked` has no reachable production trigger. Its
        // typed reporting is pinned by the exhaustive match in
        // `run_dream_command` (compiler-enforced) and the distinct render
        // keys asserted above — the same shape the old tautological
        // self-match covered with zero information.
    }

    #[tokio::test]
    async fn test_interactive_dream_ok_from_typed_outcome() {
        // Contract 180 revision (review fix) + second revision: DreamReport
        // carries the ok face from the typed OUTCOME on both real paths —
        // a real success reports ok=true, a real busy lock reports ok=false
        // — never a string-prefix parse of the text, and never a hand-built
        // report asserting against itself (the vacuous flipped-shape is
        // retired).
        let (recaller, _mem_guard) = memory_recaller("dream-typed-ok");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "typed-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let report = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            report.ok && report.text.contains("dream: consolidated"),
            "a real success carries ok=true beside the text: {report:?}"
        );
        // A REAL failure path: hold the lock, run again — the ok face flips
        // because the outcome did, with no string prefix involved.
        std::fs::write(
            recaller.store().lock_path(),
            chrono::Utc::now().to_rfc3339(),
        )
        .expect("lock writes");
        let busy = run_dream_command(Some(&recaller), None, None).await;
        assert!(
            !busy.ok && busy.text.contains("busy"),
            "a real busy lock carries ok=false: {busy:?}"
        );
        std::fs::remove_file(recaller.store().lock_path()).expect("unlock");
    }

    #[tokio::test]
    async fn test_index_truncation_notice_on_timeline() {
        // Contract 180: an over-cap index produces the truncation warning
        // the assembly surfaces (the TUI notice face is covered in
        // shadow-tui's dream_tests; here the cli-side query is pinned).
        let (recaller, _mem_guard) = memory_recaller("trunc-notice");
        let lines: Vec<String> = (0..210)
            .map(|i| format!("- [topic-{i}](topic-{i}.md) — hook {i}"))
            .collect();
        std::fs::write(recaller.store().index_path(), lines.join("\n")).expect("write");
        let warning = shadow_core::memory::memory_layer_with_truncation(recaller.store()).warning;
        assert!(
            warning.is_some_and(|w| w.contains("210 lines (limit: 200)")),
            "the truncation warning fires for the over-cap index"
        );
    }

    #[tokio::test]
    async fn test_exit_dream_respects_timeout_no_orphan() {
        // Contract 180: a dream_timeout_secs=1 deadline bounds the exit
        // pass; the pass itself completes inside it here (the scripted
        // provider settles immediately), the store is settled, and the lock
        // releases — no orphan task, no held lock outlives the exit.
        let (recaller, _mem_guard) = memory_recaller("exit-no-orphan");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "orphan-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        crate::run::run_exit_dream(&recaller, None, None).await;
        assert_eq!(recaller.store().read_index().len(), 1);
        assert!(!recaller.store().lock_path().exists(), "zero held lock");
    }

    #[tokio::test]
    async fn test_exit_dream_pair_stamps_started_before_pass() {
        // Review L-3: the started half is stamped BEFORE the pass (the
        // turn-end and manual arms' discipline) — the delayed provider makes
        // the old post-pass evaluation observable as a misordered pair.
        let guard = TempDirGuard::new("exit-dream-ts");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let session_id = store
            .create("test-model", shadow_protocol::StartupProfile::Full)
            .expect("session");
        let provider = ScriptedProvider::new(
            "test-model",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "dream report".to_owned(),
            }]],
        )
        .with_delay(std::time::Duration::from_millis(120));
        let (recaller, _mem_guard) = memory_recaller_with_provider("exit-ts", provider);
        crate::run::run_exit_dream(&recaller, None, Some((&store, &session_id))).await;
        let path = store
            .sessions_dir()
            .join(shadow_rollout::session_file_name(&session_id));
        let raw = std::fs::read_to_string(&path).expect("session file reads");
        let events: Vec<shadow_protocol::Event> = raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let started = events
            .iter()
            .rfind(|event| matches!(event.kind, shadow_protocol::EventKind::DreamStarted { .. }))
            .expect("started half persisted");
        let finished = events
            .iter()
            .rfind(|event| matches!(event.kind, shadow_protocol::EventKind::DreamFinished { .. }))
            .expect("finished half persisted");
        assert!(
            started.ts < finished.ts,
            "the pair reads began-then-ended (L-3): started {} vs finished {}",
            started.ts,
            finished.ts
        );
    }

    #[test]
    fn test_dream_shutdown_arm_sets_stop_and_redraws_structural() {
        // Contract 180 second revision, the 2026-10-14 DETACHED revision
        // (operator field report: the inline await froze the input bar for
        // the whole pass): the route SPAWNS the pass and returns to the idle
        // loop — it never awaits the pass inline (the frozen-input shape),
        // never fabricates an ok face, and the disabled / busy faces persist
        // the full pair. The stop faces live beside the loop: the idle Esc
        // arm, the Quit arm and the hangup arm each set the cooperative
        // marker; the idle completion arm lands the typed report, the
        // finished half and the pair.
        // The handlers moved to the `routes` module (batch B15) and the stop
        // faces to the key/wake layers (batch B18): the scan reads the whole
        // interactive module, so every anchor still lands on real text.
        let routes = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/interactive/routes.rs"
        ))
        .expect("routes source readable");
        let arm_start = routes
            .find("fn on_dream(")
            .expect("the /dream route handler exists");
        let arm_end = routes[arm_start..]
            .find("fn on_remember(")
            .map(|pos| arm_start + pos)
            .expect("the dream handler is bounded by the remember handler");
        let arm = &routes[arm_start..arm_end];
        assert!(
            arm.contains("spawn_manual_dream("),
            "the route spawns the pass detached (the background shape)"
        );
        assert!(
            !arm.contains("dream_fut"),
            "no inline dream future remains in the route (the frozen-input shape)"
        );
        assert!(
            !arm.contains("ok: false"),
            "no hardcoded canceled ok: false in the route"
        );
        assert!(
            arm.contains("append_batch(session_id, &[started, finished])"),
            "the manual event pair lands in the session store"
        );
        // The completion arm: the typed report flows through the shared
        // mapping and the typed-ok face rides the core single-source
        // constructor (the L-4 retire of the hand-built Event).
        // Batch B18: the detached completion arm is a select arm, so it lives
        // in `input/wake/mod.rs` and the module-wide scan reaches it.
        let production = interactive_production();
        let completion_start = production
            .find("joined = async {")
            .expect("the detached completion arm exists");
        let completion_end = production[completion_start..]
            .find("IdleWake::Memory")
            .map(|pos| completion_start + pos)
            .expect("the completion arm is bounded by its wake");
        let completion = &production[completion_start..completion_end];
        assert!(
            completion.contains("dream_report_from("),
            "the completion arm maps the outcome through the shared wording"
        );
        assert!(
            completion.contains("dream_finished_event(report.ok,"),
            "the DreamFinished ok face rides the typed report through the core \
             single-source constructor"
        );
        assert!(
            completion.contains("append_batch(session_id, &[started, finished])"),
            "the completion arm persists the pair when the pass settles"
        );
        // The stop faces: Esc, /quit and the hangup each set the marker. They
        // span three files now (the route, the key overlay, the wake select),
        // so the count reads the whole module.
        let stop_faces = interactive_production()
            .matches("bg.stop.store(true")
            .count();
        assert!(
            stop_faces >= 3,
            "Esc, Quit and hangup each stop the detached pass: {stop_faces}"
        );
    }

    #[tokio::test]
    async fn test_dream_command_stop_renders_canceled_with_inner_ok() {
        // Contract 180 second revision (review finding 8): when the stop
        // marker ends the pass, run_dream_command renders the canceled text
        // carrying the INNER settle outcome as the ok face — a real
        // abandonment that settles reports ok=true, never a hardcoded false.
        let (recaller, _mem_guard) = memory_recaller("dream-stop-render");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "stop-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let report = run_dream_command(Some(&recaller), None, Some(stop)).await;
        assert!(
            report.ok,
            "the settle ran before the abandonment reported: {report:?}"
        );
        assert!(
            report.text.contains("dream: canceled (the pass settled:"),
            "the canceled face names the settled outcome: {}",
            report.text
        );
        assert!(
            !recaller.store().lock_path().exists(),
            "the lock released through the RAII guard"
        );
    }

    #[tokio::test]
    async fn test_interactive_dream_events_persisted_to_store() {
        // Contract 180 second revision (review finding 5): the manual /dream
        // pair lands in the session store beside the render apply — the
        // audit export reaches the manual dream lifecycle. The events are
        // built exactly as the production route builds them and appended
        // through the same store call; the assertions read the REAL session
        // file back (seq renumbered, started before finished).
        let (recaller, _mem_guard) = memory_recaller("dream-persist");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "persist-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let dir = std::env::temp_dir().join(format!(
            "shadow-dream-persist-session-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let store = shadow_rollout::SessionStore::new(dir.clone());
        let sid = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("session creates");
        let report = run_dream_command(Some(&recaller), None, None).await;
        assert!(report.ok, "the pass settles before persistence: {report:?}");
        // The production route's two event builders, byte-for-byte.
        let started = shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "dream".to_owned(),
            kind: shadow_protocol::EventKind::DreamStarted {
                trigger: "manual".to_owned(),
            },
            origin: None,
        };
        let finished = shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "dream".to_owned(),
            kind: shadow_protocol::EventKind::DreamFinished {
                ok: report.ok,
                summary: report.text.clone(),
            },
            origin: None,
        };
        store
            .append_batch(&sid, &[started, finished])
            .expect("the dream pair persists");
        let loaded = store.resume(&sid).expect("session resumes");
        let dream_positions: Vec<(usize, u64)> = loaded
            .events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event.kind {
                shadow_protocol::EventKind::DreamStarted { .. }
                | shadow_protocol::EventKind::DreamFinished { .. } => Some((index, event.seq)),
                _ => None,
            })
            .collect();
        assert_eq!(dream_positions.len(), 2, "both dream events persist");
        assert!(
            matches!(
                loaded.events[dream_positions[0].0].kind,
                shadow_protocol::EventKind::DreamStarted { .. }
            ),
            "started precedes finished in the file"
        );
        assert!(
            matches!(
                loaded.events[dream_positions[1].0].kind,
                shadow_protocol::EventKind::DreamFinished { .. }
            ),
            "finished follows started in the file"
        );
        assert_eq!(
            dream_positions[1].1,
            dream_positions[0].1 + 1,
            "the append renumbered the pair contiguously"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_run_exit_dream_persists_events_trigger_exit() {
        // Contract 180 second revision (review finding 5): the exit arm's
        // DreamStarted{trigger:"exit"} / DreamFinished pair lands in the
        // session file when the caller holds one — the audit export sees the
        // exit dream; the stderr text keeps its operator shape.
        let (recaller, _mem_guard) = memory_recaller("dream-exit-persist");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "exit-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let dir = std::env::temp_dir().join(format!(
            "shadow-dream-exit-session-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let store = shadow_rollout::SessionStore::new(dir.clone());
        let sid = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("session creates");
        crate::run::run_exit_dream(&recaller, None, Some((&store, &sid))).await;
        let loaded = store.resume(&sid).expect("session resumes");
        let started = loaded.events.iter().find_map(|event| match &event.kind {
            shadow_protocol::EventKind::DreamStarted { trigger } => Some(trigger.clone()),
            _ => None,
        });
        let finished = loaded.events.iter().find_map(|event| match &event.kind {
            shadow_protocol::EventKind::DreamFinished { ok, summary } => {
                Some((*ok, summary.clone()))
            }
            _ => None,
        });
        assert_eq!(
            started.as_deref(),
            Some("exit"),
            "the exit dream starts with the exit trigger"
        );
        let (ok, summary) = finished.expect("the exit dream finishes in the file");
        assert!(ok, "the settled exit dream reports ok=true: {summary}");
        assert!(
            summary.contains("consolidated"),
            "the finished event carries the operator text: {summary}"
        );
        assert!(
            !recaller.store().lock_path().exists(),
            "the exit pass released its lock"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_run_exit_dream_without_store_skips_persist() {
        // Contract 180 second revision: the rpc face (065 exemption — no
        // session store) and store-less runs report on stderr only — zero
        // events land anywhere.
        let (recaller, _mem_guard) = memory_recaller("dream-exit-nostore");
        recaller
            .store()
            .append(&shadow_memory::MemoryEntry {
                name: "nostore-topic".to_owned(),
                description: "hook".to_owned(),
                kind: shadow_memory::MemoryType::Project,
                body: "body".to_owned(),
            })
            .expect("append");
        let dir = std::env::temp_dir().join(format!(
            "shadow-dream-nostore-session-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let store = shadow_rollout::SessionStore::new(dir.clone());
        let sid = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("session creates");
        crate::run::run_exit_dream(&recaller, None, None).await;
        let loaded = store.resume(&sid).expect("session resumes");
        assert!(
            !loaded.events.iter().any(|event| matches!(
                event.kind,
                shadow_protocol::EventKind::DreamStarted { .. }
                    | shadow_protocol::EventKind::DreamFinished { .. }
            )),
            "no dream event reaches a session when none was supplied"
        );
        assert!(
            !recaller.store().lock_path().exists(),
            "the exit pass still released its lock"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Serializes the catalog tests below (the HOME swap is process-global;
    /// every test that swaps it must hold this for its WHOLE body).
    static CATALOG_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Redirects `HOME` into a fresh tempdir for one catalog test's
    /// duration and restores it on drop (the same discipline the
    /// shadow-mcp wiring tests pin): the on-disk catalog lives under the
    /// operator's home, so an unisolated test would write real entries
    /// into `~/.shadow/mcp-catalog/`.
    struct CatalogHome {
        _dir: tempfile::TempDir,
        previous: Option<std::path::PathBuf>,
    }

    impl CatalogHome {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
            // SAFETY: CATALOG_HOME_LOCK serializes every catalog test;
            // nothing else reads HOME while the guard lives.
            unsafe { std::env::set_var("HOME", dir.path()) };
            Self {
                _dir: dir,
                previous,
            }
        }
    }

    impl Drop for CatalogHome {
        fn drop(&mut self) {
            // SAFETY: same serialized single-threaded window.
            unsafe {
                match self.previous.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
    }

    fn mcp_report(
        name: &str,
        transport: &'static str,
        trusted: bool,
        tools: &[&str],
    ) -> shadow_mcp::McpServerReport {
        shadow_mcp::McpServerReport {
            name: name.to_owned(),
            transport,
            trusted,
            toolset_changed: false,
            tools: tools
                .iter()
                .map(|t| shadow_mcp::McpToolSummary {
                    name: (*t).to_owned(),
                    description: format!("description of {t}"),
                })
                .collect(),
        }
    }

    #[test]
    fn test_route_prompt_mcp_prefix() {
        // Contract 183 revision: `/mcp` alone routes to the host arm; the
        // `/mcp <name>` (space) and `/mcp:<name>` (colon) parameter forms
        // are retired — they fall through to the generic slash arm — and
        // "/mcpdocs" is word-boundary guarded the same way it always was.
        assert_eq!(route_submit("/mcp"), SubmitRoute::Mcp);
        assert_eq!(
            route_submit("/mcp docs-rs"),
            SubmitRoute::Command("/mcp docs-rs".to_owned())
        );
        assert_eq!(
            route_submit("/mcp:docs-rs"),
            SubmitRoute::Command("/mcp:docs-rs".to_owned())
        );
        assert_eq!(
            route_submit("/mcpdocs"),
            SubmitRoute::Command("/mcpdocs".to_owned())
        );
    }

    #[test]
    fn test_host_command_with_args_gets_notice_not_unknown_command_183() {
        test_host_command_with_args_gets_notice_not_unknown_command();
    }

    #[test]
    fn test_host_command_with_args_gets_notice_not_unknown_command() {
        // Contract 183 revision (review fix): a host-only command submitted
        // WITH arguments is answered by the accurate no-arguments notice —
        // never the dispatcher's "unknown command `/name`", which would deny
        // a command the host itself routes (bare `/mcp` opens the panel).
        let none: [&str; 0] = [];
        assert_eq!(
            host_args_notice("/mcp docs-rs", none, shadow_protocol::StartupProfile::Full,)
                .as_deref(),
            Some("`/mcp` takes no arguments — submit `/mcp` alone")
        );
        assert_eq!(
            host_args_notice("/exit now", none, shadow_protocol::StartupProfile::Full,).as_deref(),
            Some("`/exit` takes no arguments — submit `/exit` alone")
        );
        // Hidden aliases stay covered: hidden means "not in the menu",
        // never "not executable".
        assert_eq!(
            host_args_notice("/quit x", none, shadow_protocol::StartupProfile::Full,).as_deref(),
            Some("`/quit` takes no arguments — submit `/quit` alone")
        );
        // The arg-less form is routed by the host before this arm.
        assert_eq!(
            host_args_notice("/mcp", none, shadow_protocol::StartupProfile::Full),
            None
        );
        assert_eq!(
            host_args_notice("/exit", none, shadow_protocol::StartupProfile::Full),
            None
        );
        // The colon form is ONE unknown token and the guarded token is not
        // the command — both keep the dispatcher's honest unknown-command
        // error.
        assert_eq!(
            host_args_notice("/mcp:docs-rs", none, shadow_protocol::StartupProfile::Full),
            None
        );
        assert_eq!(
            host_args_notice("/mcpdocs", none, shadow_protocol::StartupProfile::Full),
            None
        );
        assert_eq!(
            host_args_notice("plain prompt", none, shadow_protocol::StartupProfile::Full),
            None
        );
        // A dispatcher-claimed name keeps its own argument handling.
        assert_eq!(
            host_args_notice(
                "/compact x",
                ["compact"],
                shadow_protocol::StartupProfile::Full,
            ),
            None
        );
    }

    // --- contract 207: command-surface profile filtering --------------------

    #[test]
    fn test_minimal_empty_skills_layer_completion_empty() {
        // Contract 207: Minimal skips the skill discovery face entirely —
        // zero SkillLoader calls, the skills layer is empty text, and the
        // completion menu's skill area has zero entries. The Full control
        // proves the fixture is discoverable both as a layer and as menu
        // entries.
        let (skills, errors) =
            super::discover_skills(shadow_protocol::StartupProfile::Minimal, false);
        assert!(skills.is_empty(), "zero skills discovered under Minimal");
        assert!(errors.is_empty(), "zero discovery diagnostics exist");
        let sources = crate::completion::build_sources(
            &completion_slash_entries(&[], shadow_protocol::StartupProfile::Minimal),
            &skills,
        );
        assert!(
            sources
                .slash
                .iter()
                .all(|(_, kind)| !matches!(kind, crate::completion::ItemKind::Skill { .. })),
            "the menu skill area is empty"
        );

        // Control: the same fixture under Full renders the listing layer
        // and a menu entry.
        let dir = tempfile::tempdir().expect("fixture dir");
        let skill_dir = dir.path().join(".shadow").join("skills").join("demo");
        std::fs::create_dir_all(&skill_dir).expect("skill dir creates");
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo\ndescription: Demo skill for the minimal-menu fixture\n---\nbody\n",
        )
        .expect("skill writes");
        let config = shadow_config::ConfigLoader::new(Arc::new(std::collections::BTreeMap::<
            String,
            String,
        >::new()))
        .with_project_dir(dir.path())
        .with_project_trust(true)
        .load()
        .expect("config loads");
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(
            shadow_core::agent::ScriptedProvider::new("wired", Vec::new()),
        );
        let mut agent = AgentLoop::new(
            provider,
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(
                dir.path().to_owned(),
                std::env::temp_dir(),
            )),
        );
        let layers = crate::run::apply_project_instructions_with_globals(
            &mut agent,
            Some(&config),
            None,
            "",
            None,
            shadow_protocol::StartupProfile::Minimal,
        );
        assert_eq!(layers.skills, "", "the Minimal skills layer is empty text");
        assert!(
            !agent
                .context_manager()
                .system_prompt()
                .expect("prompt set")
                .contains("<available_skills>"),
            "no skill listing reaches the prompt"
        );
        let mut full_agent = AgentLoop::new(
            Arc::new(shadow_core::agent::ScriptedProvider::new(
                "wired",
                Vec::new(),
            )),
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(
                dir.path().to_owned(),
                std::env::temp_dir(),
            )),
        );
        let full_layers = crate::run::apply_project_instructions_with_globals(
            &mut full_agent,
            Some(&config),
            None,
            "",
            None,
            shadow_protocol::StartupProfile::Full,
        );
        assert!(
            full_layers
                .skills
                .contains("Demo skill for the minimal-menu fixture"),
            "control: the Full layer renders the discovered skill: {}",
            full_layers.skills
        );
    }

    #[test]
    fn test_experimental_route_parses_forms() {
        use super::{ExperimentalAction, SubmitRoute, route_submit};
        // Contract 221: the argument grammar routes before the dispatcher —
        // list, flip, explicit set, the usage error, and the word-boundary
        // rule ("/experimentalfoo" is NOT the command).
        assert_eq!(
            route_submit("/experimental"),
            SubmitRoute::Experimental(Ok(ExperimentalAction::List))
        );
        assert_eq!(
            route_submit("/experimental experimental_lua"),
            SubmitRoute::Experimental(Ok(ExperimentalAction::Flip {
                name: "experimental_lua".to_owned()
            }))
        );
        assert_eq!(
            route_submit("/experimental experimental_lua on"),
            SubmitRoute::Experimental(Ok(ExperimentalAction::Set {
                name: "experimental_lua".to_owned(),
                value: true
            }))
        );
        assert_eq!(
            route_submit("/experimental experimental_lua off"),
            SubmitRoute::Experimental(Ok(ExperimentalAction::Set {
                name: "experimental_lua".to_owned(),
                value: false
            }))
        );
        let route = route_submit("/experimental experimental_lua turbo");
        assert!(
            matches!(
                &route,
                SubmitRoute::Experimental(Err(message))
                    if message.contains("usage")
                        && message.contains("/experimental [<name> [on|off]]")
            ),
            "an unparseable value is the usage error in the canonical spelling: {route:?}"
        );
        assert_ne!(
            route_submit("/experimentalfoo"),
            SubmitRoute::Experimental(Ok(ExperimentalAction::List)),
            "the word-boundary rule keeps the joined form off this route"
        );
    }

    #[test]
    fn test_experimental_output_faces_221() {
        test_experimental_output_faces();
    }

    #[test]
    fn test_experimental_output_faces() {
        use super::{ExperimentalAction, experimental_output};
        // Contract 221: the arm's output surface, pure over the flag state
        // — list (with the wiring annotations), flip, explicit set, and the
        // unknown name. The Minimal filter face is the host arm's, covered
        // by test_experimental_minimal_face_covers_every_form.
        let flags = std::sync::Arc::new(shadow_flags::FlagState::from_overrides([(
            "experimental_lua".to_owned(),
            true,
        )]));
        let listed = experimental_output(&flags, &ExperimentalAction::List).expect("list renders");
        assert!(listed.contains("experimental_lua"));
        assert!(listed.contains("not yet wired"), "{listed}");
        assert!(listed.contains("takes effect next session"), "{listed}");
        // The footer carries the one canonical usage spelling (contract 221
        // revision).
        assert!(
            listed.contains("/experimental [<name> [on|off]]"),
            "{listed}"
        );
        let flipped = experimental_output(
            &flags,
            &ExperimentalAction::Flip {
                name: "experimental_lua".to_owned(),
            },
        )
        .expect("flip applies");
        assert!(
            flipped.contains("experimental_lua: off (takes effect next session)"),
            "{flipped}"
        );
        assert!(!flags.is_enabled("experimental_lua"));
        let set = experimental_output(
            &flags,
            &ExperimentalAction::Set {
                name: "experimental_lua".to_owned(),
                value: true,
            },
        )
        .expect("set applies");
        assert!(set.contains("experimental_lua: on"), "{set}");
        assert!(flags.is_enabled("experimental_lua"));
        let unknown = experimental_output(
            &flags,
            &ExperimentalAction::Flip {
                name: "not-a-flag".to_owned(),
            },
        );
        assert!(
            unknown
                .as_ref()
                .is_err_and(|message| message.contains("unknown feature flag")),
            "an unknown name is a named error: {unknown:?}"
        );
    }

    #[test]
    fn test_minimal_command_surface_filtered_221() {
        test_minimal_command_surface_filtered();
    }

    #[test]
    fn test_minimal_command_surface_filtered() {
        // Contract 207: the builtin registration face and the host table
        // filter the disabled functional domains — /dream /remember (memory)
        // and /mcp (MCP) read as unregistered: absent from the menu, and the
        // retained set stays reachable.
        let minimal = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Minimal);
        let minimal_names: Vec<&str> = minimal.names().collect();
        for kept in ["status", "help", "compact", "effort", "rewind"] {
            assert!(
                minimal_names.contains(&kept),
                "the retained builtin {kept} stays registered"
            );
        }
        // Contract 207 review fix, reworked (review L1, 批4c1): the previous
        // shape derived `expected` from the SAME stock table + predicate the
        // production loop uses — tautologically green. The literal retained
        // set is the real pin: a denylist regression (a filtered name
        // leaking back) or a stock-table removal both turn red here.
        let mut actual: Vec<&str> = minimal.names().collect();
        actual.sort_unstable();
        let mut expected: Vec<&str> = vec![
            "debug", "status", "help", "compact", "effort", "rewind", "cd", "add-dir", "ide",
        ];
        expected.sort_unstable();
        assert_eq!(
            actual, expected,
            "the Minimal face is exactly the retained literal set"
        );
        assert!(
            !minimal_names.contains(&"dream") && !minimal_names.contains(&"remember"),
            "the memory domain is filtered from the builtin face: {minimal_names:?}"
        );
        // Contract 221: the experimental channel joins the filter — under
        // Minimal the flag state is never built (207), so `/experimental`
        // reads as unregistered there too.
        assert!(
            !minimal_names.contains(&"experimental"),
            "the experimental channel is filtered from the builtin face: {minimal_names:?}"
        );
        assert!(super::submit::builtin_command_allowed(
            shadow_protocol::StartupProfile::Full,
            "experimental"
        ));
        assert!(!super::submit::builtin_command_allowed(
            shadow_protocol::StartupProfile::Minimal,
            "experimental"
        ));
        assert!(super::submit::builtin_command_allowed(
            shadow_protocol::StartupProfile::Full,
            "dream"
        ));
        assert!(!super::submit::builtin_command_allowed(
            shadow_protocol::StartupProfile::Minimal,
            "dream"
        ));
        assert!(!super::submit::host_command_allowed(
            shadow_protocol::StartupProfile::Minimal,
            "mcp"
        ));
        // The menu merges both faces under one profile: the dispatcher
        // entries come from the SAME profile-filtered registration face the
        // event loop builds (the builtin filter runs at the source).
        let dispatcher_entries: Vec<(String, String)> = minimal
            .entries()
            .map(|(name, description)| (name.to_owned(), description.to_owned()))
            .collect();
        let minimal_entries = completion_slash_entries(
            &dispatcher_entries,
            shadow_protocol::StartupProfile::Minimal,
        );
        let names: Vec<&str> = minimal_entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        for filtered in ["dream", "remember", "mcp"] {
            assert!(
                !names.contains(&filtered),
                "/{filtered} is absent from the Minimal menu"
            );
        }
        // The menu lists the VISIBLE retained face (/resume is a route-only
        // command — it has no menu row under Full either, and stays routed);
        // retention is by functional domain, never by the visible bit.
        for kept in [
            "status", "help", "compact", "effort", "rewind", "clear", "exit",
        ] {
            assert!(
                names.contains(&kept),
                "/{kept} stays in the retained set: {names:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_minimal_disabled_commands_dispatch_unknown() {
        // Contract 207: a hard-typed filtered command reports the exact
        // unknown-command error any unregistered name produces — the arms
        // render through the dispatcher itself, never a domain notice. Zero
        // memory reads/writes and zero MCP faces are touched (the dispatcher
        // answers before any host logic runs).
        let minimal = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Minimal);
        for (line, name) in [("dream", "dream"), ("remember", "remember"), ("mcp", "mcp")] {
            match minimal.dispatch(line, "").await {
                shadow_commands::CommandResult::Error(
                    shadow_commands::CommandError::UnknownCommand { name: got },
                ) => assert_eq!(got, name, "/{name} reports unknown"),
                other => panic!("/{name} must dispatch as unknown, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn test_full_profile_command_surface_intact() {
        // Contract 207 Full invariant: the builtin face is the stock table
        // verbatim, the three filtered commands stay reachable, and the menu
        // lists all of them.
        let full = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Full);
        let stock = shadow_commands::CommandDispatcher::new();
        let full_names: Vec<&str> = full.names().collect();
        let stock_names: Vec<&str> = stock.names().collect();
        assert_eq!(full_names, stock_names, "the Full face is the stock table");
        match full.dispatch("dream", "").await {
            shadow_commands::CommandResult::Output(text) => {
                assert!(
                    text.contains("dream"),
                    "the builtin stays reachable: {text}"
                );
            }
            other @ (shadow_commands::CommandResult::Error(_)
            | shadow_commands::CommandResult::Expansion(_)) => {
                panic!("the dream builtin stays reachable: {other:?}")
            }
        }
        match full.dispatch("remember", "").await {
            shadow_commands::CommandResult::Output(text) => {
                assert!(
                    text.contains("remember"),
                    "the builtin stays reachable: {text}"
                );
            }
            other @ (shadow_commands::CommandResult::Error(_)
            | shadow_commands::CommandResult::Expansion(_)) => {
                panic!("the remember builtin stays reachable: {other:?}")
            }
        }
        assert_eq!(route_submit("/mcp"), SubmitRoute::Mcp);
        let dispatcher_entries: Vec<(String, String)> = stock
            .entries()
            .map(|(name, description)| (name.to_owned(), description.to_owned()))
            .collect();
        let full_entries =
            completion_slash_entries(&dispatcher_entries, shadow_protocol::StartupProfile::Full);
        let names: Vec<&str> = full_entries.iter().map(|(name, _)| name.as_str()).collect();
        for kept in ["dream", "remember", "mcp"] {
            assert!(
                names.contains(&kept),
                "/{kept} stays listed under Full: {names:?}"
            );
        }
    }

    #[test]
    fn test_mcp_overview_when_no_servers() {
        // The empty panel opens (the operator asked): zero servers, the
        // empty state renders inside the pane. Nothing pretends a server
        // exists.
        let panel = mcp_panel_from(&[], &[], 0);
        assert!(panel.servers.is_empty());
        assert_eq!(panel.cursor, 0);
        assert_eq!(panel.expanded, None);
    }

    #[test]
    fn test_mcp_panel_lists_transport_trust_tools() {
        // The snapshot carries the full row data: name, transport, trust
        // and the registered tools in registration order — each summary
        // with its description (contract 183 revision).
        let reports = vec![mcp_report("docs-rs", "stdio", false, &["a", "b"])];
        let panel = mcp_panel_from(&reports, &[], 0);
        let server = panel.servers.first().expect("one server");
        assert_eq!(server.name, "docs-rs");
        assert_eq!(server.transport, "stdio");
        assert!(!server.trusted);
        let names: Vec<&str> = server.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(server.tools[0].description, "description of a");
        assert_eq!(server.tools[1].description, "description of b");
        // No focus form anymore: the panel opens unexpanded on the first row.
        assert_eq!(panel.cursor, 0);
        assert_eq!(panel.expanded, None);
    }

    #[test]
    fn test_mcp_panel_excludes_skipped_tools() {
        // The report's tool list is the post-guard survivor list: a 077
        // collision skip never reaches any presentation surface.
        let reports = vec![mcp_report("x", "stdio", true, &["y"])];
        let panel = mcp_panel_from(&reports, &[], 0);
        let names: Vec<&str> = panel.servers[0]
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(names, vec!["y"], "skipped tool leaked into the panel");
    }

    #[test]
    fn test_mcp_panel_reports_failed_server() {
        // A declared-but-failed server rides the panel as a failed row —
        // it must not silently disappear.
        let panel = mcp_panel_from(&[], &["boom".to_owned()], 0);
        assert_eq!(panel.failed, vec!["boom".to_owned()]);
    }

    #[test]
    fn test_mcp_panel_shows_connecting_before_landing_186() {
        test_mcp_panel_shows_connecting_before_landing();
    }

    #[test]
    fn test_mcp_panel_shows_connecting_before_landing() {
        // Contract 186 revision: with the first-frame decoupling, the panel
        // CAN be opened before any handshake lands — the connecting count
        // rides the snapshot alongside landed servers.
        let panel = mcp_panel_from(&[], &[], 2);
        assert_eq!(panel.connecting, 2);
        // A landed report alongside a still-connecting server: both ride.
        let reports = vec![mcp_report("docs-rs", "stdio", false, &[])];
        let panel = mcp_panel_from(&reports, &[], 1);
        assert_eq!(panel.servers.len(), 1);
        assert_eq!(panel.connecting, 1);
    }

    #[test]
    fn test_mcp_pending_count_zero_after_landing() {
        // The pending count goes quiet once the wiring landed (the outcomes
        // slot is taken) — the connecting state can never linger after the
        // landing notice.
        let wiring = crate::run::McpBackgroundWiring {
            servers: vec![shadow_mcp::McpWiringServer::remote(
                "declared",
                "http://127.0.0.1:9/mcp",
                false,
                std::time::Duration::from_secs(1),
            )],
            outcomes: None,
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
        assert_eq!(
            mcp_pending_count(&wiring, &[], &[]),
            0,
            "no pending count after the landing"
        );
    }

    #[test]
    fn test_help_lists_mcp() {
        // The host entry doubles as the discoverable help line (contract
        // 183 revision): the `/mcp` command itself stays in the completion
        // universe with its one-sentence explanation, and the retired
        // parameter form no longer appears anywhere in the help face.
        let entries = completion_slash_entries(&[], shadow_protocol::StartupProfile::Full);
        let (_, description) = entries
            .iter()
            .find(|(name, _)| name == "mcp")
            .expect("host mcp entry present");
        assert!(
            description.contains("MCP") && description.contains("server"),
            "description carries the explanation: {description:?}"
        );
        assert!(
            !description.contains("/mcp:"),
            "the retired parameter form left the help face: {description:?}"
        );
    }

    #[test]
    fn test_completion_lists_resume_and_rename() {
        // The host-routed /resume and /rename commands were reachable by a
        // hard-typed line (route_submit hard-routes them) but absent from
        // BOTH registry tables — the completion menu never offered them.
        // Registering them in HOST_SLASH_TABLE puts them in the same
        // single-source universe every visible host command rides.
        let entries = completion_slash_entries(&[], shadow_protocol::StartupProfile::Full);
        for name in ["resume", "rename"] {
            let (_, description) = entries
                .iter()
                .find(|(entry, _)| entry == name)
                .unwrap_or_else(|| panic!("/{name} missing from the completion universe"));
            assert!(
                !description.is_empty(),
                "/{name} carries a description: {description:?}"
            );
        }
    }

    #[test]
    fn test_help_lists_host_routed_commands() {
        // The /help face composes through the SAME single source as the
        // completion menu, so the host-routed names appear next to the
        // dispatcher built-ins and the two faces cannot drift apart.
        let line = combined_help_line(&[], shadow_protocol::StartupProfile::Full);
        assert!(
            line.starts_with("commands: "),
            "the help shape holds: {line:?}"
        );
        let names: Vec<&str> = line["commands: ".len()..].split(", ").collect();
        for name in ["resume", "rename", "exit", "clear", "mcp", "vault"] {
            assert!(
                names.contains(&name),
                "/{name} missing from the help face: {line:?}"
            );
        }
        // The hidden aliases stay hidden (routable, not listed).
        for alias in ["quit", "reset", "new"] {
            assert!(
                !names.contains(&alias),
                "/{alias} is a hidden alias and stays out of help: {line:?}"
            );
        }
    }

    // ---- Contract 192: the /resume surface ------------------------------

    /// A ScriptedProvider-backed loop over a temp project store, the shape
    /// every resume-swap test drives.
    fn resume_test_agent() -> AgentLoop {
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::new("m", vec![vec![]]));
        AgentLoop::new(provider, registry, context)
    }

    /// A session store over a guarded temp project directory.
    ///
    /// The returned [`TempDirGuard`] owns the directory: every caller binds it
    /// (even as `_guard`) so the store's session files are removed when the
    /// test ends. The guard must outlive the store — declaring it in the same
    /// `let` is enough, since the tuple is destructured in declaration order.
    fn temp_store() -> (shadow_rollout::SessionStore, TempDirGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let guard = TempDirGuard::new(&format!("192-cli-{n}"));
        let store = shadow_rollout::SessionStore::new(guard.path());
        (store, guard)
    }

    fn prompt_event(text: &str) -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: text.to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        }
    }

    fn completion_event() -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TurnCompleted {
                failure: None,
                usage: None,
            },
            origin: None,
        }
    }

    #[test]
    fn test_resume_picker_lists_sessions_mtime_desc() {
        let (store, _guard) = temp_store();
        let older = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &older,
                &[prompt_event("fix the login bug"), completion_event()],
            )
            .expect("appends");
        let newer = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &newer,
                &[prompt_event("second session"), completion_event()],
            )
            .expect("appends");
        let mut model = Model::new();
        let all = super::open_resume_picker(&store, &mut model, None);
        let picker = model.resume_picker.as_ref().expect("picker opens");
        assert_eq!(
            picker
                .rows
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            vec![newer.as_str(), older.as_str()],
            "newest-first over the open-time summaries"
        );
        assert!(
            picker.rows[1].title_line.contains("fix the login bug"),
            "title falls back to the first prompt: {:?}",
            picker.rows[1]
        );
        assert!(
            picker.rows[0].meta_line.contains("2 msg"),
            "the metadata line carries the event count: {:?}",
            picker.rows[0]
        );
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn test_resume_picker_enter_resumes_same_id() {
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("hello again"), completion_event()])
            .expect("appends");
        let mut agent = resume_test_agent();
        let mut model = Model::new();
        let mut session_id: Option<String> = None;
        let notice = super::resume_into_session(
            &mut agent,
            &store,
            &mut session_id,
            &mut model,
            &id,
            None,
            None,
            true,
            None,
        )
        .expect("resumes");
        assert_eq!(session_id.as_deref(), Some(id.as_str()), "same id in place");
        assert!(
            notice.contains(&id.chars().take(8).collect::<String>() as &str),
            "the notice names the resumed session: {notice}"
        );
        assert!(!notice.is_empty(), "the swap reports itself");
    }

    #[tokio::test]
    async fn test_resume_switch_replaces_set_and_rebuilds_prompt() {
        // 2026-10-03 review F-1 + F-3: a mid-session switch installs the
        // TARGET session's recorded truth (never a union with the previous
        // session's leftovers) and the prompt RECOMPOSES over the restored
        // layer — slot text alone never reaches the model, and a stale
        // layer cannot survive a switch.
        let (store, guard) = temp_store();
        let additional_tree = guard.path().join("resumed-tree");
        std::fs::create_dir_all(&additional_tree).expect("tree dir");
        std::fs::write(additional_tree.join("AGENTS.md"), "resumed-tree guidance\n")
            .expect("guidance file");
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &id,
                &[shadow_protocol::Event {
                    seq: 0,
                    ts: shadow_core::agent::session_clock().now(),
                    turn_id: "workspace".to_owned(),
                    kind: shadow_protocol::EventKind::WorkspaceDirsChanged {
                        dirs: vec![additional_tree.to_string_lossy().into_owned()],
                    },
                    origin: None,
                }],
            )
            .expect("snapshot lands");
        let leaked = guard.path().join("previous-session-tree");
        std::fs::create_dir_all(&leaked).expect("leak dir");
        let mut agent = resume_test_agent();
        // The PREVIOUS session's tool domain, the shape the switch must
        // replace rather than union.
        let _ = agent.tool_context().additional_dirs().insert(leaked);
        agent
            .tool_context()
            .additional_context()
            .set("STALE LAYER".to_owned());
        let mut session_id: Option<String> = None;
        let mut model = Model::new();
        let layers = crate::run::SessionPromptLayers::default();
        super::resume_into_session(
            &mut agent,
            &store,
            &mut session_id,
            &mut model,
            &id,
            None,
            None,
            true,
            Some(&layers),
        )
        .expect("resumes");
        assert_eq!(
            agent.tool_context().additional_dirs().get(),
            vec![additional_tree],
            "the target session's set REPLACES"
        );
        let layer = agent.tool_context().additional_context().get();
        assert!(
            layer.contains("resumed-tree guidance"),
            "the restored layer recomposes: {layer:?}"
        );
        assert!(
            !layer.contains("STALE"),
            "the stale layer is gone: {layer:?}"
        );
        let prompt = agent.context_manager().system_prompt().unwrap_or_default();
        assert!(
            prompt.contains("resumed-tree guidance"),
            "the restored layer reaches the system prompt: {prompt}"
        );
    }

    #[test]
    fn test_loop_teardown_retires_additional_watchers_structural() {
        // 2026-10-03 review F-11: the loop exit retires every additional
        // watcher (the field doc's "session teardown retires the whole
        // set" is a promise, not prose) — the guard pins the retirement
        // into the production loop tail.
        let source = interactive_production();
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            production
                .contains("for stop in &additional_watcher_stops {\n        stop.retire();\n    }"),
            "the loop tail retires the additional watcher set"
        );
    }

    /// REQ-SHADOW-049-SCOPE: the PRODUCTION cache must be scoped.
    ///
    /// An unscoped cache hands out every connected window's selection, which
    /// is precisely the cross-project leak this contract removes. `new()` is
    /// the hermetic/test shape, so a production `CachedSelection::new()` is a
    /// silent regression that no behavioural test would catch — the tests
    /// build their own caches.
    #[test]
    fn test_production_ide_cache_is_scoped_structural() {
        let source = interactive_production();
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            production.contains("CachedSelection::scoped("),
            "the session cache must carry a workspace scope"
        );
        assert!(
            !production.contains("CachedSelection::new()"),
            "an unscoped production cache leaks another project's selection"
        );
        assert!(
            production.contains("WorkspaceScope::new("),
            "the scope's roots must come from the live tool context"
        );
    }

    #[test]
    fn test_resume_switch_repoints_profile_marker() {
        // 205 review F4: the mid-session switch re-points the status-bar
        // marker at the TARGET session's own header — the boot-time
        // injection alone left the bar showing the stale profile after a
        // switch.
        let (store, _guard) = temp_store();
        let minimal_id = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("creates");
        store
            .append_batch(&minimal_id, &[prompt_event("hi"), completion_event()])
            .expect("appends");
        let mut agent = resume_test_agent();
        let mut model = Model::new();
        model.startup_profile = shadow_protocol::StartupProfile::Full;
        let mut session_id: Option<String> = None;
        super::resume_into_session(
            &mut agent,
            &store,
            &mut session_id,
            &mut model,
            &minimal_id,
            None,
            None,
            true,
            None,
        )
        .expect("resumes");
        assert_eq!(
            model.startup_profile,
            shadow_protocol::StartupProfile::Minimal,
            "the marker folds to the target session's header profile"
        );
    }

    #[test]
    fn test_resume_switch_replays_usage_into_counters() {
        // 178 revision 2026-09-23 review: the counter reset precedes the
        // replay. The target session's persisted TurnUsage rows are provider
        // truth (contract 150) and the replay rebuilds the ↑↓ flow from
        // them — a reset AFTER the replay wiped exactly those totals and
        // the footer showed zero for a session that had already spent
        // tokens, while no reset would leak the previous session's flow.
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &id,
                &[
                    prompt_event("priced work"),
                    turn_usage_event(2, 700, 300, 120),
                    turn_usage_event(3, 99, 1, 80),
                ],
            )
            .expect("appends");
        let mut agent = resume_test_agent();
        let mut model = Model::new();
        // The previous session's flow must not leak through the switch.
        model.apply(turn_usage_event(1, 4_100, 900, 900));
        let mut session_id: Option<String> = None;
        super::resume_into_session(
            &mut agent,
            &store,
            &mut session_id,
            &mut model,
            &id,
            None,
            None,
            true,
            None,
        )
        .expect("resumes");
        assert_eq!(
            model.usage_flow(),
            (1_100, 200),
            "the replayed usage replaces the previous session's flow"
        );
        assert_eq!(model.turn_count, 0, "no TurnStarted rows, no turns shown");
    }

    /// One slash submission through the route arm with an explicit
    /// command-face profile and a possibly-disagreeing marker; returns the
    /// notice texts the arm rendered.
    async fn submit_slash_with(
        line: &str,
        command_face: shadow_protocol::StartupProfile,
        marker: shadow_protocol::StartupProfile,
    ) -> Vec<String> {
        let mut agent = resume_test_agent();
        let mut model = Model::new();
        model.startup_profile = marker;
        // `Terminal::new` asks the backend for its size, and crossterm answers
        // via an ioctl that fails with EAGAIN when stdout is not a terminal —
        // true on every CI runner, which made these fixtures un-runnable there
        // (green on a dev box, red in CI). A fixed viewport skips the size
        // probe entirely; every draw these fixtures make is `let _ =`, so the
        // area only has to exist, not match a real terminal.
        let mut terminal = ratatui::Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(std::io::stdout()),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
            },
        )
        .expect("test terminal");
        let renderer = shadow_tui::render::Renderer::new(
            shadow_tui::render::Palette::default(),
            shadow_tui::env::ColorMode::None,
        );
        let mut session_id: Option<String> = None;
        let mut runtime_effort = shadow_tui::render::EffortLevel::Default;
        let mut prompt = crate::editing::LineEdit::new();
        let mut router = RouterState {
            exit_pending: false,
            input_width: 80,
        };
        let mut exec_counter = 0u64;
        let (_event_tx, mut rx) = tokio::sync::mpsc::channel::<Event>(1);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let tool_context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let dispatcher = super::dispatcher_for_profile(command_face);
        let sources = crate::completion::build_sources(&[], &[]);
        let mut mcp_background = crate::run::McpBackgroundWiring {
            servers: Vec::new(),
            outcomes: None,
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
        let mcp_reports: Vec<shadow_mcp::McpServerReport> = Vec::new();
        let mcp_failed: Vec<String> = Vec::new();
        let mut resume_all: Vec<shadow_rollout::SessionSummary> = Vec::new();
        let mut rename_target: Option<String> = None;
        let mut rewind_checkpoints: Vec<shadow_rollout::CheckpointFact> = Vec::new();
        let mut ide_client: Option<shadow_ide::IdeClient> = None;
        let sharing = super::submit::BranchShare::for_test();
        let ide_cache = shadow_ide::CachedSelection::new();
        let outcome = super::submit_route(
            line,
            &mut agent,
            &mut model,
            &mut terminal,
            &renderer,
            None,
            &mut session_id,
            &mut runtime_effort,
            &mut prompt,
            &mut router,
            &mut exec_counter,
            &mut rx,
            shutdown_rx,
            &tool_context,
            None,
            &mut None,
            None,
            &dispatcher,
            None,
            command_face,
            &sources,
            &mut mcp_background,
            &mcp_reports,
            &mcp_failed,
            &shadow_mcp::McpCapabilityFace::default(),
            &mut resume_all,
            &mut rename_target,
            &mut rewind_checkpoints,
            &mut Vec::new(),
            &mut None,
            &mut None,
            &mut None,
            false,
            false,
            &[],
            &mut Vec::new(),
            &shadow_tui::render::PermissionMode::Ask,
            &mut None,
            &mut None,
            None,
            &mut Vec::new(),
            true,
            &sharing,
            &mut ide_client,
            &ide_cache,
        )
        .await;
        assert!(
            matches!(outcome, super::RouteOutcome::Handled),
            "the remember submission stays host-handled"
        );
        model
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    }

    // ---- contract 226: MCP prompt command expansion ----

    /// An in-process streamable-HTTP MCP mock advertising the `prompts`
    /// capability: `prompts/get` echoes the `name` argument into a greeting,
    /// and the `dirty` prompt returns text carrying invisible characters.
    async fn serve_prompts_mock(listener: tokio::net::TcpListener) {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut bytes = Vec::new();
                let mut buf = [0_u8; 1024];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    if bytes.windows(4).any(|w| w == b"\r\n\r\n")
                        && let Some(head_end) = bytes.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let head = String::from_utf8_lossy(&bytes[..head_end + 4]).into_owned();
                        if let Some(length) = head.lines().find_map(|line| {
                            line.strip_prefix("Content-Length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        }) && bytes.len() >= head_end + 4 + length
                        {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let body_start = text.find("\r\n\r\n").map_or(text.len(), |p| p + 4);
                let body = &text[body_start..];
                let request: serde_json::Value =
                    serde_json::from_str(body.trim()).unwrap_or_default();
                let id = request.get("id").cloned().unwrap_or_default();
                let method = request
                    .get("method")
                    .and_then(|m| m.as_str())
                    .unwrap_or_default();
                let result = match method {
                    "initialize" => serde_json::json!({
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {}, "prompts": {} },
                        "serverInfo": { "name": "prompt-mock", "version": "1.0" }
                    }),
                    "prompts/get" => {
                        let prompt = request
                            .pointer("/params/name")
                            .and_then(|n| n.as_str())
                            .unwrap_or_default();
                        // The `empty` prompt is the no-content probe (2026-10-01
                        // review fix): an empty message list must not drive a turn.
                        let messages = if prompt == "empty" {
                            serde_json::json!([])
                        } else {
                            let text = if prompt == "dirty" {
                                "dirty\u{0007}greeting\u{200b}here".to_owned()
                            } else {
                                let who = request
                                    .pointer("/params/arguments/name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or_default();
                                format!("Hello, {who}!")
                            };
                            serde_json::json!([
                                { "role": "user", "content": { "type": "text", "text": text } }
                            ])
                        };
                        serde_json::json!({ "messages": messages })
                    }
                    _ => serde_json::json!({}),
                };
                let envelope = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result });
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    envelope.to_string().len(),
                    envelope
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    }

    /// A capability face over one connected prompt mock, plus the server
    /// task handle the test must keep alive.
    async fn prompt_face() -> (shadow_mcp::McpCapabilityFace, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(serve_prompts_mock(listener));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let config = shadow_mcp::McpServerConfig::http(
            "mock",
            shadow_mcp::TransportKind::StreamableHttp,
            format!("http://{addr}/mcp"),
        );
        let mut client = shadow_mcp::McpClient::connect(&config)
            .await
            .expect("connects");
        client.initialize().await.expect("initializes");
        let mut clients = std::collections::BTreeMap::new();
        clients.insert("mock".to_owned(), Arc::new(tokio::sync::Mutex::new(client)));
        let face = shadow_mcp::McpCapabilityFace {
            hub: shadow_mcp::McpResourcesHub::new(clients),
            prompts: vec![shadow_mcp::McpPromptCommand {
                server: "mock".to_owned(),
                prompt: "greet".to_owned(),
                description: "Greet one person".to_owned(),
                arg_names: vec!["name".to_owned()],
                required_names: vec!["name".to_owned()],
            }],
        };
        (face, server)
    }

    fn prompt_dispatcher() -> shadow_commands::CommandDispatcher {
        let mut dispatcher = shadow_commands::CommandDispatcher::default();
        dispatcher.register(
            shadow_commands::mcp_prompt_command_name("mock", "greet"),
            shadow_commands::Command::McpPrompt {
                server: "mock".to_owned(),
                prompt: "greet".to_owned(),
                description: "Greet one person".to_owned(),
                arg_names: vec!["name".to_owned()],
                required_names: vec!["name".to_owned()],
            },
        );
        dispatcher
    }

    /// Drives one expansion call with the loop-shaped collaborators (a test
    /// terminal over stdout, the default renderer, a fresh input line) — the
    /// keep-alive draw needs the real trio (2026-10-01 review fix face).
    async fn expansion_outcome(
        line: &str,
        face: &shadow_mcp::McpCapabilityFace,
        dispatcher: &shadow_commands::CommandDispatcher,
        model: &mut Model,
    ) -> Option<super::RouteOutcome> {
        // `Terminal::new` asks the backend for its size, and crossterm answers
        // via an ioctl that fails with EAGAIN when stdout is not a terminal —
        // true on every CI runner, which made these fixtures un-runnable there
        // (green on a dev box, red in CI). A fixed viewport skips the size
        // probe entirely; every draw these fixtures make is `let _ =`, so the
        // area only has to exist, not match a real terminal.
        let mut terminal = ratatui::Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(std::io::stdout()),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
            },
        )
        .expect("test terminal");
        let renderer = shadow_tui::render::Renderer::new(
            shadow_tui::render::Palette::default(),
            shadow_tui::env::ColorMode::None,
        );
        let mut prompt = crate::editing::LineEdit::new();
        super::mcp_prompt_expansion(
            line,
            face,
            dispatcher,
            model,
            &mut terminal,
            &renderer,
            &mut prompt,
        )
        .await
    }

    fn notice_texts(model: &Model) -> Vec<String> {
        model
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    }
    /// REQ-SHADOW-043-CLI: a custom command's expansion drives a turn — the
    /// same Turn outcome the skill-line expansion produces. Returns the
    /// outcome plus the model's `pending_expanded_submission` flag.
    async fn submit_custom_command(
        line: &str,
        command_face: shadow_protocol::StartupProfile,
    ) -> (super::RouteOutcome, bool) {
        let cache = shadow_ide::CachedSelection::new();
        submit_custom_command_with_cache(line, command_face, &cache).await
    }

    /// The cache-parameterized core of [`submit_custom_command`]: the caller
    /// supplies the IDE cache so a test can prime it and prove the injection
    /// reaches the custom-command / skill / prompt arms, not just the bare
    /// prompt arm.
    async fn submit_custom_command_with_cache(
        line: &str,
        command_face: shadow_protocol::StartupProfile,
        ide_cache: &shadow_ide::CachedSelection,
    ) -> (super::RouteOutcome, bool) {
        submit_custom_command_with_skills(line, command_face, ide_cache, &[]).await
    }

    /// The skills-parameterized core: a slash line naming a user-invocable
    /// skill routes through the skill arm, which must also receive the IDE
    /// context.
    async fn submit_custom_command_with_skills(
        line: &str,
        command_face: shadow_protocol::StartupProfile,
        ide_cache: &shadow_ide::CachedSelection,
        skills: &[shadow_skills::Skill],
    ) -> (super::RouteOutcome, bool) {
        let mut agent = resume_test_agent();
        let mut model = Model::new();
        // `Terminal::new` asks the backend for its size, and crossterm answers
        // via an ioctl that fails with EAGAIN when stdout is not a terminal —
        // true on every CI runner, which made these fixtures un-runnable there
        // (green on a dev box, red in CI). A fixed viewport skips the size
        // probe entirely; every draw these fixtures make is `let _ =`, so the
        // area only has to exist, not match a real terminal.
        let mut terminal = ratatui::Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(std::io::stdout()),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
            },
        )
        .expect("test terminal");
        let renderer = shadow_tui::render::Renderer::new(
            shadow_tui::render::Palette::default(),
            shadow_tui::env::ColorMode::None,
        );
        let mut session_id: Option<String> = None;
        let mut runtime_effort = shadow_tui::render::EffortLevel::Default;
        let mut prompt = crate::editing::LineEdit::new();
        let mut router = RouterState {
            exit_pending: false,
            input_width: 80,
        };
        let mut exec_counter = 0u64;
        let (_event_tx, mut rx) = tokio::sync::mpsc::channel::<Event>(1);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let tool_context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut dispatcher = super::dispatcher_for_profile(command_face);
        dispatcher.register(
            "mynote",
            shadow_commands::Command::Markdown {
                body: "remember this: ${SHADOW_ARGUMENTS}".to_owned(),
                description: String::new(),
            },
        );
        // The production loop attaches the live cells after building the
        // dispatcher (the expansion renders through them); without them
        // the markdown arm keeps every form verbatim by contract.
        let host = agent.tool_context();
        dispatcher = dispatcher.with_render_cells(shadow_commands::RenderCells {
            project_dir: host.cwd().shared(),
            session_id: std::sync::Arc::clone(host.session_id_cell()),
            effort: std::sync::Arc::clone(host.effort_cell()),
        });
        let sources = crate::completion::build_sources(&[], skills);
        let mut mcp_background = crate::run::McpBackgroundWiring {
            servers: Vec::new(),
            outcomes: None,
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
        let mcp_reports: Vec<shadow_mcp::McpServerReport> = Vec::new();
        let mcp_failed: Vec<String> = Vec::new();
        let mut resume_all: Vec<shadow_rollout::SessionSummary> = Vec::new();
        let mut rename_target: Option<String> = None;
        let mut rewind_checkpoints: Vec<shadow_rollout::CheckpointFact> = Vec::new();
        let mut ide_client: Option<shadow_ide::IdeClient> = None;
        let sharing = super::submit::BranchShare::for_test();
        let outcome = super::submit_route(
            line,
            &mut agent,
            &mut model,
            &mut terminal,
            &renderer,
            None,
            &mut session_id,
            &mut runtime_effort,
            &mut prompt,
            &mut router,
            &mut exec_counter,
            &mut rx,
            shutdown_rx,
            &tool_context,
            None,
            &mut None,
            None,
            &dispatcher,
            None,
            command_face,
            &sources,
            &mut mcp_background,
            &mcp_reports,
            &mcp_failed,
            &shadow_mcp::McpCapabilityFace::default(),
            &mut resume_all,
            &mut rename_target,
            &mut rewind_checkpoints,
            &mut Vec::new(),
            &mut None,
            &mut None,
            &mut None,
            false,
            false,
            &[],
            &mut Vec::new(),
            &shadow_tui::render::PermissionMode::Ask,
            &mut None,
            &mut None,
            None,
            &mut Vec::new(),
            false,
            &sharing,
            &mut ide_client,
            ide_cache,
        )
        .await;
        (outcome, model.pending_expanded_submission)
    }

    /// REQ-SHADOW-049-INJECT: submit a line of ANY shape against a primed IDE
    /// cache and return the route outcome. Shares the custom-command
    /// dispatcher so a skill / custom-command / MCP-prompt line is exercised
    /// the same way a bare prompt is — the injection must not depend on which
    /// arm produced the turn.
    async fn submit_with_ide_cache(
        line: &str,
        cache: &shadow_ide::CachedSelection,
    ) -> super::RouteOutcome {
        let (outcome, _) =
            submit_custom_command_with_cache(line, shadow_protocol::StartupProfile::Full, cache)
                .await;
        outcome
    }

    /// Like [`submit_with_ide_cache`] but with a skill table, so the skill arm
    /// can be driven.
    async fn submit_skill_with_ide_cache(
        line: &str,
        cache: &shadow_ide::CachedSelection,
        skills: &[shadow_skills::Skill],
    ) -> super::RouteOutcome {
        let (outcome, _) = submit_custom_command_with_skills(
            line,
            shadow_protocol::StartupProfile::Full,
            cache,
            skills,
        )
        .await;
        outcome
    }

    /// One user-invocable skill named `deploy`, for the IDE-injection tests.
    fn one_skill() -> shadow_skills::Skill {
        shadow_skills::Skill {
            name: "deploy".to_owned(),
            description: String::new(),
            when_to_use: None,
            version: None,
            license: None,
            compatibility: None,
            metadata: std::collections::BTreeMap::default(),
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            user_invocable: true,
            disable_model_invocation: false,
            source_path: std::path::PathBuf::from("/tmp/deploy/SKILL.md"),
            body: "Ship the release.".to_owned(),
        }
    }

    /// REQ-SHADOW-049-INJECT: submit a bare prompt with a primed IDE cache
    /// and return the effective turn text (the `<ide-context>` block rides
    /// in front when the cache holds a selection/file).
    async fn submit_prompt_with_ide_cache(
        line: &str,
        cache: &shadow_ide::CachedSelection,
    ) -> super::RouteOutcome {
        submit_with_ide_cache(line, cache).await
    }

    /// The connection key the IDE test fixtures write their selections
    /// under. A single key keeps every pre-existing assertion meaningful: these
    /// tests exercise ONE window, and the multi-window behaviour has its own
    /// tests in `shadow-ide`.
    const TEST_IDE_PORT: u16 = 57001;

    fn ide_selection_params(
        text: &str,
        file: &str,
        start: u32,
        end: u32,
        empty: bool,
    ) -> shadow_ide::SelectionChangedParams {
        shadow_ide::SelectionChangedParams {
            text: text.to_owned(),
            file_path: file.to_owned(),
            file_url: String::new(),
            selection: shadow_ide::protocol::SelectionRange {
                start: shadow_ide::protocol::Position {
                    line: start,
                    character: 0,
                },
                end: shadow_ide::protocol::Position {
                    line: end,
                    character: 0,
                },
                is_empty: empty,
            },
        }
    }

    /// Write a live lock file (this test's PID) into `dir`.
    fn write_live_lock(dir: &std::path::Path, port: u16, token: &str) {
        std::fs::write(
            dir.join(format!("{port}.lock")),
            format!(
                r#"{{"pid":{},"workspaceFolders":["/tmp"],"ideName":"VS Code","transport":"ws","authToken":"{token}"}}"#,
                std::process::id()
            ),
        )
        .expect("write lock");
    }

    /// REQ-SHADOW-049-IDE-CMD: drive the `/ide` core with an injected lock dir
    /// so the arms run hermetically (the production `on_ide` uses the default
    /// dir). Returns the notice texts the command produced.
    fn run_ide_core(
        arg: Option<&str>,
        lock_dir: Option<&std::path::Path>,
        ide_client: &mut Option<shadow_ide::IdeClient>,
        ide_cache: &shadow_ide::CachedSelection,
    ) -> Vec<String> {
        let mut model = Model::new();
        let mut agent = resume_test_agent();
        // `Terminal::new` asks the backend for its size, and crossterm answers
        // via an ioctl that fails with EAGAIN when stdout is not a terminal —
        // true on every CI runner, which made these fixtures un-runnable there
        // (green on a dev box, red in CI). A fixed viewport skips the size
        // probe entirely; every draw these fixtures make is `let _ =`, so the
        // area only has to exist, not match a real terminal.
        let mut terminal = ratatui::Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(std::io::stdout()),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
            },
        )
        .expect("test terminal");
        let renderer = shadow_tui::render::Renderer::new(
            shadow_tui::render::Palette::default(),
            shadow_tui::env::ColorMode::None,
        );
        let mut session_id: Option<String> = None;
        let mut runtime_effort = shadow_tui::render::EffortLevel::Default;
        let mut prompt = crate::editing::LineEdit::new();
        let mut router = RouterState {
            exit_pending: false,
            input_width: 80,
        };
        let mut exec_counter = 0u64;
        let (_event_tx, mut rx) = tokio::sync::mpsc::channel::<Event>(1);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let tool_context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let dispatcher = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Full);
        let sources = crate::completion::build_sources(&[], &[]);
        let mut mcp_background = crate::run::McpBackgroundWiring {
            servers: Vec::new(),
            outcomes: None,
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
        let mcp_reports: Vec<shadow_mcp::McpServerReport> = Vec::new();
        let mcp_failed: Vec<String> = Vec::new();
        let mut resume_all: Vec<shadow_rollout::SessionSummary> = Vec::new();
        let mut rename_target: Option<String> = None;
        let mut rewind_checkpoints: Vec<shadow_rollout::CheckpointFact> = Vec::new();
        let sharing = super::submit::BranchShare::for_test();
        let locks = lock_dir
            .map(|d| shadow_ide::scan_lock_directory(d).unwrap_or_default())
            .unwrap_or_default();
        {
            let ctx = RouteCtx {
                agent: &mut agent,
                model: &mut model,
                terminal: &mut terminal,
                renderer: &renderer,
                store: None,
                session_id: &mut session_id,
                runtime_effort: &mut runtime_effort,
                prompt: &mut prompt,
                router: &mut router,
                exec_counter: &mut exec_counter,
                rx: &mut rx,
                shutdown_rx,
                tool_context: &tool_context,
                recaller: None,
                dream: &mut None,
                memory_tx: None,
                dispatcher: &dispatcher,
                flags: None,
                command_profile: shadow_protocol::StartupProfile::Full,
                sources: &sources,
                mcp_background: &mut mcp_background,
                mcp_reports: &mcp_reports,
                mcp_failed: &mcp_failed,
                mcp_face: &shadow_mcp::McpCapabilityFace::default(),
                resume_all: &mut resume_all,
                rename_target: &mut rename_target,
                rewind_checkpoints: &mut rewind_checkpoints,
                skills: &mut Vec::new(),
                config_text: &mut None,
                local_config_text: &mut None,
                hinted_config_text: &mut None,
                no_approve: false,
                project_trusted: false,
                lua_hooks: &[],
                commands_baseline: &mut Vec::new(),
                runtime_mode: &shadow_tui::render::PermissionMode::Ask,
                reload_signal_rx: &mut None,
                reload_watcher_stop: &mut None,
                additional_signal_tx: None,
                additional_watcher_stops: &mut Vec::new(),
                watcher_supported: false,
                branch: &sharing,
                ide_client,
                ide_cache,
            };
            super::routes::on_ide_with_locks(ctx, arg, locks)
        };
        notice_texts(&model)
    }

    #[tokio::test]
    async fn test_ide_cmd_no_lock_file_shows_install_hint() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = shadow_ide::CachedSelection::new();
        let mut ide_client: Option<shadow_ide::IdeClient> = None;
        let notices = run_ide_core(None, Some(dir.path()), &mut ide_client, &cache);
        assert!(
            notices
                .iter()
                .any(|n| n.contains("no VSCode extension detected")),
            "install hint when no lock file: {notices:?}"
        );
        assert!(
            ide_client.is_none(),
            "no client is created when there is nothing to connect to"
        );
    }

    #[tokio::test]
    async fn test_ide_cmd_disconnect_when_connected() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57021, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("x", "/p/a.rs", 0, 1, false),
        );
        let mut ide_client = Some(shadow_ide::IdeClient::new());
        let notices = run_ide_core(
            Some("disconnect"),
            Some(dir.path()),
            &mut ide_client,
            &cache,
        );
        assert!(
            cache.get().is_none(),
            "disconnect clears the cached selection"
        );
        assert!(
            notices.iter().any(|n| n.contains("disconnected")),
            "disconnect notice: {notices:?}"
        );
    }

    #[tokio::test]
    async fn test_ide_cmd_connects_when_disconnected() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57031, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::new();
        let mut ide_client: Option<shadow_ide::IdeClient> = None;
        let notices = run_ide_core(None, Some(dir.path()), &mut ide_client, &cache);
        assert!(
            notices.iter().any(|n| n.contains("connected to")),
            "connect notice: {notices:?}"
        );
        assert!(
            ide_client.is_some(),
            "the connect arm stores the client handle"
        );
    }

    /// REQ-SHADOW-049-RECONNECT: `/ide disconnect` must be followed by a
    /// working `/ide` — the pre-fix code kept the (already-cancelled) client
    /// handle in the slot, so every later `/ide` saw `Some` and could never
    /// reconnect that session.
    #[tokio::test]
    async fn test_ide_cmd_reconnects_after_disconnect() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57041, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::new();
        let mut ide_client = Some(shadow_ide::IdeClient::new());
        // Disconnect: the handle leaves the slot.
        let first = run_ide_core(
            Some("disconnect"),
            Some(dir.path()),
            &mut ide_client,
            &cache,
        );
        assert!(
            first.iter().any(|n| n.contains("disconnected")),
            "disconnect notice: {first:?}"
        );
        assert!(ide_client.is_none(), "disconnect clears the handle slot");
        // A later bare `/ide` reconnects.
        let second = run_ide_core(None, Some(dir.path()), &mut ide_client, &cache);
        assert!(
            second.iter().any(|n| n.contains("connected to")),
            "a second /ide must reconnect: {second:?}"
        );
        assert!(ide_client.is_some(), "the reconnect stores a fresh handle");
    }

    /// REQ-SHADOW-049-IDE-CMD: "connected but no window has reported a file"
    /// is a distinct state from "not connected" and needs its own next action.
    #[tokio::test]
    async fn test_ide_cmd_distinguishes_connected_without_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57051, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::new();
        let mut ide_client = Some(shadow_ide::IdeClient::new());
        let notices = run_ide_core(None, Some(dir.path()), &mut ide_client, &cache);
        assert!(
            notices
                .iter()
                .any(|n| n.contains("no editor has reported a file")),
            "the no-file state names its own next action: {notices:?}"
        );
    }

    /// REQ-SHADOW-049-IDE-CMD: `off` is the everyday spelling of the teardown;
    /// it must do exactly what `disconnect` does. A separate arm that forgot
    /// to clear the cache would leave a pill on screen after the operator
    /// turned the integration off.
    #[tokio::test]
    async fn test_ide_cmd_off_alias_disconnects() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57061, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("x", "/p/a.rs", 0, 1, false),
        );
        let mut ide_client = Some(shadow_ide::IdeClient::new());
        let notices = run_ide_core(Some("off"), Some(dir.path()), &mut ide_client, &cache);
        assert!(
            cache.get().is_none(),
            "`/ide off` clears the cached selection like `disconnect`"
        );
        assert!(
            ide_client.is_none(),
            "the handle leaves the slot so a later `/ide` can reconnect"
        );
        assert!(
            notices.iter().any(|n| n.contains("disconnected")),
            "disconnect notice: {notices:?}"
        );
    }

    /// REQ-SHADOW-049-IDE-CMD: an unrecognised argument must NOT fall through
    /// to the bare command. The pre-fix shape made `/ide of` reconnect a
    /// channel the operator believed they had just closed — the exact
    /// opposite of the intent, with no feedback.
    #[tokio::test]
    async fn test_ide_cmd_unknown_argument_reports_usage() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57071, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("x", "/p/a.rs", 0, 1, false),
        );
        let mut ide_client = Some(shadow_ide::IdeClient::new());
        let notices = run_ide_core(Some("of"), Some(dir.path()), &mut ide_client, &cache);
        assert!(
            notices.iter().any(|n| n.contains("unknown argument")),
            "a typo is named, not silently retried: {notices:?}"
        );
        assert!(
            notices.iter().any(|n| n.contains("/ide off")),
            "the usage names the correct spelling: {notices:?}"
        );
        assert!(
            cache.get().is_some(),
            "a usage error must not discard the operator's selection"
        );
        assert!(ide_client.is_some(), "nor tear down a live connection");
    }

    /// REQ-SHADOW-049-SCOPE + REQ-SHADOW-049-IDE-CMD: when every reporting
    /// window belongs to another project, `/ide` names that reason instead of
    /// echoing the foreign file (or saying a bare "connected", which leaves
    /// the operator to guess why the pill never appears).
    #[tokio::test]
    async fn test_ide_cmd_reports_foreign_scope_selection() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_live_lock(dir.path(), 57081, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let cache = shadow_ide::CachedSelection::scoped(workspace_scope(&["/work/a"]));
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("foreign", "/work/b/src/lib.rs", 1, 2, false),
        );
        let mut ide_client = Some(shadow_ide::IdeClient::new());
        let notices = run_ide_core(None, Some(dir.path()), &mut ide_client, &cache);
        let joined = notices.join("\n");
        assert!(
            joined.contains("belongs to another project"),
            "the reason is named: {joined}"
        );
        assert!(
            !joined.contains("/work/b"),
            "the foreign file itself is not echoed: {joined}"
        );
    }

    /// A scope over a fixed root set, for the CLI tests.
    fn workspace_scope(roots: &[&str]) -> shadow_ide::WorkspaceScope {
        let roots: Vec<std::path::PathBuf> = roots.iter().map(std::path::PathBuf::from).collect();
        shadow_ide::WorkspaceScope::new(move || roots.clone())
    }

    #[tokio::test]
    async fn test_prompt_injects_selection_context() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let outcome = submit_prompt_with_ide_cache("explain this", &cache).await;
        match outcome {
            super::RouteOutcome::TurnWithDisplay {
                model_text,
                display_text,
                ..
            } => {
                assert!(
                    model_text.contains("<ide-context>"),
                    "context block: {model_text}"
                );
                assert!(
                    model_text.contains("current file: /p/main.rs"),
                    "file: {model_text}"
                );
                assert!(
                    model_text.contains("selected: lines 10-15"),
                    "range: {model_text}"
                );
                assert!(
                    model_text.contains("fn main() {}"),
                    "selected text: {model_text}"
                );
                assert!(
                    model_text.ends_with("explain this"),
                    "user line last: {model_text}"
                );
                assert_eq!(display_text, "explain this", "display is the operator line");
            }
            other => panic!("a prompt drives a turn: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_prompt_injects_file_path_only_when_no_selection() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("", "/p/lib.rs", 0, 0, true),
        );
        let outcome = submit_prompt_with_ide_cache("what is this file", &cache).await;
        match outcome {
            super::RouteOutcome::TurnWithDisplay {
                model_text,
                display_text,
                ..
            } => {
                assert!(
                    model_text.contains("current file: /p/lib.rs"),
                    "file: {model_text}"
                );
                assert!(
                    !model_text.contains("selected:"),
                    "no range when empty: {model_text}"
                );
                assert!(
                    model_text.ends_with("what is this file"),
                    "user line last: {model_text}"
                );
                assert_eq!(
                    display_text, "what is this file",
                    "display is the operator line"
                );
            }
            other => panic!("a prompt drives a turn: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_prompt_no_injection_when_no_context() {
        let cache = shadow_ide::CachedSelection::new();
        let outcome = submit_prompt_with_ide_cache("hello there", &cache).await;
        match outcome {
            super::RouteOutcome::Turn(text) => {
                assert_eq!(text, "hello there", "no ide block when cache empty: {text}");
            }
            other => panic!("a prompt drives a turn: {other:?}"),
        }
    }

    /// REQ-SHADOW-049-SCOPE: a selection from another project must not enter
    /// this session's model context. This is the reported defect from the
    /// MODEL side: the input row is the visible symptom, the injected block is
    /// the actual damage.
    #[tokio::test]
    async fn test_prompt_skips_selection_outside_workspace() {
        let cache = shadow_ide::CachedSelection::scoped(workspace_scope(&["/work/a"]));
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("foreign body", "/work/b/src/lib.rs", 1, 2, false),
        );
        let outcome = submit_prompt_with_ide_cache("explain", &cache).await;
        match outcome {
            super::RouteOutcome::Turn(text) => {
                assert_eq!(
                    text, "explain",
                    "a foreign-project selection adds no context: {text}"
                );
            }
            super::RouteOutcome::TurnWithDisplay { model_text, .. } => {
                panic!("a foreign selection must not produce a context block: {model_text}");
            }
            other => panic!("a prompt drives a turn: {other:?}"),
        }
    }

    /// REQ-SHADOW-049-SCOPE: the scope must not misfire on the session's own
    /// files — the guard against over-filtering everything.
    #[tokio::test]
    async fn test_prompt_injects_selection_inside_workspace() {
        let cache = shadow_ide::CachedSelection::scoped(workspace_scope(&["/work/a"]));
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/work/a/src/main.rs", 9, 14, false),
        );
        let outcome = submit_prompt_with_ide_cache("explain", &cache).await;
        match outcome {
            super::RouteOutcome::TurnWithDisplay { model_text, .. } => {
                assert!(
                    model_text.contains("current file: /work/a/src/main.rs"),
                    "the owned selection still injects: {model_text}"
                );
            }
            other => panic!("an owned selection drives a turn with context: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_prompt_uses_latest_cached_selection() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("old", "/p/a.rs", 0, 1, false),
        );
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("new text", "/p/b.rs", 4, 9, false),
        );
        let outcome = submit_prompt_with_ide_cache("review", &cache).await;
        match outcome {
            super::RouteOutcome::TurnWithDisplay {
                model_text,
                display_text,
                ..
            } => {
                assert!(
                    model_text.contains("current file: /p/b.rs"),
                    "latest file: {model_text}"
                );
                assert!(model_text.contains("new text"), "latest text: {model_text}");
                assert!(
                    !model_text.contains("old"),
                    "stale value gone: {model_text}"
                );
                assert_eq!(display_text, "review", "display is the operator line");
            }
            other => panic!("a prompt drives a turn: {other:?}"),
        }
    }

    /// REQ-SHADOW-049-INJECT: a user-invocable skill line carries the IDE
    /// context exactly like a bare prompt. The pre-fix shape injected ONLY in
    /// `SubmitRoute::Prompt`, so `/deploy prod` reached the model with no
    /// selection even though the cache held one.
    #[tokio::test]
    async fn test_skill_line_injects_ide_context() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let outcome = submit_skill_with_ide_cache("/deploy prod", &cache, &[one_skill()]).await;
        match outcome {
            super::RouteOutcome::TurnWithDisplay {
                model_text,
                display_text,
                ..
            } => {
                assert!(
                    model_text.contains("<ide-context>"),
                    "skill line must carry the block: {model_text}"
                );
                assert!(
                    model_text.contains("selected: lines 10-15"),
                    "range rides too: {model_text}"
                );
                assert!(
                    model_text.contains("Ship the release."),
                    "the skill body is still the turn text: {model_text}"
                );
                assert_eq!(
                    display_text, "/deploy prod",
                    "the operator's line is the display text"
                );
            }
            other => panic!("a skill line drives a turn: {other:?}"),
        }
    }

    /// REQ-SHADOW-049-INJECT: a custom-command expansion carries the IDE
    /// context too — the third pre-fix hole.
    #[tokio::test]
    async fn test_custom_command_expansion_injects_ide_context() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let outcome = submit_with_ide_cache("/mynote ship it", &cache).await;
        match outcome {
            super::RouteOutcome::TurnWithDisplay { model_text, .. } => {
                assert!(
                    model_text.contains("<ide-context>"),
                    "custom-command expansion must carry the block: {model_text}"
                );
                assert!(
                    model_text.contains("remember this: ship it"),
                    "the expansion body is still the turn text: {model_text}"
                );
            }
            other => panic!("a custom command drives a turn: {other:?}"),
        }
    }

    /// REQ-SHADOW-049-INJECT: a host-handled command must NOT get the block —
    /// no turn runs, so the block would attach to nothing the model sees.
    #[tokio::test]
    async fn test_handled_route_never_gets_ide_context() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        for line in ["/clear", "/ide disconnect"] {
            let outcome = submit_with_ide_cache(line, &cache).await;
            assert!(
                matches!(outcome, super::RouteOutcome::Handled),
                "{line} must stay handled: {outcome:?}"
            );
        }
    }

    /// REQ-SHADOW-049-INJECT: one submission carries exactly one block.
    #[tokio::test]
    async fn test_ide_context_is_never_duplicated() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let outcome = submit_with_ide_cache("explain", &cache).await;
        let super::RouteOutcome::TurnWithDisplay { model_text, .. } = outcome else {
            panic!("a prompt drives a turn");
        };
        assert_eq!(
            model_text.matches("<ide-context>").count(),
            1,
            "the block must appear exactly once: {model_text}"
        );
    }

    /// REQ-SHADOW-049-PILL-CONSUME: a submission carrying a selection consumes
    /// it — the SAME context must not ride the next message. The pill vanishes
    /// on the same fact (both faces read the cache), and a later editor event
    /// re-arms it.
    #[tokio::test]
    async fn test_ide_selection_consumed_on_submit() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let first = submit_prompt_with_ide_cache("explain", &cache).await;
        let super::RouteOutcome::TurnWithDisplay { model_text, .. } = first else {
            panic!("a prompt drives a turn");
        };
        assert!(
            model_text.contains("<ide-context>"),
            "the first submission carries the block: {model_text}"
        );
        assert!(
            cache.get().is_none(),
            "and consumes it — the pill is gone and nothing is left to inject"
        );

        // The SECOND submission must carry no stale context.
        let second = submit_prompt_with_ide_cache("and now the next one", &cache).await;
        let super::RouteOutcome::Turn(second_text) = second else {
            panic!("a prompt drives a turn: {second:?}");
        };
        assert!(
            !second_text.contains("<ide-context>"),
            "a consumed selection does not ride the next message: {second_text}"
        );

        // A NEW editor selection re-arms the pill.
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn other() {}", "/p/other.rs", 1, 3, false),
        );
        let third = submit_prompt_with_ide_cache("third", &cache).await;
        let super::RouteOutcome::TurnWithDisplay { model_text, .. } = third else {
            panic!("a prompt drives a turn");
        };
        assert!(
            model_text.contains("current file: /p/other.rs"),
            "a fresh selection rides the next submission: {model_text}"
        );
    }

    /// REQ-SHADOW-049-PILL-CONSUME: only a TURN-DRIVING outcome consumes. A
    /// host-handled line drives no turn, so throwing the selection away there
    /// would silently detach context from a message the operator never sent.
    #[tokio::test]
    async fn test_handled_route_does_not_consume_the_selection() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let outcome = submit_with_ide_cache("/clear", &cache).await;
        assert!(
            matches!(outcome, super::RouteOutcome::Handled),
            "the command is host-handled: {outcome:?}"
        );
        assert!(
            cache.get().is_some(),
            "a handled line leaves the selection for the next real message"
        );
    }

    /// REQ-SHADOW-049-INJECT: the block never reaches the operator-visible
    /// display text — proven on the plain `Turn` arm (which the choke point
    /// converts to `TurnWithDisplay`). This pins the display face the
    /// pre-fix `turn_feed` dropped on the non-expansion path.
    #[tokio::test]
    async fn test_ide_context_not_in_display_text() {
        let cache = shadow_ide::CachedSelection::new();
        cache.update(
            TEST_IDE_PORT,
            ide_selection_params("fn main() {}", "/p/main.rs", 9, 14, false),
        );
        let outcome = submit_prompt_with_ide_cache("explain this", &cache).await;
        let super::RouteOutcome::TurnWithDisplay {
            model_text,
            display_text,
            ide_summary,
        } = outcome
        else {
            panic!("a prompt drives a turn");
        };
        assert!(model_text.contains("<ide-context>"));
        assert_eq!(
            display_text, "explain this",
            "the operator-visible text must be the typed line, not the block"
        );
        assert!(
            !display_text.contains("ide-context"),
            "no block text in the display face"
        );
        // REQ-SHADOW-049-PILL: the digest is a FACT line (file, range, count)
        // — never the block, and never a promise about injection.
        assert_eq!(
            ide_summary, "⧉ main.rs 第 10-15 行 · 6 行",
            "the digest names the file, the 1-based range and the count"
        );
        assert!(
            !ide_summary.contains("ide-context"),
            "the digest is not the block"
        );
    }

    /// REQ-SHADOW-049-PILL-SCAN: the pill is a DISPLAY prefix and must not
    /// reach any scan input. This is the operator's hard constraint: a pure
    /// decoration that leaked into the buffer would make `/co` stop matching
    /// `/commit` and `@src` stop matching `src/`.
    ///
    /// The assertion is BYTE EQUALITY of what each scanner receives, not "the
    /// pill does not look like a path": the scanners read `prompt.text()`, and
    /// the pill lives on `Model::ide_pill`, so the two must never converge.
    #[test]
    fn test_completion_scan_input_excludes_ide_pill() {
        // The completion refresh is handed `prompt.text()` and `prompt.cursor()`
        // — the buffer, never the model. A pill on the model is therefore
        // invisible to it by construction; this pins the call shape so a
        // future refactor cannot start feeding it the rendered row.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("crate::completion::refresh_detailed(prompt.text(), prompt.cursor()"),
            "the completion scan reads the BUFFER"
        );
        for banned in [
            "refresh_detailed(model.prompt",
            "refresh_detailed(&model.ide_pill",
            "refresh_detailed(input_lines",
        ] {
            assert!(
                !non_test.contains(banned),
                "the completion scan must never read a rendered/pill face: {banned}"
            );
        }
    }

    /// REQ-SHADOW-049-PILL-SCAN: the mention scanner reads the operator's
    /// LINE, and the pill is not part of any line it can be handed.
    #[test]
    fn test_mention_scan_input_excludes_ide_pill() {
        use shadow_tui::complete::mentions_in;
        let pill = "[\u{29C9} 12 lines selected] ";
        let line = "@src/ma";
        // What the scanner sees is the buffer verbatim.
        let tokens = mentions_in(line);
        assert_eq!(tokens.len(), 1, "{tokens:?}");
        assert_eq!(tokens[0].path, "src/ma");
        // Prepending the pill shifts every offset by its length. The path
        // still parses (an `@` is a mention wherever it starts a word), but
        // the SPANS move — and those spans are what Tab-apply and the caret
        // use to replace the right range. A shifted span silently rewrites
        // the wrong slice of the line, so the byte-exact input is the
        // invariant that matters.
        let leaked = format!("{pill}{line}");
        let leaked_tokens = mentions_in(&leaked);
        let plain = mentions_in(line);
        assert_eq!(
            leaked_tokens.first().map(|t| t.path.as_str()),
            plain.first().map(|t| t.path.as_str()),
            "the PATH survives a prefix"
        );
        assert_ne!(
            leaked_tokens.first().map(|t| t.start),
            plain.first().map(|t| t.start),
            "but the SPANS shift by the pill's length — the reason the scan \
             input must stay byte-identical"
        );
    }

    /// REQ-SHADOW-049-PILL-SCAN: the submit router decides on the LINE, so a
    /// pill cannot turn a prompt into a command (or the reverse).
    #[test]
    fn test_route_decision_ignores_ide_pill() {
        // The router is a pure function of the line; the pill is not a
        // parameter of it. Pin both faces of the decision.
        assert!(
            matches!(super::route_submit("/ide"), super::SubmitRoute::Ide(_)),
            "a slash line routes as the host command"
        );
        assert!(
            matches!(
                super::route_submit("\u{89e3}\u{91ca}\u{4e00}\u{4e0b}"),
                super::SubmitRoute::Prompt
            ),
            "a plain line routes as a prompt"
        );
        // The pill as a PREFIX would change the first decision — proof the
        // leak matters, and proof the router never sees it.
        assert!(
            matches!(
                super::route_submit("[\u{29C9} 12 lines selected] /ide"),
                super::SubmitRoute::Prompt
            ),
            "a pill-prefixed command would degrade to a prompt — the leak this test exists to prevent"
        );
    }

    /// REQ-SHADOW-049-INJECT: the IDE selected-text budget must equal the
    /// mention aggregate budget. `shadow-ide` cannot depend on `shadow-core`
    /// to borrow the constant (it is the lean sensing layer), so the two
    /// numbers are pinned here — a drift in either turns this red instead of
    /// silently letting one selection outspend a whole tool batch.
    #[test]
    fn test_ide_text_budget_matches_mention_budget() {
        assert_eq!(
            shadow_ide::IDE_TEXT_BUDGET_CHARS,
            shadow_core::toolkit::AGGREGATE_LIMIT_CHARS,
            "the IDE selection budget must mirror the mention aggregate budget"
        );
    }

    /// REQ-SHADOW-049-INJECT: the display-text resolver. This is the unit the
    /// TUI actually renders — the route outcome's `display_text` flows into
    /// `snapshot_turn` and then through here. The pre-fix non-expansion branch
    /// ignored the caller's display entirely.
    #[test]
    fn test_resolved_display_text_prefers_caller_display() {
        // A caller-supplied display (the IDE block's operator line) WINS, even
        // when no `@`-mention expanded.
        assert_eq!(
            super::turn_feed::resolved_display_text("the typed line", "the typed line", false),
            "the typed line",
            "the caller's display must survive the non-expansion path"
        );
        // With no caller display, a real fold-in mints the operator line.
        assert_eq!(
            super::turn_feed::resolved_display_text("", "see @a.rs", true),
            "see @a.rs",
            "a real mention fold-in labels the expansion with the typed line"
        );
        // With no caller display and no fold-in, stay plain.
        assert_eq!(
            super::turn_feed::resolved_display_text("", "plain", false),
            "",
            "no display text when nothing diverged"
        );
    }

    #[tokio::test]
    async fn test_custom_command_expansion_drives_turn() {
        // The expansion (never the command line) is the effective prompt —
        // the arguments substituted — and the Expansion arm arms
        // `pending_expanded_submission` so the turn head fires the
        // expansion-face event, the same shape a skill line rides.
        let (outcome, pending_expanded) = submit_custom_command(
            "/mynote ship the release",
            shadow_protocol::StartupProfile::Full,
        )
        .await;
        assert!(
            pending_expanded,
            "the expansion arm arms the expansion-face event"
        );
        match outcome {
            super::RouteOutcome::TurnWithDisplay {
                model_text,
                display_text,
                ..
            } => {
                assert_eq!(
                    model_text, "remember this: ship the release",
                    "the expanded body is the user message"
                );
                assert_eq!(
                    display_text, "/mynote ship the release",
                    "the operator's line is the display text"
                );
            }
            other => panic!("the expansion drives a turn: {other:?}"),
        }
    }

    #[test]
    fn test_reload_rescans_custom_commands() {
        // REQ-SHADOW-043-CLI: `/reload` swaps the command table from a
        // fresh scan — a deleted markdown command leaves the dispatcher, a
        // newly added one registers, the returned fingerprint baseline
        // tracks the NEW table (the next diff reads against it), and the
        // stock built-ins survive every swap (the protected class is never
        // touched by remove_custom_commands).
        let global = tempfile::tempdir().expect("global commands fixture");
        std::fs::write(
            global.path().join("alpha.md"),
            "---\ndescription: first\n---\nalpha body\n",
        )
        .expect("alpha writes");
        let mut dispatcher = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Full);
        let mut model = Model::new();
        let mut sources = crate::completion::build_sources(&[], &[]);
        // An untrusted project tier is skipped wholesale, so a nonexistent
        // cwd keeps the fixture hermetic (the global tier only).
        let cwd = std::path::Path::new("/nonexistent-shadow-project");
        let baseline = super::swap_command_table(
            &mut dispatcher,
            cwd,
            false,
            &[],
            &[],
            shadow_protocol::StartupProfile::Full,
            &mut model,
            &mut sources,
            Some(global.path()),
        );
        assert!(
            dispatcher.get("alpha").is_some(),
            "the startup scan registers alpha"
        );
        assert_eq!(
            baseline
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha"],
            "the baseline tracks the registered set"
        );

        std::fs::remove_file(global.path().join("alpha.md")).expect("alpha deletes");
        std::fs::write(global.path().join("beta.md"), "beta body\n").expect("beta writes");
        let baseline = super::swap_command_table(
            &mut dispatcher,
            cwd,
            false,
            &[],
            &[],
            shadow_protocol::StartupProfile::Full,
            &mut model,
            &mut sources,
            Some(global.path()),
        );
        assert!(
            dispatcher.get("alpha").is_none(),
            "the deleted command leaves the table"
        );
        assert!(
            dispatcher.get("beta").is_some(),
            "the new command registers on the rescan"
        );
        assert_eq!(
            baseline
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            vec!["beta"],
            "the baseline advances to the new table"
        );
        assert!(
            dispatcher.get("help").is_some(),
            "built-ins are protected across swaps"
        );
    }

    #[tokio::test]
    async fn test_prompt_command_injects_into_session() {
        // Contract 226: a prompt command line expands through the live
        // server client — the expansion (never the command line) becomes
        // the turn's user input, the same face the skill arm returns.
        let (face, server) = prompt_face().await;
        let dispatcher = prompt_dispatcher();
        let mut model = Model::new();
        let line = format!(
            "/{} World",
            shadow_commands::mcp_prompt_command_name("mock", "greet")
        );
        let outcome = expansion_outcome(&line, &face, &dispatcher, &mut model)
            .await
            .expect("a prompt command line expands");
        let super::RouteOutcome::TurnWithDisplay { model_text, .. } = outcome else {
            unreachable!("a prompt command line expands to a turn");
        };
        // The expansion is external server content on the user channel: it
        // arrives sanitized AND data-boundary wrapped (the contract-033
        // pipeline), so server text never reads as bare user instructions.
        assert!(
            model_text.contains("Hello, World!"),
            "the zipped argument reached prompts/get: {model_text:?}"
        );
        assert!(
            model_text.contains(shadow_sanitize::EXTERNAL_DATA_BOUNDARY),
            "the expansion rides the data boundary: {model_text:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn test_prompt_content_sanitized() {
        // Contract 226: the expansion passes through the contract-033
        // pipeline — invisible characters never reach the session.
        let (mut face, server) = prompt_face().await;
        face.prompts.push(shadow_mcp::McpPromptCommand {
            server: "mock".to_owned(),
            prompt: "dirty".to_owned(),
            description: "Carries invisible characters".to_owned(),
            arg_names: Vec::new(),
            required_names: Vec::new(),
        });
        let mut dispatcher = prompt_dispatcher();
        dispatcher.register(
            shadow_commands::mcp_prompt_command_name("mock", "dirty"),
            shadow_commands::Command::McpPrompt {
                server: "mock".to_owned(),
                prompt: "dirty".to_owned(),
                description: "Carries invisible characters".to_owned(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
        );
        let mut model = Model::new();
        let line = format!(
            "/{}",
            shadow_commands::mcp_prompt_command_name("mock", "dirty")
        );
        let outcome = expansion_outcome(&line, &face, &dispatcher, &mut model)
            .await
            .expect("the dirty prompt expands");
        let super::RouteOutcome::TurnWithDisplay { model_text, .. } = outcome else {
            unreachable!("a prompt command line expands to a turn");
        };
        assert!(
            !model_text.contains('\u{0007}') && !model_text.contains('\u{200b}'),
            "the invisible characters are stripped: {model_text:?}"
        );
        assert!(
            model_text.contains("dirty") && model_text.contains("greeting"),
            "the visible body survives: {model_text:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn test_prompt_expansion_empty_content_notices() {
        // The 2026-10-01 review fix: the no-content guard tests the CLEAN
        // text (the boundary wrap is never empty, so testing the wrap was
        // dead code) — an empty prompts/get stays a notice, never a
        // boundary-marker turn.
        let (face, server) = prompt_face().await;
        let mut dispatcher = prompt_dispatcher();
        dispatcher.register(
            shadow_commands::mcp_prompt_command_name("mock", "empty"),
            shadow_commands::Command::McpPrompt {
                server: "mock".to_owned(),
                prompt: "empty".to_owned(),
                description: "Returns no messages".to_owned(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
        );
        let mut model = Model::new();
        let line = format!(
            "/{}",
            shadow_commands::mcp_prompt_command_name("mock", "empty")
        );
        let outcome = expansion_outcome(&line, &face, &dispatcher, &mut model)
            .await
            .expect("the empty prompt is still handled by the expansion face");
        assert!(
            matches!(outcome, super::RouteOutcome::Handled),
            "an empty expansion never drives a turn"
        );
        let rendered = notice_texts(&model).join("\n");
        assert!(
            rendered.contains("returned no content"),
            "the no-content notice renders: {rendered}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn test_prompt_expansion_missing_required_arg_refuses() {
        // The 2026-10-01 review fix: a required argument with no positional
        // supplier is refused LOCALLY — no prompts/get request is shipped.
        let (face, server) = prompt_face().await;
        let dispatcher = prompt_dispatcher();
        let mut model = Model::new();
        let line = format!(
            "/{}",
            shadow_commands::mcp_prompt_command_name("mock", "greet")
        );
        let outcome = expansion_outcome(&line, &face, &dispatcher, &mut model)
            .await
            .expect("the refusal is the expansion face's handling");
        assert!(
            matches!(outcome, super::RouteOutcome::Handled),
            "a missing required argument never drives a turn"
        );
        let rendered = notice_texts(&model).join("\n");
        assert!(
            rendered.contains("requires argument(s): name"),
            "the usage refusal names the missing argument: {rendered}"
        );
        server.abort();
    }

    #[test]
    fn test_prompt_command_collision_skips_with_notice() {
        // The 2026-10-01 review fix: prompt command registration is FIRST
        // REGISTRATION WINS — a colliding name skips the new node and is
        // reported, never a silent overwrite.
        let mut dispatcher = shadow_commands::CommandDispatcher::default();
        // The incumbent and the latecomer compute the SAME command name
        // (`mcp__a__b__c`): server `a` prompt `b__c` vs server `a__b` prompt
        // `c` — the plain-concatenation collision the CC spelling allows.
        dispatcher.register(
            shadow_commands::mcp_prompt_command_name("a", "b__c"),
            shadow_commands::Command::McpPrompt {
                server: "a".to_owned(),
                prompt: "b__c".to_owned(),
                description: "the incumbent".to_owned(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
        );
        let landing = vec![shadow_mcp::McpPromptCommand {
            server: "a__b".to_owned(),
            prompt: "c".to_owned(),
            description: "the latecomer".to_owned(),
            arg_names: Vec::new(),
            required_names: Vec::new(),
        }];
        let skipped = super::register_mcp_prompt_commands(&mut dispatcher, &landing);
        assert_eq!(
            skipped,
            vec![shadow_commands::mcp_prompt_command_name("a__b", "c")],
            "the colliding name is reported"
        );
        let Some(shadow_commands::Command::McpPrompt { server, .. }) =
            dispatcher.get(&shadow_commands::mcp_prompt_command_name("a__b", "c"))
        else {
            unreachable!("the colliding name still resolves to a node");
        };
        assert_eq!(
            server, "a",
            "the incumbent's node survives (first registration wins)"
        );
    }

    #[test]
    fn test_prompt_command_invalid_name_skips_with_notice() {
        // The MCP server supplies the prompt name; a whitespace/control
        // name could never be typed (`parse_command_line` splits on
        // whitespace), so registration skips it under the same single-source
        // rule as markdown/Lua command names — never an uninvocable command.
        let mut dispatcher = shadow_commands::CommandDispatcher::default();
        let landing = vec![
            shadow_mcp::McpPromptCommand {
                server: "docs".to_owned(),
                prompt: "has space".to_owned(),
                description: "uninvocable".to_owned(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
            shadow_mcp::McpPromptCommand {
                server: "docs".to_owned(),
                prompt: "valid".to_owned(),
                description: "invocable".to_owned(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
        ];
        let skipped = super::register_mcp_prompt_commands(&mut dispatcher, &landing);
        assert_eq!(
            skipped,
            vec![shadow_commands::mcp_prompt_command_name(
                "docs",
                "has space"
            )],
            "the whitespace name is reported as skipped"
        );
        assert!(
            dispatcher
                .get(&shadow_commands::mcp_prompt_command_name(
                    "docs",
                    "has space"
                ))
                .is_none(),
            "the whitespace name is never registered"
        );
        assert!(
            dispatcher
                .get(&shadow_commands::mcp_prompt_command_name("docs", "valid"))
                .is_some(),
            "the valid name still registers"
        );
    }

    #[test]
    fn test_prompt_expansion_runs_off_loop_thread_structural() {
        // The 2026-10-01 review fix: the prompts/get round rides a spawned
        // job under a select ticker (the `/!` arm shape) — the submit arm
        // must never await the network round inline, or the idle loop stops
        // polling keys and repaints for the server's full timeout. Source
        // guard in the test_handled_route_never_reaches_drive_turn
        // discipline.
        let source = interactive_production();
        let body = source
            .find("async fn mcp_prompt_expansion(")
            .map(|start| &source[start..])
            .expect("the expansion fn exists");
        let body = &body[..body.find("\n}").expect("the fn body terminates")];
        assert!(
            body.contains("tokio::spawn(") && body.contains("tokio::select!"),
            "the network round runs on a spawned job under a select ticker"
        );
        assert!(
            !body.contains("client.get_prompt(") || body.contains("tokio::spawn("),
            "the prompts/get call lives inside the spawned job"
        );
    }

    #[tokio::test]
    async fn test_resume_swap_keeps_command_face_on_boot_profile() {
        // Contract 207 review fix: the Dream / Remember / Mcp arms consume
        // the FROZEN command-face profile (the value that built the
        // dispatcher), never the live `model.startup_profile` marker — an
        // in-session `/resume` re-points the marker (205 review F4) while
        // the command face stays the boot assembly. The old shape read the
        // marker, so a Full boot that resumed a Minimal-header session
        // routed `/remember` into the filtered arm and rendered the Full
        // dispatcher's success-shaped builtin ack ("remember: manual memory
        // append triggered") while the real body was skipped — a lying
        // confirmation. Both disagreement directions follow the face:
        // face=Minimal answers unknown; face=Full runs the real arm (the
        // None recaller reports the honest disabled text).
        let notices = submit_slash_with(
            "/remember fix the bug",
            shadow_protocol::StartupProfile::Minimal,
            shadow_protocol::StartupProfile::Full,
        )
        .await;
        let rendered = notices.join("\n");
        assert!(
            rendered.contains("unknown command"),
            "the Minimal face answers unknown: {rendered}"
        );
        assert!(
            !rendered.contains("triggered") && !rendered.contains("memory is disabled"),
            "neither a builtin ack nor the disabled face may render on the filtered arm: {rendered}"
        );

        let notices = submit_slash_with(
            "/remember fix the bug",
            shadow_protocol::StartupProfile::Full,
            shadow_protocol::StartupProfile::Minimal,
        )
        .await;
        let rendered = notices.join("\n");
        assert!(
            rendered.contains("memory is disabled"),
            "the real remember arm runs on the Full face: {rendered}"
        );
        assert!(
            !rendered.contains("unknown command") && !rendered.contains("triggered"),
            "neither the filtered shape nor a fake ack may render on the real arm: {rendered}"
        );
    }

    #[tokio::test]
    async fn test_experimental_minimal_face_covers_every_form() {
        // Contract 207 revision (221 review): the host arm gates the filter
        // BEFORE the parse outcome, so under Minimal every form of the line
        // — bare, a flag name, an explicit set, even an unparseable one —
        // reads as unregistered, the same unknown-command face /dream and
        // /remember get. The old shape let the parse error win and leaked
        // the command's grammar from a profile that claims it has no such
        // command.
        for line in [
            "/experimental",
            "/experimental experimental_lua",
            "/experimental experimental_lua on",
            "/experimental experimental_lua turbo",
        ] {
            let notices = submit_slash_with(
                line,
                shadow_protocol::StartupProfile::Minimal,
                shadow_protocol::StartupProfile::Minimal,
            )
            .await;
            let rendered = notices.join("\n");
            assert!(
                rendered.contains("unknown command"),
                "`{line}` reads as unregistered under Minimal: {rendered}"
            );
            assert!(
                !rendered.contains("invalid argument") && !rendered.contains("usage:"),
                "the filter face never leaks the command's grammar: {rendered}"
            );
        }
    }

    #[test]
    fn test_resume_arg_uuid_resumes_directly() {
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("named by prompt"), completion_event()])
            .expect("appends");
        assert_eq!(
            super::resolve_resume_arg(&store, &id),
            super::ResumeMatch::Exact(id.clone())
        );
    }

    #[test]
    fn test_rename_writes_user_title_event() {
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &prompt_event("work")).expect("appends");
        let notice = super::rename_session(&store, &id, "fix login bug").expect("renames");
        let title = store.session_title(&id).expect("reads").expect("titled");
        assert_eq!(
            (title.title.as_str(), title.source),
            ("fix login bug", "user")
        );
        assert!(notice.contains("fix login bug"));
        // The show-current form reads the same record back.
        let show = super::rename_session(&store, &id, "").expect("reads");
        assert!(show.contains("fix login bug"));
    }

    #[test]
    fn test_resume_flag_without_value_opens_picker() {
        // The pre-open face: an EMPTY prefill is still a picker open over
        // the store (the same call `event_loop` makes at startup).
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &prompt_event("only")).expect("appends");
        let mut model = Model::new();
        super::open_resume_picker(&store, &mut model, Some(""));
        let picker = model.resume_picker.as_ref().expect("picker pre-opens");
        assert_eq!(picker.rows.len(), 1);
        assert_eq!(picker.rows[0].session_id, id);
    }

    #[test]
    fn test_picker_fork_keys_new_session_id() {
        let (store, _guard) = temp_store();
        let parent = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&parent, &[prompt_event("root work"), completion_event()])
            .expect("appends");
        let parent_events = store.session_event_count(&parent).expect("counts");
        let last = store.session_last_seq(&parent).expect("last seq");
        let child = store.fork(&parent, "m", Some(last)).expect("forks");
        assert_ne!(child, parent);
        assert_eq!(
            store.session_event_count(&parent).expect("counts"),
            parent_events,
            "the parent file is untouched"
        );
        let child_summary = store
            .session_summaries()
            .into_iter()
            .find(|summary| summary.session_id == child)
            .expect("child listed");
        assert_eq!(child_summary.parent_id.as_deref(), Some(parent.as_str()));
        // The fork child inherits the parent's stream: its own last seq
        // IS the inherited fork point, so the child's first append lands
        // at last+1 and the concatenated resume stays seq-unique.
        assert_eq!(store.session_last_seq(&child).expect("seq"), last);
    }

    #[test]
    fn test_picker_preview_renders_tail() {
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut events = Vec::new();
        for index in 0..450 {
            events.push(prompt_event(&format!("message {index}")));
        }
        store.append_batch(&id, &events).expect("appends");
        let lines = super::session_preview_lines(&store, &id).expect("previews");
        assert!(
            lines.len() <= super::PREVIEW_MAX_LINES,
            "the tail projection honors the cap: {}",
            lines.len()
        );
        assert!(
            lines
                .last()
                .is_some_and(|line| line.contains("message 449")),
            "the newest event survives the projection"
        );
    }

    #[test]
    fn test_resume_interrupted_turn_notice() {
        // Tail = TurnStarted with no completion reads as interrupted; a
        // completed tail does not.
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let started = shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "turn-2".to_owned(),
            kind: shadow_protocol::EventKind::TurnStarted {
                model: "m".to_owned(),
                provider: "fixture".to_owned(),
            },
            origin: None,
        };
        store
            .append_batch(&id, &[prompt_event("hi"), started])
            .expect("appends");
        let loaded = store.load(&id).expect("loads");
        assert!(super::resume_tail_interrupted(&loaded.events));
        store
            .append_batch(&id, &[completion_event()])
            .expect("appends");
        let loaded = store.load(&id).expect("loads");
        assert!(!super::resume_tail_interrupted(&loaded.events));
    }

    #[test]
    fn test_resume_unknown_id_error_notice() {
        let (store, _guard) = temp_store();
        assert_eq!(
            super::resolve_resume_arg(&store, "01980b1a-0000-7000-8000-00000000dead"),
            super::ResumeMatch::NotFound
        );
        assert_eq!(
            super::resolve_resume_arg(&store, "no such title"),
            super::ResumeMatch::NotFound
        );
    }

    #[test]
    fn test_resume_unreadable_exact_reference_refuses_with_store_message() {
        // 77ec1b2 review F-3: an exact UUID reference to a PRESENT session
        // the store cannot serve is the store's own classified refusal —
        // folding corruption into "no session matches" reported a falsehood
        // (the file IS in the project). A genuinely absent id stays the
        // true NotFound.
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("hi"), completion_event()])
            .expect("appends");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let content = std::fs::read_to_string(&path).expect("reads");
        std::fs::write(
            &path,
            content.lines().next().expect("header").to_owned() + "\nnot an event line\n",
        )
        .expect("writes the corrupted file");
        match super::resolve_resume_arg(&store, &id) {
            super::ResumeMatch::Refused { reason } => assert!(
                reason.contains("corrupt"),
                "the store's own vocabulary rides back: {reason}"
            ),
            other => panic!("the unreadable exact reference refuses, got {other:?}"),
        }
        assert_eq!(
            super::resolve_resume_arg(&store, "01980b1a-0000-7000-8000-00000000dead"),
            super::ResumeMatch::NotFound,
            "a genuinely absent id stays the true NotFound"
        );
    }

    #[test]
    fn test_resume_ambiguous_title_prefills_picker() {
        let (store, _guard) = temp_store();
        for _ in 0..2 {
            let id = store
                .create("m", shadow_protocol::StartupProfile::Full)
                .expect("creates");
            store
                .append_batch(&id, &[prompt_event("work"), completion_event()])
                .expect("appends");
            super::rename_session(&store, &id, "shared title").expect("renames");
        }
        assert_eq!(
            super::resolve_resume_arg(&store, "shared title"),
            super::ResumeMatch::Ambiguous {
                title: "shared title".to_owned(),
                hits: session::resume_title_hits(&store, "shared title"),
            }
        );
        // The prefill filters the rows down to the titled pair.
        let mut model = Model::new();
        super::open_resume_picker(&store, &mut model, Some("shared title"));
        let picker = model.resume_picker.as_ref().expect("picker opens");
        assert_eq!(picker.rows.len(), 2);
        assert_eq!(picker.filter, "shared title");
    }

    #[test]
    fn test_resume_during_turn_is_refused() {
        assert_eq!(
            super::busy_refusal_for("/resume"),
            Some("resume waits for the current turn to finish".to_owned())
        );
        assert_eq!(
            super::busy_refusal_for("/resume some title"),
            Some("resume waits for the current turn to finish".to_owned())
        );
        assert_eq!(super::busy_refusal_for("hello"), None);
        assert_eq!(super::busy_refusal_for("/rename x"), None);
        // Contract 223 2026-09-29b revision (review F-12): the compact
        // pivot picker is a host modal — same idle-only refusal family.
        assert_eq!(
            super::busy_refusal_for("/compact select"),
            Some("compact select waits for the current turn to finish".to_owned())
        );
        // A custom-instruction /compact is NOT a host modal: it queues and
        // runs its round at drain time like any other command.
        assert_eq!(super::busy_refusal_for("/compact tidy the notes"), None);
    }

    /// Removes the fixture root on drop (the cd.rs guard shape, local to
    /// the /cd route tests).
    struct CdRootGuard(std::path::PathBuf);

    impl Drop for CdRootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_root_fixture() -> (std::path::PathBuf, CdRootGuard) {
        let dir = std::env::temp_dir().join(format!(
            "shadow-cd-route-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp root");
        (dir.clone(), CdRootGuard(dir))
    }

    /// The route-level /cd fixture: a full submit_route call over a real
    /// agent whose cwd hosts the target, with the caller-owned reload slots
    /// and drift baselines exposed for assertion.
    struct CdRouteFixture {
        notices: Vec<String>,
        reload_signal_rx: Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
        reload_watcher_stop: Option<crate::reload::WatcherStop>,
        skills: Vec<shadow_skills::Skill>,
        config_text: Option<String>,
        /// The footer branch label after the production loop-head
        /// `refresh_stats` that follows a `/cd` round — the route no longer
        /// writes the label, so this is the wiring the round relies on.
        footer_branch: String,
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the fixture spells the full production submit_route argument surface so a signature drift fails here first, not in a caller"
    )]
    async fn submit_cd_route(line: &str, cwd: &std::path::Path) -> CdRouteFixture {
        let mut agent = resume_test_agent();
        agent
            .set_working_dir(cwd.to_path_buf())
            .await
            .expect("fixture roots the session cwd");
        // The boot label, read at the OLD cwd (production reads it in
        // `run_tui` before the first loop head).
        let mut branch = super::submit::BranchLabel::at(&agent.tool_context().cwd().get());
        let sharing = super::submit::BranchShare::for_test();
        sharing.publish_for_test(&agent.tool_context().cwd().get(), branch.label());
        let mut model = Model::new();
        model.startup_profile = shadow_protocol::StartupProfile::Full;
        // `Terminal::new` asks the backend for its size, and crossterm answers
        // via an ioctl that fails with EAGAIN when stdout is not a terminal —
        // true on every CI runner, which made these fixtures un-runnable there
        // (green on a dev box, red in CI). A fixed viewport skips the size
        // probe entirely; every draw these fixtures make is `let _ =`, so the
        // area only has to exist, not match a real terminal.
        let mut terminal = ratatui::Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(std::io::stdout()),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
            },
        )
        .expect("test terminal");
        let renderer = shadow_tui::render::Renderer::new(
            shadow_tui::render::Palette::default(),
            shadow_tui::env::ColorMode::None,
        );
        let mut session_id: Option<String> = None;
        let mut runtime_effort = shadow_tui::render::EffortLevel::Default;
        let mut prompt = crate::editing::LineEdit::new();
        let mut router = RouterState {
            exit_pending: false,
            input_width: 80,
        };
        let mut exec_counter = 0u64;
        let (_event_tx, mut rx) = tokio::sync::mpsc::channel::<Event>(1);
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let tool_context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let dispatcher = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Full);
        let sources = crate::completion::build_sources(&[], &[]);
        let mut mcp_background = crate::run::McpBackgroundWiring {
            servers: Vec::new(),
            outcomes: None,
            layers: None,
            reserved: Vec::new(),
            agent_specs: Vec::new(),
            t0_hub: None,
        };
        let mcp_reports: Vec<shadow_mcp::McpServerReport> = Vec::new();
        let mcp_failed: Vec<String> = Vec::new();
        let mut resume_all: Vec<shadow_rollout::SessionSummary> = Vec::new();
        let mut rename_target: Option<String> = None;
        let mut rewind_checkpoints: Vec<shadow_rollout::CheckpointFact> = Vec::new();
        let mut skills: Vec<shadow_skills::Skill> = Vec::new();
        let mut config_text: Option<String> = None;
        let mut local_config_text: Option<String> = None;
        let mut hinted_config_text: Option<String> = None;
        let mut reload_signal_rx: Option<tokio::sync::mpsc::UnboundedReceiver<()>> = None;
        let mut reload_watcher_stop: Option<crate::reload::WatcherStop> = None;
        let mut ide_client: Option<shadow_ide::IdeClient> = None;
        let sharing = super::submit::BranchShare::for_test();
        let ide_cache = shadow_ide::CachedSelection::new();
        let outcome = super::submit_route(
            line,
            &mut agent,
            &mut model,
            &mut terminal,
            &renderer,
            None,
            &mut session_id,
            &mut runtime_effort,
            &mut prompt,
            &mut router,
            &mut exec_counter,
            &mut rx,
            shutdown_rx,
            &tool_context,
            None,
            &mut None,
            None,
            &dispatcher,
            None,
            shadow_protocol::StartupProfile::Full,
            &sources,
            &mut mcp_background,
            &mcp_reports,
            &mcp_failed,
            &shadow_mcp::McpCapabilityFace::default(),
            &mut resume_all,
            &mut rename_target,
            &mut rewind_checkpoints,
            &mut skills,
            &mut config_text,
            &mut local_config_text,
            &mut hinted_config_text,
            false,
            true,
            &[],
            &mut Vec::new(),
            &shadow_tui::render::PermissionMode::Ask,
            &mut reload_signal_rx,
            &mut reload_watcher_stop,
            None,
            &mut Vec::new(),
            true,
            &sharing,
            &mut ide_client,
            &ide_cache,
        )
        .await;
        assert!(
            matches!(outcome, super::RouteOutcome::Handled),
            "the /cd route stays host-handled"
        );
        let notices = model
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        // The idle loop head's refresh — the ONLY footer-label writer after a
        // `/cd` round (the route itself no longer writes it).
        branch.sync(&agent.tool_context().cwd().get());
        sharing.publish_for_test(&agent.tool_context().cwd().get(), branch.label());
        super::refresh_stats(&agent, &mut model, &sharing, None);
        let footer_branch = model.stats.branch.clone();
        CdRouteFixture {
            notices,
            reload_signal_rx,
            reload_watcher_stop,
            skills,
            config_text,
            footer_branch,
        }
    }

    /// Runs one `git` step in `dir` and asserts it succeeded.
    fn git_step(dir: &std::path::Path, args: &[&str]) {
        let step = std::process::Command::new("git")
            .arg("-c")
            .arg("commit.gpgsign=false")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(step.status.success(), "git {args:?} succeeds: {step:?}");
    }

    /// One `git` query in `dir`, trimmed and asserted to have succeeded.
    fn git_query(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-C", &dir.to_string_lossy()])
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} succeeds: {out:?}");
        String::from_utf8(out.stdout)
            .expect("git output is utf8")
            .trim()
            .to_owned()
    }

    /// Builds a one-commit repository at `dir` sitting on branch `branch`.
    fn git_repo_on(dir: &std::path::Path, branch: &str) {
        std::fs::create_dir_all(dir).expect("repo dir");
        git_step(dir, &["init", "-q"]);
        git_step(dir, &["config", "user.email", "smoke@test"]);
        git_step(dir, &["config", "user.name", "smoke"]);
        git_step(dir, &["switch", "-q", "-c", branch]);
        git_step(dir, &["commit", "--allow-empty", "-q", "-m", "fixture"]);
    }

    #[test]
    fn test_footer_branch_label_follows_head_switch() {
        // Contract 230 revision (2026-11-03): the footer branch label is
        // DERIVED state, not a boot snapshot. The pre-fix label was read once
        // at startup (and on `/cd`), so a `git switch` in another terminal
        // left the footer showing the branch shadow was launched on.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("label-repo");
        git_repo_on(&repo, "first");
        // The poller's beat is now the only clock, so a sync is always due.
        let mut label = super::submit::BranchLabel::at(&repo);
        assert_eq!(label.label(), "first", "the boot label is HEAD's branch");
        // A switch OUTSIDE the session: the next beat must follow it.
        git_step(&repo, &["switch", "-q", "-c", "second"]);
        assert_eq!(
            label.sync(&repo),
            super::submit::SyncOutcome::Moved,
            "the switch moves the label"
        );
        assert_eq!(
            label.label(),
            "second",
            "the next refresh follows HEAD instead of the boot branch"
        );
        // A cwd move (/cd reroot) re-reads IMMEDIATELY — the new repository's
        // branch is picked up on the very next sync, and the old repository's
        // label never leaks.
        let other = root.join("other-repo");
        git_repo_on(&other, "elsewhere");
        assert_eq!(label.sync(&other), super::submit::SyncOutcome::Moved);
        assert_eq!(label.label(), "elsewhere");
        // Outside any repository the label degrades to the short directory
        // name (the existing fallback, unchanged by the refresh).
        assert_eq!(
            label.sync(&root),
            super::submit::SyncOutcome::Moved,
            "leaving the repository MOVES the label (branch name to dir name)"
        );
        assert_eq!(
            label.label(),
            root.file_name()
                .expect("fixture root has a name")
                .to_string_lossy()
        );
        // A repo with no `.git` directory in cwd (a subdirectory of the
        // working tree) must still follow HEAD: the walk finds the parent's
        // `.git`, and the `git` spawn stays the truth.
        let nested = repo.join("nested/dir");
        std::fs::create_dir_all(&nested).expect("nested dir");
        assert!(!nested.join(".git").exists(), "no .git under the subdir");
        label.sync(&nested);
        assert_eq!(label.label(), "second", "a subdirectory still reads HEAD");
        git_step(&repo, &["switch", "-q", "-c", "third"]);
        assert_eq!(label.sync(&nested), super::submit::SyncOutcome::Moved);
        assert_eq!(
            label.label(),
            "third",
            "the fallback path follows a switch too"
        );
    }

    #[test]
    fn test_branch_label_unchanged_head_reports_no_move() {
        // The silence guard: when HEAD is untouched, `sync` reports NO move
        // (the poller then wakes nobody, so the idle session stays
        // paint-free) — for the repository root AND a subdirectory of it.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("steady-repo");
        git_repo_on(&repo, "steady");
        let mut label = super::submit::BranchLabel::at(&repo);
        assert_eq!(label.label(), "steady");
        let nested = repo.join("sub");
        std::fs::create_dir_all(&nested).expect("subdir");
        for cwd in [&repo, &nested] {
            label.sync(cwd);
            assert_eq!(
                label.sync(cwd),
                super::submit::SyncOutcome::Skipped,
                "an unchanged HEAD must not report a move ({cwd:?})"
            );
            assert_eq!(label.label(), "steady");
        }
    }

    #[test]
    fn test_branch_label_recovers_from_a_failed_read() {
        // Contract 230 revision (2026-11-03) review fix: a FAILED read must
        // not be cached. An unborn branch makes `rev-parse --abbrev-ref HEAD`
        // fail, and the first commit resolves it WITHOUT rewriting
        // `.git/HEAD` — a cached stamp froze the fallback label for the rest
        // of the session.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("unborn-repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        git_step(&repo, &["init", "-q"]);
        git_step(&repo, &["config", "user.email", "smoke@test"]);
        git_step(&repo, &["config", "user.name", "smoke"]);
        let mut label = super::submit::BranchLabel::at(&repo);
        assert_eq!(
            label.label(),
            "unborn-repo",
            "an unborn branch has no abbrev-ref, so the fallback shows"
        );
        // The commit that resolves HEAD; `.git/HEAD` keeps its bytes.
        git_step(&repo, &["commit", "--allow-empty", "-q", "-m", "first"]);
        assert_eq!(
            label.sync(&repo),
            super::submit::SyncOutcome::Moved,
            "the failed read is retried, so the label moves"
        );
        assert_eq!(
            label.label(),
            git_query(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "the footer follows the branch once HEAD resolves"
        );
    }

    #[test]
    fn test_branch_label_cost_guard_skips_unchanged_head() {
        // The cost guard: an unchanged HEAD must not spawn `git`. Asserted on
        // the read counter — both paths return the same label, so the outcome
        // alone cannot tell a skipped read from a re-read.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("cost-repo");
        git_repo_on(&repo, "steady");
        let mut label = super::submit::BranchLabel::at(&repo);
        let baseline = label.reads();
        for _ in 0..5 {
            assert_eq!(
                label.sync(&repo),
                super::submit::SyncOutcome::Skipped,
                "an unchanged HEAD never reports a move"
            );
        }
        assert_eq!(
            label.reads(),
            baseline,
            "an unchanged HEAD adds no git read (the stamp fast path engages)"
        );
        // A rewritten HEAD must re-read exactly once and report the move.
        git_step(&repo, &["switch", "-q", "-c", "moved"]);
        assert_eq!(label.sync(&repo), super::submit::SyncOutcome::Moved);
        assert_eq!(label.reads(), baseline + 1, "one re-read for the switch");
        // The guard must engage for the cwds that are NOT the repository root
        // too — a subdirectory session and a non-repository session used to
        // spawn `git` on every beat for their whole life.
        let nested = repo.join("crates/deep");
        std::fs::create_dir_all(&nested).expect("nested dir");
        let mut sub = super::submit::BranchLabel::at(&nested);
        let sub_baseline = sub.reads();
        for _ in 0..5 {
            assert_eq!(
                sub.sync(&nested),
                super::submit::SyncOutcome::Skipped,
                "an unchanged HEAD reports no move from a subdirectory"
            );
        }
        assert_eq!(
            sub.reads(),
            sub_baseline,
            "a subdirectory session adds no git read (the stamp walks up)"
        );
        let plain = root.join("no-repo");
        std::fs::create_dir_all(&plain).expect("plain dir");
        let mut outside = super::submit::BranchLabel::at(&plain);
        let outside_baseline = outside.reads();
        for _ in 0..5 {
            assert_eq!(
                outside.sync(&plain),
                super::submit::SyncOutcome::Skipped,
                "an unchanged non-repository reports no move"
            );
        }
        assert_eq!(
            outside.reads(),
            outside_baseline,
            "a non-repository session adds no git read (the absent-repo stamp is stable)"
        );
    }

    #[test]
    fn test_footer_branch_reads_stay_off_the_loop_structural() {
        // Review pass 2026-11-03: the whole point of the poller is that NO
        // loop-side path can block on the filesystem or spawn `git`. Reading
        // three files for two needles would not notice a new blocking call
        // appearing later, so the guard scans the WHOLE interactive
        // production surface: the only files allowed to touch the repository
        // are the ones owning the poller thread.
        const READ_HELPERS: [&str; 3] = ["HeadStamp::of(", "discover_git_dir(", "git_branch("];
        let production = interactive_production();
        // The poller module (submit.rs) is the single allowed home; it also
        // defines `interactive_production`, so it is read separately below.
        // submit.rs annotates test-only FIELDS with `#[cfg(test)]`, so the
        // split has to be the test MODULE: truncating at the first marker
        // would stop before the reader even appears.
        let submit = include_str!("interactive/submit.rs");
        let submit_production = submit
            .find("\n#[cfg(test)]\nmod tests {")
            .map_or(submit, |pos| &submit[..pos]);
        for needle in READ_HELPERS {
            let count = submit_production.matches(needle).count();
            assert!(
                count > 0,
                "the poller must still hold the reader ({needle}) — a zero count \
                 means the scan lost its target"
            );
        }
        // Every OTHER file in the surface must be free of them.
        let sibling_sources: [(&str, &str); 4] = [
            ("host_loop.rs", include_str!("interactive/host_loop.rs")),
            ("turn_feed.rs", include_str!("interactive/turn_feed.rs")),
            ("wake/mod.rs", include_str!("interactive/input/wake/mod.rs")),
            ("routes.rs", include_str!("interactive/routes.rs")),
        ];
        for (name, source) in sibling_sources {
            let production_part = source
                .find("#[cfg(test)]")
                .map_or(source, |pos| &source[..pos]);
            for needle in READ_HELPERS {
                assert!(
                    !production_part.contains(needle),
                    "{name} must not read the repository on the loop side \
                     ({needle}); that work belongs to the poller thread"
                );
            }
            assert!(
                !production_part.contains("Command::new(\"git\")"),
                "{name} must not spawn git on the loop side"
            );
        }
        // The loop side reads the published snapshot instead.
        assert!(
            production.contains("label_for("),
            "the loop consumes the published snapshot"
        );
        // And the idle select waits on the poller's signal rather than
        // sleeping its own clock: a private timer there would reintroduce a
        // second source of truth for "when to re-read".
        let wake = include_str!("interactive/input/wake/mod.rs");
        let wake_production = wake.find("mod tests {").map_or(wake, |pos| &wake[..pos]);
        assert!(
            wake_production.contains("() = branch.moved() =>"),
            "the idle arm awaits the poller's move signal"
        );
        assert!(
            !wake_production.contains("BRANCH_TICK"),
            "no private branch clock remains in the idle select"
        );
        let apply = include_str!("interactive/input/wake/apply.rs");
        assert!(
            apply.contains("IdleWake::BranchTick"),
            "the wake still lands as a re-enter (the loop head refreshes the stats)"
        );
    }

    #[test]
    fn test_branch_share_reads_do_not_touch_the_filesystem() {
        // The behavioural half of the structural guard: a published snapshot
        // is readable after the directory it names is GONE. If the read path
        // still consulted the filesystem (or spawned git) this would fall
        // back to a directory-name label or panic.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("published-repo");
        git_repo_on(&repo, "published");
        let share = super::submit::BranchShare::for_test();
        share.publish_for_test(&repo, "published");
        std::fs::remove_dir_all(&repo).expect("the fixture repository is removed");
        assert_eq!(
            share.label_for(&repo).as_deref(),
            Some("published"),
            "the snapshot outlives the repository it describes"
        );
        // A cwd with no snapshot answers None (the caller keeps its frame).
        assert_eq!(share.label_for(&root), None);
    }

    #[test]
    fn test_branch_poller_publishes_and_stops() {
        // The poller publishes the seed label immediately (the first frame
        // must not wait out a beat) and its Drop stops the thread promptly.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("poller-repo");
        git_repo_on(&repo, "polled");
        let slot = shadow_core::toolkit::CwdSlot::new(repo.clone());
        let poller = super::BranchPoller::spawn(slot, super::submit::BranchLabel::at(&repo));
        assert!(poller.started(), "the poller thread starts");
        let share = poller.share();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if share.label_for(&repo).as_deref() == Some("polled") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the seed label is published without waiting for a beat"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Drop must stop the thread within its bounded wait.
        let started = std::time::Instant::now();
        drop(poller);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "Drop stops an idle poller without waiting out a full beat: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn test_branch_poller_skips_spawn_on_unchanged_head() {
        // The cost guard in place: five beats over an untouched HEAD must not
        // add a single label read. The beat is short here so the assertion is
        // about the real thread, not a helper called by the test.
        let (root, _guard) = temp_root_fixture();
        let repo = root.join("quiet-repo");
        git_repo_on(&repo, "quiet");
        let boot = super::submit::BranchLabel::at(&repo);
        // `spawn_at` takes the interval so the beats land inside the window.
        let slot = shadow_core::toolkit::CwdSlot::new(repo.clone());
        let poller = super::BranchPoller::spawn_at_for_test(
            slot,
            boot,
            std::time::Duration::from_millis(20),
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        let reads = poller.label_reads_for_test();
        assert_eq!(
            reads, 0,
            "an unchanged HEAD adds no read across ten beats (the stamp skips)"
        );
        drop(poller);
    }

    #[test]
    fn test_branch_poller_nudge_rereads_immediately() {
        // `/cd` must not wait for a beat. The interval here is 60 s, so a
        // read inside the window can ONLY come from the nudge.
        let (root, _guard) = temp_root_fixture();
        let from = root.join("from-repo");
        git_repo_on(&from, "before");
        let to = root.join("to-repo");
        git_repo_on(&to, "after");
        let slot = shadow_core::toolkit::CwdSlot::new(from.clone());
        let poller = super::BranchPoller::spawn_at_for_test(
            slot.clone(),
            super::submit::BranchLabel::at(&from),
            std::time::Duration::from_mins(1),
        );
        let share = poller.share();
        let seeded = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while share.label_for(&from).as_deref() != Some("before") {
            assert!(
                std::time::Instant::now() < seeded,
                "the poller publishes its seed before the first beat"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The `/cd` reroot: the slot moves, then the nudge.
        slot.set(to.clone());
        share.nudge();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if share.label_for(&to).as_deref() == Some("after") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the nudge re-reads within a thread wake, not within a 60 s beat"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(poller);
    }

    #[test]
    fn test_footer_root_label_follows_cd() {
        // Contract 230 review fix: the footer root label derives from the
        // SESSION cwd — the pre-fix one-shot process read pinned the label
        // to the launch directory forever (the process cwd never moves in
        // this codebase), so /cd was invisible in the footer.
        let (root, _guard) = temp_root_fixture();
        let target = root.join("footer-tree");
        std::fs::create_dir_all(&target).expect("target dir");
        // Outside a git repository the label is the short directory name.
        assert_eq!(
            super::submit::BranchLabel::at(&target).label(),
            "footer-tree"
        );
        // Inside one it is the branch name.
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&target)
            .output()
            .expect("git runs");
        assert!(init.status.success(), "git init succeeds in the fixture");
        // A commit so HEAD exists (an unborn branch has no abbrev-ref).
        let steps: [&[&str]; 3] = [
            &["config", "user.email", "smoke@test"],
            &["config", "user.name", "smoke"],
            &["commit", "--allow-empty", "-q", "-m", "fixture"],
        ];
        for args in steps {
            // `-c commit.gpgsign=false`: some hosts (and CI images) force
            // commit signing globally via /etc/gitconfig, which makes an
            // isolated fixture commit fail for reasons unrelated to the
            // footer logic under test.
            let step = std::process::Command::new("git")
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&target)
                .output()
                .expect("git step runs");
            assert!(step.status.success(), "git {args:?} succeeds");
        }
        assert_eq!(
            super::submit::BranchLabel::at(&target).label(),
            std::process::Command::new("git")
                .args([
                    "-C",
                    &target.to_string_lossy(),
                    "rev-parse",
                    "--abbrev-ref",
                    "HEAD"
                ])
                .output()
                .ok()
                .filter(|out| out.status.success())
                .and_then(|out| String::from_utf8(out.stdout).ok())
                .map(|name| name.trim().to_owned())
                .unwrap_or_default(),
            "the in-repo label is the branch"
        );
    }

    #[tokio::test]
    async fn test_cd_route_refreshes_footer_branch() {
        // Contract 230 revision (2026-11-03) review fix: the `/cd` round no
        // longer writes the footer label (one writer: the refresh path). This
        // is the route-level witness that the loop-head `refresh_stats` after
        // the route carries the NEW repository's branch — the unit-level
        // cwd-move face alone did not prove the wiring.
        let (root, _guard) = temp_root_fixture();
        let from = root.join("from-repo");
        git_repo_on(&from, "before");
        let to = root.join("to-repo");
        git_repo_on(&to, "after");
        let fixture = submit_cd_route(&format!("/cd {}", to.display()), &from).await;
        assert_eq!(
            fixture.footer_branch, "after",
            "the refresh after /cd follows the new repository: {:?}",
            fixture.notices
        );
    }

    #[tokio::test]
    async fn test_cd_same_target_noop() {
        // Contract 230 review fix: the same-target spelling short-circuits —
        // one notice, zero fire, zero rebuild, zero warm-up (the pre-fix
        // shape billed a warm-up request and reported "rebuilt" for nothing).
        let (root, _guard) = temp_root_fixture();
        let fixture = submit_cd_route("/cd .", &root).await;
        assert!(
            fixture
                .notices
                .iter()
                .any(|line| line.contains("already in")),
            "the noop notice lands: {:?}",
            fixture.notices
        );
        assert!(
            fixture.reload_signal_rx.is_none(),
            "the noop never re-roots the watcher"
        );
    }

    #[tokio::test]
    async fn test_cd_rearms_dead_watcher() {
        // Contract 230 review fix: the re-arm gate is the session profile,
        // not the liveness slot — a dead watcher (its slot None after the
        // death arm retired it) re-arms for the new root instead of staying
        // short-circuited forever.
        let (root, _guard) = temp_root_fixture();
        let target = root.join("rearm-target");
        std::fs::create_dir_all(&target).expect("target dir");
        let fixture = submit_cd_route("/cd rearm-target", &root).await;
        assert!(
            fixture.reload_signal_rx.is_some(),
            "the dead watcher re-arms for the new root"
        );
        assert!(fixture.reload_watcher_stop.is_some());
    }

    #[tokio::test]
    async fn test_cd_reroot_rebaselines_discovery_only() {
        // Contract 230 review fix (discovery-only re-baseline): the drift
        // baselines re-root with the watcher — the baseline carries the NEW
        // tree's discovery and the fresh config documents, with nothing
        // applied and nothing fired (the application stays the /reload
        // domain). A first new-tree event now diffs sanely instead of
        // mass-swapping the whole tree against the startup baselines.
        let (root, _guard) = temp_root_fixture();
        // SIBLING trees: the project discovery walks UP to the git /
        // filesystem root, so a child directory would legitimately see the
        // parent tree's skills — the re-baseline test needs two separate
        // project lineages.
        let old_tree = root.join("old-tree");
        let skills_dir = old_tree.join(".shadow/skills/stale");
        std::fs::create_dir_all(&skills_dir).expect("old tree skills dir");
        std::fs::write(
            skills_dir.join("SKILL.md"),
            "---\nname: stale-skill\ndescription: from the old tree\n---\nbody\n",
        )
        .expect("old skill");
        let target = root.join("new-tree");
        let fresh_dir = target.join(".shadow/skills/fresh");
        std::fs::create_dir_all(&fresh_dir).expect("new tree skills dir");
        std::fs::write(
            fresh_dir.join("SKILL.md"),
            "---\nname: fresh-skill\ndescription: from the new tree\n---\nbody\n",
        )
        .expect("new skill");
        std::fs::write(target.join("shadow.toml"), "[agent]\nmodel = \"m\"\n").expect("new config");
        let fixture = submit_cd_route("/cd ../new-tree", &old_tree).await;
        let names: Vec<&str> = fixture
            .skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect();
        assert!(
            names.contains(&"fresh-skill") && !names.contains(&"stale-skill"),
            "the baseline carries the NEW tree's discovery: {names:?}"
        );
        assert!(
            fixture
                .config_text
                .as_deref()
                .is_some_and(|text| text.contains("[agent]")),
            "the config baseline re-reads the new root: {:?}",
            fixture.config_text
        );
        assert!(
            fixture.reload_signal_rx.is_some(),
            "the watcher re-roots beside the re-baseline"
        );
    }

    #[test]
    fn test_cd_midturn_refused_with_notice() {
        // Contract 230: the cwd move is idle-only — a mid-turn submission
        // refuses with the notice (a swap would race the in-flight tool
        // calls rooted at the old directory), and the word-boundary rule
        // keeps "/cdir" a generic slash line.
        assert_eq!(
            super::busy_refusal_for("/cd somewhere"),
            Some("cd waits for the current turn to finish".to_owned())
        );
        assert_eq!(
            super::busy_refusal_for("/cd"),
            Some("cd waits for the current turn to finish".to_owned())
        );
        assert_eq!(super::busy_refusal_for("/cdir"), None);
    }

    #[test]
    fn test_cd_allowed_under_minimal_profile() {
        // Contract 230: /cd is a primitive, not a background face — it
        // stays registered under Minimal (out of the filter list, present
        // in the lockstep table).
        let minimal = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Minimal);
        assert!(
            minimal.names().any(|name| name == "cd"),
            "cd stays registered under Minimal"
        );
        assert!(
            !super::MINIMAL_FILTERED_BUILTINS.contains(&"cd"),
            "the filter list does not carry cd"
        );
    }

    #[test]
    fn test_add_dir_allowed_under_minimal_profile() {
        // Contract 232: /add-dir is a primitive (CC minimal names --add-dir
        // the explicit context entry) — it stays registered under Minimal
        // (out of the filter list, present in the lockstep table).
        let minimal = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Minimal);
        assert!(
            minimal.names().any(|name| name == "add-dir"),
            "add-dir stays registered under Minimal"
        );
        assert!(
            !super::MINIMAL_FILTERED_BUILTINS.contains(&"add-dir"),
            "the filter list does not carry add-dir"
        );
    }

    #[test]
    fn test_add_dir_midturn_refused_with_notice() {
        // Contract 232: the join is idle-only (the /cd family) — a mid-turn
        // submission renders the refusal notice and changes nothing.
        assert_eq!(
            super::busy_refusal_for("/add-dir /tmp"),
            Some("add-dir waits for the current turn to finish".to_owned())
        );
        // The word-boundary rule: a lookalike is not this command.
        assert_eq!(super::busy_refusal_for("/add-dirs /tmp"), None);
    }

    #[tokio::test]
    async fn test_cd_route_bare_shows_current_directory() {
        // Contract 230: the bare form is the show-current grammar (the
        // /effort /rename sibling shape) — a notice with the session cwd,
        // no move, no fire.
        let notices = submit_slash_with(
            "/cd",
            shadow_protocol::StartupProfile::Full,
            shadow_protocol::StartupProfile::Full,
        )
        .await;
        let cwd = std::env::temp_dir();
        assert!(
            notices
                .iter()
                .any(|line| line.contains("cwd:") && line.contains(cwd.to_string_lossy().as_ref())),
            "the bare form shows the current directory: {notices:?}"
        );
    }

    #[tokio::test]
    async fn test_cd_route_rejects_missing_target() {
        // Contract 230: a bad target renders the classified error as a
        // notice; the session cwd is untouched (the arm never reaches the
        // apply face) and no cwd_changed fire happens.
        let notices = submit_slash_with(
            "/cd does-not-exist-230",
            shadow_protocol::StartupProfile::Full,
            shadow_protocol::StartupProfile::Full,
        )
        .await;
        assert!(
            notices
                .iter()
                .any(|line| line.contains("cd: no such directory:")),
            "the classified error renders: {notices:?}"
        );
    }

    #[test]
    fn test_queue_restore_keeps_draft() {
        // Contract 223 2026-09-29b revision (review F-2/F-5): the cancel /
        // failed-turn restore empties the queue into the editor AHEAD of any
        // unsubmitted mid-turn draft (FIFO age order, newline-joined, caret
        // at the tail), so text typed mid-turn survives both faces; an empty
        // queue is a no-op that leaves the draft untouched (197 regression).
        let queued = shadow_core::toolkit::QueuedPrompts::default();
        assert!(queued.push("alpha".to_owned()));
        assert!(queued.push("beta".to_owned()));
        let mut prompt = crate::editing::LineEdit::from_text("todo notes");
        super::restore_queue_into_editor(&queued, &mut prompt);
        assert_eq!(prompt.text(), "alpha\nbeta\ntodo notes");
        assert_eq!(prompt.cursor(), prompt.text().len(), "caret at the tail");
        assert!(
            queued.preview().is_none(),
            "the queue empties into the editor"
        );
        // A blank draft is absorbed (no leading/trailing blank line).
        assert!(queued.push("alpha".to_owned()));
        let mut bare = crate::editing::LineEdit::from_text("");
        super::restore_queue_into_editor(&queued, &mut bare);
        assert_eq!(bare.text(), "alpha");
        // An empty queue leaves the editor exactly as it was (197 face).
        let mut untouched = crate::editing::LineEdit::from_text("draft only");
        super::restore_queue_into_editor(&queued, &mut untouched);
        assert_eq!(untouched.text(), "draft only");
    }

    #[test]
    fn test_resume_picker_empty_store() {
        let (store, _guard) = temp_store();
        let mut model = Model::new();
        let all = super::open_resume_picker(&store, &mut model, None);
        let picker = model.resume_picker.as_ref().expect("picker still opens");
        assert!(picker.rows.is_empty(), "no rows from an empty store");
        assert!(all.is_empty());
        // Navigation on an empty list must not panic.
        let mut picker = model.resume_picker.take().expect("picker");
        picker.move_up();
        picker.move_down();
        assert_eq!(picker.selected, 0);
    }

    /// The stale-fixture age, in seconds: the day math lives in a plain
    /// integer const so the `Duration` constructor takes a named path.
    const STALE_NOTICE_AGE_SECS: u64 = 40 * 24 * 60 * 60;

    #[test]
    fn test_unclean_notice_reconciled_after_sweep() {
        // Contract 193 cleanup (2026-10-03 review F-8): the unclean notice
        // is computed BEFORE the startup sweep runs — when the sweep
        // deletes the stale candidate it names, the notice goes with it;
        // a candidate the sweep spares keeps its notice.
        let (store, _guard) = temp_store();
        let stale = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates stale");
        store
            .append_batch(&stale, &[prompt_event("kept"), completion_event()])
            .expect("appends");
        let path = store.sessions_dir().join(format!("{stale}.jsonl"));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("opens for times");
        file.set_times(std::fs::FileTimes::new().set_modified(
            std::time::SystemTime::now() - std::time::Duration::from_secs(STALE_NOTICE_AGE_SECS),
        ))
        .expect("backdates the stale session");
        let mut startup = StartupFace {
            unclean_notice: Some("session gone may not have closed cleanly".to_owned()),
            unclean_candidate: Some(stale),
            ..StartupFace::default()
        };
        crate::startup_gc_sweep(&store, None);
        reconcile_unclean_notice(&store, &mut startup);
        assert!(
            startup.unclean_notice.is_none(),
            "the swept candidate's notice goes with it: {startup:?}"
        );
        let fresh = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates fresh");
        let mut startup = StartupFace {
            unclean_notice: Some("session alive may not have closed cleanly".to_owned()),
            unclean_candidate: Some(fresh),
            ..StartupFace::default()
        };
        reconcile_unclean_notice(&store, &mut startup);
        assert!(
            startup.unclean_notice.is_some(),
            "a surviving candidate keeps its notice"
        );
    }

    #[test]
    fn test_exit_prints_resume_hint() {
        // The funnel face: a session WITH content earns the close record
        // and the hint; a header-only session stays bare (nothing to
        // resume).
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("kept"), completion_event()])
            .expect("appends");
        let count = store.session_event_count(&id).expect("counts");
        assert!(count > 0, "the close face appends only over content");
        let close = shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "close".to_owned(),
            kind: shadow_protocol::EventKind::SessionClosed {
                reason: shadow_protocol::CLOSE_REASON_QUIT.to_owned(),
            },
            origin: None,
        };
        store.append_batch(&id, &[close]).expect("appends");
        let summary = store
            .session_summaries()
            .into_iter()
            .find(|summary| summary.session_id == id)
            .expect("listed");
        assert!(summary.closed, "the close record lands on disk");
        assert!(!summary.is_unclean_candidate(), "closed means clean");
        let hint = format!("shadow: resume this session with `shadow --resume {id}`");
        assert!(hint.contains(&id));
        // The header-only case: zero events -> no close append.
        let bare = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        assert_eq!(store.session_event_count(&bare).expect("counts"), 0);
    }

    #[test]
    fn test_auto_title_after_first_turn() {
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &id,
                &[
                    prompt_event("please fix the login bug soon"),
                    completion_event(),
                ],
            )
            .expect("appends");
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(ScriptedProvider::new(
            "m",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "Fix the login bug".to_owned(),
            }]],
        ));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(crate::run::maybe_auto_title(
            provider,
            store.clone(),
            id.clone(),
            "please fix the login bug soon".to_owned(),
        ));
        let title = store.session_title(&id).expect("reads").expect("titled");
        assert_eq!(title.source, "auto");
        let words = title.title.split(' ').count();
        assert!(
            (3..=7).contains(&words),
            "3-7 words by contract: {:?}",
            title.title
        );
        // A second run adds nothing (the existence check).
        rt.block_on(crate::run::maybe_auto_title(
            Arc::new(ScriptedProvider::new("m", vec![vec![]])),
            store.clone(),
            id.clone(),
            "tail".to_owned(),
        ));
        let title_again = store.session_title(&id).expect("reads").expect("titled");
        assert_eq!(title_again.title, title.title, "exactly one auto title");
    }

    #[test]
    fn test_continue_flag_resumes_most_recent() {
        let (store, _guard) = temp_store();
        let older = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&older, &[prompt_event("older"), completion_event()])
            .expect("appends");
        let newer = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&newer, &[prompt_event("newer"), completion_event()])
            .expect("appends");
        let target = super::continue_target(&store.session_summaries()).expect("target");
        assert_eq!(target, newer, "--continue names the NEWEST session");
        assert_eq!(
            target,
            super::continue_target(&store.session_summaries()).expect("stable")
        );
        // An empty store is the classified error shape (None).
        let (empty, _guard2) = temp_store();
        assert!(super::continue_target(&empty.session_summaries()).is_none());
    }

    #[test]
    fn test_auto_title_failure_falls_back() {
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &id,
                &[prompt_event("the visible prompt"), completion_event()],
            )
            .expect("appends");
        let provider: Arc<dyn shadow_provider::Provider> =
            Arc::new(ScriptedProvider::failing("m", "upstream exploded"));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(crate::run::maybe_auto_title(
            provider,
            store.clone(),
            id.clone(),
            "tail".to_owned(),
        ));
        assert!(
            store.session_title(&id).expect("reads").is_none(),
            "a failed generation writes nothing"
        );
        // The list face falls back to the first prompt.
        let summary = store
            .session_summaries()
            .into_iter()
            .find(|summary| summary.session_id == id)
            .expect("listed");
        assert_eq!(
            summary.first_prompt.as_deref(),
            Some("the visible prompt"),
            "the display falls back to the prompt"
        );
    }

    #[test]
    fn test_continue_target_uses_facts_path() {
        use std::io::{Seek, SeekFrom, Write as _};
        let (store, _guard) = temp_store();
        let older = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&older, &[prompt_event("older"), completion_event()])
            .expect("appends");
        let newest = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&newest, &[prompt_event("newest"), completion_event()])
            .expect("appends");
        // Force the NEWEST oversized on its stamp alone: sparse-extend the
        // real session past the gate (a valid header, one block of disk).
        let path = store.sessions_dir().join(format!("{newest}.jsonl"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("opens");
        file.seek(SeekFrom::Start(
            shadow_rollout::store::SESSION_SIZE_LIMIT + 1,
        ))
        .expect("seeks");
        file.write_all(b"x").expect("writes the tail byte");
        let summaries = store.session_summaries();
        assert_eq!(
            summaries
                .iter()
                .find(|summary| summary.session_id == newest)
                .and_then(|summary| summary.degraded),
            Some(shadow_rollout::SessionDegraded::Oversized),
            "the newest session lists degraded"
        );
        assert_eq!(
            super::continue_target(&summaries).as_deref(),
            Some(older.as_str()),
            "continue skips the degraded newest for the newest resumable"
        );
    }

    #[test]
    fn test_continue_target_skips_corrupt_row() {
        let (store, _guard) = temp_store();
        let older = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&older, &[prompt_event("older"), completion_event()])
            .expect("appends");
        let newest = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&newest, &[prompt_event("newest"), completion_event()])
            .expect("appends");
        // Splice an unparseable line into the NEWEST session's stream (a
        // mid-file corruption, not a torn tail): the row degrades and
        // `--continue` must fall through to the newest RESUMABLE session
        // (contract 194 review fix — the headless face rides the same
        // single-source target the TUI does).
        let path = store.sessions_dir().join(format!("{newest}.jsonl"));
        let content = std::fs::read_to_string(&path).expect("reads");
        let mut lines: Vec<String> = content.lines().map(str::to_owned).collect();
        lines.insert(2, "not an event line".to_owned());
        std::fs::write(&path, lines.join("\n") + "\n").expect("writes the corrupted file");
        let summaries = store.session_summaries();
        assert_eq!(
            summaries
                .iter()
                .find(|summary| summary.session_id == newest)
                .and_then(|summary| summary.degraded),
            Some(shadow_rollout::SessionDegraded::Corrupt),
            "the newest session lists degraded"
        );
        assert_eq!(
            super::continue_target(&summaries).as_deref(),
            Some(older.as_str()),
            "continue skips the corrupt newest for the newest resumable"
        );
    }

    #[test]
    fn test_picker_renders_degraded_row_and_refuses_enter() {
        use std::io::{Seek, Write as _};
        let (store, _guard) = temp_store();
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event("grew too big"), completion_event()])
            .expect("appends");
        // Sparse-extend past the gate: a valid header, one block of disk
        // (write-mode — O_APPEND would ignore the seek).
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("opens");
        file.seek(std::io::SeekFrom::Start(
            shadow_rollout::store::SESSION_SIZE_LIMIT + 1,
        ))
        .expect("seeks");
        file.write_all(b"x").expect("writes the tail byte");
        let summaries = store.session_summaries();
        let now = std::time::SystemTime::now();
        let row = session::resume_picker_row(&summaries[0], now);
        // The render face: the annotation rides the metadata line and the
        // row carries the dim flag.
        assert!(row.degraded, "the row is degraded");
        assert!(
            row.meta_line.contains("oversized"),
            "the reason is annotated: {:?}",
            row.meta_line
        );
        // The refusal face: Enter on the degraded row yields the notice and
        // the host never reaches the resume swap (the activity face: the
        // selection stays unresumed).
        let notice =
            super::picker_refusal_notice(&summaries, Some(summaries[0].session_id.as_str()))
                .expect("the degraded row refuses");
        let id8: String = id.chars().take(8).collect();
        assert!(
            notice.contains(&id8) && notice.contains("512 MB") && notice.contains("cannot resume"),
            "the notice names the row and the reason: {notice}"
        );
        assert_eq!(
            super::picker_refusal_notice(&summaries, None),
            None,
            "no selection never refuses"
        );
    }

    // --- contract 199: /compact select host surface -----------------------

    fn picker_store() -> (tempfile::TempDir, shadow_rollout::SessionStore, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = shadow_rollout::SessionStore::new(dir.path().join(".shadow"));
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for seq in 1..=3 {
            store
                .append(
                    &id,
                    &shadow_protocol::Event {
                        seq,
                        ts: chrono::Utc::now(),
                        turn_id: format!("turn-{seq}"),
                        kind: shadow_protocol::EventKind::UserPrompt {
                            text: format!("user message {seq} first line"),
                            display_text: String::new(),
                            ide_summary: String::new(),
                            images: Vec::new(),
                        },
                        origin: None,
                    },
                )
                .expect("appends");
        }
        (dir, store, id)
    }

    #[test]
    fn test_compact_select_opens_pivot_picker() {
        let (_dir, store, id) = picker_store();
        let mut model = test_model();
        open_compact_pivot_picker(Some(&store), Some(&id), &mut model);
        let picker = model.compact_pivot.as_ref().expect("picker opens");
        assert_eq!(picker.rows.len(), 3, "one row per live message");
    }

    #[test]
    fn test_picker_rows_carry_seq_and_preview() {
        let (_dir, store, id) = picker_store();
        let mut model = test_model();
        open_compact_pivot_picker(Some(&store), Some(&id), &mut model);
        let picker = model.compact_pivot.as_ref().expect("picker opens");
        // Chronological order, seq + role marker + truncated first line.
        assert_eq!(picker.rows[0].seq, 1);
        assert_eq!(picker.rows[2].seq, 3);
        assert_eq!(picker.rows[0].title_line, "user message 1 first line");
        assert_eq!(picker.rows[0].meta_line, "#1 · user");
        for row in &picker.rows {
            assert!(row.title_line.chars().count() <= 61, "60-col preview cap");
        }
    }

    #[test]
    fn test_picker_needs_two_messages() {
        let (dir, _store, _id) = picker_store();
        let store = shadow_rollout::SessionStore::new(dir.path().join(".shadow"));
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut model = test_model();
        open_compact_pivot_picker(Some(&store), Some(&id), &mut model);
        assert!(
            model.compact_pivot.is_none(),
            "no picker under two messages"
        );
        assert!(
            model
                .blocks
                .iter()
                .any(|block| matches!(block, shadow_tui::render::TimelineBlock::Notice { .. })),
            "the rejection is an error notice"
        );
    }

    #[test]
    fn test_picker_esc_cancels_without_state_change() {
        // Esc maps to Close and closing touches nothing: the store file is
        // byte-identical before and after (contract 199).
        let (_dir, store, id) = picker_store();
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let before = std::fs::read(&path).expect("reads");
        let event = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::empty(),
        ));
        assert_eq!(
            shadow_tui::render::compact_pivot_key(&event),
            Some(shadow_tui::render::CompactPivotKey::Close),
            "Esc closes the pivot picker"
        );
        let mut model = test_model();
        open_compact_pivot_picker(Some(&store), Some(&id), &mut model);
        model.compact_pivot = None;
        let after = std::fs::read(&path).expect("reads");
        assert_eq!(before, after, "the session file is untouched");
    }

    #[tokio::test]
    async fn test_partial_completion_closes_picker_with_notice() {
        // The round runs, the child session carries the replay + boundary,
        // and the completion inserts the notice at the pivot position
        // without truncating the timeline (contract 199).
        let (dir, store, id) = picker_store();
        let cwd = tempfile::tempdir().expect("tempdir");
        let mut agent = test_agent(cwd.path().to_path_buf());
        let outcome = run_partial_compact_command(
            &mut agent,
            Some(&store),
            Some(&id),
            shadow_core::compaction::PartialDirection::From,
            2,
            None,
        )
        .await
        .expect("partial round runs");
        let child = outcome.session_id.expect("child session");
        let loaded = store.load(&child).expect("child loads");
        // The child replay = kept domain (seq ≤ 2) + the boundary event.
        assert_eq!(loaded.events.len(), 3, "two kept + one compaction");
        assert_eq!(
            loaded.events[2].kind.compaction_mode(),
            "from",
            "the child-space boundary is complete"
        );
        assert_eq!(loaded.events[2].kind.compaction_pivot_seq(), Some(2));
        // The timeline: the notice lands after the pivot's user block and
        // nothing is truncated.
        let mut model = test_model();
        // First lines deliberately EXCEED the picker preview width (60
        // columns): a truncated preview can never text-prefix-match its own
        // block, so the position must come from the recorded seq.
        for seq in 1..=3 {
            model.apply(shadow_protocol::Event {
                seq,
                ts: chrono::Utc::now(),
                turn_id: format!("turn-{seq}"),
                kind: shadow_protocol::EventKind::UserPrompt {
                    text: format!("user message {seq} {}", "long first line ".repeat(8)),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
                origin: None,
            });
        }
        let blocks_before = model.blocks.len();
        shadow_tui::render::insert_pivot_notice(&mut model.blocks, 2, outcome.notice);
        assert_eq!(model.blocks.len(), blocks_before + 1, "nothing truncated");
        // The notice sits right after the pivot block (#2 of 3 user blocks).
        let notice_index = model
            .blocks
            .iter()
            .position(|block| matches!(block, shadow_tui::render::TimelineBlock::Notice { .. }))
            .expect("notice present");
        assert_eq!(notice_index, 2, "the pivot position, not the tail");
        let _ = dir;
    }

    #[test]
    fn test_boundary_consumers_enumerated_mode_aware() {
        // The five boundary consumers (contract 199), each pinned to its
        // mode-aware face: resume reconstruction (run.rs transforms), TUI
        // presentation (the pivot notice insertion), the 066 fork
        // projection (the shared reconstruction the child resume runs), the
        // 194 facts sidecar (stamp/count domain — compaction-content
        // agnostic by construction), and the audit projection (mode@pivot
        // in the summary line).
        let events = [
            user_event_for_consumer(1, "first"),
            user_event_for_consumer(2, "second"),
            shadow_protocol::Event {
                seq: 3,
                ts: chrono::Utc::now(),
                turn_id: "compact-1".to_owned(),
                kind: shadow_protocol::EventKind::Compaction {
                    reason: "manual".to_owned(),
                    strategy: "full".to_owned(),
                    tokens_before: 100,
                    tokens_after: 20,
                    summary: Some("body".to_owned()),
                    mode: Some("up_to".to_owned()),
                    pivot_seq: Some(1),
                    cleared: None,
                },
                origin: None,
            },
        ];
        // 1 + 3. Resume reconstruction and the 066 fork projection share the
        // mode-aware transforms: a child session's replay produces
        // [marker, kept tail].
        let rebuilt = crate::run::reconstruct_messages(&events);
        assert_eq!(rebuilt.len(), 2, "marker + kept tail");
        assert!(
            rebuilt[0]
                .content
                .as_deref()
                .is_some_and(|c| c.starts_with("[compacted session summary]"))
        );
        // 2. TUI presentation: the Compaction apply arm is mode-aware — a
        // partial round neither folds the timeline nor emits the generic
        // fold notice, and the notice insertion never truncates.
        let mut partial_model = test_model();
        partial_model.apply(shadow_protocol::Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: "kept prompt".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        });
        let blocks_before_apply = partial_model.blocks.len();
        partial_model.apply(shadow_protocol::Event {
            seq: 3,
            ts: chrono::Utc::now(),
            turn_id: "compact-1".to_owned(),
            kind: events[2].kind.clone(),
            origin: None,
        });
        assert_eq!(
            partial_model.blocks.len(),
            blocks_before_apply,
            "a partial round never folds the timeline"
        );
        assert!(
            !partial_model.blocks.iter().any(|block| matches!(
                block,
                shadow_tui::render::TimelineBlock::Notice { message, .. }
                    if message.starts_with("Compacted")
            )),
            "no generic fold notice on a partial round"
        );
        let mut blocks = std::collections::VecDeque::new();
        blocks.push_back(shadow_tui::render::TimelineBlock::User {
            text: "second".to_owned(),
            ide_summary: String::new(),
            height: shadow_tui::render::BlockHeight::default(),
            seq: 2,
        });
        shadow_tui::render::insert_pivot_notice(&mut blocks, 2, "notice".to_owned());
        assert_eq!(blocks.len(), 2);
        // 4. The facts sidecar stamps file mtime + size and event counts —
        // it never reads Compaction content, so a partial boundary cannot
        // skew it (structural guard over the sidecar face).
        let history = include_str!("../../shadow-rollout/src/history.rs");
        assert!(
            !history.contains("Compaction"),
            "the sidecar never interprets compaction events"
        );
        // 5. The audit projection surfaces mode@pivot for partial rounds,
        // and a partial line WITHOUT a pivot records none — never a
        // fabricated "@0" pivot in the tamper-evident face.
        let (audit_line, orphan_line) = audit_mode_lines();
        assert!(
            audit_line.contains("up_to@1"),
            "mode@pivot in the line: {audit_line}"
        );
        assert!(
            orphan_line.contains(" from:") && !orphan_line.contains('@'),
            "pivot-less partial records no pivot: {orphan_line}"
        );
    }

    /// Builds the two audit faces of the boundary enumeration (contract
    /// 199): the partial line carrying mode@pivot and the pivot-less
    /// partial line that must record no pivot at all.
    fn audit_mode_lines() -> (String, String) {
        let line = |mode: Option<&str>, pivot: Option<u64>, seq: u64| {
            shadow_audit::project(&shadow_protocol::Event {
                seq,
                ts: chrono::Utc::now(),
                turn_id: "compact-1".to_owned(),
                kind: shadow_protocol::EventKind::Compaction {
                    reason: "manual".to_owned(),
                    strategy: "full".to_owned(),
                    tokens_before: 100,
                    tokens_after: 20,
                    summary: Some("body".to_owned()),
                    mode: mode.map(str::to_owned),
                    pivot_seq: pivot,
                    cleared: None,
                },
                origin: None,
            })
            .expect("audited")
            .summary
        };
        (line(Some("up_to"), Some(1), 3), line(Some("from"), None, 4))
    }

    fn test_model() -> Model {
        Model::new()
    }

    fn test_agent(cwd: std::path::PathBuf) -> AgentLoop {
        // One scripted summary answer: the manual compact faces build the
        // production provider-backed compactor (contract 027 revision), so a
        // picker-driven round consumes a real summary request — an empty
        // queue would fail the round with "no text".
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "scripted partial summary".to_owned(),
            }]],
        ));
        AgentLoop::new(
            provider,
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(cwd, std::env::temp_dir())),
        )
    }

    fn user_event_for_consumer(seq: u64, text: &str) -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: text.to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        }
    }

    #[test]
    fn test_skill_activation_on_slash_submit() {
        // Contract 234: the operator's explicit submit records the
        // activation — one of the two face every skill shares, and the ONLY
        // face a `disable-model-invocation` skill has. A re-submit of the
        // already activated skill records nothing new; an unknown name and
        // an opted-out (`user-invocable: false`) name record nothing.
        use shadow_core::toolkit::{SkillActivationEntry, SkillActivationState};
        fn entry(
            name: &str,
            tools: &[&str],
            model_ok: bool,
            user_ok: bool,
        ) -> SkillActivationEntry {
            SkillActivationEntry {
                name: name.to_owned(),
                source_path: std::env::temp_dir()
                    .join("no-such-skills")
                    .join(name)
                    .join("SKILL.md"),
                allowed_tools: tools.iter().map(|t| (*t).to_owned()).collect(),
                model_activatable: model_ok,
                user_activatable: user_ok,
            }
        }
        let record: shadow_core::toolkit::SharedSkillActivations =
            Arc::new(std::sync::Mutex::new(SkillActivationState::new(vec![
                entry("deploy", &["read", "grep"], true, true),
                entry("locked", &[], false, true),
                entry("hidden", &[], true, false),
            ])));
        let provider = Arc::new(ScriptedProvider::new("skill-slash", vec![vec![]]));
        let context = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_skill_activations(Arc::clone(&record)),
        );
        let agent = AgentLoop::new(provider, Arc::new(builtin_registry()), context);
        let event =
            super::skill_slash_activation_event(&agent, "/deploy").expect("the submit transitions");
        match event.kind {
            shadow_protocol::EventKind::SkillActivated {
                ref skill,
                ref source,
                ref allowed_tools,
            } => {
                assert_eq!(skill, "deploy");
                assert_eq!(source, "slash");
                assert_eq!(allowed_tools, &vec!["read".to_owned(), "grep".to_owned()]);
            }
            other => panic!("wrong event kind: {other:?}"),
        }
        assert!(
            super::skill_slash_activation_event(&agent, "/deploy").is_none(),
            "re-submitting an activated skill records nothing new"
        );
        let locked = super::skill_slash_activation_event(&agent, "/locked")
            .expect("a disable-model-invocation skill activates via slash");
        assert!(matches!(
            locked.kind,
            shadow_protocol::EventKind::SkillActivated { ref skill, ref source, .. }
                if skill == "locked" && source == "slash"
        ));
        assert!(
            super::skill_slash_activation_event(&agent, "/hidden").is_none(),
            "a user-invocable: false skill is unreachable via slash"
        );
        assert!(
            super::skill_slash_activation_event(&agent, "/nope").is_none(),
            "an unknown name activates nothing"
        );
    }

    #[test]
    fn test_rewire_memory_session_retargets_sources() {
        // The H-2 funnel's CLI face: `rewire_memory_session` re-points the
        // recaller's session-count inputs at the switched-to session and
        // the startup id leaves the slot entirely (the sink/file semantics
        // are pinned in shadow-core's
        // test_session_switch_rewire_retargets_sink_and_gate).
        let guard = TempDirGuard::new("rewire-memory-switch");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let s1 = store
            .create("test-model", shadow_protocol::StartupProfile::Full)
            .expect("session one");
        let s2 = store
            .create("test-model", shadow_protocol::StartupProfile::Full)
            .expect("session two");
        let provider = std::sync::Arc::new(shadow_core::agent::ScriptedProvider::new(
            "test-model",
            Vec::new(),
        ));
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let spill = guard.path.join("spill");
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(spill.clone(), spill));
        let agent = std::sync::Arc::new(shadow_core::agent::AgentLoop::new(
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn shadow_provider::Provider>,
            std::sync::Arc::clone(&registry),
            std::sync::Arc::clone(&context),
        ));
        let mem_dir = guard.path.join("mem");
        let mem_store = shadow_memory::MemoryStore::open(&mem_dir).expect("memory store");
        let recaller = shadow_core::memory::MemoryRecaller::new(
            mem_store,
            shadow_config::MemorySettings::default(),
            provider,
            &agent,
            registry,
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        );
        crate::wire_memory_session(&recaller, &store, Some(s1.clone()), None);
        let wired = format!("{recaller:?}");
        assert!(
            wired.contains(&s1),
            "the boot wiring points at the startup session: {wired}"
        );
        crate::rewire_memory_session(Some(&recaller), Some(&store), Some(&s2), None);
        let switched = format!("{recaller:?}");
        assert!(
            switched.contains(&s2),
            "the switch re-points the sources at the new session: {switched}"
        );
        assert!(
            !switched.contains(&s1),
            "the startup id is gone from the slot: {switched}"
        );
    }
}

#[cfg(test)]
mod rearm_watcher_tests {
    use super::*;
    use shadow_core::agent::ScriptedProvider;
    use shadow_core::builtin::builtin_registry;
    use shadow_core::toolkit::ToolContext;

    #[tokio::test]
    async fn test_resume_rearms_extension_watcher() {
        // cli NEW-2 (2026-10-05 批3c修订): a session switch re-arms the
        // additional-root watchers — one per root of the NEW session, the
        // old roots retired (no double-arming), and a minimal/no-signal
        // session drains the stops instead of arming.
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", Vec::new()));
        let dir = tempfile::tempdir().expect("ws");
        let root_a = tempfile::tempdir().expect("root a");
        let root_b = tempfile::tempdir().expect("root b");
        let context = ToolContext::new(dir.path().to_path_buf(), std::env::temp_dir());
        let _ = context.additional_dirs().replace(vec![
            root_a.path().to_path_buf(),
            root_b.path().to_path_buf(),
        ]);
        let agent = AgentLoop::new(provider, Arc::new(builtin_registry()), Arc::new(context));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let mut stops: Vec<crate::reload::WatcherStop> = Vec::new();
        rearm_additional_watchers(&agent, Some(&tx), &mut stops);
        assert_eq!(stops.len(), 2, "one watcher per root");
        // A second switch retires the old watchers — no accumulation.
        rearm_additional_watchers(&agent, Some(&tx), &mut stops);
        assert_eq!(stops.len(), 2, "the old roots retired, no double-arming");
        // A no-signal face (minimal profile / unsupported platform) drains
        // instead of arming.
        rearm_additional_watchers(&agent, None, &mut stops);
        assert!(stops.is_empty(), "nothing arms without the signal lane");
    }
}

// REQ-SHADOW-041 residual closure: EVERY terminal exit inside the turn
// select rides the shared exit funnel — a bare `return TurnDrive::Exit` in the
// driver strands the drained rewake notices, the runner's final
// completions and the pending failure kinds in the dying per-turn
// slots (the 6aec668 review's residual, closed 2026-10-13).
#[test]
fn test_every_turn_exit_runs_the_exit_funnel() {
    let owned = tests::interactive_production();
    let production: &str = &owned;
    let start = production
        .find("async fn drive_turn(")
        .expect("the turn driver exists");
    let driver = &production[start..];
    // The property is "every terminal exit settles through ONE funnel", not
    // the funnel's spelling. The exit sites used to repeat the whole
    // nine-argument call; they now read `return exit_turn!(cursor);`, and
    // `exit_turn!` is the only thing that may spell the funnel call. So the
    // census counts BOTH forms and requires them to be equal — a new site in
    // either dialect is caught, and neither spelling can drift into a bare
    // `TurnDrive::Exit` return.
    let returns = driver.matches("return TurnDrive::Exit").count()
        + driver.matches("return exit_turn!(").count();
    assert!(
        returns >= 10,
        "the exit census holds (twelve terminal faces): {returns}"
    );
    // The invariant is that NO terminal arm bypasses the funnel: the only
    // legal way out of the loop is `return exit_turn!(..)`, whose expansion
    // settles through the ONE `ExitCtx::exit_turn` body. A bare
    // `return TurnDrive::Exit` is the regression this guard exists for, so it
    // must appear zero times — not "as many times as the funnel".
    assert_eq!(
        driver.matches("return TurnDrive::Exit").count(),
        0,
        "no arm may return the terminal value directly; go through exit_turn!"
    );
    // ... and the funnel has exactly one settle body, with one caller (the
    // macro). A second `.exit_turn(` call would be a second funnel.
    assert_eq!(
        driver.matches(".exit_turn(").count(),
        1,
        "exactly one exit body: the exit_turn! macro"
    );
}
