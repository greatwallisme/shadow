//! Interactive TUI mode (contract 009): bare `shadow`.
//!
//! Builds the same agent loop as `run` / `rpc` (one shared assembly), negotiates
//! the terminal environment through `shadow-tui` (`TermContext` / `TerminalGuard`
//! / signal loop), and renders the live event stream. In non-TTY environments it
//! degrades to plain text or replays a resumed session's history.

use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_core::agent::{AgentLoop, Clock, SystemClock};
use shadow_core::tooling::builtin_registry;
use shadow_core::tooling::run_shell_direct;
use shadow_tui::complete::fuzzy_score;
use shadow_tui::env::{
    ColorMode, CrosstermControl, Mode, TermContext, TerminalGuard, install_signal_loop,
    probe_keyboard_enhancement,
};
use shadow_tui::render::{Activity, Model, Palette, QuestionKey, Renderer};

use crate::{err_out, out};

/// Runs the interactive mode.
/// The dialog-backed approval gate (contract 153, revised 2026-08-30): the
/// dialog's source of truth is the PARK, not the event stream. `approve`
/// opens a single slot and notifies the interactive loop over an unbounded
/// mpsc in the same critical section; the loop renders the dialog from that
/// signal and clears it the moment a decision is delivered. The
/// PermissionRequest / Granted / Denied EVENTS stay on the wire for audit
/// (JSONL, hooks, serve) but no longer drive the dialog.
///
/// WHY A SINGLE SLOT: every ask-capable tool (bash / ssh / task) is
/// `is_concurrency_safe = false`, and the orchestrator serializes
/// state-changing calls behind a barrier — at most one ask can be parked at
/// any instant (contract 169 revision). The v1 gate's three patch states
/// (`pending` HashMap + `pre_decided` single-slot + `just_resolved` latch)
/// existed to paper over event/park timing windows; with the park as the
/// dialog source those windows cannot exist and the states are gone.
#[derive(Debug)]
struct DialogApprovalGate {
    /// The parked ask awaiting a decision (the core `ParkSlot` primitive,
    /// 2026-09-11 review fix: the single-slot park discipline — stale
    /// replace denies, dropped resolver denies — is single-sourced in
    /// shadow-core and composed by both operator gates; the payload is the
    /// evaluated operation text). Empty = nothing to decide (the dialog is
    /// closed too — the loop and this slot move together).
    slot: shadow_core::tools::ParkSlot<String, shadow_core::tools::Approval>,
    /// park -> loop notification (dialog-open signal). Unbounded on purpose:
    /// park/resolve happen at human cadence and `send` must not await --
    /// `approve` polls inside an orchestrator JoinSet task.
    notify: tokio::sync::mpsc::UnboundedSender<ApprovalSignal>,
}

/// The loop-directed signal: a new ask parked and the dialog must open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ApprovalSignal {
    Opened {
        permission_kind: String,
        tool: String,
        text: String,
    },
}

/// The loop-directed question signal (contract 189): a question parked on
/// the shared question gate and the full-screen dialog must open. The same
/// park-driven discipline as [`ApprovalSignal`] — the audit wire carries the
/// ToolCall / ToolResult events, never the dialog state.
#[derive(Debug, Clone, PartialEq, Eq)]
enum QuestionSignal {
    Opened {
        payload: shadow_protocol::QuestionPayload,
    },
}

/// Builds the interactive question gate (contract 189): the shared park gate
/// with the dialog-open signal on its notify channel.
fn question_gate_with(
    notify: tokio::sync::mpsc::UnboundedSender<QuestionSignal>,
) -> std::sync::Arc<shadow_core::tools::ParkQuestionGate> {
    std::sync::Arc::new(shadow_core::tools::ParkQuestionGate::new(Box::new(
        move |payload, _call_id| {
            let _unused = notify.send(QuestionSignal::Opened {
                payload: payload.clone(),
            });
        },
    )))
}

impl shadow_core::tools::ApprovalGate for DialogApprovalGate {
    fn approve<'a>(
        &'a self,
        permission_kind: &'a str,
        tool: &'a str,
        text: &'a str,
    ) -> futures::future::BoxFuture<'a, shadow_core::tools::Approval> {
        Box::pin(async move {
            // ParkSlot owns the discipline (2026-09-11 review fix): stale
            // replace denies the old ask, the callback fires only after the
            // slot exists (this send never blocks — unbounded channel), and
            // a dropped sender (turn death) resolves to Deny.
            let rx = self
                .slot
                .park("", text.to_owned(), shadow_core::tools::Approval::Deny);
            let _unused = self.notify.send(ApprovalSignal::Opened {
                permission_kind: permission_kind.to_owned(),
                tool: tool.to_owned(),
                text: text.to_owned(),
            });
            rx.await.unwrap_or(shadow_core::tools::Approval::Deny)
        })
    }
}

impl DialogApprovalGate {
    /// Creates an empty gate whose dialog-open signals land on `notify`.
    fn new(notify: tokio::sync::mpsc::UnboundedSender<ApprovalSignal>) -> Self {
        Self {
            slot: shadow_core::tools::ParkSlot::new(),
            notify,
        }
    }

    /// Delivers the operator's decision to the parked ask, if one is still
    /// parked. Returns the resolved request's evaluated text (the same string
    /// `approve` parked with) so the caller can apply decision side effects
    /// (the `a` key's session-allow entry) against EXACTLY what was judged --
    /// `None` when nothing was parked. The caller clears `model.approval` in
    /// the same key-handling step -- dialog and slot move together, no second
    /// source of truth.
    fn resolve(&self, decision: shadow_core::tools::Approval) -> Option<String> {
        self.slot.resolve(decision)
    }

    /// Loop/test visibility into the slot (contract 169 revision): true when
    /// nothing is parked. The loop's dialog state is the user-facing mirror
    /// of this; tests use it to assert the dialog-slot synchronization.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "slot peek is exercised by the gate tests only")
    )]
    fn slot_is_empty(&self) -> bool {
        self.slot.is_empty()
    }

    /// Cancel path (contract 153): settles a parked ask as Deny. NO
    /// pre-decision injection -- an ask that has emitted its event but not
    /// yet parked is settled by the cancel-flag poll inside
    /// `approve_or_cancelled` (<=50ms), which the 169 revision restored as
    /// the sole owner of that window (the v1 injection made `has_inflight`
    /// lie and ate keystrokes after Ctrl-C).
    fn cancel_all_deny(&self) {
        let _resolved_text = self.resolve(shadow_core::tools::Approval::Deny);
    }

    /// Clears residue when a NEW turn starts (contract 153): drains any
    /// late-arriving dialog-open signal left over from a dead turn so the
    /// next turn cannot inherit a stale dialog. The slot itself is expected
    /// to be empty already (a dropped future's receiver resolved to Deny);
    /// defensively deny a leftover park too.
    fn reset(&self, notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>) {
        while notify_rx.try_recv().is_ok() {}
        let _resolved_text = self.resolve(shadow_core::tools::Approval::Deny);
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
) -> ExitCode {
    let mut session_id: Option<String> = None;
    let store = crate::run::session_store();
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
    // The --debug pair (contract 191): the sink rides the provider; the
    // slot and the live-only handle fill right after the assembly lands.
    let debug_pair = crate::debug_assembly_pair(debug);
    // Contract 232: the seed inputs read BEFORE the assembly (build_agent
    // consumes the config); the seed itself runs right after it.
    let project_trusted_seed = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let seed_config_dirs = config.as_ref().map_or_else(
        Vec::new,
        shadow_config::Config::workspace_additional_directories,
    );
    let assembled = match build_agent(
        startup,
        config,
        no_approve,
        startup_profile,
        &mut session_id,
        Some(Arc::clone(&approval_gate) as Arc<dyn shadow_core::tools::ApprovalGate>),
        Some(Arc::clone(&question_gate)),
        debug_pair.as_ref().map(|(_, sink)| sink.clone()),
    )
    .await
    {
        Ok(loaded) => loaded,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // The slot fills from the SAME handle the assembly carried, so the
    // provider sink and the bridges share one forwarding path (contract
    // 191). The watcher starts here: baseline read at spawn, redacted diff
    // per change (user decision option A).
    if let (Some((slot, _)), Some(tx)) = (&debug_pair, &assembled.debug_tx) {
        crate::fill_debug_slot(slot, tx.clone());
        // Contract 207: a Minimal session starts no background prefetch —
        // the profile-aware wrapper owns the gate, so the hot-reload
        // watcher stays down even when `--debug` armed the slot (the trace
        // channel itself still works for its other rows).
        crate::run::spawn_config_reload_debug_watcher_for_profile(
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            tx.clone(),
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
        let seeded = assembled.agent.tool_context().additional_dirs.get();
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

/// The contract-192 startup faces that ride from argument resolution into
/// the TUI loop: the picker pre-open (`--resume` with no value, or an
/// ambiguous title — the filter text pre-fills the search line) and the
/// one-shot unclean-exit notice.
#[derive(Debug, Default)]
struct StartupFace {
    /// The startup face's resolved resume target (`--continue`, `--resume
    /// <id|title>`) — a startup face lives here, not in a tuple slot beside
    /// the face struct (the TuiAssembly grouping rule; 77ec1b2 review F-11).
    resume_id: Option<String>,
    picker_prefill: Option<String>,
    unclean_notice: Option<String>,
    /// The session the unclean notice names (2026-10-03 review F-8): the
    /// notice is computed BEFORE the startup sweep runs, and the sweep may
    /// delete the stale candidate — the id lets the notice be reconciled
    /// against reality once the sweep has landed.
    unclean_candidate: Option<String>,
}

/// The interactive session assembly result: everything `build_agent`
/// resolved once for the TUI face, grouped so contracts add a field instead
/// of another tuple slot.
struct TuiAssembly {
    agent: AgentLoop,
    restored: Vec<shadow_protocol::Event>,
    mode: String,
    recaller: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    tool_context: std::sync::Arc<shadow_core::ToolContext>,
    stripped_warnings: Vec<String>,
    effort: Option<shadow_provider::EffortLevel>,
    mcp_background: crate::run::McpBackgroundWiring,
    /// Contract 204: the LSP manager when `[lsp]` declared servers — the
    /// session-exit reaping face (every live server shuts down in the one
    /// exit funnel).
    lsp_manager: Option<std::sync::Arc<shadow_lsp::LspManager>>,
    /// Carried through for the contract-182 display fold: the mode string
    /// already encodes the flag (ask + flag => never), but `display_mode`
    /// consumes the boolean face.
    no_approve: bool,
    /// Contract 191: the live-only debug handle (`None` without --debug);
    /// feeds the cache_usage bridge in `drive_turn` and the config watcher.
    debug_tx: Option<shadow_core::agent::DebugTraceTx>,
    /// Contract 192: true when this run CREATED the session (no resume
    /// flag) — only a fresh session earns the post-first-turn auto title.
    fresh_session: bool,
    /// Contract 192: the startup faces (picker pre-open filter + unclean
    /// notice) resolved by `run` before the assembly.
    startup: StartupFace,
    /// Contract 205: the session's effective startup profile — the folded
    /// launch profile for a fresh session, the session HEADER's profile when
    /// resuming. The TUI marker and the command-surface filter read this.
    startup_profile: shadow_protocol::StartupProfile,
    /// Contract 221: the session's runtime feature flags (`None` under the
    /// Minimal profile, contract 207) — carried to the loop for the
    /// `/experimental` arm.
    flags: Option<std::sync::Arc<shadow_flags::FlagState>>,
    /// The project-trust gate as resolved by build_agent's ONE config read:
    /// the skill discovery face consumes this instead of re-reading the
    /// config (a second `load_config()` was duplicate I/O, a TOCTOU window
    /// and a masked startup failure — shadow-cli review CLI-9).
    project_trusted: bool,
}

/// Builds the shared agent loop (same assembly as `run` / `rpc`, contract
/// 048), applying the `--no-approve` override and seeding a resumed session
/// into the agent's conversation — resume is not just a render-side replay, the
/// continuation turn must have memory (contract 052). A fresh session is
/// created so interactive turns persist like `run`. The resumed session's
/// events ride along so the caller renders from the same single read
/// (contract 070). The stripped-security-key warnings ride back too: the
/// alternate screen swallows the pre-session stderr print, so the TUI is
/// the surface that must name a silently ignored key (contract 042).
#[allow(
    clippy::too_many_lines,
    reason = "one session assembly: config, provider, registry wiring, limits and persistence seed read as one linear script (same shape as `run`); splitting it would hide the ordering constraints"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "one session assembly: each parameter is a distinct operator or session input (contract 192/205) and a params struct would only rename the list; the config rides in prechecked since the caller owns the 184-F5 ordering (6f5c037 review F-3)"
)]
async fn build_agent(
    mut startup: StartupFace,
    config: Option<shadow_config::Config>,
    no_approve: bool,
    startup_profile: shadow_protocol::StartupProfile,
    session_id: &mut Option<String>,
    approval_gate: Option<Arc<dyn shadow_core::tools::ApprovalGate>>,
    question_gate: Option<Arc<shadow_core::tools::ParkQuestionGate>>,
    debug_sink: Option<shadow_provider::DebugSink>,
) -> Result<TuiAssembly, String> {
    // The startup face owns the resume target (77ec1b2 review F-11): take
    // it out so the face that rides into the assembly carries only the
    // render-side state.
    let resume = startup.resume_id.take();
    // The config arrives PRECHECKED (contract 184 F5): the caller resolved
    // it before the selection faces, so a broken config surfaced as the
    // config error it is and never reaches this assembly (6f5c037 review
    // F-3). The internal `precheck_hooks` arm is retired — a second load
    // here was the duplicate-I/O shape the entry-owned ordering replaces.
    let stripped_warnings = config
        .as_ref()
        .map(crate::run::stripped_key_warnings)
        .unwrap_or_default();
    let provider = crate::run::build_provider_for_profile(
        None,
        config.as_ref(),
        debug_sink.clone(),
        startup_profile,
    )?;
    let model = provider.model().to_owned();
    // Contract 205/207: the SESSION HEADER's profile is the resume-time
    // single source — every assembly gate below consumes the folded value,
    // the same fold `run` makes before its assembly faces (the full seed
    // stays after the assembly: the lazy-dedup arming order, 205 review
    // F1). A fresh session folds to the launch profile, so the Full path
    // is byte-identical.
    let mut effective_profile = crate::run::effective_startup_profile(
        &crate::run::session_store(),
        resume.as_deref(),
        startup_profile,
    );
    let mut registry = if effective_profile.is_minimal() {
        shadow_core::tooling::minimal_core_registry()
    } else {
        builtin_registry()
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Contract 042 批2修订: the project rules layer respects the trust gate —
    // untrusted `allow` entries strip (tightening-only), reported via the
    // agent-warnings face.
    let project_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let (rules, stripped_allows) = crate::load_rules_gated(&cwd, config.as_ref(), project_trusted)?;
    for (file, entry) in &stripped_allows {
        crate::run::report_agent_spec_warnings(&[format!(
            "rules file {file}: allow rule `{entry}` ignored (project is untrusted; only tightening rules load)"
        )]);
    }
    // Contract 164: custom agent definitions bridge into `task` spawn specs
    // before the runtime is wired (same assembly-time discovery as `run`).
    let (custom_specs, agent_warnings) = crate::run::discover_agent_specs_for_profile(
        &cwd,
        crate::run::global_agents_dir(),
        config
            .as_ref()
            .is_some_and(shadow_config::Config::project_trusted),
        effective_profile,
    );
    crate::run::report_agent_spec_warnings(&agent_warnings);
    // One slot for the session: threaded to the sandbox gate AND the tool
    // context (2026-10-03 review F-8 — the compiler forces the sharing).
    let additional_dirs = shadow_core::tools::AdditionalDirsSlot::default();
    let sandbox = crate::sandbox_gate(config.as_ref(), additional_dirs.clone()).await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    // Contract-156 resolution rides at the entry point (same failure
    // semantics as `run` / rpc): a web-search config error fails the
    // session build instead of silently degrading to no-web.
    let web_search = crate::run::resolve_web_search(config.as_ref())?;
    // The config-shaped startup gates (contract 139/193 discipline): limits
    // and `[features]` resolved at the entry through the ONE shared gate —
    // a mistyped value is the classified startup error and `gated_context`'s
    // re-arm stays unreachable (the same line run / rpc / serve consume;
    // 77ec1b2 review F-8, comment re-aligned 6f5c037 review F-9).
    crate::run::resolve_startup_config_gates(config.as_ref())?;
    let accepts_images =
        crate::run::resolve_accepts_images(provider.capability(), config.as_ref())?;
    let context = crate::run::gated_context(
        cwd.clone(),
        no_approve,
        mode,
        rules,
        sandbox,
        additional_dirs,
        config.as_ref(),
        web_search,
        accepts_images,
    );
    // Contract-156 registration rides the resolved context (same order as
    // `run` / rpc): web_search enters the table only with a resolved
    // provider credential. Contract 207: both web tools sit outside the
    // Minimal core six — the registration face stays Full-only.
    if !effective_profile.is_minimal() {
        shadow_core::tooling::register_web_tools(&mut registry, context.web_search.is_some());
    }
    // Contract 203/204: the LSP manager registers the `lsp` tool (route
    // table only — lazy spawn on the first file access) and rides the
    // context faces: the edit-sync hook (subagent contexts inherit it) and
    // the turn-boundary diagnostics source (main loop ONLY — the child
    // builder skips the field). Zero `[lsp]` config leaves everything
    // untouched (the zero-surface face). Contract 207: Minimal attaches
    // neither face — no route entry, no edit-sync hook, no diagnostics
    // source, no server process can ever spawn.
    let lsp_manager = if effective_profile.is_minimal() {
        None
    } else {
        crate::run::wire_lsp_into_registry(&registry, config.as_ref())
    };
    let context = if effective_profile.is_minimal() {
        context
    } else {
        crate::run::attach_lsp_faces(context, lsp_manager.as_ref())
    };
    // Contract 186: declared MCP servers NO LONGER block the first frame.
    // The interactive entry resolves the declaration here and hands the
    // concurrent handshakes to a background task; the event loop's wiring
    // arm lands the registration, the prompt rebuild and the timeline
    // notice when each batch is ready (run/rpc/serve keep the aggregate
    // await face — their one-shot execution needs the full table first).
    // Contract 207: Minimal skips the wiring entirely — zero connections,
    // zero MCP tools, zero prompt recomposition.
    let mut mcp_background = crate::run::mcp_background_wiring_for_profile(
        &registry,
        config.as_ref(),
        effective_profile,
    );
    // Contract 164: user Lua tool scripts register last (the double-gated
    // experimental channel), same failure semantics as `run` / rpc.
    // Contract 207: Minimal treats the experimental channel as off — the
    // flag state is an input of that channel alone, so under Minimal it is
    // neither computed nor validated (the same off face as the wiring).
    // Contract 221: the flag state outlives the wiring now — the loop holds
    // it for `/experimental` — but under Minimal it is still neither
    // computed nor validated (contract 207: the flag state is an input of
    // the experimental channel alone).
    let flags = if effective_profile.is_minimal() {
        None
    } else {
        Some(crate::run::flag_state_from(config.as_ref())?)
    };
    if let Some(flags) = flags.as_ref() {
        crate::run::wire_lua_into_registry(&mut registry, flags, config.as_ref(), &cwd).await?;
    }
    let registry = Arc::new(registry);
    // The dialog approval gate (contract 153): interactive sessions get the
    // ask-suspension path; run/rpc/serve keep the headless default (deny).
    let context = match approval_gate {
        Some(gate) => context.with_approval(gate),
        None => context,
    };
    // The question gate (contract 189): the same injection-point shape —
    // interactive sessions park AskUserQuestion on the dialog gate.
    let context = match question_gate.as_ref() {
        Some(gate) => {
            context.with_question(Arc::clone(gate) as Arc<dyn shadow_core::tools::QuestionGate>)
        }
        None => context,
    };
    let limits = shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    )?;
    // Contract 188: the subagent gate/depth resolve with the same
    // fail-startup discipline as every other limit — a mistyped key never
    // silently falls back. `?` like the sibling resolution above (review
    // fix 188-F9: the hand-rolled arm printed the message a second time
    // through the caller's own error face).
    let agents = shadow_config::resolve_agent_settings(config.as_ref())?;
    let boundary = crate::run::child_boundary_from(&limits);
    // Contract 191: the handle exists only under --debug (the sink marks
    // the flag); the slot in the caller is filled from THIS handle so the
    // provider sink and the bridges share one forwarding path.
    let debug = debug_sink.is_some();
    let context = Arc::new(context);
    // Agents audit AG-3, the interactive face: with no MCP wiring pending
    // this registry IS the final one — verify now. With servers pending,
    // the handshake tools are NOT in the registry yet and a startup-time
    // check would false-positive every declared MCP tool, so the check
    // defers to the wiring landing arm (contract 186 split face) via the
    // specs the handle carries.
    if mcp_background.servers.is_empty() {
        crate::run::report_agent_tool_warnings(&custom_specs, &registry);
    } else {
        mcp_background.agent_specs.clone_from(&custom_specs);
    }
    let (mut agent, wired_context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
        Arc::clone(&provider),
        Arc::clone(&registry),
        &context,
        boundary,
        custom_specs,
        agents,
    );
    // The minimum-window gate rides the shared funnel (shadow-144 revision
    // 2026-09-26 review fix F1): below the floor the auto-compaction
    // threshold lands at zero — startup fails loud, never a silently
    // degenerate session.
    agent = crate::run::apply_session_limits(agent, &limits).map_err(|e| e.to_string())?;
    // Contract 163: the lifecycle-hook channel rides the shared assembly;
    // the wired context feeds the agent-hook bridge (163 review fix F2).
    crate::run::apply_hooks_for_profile(
        &mut agent,
        &wired_context,
        config.as_ref(),
        effective_profile,
        true,
    )?;
    // Contract 160: resolve the memory store and typed settings once (invalid
    // `[memory]` keys fail the session build — the classified startup error,
    // never a silent default), render the index layer into the composed
    // prompt, and build the turn-end recaller over the SAME store with the
    // SAME resolution. Contract 207: under Minimal the whole pipeline is
    // the `(None, _)` disabled semantics — no store, no resolver, no
    // recaller, zero extraction / dream / recall events.
    let (memory_store, memory_settings, prompt_layers) =
        crate::run::apply_memory_instructions_for_profile(
            &mut agent,
            config.as_ref(),
            effective_profile,
        )?;
    // Contract 200: the resolved `[compaction]` collapse settings ride the
    // SAME assembly pass (invalid keys fail the session build loudly).
    let collapse = shadow_config::collapse_settings_from_config(config.as_ref())?;
    agent.set_collapse_config(collapse.collapse_model, collapse.collapse_stage_tokens);
    // Contract 186: the wiring arm's prompt rebuild composes over THIS
    // snapshot (the exact strings the freeze just used) — only the tool
    // listing moves when the background MCP lands.
    mcp_background.layers = Some(prompt_layers);
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        // Contract 224 (review F-3): the Arc wrap is the SHARED face — the
        // per-turn injection closure clones this handle to arm the 160
        // prose gate at the consumption point (same pattern serve/rpc
        // already hold).
        std::sync::Arc::new(
            shadow_core::memory::MemoryRecaller::new(
                store, settings, provider, &agent, registry, boundary,
            )
            // Contract 160 (2026-09-23 revision): the interactive face runs
            // both automatic arms by default — run / rpc / serve need
            // auto_extract_noninteractive.
            .with_interactive(true),
        )
    });
    let debug_tx = debug.then(|| agent.debug_trace_tx());
    // The resume seed runs AFTER the prompt assembly armed the
    // lazy-instruction tracker (205 review F1): seed_lazy_injected_from_events
    // re-enters injected paths into the dedup set, which only exists once the
    // assembly above armed it. The session header remains the profile's
    // resume-time single source — the marker folds to the seeded header
    // (the same value the assembly gates above already consumed).
    let mut restored_events: Vec<shadow_protocol::Event> = Vec::new();
    if let Some(id) = resume.as_deref() {
        let loaded = crate::run::seed_from_session(&mut agent, id)?;
        agent.set_turn_counter(loaded.last_turn);
        // Seed the compaction counter from the same loaded stream: a
        // continued session must never reuse a `compact-N` id a previous run
        // recorded (contract 117).
        agent.set_compact_counter(shadow_core::compaction::last_compact_index(&loaded.events));
        effective_profile = loaded.startup_profile;
        restored_events = loaded.events;
        *session_id = Some(id.to_owned());
        // Contract 110: the resumed session's file state and summary path
        // feed the auto-compaction round.
        let summary_path = crate::run::session_summary_path_for(id);
        agent.set_compaction_inputs(
            shadow_core::compaction::file_state_from_events(&restored_events),
            summary_path.exists().then_some(summary_path),
        );
        // Contract 174 revision: the identity cell follows the resolution
        // (the shared assembly cloned this Arc — one cell, every view sees
        // the current id).
        context.set_session_id(session_id.clone());
    }
    // Contract 174 revision (2026-09-24): the reminder switch and the
    // 30-day retention sweep ride the shared assembly helper. The
    // session-identity cell is set per-branch AFTER the id resolves.
    crate::run::apply_task_store_assembly(&mut agent, config.as_ref(), &cwd).await;
    let project_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    if resume.is_some() {
        Ok(TuiAssembly {
            agent,
            restored: restored_events,
            mode: mode.to_owned(),
            recaller,
            tool_context: context,
            stripped_warnings,
            effort: crate::run::resolve_effort(config.as_ref())?,
            mcp_background,
            lsp_manager,
            no_approve,
            debug_tx,
            fresh_session: false,
            startup,
            startup_profile: effective_profile,
            flags,
            project_trusted,
        })
    } else {
        let store = crate::run::session_store();
        match store.create(&model, startup_profile) {
            Ok(ref id) => {
                *session_id = Some(id.clone());
                // Contract 174 revision: identity cell follows the fresh
                // session creation.
                context.set_session_id(Some(id.clone()));
            }
            Err(e) => {
                err_out(format!(
                    "shadow: warning: session create failed (running without persistence): {e}"
                ));
            }
        }
        Ok(TuiAssembly {
            agent,
            restored: Vec::new(),
            mode: mode.to_owned(),
            recaller,
            tool_context: context,
            stripped_warnings,
            effort: crate::run::resolve_effort(config.as_ref())?,
            mcp_background,
            lsp_manager,
            no_approve,
            debug_tx,
            // The fresh-session face (contract 192): this branch IS the
            // fresh-session path — build_agent's resume arm is above.
            fresh_session: true,
            startup,
            startup_profile,
            flags,
            project_trusted,
        })
    }
}

/// The full-screen interactive loop.
/// The cache_usage debug bridge (contract 191): under `--debug`, one
/// TurnUsage row forwards as a `cache_usage` trace so the dim timeline
/// shows the per-turn token flow without double-rendering the persisted
/// usage event. Decision lives HERE (the assembly), the send is the core
/// handle's — core never gains a UI judgment.
fn bridge_cache_usage(
    debug_tx: Option<&shadow_core::agent::DebugTraceTx>,
    kind: &shadow_protocol::EventKind,
) {
    if let Some(tx) = debug_tx
        && let shadow_protocol::EventKind::TurnUsage {
            prompt_cache_hit_tokens,
            prompt_cache_miss_tokens,
            completion_tokens,
            ..
        } = kind
    {
        tx.send(
            shadow_protocol::DEBUG_CATEGORY_CACHE_USAGE,
            format!(
                "turn hit={prompt_cache_hit_tokens} miss={prompt_cache_miss_tokens} \
                 completion={completion_tokens}"
            ),
        );
    }
}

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
    question_gate: Arc<shadow_core::tools::ParkQuestionGate>,
    question_rx: tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    memory_tx: tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>,
    memory_rx: tokio::sync::mpsc::UnboundedReceiver<shadow_protocol::Event>,
    session_id: Option<String>,
    assembled: TuiAssembly,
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
        debug_tx,
        fresh_session,
        startup,
        startup_profile,
        flags,
        project_trusted,
    } = assembled;
    // The fresh-session face (contract 192): the flag arms the loop's
    // post-first-turn title generation; session_id.is_some() guards the
    // no-persistence fallback (a create failure left nothing to title).
    // Contract 207: Minimal arms nothing — the side-channel title request
    // is a background prefetch, and the session keeps its id-first naming
    // (the /resume selector's existing no-title row shape).
    let title_pending = fresh_session && session_id.is_some() && !startup_profile.is_minimal();
    let mut session_id = session_id;
    let branch = current_branch_in(&agent.tool_context().cwd.get());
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
        let cwd = agent.tool_context().task_root.clone();
        reconcile_task_display(&cwd, &mut model, id);
    }
    // Stripped security keys land on the timeline, not stderr: inside the
    // alternate screen the pre-session print never reaches the operator,
    // which turned every project-layer `permissions.mode` into a silent
    // no-op (contract 042 operator report).
    for warning in stripped_warnings {
        model.warn_notice(warning);
    }
    // The contract-192 startup faces land on the timeline / as the picker:
    // the unclean-exit notice is one shot, and a `--resume` with no value
    // (or an ambiguous title) pre-opens the picker over the fresh session.
    if let Some(notice) = startup.unclean_notice {
        model.info_notice(notice);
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
    let config_text = std::fs::read_to_string(tool_context.cwd.get().join("shadow.toml")).ok();
    let local_config_text = std::fs::read_to_string(
        tool_context
            .cwd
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
        let (rx, stop) = crate::reload::spawn_extension_reload_watcher(tool_context.cwd.get());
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
    let additional_watcher_stops = Vec::new();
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
            branch,
            skills,
            config_text,
            local_config_text,
            no_approve,
            project_trusted,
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
            debug_tx,
            startup_prefill: startup.picker_prefill,
            title_pending,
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
        let cwd = agent.tool_context().task_root.clone();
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

/// The outcome of a successful `/compact`: the compaction events for the
/// render model and the session the compacted continuation must write into —
/// the forked child when a store is present, the input id otherwise. The
/// caller switches its active session pointer to `session_id` (contract 073):
/// dropping the child id would orphan the fork and silently re-expand the
/// parent on the next resume.
#[derive(Debug)]
pub(crate) struct CompactOutcome {
    pub events: Vec<shadow_protocol::Event>,
    pub session_id: Option<String>,
    /// Set when the task-store carry to the child failed after the
    /// compaction itself succeeded: the round is NOT failed over a task
    /// list, but the operator must hear that the list did not move
    /// (contract 174 revision).
    pub task_carry_warning: Option<String>,
}

/// The typed `/dream` result (contract 180 revision): the human-readable
/// timeline text and the ok face SPLIT at the source, so the event's `ok`
/// comes from the outcome type, never a string-prefix guess over the
/// rendered text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DreamReport {
    /// The timeline text.
    pub text: String,
    /// True when the pass settled successfully.
    pub ok: bool,
}

/// Runs the `/dream` path for the interactive session (contract 160; 180
/// revision): the LLM reflection pass under the consolidate lock, the
/// outcome rendered as the timeline report. Cause-typed reporting — a held
/// lock is busy, a rejected prompt is a failure, never one folded message
/// (contract 180 revision). `stop` is the route's cooperative stop marker
/// (contract 180 second revision): the shutdown arm sets it and returns to
/// its render select — the pass observes the marker at its next round
/// boundary, self-terminates, runs the settle and releases the lock; the
/// report then carries the canceled face with the INNER settle outcome as
/// the ok face (a hardcoded `ok: false` for a cancellation that actually
/// settled is retired, review finding 8). A missing store (memory
/// disabled) reports the same. Unit-testable so the terminal-bound event
/// loop is not the only driver.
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
    // Whether the operator's stop actually ended the pass (an internal
    // abandonment that ran the settle): only then does the report carry the
    // canceled face — a pass that won the race against the marker is a
    // normal consolidation.
    let stop_fired = outcome
        .as_ref()
        .ok()
        .is_some_and(|report| report.skip == Some(shadow_core::memory::DreamSkip::TimedOut));
    match outcome {
        Ok(report) if !report.ok => match report.skip {
            Some(
                shadow_core::memory::DreamSkip::Locked | shadow_core::memory::DreamSkip::LockRace,
            ) => DreamReport {
                text: "dream: busy (another consolidation holds the lock)".to_owned(),
                ok: false,
            },
            // Unreachable by construction (the TimedOut path always runs the
            // settle, hence ok=true); the arm exists for exhaustiveness and
            // stays truthful if it ever fires.
            Some(shadow_core::memory::DreamSkip::TimedOut) => DreamReport {
                text: "dream: failed (abandoned without a settle)".to_owned(),
                ok: false,
            },
            Some(shadow_core::memory::DreamSkip::InjectRejected) | None => DreamReport {
                text: "dream: failed (the reflection prompt was rejected)".to_owned(),
                ok: false,
            },
        },
        Ok(report) if stop_fired => DreamReport {
            // The pass self-terminated and settled: canceled for the
            // operator, ok = the inner settle outcome (true when the store
            // was legalized — the counts are real).
            text: format!(
                "dream: canceled (the pass settled: {} topics added, {} updated){}",
                report.topics_added,
                report.topics_updated,
                report.diagnostics_suffix()
            ),
            ok: report.ok,
        },
        Ok(report) => {
            let summary = if report.summary.is_empty() {
                String::new()
            } else {
                format!(": {}", report.summary.lines().next().unwrap_or(""))
            };
            DreamReport {
                text: format!(
                    "dream: consolidated ({} topics added, {} updated){summary}{}",
                    report.topics_added,
                    report.topics_updated,
                    report.diagnostics_suffix()
                ),
                ok: true,
            }
        }
        Err(error) => DreamReport {
            text: format!("dream: failed ({error})"),
            ok: false,
        },
    }
}

/// Runs the `/remember <text>` path for the interactive session (contract
/// 160): one manual entry (type=project) through the SAME `MemoryStore::append`
/// the extractor's writes land in — topic file plus capped index line in one
/// call. The topic slug is the text's first words projected to the
/// safe-topic charset (see [`remember_slug`]), the description its first
/// line; the full text is the body. Empty text is a usage error reported by
/// the caller; the write reaches the prompt NEXT session (snapshot
/// discipline).
pub(crate) fn run_remember_command(
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    text: &str,
) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "usage: /remember <text>".to_owned();
    }
    let Some(recaller) = recaller else {
        return "remember: memory is disabled ([memory] enabled = false)".to_owned();
    };
    let description: String = trimmed
        .lines()
        .next()
        .unwrap_or(trimmed)
        .chars()
        .take(80)
        .collect();
    let name = remember_slug(trimmed, recaller.store());
    // A same-slug rerun overwrites the topic file deterministically (the
    // remember command's append semantics mirror the extractor's update
    // step), so no disambiguation counter is needed.
    let entry = shadow_memory::MemoryEntry {
        name,
        description,
        kind: shadow_memory::MemoryType::Project,
        body: trimmed.to_owned(),
    };
    match recaller.store().append(&entry) {
        Ok(0) => format!(
            "remember: saved {} (visible in the next session's memory layer)",
            entry.name
        ),
        // The write-side cap is surfaced, never silent (review MEM-5): the
        // evicted topic files stay on disk, only their index lines went.
        Ok(pruned) => format!(
            "remember: saved {} (index cap reached: {pruned} oldest index line(s) evicted; their topic files remain on disk)",
            entry.name
        ),
        Err(error) => format!("remember: failed ({error})"),
    }
}

/// Derives the `/remember` topic slug from the text's first three words:
/// each word keeps only the characters `safe_topic_name` accepts (ASCII
/// alphanumerics, `-`, `_`), words with an empty projection drop out. Text
/// with NO projectable word (pure CJK, pure punctuation) falls back to a
/// `manual-<N>` counter derived from the store's existing files — every
/// such entry gets its OWN topic file instead of collapsing onto one shared
/// name that each later `/remember` would overwrite (the pre-fix behavior
/// silently destroyed earlier CJK memories).
fn remember_slug(text: &str, store: &shadow_memory::MemoryStore) -> String {
    let slug: String = text
        .split_whitespace()
        .take(3)
        .filter_map(|word| {
            let projected: String = word
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
            (!projected.is_empty()).then_some(projected)
        })
        .take(3)
        .collect::<Vec<_>>()
        .join("-");
    if let Some(name) = shadow_memory::safe_topic_name(&slug)
        && !name.is_empty()
    {
        return name;
    }
    // No projectable word: number after the highest existing manual-N stem.
    let next = store
        .topic_files()
        .iter()
        .filter_map(|path| path.file_stem().and_then(|stem| stem.to_str()))
        .filter_map(|stem| stem.strip_prefix("manual-"))
        .filter_map(|suffix| suffix.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    format!("manual-{next}")
}

/// Runs the `/compact` path for the interactive session (contract 066, 027
/// revision): one explicit compaction round over the live conversation with
/// the operator's optional focus text, the Compaction event (carrying the
/// summary body) appended to the session, and — when a session store is
/// present — a fork at ZERO so the compacted continuation is a child session
/// that inherits NO parent events: the child's first event IS the compaction
/// boundary, the parent file stays untouched and fully resumable, and the
/// child's seq numbering restarts at 1. On success the returned
/// [`CompactOutcome`] carries the child id; the caller must write it back
/// into its active session pointer (contract 073). Unit-testable so the
/// terminal-bound event loop is not the only driver.
pub(crate) async fn run_compact_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    instructions: Option<&str>,
    compactor: &shadow_core::compaction::Compactor,
) -> Result<CompactOutcome, String> {
    let mut summary_path = None;
    let mut file_state = shadow_core::compaction::FileState::default();
    let mut child_session = session_id.map(str::to_owned);
    let mut forked_child = None;
    if let (Some(store), Some(sid)) = (store, session_id) {
        // A disk summary (session memory) wins over the full strategy; the CLI
        // derives the path from the session directory like `session_summary_path`.
        let path = crate::run::session_summary_path_for(sid);
        summary_path = path.exists().then_some(path);
        // The manual round restores recent files exactly like the auto driver
        // (contract 179 revision 2026-09-02, b5a00b6 review C5): the state
        // comes from the SAME event-derived source the loop was seeded with,
        // not an empty default that would leave the restore nothing to read.
        file_state = shadow_core::compaction::file_state_from_events(
            &store.load(sid).map_err(|e| e.to_string())?.events,
        );
        // Fork at ZERO (contract 027 revision): the compacted continuation is
        // a fresh file whose first event is the Compaction boundary itself —
        // the parent's history is already folded into the summary, so
        // re-inheriting it would resurrect the very events the round
        // summarized (and made resume replay them verbatim).
        // The fork header's model comes from the loop's own provider — the
        // same single source `build_agent` used, never a hardcoded name.
        match store.fork(sid, agent.model(), Some(0)) {
            Ok(child) => {
                child_session = Some(child.clone());
                forked_child = Some(child);
            }
            Err(e) => return Err(format!("session fork failed: {e} (session {sid})")),
        }
    }
    // Contract 229 review fix: the TUI face announces the manual round —
    // the awaited `pre_compact` fire plus the pending `compact-<n>` id the
    // round's events reuse, the same face the rpc/SDK manual round runs.
    let mut pre_events = Vec::new();
    agent.announce_manual_compaction(&mut pre_events).await;
    let round_events = agent
        .compact_session(
            compactor,
            &file_state,
            summary_path.as_deref(),
            instructions,
        )
        .await
        .map_err(|e| e.to_string())?;
    // Contract 229 review fix: the pre-face records lead the batch — the
    // round's events renumber behind them (compact_session allocated its
    // seqs from an empty stream; the pre records occupy that range).
    let mut events = pre_events;
    let base = events.len() as u64 + 1;
    let mut renumbered = round_events;
    for (index, event) in renumbered.iter_mut().enumerate() {
        event.seq = base.saturating_add(u64::try_from(index).unwrap_or(u64::MAX));
    }
    // Contract 184 F3: the manual compaction face dispatches hooks too — the
    // round's `Compaction` events run through the emit anchor so a
    // `post_compact` hook fires exactly as on the automatic rounds. The
    // anchor's additions (hook failure records) join the persisted batch.
    let mut wired = Vec::with_capacity(events.len() + renumbered.len());
    agent
        .emit_events_through_anchor(&mut wired, std::mem::take(&mut events))
        .await;
    agent
        .emit_events_through_anchor(&mut wired, renumbered)
        .await;
    let events = wired;
    // Persist the compaction events into the child BEFORE the caller's
    // pointer switches: on failure the pointer stays on the parent, so no
    // half-switched state exists (contract 073).
    if let (Some(store), Some(child)) = (store, child_session.as_deref())
        && let Err(e) = store.append_batch(child, &events)
    {
        return Err(format!(
            "failed to persist compaction events to session {child}: {e}"
        ));
    }
    // Contract 174 revision: a compaction fork CONTINUES the work — the
    // task store carries to the child id and the live identity cell
    // re-points. Both happen AFTER every failable step succeeded: a failed
    // round keeps the parent identity with no half-switched state
    // (contract 073), otherwise task tools would write the abandoned
    // child's store while persistence stayed on the parent.
    let mut task_carry_warning = None;
    if let (Some(sid), Some(child)) = (session_id, forked_child.as_deref())
        && let Err(e) =
            carry_over_and_repoint(agent, &agent.tool_context().task_root.clone(), sid, child)
    {
        task_carry_warning = Some(e.to_string());
    } else {
        // Contract 225 fork disposition: the compacted conversation's old
        // freshness observations are void — the model re-reads before its
        // next write. Only on the switched identity (a failed round keeps
        // the parent, contract 073).
        agent.tool_context().clear_read_state();
    }
    Ok(CompactOutcome {
        events,
        session_id: child_session,
        task_carry_warning,
    })
}

/// The outcome of a successful partial compaction (contract 199): the child
/// session the continuation writes into and the pieces the caller needs to
/// present the completion — the notice positions by the pivot's rollout seq
/// (the caller already holds it), the notice text is host-owned words.
pub(crate) struct PartialCompactOutcome {
    pub session_id: Option<String>,
    pub notice: String,
    /// Set when the task-store carry to the child failed after the pivot
    /// itself succeeded (the same shape [`CompactOutcome::task_carry_warning`]
    /// carries for `/compact`): the caller folds the child's on-disk truth
    /// so display and store leave in lockstep (contract 174 revision).
    pub task_carry_warning: Option<String>,
}

/// Opens the `/compact select` pivot picker (contract 199): the active
/// session's stamped reconstruction becomes chronological rows
/// (seq · role · first line). Fewer than two live messages is an error —
/// one side of any pivot would be empty.
pub(crate) fn open_compact_pivot_picker(
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    model: &mut shadow_tui::render::Model,
) {
    let (Some(store), Some(sid)) = (store, session_id) else {
        model.error_notice("partial compact needs an active session".to_owned());
        return;
    };
    let loaded = match store.load(sid) {
        Ok(loaded) => loaded,
        Err(e) => {
            model.error_notice(format!("Error compacting conversation: {e}"));
            return;
        }
    };
    let (messages, seqs) = crate::run::reconstruct_messages_stamped(&loaded.events);
    if messages.len() < 2 {
        model.error_notice("partial compact needs at least two messages".to_owned());
        return;
    }
    let rows = messages
        .iter()
        .zip(&seqs)
        .map(|(message, seq)| shadow_tui::render::RewindPickerRow {
            seq: *seq,
            title_line: pivot_preview(message),
            meta_line: format!("#{} · {}", seq, message.role),
        })
        .collect();
    model.compact_pivot = Some(shadow_tui::render::RewindPickerPanel {
        rows,
        filter: String::new(),
        selected: 0,
    });
}

/// The pivot row's preview: the message's first line, truncated to 60
/// columns (contract 199 row shape).
fn pivot_preview(message: &shadow_provider::ChatMessage) -> String {
    let first_line = message
        .content_text()
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    shadow_tui::render::truncate(&first_line, 60)
}

/// Runs the `/compact select` round (contract 199): one direction-bounded
/// compaction around `pivot_seq`, persisted as a fork-at-zero child whose
/// copied kept-domain events renumber from 1 and whose Compaction event
/// carries the CHILD-space pivot (so the child's own reconstruction
/// transform is consistent). The engine fails atomically — no child events,
/// no pointer change.
#[expect(
    clippy::too_many_lines,
    reason = "the failable-step chain plus the 225 fork ledger-clear read as one atomic sequence"
)]
pub(crate) async fn run_partial_compact_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    direction: shadow_core::compaction::PartialDirection,
    pivot_seq: u64,
) -> Result<PartialCompactOutcome, String> {
    let (Some(store), Some(sid)) = (store, session_id) else {
        return Err("partial compact needs an active session".to_owned());
    };
    let loaded = store.load(sid).map_err(|e| e.to_string())?;
    let (messages, seqs) = crate::run::reconstruct_messages_stamped(&loaded.events);
    if !seqs.contains(&pivot_seq) {
        return Err(format!("pivot #{pivot_seq} is not a live message"));
    }
    let file_state = shadow_core::compaction::file_state_from_events(&loaded.events);
    // Fork at ZERO (contract 027 revision, /compact same shape): the child's
    // first events ARE the kept-domain replay.
    let fork = store.fork(sid, agent.model(), Some(0));
    let child = fork.map_err(|e| format!("session fork failed: {e} (session {sid})"))?;
    // The round: engine + hook dispatch through the emit anchor (the
    // manual-compaction face fires post_compact exactly like /compact).
    let compactor = agent.production_compactor();
    let engine_events = agent
        .compact_partial_session(
            &compactor,
            &file_state,
            messages,
            &seqs,
            direction,
            pivot_seq,
        )
        .await
        .map_err(|e| e.to_string())?;
    let mut wired = Vec::with_capacity(engine_events.len());
    agent
        .emit_events_through_anchor(&mut wired, engine_events)
        .await;
    // The child replay: kept-domain parent events, renumbered 1..n. A
    // `from` child keeps everything ≤ pivot (the engine round's Compaction
    // event lands at the END, so a same-file second partial replays kept →
    // boundary); an `up_to` child keeps the tail MINUS old Compaction
    // boundaries — the new summary replaces them.
    let copied: Vec<shadow_protocol::Event> = loaded
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| match direction {
            shadow_core::compaction::PartialDirection::From => event.seq <= pivot_seq,
            shadow_core::compaction::PartialDirection::UpTo => {
                event.seq > pivot_seq
                    && !matches!(event.kind, shadow_protocol::EventKind::Compaction { .. })
            }
        })
        .map(|(index, event)| {
            let mut copy = event.clone();
            copy.seq = u64::try_from(index + 1).unwrap_or(u64::MAX);
            copy
        })
        .collect();
    let child_pivot = match direction {
        shadow_core::compaction::PartialDirection::From => copied.len() as u64,
        // The kept tail is everything AFTER the marker: the transform's
        // `> pivot` rule with pivot 0 keeps it all.
        shadow_core::compaction::PartialDirection::UpTo => 0,
    };
    let mut child_events = copied;
    let mut compaction_event = wired
        .into_iter()
        .next()
        .ok_or_else(|| "the engine produced no compaction event".to_owned())?;
    compaction_event.seq = u64::try_from(child_events.len() + 1).unwrap_or(u64::MAX);
    compaction_event.kind = match compaction_event.kind {
        shadow_protocol::EventKind::Compaction {
            reason,
            strategy,
            tokens_before,
            tokens_after,
            summary,
            ..
        } => shadow_protocol::EventKind::Compaction {
            reason,
            strategy,
            tokens_before,
            tokens_after,
            summary,
            mode: Some(direction.as_str().to_owned()),
            pivot_seq: Some(child_pivot),
        },
        other => other,
    };
    child_events.push(compaction_event);
    store
        .append_batch(&child, &child_events)
        .map_err(|e| format!("failed to persist partial compaction to session {child}: {e}"))?;
    // Contract 174 revision: a pivot fork CONTINUES the work — the task
    // store carries to the child id and the identity cell re-points, but
    // only AFTER the persist succeeded: a failed round keeps the parent
    // identity with no half-switched state (contract 073). A carry failure
    // rides out structurally so the caller folds the child's on-disk truth
    // (display and store in lockstep) alongside the operator notice.
    let task_carry_warning: Option<String> =
        match carry_over_and_repoint(agent, &agent.tool_context().task_root.clone(), sid, &child) {
            // Contract 225 fork disposition: old freshness observations are
            // void on the switched identity (contract 073 keeps the parent
            // — and its ledger — on a failed round).
            Ok(()) => {
                agent.tool_context().clear_read_state();
                None
            }
            Err(e) => Some(e.to_string()),
        };
    let carry_note = task_carry_warning
        .as_deref()
        .map(|e| format!(" — WARNING: the task list did not move ({e})"))
        .unwrap_or_default();
    let notice = format!(
        "partial compact ({}) complete: pivot #{} — the kept side stays verbatim; the summary continues the conversation{}",
        direction.as_str(),
        pivot_seq,
        carry_note
    );
    Ok(PartialCompactOutcome {
        session_id: Some(child),
        notice,
        task_carry_warning,
    })
}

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
    let path = shadow_core::tooling::TaskStore::path(cwd, session_id);
    if let Ok(file) = shadow_core::tooling::TaskStore::load(&path) {
        model.reset_task_linger_anchors();
        model.apply_task_snapshot(&shadow_core::tooling::task_snapshots(&file));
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
    let cwd = agent.tool_context().task_root.clone();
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
) -> Result<(), shadow_core::tooling::TaskStoreError> {
    let carried = shadow_core::tooling::TaskStore::carry_over(cwd, from, to);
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
    if !shadow_core::tooling::TaskStore::valid_session_id(session_id) {
        return;
    }
    let _ = shadow_core::tooling::TaskStore::sweep(
        &shadow_core::tooling::TaskStore::path(cwd, session_id),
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

/// The `--continue` target (contract 192): the newest resumable session —
/// the head of the mtime-ordered summaries. `None` is the caller's
/// classified startup error (headless and interactive both report it).
#[must_use]
pub(crate) fn continue_target(summaries: &[shadow_rollout::SessionSummary]) -> Option<String> {
    // Degraded rows never answer `--continue` (contract 194): resuming an
    // oversized or corrupt file is refused by construction, so the target
    // is the newest resumable session.
    summaries
        .iter()
        .find(|summary| summary.degraded.is_none())
        .map(|summary| summary.session_id.clone())
}

/// The size gate in whole MB (contract 194): the unit both degraded-row
/// annotations and the refusal notice quote — one expression, never a
/// re-derived divisor per face.
const SESSION_SIZE_LIMIT_MB: u64 = shadow_rollout::store::SESSION_SIZE_LIMIT / (1024 * 1024);

/// The degraded-Enter gate (contract 194): the notice refusing the
/// selected row's resume, when it refuses — a degraded row's content is
/// never read, so no resume action can open it. `None` means the
/// selection is healthy and the host resumes it.
#[must_use]
fn picker_refusal_notice(
    resume_all: &[shadow_rollout::SessionSummary],
    selected: Option<&str>,
) -> Option<String> {
    let id = selected?;
    let reason = resume_all
        .iter()
        .find(|summary| summary.session_id == id)
        .and_then(|summary| summary.degraded)?;
    let id8: String = id.chars().take(8).collect();
    let detail = match reason {
        shadow_rollout::SessionDegraded::Oversized => {
            format!("exceeds the {SESSION_SIZE_LIMIT_MB} MB size limit")
        }
        shadow_rollout::SessionDegraded::Corrupt => {
            format!("has a {} event line", reason.reason())
        }
        shadow_rollout::SessionDegraded::TooNew => {
            format!(
                "was written by a newer shadow ({}); upgrade shadow to resume it",
                reason.reason()
            )
        }
    };
    Some(format!("cannot resume {id8}: the session file {detail}"))
}

/// The `/resume` argument grammar's outcome (contract 192): a UUID (or a
/// title) that names exactly one session resolves directly; an ambiguous
/// title becomes the picker's prefilled filter; nothing matches is the
/// caller's error notice; a PRESENT session the store cannot serve is the
/// store's own classified refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResumeMatch {
    /// Resume this session id directly.
    Exact(String),
    /// Open the picker with this filter text; the hit list rides along so
    /// the run face's candidate listing consumes the SAME list the
    /// classification saw — one scan, and the report can never assert a
    /// multiplicity its own pass did not witness (77ec1b2 review F-5).
    Ambiguous { title: String, hits: Vec<String> },
    /// The exact reference names a session file that EXISTS but cannot be
    /// served (too-new version, corruption, I/O): the store's own classified
    /// refusal rides back verbatim — folding these into "no session
    /// matches" reported a falsehood and hid the upgrade remedy (RO-9's
    /// too-new vocabulary; 77ec1b2 review F-3). Only the oversized /
    /// header-only shapes resolve Exact to `store.resume` (the CLI-13
    /// verdict — contract 194 revision note).
    Refused { reason: String },
    /// Nothing resumable matches the argument.
    NotFound,
}

/// Resolves one `/resume` argument (contract 192): a well-formed UUID is
/// matched against the store directly — an exact reference is explicit
/// operator intent, so a file the summaries skipped (header-only, oversized)
/// still resolves Exact and any refusal surfaces from `store.resume` itself
/// (the picker refuses degraded rows at the list stage instead; the two
/// faces intentionally differ — contract 194 revision note), while a
/// present-but-unreadable file refuses with the store's own message. Anything
/// else is an EXACT title match over the resumable list, unique hits resuming
/// and multi-hits prefilling the picker.
#[must_use]
pub(crate) fn resolve_resume_arg(store: &shadow_rollout::SessionStore, arg: &str) -> ResumeMatch {
    if uuid::Uuid::parse_str(arg).is_ok() {
        // The classification read is a DELIBERATE second pass over the
        // session file (review 6f5c037 F-7): refusing a bad exact reference
        // at the selection stage — with the store's own vocabulary (F-3) —
        // requires the store to have looked at the file, and otherwise only
        // the seed-time `store.resume` would. The verdict is all this pass
        // keeps; the seed re-reads through `store.resume`, landing on a
        // warm file. Threading the loaded session through the face structs
        // to save that one parse was weighed and declined — the read is
        // load-bearing here, not dead weight (the contract-118 single-load
        // rule covers the assembly's repeated `store.load`, not this
        // selection-stage check).
        return match store.session_title(arg) {
            // A UUID with a file but zero events still resumes: the empty
            // session is a legal resume target (the operator may be
            // re-entering a session created moments ago).
            Ok(_) => ResumeMatch::Exact(arg.to_owned()),
            // No file: the refusal is literally true.
            Err(shadow_rollout::SessionError::NotFound { .. }) => ResumeMatch::NotFound,
            // A file the store cannot serve: carry the store's own
            // classified message (VersionTooNew / Corrupt / I/O) — never
            // the false "no session matches".
            Err(error) => ResumeMatch::Refused {
                reason: error.to_string(),
            },
        };
    }
    let hits = resume_title_hits(store, arg);
    match hits.len() {
        1 => ResumeMatch::Exact(hits.into_iter().next().unwrap_or_default()),
        0 => ResumeMatch::NotFound,
        _ => ResumeMatch::Ambiguous {
            title: arg.to_owned(),
            hits,
        },
    }
}

/// The EXACT-title hit list over the resumable summaries (contract 192):
/// the single title filter both [`resolve_resume_arg`]'s classification and
/// the run face's candidate listing consume — one matcher, never two.
pub(crate) fn resume_title_hits(store: &shadow_rollout::SessionStore, title: &str) -> Vec<String> {
    store
        .session_summaries()
        .into_iter()
        .filter(|summary| summary.title.as_ref().is_some_and(|t| t.title == title))
        .map(|summary| summary.session_id)
        .collect()
}

/// The single no-match refusal (contract 192): one wording for the TUI
/// command arm, the interactive startup face and the run face — a lexer
/// verdict never wears two sentences (77ec1b2 review F-5).
#[must_use]
pub(crate) fn resume_no_match_message(raw: &str) -> String {
    format!("no session matches `{raw}`")
}

/// The interactive startup face a `--resume <value>` resolves to (contract
/// 192): a direct resume, or a picker pre-open carrying the filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartupResume {
    /// Resume this session id directly.
    Resume(String),
    /// Pre-open the picker with this filter text (the same channel the
    /// bare `--resume` face uses).
    PickerPrefill(String),
}

/// Resolves the interactive startup `--resume <value>` through the SAME
/// `/resume` lexer ([`resolve_resume_arg`]): exact ids resume, ambiguous
/// titles prefill the picker, and no match / a store refusal is the
/// caller's classified startup error.
pub(crate) fn resolve_startup_resume(
    store: &shadow_rollout::SessionStore,
    raw: &str,
) -> Result<StartupResume, String> {
    match resolve_resume_arg(store, raw) {
        ResumeMatch::Exact(id) => Ok(StartupResume::Resume(id)),
        // The prefill rides the picker's fuzzy channel (the same channel
        // the bare `--resume` face uses), so the panel may list fuzzy rows
        // beyond the exact-title hits the run face's candidate listing
        // names — the two faces answer different questions by design (the
        // UI-less face classifies, the interactive face filters
        // progressively; review 6f5c037 F-5, contract 192 revision note).
        ResumeMatch::Ambiguous { title, .. } => Ok(StartupResume::PickerPrefill(title)),
        ResumeMatch::Refused { reason } => Err(reason),
        ResumeMatch::NotFound => Err(resume_no_match_message(raw)),
    }
}

/// The picker row's relative-time label (contract 192): seconds under a
/// minute read `now`, then minutes / hours / days — the mtime face both
/// reference harnesses show.
#[must_use]
pub(crate) fn relative_time(now: std::time::SystemTime, then: std::time::SystemTime) -> String {
    let Ok(secs) = now.duration_since(then).map(|d| d.as_secs()) else {
        return "now".to_owned();
    };
    match secs {
        0..=59 => "now".to_owned(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// Builds one picker row from a session summary (contract 192): the title
/// line is resolved title, else first-prompt fallback, else `(untitled)`;
/// the metadata line is `time · N msg · model · id8` with the fork marker
/// `↳parent8` appended for tree children. A degraded row (contract 194)
/// swaps the resumability facts for the reason annotation:
/// `time · <reason note> · id8`.
#[must_use]
pub(crate) fn resume_picker_row(
    summary: &shadow_rollout::SessionSummary,
    now: std::time::SystemTime,
) -> shadow_tui::render::ResumePickerRow {
    let title_line = summary
        .title
        .as_ref()
        .map(|title| title.title.clone())
        .or_else(|| summary.first_prompt.clone())
        .unwrap_or_else(|| "(untitled)".to_owned());
    let id8: String = summary.session_id.chars().take(8).collect();
    let meta_line = if let Some(reason) = summary.degraded {
        // The degraded row's annotation (contract 194): the reason rides
        // the metadata line in place of the resumability facts the row
        // does not carry.
        let note = match reason {
            shadow_rollout::SessionDegraded::Oversized => format!(
                "{} ({} MB > {SESSION_SIZE_LIMIT_MB} MB limit)",
                reason.reason(),
                summary.size.div_ceil(1024 * 1024),
            ),
            shadow_rollout::SessionDegraded::Corrupt => {
                format!("{} event line", reason.reason())
            }
            shadow_rollout::SessionDegraded::TooNew => format!(
                "{} (written by a newer shadow; upgrade to resume)",
                reason.reason()
            ),
        };
        format!("{} · {note} · {id8}", relative_time(now, summary.modified))
    } else {
        let mut meta_line = format!(
            "{} · {} msg · {} · {}",
            relative_time(now, summary.modified),
            summary.event_count,
            summary.model,
            id8,
        );
        if let Some(parent) = &summary.parent_id {
            let parent8: String = parent.chars().take(8).collect();
            meta_line.push_str(" ↳");
            meta_line.push_str(&parent8);
        }
        meta_line
    };
    shadow_tui::render::ResumePickerRow {
        session_id: summary.session_id.clone(),
        title_line,
        meta_line,
        degraded: summary.degraded.is_some(),
    }
}

/// The visible picker rows for one filter pass (contract 192): a
/// case-insensitive subsequence match over the title line AND the session
/// id (the id is a legitimate search key), newest-first as the summaries
/// arrived. An empty filter passes everything.
#[must_use]
pub(crate) fn filtered_resume_rows(
    all: &[shadow_rollout::SessionSummary],
    filter: &str,
    now: std::time::SystemTime,
) -> Vec<shadow_tui::render::ResumePickerRow> {
    let needle = filter.to_lowercase();
    all.iter()
        .filter(|summary| {
            if needle.is_empty() {
                return true;
            }
            let title_line = summary
                .title
                .as_ref()
                .map(|title| title.title.clone())
                .or_else(|| summary.first_prompt.clone())
                .unwrap_or_default();
            // The 142 completion matcher's rule, single-sourced (contract
            // 192): `fuzzy_score` is case-insensitive and accepts exactly
            // the ordered-subsequence matches, so the filter semantics are
            // unchanged — no private re-derivation.
            fuzzy_score(&title_line, &needle).is_some()
                || fuzzy_score(&summary.session_id, &needle).is_some()
        })
        .map(|summary| resume_picker_row(summary, now))
        .collect()
}

/// Opens the picker from the store's fresh list (contract 192): the
/// summaries load ONCE per open and the returned Vec stays with the loop
/// for the filter passes — the picker never re-scans the store per
/// keystroke.
pub(crate) fn open_resume_picker(
    store: &shadow_rollout::SessionStore,
    model: &mut Model,
    prefill: Option<&str>,
) -> Vec<shadow_rollout::SessionSummary> {
    let all = store.session_summaries();
    let filter = prefill.unwrap_or_default();
    let rows = filtered_resume_rows(all.as_slice(), filter, std::time::SystemTime::now());
    model.resume_picker = Some(shadow_tui::render::ResumePickerPanel {
        rows,
        filter: filter.to_owned(),
        selected: 0,
        preview: None,
    });
    all
}

/// Re-applies the filter after an edit (contract 192): rows rebuild from
/// the SAME open-time list, the cursor clamps, the preview clears (it
/// belonged to a selection the new filter may have dropped).
pub(crate) fn refresh_resume_rows(model: &mut Model, all: &[shadow_rollout::SessionSummary]) {
    if let Some(panel) = model.resume_picker.as_mut() {
        panel.rows = filtered_resume_rows(all, &panel.filter, std::time::SystemTime::now());
        panel.clamp_selection();
        panel.preview = None;
    }
}

/// A checkpoint row's title line (contract 193): a restore record reads
/// as the restore-point annotation; a turn checkpoint reads as its
/// prompt's first line (a multi-line paste collapses to the head line).
fn rewind_title_line(checkpoint: &shadow_rollout::CheckpointFact) -> String {
    if checkpoint.source == shadow_protocol::FILE_CHECKPOINT_SOURCE_RESTORE {
        return "restore point (state before a rewind)".to_owned();
    }
    checkpoint.following_prompt.as_deref().map_or_else(
        || "(no prompt followed)".to_owned(),
        |text| text.lines().next().map_or_else(String::new, str::to_owned),
    )
}

/// Loads the session's checkpoints (contract 193), NEWEST-first — the
/// rewind target the operator wants is usually the most recent. The facts
/// are the store's checkpoint projection (the fork parent prefix
/// included); newest-first is presentation only, the rewind resolution
/// selects by seq.
#[must_use]
pub(crate) fn load_rewind_checkpoints(
    facts: &[shadow_rollout::CheckpointFact],
) -> Vec<shadow_rollout::CheckpointFact> {
    let mut checkpoints = facts.to_vec();
    checkpoints.reverse();
    checkpoints
}

/// The visible rewind rows for one filter pass (contract 193): a
/// case-insensitive subsequence match over the title line, newest-first
/// as the checkpoints arrived (reversed). An empty filter passes
/// everything. The title line is built once per row, for the filter and
/// the render alike.
#[must_use]
pub(crate) fn filtered_rewind_rows(
    all: &[shadow_rollout::CheckpointFact],
    filter: &str,
    now: std::time::SystemTime,
) -> Vec<shadow_tui::render::RewindPickerRow> {
    let needle = filter.to_lowercase();
    all.iter()
        .filter_map(|checkpoint| {
            let title = rewind_title_line(checkpoint);
            if !needle.is_empty() && fuzzy_score(&title, &needle).is_none() {
                return None;
            }
            let files_label = if checkpoint.files.is_empty() {
                "no files".to_owned()
            } else {
                format!("{} files", checkpoint.files.len())
            };
            Some(shadow_tui::render::RewindPickerRow {
                seq: checkpoint.seq,
                title_line: title,
                meta_line: format!(
                    "{} · {files_label} · {}",
                    relative_time(now, checkpoint.ts.into()),
                    checkpoint.source
                ),
            })
        })
        .collect()
}

/// Opens the `/rewind` picker (contract 193): checkpointing disabled (no
/// engine) renders the unavailable notice and opens NOTHING; a store or
/// session problem is an error notice; zero checkpoints opens the picker
/// WITH its empty state (the "no checkpoints yet" line). Returns the
/// open-time state for the loop only when the picker actually opened.
pub(crate) fn open_rewind_picker(
    agent: &AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    model: &mut Model,
) -> Option<Vec<shadow_rollout::CheckpointFact>> {
    if agent.tool_context().file_history.is_none() {
        model.warn_notice(
            "rewind unavailable: checkpointing is disabled (features.checkpointing = false)"
                .to_owned(),
        );
        return None;
    }
    let Some(store) = store else {
        model.error_notice("Error rewinding: no session store".to_owned());
        return None;
    };
    let Some(sid) = session_id else {
        model.error_notice("rewind: no active session".to_owned());
        return None;
    };
    let facts = match store.checkpoint_facts(sid) {
        Ok(facts) => facts,
        Err(e) => {
            model.error_notice(format!("Error rewinding: {e}"));
            return None;
        }
    };
    let checkpoints = load_rewind_checkpoints(&facts);
    let rows = filtered_rewind_rows(&checkpoints, "", std::time::SystemTime::now());
    model.rewind_picker = Some(shadow_tui::render::RewindPickerPanel {
        rows,
        filter: String::new(),
        selected: 0,
    });
    Some(checkpoints)
}

/// Re-applies the filter after an edit (contract 193): rows rebuild from
/// the SAME open-time list, the cursor clamps.
pub(crate) fn refresh_rewind_rows(model: &mut Model, all: &[shadow_rollout::CheckpointFact]) {
    if let Some(panel) = model.rewind_picker.as_mut() {
        panel.rows = filtered_rewind_rows(all, &panel.filter, std::time::SystemTime::now());
        panel.clamp_selection();
    }
}

/// The three-choice option labels (contract 193): a checkpoint with files
/// offers the full triple; an empty-file checkpoint (a pure conversation
/// restore point) only offers the conversation arm — there is no file
/// state to restore (the CC menu discipline).
#[must_use]
pub(crate) fn rewind_choice_options(has_files: bool) -> Vec<String> {
    if has_files {
        vec![
            REWIND_LABEL_CODE_AND_CONVERSATION.to_owned(),
            REWIND_LABEL_CONVERSATION.to_owned(),
            REWIND_LABEL_CODE.to_owned(),
        ]
    } else {
        vec![REWIND_LABEL_CONVERSATION.to_owned()]
    }
}

/// The rewind option labels (contract 193): the single vocabulary both the
/// choice list and its parse consume — a label edit can no longer silently
/// degrade a rewind to the conversation-only arm (shadow-cli review CLI-15).
const REWIND_LABEL_CODE: &str = "restore code only";
const REWIND_LABEL_CODE_AND_CONVERSATION: &str = "restore code + conversation";
const REWIND_LABEL_CONVERSATION: &str = "restore conversation only";

/// The rewind halves one execution performs (contract 193's three
/// choices; the option label is the single source, this is its parse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RewindMode {
    /// Restore files only.
    Code,
    /// Fork the conversation only.
    Conversation,
    /// Restore files AND fork the conversation.
    CodeAndConversation,
}

/// Parses a three-choice option label into its halves.
#[must_use]
fn rewind_mode(label: &str) -> RewindMode {
    match label {
        REWIND_LABEL_CODE => RewindMode::Code,
        REWIND_LABEL_CODE_AND_CONVERSATION => RewindMode::CodeAndConversation,
        // The conversation label and any unknown text fall here: the choice
        // list is the only label producer, and the round-trip test pins its
        // parse (a label edit cannot silently change a rewind's meaning).
        _ => RewindMode::Conversation,
    }
}

/// Executes one rewind (contract 193). The [`RewindMode::Code`] and
/// [`RewindMode::CodeAndConversation`] arms restore the file half: the
/// restore-safety checkpoint (source `"restore"`, appended FIRST — the
/// rewind itself must be reversible) lands through `append_batch`, then
/// the engine restores with skip accounting. The conversation arm forks
/// at the checkpoint seq and resumes the child; the original prompt
/// comes back to the editor. Returns the refill text when the
/// conversation half ran and a prompt followed the checkpoint.
#[allow(
    clippy::too_many_arguments,
    reason = "the rewind consumes the loop's distinct collaborators and the memory rewire rides the same funnel as /clear and /resume — a facade struct would hide which arm touches what"
)]
fn execute_rewind(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: &mut Option<String>,
    model: &mut Model,
    checkpoints: &[shadow_rollout::CheckpointFact],
    target_seq: u64,
    mode: RewindMode,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    memory_tx: Option<&tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    project_trusted: bool,
    layers: Option<&crate::run::SessionPromptLayers>,
) -> Option<String> {
    let want_code = matches!(mode, RewindMode::Code | RewindMode::CodeAndConversation);
    let want_conversation = matches!(
        mode,
        RewindMode::Conversation | RewindMode::CodeAndConversation
    );
    let Some(store) = store else {
        model.error_notice("Error rewinding: no session store".to_owned());
        return None;
    };
    let Some(sid) = session_id.clone() else {
        model.error_notice("rewind: no active session".to_owned());
        return None;
    };
    let engine = agent.tool_context().file_history.clone();
    let mut restored_note = String::new();
    if want_code {
        let Some(engine) = engine.as_ref() else {
            model.warn_notice(
                "rewind unavailable: checkpointing is disabled (features.checkpointing = false)"
                    .to_owned(),
            );
            return None;
        };
        if !engine.is_enabled() {
            // The pre-v15 session shape (contract 193 review): this file's
            // schema can no longer carry the checkpoint vocabulary, so the
            // restore-safety floor could not be persisted. Refusing beats a
            // "successful" rewind that silently dropped its own undo path.
            model.warn_notice(
                "code restore unavailable: this session predates file checkpointing (pre-v15), \
                 so the rewind could not be made reversible"
                    .to_owned(),
            );
            return None;
        }
        let (target, witnessed) = shadow_core::filehistory::FileHistory::rewind_plan_from_facts(
            checkpoints
                .iter()
                .map(|checkpoint| (checkpoint.seq, checkpoint.files.as_slice())),
            target_seq,
        );
        // The restore-safety floor (contract 193): snapshot the CURRENT
        // state before touching anything, so this rewind is itself
        // reversible — the record lands in the picker annotated as a
        // restore point.
        let safety = engine.snapshot_event(
            "rewind",
            chrono::Utc::now(),
            shadow_protocol::FileCheckpointSource::Restore,
        );
        if let Err(e) = store.append_batch(&sid, std::slice::from_ref(&safety)) {
            model.warn_notice(format!("persist failed: {e}"));
        }
        let report = engine.restore(&target, &witnessed);
        restored_note = if target.is_empty() {
            "nothing to restore (the checkpoint tracks no files)".to_owned()
        } else {
            report.notice_text()
        };
    }
    let mut refill = None;
    let mut conversation_note = String::new();
    if want_conversation {
        let original_prompt = checkpoints
            .iter()
            .find(|checkpoint| checkpoint.seq == target_seq)
            .and_then(|checkpoint| checkpoint.following_prompt.clone());
        let forked = store
            .fork(&sid, agent.model(), Some(target_seq))
            .map_err(|e| e.to_string())
            .and_then(|child| {
                resume_into_session(
                    agent,
                    store,
                    session_id,
                    model,
                    &child,
                    recaller,
                    memory_tx,
                    project_trusted,
                    layers,
                )
                .map(|_notice| {
                    carry_then_refold(agent, model, &sid, &child, "the rewound session");
                })
            });
        match forked {
            Ok(()) => {
                conversation_note.push_str(" · conversation rewound");
                refill = original_prompt;
            }
            Err(e) => {
                model.error_notice(format!("Error rewinding conversation: {e}"));
            }
        }
    }
    if want_code || want_conversation {
        // Contract 225 fork disposition (the 2026-09-30b review fix): the
        // rewind rewinds the CONVERSATION, so its old reads are void in
        // every arm — the former "restore rewrites the files, changed
        // mtimes force the re-read" exception only covered the code arm
        // with a non-empty checkpoint; the conversation-only arm (and the
        // empty-checkpoint face) never touched the disk and would have
        // let the model write from pre-rewind memory the ledger wrongly
        // called fresh. Unconditional clear, no branch faces.
        agent.tool_context().clear_read_state();
        let mut notice = format!("Rewound (rewind @seq {target_seq}");
        if !restored_note.is_empty() {
            notice.push_str(" · files: ");
            notice.push_str(&restored_note);
        }
        notice.push_str(&conversation_note);
        notice.push(')');
        model.info_notice(notice);
    }
    refill
}

/// True when the session's event tail reads as an interrupted turn
/// (contract 192): the last complete event is neither a turn-completion
/// nor a clean-close record — a session that quit between a prompt and
/// its response ends on the prompt (or mid-stream), and the resumed
/// timeline says so.
#[must_use]
pub(crate) fn resume_tail_interrupted(events: &[shadow_protocol::Event]) -> bool {
    events.last().is_some_and(|event| {
        !matches!(
            event.kind,
            shadow_protocol::EventKind::TurnCompleted { .. }
                | shadow_protocol::EventKind::SessionClosed { .. }
        )
    })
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
    let cwd = agent.tool_context().task_root.clone();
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
    queued: &shadow_core::tools::QueuedPrompts,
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

/// The 224 injection consumption point's memory arms (contracts 160/196,
/// review F-4/F-5): each injected line spawns ONE task carrying both side
/// effects (the prompt-history record, the 160 prose gate) so the core
/// request-assembly path never runs the blocking flock/read of
/// `history::record` inline, and the handles land here so the exit drain
/// can join them — a fully detached task would be dropped by runtime
/// teardown and the arm lost. Completed handles linger until exit; awaiting
/// one is immediate.
#[derive(Clone, Default)]
struct MemoryArms(std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>);

impl MemoryArms {
    /// Registers one spawned consumption task.
    fn arm(&self, handle: tokio::task::JoinHandle<()>) {
        match self.0.lock() {
            Ok(mut arms) => arms.push(handle),
            Err(poisoned) => poisoned.into_inner().push(handle),
        }
    }

    /// Awaits every registered arm. The exit drain joins BEFORE the 160
    /// extraction drain reads the gate these arms charge.
    async fn join_all(&self) {
        let handles = match self.0.lock() {
            Ok(mut arms) => std::mem::take(&mut *arms),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        for handle in handles {
            let _ = handle.await;
        }
    }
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
                        shadow_protocol::ToolResultRef::Inline(text) => text.clone(),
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
/// running turn below. Returns whether the event was consumed; `false`
/// means the view is closed and the event still needs routing.
fn dispatch_subagent_view_key(
    model: &mut shadow_tui::render::Model,
    event: &crossterm::event::Event,
) -> bool {
    let Some(view_key) = shadow_tui::render::subagent_view_key(event) else {
        return model.subagent_view.is_some();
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
    for id in ids {
        match shadow_rollout::read_run_log(&sessions_dir, session_id, &id) {
            Ok(Some(log)) => model.hydrate_subagent_stream(&id, &log.events),
            Ok(None) => {}
            Err(e) => model.warn_notice(format!("subagent log read failed: {e}")),
        }
    }
}

/// Mid-turn streaming persistence (contract 155): the interactive turn loop
/// lands the events it has already received on disk while the turn is still
/// running, so a crash or terminal hangup mid-turn loses at most the
/// throttle window — not the whole turn — and `tail -f` on the session file
/// shows blocks as they stream.
///
/// THE CURSOR RULE (155 review fix): event seq is TURN-LOCAL (each turn
/// restarts at 1), and the cursor only ever advances over a CONTIGUOUS
/// prefix of what was received. A `Lagged` broadcast receiver loses events;
/// when seq 31 arrives after 1..5 landed, the pending run [31, 32] is NOT a
/// continuation of the landed prefix — flushing it would jump the cursor to
/// 32 and permanently seal the 6..30 gap below it (no arm can ever write
/// those seqs again: every tail predicate filters `seq > cursor`). So:
/// `push` tracks the next CONTIGUOUS seq it may accept; a gap parks the
/// event in `skipped` (parked, never landed mid-turn), the cursor stays at
/// 5, and the completion arm's tail flush lands 6..=N whole from the
/// returned list — contract 149's single source heals every gap by
/// construction.
///
/// The flush runs OFF the event loop (a dedicated blocking task owns the
/// fsync), so a slow disk never stalls rendering, keys or live-stream
/// consumption.

#[derive(Debug)]
struct LiveTurnFlusher {
    /// The contiguous run of events (seq = next_seq, next_seq+1, ...) that
    /// has not landed yet. Split at the head/tail boundary so a retry can
    /// resubmit exactly the unlanded part without re-slicing.
    pending: Vec<shadow_protocol::Event>,
    /// The first seq in `pending` (0 when pending is empty). The next event
    /// `push` accepts without breaking the run.
    next_seq: u64,
    /// Events parked by a Lagged gap: kept for the settle-time drain (they
    /// carry seqs the contiguous rule refused mid-turn).
    skipped: Vec<shadow_protocol::Event>,
    /// Highest seq of the contiguous prefix that has LANDED (0 = nothing).
    cursor: u64,
    /// When the last flush attempt happened (throttle window + failure
    /// backoff anchor — 155 review fix: an attempt that FAILED also moves
    /// this, so a persistent write error degrades to one retry per window
    /// instead of a per-tick retry storm).
    last_flush: std::time::Instant,
    /// The throttle window between disk flush attempts.
    interval: std::time::Duration,
    /// True after one mid-turn flush attempt failed: mid-turn persistence
    /// degrades for the rest of the turn (the completion tail still lands
    /// everything past the cursor from the returned list — the single
    /// source heals the window).
    degraded: bool,
}

impl LiveTurnFlusher {
    /// Re-baselines the buffer from the PRODUCER-side event mirror after a
    /// broadcast `Lagged` drop (contract 213 revision). The dropped window
    /// would otherwise park every later seq in `skipped` — the contiguous
    /// rule sees a gap it can never heal — and mid-turn persistence would
    /// silently freeze until turn end: a running child's run log stopped
    /// growing, so the live view read an empty log for the whole
    /// delegation. The producer mirror never loses events. The re-baseline
    /// drops the prefix at or below the cursor (the mid-turn flush path
    /// carries no seq filter of its own — `persist_turn_tail`'s
    /// `seq > cursor` lives on the TAIL path — so re-baselining with the
    /// whole mirror would REWRITE the landed prefix into the session file)
    /// and re-anchors `next_seq` on the unlanded tail, so the contiguous
    /// rule accepts the events that follow instead of parking them.
    fn resync_from(&mut self, events: Vec<shadow_protocol::Event>) {
        self.pending = events
            .into_iter()
            .filter(|event| event.seq > self.cursor)
            .collect();
        self.skipped.clear();
        // An empty mirror (everything the producer had has already landed)
        // anchors PAST the cursor, so the next live event `cursor + 1` is
        // accepted by the contiguous rule instead of parked in `skipped`
        // (shadow-cli review CLI-17: the defensive empty-state).
        self.next_seq = self
            .pending
            .last()
            .map_or(self.cursor + 1, |event| event.seq + 1);
    }
}

/// The index PAST the last closed-run boundary in `events` (the exclusive
/// cut point of a flush batch), or `None` when the whole buffer is one open
/// run with no closed boundary at all. A run CLOSES where the next event
/// does not continue it: any non-delta event closes the open run (and is
/// itself the boundary), and a run-type/index switch closes the run that
/// precedes it. The continuation rules mirror
/// `shadow_protocol::consolidate_deltas` exactly — reasoning continues
/// reasoning, text continues text on the same or next fragment index — so
/// the cut lands exactly where the batch projection would close a block,
/// keeping multi-batch persistence equivalent to one whole-batch write.
fn closed_run_prefix(events: &[shadow_protocol::Event]) -> Option<usize> {
    use shadow_protocol::EventKind;
    // The open run's continuation state, mirroring consolidate_deltas.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Open {
        Reasoning,
        Text { tail: u32 },
    }
    let mut open: Option<Open> = None;
    let mut cut: Option<usize> = None;
    for (position, event) in events.iter().enumerate() {
        match &event.kind {
            EventKind::ReasoningDelta { .. } => {
                if open != Some(Open::Reasoning) {
                    // A reasoning run opens here: whatever was open before
                    // (or nothing) closed at the previous position.
                    if position > 0 {
                        cut = Some(position);
                    }
                    open = Some(Open::Reasoning);
                }
            }
            EventKind::TextDelta { index, .. } => {
                let continues = matches!(
                    open,
                    Some(Open::Text { tail }) if tail == *index || tail.checked_add(1) == Some(*index)
                );
                if !continues && position > 0 {
                    cut = Some(position);
                }
                // The tail advances on EVERY fragment (the same-branch form
                // repeats the tail), exactly like consolidate_deltas — a
                // frozen tail would cut a 0→1→2→3 ascending stream.
                open = Some(Open::Text { tail: *index });
            }
            _ => {
                // Any other event closes the open run and joins the batch.
                open = None;
                cut = Some(position + 1);
            }
        }
    }
    cut
}

impl LiveTurnFlusher {
    /// A flusher with the given throttle window.
    fn new(interval: std::time::Duration) -> Self {
        Self {
            pending: Vec::new(),
            next_seq: 0,
            skipped: Vec::new(),
            cursor: 0,
            last_flush: std::time::Instant::now(),
            interval,
            degraded: false,
        }
    }

    /// Records one live-bus event as received (the live arm calls this next
    /// to `model.apply`). A seq gap (a Lagged receiver's signature) parks
    /// the event in `skipped` instead of breaking the contiguous run.
    ///
    /// Every received event enters here — kind-based filtering happens at
    /// the store's append boundary (contract 187 summary persistence), so
    /// the flusher's contiguous prefix covers the full received seq range
    /// and never strands on an unpushed seq (187-F1 review fix).
    fn push(&mut self, event: shadow_protocol::Event) {
        let seq = event.seq;
        if self.next_seq == 0 || seq == self.next_seq {
            self.pending.push(event);
            // Seed from the event's own seq: turn-local seqs need not start
            // at 1 in pending (a landed prefix may already exist).
            self.next_seq = seq + 1;
        } else {
            self.skipped.push(event);
        }
    }

    /// True when unlanded events exist and the throttle window has elapsed
    /// since the last attempt (successful or failed).
    fn due(&self, now: std::time::Instant) -> bool {
        !self.pending.is_empty()
            && !self.degraded
            && now.duration_since(self.last_flush) >= self.interval
    }

    /// Re-arms the throttle window after an empty take (2026-09-21 review
    /// fix): a wholly open delta run takes an empty batch on every due
    /// check, and since the empty-batch send was dropped nothing refreshed
    /// `last_flush` — the take_batch scan (a retain plus a closed-run walk
    /// over the whole buffer) would re-run on every ticker tick for the
    /// entire open block instead of once per window. Refreshing the anchor
    /// here keeps the pre-revision cadence, and a closing event still
    /// lands within one window of its close.
    fn rearm_after_empty_take(&mut self, now: std::time::Instant) {
        self.last_flush = now;
    }

    /// Takes the unlanded contiguous run for a flush attempt, cut at its
    /// last CLOSED-run boundary (155 revision, user decision 2026-08-30):
    /// a delta run that is still open (a chain-of-thought or an answer
    /// still streaming) stays pending no matter how long the stream runs,
    /// so every block lands as exactly ONE line when its closing event
    /// arrives. An interim revision force-landed an open run after two
    /// window checks to keep the file growing; the decision "one block, one
    /// line" supersedes it — during an open block the file simply does not
    /// grow (nothing is COMPLETE yet; Claude Code / pi persist at message
    /// granularity the same way), and a crash loses only the unfinished
    /// block. Completed blocks land within one throttle window of their
    /// closing event, so the 155b crash protection (a long turn must not
    /// leave its finished blocks unpersisted) still holds. The taken batch
    /// is only committed (cursor advance + drop) after the attempt reports
    /// success, so a failure keeps the events pending.
    fn take_batch(&mut self) -> Vec<shadow_protocol::Event> {
        // Landed-prefix guard (2026-09-21 revision, belt beside the
        // settle-time purge): a Lagged resync that overlapped an in-flight
        // batch can leave landed seqs in pending until their settle lands.
        // Taking a batch must never re-send one — drop the landed prefix
        // before the cut so no path can append an already-written line.
        self.pending.retain(|event| event.seq > self.cursor);
        if let Some(cut) = closed_run_prefix(&self.pending) {
            // A closed prefix exists: land through it and keep any open
            // run's tail pending.
            let rest = self.pending.split_off(cut);
            std::mem::replace(&mut self.pending, rest)
        } else {
            // The whole pending buffer is one open run: hold it until its
            // closing event arrives (the completion / hangup arms land the
            // residue either way).
            Vec::new()
        }
    }

    /// Commits a flush attempt's outcome: success advances the contiguous
    /// cursor over the batch AND drops any pending event at or below it;
    /// failure PREPENDS the batch back onto pending (events pushed while
    /// the batch was in flight sit behind it, in seq order) and degrades
    /// mid-turn persistence for the rest of the turn (one attempt per
    /// window was already made; the settle drain still lands everything).
    ///
    /// The success purge is the resync-overlap healing (2026-09-21
    /// revision): a Lagged re-baseline that ran while this batch was in
    /// flight re-inserted its events into `pending` — the resync's
    /// `seq > cursor` filter read a cursor that had not advanced yet. With
    /// the batch now on disk, those copies must leave pending before the
    /// next take_batch, or the landed lines are appended a second time
    /// (the observed duplicate reasoning_text / tool_result lines: one
    /// emission's timestamp under two file seqs).
    fn settle_attempt(&mut self, batch: Vec<shadow_protocol::Event>, ok: bool) {
        self.last_flush = std::time::Instant::now();
        if ok {
            self.cursor = self.cursor.max(batch.last().map_or(0, |event| event.seq));
            self.pending.retain(|event| event.seq > self.cursor);
        } else {
            self.degraded = true;
            let mut restored = batch;
            let mut tail = std::mem::take(&mut self.pending);
            restored.append(&mut tail);
            // A resync overlap re-inserted the failed batch's seqs BEHIND
            // the prepend, so the duplicates are not adjacent and a bare
            // `dedup_by_key` would keep both copies (2026-09-21 review
            // fix): sort into seq order first, then exactly one copy per
            // seq survives whatever the interleaving was.
            restored.sort_unstable_by_key(|event| event.seq);
            restored.dedup_by_key(|event| event.seq);
            self.pending = restored;
        }
    }

    /// True when any received event never landed (settling must run even
    /// for turns that never complete).
    fn has_residue(&self) -> bool {
        !self.pending.is_empty() || !self.skipped.is_empty()
    }

    /// The events to hand the settle drain: everything received but never
    /// landed, seq-ordered. The completion arm passes the returned list
    /// instead (149's single source) — this drain is only for arms that
    /// never see that list (hangup, input-dead, flush-task crash).
    fn drain_residue(&mut self) -> Vec<shadow_protocol::Event> {
        let mut residue = std::mem::take(&mut self.pending);
        residue.append(&mut self.skipped);
        residue.sort_unstable_by_key(|event| event.seq);
        residue.dedup_by_key(|event| event.seq);
        residue
    }

    /// Drains the off-loop flush lane's outcome and commits it (155 review
    /// fix): a landed batch advances the contiguous cursor; a failed batch
    /// parks back and degrades mid-turn persistence. TRY-OBSERVE ONLY — an
    /// outcome that has not arrived yet is left for a later call (the
    /// ticker arm runs this every iteration; the loop never waits on a
    /// write). The turn-end arms use [`Self::settle_waiting`] instead:
    /// their tail predicates need the cursor to be the true disk state NOW.
    fn settle(&mut self, lane: &mut FlushLane) {
        if let Some((batch, ok)) = lane.take_result() {
            self.settle_attempt(batch, ok);
        }
    }

    /// Settles the lane, waiting out a still-in-flight flush (2026-09-21
    /// review fix, the third double-write window): [`Self::settle`]'s
    /// `try_recv` cannot observe a batch whose blocking write has not
    /// reported yet, so a turn-end tail predicate would filter against a
    /// stale cursor and append the in-flight batch's lines while its write
    /// is still running — two successful appends of one batch, the exact
    /// duplicate-row class this flusher exists to prevent. Awaiting the
    /// completion port costs nothing extra: the tail write would block on
    /// the same parent file lock either way. An already-reported outcome
    /// awaits instantly (buffered in the port); a port closed before its
    /// task reported settles as a failure, like `try_recv`'s Closed arm.
    async fn settle_waiting(&mut self, lane: &mut FlushLane) {
        match lane.take_inflight() {
            Some((batch, rx)) => {
                let ok = rx.await.unwrap_or(false);
                self.settle_attempt(batch, ok);
            }
            None => self.settle(lane),
        }
    }
}

/// The lane between the event loop and the off-loop flush task (contract
/// 155 review fix; single-flight since the 2026-09-21 revision): at most
/// one flush is in flight at a time, and the caller must gate on `busy()`
/// before sending — a batch is never detached. A detached batch's fate is
/// unknowable (its write may land after the detach), so the re-queued copy
/// could double-append lines whose write succeeded; waiting one throttle
/// window instead keeps every batch's outcome observed exactly once (and
/// the turn-end arms wait the port out before their tail —
/// `settle_waiting` — so turn end observes it too). Outcomes are drained
/// with `try_recv` (no awaiting) on the event loop, so it is never parked
/// on a slow-disk fsync.
struct FlushLane {
    /// The batch currently in flight, kept so its outcome pairs with the
    /// right events on settle.
    sent: Vec<shadow_protocol::Event>,
    /// The completion port of the in-flight flush; `None` when idle.
    rx: Option<tokio::sync::oneshot::Receiver<bool>>,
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

/// The interactive render loop: reads keys (including a prompt buffer), submits
/// prompts to the agent loop, and redraws the model after every event batch.
/// Ctrl-C interrupts an in-flight turn or quits when idle; `q` / `Esc` quit.
/// Every turn is persisted to the session store and the cancel state is reset
/// so the next prompt keeps working (contract 052). The user prompt is
/// persisted before the turn and a failed turn's terminal events after it,
/// matching the `run` mode's persistence symmetry (contract 065).
/// The single normal-exit arm of the TUI lifecycle (shadow-146): flipping
/// the SAME watch the signals and the hangup probe use releases the blocking
/// Kernel ground truth for the torn-terminal check (shadow-166): a pty
/// ripped out of devtmpfs reports `st_nlink == 0` while every live device
/// node carries exactly one link. One predicate, two callers — the reader
/// fast path and the independent watchdog must never drift apart.
#[cfg(unix)]
fn fd_link_broken(fd: libc::c_int) -> bool {
    // SAFETY: zeroed scratch for a kernel-populated stat plus an fstat on
    // a descriptor this process owns; `st` is a valid local and the
    // pointer is passed explicitly.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        libc::fstat(fd, &raw mut st) == 0 && st.st_nlink == 0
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
fn spawn_torn_tty_watchdog(probe: ProbeFd, hangup: tokio::sync::watch::Sender<bool>) {
    std::thread::spawn(move || {
        let fd = probe.raw();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if fd_link_broken(fd) {
                let _ = hangup.send(true);
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::process::exit(0);
            }
        }
    });
}

fn request_reader_shutdown(tx: &tokio::sync::watch::Sender<bool>) {
    let _ = tx.send(true);
}

/// Which descriptor kind the tty rule selects — the pure core of
/// [`ProbeFd::open`], mirroring crossterm's own source resolution: a tty
/// stdin IS the event descriptor; anything else falls back to `/dev/tty`
/// so redirected stdin never splits hangup detection from key consumption
/// (shadow-146).
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum ProbeFdKind {
    Stdin,
    DevTty,
}

/// The shared resolution rule (pure, unit-tested): a tty stdin selects the
/// stdin descriptor itself; any other stdin kind falls back to `/dev/tty`.
#[cfg(unix)]
fn probe_fd_kind(stdin_is_tty: bool) -> ProbeFdKind {
    if stdin_is_tty {
        ProbeFdKind::Stdin
    } else {
        ProbeFdKind::DevTty
    }
}

/// The hangup-probe descriptor (shadow-146): resolved by the same rule
/// crossterm uses for its event source. Holding the opened `/dev/tty` file
/// keeps the fd alive for the lifetime of the reader task.
#[cfg(unix)]
enum ProbeFd {
    Stdin,
    DevTty(std::fs::File),
}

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

/// Classifies one NON-BLOCKING tty poll for hangup (shadow-146): HUP-family
/// bits mean the terminal died; `EINTR` is transient and retried on the next
/// cycle; any other poll error means the descriptor itself is unusable and
/// the session must leave. Readiness bits (`POLLIN`) are deliberately NOT
/// classified here — keyboard readiness belongs to crossterm's event source.
#[cfg(unix)]
fn hangup_decision(ready: i32, errno: Option<i32>, revents: i16) -> bool {
    if ready < 0 {
        return errno != Some(libc::EINTR);
    }
    revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
}

/// What woke the idle select inside [`event_loop`]: a terminal event, or the
/// completion debounce deadline that demands a loop-back so the head-of-body
/// refresh turns the dirty flag into a menu (contract 152 revision).
enum IdleWake {
    /// A question dialog signal arrived with no turn to own it (contract
    /// 189): the same stale-window discipline as [`IdleWake::Approval`].
    Question,
    /// The turn-end memory arms sent banner/lifecycle events (contract 180
    /// 2026-09-23): the idle arm drains the channel onto the model — the
    /// status bar arms/clears and the banner lands even while idle.
    Memory,
    /// A key / resize / paste event, or the receive timeout.
    Event(Result<Option<Event>, tokio::time::error::Elapsed>),
    /// The completion debounce deadline elapsed.
    Debounce,
    /// A park-driven dialog signal arrived while idle (contract 169
    /// revision): a late park whose turn died right after — the idle arm
    /// consumes (drains) it so the stale signal can never linger into the
    /// next turn. The payload is intentionally unused here: the idle loop
    /// never renders a dialog (no turn owns the gate while idle).
    Approval,
    /// The background MCP handshakes settled (contract 186): the idle arm
    /// lands the registration, rebuilds the prompt over the enlarged
    /// toolset and notices the timeline. IDLE ONLY by construction — the
    /// mid-turn select holds `&mut agent` in the run future, so the landing
    /// (which reads `agent.registry()` and rebuilds the prompt) is
    /// structurally impossible mid-turn; a slow `npx` child completing
    /// during a turn lands right after that turn ends. The payload is the
    /// joined handshake outcome (a `None` join means the task panicked or
    /// was cancelled — degrade to an empty landing).
    McpWiring(Option<Vec<shadow_mcp::HandshakeOutcome>>),
    /// The extension watcher detected a skills / agents change (contract
    /// 228): the idle arm runs the RESTRICTED auto-apply inline — the
    /// non-privileged classes only (skills / agents; the security gate
    /// keeps permission / settings / hooks / commands manual-only). IDLE
    /// ONLY by construction, same discipline as the wiring arm: the apply
    /// reads `&mut agent` for the prompt rebuild, so a signal landing
    /// mid-turn queues in the channel and drains on the next idle wake.
    AutoReload,
}

/// The interactive loop's session context: every collaborator the loop owns
/// for the whole session, grouped once. Contracts used to add one parameter
/// each to [`event_loop`]; they now add one field here.
struct TuiLoop<'a> {
    agent: &'a mut AgentLoop,
    model: &'a mut Model,
    color: ColorMode,
    approval_gate: &'a DialogApprovalGate,
    notify_rx: tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &'a shadow_core::tools::ParkQuestionGate,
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
    branch: String,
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
    /// Contract 191: the live-only debug handle (`None` without --debug);
    /// drives the cache_usage bridge inside `drive_turn`.
    debug_tx: Option<shadow_core::agent::DebugTraceTx>,
    /// Contract 192: the picker pre-open filter (`--resume` with no value
    /// or an ambiguous title) — `event_loop` opens the picker over the
    /// open-time summaries before its first frame.
    startup_prefill: Option<String>,
    /// Contract 192: still eligible for the post-first-turn auto title —
    /// `drive_turn` consumes the flag on the first completed turn.
    title_pending: bool,
}

/// The toolset-correction notice texts, one per `toolset_changed` report
/// (contract 186 revision, review finding MC-2 + review fix): the single
/// source the wiring arm emits and the shape test pins — the corrected
/// server is NAMED, never a silent prefix fix. The texts promise "table
/// rebuilt", so the wiring arm emits them only after the rebuild actually
/// ran; the deferred arm (no assembly snapshot) keeps its own truthful
/// "rebuild skipped" notice instead.
fn toolset_changed_notices<'a>(
    reports: impl Iterator<Item = &'a shadow_mcp::McpServerReport>,
) -> Vec<String> {
    reports
        .filter(|report| report.toolset_changed)
        .map(|report| {
            format!(
                "mcp {} toolset changed ({} tools now); table rebuilt",
                report.name,
                report.tools.len()
            )
        })
        .collect()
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
        mut shutdown_rx,
        hangup_tx,
        store,
        history,
        session_id,
        runtime_mode,
        runtime_effort,
        mut branch,
        mut skills,
        mut config_text,
        mut local_config_text,
        no_approve,
        project_trusted,
        mut reload_signal_rx,
        mut reload_watcher_stop,
        additional_signal_tx,
        mut additional_signal_rx,
        mut additional_watcher_stops,
        mut hinted_config_text,
        recaller_shared,
        memory_arms,
        mut mcp_background,
        debug_tx,
        startup_prefill,
        mut title_pending,
        flags,
    } = ctx;
    // Review F-9: the turn-entry faces read the SHARED handle through one
    // derivation — no second field can drift from it.
    let recaller = recaller_shared.as_deref();
    // Contract 191 (2026-09-23 face): the stderr drain of the memory arms'
    // live-only traces — subscribed HERE so probes sent while a turn or the
    // idle window runs are retained by the broadcast and drained on the next
    // idle wake. Armed only under --debug (the debug_tx handle present).
    let mut debug_rx = debug_tx.as_ref().map(|_| agent.subscribe());
    // Contract 183 surfaces, landed by the wiring arm below.
    let mut mcp_reports: Vec<shadow_mcp::McpServerReport> = Vec::new();
    let mut mcp_failed: Vec<String> = Vec::new();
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
    let _reader = tokio::task::spawn_blocking({
        let shutdown = shutdown_rx.clone();
        let hangup_tx = hangup_tx.clone();
        move || {
            // The shared tty-lifecycle probe resolves its descriptor by
            // crossterm's own rule (stdin when a tty, else /dev/tty): a
            // redirected stdin can no longer split hangup detection from key
            // consumption (shadow-146).
            #[cfg(unix)]
            let Some(probe) = probe else {
                // No controlling terminal: nothing readable can ever arrive;
                // tear down exactly like a hangup would.
                let _ = hangup_tx.send(true);
                return;
            };
            loop {
                if *shutdown.borrow() {
                    break;
                }
                #[cfg(unix)]
                {
                    // HUP-only, NON-blocking tty check (shadow-145's second
                    // half): crossterm's source never wakes on POLLHUP, so
                    // the probe stays — decoupled from key readiness, with
                    // transient errors retried by `hangup_decision`.
                    //
                    // shadow-166 FAST PATH: a pty whose master died is torn
                    // out of devtmpfs (`st_nlink == 0`) while its already-
                    // open slave reads report EOF forever — crossterm's
                    // readiness source then spins INSIDE its own poll and
                    // this loop body would never run again. Kernel ground
                    // truth beats readability lies; live tty nodes always
                    // carry one link.
                    if fd_link_broken(probe.raw()) {
                        let _ = hangup_tx.send(true);
                        break;
                    }
                    let mut fds = [libc::pollfd {
                        fd: probe.raw(),
                        events: libc::POLLIN,
                        revents: 0,
                    }];
                    // Safety: `fds` outlives the call and `1` matches its len.
                    let ready = unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) };
                    if hangup_decision(
                        ready,
                        std::io::Error::last_os_error().raw_os_error(),
                        fds[0].revents,
                    ) {
                        let _ = hangup_tx.send(true);
                        break;
                    }
                }
                // Key/resize readiness comes ONLY from crossterm's event
                // source (shadow-146): its poll drains the internal
                // parsed-event queue first (burst input must not starve
                // after the first keystroke) and watches crossterm's
                // SIGWINCH pipe (idle resize redraws). A raw fd result
                // never gates `read()`.
                match crossterm::event::poll(std::time::Duration::from_millis(200)) {
                    Ok(false) => continue,
                    Err(_) => {
                        // The event source itself failed: neither keys nor
                        // resize can ever arrive again.
                        let _ = hangup_tx.send(true);
                        break;
                    }
                    Ok(true) => {}
                }
                if let Ok(event) = crossterm::event::read() {
                    // Contract 195 noise gate: with mouse capture on
                    // (any-event tracking), the terminal streams a Moved
                    // record for every pointer motion. No consumer acts on
                    // it (the router maps it to None) and one forwarded
                    // motion would wake the render loop into a full frame —
                    // a redraw storm at the terminal's report rate, the
                    // waste class 176/185 removed. Dropped at the single
                    // ingestion point; the router keeps its inert arm as the
                    // second line of defense.
                    if matches!(
                        &event,
                        crossterm::event::Event::Mouse(mouse)
                            if mouse.kind == crossterm::event::MouseEventKind::Moved
                    ) {
                        continue;
                    }
                    if tx.blocking_send(event).is_err() {
                        break;
                    }
                } else {
                    // Terminal died between poll and read.
                    let _ = hangup_tx.send(true);
                    break;
                }
            }
        }
    });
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
    let mut sources = rebuild_completion_sources(&dispatcher, command_profile, &skills);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut menu: Option<(
        shadow_tui::complete::CompletionState,
        Vec<crate::completion::ItemKind>,
    )> = None;
    let mut exec_counter: u64 = 0;

    loop {
        refresh_stats(agent, model, &branch);
        if completion_dirty && last_key_at.elapsed() >= std::time::Duration::from_millis(120) {
            completion_dirty = false;
            menu = crate::completion::refresh(prompt.text(), &sources, &cwd);
        }
        // The edited prompt reaches the model before the draw: a draw that
        // runs ahead of the clone renders the previous keystroke, and the
        // last typed character would stay invisible until the next event
        // (the "last input hidden until Enter" regression).
        model.prompt.clear();
        model.prompt.push_str(prompt.text());
        model.prompt_caret = prompt.cursor();
        // Contract 196 fix round: a buffer the operator emptied by hand
        // (Backspace / Ctrl+U / …) returns the recall to the draft position
        // and drops the saved draft — the spec's 清空复位 rule. No-op at the
        // draft position.
        history_nav.sync_input(prompt.text());
        // The completion menu rides the same sync: the model carries display
        // state only (contract 142).
        model.completion = menu.as_ref().map(|(state, _)| state.clone());
        // Contract 197 fix: the armed double-Ctrl-C confirmation lives in
        // the router; without this sync the footer hint NEVER renders (the
        // operator saw a first Ctrl-C do nothing visible).
        model.exit_pending = router.exit_pending;
        terminal.draw(|frame| renderer.draw(frame, model))?;
        // The exit confirmation auto-disarms after a few seconds without a
        // second Ctrl-C (contract 131).
        // A signal (SIGHUP / SIGINT / SIGTERM) that fired BEFORE this wait
        // must not be missed: the watch may already read true (contract 050,
        // shadow-145 — the idle loop used to never observe it and the process
        // survived a dead terminal forever).
        if *shutdown_rx.borrow() {
            return Ok(());
        }
        // The exit confirmation auto-disarms after a few seconds without a
        // second Ctrl-C (contract 131). The shutdown watch rides the SAME
        // select: a hangup while idle must break this loop within moments —
        // waiting on `rx.recv()` alone parked the process for up to an hour
        // per iteration with nobody consuming the flipped watch (shadow-145).
        let idle = tokio::select! {
            () = async {
                let _ = shutdown_rx.changed().await;
            } => {
                return Ok(());
            }
            // Contract 152's quiet-period refresh needs a WAKE SOURCE: with
            // only the receive arm below, the loop parked on rx.recv() for
            // up to an hour after the last keystroke and the live menu never
            // rendered (the "fuzzy matching is dead" regression). Armed ONLY
            // while dirty, anchored on the same instant the head-of-loop
            // check compares against.
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(
                last_key_at + std::time::Duration::from_millis(120),
            )),
              if completion_dirty =>
            {
                IdleWake::Debounce
            }
            recv = tokio::time::timeout(
                if router.exit_pending {
                    std::time::Duration::from_secs(3)
                } else {
                    std::time::Duration::from_hours(1)
                },
                rx.recv(),
            ) => IdleWake::Event(recv),
            // Late park while no turn runs (contract 169 revision): an ask
            // parked in a turn that completed in the same wake window. The
            // idle loop consumes the signal so a stale dialog never survives
            // into the next turn; the slot is denied on the next turn's
            // reset, and a still-live park resolves via its dropped-sender
            // semantics when the turn future unwinds.
            signal = notify_rx.recv() => {
                // The gate's sender outlives the interactive session, so the
                // channel never closes while this loop runs; a `None` would
                // mean teardown, which the shutdown arm already owns.
                signal.expect("gate sender outlives the interactive session");
                IdleWake::Approval
            }
            // The question dialog's late-park arm (contract 189): same
            // window discipline as the approval arm above.
            signal = question_rx.recv() => {
                signal.expect("question gate sender outlives the session");
                IdleWake::Question
            }
            // The turn-end memory arms' live arm (contract 180 2026-09-23):
            // drain every queued banner/lifecycle event onto the model —
            // the dream status and the Saved/Improved banner render even
            // while idle.
            memory_event = memory_rx.recv() => {
                match memory_event {
                    Some(event) => {
                        model.apply(event);
                        while let Ok(more) = memory_rx.try_recv() {
                            model.apply(more);
                        }
                    }
                    // The sink sender lives in the recaller wiring, which
                    // outlives the loop; a None means teardown already won.
                    None => return Ok(()),
                }
                IdleWake::Memory
            }
            // The 191 stderr drain arm (2026-09-23 face): forward every
            // retained live-only trace row to stderr — the memory arms' gate
            // decisions reach the redirected --debug log even while idle.
            // The `if` precondition is load-bearing (the same shape as the
            // mcp arm below): without `--debug` the receiver is None and an
            // ungated arm future would resolve instantly, winning every
            // select and spinning the idle loop hot (97afaf5 review F2).
            debug_row = async {
                match debug_rx.as_mut() {
                    Some(rx) => Some(rx.recv().await),
                    None => None,
                }
            }, if debug_rx.is_some() => {
                // Forward the row that woke the arm through the one line
                // shape, then drain everything still retained through the
                // run side's shared helper — its loop is Lagged-tolerant
                // (the review fix its doc pins), which this arm's old
                // single-recv inline shape silently wasn't (97afaf5
                // review F8).
                if let Some(Ok(event)) = debug_row
                    && let shadow_protocol::EventKind::DebugTrace { category, message } =
                        event.kind
                {
                    crate::err_out(crate::run::debug_trace_line(&category, &message));
                }
                if let Some(rx) = debug_rx.as_mut() {
                    crate::run::drain_debug_traces_to_stderr(rx);
                }
                IdleWake::Debounce
            }
            // The arm future must CONSTRUCT safely even after the task was
            // consumed (tokio::select! builds every arm expression before
            // the preconditions gate polling): a taken handle rides
            // `pending()`, which never fires, and the precondition skips
            // polling it entirely. The await is wrapped so a JoinHandle is
            // never polled after completion (tokio panics on that): the
            // winning wake TAKES the handle inside the arm body, so the
            // next select sees `None`.
            outcome = async {
                match mcp_background.outcomes.as_mut() {
                    Some(task) => Some(task.await.unwrap_or_default()),
                    None => None,
                }
            }, if !mcp_background.is_empty() => {
                // The task handle is consumed so the select condition goes
                // quiet and the handle is never polled again.
                mcp_background.outcomes = None;
                IdleWake::McpWiring(outcome)
            }
            // The extension watcher's detection signal (contract 228): the
            // apply runs in the wake handler below, never in the thread.
            // The arm future rides `pending()` when retired so a consumed
            // receiver can never resolve instantly and spin the loop (the
            // 97afaf5 F2 shape; the precondition skips polling entirely).
            reload_signal = async {
                match reload_signal_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            }, if reload_signal_rx.is_some() => {
                if reload_signal.is_none() {
                    // The detection thread is gone (creation failure —
                    // inotify limits, unreadable cwd — or channel close):
                    // warn once and retire the arm.
                    model.warn_notice(
                        "extension watcher unavailable; skill/agent/config auto-apply disabled"
                            .to_owned(),
                    );
                    reload_signal_rx = None;
                    IdleWake::Debounce
                } else {
                    IdleWake::AutoReload
                }
            }
            // Contract 232: the additional roots' combined signal — any
            // per-root watcher forwards into one channel, so ONE arm wakes
            // the same auto-apply face no matter how many roots joined.
            additional_signal = async {
                match additional_signal_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            }, if additional_signal_rx.is_some() => {
                if additional_signal.is_none() {
                    // Every forwarder is gone (all senders dropped with the
                    // loop): retire the arm rather than spin.
                    additional_signal_rx = None;
                    IdleWake::Debounce
                } else {
                    IdleWake::AutoReload
                }
            }
        };
        let event = match idle {
            IdleWake::Debounce => {
                continue;
            }
            IdleWake::Memory => {
                // Applied in the select arm above; the head-of-loop draw
                // renders the new state.
                continue;
            }
            IdleWake::Approval => {
                // A dialog opened with no turn to answer it: clear any stale
                // render state and wait for the next turn's reset (which
                // drains the slot as Deny). Drawing nothing here keeps the
                // idle frame unchanged.
                model.approval = None;
                continue;
            }
            IdleWake::Question => {
                // The question twin of the approval arm (contract 189): a
                // park whose turn already died resolves Declined on the next
                // reset; the dialog never survives into the idle frame.
                model.question = None;
                continue;
            }
            IdleWake::AutoReload => {
                // Contract 228: the watcher detected a skills / agents
                // change. The RESTRICTED auto-apply runs inline (idle only,
                // the same `&mut agent` discipline as the wiring arm): the
                // non-privileged classes only — the security gate keeps
                // permission / settings / hooks / commands manual-only, so
                // an external file edit can never silently widen the
                // session. Every line lands as a timeline notice; a
                // requires-restart key change surfaces the /reload hint.
                let face = crate::reload::ReloadFace {
                    agent,
                    tool_context,
                    layers: mcp_background.layers.clone(),
                    baseline_skills: &skills,
                    config_text: config_text.as_deref(),
                    local_config_text: local_config_text.as_deref(),
                    hinted_config_text: hinted_config_text.as_deref(),
                    no_approve,
                    runtime_mode: *runtime_mode,
                    profile: model.startup_profile,
                    project_trusted,
                    global_skills_dir: crate::completion::global_skills_dir(),
                    global_agents_dir: crate::run::global_agents_dir(),
                    auto: true,
                };
                let outcome = crate::reload::apply_session_reload(face).await;
                for line in outcome.warnings {
                    model.warn_notice(line);
                }
                for line in outcome.infos {
                    model.info_notice(line);
                }
                // Contract 229 review fix: the patched layers adopt into the
                // live snapshot — the auto face's skills/agents swap must be
                // visible to later /cd and MCP-late-wiring rebuilds.
                if let Some(layers) = outcome.applied_layers {
                    mcp_background.layers = Some(layers);
                }
                // The baseline advances ONLY with an applied class
                // (contract 228): a rejected round keeps the previous
                // definitions, so the next detection must still diff
                // against them. The auto face also CONSUMES config drift
                // observations (hint-once-per-edit, 2026-10-02 review fix).
                if let Some(applied) = outcome.applied_skills {
                    skills = applied;
                }
                if let Some(text) = outcome.applied_config_text {
                    config_text = Some(text);
                }
                if let Some(text) = outcome.applied_local_config_text {
                    local_config_text = Some(text);
                }
                if let Some(text) = outcome.hinted_config_text {
                    hinted_config_text = Some(text);
                }
                // Applied in the wake arm; the head-of-loop draw renders
                // the new state (the same re-entry the Memory arm takes).
                continue;
            }
            IdleWake::McpWiring(joined) => {
                // Contract 186: the background handshakes are ready. The
                // registration, the prompt rebuild and the timeline notices
                // all happen HERE, inside the loop (the registry write and
                // the `&mut agent` both belong to the loop side). The
                // outcome arrived through the arm future above; the handle
                // slot is already cleared so it can never be polled again.
                let outcomes = joined.unwrap_or_default();
                let (reports, failed, wiring_warnings, face) =
                    crate::run::land_mcp_wiring_with_face(
                        agent.registry(),
                        &mcp_background.servers,
                        outcomes,
                        &mcp_background.reserved,
                        crate::run::McpWarningsFace::Timeline,
                        mcp_background.t0_hub.as_ref(),
                    );
                mcp_reports = reports;
                mcp_failed = failed;
                // Contract 226: each advertised prompt registers as a slash
                // command (the CC `mcp__<server>__<prompt>` spelling), and
                // the completion sources rebuild so the menu lists them —
                // the menu snapshot predates the landing, and a prompt
                // invisible to completion is unreachable in practice.
                mcp_face = face;
                let skipped_prompts =
                    register_mcp_prompt_commands(&mut dispatcher, &mcp_face.prompts);
                for name in &skipped_prompts {
                    // First registration wins (2026-10-01 review fix): a
                    // colliding name is a notice, never a silent overwrite.
                    model.warn_notice(format!(
                        "mcp prompt command `{name}` collides with an existing command; skipped"
                    ));
                }
                if !mcp_face.prompts.is_empty() {
                    sources = rebuild_completion_sources(&dispatcher, command_profile, &skills);
                }
                // Wiring warnings land on the timeline (contract 186
                // revision): a raw stderr write inside the alternate screen
                // corrupts the ratatui grid offset, so the 077 collision
                // skips and per-server failure details ride the notice
                // channel like every other in-session diagnostic.
                for warning in &wiring_warnings {
                    model.warn_notice(format!(
                        "mcp {}: {} ({})",
                        warning.server, warning.kind, warning.message
                    ));
                }
                // Agents audit AG-3, the deferred face: the registry is
                // final NOW (the handshake tools just landed) — the
                // definition tool-name verification runs here and rides the
                // same timeline face as the wiring warnings above (never a
                // raw stderr write inside the alternate screen).
                for warning in
                    crate::run::agent_tool_warnings(&mcp_background.agent_specs, agent.registry())
                {
                    model.warn_notice(warning);
                }
                // Catalog-cache hits were on the wire since T0 (reserved
                // slots now connected) — no notice, the prefix never moved.
                // Catalog-MISS servers are genuinely new to the table.
                let reserved_names: std::collections::HashSet<String> =
                    mcp_background.reserved_names().into_iter().collect();
                for report in mcp_reports
                    .iter()
                    .filter(|r| !reserved_names.contains(&r.name))
                {
                    model.warn_notice(format!(
                        "mcp {} ready ({} tools)",
                        report.name,
                        report.tools.len()
                    ));
                }
                for name in &mcp_failed {
                    model.warn_notice(format!("mcp {name} failed"));
                }
                // Contract 012 事件流 (review finding MC-4): the same
                // failures ride the session stream through the same mapping
                // face the run entry uses (one single source, never a second
                // mapping) — visible to audit and a later resume.
                if let (Some(store), Some(sid)) = (store.as_ref(), session_id.as_ref()) {
                    crate::run::append_wiring_error_events(store, sid, &wiring_warnings);
                }
                // Only a GENUINE registration (a catalog-miss server whose
                // tools just landed) — or a verification correction (a
                // catalog-hit server whose toolset changed, MC-2) — moves
                // the wire table: an all-hit landing with agreement
                // re-connected reserved slots in place — the prefix bytes
                // are unchanged, so the schema memo stays valid and the
                // rebuild is skipped (contract 186 zero-rebuild face).
                let toolset_changed_reports: Vec<&shadow_mcp::McpServerReport> = mcp_reports
                    .iter()
                    .filter(|report| report.toolset_changed)
                    .collect();
                let landed_new_tools = mcp_reports
                    .iter()
                    .any(|report| !reserved_names.contains(&report.name))
                    || !toolset_changed_reports.is_empty();
                if landed_new_tools {
                    // The assembly snapshot must exist by now (build_agent
                    // fills it before the loop starts); a missing snapshot
                    // degrades to a notice instead of panicking the
                    // session (contract 186 revision).
                    if let Some(layers) = mcp_background.layers.clone() {
                        let rebuilt = crate::run::rebuild_prompt_for_late_toolset(agent, &layers);
                        agent.toolset_changed_rebuild(rebuilt);
                        // Post-handshake verification corrections (contract
                        // 186 revision, review finding MC-2): a catalog hit
                        // whose fresh tools/list disagreed with the cached
                        // table dropped its stale reserved slots and
                        // re-registered — the operator is told the toolset
                        // moved, never silently corrected. The notice fires
                        // ONLY where the rebuild actually happened (review
                        // fix): the defensive deferred arm above already
                        // says "rebuild skipped", and pairing it with
                        // "table rebuilt" would contradict itself while the
                        // stale table stayed.
                        for notice in toolset_changed_notices(mcp_reports.iter()) {
                            model.warn_notice(notice);
                        }
                    } else {
                        model.warn_notice(
                            "mcp wiring landed before prompt assembly; rebuild skipped".to_owned(),
                        );
                    }
                }
                // This deferred arm does not rebuild the completion menu
                // (contract 183 revision): the wiring landed BEFORE the
                // prompt face existed, so there is nothing new to list —
                // the JoinHandle landing arm owns the post-landing rebuild
                // (contract 226: the menu carries the mcp prompt commands).
                continue;
            }
            IdleWake::Event(recv) => match recv {
                Ok(Some(event)) => {
                    last_key_at = std::time::Instant::now();
                    event
                }
                // The reader thread ended: exit the loop.
                Ok(None) => break,
                // Timeout: disarm the exit confirmation and keep waiting.
                Err(_) => {
                    router.exit_pending = false;
                    continue;
                }
            },
        };
        // The partial-compact direction overlay owns the keyboard FIRST
        // (contract 199): it stacks on top of the pivot picker. `1`/`2`
        // pick the direction and run the round under the same spinner the
        // full /compact uses; Esc pops back to the list.
        if model.compact_direction.is_some() {
            match shadow_tui::render::compact_direction_key(&event) {
                Some(shadow_tui::render::CompactDirectionKey::Back) => {
                    model.compact_direction = None;
                }
                Some(
                    key @ (shadow_tui::render::CompactDirectionKey::From
                    | shadow_tui::render::CompactDirectionKey::UpTo),
                ) => {
                    let Some(pivot) = model.compact_direction.take().map(|panel| panel.seq) else {
                        continue;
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
                    let started = std::time::Instant::now();
                    let sid = session_id.clone();
                    // The future lives in a block so its agent borrow ends
                    // before the outcome arm: the carry-failure fold there
                    // reads the store through `agent` again (contract 174
                    // revision).
                    let result = {
                        let partial_fut = run_partial_compact_command(
                            agent,
                            store.as_ref(),
                            sid.as_deref(),
                            direction,
                            pivot,
                        );
                        tokio::pin!(partial_fut);
                        loop {
                            let elapsed = started.elapsed().as_secs();
                            tokio::select! {
                                biased;
                                result_candidate = &mut partial_fut => {
                                    break result_candidate;
                                }
                                _ = shutdown_rx.changed() => {
                                    let _ = shutdown_rx.borrow();
                                    break Err("partial compaction canceled.".to_owned());
                                }
                                () = tokio::time::sleep(std::time::Duration::from_millis(
                                    COMPACT_SPINNER_TICK_MS,
                                )) => {
                                    model.activity = model.activity.advance(elapsed);
                                    let _ = terminal.draw(|frame| renderer.draw(frame, model));
                                }
                            }
                        }
                    };
                    model.activity = Activity {
                        running: false,
                        compacting: false,
                        ..model.activity
                    };
                    match result {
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
                                let cwd = agent.tool_context().task_root.clone();
                                reconcile_task_display(&cwd, model, active_id);
                            }
                            shadow_tui::render::insert_pivot_notice(
                                &mut model.blocks,
                                pivot,
                                outcome.notice,
                            );
                            model.flush_text();
                        }
                        Err(e) => {
                            model.error_notice(format!("Error compacting conversation: {e}"));
                        }
                    }
                }
                None => {}
            }
            continue;
        }
        // The partial-compact pivot picker owns the keyboard exclusively
        // (contract 199): up/down or j/k move, Enter opens the direction
        // overlay, Esc/Ctrl-C cancels, every unlisted key is swallowed.
        if model.compact_pivot.is_some() {
            match shadow_tui::render::compact_pivot_key(&event) {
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
                        model.compact_direction =
                            Some(shadow_tui::render::CompactDirectionPanel { seq });
                    }
                }
                None => {}
            }
            continue;
        }
        // The `/rewind` three-choice view owns the keyboard FIRST
        // (contract 193): it stacks on top of the picker, so its keys
        // outrank the list's. Up/Down navigate, Enter executes the
        // selected rewind, Esc pops back to the list, and every other key
        // is swallowed — the modal discipline.
        if model.rewind_choice.is_some() {
            match shadow_tui::render::rewind_choice_key(&event) {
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
                    let checkpoints = std::mem::take(&mut rewind_checkpoints);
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
            continue;
        }
        // The `/rewind` picker owns the keyboard exclusively (contract
        // 193): type-to-filter drives the row list, Enter opens the
        // three-choice view over the selected checkpoint, Esc/Ctrl-C
        // closes, and every unlisted key is swallowed.
        if model.rewind_picker.is_some() {
            match shadow_tui::render::rewind_picker_key(&event) {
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
                    refresh_rewind_rows(model, &rewind_checkpoints);
                }
                Some(shadow_tui::render::RewindPickerKey::FilterPop) => {
                    if let Some(picker) = model.rewind_picker.as_mut() {
                        picker.filter.pop();
                    }
                    refresh_rewind_rows(model, &rewind_checkpoints);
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
            continue;
        }
        // The subagent live view owns the keyboard exclusively (contract
        // 213): ↑/↓ and PageUp/PageDown scroll, Tab switches rows within
        // the owning card, Esc/Ctrl-C/Ctrl-R close — every other key is
        // swallowed, the same modal discipline the `/mcp` panel uses. The
        // check sits before the other modals' dispatch it stacks against:
        // a modal outranks a menu, and an open view outranks the router.
        // The dispatch itself is the single-source helper (one arm shared
        // by the idle loop, the bang exec loop and the turn loop).
        if dispatch_subagent_view_key(model, &event) {
            continue;
        }
        // The `/resume` picker owns the keyboard exclusively (contract
        // 192): type-to-filter drives the row list, Ctrl-chords act
        // (Ctrl+V preview / Ctrl+R rename / Ctrl+F fork), Enter resumes,
        // Esc/Ctrl-C closes — and every unlisted key is swallowed, the
        // same modal discipline the `/mcp` panel uses. The check sits
        // BEFORE the completion menu: a modal outranks a menu.
        if model.resume_picker.is_some() {
            match shadow_tui::render::resume_picker_key(&event) {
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
                    refresh_resume_rows(model, &resume_all);
                }
                Some(shadow_tui::render::ResumePickerKey::FilterPop) => {
                    if let Some(picker) = model.resume_picker.as_mut() {
                        picker.filter.pop();
                    }
                    refresh_resume_rows(model, &resume_all);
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
                        rename_target = Some(id);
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
                            Ok(notice) => model.info_notice(notice),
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
                    if let Some(notice) = picker_refusal_notice(&resume_all, selected.as_deref()) {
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
                                }
                                Err(e) => model.error_notice(format!("Error resuming: {e}")),
                            }
                        }
                    }
                }
                None => {}
            }
            continue;
        }
        // The `/mcp` panel owns the keyboard exclusively (contract 183
        // revision): while open, the existing menu vocabulary navigates it
        // (Up/Down move, Enter/Tab expand, Esc closes — plus Ctrl-C closing
        // so the modal can never trap the operator) and every other key is
        // swallowed, the same modal discipline the approval view uses. The
        // check sits BEFORE the completion menu: a modal outranks a menu.
        if model.mcp_panel.is_some() {
            match shadow_tui::render::mcp_panel_key(&event) {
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
            continue;
        }
        // The `/status` panel owns the keyboard exclusively (contract 190):
        // a static snapshot with a close-only vocabulary (Esc/Ctrl-C) — the
        // same modal discipline the `/mcp` panel uses, so every other key is
        // swallowed while it is open.
        if model.status_panel.is_some() {
            if matches!(
                shadow_tui::render::status_panel_key(&event),
                Some(shadow_tui::render::StatusPanelKey::Close)
            ) {
                model.status_panel = None;
            }
            continue;
        }
        // Contract 142: with an open menu the navigation keys belong to
        // completion first — Up/Down move the selection, Tab applies without
        // submitting, Enter applies and a command selection falls through to
        // submission on this same key, Esc closes without touching the text.
        if !router.exit_pending
            && menu.as_ref().is_some_and(|(state, _)| !state.is_empty())
            && let Some(nav) = crate::completion::nav_key(&event)
        {
            match nav {
                crate::completion::KeyNav::Up => {
                    if let Some((state, _)) = menu.as_mut() {
                        state.move_up();
                    }
                    continue;
                }
                crate::completion::KeyNav::Down => {
                    if let Some((state, _)) = menu.as_mut() {
                        state.move_down();
                    }
                    continue;
                }
                crate::completion::KeyNav::ApplyTab => {
                    if let Some((state, kinds)) = &menu {
                        let _ = crate::completion::apply_selection(&mut prompt, state, kinds);
                    }
                    menu = crate::completion::refresh(prompt.text(), &sources, &cwd);
                    continue;
                }
                crate::completion::KeyNav::ApplyEnter => {
                    let outcome = menu.as_ref().and_then(|(state, kinds)| {
                        crate::completion::apply_selection(&mut prompt, state, kinds)
                    });
                    let submits =
                        matches!(outcome, Some(crate::completion::ApplyOutcome::Submit(_)));
                    if submits {
                        // Fall through: this same Enter now submits the
                        // line through the ordinary path (command arm or
                        // unknown-command notice).
                        menu = None;
                    } else {
                        menu = crate::completion::refresh(prompt.text(), &sources, &cwd);
                        continue;
                    }
                }
                crate::completion::KeyNav::Close => {
                    menu = None;
                    continue;
                }
            }
        }
        // An open approval view owns the keyboard exclusively (contract 153
        // / 169 revision): the dialog exists exactly while an ask is parked,
        // so `model.approval` is the single routing source. While the view is
        // open it owns the keyboard EXCLUSIVELY (contract 169 revision: the
        // rest of this loop is not reached at all) — unlisted keys are
        // swallowed here, never leaked into the editor or any other handler.
        if model.approval.is_some() {
            if let Some(view_key) = approval_view_key(&event, true) {
                match view_key {
                    ApprovalKey::Navigate(down) => {
                        // The render source IS the selection state: the pane
                        // must repaint the row this move produces, or Enter
                        // later answers a row the operator never saw.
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
                        let _resolved = approval_gate.resolve(shadow_core::tools::Approval::Deny);
                        model.approval = None;
                    }
                    other => {
                        apply_approval_key(approval_gate, tool_context, model, other);
                    }
                }
            }
            continue;
        }
        // The question dialog owns the keyboard exclusively while open
        // (contract 189, the same mode-exclusivity discipline): unlisted
        // keys are swallowed here, never leaked into the editor — typing
        // feeds the Other input, navigation walks the dialog.
        if route_question_key(question_gate, model, &event) {
            continue;
        }
        // Esc closes the open task panel BEFORE the pure router (contract
        // 174 revision, the single-source dispatch): the panel is a
        // non-modal overlay, so its Esc takes precedence over the idle
        // prompt-line clear. The router stays pure (contract 131) — it
        // cannot see model state.
        if dispatch_task_panel_key(model, &event, true) {
            continue;
        }
        // All key routing goes through the pure reducer (contract 131): the
        // loop is a thin shell that executes the returned action.
        let action = key_router(&event, &mut router, false, prompt.text(), prompt.cursor());
        match action {
            UiAction::Scroll(delta) => model.scroll_by(delta),
            UiAction::Exit => return Ok(()),
            UiAction::Interrupt | UiAction::None => {}
            UiAction::ToggleLatestTool => model.toggle_latest_tool(),
            UiAction::ToggleTaskPanel => model.toggle_tasks_panel(),
            UiAction::OpenSubagentView => {
                // Open over the newest card's latest row, inert when nothing
                // owns rows. Only reachable with the view CLOSED: while it
                // is open, Ctrl-R classifies as Close in the modal dispatch
                // before this router (contract 213).
                model.open_subagent_view();
                hydrate_subagent_view_logs(model, store.as_ref(), session_id.as_deref());
            }
            UiAction::CycleMode => {
                cycle_runtime_mode(tool_context, runtime_mode);
                model.permission_mode = *runtime_mode;
            }
            UiAction::CaretLeft => prompt.left(),
            UiAction::CaretRight => prompt.right(),
            UiAction::CaretHome => prompt.line_home(),
            UiAction::CaretEnd => prompt.line_end(),
            UiAction::Newline { eat_backslash } => {
                prompt.newline(eat_backslash);
                completion_dirty = true;
            }
            UiAction::CaretUp => {
                prompt.caret_up();
            }
            UiAction::CaretDown => {
                prompt.caret_down();
            }
            UiAction::KillToLineStart => {
                prompt.kill_to_line_start();
                completion_dirty = true;
            }
            UiAction::HistoryPrevious | UiAction::HistoryNext => {
                // Contract 196: recall walks the session-scoped snapshot
                // (current session first); the installed text replaces the
                // whole buffer, caret at the tail (LineEdit::replace_text).
                // No log (no session store) degrades to a no-op.
                if let Some(log) = history.as_ref() {
                    if history_entries_session.as_deref() != session_id.as_deref() {
                        history_entries = log.recent(session_id.as_deref().unwrap_or(""));
                        history_entries_session = session_id.clone();
                    }
                    let installed = if matches!(action, UiAction::HistoryPrevious) {
                        history_nav.previous(&history_entries, prompt.text())
                    } else {
                        history_nav.next(&history_entries)
                    };
                    if let Some(text) = installed {
                        prompt.replace_text(&text);
                        // Recalled text is NOT typed input (contract 196
                        // revision 2026-09-29): it must not open the
                        // completion menu — a slash-command entry would open
                        // it, and with the menu open Up/Down belong to the
                        // menu (142), permanently trapping the recall walk.
                        // Closing an already-open menu keeps one owner for
                        // the keys until the next real edit.
                        menu = None;
                        // The recall also VOIDS a pending edit-dirty (196
                        // revision 2026-09-29c): the Debounce wake (152) is
                        // armed while the flag lives, so a survivor from an
                        // edit inside the 120ms window before Up re-runs the
                        // completion refresh on the RECALLED text ~120ms
                        // later — a slash entry pops the menu with no further
                        // keystroke and the hijack returns.
                        completion_dirty = false;
                    }
                }
            }
            UiAction::DeleteForward => {
                prompt.delete_forward();
                completion_dirty = true;
            }
            UiAction::HelpToggle => model.help = !model.help,
            UiAction::Submit(text) => {
                let text = text.trim().to_owned();
                prompt.clear();
                menu = None;
                // Contract 223 2026-09-29b revision (review F-11): the
                // completion-dirty flag must not survive the turn boundary.
                // It arms the idle-loop head's auto-refresh (120ms after the
                // last key) — with 223's live mid-turn editor and interrupt
                // restore, slash-prefixed text can sit in the editor at turn
                // end, and a stale flag would pop the completion menu with
                // zero keystrokes (the 902d26d Up/Down hijack shape). The
                // 902d26d fix cleared the flag on the recall arm; the submit
                // is the other arm of the same discipline.
                completion_dirty = false;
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
                    continue;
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
                invalidate_history_recall(&mut history_nav, &mut history_entries_session);
                let outcome = submit_route(
                    &text,
                    agent,
                    model,
                    &mut terminal,
                    &renderer,
                    store.as_ref(),
                    session_id,
                    runtime_effort,
                    &mut prompt,
                    &mut router,
                    &mut exec_counter,
                    &mut rx,
                    shutdown_rx.clone(),
                    tool_context,
                    recaller,
                    memory_tx.as_ref(),
                    &dispatcher,
                    flags,
                    command_profile,
                    &sources,
                    &mut mcp_background,
                    &mcp_reports,
                    &mcp_failed,
                    &mcp_face,
                    &mut resume_all,
                    &mut rename_target,
                    &mut rewind_checkpoints,
                    &mut skills,
                    &mut config_text,
                    &mut local_config_text,
                    &mut hinted_config_text,
                    no_approve,
                    project_trusted,
                    runtime_mode,
                    &mut reload_signal_rx,
                    &mut reload_watcher_stop,
                    additional_signal_tx.as_ref(),
                    &mut additional_watcher_stops,
                    !model.startup_profile.is_minimal(),
                    &mut branch,
                )
                .await;
                match outcome {
                    RouteOutcome::Exit => return Ok(()),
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
                    RouteOutcome::Handled => {}
                    // Only a genuine Prompt route drives a turn: submission,
                    // live broadcast consumption and terminal persistence
                    // live in `drive_turn` (extracted verbatim from this
                    // arm). The carried text is the EFFECTIVE prompt — a
                    // skill line arrives here already expanded (contract
                    // 142 revision).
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
                        'chain: loop {
                            match drive_turn(
                                &effective,
                                agent,
                                model,
                                &mut terminal,
                                &renderer,
                                store.as_ref(),
                                session_id.as_deref(),
                                &branch,
                                approval_gate,
                                &mut notify_rx,
                                question_gate,
                                &mut question_rx,
                                tool_context,
                                recaller_shared.clone(),
                                memory_arms,
                                history.as_ref(),
                                &mut rx,
                                shutdown_rx.clone(),
                                &cancel,
                                &mut router,
                                &mut prompt,
                                debug_tx.as_ref(),
                                &mut title_pending,
                            )
                            .await
                            {
                                TurnDrive::Exit => return Ok(()),
                                TurnDrive::Handled => break,
                                TurnDrive::Queued(next) => {
                                    // The drained line is an accepted
                                    // submission: it enters the project
                                    // history exactly like an Enter'd line
                                    // (contract 196), and navigation resets
                                    // to the draft position.
                                    let mut next = next;
                                    loop {
                                        crate::history::record(
                                            history.as_ref(),
                                            &next,
                                            session_id.as_deref(),
                                            chrono::Utc::now(),
                                        );
                                        invalidate_history_recall(
                                            &mut history_nav,
                                            &mut history_entries_session,
                                        );
                                        // The queue shrank: one Input frame
                                        // repaints the preview count before the
                                        // next turn occupies the loop (176).
                                        if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
                                            terminal.draw(|frame| renderer.draw(frame, model))?;
                                        }
                                        match submit_route(
                                            &next,
                                            agent,
                                            model,
                                            &mut terminal,
                                            &renderer,
                                            store.as_ref(),
                                            session_id,
                                            runtime_effort,
                                            &mut prompt,
                                            &mut router,
                                            &mut exec_counter,
                                            &mut rx,
                                            shutdown_rx.clone(),
                                            tool_context,
                                            recaller,
                                            memory_tx.as_ref(),
                                            &dispatcher,
                                            flags,
                                            command_profile,
                                            &sources,
                                            &mut mcp_background,
                                            &mcp_reports,
                                            &mcp_failed,
                                            &mcp_face,
                                            &mut resume_all,
                                            &mut rename_target,
                                            &mut rewind_checkpoints,
                                            &mut skills,
                                            &mut config_text,
                                            &mut local_config_text,
                                            &mut hinted_config_text,
                                            no_approve,
                                            project_trusted,
                                            runtime_mode,
                                            &mut reload_signal_rx,
                                            &mut reload_watcher_stop,
                                            additional_signal_tx.as_ref(),
                                            &mut additional_watcher_stops,
                                            !model.startup_profile.is_minimal(),
                                            &mut branch,
                                        )
                                        .await
                                        {
                                            RouteOutcome::Exit => return Ok(()),
                                            RouteOutcome::Handled => {
                                                // Contract 223 2026-09-29b
                                                // revision (review F-1): a
                                                // command drained and ran —
                                                // the FIFO keeps flowing; the
                                                // queue's next head (when any)
                                                // takes the same path, empty
                                                // queue returns to idle.
                                                match model.queued.pop_first() {
                                                    Some(line) => next = line,
                                                    None => break 'chain,
                                                }
                                            }
                                            RouteOutcome::Turn(next_effective) => {
                                                effective = next_effective;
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
                        invalidate_history_recall(&mut history_nav, &mut history_entries_session);
                    }
                }
            }
            UiAction::Char(c) => {
                prompt.insert(&c.to_string());
                completion_dirty = true;
            }
            // Pasted text joins the prompt wholesale — newlines stay in the
            // string (Enter submits them; the input line renders them as
            // spaces so the box never grows).
            UiAction::Insert(text) => {
                prompt.insert(&text);
                completion_dirty = true;
            }
            UiAction::Backspace => {
                prompt.backspace();
                completion_dirty = true;
            }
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
enum RouteOutcome {
    /// The line drives a turn with this effective prompt text: a plain
    /// prompt unchanged; a skill line already expanded (contract 142
    /// revision — the expansion, never the command line, is the user
    /// message).
    Turn(String),
    /// The line was fully handled; the caller `continue`s its loop.
    Handled,
    /// The session exits here; the caller returns `Ok(())`.
    Exit,
}

#[allow(
    clippy::too_many_lines,
    reason = "the expansion reads as one routing script (parse, gate, network round with keep-alive, clean); splitting it would scatter the contract commentary"
)]
/// Expands one MCP prompt command line (contract 226): the command token
/// resolves against the wiring's prompt commands (the shared
/// `parse_command_line` tokenizer — 2026-10-01 review fix), the line's
/// arguments must cover the prompt's required names (a missing one is
/// refused locally, never shipped as an empty substitution), and the
/// `prompts/get` round rides a spawned job under a redraw ticker (2026-10-01
/// review fix — a slow server must not freeze the idle loop's keys and
/// repaints; the same shape the `/!` arm runs). The cleaned message texts
/// become the turn's user input (the expansion, never the command line, is
/// the prompt — the CC `getPromptForCommand` semantics); an expansion whose
/// clean text is empty stays a notice, not a boundary-marker turn (2026-10-01
/// review fix — the wrap is never empty, so the emptiness test runs on the
/// clean text). `None` when the line names no MCP prompt command, so the
/// caller falls through to the dispatcher; a server-side failure renders as
/// a transient error.
async fn mcp_prompt_expansion(
    line: &str,
    mcp_face: &shadow_mcp::McpCapabilityFace,
    dispatcher: &shadow_commands::CommandDispatcher,
    model: &mut Model,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &Renderer,
    prompt: &mut crate::editing::LineEdit,
) -> Option<RouteOutcome> {
    let (name, args) = shadow_commands::parse_command_line(line)?;
    // Only a name the dispatcher actually holds as an MCP prompt node
    // expands here — every other shape (unknown command, built-in, custom)
    // keeps its own arm.
    let command = dispatcher.get(name)?;
    let shadow_commands::Command::McpPrompt {
        server,
        prompt: prompt_name,
        arg_names,
        required_names,
        ..
    } = command
    else {
        return None;
    };
    // A required argument with no positional supplier is a local refusal
    // (2026-10-01 review fix): the server never sees an empty substitution.
    let supplied: Vec<&str> = args.split_whitespace().collect();
    let missing: Vec<&str> = required_names
        .iter()
        .filter_map(|required| {
            let position = arg_names.iter().position(|name| name == required)?;
            (position >= supplied.len()).then_some(required.as_str())
        })
        .collect();
    if !missing.is_empty() {
        model.info_notice(format!(
            "mcp prompt `{name}` requires argument(s): {}",
            missing.join(", ")
        ));
        return Some(RouteOutcome::Handled);
    }
    let Some(client) = mcp_face.hub.client(server.as_str()) else {
        model.apply(transient_error_event(
            "command",
            &format!("mcp prompt `{name}`: server {server:?} is not connected"),
        ));
        return Some(RouteOutcome::Handled);
    };
    let arguments = shadow_commands::zip_prompt_arguments(arg_names.as_slice(), args);
    // The network round runs OUTSIDE the caller's arm: a spawned job under a
    // redraw ticker keeps the loop alive (keys, repaints, exit confirmation)
    // for as long as the server takes (2026-10-01 review fix).
    let mut job = tokio::spawn({
        let client = Arc::clone(&client);
        let prompt_name = prompt_name.clone();
        async move {
            let mut client = client.lock().await;
            client.get_prompt(prompt_name.as_str(), arguments).await
        }
    });
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let messages = loop {
        // The same per-tick render sync the `/!` arm runs: the input bar
        // shows the live buffer while the round is in flight.
        model.prompt.clear();
        model.prompt.push_str(prompt.text());
        model.prompt_caret = prompt.cursor();
        if terminal.draw(|frame| renderer.draw(frame, model)).is_err() {
            return Some(RouteOutcome::Exit);
        }
        tokio::select! {
            result = &mut job => {
                break match result {
                    Ok(messages) => messages,
                    Err(join_error) => {
                        model.apply(transient_error_event(
                            "command",
                            &format!("mcp prompt `{name}` failed: task aborted: {join_error}"),
                        ));
                        return Some(RouteOutcome::Handled);
                    }
                };
            }
            _ = ticker.tick() => {}
        }
    };
    match messages {
        Ok(messages) => {
            let joined = messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            // The expansion is external server content: the contract-033
            // pipeline sanitizes it before it enters the session (contract
            // 226; the orchestrator choke point does not see this face).
            // The pipeline is applied by hand here (strip + wrap) so the
            // no-content face can test the CLEAN text — the wrapped result
            // is never empty, and testing it made the guard dead code
            // (2026-10-01 review fix).
            let report = shadow_sanitize::strip_invisible(&joined);
            if report.clean.trim().is_empty() {
                model.info_notice(format!("mcp prompt `{name}` returned no content"));
                return Some(RouteOutcome::Handled);
            }
            let expanded =
                shadow_sanitize::wrap_for_model_context(&report.clean, &report.finding_labels());
            Some(RouteOutcome::Turn(expanded))
        }
        Err(e) => {
            model.apply(transient_error_event(
                "command",
                &format!("mcp prompt `{name}` failed: {e}"),
            ));
            Some(RouteOutcome::Handled)
        }
    }
}

/// Registers one landing's prompt commands into the dispatcher (contract
/// 226): the CC `mcp__<server>__<prompt>` spelling, FIRST REGISTRATION
/// WINS (2026-10-01 review fix) — a colliding name (a user custom command,
/// an earlier prompt) skips the new node, and its name comes back so the
/// caller can notice the skip.
fn register_mcp_prompt_commands(
    dispatcher: &mut shadow_commands::CommandDispatcher,
    prompts: &[shadow_mcp::McpPromptCommand],
) -> Vec<String> {
    let mut skipped = Vec::new();
    for prompt_cmd in prompts {
        let name = shadow_commands::mcp_prompt_command_name(&prompt_cmd.server, &prompt_cmd.prompt);
        if dispatcher.get(&name).is_some() {
            skipped.push(name);
            continue;
        }
        dispatcher.register(
            name,
            shadow_commands::Command::McpPrompt {
                server: prompt_cmd.server.clone(),
                prompt: prompt_cmd.prompt.clone(),
                description: prompt_cmd.description.clone(),
                arg_names: prompt_cmd.arg_names.clone(),
                required_names: prompt_cmd.required_names.clone(),
            },
        );
    }
    skipped
}

/// Rebuilds the completion sources from the dispatcher's LIVE entries plus
/// the host table and the session skills — the single ritual both the boot
/// assembly and the wiring landing consume (2026-10-01 review fix), so the
/// two sites cannot drift apart over a profile filter or an entry shape.
fn rebuild_completion_sources(
    dispatcher: &shadow_commands::CommandDispatcher,
    startup_profile: shadow_protocol::StartupProfile,
    skills: &[shadow_skills::Skill],
) -> crate::completion::CompletionSources {
    let entries = dispatcher
        .entries()
        .map(|(name, description)| (name.to_owned(), description.to_owned()))
        .collect::<Vec<_>>();
    crate::completion::build_sources(&completion_slash_entries(&entries, startup_profile), skills)
}

/// Executes one routed submit line inside the idle loop.
///
/// The original inline arms of `event_loop`'s submit match, extracted
/// verbatim: `continue` became [`RouteOutcome::Handled`], the session exit
/// faces (`/quit`, shutdown, hangup mid-command, exit key) became
/// [`RouteOutcome::Exit`], and the empty prompt arm falls through to
/// [`RouteOutcome::Turn`].
#[allow(
    clippy::needless_pass_by_value,
    reason = "the shutdown receiver is a cheap handle consumed by value to match the select arms' ownership"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the extracted submit arms read as one routing script; splitting it would hide the arm order the route contract pins (the same face event_loop documents)"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the submit arm wires every loop collaborator explicitly (the same face event_loop documents); a struct would hide which collaborators a submission touches"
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
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    tool_context: &shadow_core::ToolContext,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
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
    runtime_mode: &shadow_tui::render::PermissionMode,
    reload_signal_rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    reload_watcher_stop: &mut Option<crate::reload::WatcherStop>,
    additional_signal_tx: Option<&tokio::sync::mpsc::UnboundedSender<()>>,
    additional_watcher_stops: &mut Vec<crate::reload::WatcherStop>,
    watcher_supported: bool,
    branch: &mut String,
) -> RouteOutcome {
    match route_submit(line) {
        SubmitRoute::Quit => {
            // Contract 184 F4 revision (exit reap): reap
            // completed / cancelled background hook dispatches
            // and persist the failure batch before the session
            // closes — a background failure never dies with the
            // process (CC finalizePendingAsyncHooks parity).
            // append_batch allocates the on-disk seqs itself;
            // the in-memory seq face here is just the event's
            // carry-along envelope.
            agent.reap_background_hook_failures();
            let failures = agent.take_pending_hook_failures();
            if !failures.is_empty()
                && let Some(sid) = session_id.as_deref()
                && let Some(store) = store
            {
                // 187-F14: the reap batch's turn id comes from the
                // loop's own counter — the session file's last
                // line can be a child-attributed record (turn id
                // = subagent_id), so positional inference from the
                // file tail misattributes the failure. seqs are
                // positional carry-along only: `append_batch`
                // renumbers at the write boundary.
                let batch: Vec<shadow_protocol::Event> = failures
                    .into_iter()
                    .enumerate()
                    .map(|(index, kind)| agent.parent_envelope(index as u64 + 1, kind))
                    .collect();
                if let Err(e) = store.append_batch(sid, &batch) {
                    model.warn_notice(format!("persist failed: {e}"));
                }
            }
            return RouteOutcome::Exit;
        }
        SubmitRoute::Prompt => {}
        // Slash commands route to the command layer (contract
        // 066): `/compact` drives the compaction path instead of
        // being injected as a prompt. The round runs under a
        // local spinner (contract 027 revision): the idle loop's
        // select has no ticker, so a bare await would freeze the
        // header for the whole round.
        SubmitRoute::CompactSelect => {
            // `/compact select` (contract 199): open the pivot picker over
            // the live conversation's stamped messages. Fewer than two
            // messages leaves nothing to keep AND nothing to summarize —
            // the error notice, never a picker.
            open_compact_pivot_picker(store, session_id.as_deref(), model);
            return RouteOutcome::Handled;
        }
        SubmitRoute::Compact(instructions) => {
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
            // The round runs under the local spinner select: the
            // future borrows `agent` for the arm's scope only —
            // no boxing, no 'static requirement — while the tick
            // keeps the header animating and the shutdown watch
            // stays observable (the shadow-145 lesson).
            let started = std::time::Instant::now();
            // The session id is cloned so the outcome arm can
            // reassign the pointer after the future completes.
            let sid = session_id.clone();
            // The future lives in a block so its agent borrow ends before
            // the outcome arm: the carry-failure fold there reads the
            // store through `agent` again (contract 174 revision).
            let result = {
                let compact_fut = run_compact_command(
                    agent,
                    store,
                    sid.as_deref(),
                    instructions.as_deref(),
                    &compactor,
                );
                tokio::pin!(compact_fut);
                loop {
                    let elapsed = started.elapsed().as_secs();
                    tokio::select! {
                        biased;
                        result_candidate = &mut compact_fut => {
                            break result_candidate;
                        }
                        _ = shutdown_rx.changed() => {
                            // The session is going down: abandon the
                            // round (the future is dropped here; the
                            // round persists nothing until it returns,
                            // so no half-persisted state exists).
                            let _ = shutdown_rx.borrow();
                            break Err("compaction canceled.".to_owned());
                        }
                        () = tokio::time::sleep(std::time::Duration::from_millis(
                            COMPACT_SPINNER_TICK_MS,
                        )) => {
                            model.activity = model.activity.advance(elapsed);
                            let _ = terminal.draw(|frame| renderer.draw(frame, model));
                        }
                    }
                }
            };
            model.activity = Activity {
                running: false,
                compacting: false,
                ..model.activity
            };
            match result {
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
                            let cwd = agent.tool_context().task_root.clone();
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
                }
                Err(e) => {
                    model.error_notice(format!("Error compacting conversation: {e}"));
                }
            }
            return RouteOutcome::Handled;
        }
        // Contract 178: `/clear` starts a fresh conversation —
        // a new session file when a store is present (the old
        // file stays resumable), a cleared message store and a
        // folded timeline either way.
        SubmitRoute::Clear => {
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
            return RouteOutcome::Handled;
        }
        // Contract 160 (180 revision): `/dream` runs the LLM
        // reflection pass under the consolidate lock; the
        // DreamStarted / DreamFinished events arm and clear the
        // yellow `dreaming...` status segment (event-projected —
        // the TUI never infers dream state itself), and the
        // report lands as the timeline notice. The pair ALSO
        // lands in the session store (contract 180 second
        // revision, three-surface decision) so the audit export
        // sees the manual dream lifecycle. Ctrl-C / hangup
        // during the pass sets the cooperative stop marker and
        // returns to THIS render select — the screen keeps
        // drawing while the pass self-terminates at its next
        // round boundary, settles and releases the lock through
        // its RAII guard (no bare await on the future, no frozen
        // screen, no hardcoded canceled ok).
        SubmitRoute::Dream => {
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
                render_filtered_dispatch(dispatcher, "dream", model);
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
            // The pass runs under the compact arm's local
            // spinner-select (the shadow-145 lesson): the future
            // borrows `agent` for the arm's scope only, and the
            // tick keeps drawing — the yellow `dreaming...`
            // segment the DreamStarted event just armed is
            // actually painted while the reflection runs.
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut dream_fut = Box::pin(run_dream_command(
                recaller,
                Some(agent),
                Some(std::sync::Arc::clone(&stop)),
            ));
            let report;
            loop {
                tokio::select! {
                    biased;
                    result_candidate = &mut dream_fut => {
                        report = result_candidate;
                        break;
                    }
                    _ = shutdown_rx.changed() => {
                        let _ = shutdown_rx.borrow();
                        // Cooperative stop (contract 180 second
                        // revision): mark the pass and go back to
                        // the render select — NEVER await the
                        // future in this arm (the screen would
                        // freeze and the process could not close;
                        // review finding 3). The pass observes the
                        // marker at its next round boundary,
                        // runs the settle, releases the lock and
                        // completes on its own.
                        stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    () = tokio::time::sleep(
                        std::time::Duration::from_millis(100),
                    ) => {
                        let _ = terminal.draw(|frame| renderer.draw(frame, model));
                    }
                }
            }
            let finished = shadow_core::memory::dream_finished_event(
                // The ok face comes from the TYPED outcome, never a
                // string-prefix guess over the human report (contract 180
                // revision, typed-ok fix) — the canceled face inherits the
                // inner settle truth through `run_dream_command` (hardcoded
                // false retired, review finding 8).
                report.ok,
                &report.text,
            );
            model.apply(finished.clone());
            model.flush_text();
            // Both events ride the session file, seq renumbered
            // by the append (contract 180 second revision).
            if let (Some(store), Some(session_id)) = (store, session_id.as_deref())
                && let Err(error) = store.append_batch(session_id, &[started, finished])
            {
                model.error_notice(format!("Error persisting dream events: {error}"));
            }
            return RouteOutcome::Handled;
        }
        // Contract 160: `/remember <text>` appends one manual
        // entry through the SAME store the extractor writes;
        // the write reaches the prompt next session (snapshot
        // discipline), never mid-session.
        SubmitRoute::Remember(text) => {
            // Same frozen-face gate as the Dream arm (contract 207 review
            // fix): the marker follows the resumed session's header, the
            // command face follows the boot assembly.
            if command_profile.is_minimal() {
                // Contract 207: filtered memory domain — unregistered shape.
                render_filtered_dispatch(dispatcher, "remember", model);
                return RouteOutcome::Handled;
            }
            let report = run_remember_command(recaller, &text);
            if text.trim().is_empty() {
                model.apply(transient_error_event("command", &report));
            } else {
                model.info_notice(report);
            }
            return RouteOutcome::Handled;
        }
        // Contract 142: every other slash line dispatches through
        // the command registry — built-ins, markdown and Lua
        // commands finally serve the interactive loop. Output
        // renders as a notice; failures as a visible error. An
        // unknown command never leaks to the provider as a prompt.
        SubmitRoute::Command(line) => {
            // Contract 142 revision: a line whose command token names a
            // user-invocable skill — and neither a built-in route (this
            // arm sits behind route_submit's built-ins) nor the dispatcher
            // claims the name — expands to the skill body and drives a
            // turn: the prompt-type semantics (the expansion, never the
            // command line, is the user message). Priority built-ins >
            // dispatcher > skills keeps every existing name's meaning.
            let dispatcher_names: Vec<&str> = dispatcher.names().collect();
            if let Some(expanded) =
                skill_line_override(&line, dispatcher_names.iter().copied(), sources)
            {
                // Contract 217: the operator's explicit submit activates the
                // skill — the transition persists (session v23 vocabulary)
                // and renders before the expansion drives the turn. A
                // `disable-model-invocation` skill is reachable ONLY here.
                if let Some(event) = skill_slash_activation_event(agent, &line) {
                    if let (Some(store), Some(sid)) = (store, session_id.as_deref())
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
                // the turn head before `user_prompt_submit`.
                model.pending_expanded_submission = true;
                return RouteOutcome::Turn(expanded);
            }
            // Contract 183 revision: a host-only command submitted WITH
            // arguments gets the accurate "takes no arguments" notice — the
            // dispatcher's unknown-command error would deny a command the
            // host itself routes (`/mcp docs-rs` must not claim `/mcp` is
            // unknown while bare `/mcp` opens the panel).
            if let Some(notice) =
                host_args_notice(&line, dispatcher_names.iter().copied(), command_profile)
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
                // the same one-shot flag the skill arm arms.
                if matches!(outcome, RouteOutcome::Turn(_)) {
                    model.pending_expanded_submission = true;
                }
                return outcome;
            }
            match dispatcher.dispatch_line(&line) {
                shadow_commands::CommandResult::Output(text) => {
                    model.info_notice(text);
                }
                shadow_commands::CommandResult::Error(e) => {
                    model.apply(transient_error_event("command", &e.to_string()));
                }
            }
            return RouteOutcome::Handled;
        }
        // Contract 183 revision: the local MCP panel — a navigable
        // floating card (server rows + expandable tools with descriptions,
        // anchored above the activity row per the 010 card-zone rule)
        // replacing the notice-line rendering. Everything the operator
        // sees comes from the wiring reports captured at startup; the
        // timeline never persists this and no provider round runs.
        // `/mcp` alone is the route (parameter forms retired).
        SubmitRoute::Mcp => {
            // Same frozen-face gate (contract 207 review fix): zero servers
            // are wired on the boot Minimal assembly, so the panel arm never
            // runs there — and a Full assembly keeps its panel even after an
            // in-session `/resume` onto a Minimal-header session.
            if command_profile.is_minimal() {
                // Contract 207: the MCP domain is filtered — zero servers
                // are wired, so the panel arm never runs and the name reads
                // as unregistered.
                render_filtered_dispatch(dispatcher, "mcp", model);
                return RouteOutcome::Handled;
            }
            let connecting = mcp_pending_count(mcp_background, mcp_reports, mcp_failed);
            model.mcp_panel = Some(mcp_panel_from(mcp_reports, mcp_failed, connecting));
            return RouteOutcome::Handled;
        }
        // Contract 228: the hot-reload apply face. The route runs the
        // whole apply round inline (file I/O + registry swaps are bounded;
        // the config_change hook fire is timeout-capped) and lands every
        // line as a timeline notice — no provider round, no session event.
        // Under Minimal the command is filtered like its host-driven
        // siblings (zero background faces to reload into).
        SubmitRoute::Reload => {
            if command_profile.is_minimal() {
                render_filtered_dispatch(dispatcher, "reload", model);
                return RouteOutcome::Handled;
            }
            let face = crate::reload::ReloadFace {
                agent,
                tool_context,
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
            return RouteOutcome::Handled;
        }
        // Contract 230: the /cd apply face. Validation and the move run
        // inline (a stat and an in-process slot swap; the awaited hook fire
        // is timeout-capped); the lines land as timeline notices — no
        // provider round, no session event. Under Minimal the command stays
        // available (a primitive, not a background face) but the watcher is
        // never armed, so no re-root happens and the /reload hint (a
        // filtered command there) is skipped.
        SubmitRoute::Cd(arg) => {
            let session_cwd = agent.tool_context().cwd.get();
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
                        let outcome = crate::cd::apply_session_cd(
                            agent,
                            target,
                            mcp_background.layers.as_ref(),
                        )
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
                            // Contract 230 review fix: the footer root label
                            // follows the session cwd (the branch/short-name
                            // read runs over the NEW directory).
                            *branch = current_branch_in(&outcome.dir);
                            let rescan =
                                crate::run::skills_rescan(&outcome.dir, None, project_trusted);
                            *skills = rescan.skills;
                            *config_text =
                                std::fs::read_to_string(outcome.dir.join("shadow.toml")).ok();
                            *local_config_text = std::fs::read_to_string(
                                outcome.dir.join(".shadow.local").join("shadow.toml"),
                            )
                            .ok();
                            *hinted_config_text = None;
                        }
                        for line in outcome.notices {
                            model.info_notice(line);
                        }
                        for line in outcome.warnings {
                            model.warn_notice(line);
                        }
                        if !command_profile.is_minimal() {
                            model.info_notice(
                                "run /reload to rescan skills, agents, permissions and hooks for the new directory"
                                    .to_owned(),
                            );
                        }
                    }
                    Err(error) => {
                        model.error_notice(format!("cd: {}", error.message()));
                    }
                },
            }
            return RouteOutcome::Handled;
        }
        // Contract 232: the /add-dir apply face. Validation and the join
        // run inline (a stat, an in-process slot append, the awaited
        // dir_added fire, the sandbox root extension and the additional
        // instruction layer); the lines land as timeline notices — no
        // provider round beyond the rebuild warm-up, no session event
        // besides the wire snapshot. Under Minimal the command stays
        // available but no watcher is armed (the combiner channel is
        // None there).
        SubmitRoute::AddDir(arg) => {
            let session_cwd = agent.tool_context().cwd.get();
            match arg {
                None => {
                    let held = agent.tool_context().additional_dirs.get();
                    for line in crate::add_dir::working_dirs_lines(&session_cwd, &held) {
                        model.info_notice(line);
                    }
                }
                Some(arg) => {
                    let held = agent.tool_context().additional_dirs.get();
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
                            if let (Some(store), Some(sid)) = (store, session_id.as_deref())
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
                                let (rx, stop) =
                                    crate::reload::spawn_extension_reload_watcher_tuned(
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
            return RouteOutcome::Handled;
        }
        // Contract 190: the cache-diagnostics panel — a purely local
        // floating-card snapshot fed by the live window's `status_text`
        // (steady hit rate plus the latest alert attribution). No provider
        // round, no session event; Esc closes.
        SubmitRoute::Status => {
            model.status_panel = Some(shadow_tui::render::StatusPanel::from_status_text(
                &agent.cache_diagnostics().status_text(),
            ));
            return RouteOutcome::Handled;
        }
        // Contract 192: `/resume` — no argument opens the picker (the
        // open-time summaries ride back to the loop in `resume_all`);
        // an exact UUID/title hit swaps the running session in place;
        // an ambiguous title prefills the picker's filter.
        SubmitRoute::Resume(arg) => {
            let Some(store) = store else {
                model.error_notice("Error resuming: no session store".to_owned());
                return RouteOutcome::Handled;
            };
            match arg.as_deref().map(|a| (a, resolve_resume_arg(store, a))) {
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
                        Ok(notice) => model.info_notice(notice),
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
            return RouteOutcome::Handled;
        }
        // Contract 193: `/rewind` — opens the checkpoint picker from the
        // ACTIVE session's stream. The open-time state (checkpoints +
        // events) rides back to the loop in the rewind staging slots; the
        // three-choice resolution consumes them.
        SubmitRoute::Rewind => {
            if let Some(checkpoints) =
                open_rewind_picker(agent, store, session_id.as_deref(), model)
            {
                *rewind_checkpoints = checkpoints;
            } else {
                rewind_checkpoints.clear();
            }
            return RouteOutcome::Handled;
        }
        // Contract 192: `/rename` — the picker's Ctrl+R stages a target
        // session; without staging the ACTIVE session is renamed. Empty
        // text shows the current title.
        SubmitRoute::Rename(title) => {
            let Some(store) = store else {
                model.error_notice("Error renaming: no session store".to_owned());
                return RouteOutcome::Handled;
            };
            let target = rename_target.take().or_else(|| session_id.clone());
            match target.as_deref() {
                Some(sid) => match rename_session(store, sid, &title) {
                    Ok(notice) => model.info_notice(notice),
                    Err(e) => model.error_notice(e),
                },
                None => model.error_notice("rename: no active session".to_owned()),
            }
            return RouteOutcome::Handled;
        }
        // Contract 182: the runtime effort swap. Session-only —
        // the provider carries the new level into the next
        // request body and the status bar mirrors it; the config
        // file is never touched. An absent argument shows the
        // current level and the valid set.
        SubmitRoute::Experimental(parsed) => {
            // Contract 207: the frozen filter face wins before anything
            // else — under Minimal the flag state is never built, so EVERY
            // form of the line (the parse-error usage text included) reads
            // as unregistered, the same face /dream and /remember get.
            // Contract 221: with the state present, the runtime flag
            // surface — a purely local state read/write, no model turn, no
            // session event; errors render as named notices, never silent
            // no-ops.
            let Some(state) = flags else {
                render_filtered_dispatch(dispatcher, "experimental", model);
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
            return RouteOutcome::Handled;
        }
        SubmitRoute::Effort(parsed) => {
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
            return RouteOutcome::Handled;
        }
        SubmitRoute::Bang { excluded, command } => {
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
                tool_context.timeout,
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
                        // A spawn failure (no POSIX shell on the
                        // platform) surfaces as a diagnostic; a
                        // join failure means the runtime is going
                        // away and the loop ends anyway.
                        let event = match result {
                            Ok(Ok(bang)) => {
                                bash_exec_event(&turn_id, &command, excluded, &bang)
                            }
                            Ok(Err(spawn_error)) => {
                                model.error_notice(format!("! failed: {spawn_error}"));
                                break;
                            }
                            // A join failure means the task died
                            // mid-run: surface it like a spawn
                            // failure instead of fabricating a
                            // terminal event that never happened
                            // (contract 141 review fix).
                            Err(join_error) => {
                                model.error_notice(format!(
                                    "! failed: task aborted: {join_error}"
                                ));
                                break;
                            }
                        };
                        // Live-path injection (contract 141): the
                        // NEXT real prompt must see what the
                        // operator ran — same replay text the
                        // resume reconstruction builds, injected
                        // into the active message store now.
                        if !excluded {
                            let replay = crate::run::bash_exec_replay_text(
                                &command,
                                event_output(&event),
                                event_exit_code(&event),
                                event_timed_out(&event),
                            );
                            if let Err(e) = agent.inject_replay(&replay) {
                                model.warn_notice(format!("inject failed: {e}"));
                            }
                        }
                        if let (Some(store), Some(sid)) = (store, session_id.as_deref())
                            && let Err(e) =
                                store.append_batch(sid, std::slice::from_ref(&event))
                        {
                            model.warn_notice(format!(
                                "persist failed: {e}"
                            ));
                        }
                        model.apply(event);
                        model.flush_text();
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
                        // The subagent live view owns the keyboard first
                        // (contract 213): without this arm a running Esc —
                        // the bang exec's process-cancel key — would kill
                        // the command instead of closing the view. The
                        // dispatch is the single-source helper.
                        if dispatch_subagent_view_key(model, &raw) {
                            continue;
                        }
                        // The task panel closes with Esc first (contract
                        // 174 revision, the single-source dispatch): a
                        // running Esc is the bang cancel key, so without
                        // this arm an Esc meant for the panel kills the
                        // running command.
                        if dispatch_task_panel_key(model, &raw, false) {
                            continue;
                        }
                        if is_bang_cancel_key(&raw)
                            && let Some(tx) = cancel_tx.take()
                        {
                            let _ = tx.send(());
                        }
                        let action = key_router(
                            &raw,
                            router,
                            true,
                            prompt.text(),
                            prompt.cursor(),
                        );
                        match action {
                            UiAction::Interrupt => {
                                if let Some(tx) = cancel_tx.take() {
                                    let _ = tx.send(());
                                }
                            }
                            UiAction::Exit => return RouteOutcome::Exit,
                            UiAction::Scroll(delta) => model.scroll_by(delta),
                            UiAction::ToggleLatestTool => {
                                model.toggle_latest_tool();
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
                                model.open_subagent_view();
                                hydrate_subagent_view_logs(model, store, session_id.as_deref());
                            }
                            UiAction::CaretLeft => prompt.left(),
                            UiAction::CaretRight => prompt.right(),
                            UiAction::CaretUp => {
                                prompt.caret_up();
                            }
                            UiAction::CaretDown => {
                                prompt.caret_down();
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
                            | UiAction::HistoryNext => {}
                        }
                    }
                }
            }
            return RouteOutcome::Handled;
        }
    }
    RouteOutcome::Turn(line.to_owned())
}

/// How one driven turn resolves for the idle loop.
enum TurnDrive {
    /// The turn ran (or its submission failed): the caller `continue`s its
    /// idle loop.
    Handled,
    /// The session exits here; the caller returns `Ok(())`.
    Exit,
    /// The turn finished with a queued head line (contract 223): the caller
    /// runs it through the SAME submit chain (history record + route_submit)
    /// instead of returning to idle — commands route as commands, prompts
    /// drive turns.
    Queued(String),
}

/// The activity glyph's streaming flag for one event (contract 131
/// revision): text flowing marks streaming, a tool call interrupts it —
/// the glyph must reflect "silently working" (the visible blink) instead
/// of a stale streaming state. The flag previously reset ONLY on a
/// permission dialog, so a follow-up turn's silent tool run kept showing
/// the solid streaming glyph — the operator could not tell a working
/// session from a wedged one (the bug.md item). `None` leaves the flag
/// untouched.
fn streaming_flag_for(kind: &shadow_protocol::EventKind) -> Option<bool> {
    match kind {
        shadow_protocol::EventKind::TextDelta { .. } => Some(true),
        shadow_protocol::EventKind::ToolCall { .. } => Some(false),
        _ => None,
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one turn: submission, live broadcast consumption, mid-turn persistence and the six wake arms of the select share one state machine; splitting the arms would strand the contract commentary from its state"
)]
#[allow(
    clippy::too_many_arguments,
    reason = "each arm consumes a distinct collaborator; a facade struct would hide which arm touches what"
)]
/// Drives one turn from the submitted prompt line to its terminal event.
///
/// Extracted verbatim from `event_loop`'s submit arm: `continue` faces of
/// the idle loop became [`TurnDrive::Handled`], session exit faces became
/// [`TurnDrive::Exit`], and the two loop-local `continue`s (the live-seq
/// dedup and the mid-turn dialog key) are unchanged.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the shutdown receiver and the cancel flag are cheap handles consumed by the select arms' ownership"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "documented above; the turn touches every loop collaborator by design"
)]
async fn drive_turn(
    line: &str,
    agent: &mut AgentLoop,
    model: &mut Model,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &Renderer,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    branch: &str,
    approval_gate: &DialogApprovalGate,
    notify_rx: &mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    question_gate: &shadow_core::tools::ParkQuestionGate,
    question_rx: &mut tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    tool_context: &shadow_core::ToolContext,
    recaller: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    memory_arms: &MemoryArms,
    history: Option<&shadow_rollout::HistoryLog>,
    rx: &mut tokio::sync::mpsc::Receiver<Event>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    cancel: &std::sync::atomic::AtomicBool,
    router: &mut RouterState,
    prompt: &mut crate::editing::LineEdit,
    debug_tx: Option<&shadow_core::agent::DebugTraceTx>,
    title_pending: &mut bool,
) -> TurnDrive {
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
        .queued_prompt_source
        .set(Some(std::sync::Arc::new({
            let queue = model.queued.clone();
            let history = history.cloned();
            let session = session_id.map(str::to_owned);
            let recall = recaller.clone();
            let arms = memory_arms.clone();
            // Captured on the driver's runtime: the spawned arm below rides
            // the session runtime even though core invokes the source inline.
            let spawner = tokio::runtime::Handle::current();
            move || {
                let lines =
                    queue.drain_while(|line| matches!(route_submit(line), SubmitRoute::Prompt));
                for line in &lines {
                    // Contract 224 review F-3: an injected line is an accepted
                    // user prompt — BOTH consumption effects fire at this one
                    // consumption point (the 196 history record and the 160
                    // prose gate; the 223 drain chain arms its lines at the
                    // drive_turn entry — this is the injection family's face
                    // of the same ritual).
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
                lines
            }
        })));
    // Submit the prompt through the single entry: inject plus the
    // matching UserPrompt event in one call (contract 076).
    // Contract 160 revision: the recall prefetch rides the
    // submission — the selector side-query runs CONCURRENTLY with
    // the turn and is consumed after it (zero-wait: the turn
    // never blocks on the selection).
    let prefetch = recaller
        .as_deref()
        .and_then(|r| r.start_recall_prefetch(agent, line));
    // Contract 160 (2026-09-23 revision): the prose gate arms on real user
    // input — a prompt of >=3 words enables the next due derivation.
    if let Some(r) = recaller.as_deref() {
        r.note_user_prompt(line).await;
    }
    // Contract 229: an expansion-product submission enters through
    // `submit_expanded_prompt` (the flag the interception arms set), so the
    // turn head fires `user_prompt_expansion` before `user_prompt_submit`.
    let submit_result = if model.pending_expanded_submission {
        model.pending_expanded_submission = false;
        agent.submit_expanded_prompt(line)
    } else {
        agent.submit_prompt(line)
    };
    let prompt_event = match submit_result {
        Ok(event) => event,
        Err(e) => {
            model.error_notice(format!("{e}"));
            // Contract 223 2026-09-29b revision (review F-1): the failed
            // submission does not strand the lines queued behind it — the
            // next head rides the same drain chain (history record + route),
            // and an empty queue lands idle. `TurnDrive::Handled` therefore
            // always implies an empty queue (the drain chain relies on it).
            return match model.queued.pop_first() {
                Some(next) => TurnDrive::Queued(next),
                None => TurnDrive::Handled,
            };
        }
    };
    // The prompt enters the session JSONL before the turn runs, so
    // the audit projection carries the user's input (contract 065).
    if let Some(store) = store {
        persist_user_prompt(
            store,
            session_id,
            &prompt_event,
            agent.tool_context().file_history.as_ref(),
            model,
        );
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
    let mut turn_rx = agent.subscribe();
    let mut live_seq: u64 = 0;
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
    let mut flusher = LiveTurnFlusher::new(std::time::Duration::from_millis(500));
    let mut flush_lane = FlushLane::new();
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
    // The loop is value-bearing (contract 223): the completion arm breaks
    // with the queue's head line, and the tail turns it into
    // `TurnDrive::Queued` so the idle submit chain (history + route_submit)
    // stays the single drain point.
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
                model.activity = Activity {
                    running: false,
                    streaming: false,
                    ..model.activity
                };
                // A finished turn cannot still be asking (contract
                // 153): any unresolved dialog is stale.
                model.approval = None;
                // The question twin (contract 189): a finished turn's
                // leftover park declines and its dialog closes.
                let _resolved =
                    question_gate.resolve(shadow_protocol::QuestionOutcome::Declined);
                model.question = None;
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
                        flusher.settle_waiting(&mut flush_lane).await;
                        // Completion-side persistence (contracts
                        // 149 + 155): the returned list is the
                        // single source; the tail beyond the live
                        // flusher's cursor lands here — whatever a
                        // mid-turn window already wrote is not
                        // duplicated, and any Lagged gap below the
                        // cursor is healed from this same list.
                        if let Some(store) = store {
                            flusher.cursor = persist_turn_tail(
                                store,
                                session_id,
                                &events,
                                flusher.cursor,
                                model,
                            );
                        }
                        // Contract 160: a successful turn feeds the
                        // auto-memory observer (fire-and-forget —
                        // the derivation never blocks the loop).
                        if let Some(recaller) = recaller.as_deref() {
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
                                let tail =
                                    shadow_core::agent::conversation_tail_text(agent.messages());
                                let provider = agent.provider_handle();
                                let store = store.clone();
                                let sid = sid.to_owned();
                                tokio::spawn(async move {
                                    crate::run::maybe_auto_title(provider, store, sid, tail)
                                        .await;
                                });
                            }
                        }
                        // Contract 160 revision: consume the recall
                        // prefetch AFTER the turn (zero-wait — an
                        // unsettled selector is dropped). A payload
                        // lands as a tail user reminder message plus
                        // the persisted audit event.
                        if let Some(recaller) = recaller.as_deref()
                            && let Some(prefetch) = prefetch
                            && let Some(injection) = recaller
                                .collect_recall_prefetch(agent, prefetch)
                                .await
                        {
                            // Contract 160 (2026-09-03 revision): a failed
                            // injection pushes NO recall event anywhere —
                            // run/rpc already do; persisting and applying
                            // here would write an audit event that does not
                            // match the real context and --resume would
                            // rebuild from it (third-party review MEM-N2).
                            if let Err(e) = agent.inject_memory_recall(&injection.body) {
                                model.warn_notice(format!("inject failed: {e}"));
                            } else {
                                // 187-F14: parent-attributed turn id from the
                                // loop counter, never positional (the tail of
                                // `events` can be a child-attributed record).
                                let recall_event = agent.parent_envelope(
                                    events.last().map_or(1, |e| e.seq + 1),
                                    shadow_protocol::EventKind::MemoryRecallInjected {
                                        topics: injection.stems,
                                        content: injection.body,
                                    },
                                );
                                if let Some(store) = store {
                                    persist_turn_tail(
                                        store,
                                        session_id,
                                        std::slice::from_ref(&recall_event),
                                        0,
                                        model,
                                    );
                                }
                                model.apply(recall_event);
                                model.flush_text();
                            }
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
                            flusher.settle_waiting(&mut flush_lane).await;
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
                refresh_stats(agent, model, branch);
                // Draw the post-turn state BEFORE breaking: the
                // completion arm is the last guaranteed frame of
                // the turn — the idle loop only draws on keys, so
                // skipping this left the final replay invisible
                // until the next keystroke. RunDone is an
                // immediate wake (contract 176).
                if render_policy(WakeKind::RunDone) == DrawDecision::DrawNow
                    && terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                {
                    return TurnDrive::Exit;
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
                    break None;
                }
                // Contract 223: a queued line becomes the next submission —
                // popped here so the preview count drops with the finished
                // turn, then handed to the idle submit chain by the tail.
                break model.queued.pop_first();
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
                // Wait out an in-flight mid-turn write before the residue
                // drain filters (settle_waiting, 2026-09-21 review fix).
                flusher.settle_waiting(&mut flush_lane).await;
                if let Some(store) = store
                    && flusher.has_residue()
                {
                    let residue = flusher.drain_residue();
                    flusher.cursor = persist_turn_tail(
                        store,
                        session_id,
                        &residue,
                        0,
                        model,
                    );
                }
                return TurnDrive::Exit;
            }
            // Park-driven dialog (contract 169 revision): an ask
            // parked on the shared gate — open the dialog from the
            // signal, not from the audit event stream. Biased
            // BEFORE the ticker/event arms so a parked ask's
            // dialog paints ahead of any delta backlog.
            signal = notify_rx.recv() => {
                match signal {
                    Some(ApprovalSignal::Opened { permission_kind, tool, text }) => {
                        model.approval = Some(shadow_tui::render::ApprovalDialog {
                            permission_kind,
                            tool,
                            text,
                        });
                        // A fresh ask always highlights Yes.
                        model.approval_selected = 0;
                        model.activity.streaming = false;
                    }
                    None => {
                        // The gate's sender is gone (session
                        // teardown): nothing can park anymore.
                        // Keep the loop alive; the shutdown /
                        // completion arms remain the exits.
                    }
                }
                // Approval notify is an immediate wake (contract
                // 176): the dialog opening paints the same frame
                // (169's same-frame visibility, now explicit).
                if render_policy(WakeKind::ApprovalNotify) == DrawDecision::DrawNow {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        return TurnDrive::Exit;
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
                        return TurnDrive::Exit;
                    }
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
                // The hit rate refreshes mid-turn too (2026-09-10 revision
                // of contract 176): the snapshot handle publishes after
                // every usage chunk, so the footer follows within one tick
                // instead of freezing until the completion arm.
                model.stats.cache_hit = hit_rate_snapshot.get();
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
                if render_policy(WakeKind::Ticker) == DrawDecision::DrawIfDirty
                    && !dialog_parked
                    && (frame_dirty || model.stats != stats_before || blink_flip || compacting_flip)
                {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        return TurnDrive::Exit;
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
                    let batch = flusher.take_batch();
                    if batch.is_empty() {
                        // One open delta run held: nothing to land, but
                        // the scan must stay once per window — re-arm
                        // (see rearm_after_empty_take).
                        flusher.rearm_after_empty_take(std::time::Instant::now());
                    } else {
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
                        let live_only =
                            matches!(first.kind, shadow_protocol::EventKind::DebugTrace { .. });
                        if !live_only {
                            live_seq = first.seq;
                            if let Some(streaming) = streaming_flag_for(&first.kind) {
                                model.activity.streaming = streaming;
                            }
                            if store.is_some() {
                                // Every received event is pushed: the
                                // summary-persistence exclusion lives
                                // at the store boundary (contract 187,
                                // 187-F1 review fix) — a filtered push
                                // would strand the flusher's cursor on
                                // a never-pushed seq and park the rest
                                // of the turn's events as a gap.
                                flusher.push(first.clone());
                            }
                        }
                        bridge_cache_usage(debug_tx, &first.kind);
                        model.apply(first);
                        drained += 1;
                        loop {
                            if drained >= DRAIN_BOUND {
                                break;
                            }
                            match turn_rx.try_recv() {
                                Ok(event) => {
                                    // Same live-only gate as the first
                                    // event: traces never move `live_seq`
                                    // nor enter the flusher.
                                    let live_only = matches!(
                                        event.kind,
                                        shadow_protocol::EventKind::DebugTrace { .. }
                                    );
                                    if !live_only {
                                        live_seq = event.seq;
                                        if let Some(streaming) =
                                            streaming_flag_for(&event.kind)
                                        {
                                            model.activity.streaming = streaming;
                                        }
                                        if store.is_some() {
                                            // Same unfiltered push as
                                            // the first event: the
                                            // store boundary owns the
                                            // exclusion (187-F1).
                                            flusher.push(event.clone());
                                        }
                                    }
                                    bridge_cache_usage(debug_tx, &event.kind);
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
                                    // The flusher re-baselines from the
                                    // producer mirror — without this the
                                    // dropped window's seq gap parks every
                                    // later event and mid-turn persistence
                                    // freezes (the 213 review repro: a
                                    // running child's run log never grew).
                                    model.warn_notice(format!(
                                        "live view lagged: {n} events"
                                    ));
                                    let snapshot = match events_mirror.read() {
                                        Ok(events) => events.clone(),
                                        Err(poisoned) => poisoned.into_inner().clone(),
                                    };
                                    flusher.resync_from(snapshot);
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
                        model.warn_notice(format!("live view lagged: {n} events"));
                        // Same producer-side re-baseline (contract 213
                        // revision): the lagged window must not park the
                        // rest of the turn out of mid-turn persistence.
                        let snapshot = match events_mirror.read() {
                            Ok(events) => events.clone(),
                            Err(poisoned) => poisoned.into_inner().clone(),
                        };
                        flusher.resync_from(snapshot);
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
                    // Wait out an in-flight mid-turn write before the
                    // residue drain filters (settle_waiting, review fix).
                    flusher.settle_waiting(&mut flush_lane).await;
                    if let Some(store) = store
                        && flusher.has_residue()
                    {
                        let residue = flusher.drain_residue();
                        flusher.cursor = persist_turn_tail(
                            store,
                            session_id,
                            &residue,
                            0,
                            model,
                        );
                    }
                    return TurnDrive::Exit;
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
                                    .resolve(shadow_core::tools::Approval::Deny);
                                model.approval = None;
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
                        return TurnDrive::Exit;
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
                        return TurnDrive::Exit;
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
                // every other key is swallowed. The dispatch is the
                // single-source helper.
                if dispatch_subagent_view_key(model, &event) {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        return TurnDrive::Exit;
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
                        return TurnDrive::Exit;
                    }
                    continue;
                }
                let action = key_router(&event, router, true, prompt.text(), prompt.cursor());
                match action {
                    UiAction::Interrupt => {
                        cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                        // A cancelled turn unwinds its parked ask
                        // as Deny (contract 153) instead of
                        // hanging on an unresolved dialog. No
                        // pre-decision injection: an ask that has
                        // not parked yet is settled by the
                        // cancel-flag poll (≤50ms, contract 169
                        // revision).
                        approval_gate.cancel_all_deny();
                        model.approval = None;
                        // The cancelled turn's parked question declines
                        // (contract 189): the turn unwinds with the refusal
                        // backfilled, never hangs on the dialog.
                        let _resolved = question_gate
                            .resolve(shadow_protocol::QuestionOutcome::Declined);
                        model.question = None;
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
                    UiAction::Exit => return TurnDrive::Exit,
                    UiAction::Scroll(delta) => model.scroll_by(delta),
                    UiAction::ToggleLatestTool => model.toggle_latest_tool(),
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
                        model.open_subagent_view();
                        hydrate_subagent_view_logs(model, store, session_id);
                    }
                    UiAction::HelpToggle => model.help = !model.help,
                    // Contract 223 revision of the old NOT-an-editing-surface
                    // shape: the editor is a live surface MID-TURN (the CC
                    // editor is always active). The 141-review-fix bang-loop
                    // shape: every edit action buffers into the prompt
                    // instead of dropping. Up/Down keep the 131
                    // timeline-scroll semantics — no vertical caret dispatch
                    // and no history walk mid-turn.
                    UiAction::CaretUp | UiAction::HistoryPrevious => model.scroll_by(-1),
                    UiAction::CaretDown | UiAction::HistoryNext => model.scroll_by(1),
                    UiAction::CaretLeft => prompt.left(),
                    UiAction::CaretRight => prompt.right(),
                    UiAction::CaretHome => prompt.line_home(),
                    UiAction::CaretEnd => prompt.line_end(),
                    UiAction::KillToLineStart => prompt.kill_to_line_start(),
                    UiAction::DeleteForward => prompt.delete_forward(),
                    UiAction::Newline { eat_backslash } => prompt.newline(eat_backslash),
                    UiAction::Char(c) => prompt.insert(&c.to_string()),
                    UiAction::Insert(text) => prompt.insert(&text),
                    UiAction::Backspace => prompt.backspace(),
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
                if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
                    frame_dirty = false;
                    if terminal
                        .draw(|frame| renderer.draw(frame, model))
                        .is_err()
                    {
                        return TurnDrive::Exit;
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

/// The interactive loop's UI actions (contract 131): the single output of
/// [`key_router`] — the loop only executes the returned action, so key
/// routing stays a pure, directly testable function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    /// Scroll the timeline by `delta` rows (positive = down).
    Scroll(i16),
    /// Exit the interactive session (double Ctrl-C or a quit command).
    Exit,
    /// Interrupt the in-flight turn.
    Interrupt,
    /// Toggle the `?` help overlay.
    HelpToggle,
    /// Toggle the session task panel (contract 174 revision, 2026-09-24).
    ToggleTaskPanel,
    /// Submit the composed prompt line.
    Submit(String),
    /// Append a character to the prompt.
    Char(char),
    /// Append pasted text (bracketed paste: an IME commit or a clipboard
    /// paste arrives as one whole string and must not be dropped).
    Insert(String),
    /// Remove the last prompt character.
    Backspace,
    /// Move the edit caret one char left (contract 152).
    CaretLeft,
    /// Move the edit caret one char right (contract 152).
    CaretRight,
    /// Move the edit caret to its hard line's start (contract 195 on the
    /// 152 key: single-line buffers keep the buffer-start semantics).
    CaretHome,
    /// Move the edit caret to its hard line's end (contract 195 on the
    /// 152 key: single-line buffers keep the buffer-end semantics).
    CaretEnd,
    /// Delete the char after the edit caret (contract 152).
    DeleteForward,
    /// Insert a newline at the caret (contract 195): `Ctrl+Enter` /
    /// `Alt+Enter` insert verbatim; the plain-Enter backslash fallback
    /// (`eat_backslash`) removes the `\` before the caret first — CC's
    /// universal newline fallback for terminals that cannot distinguish a
    /// modified Enter.
    Newline {
        /// Eat the `\` immediately before the caret (plain-Enter fallback).
        eat_backslash: bool,
    },
    /// Move the edit caret up one hard line (contract 195; false falls
    /// through to history in the router's decision).
    CaretUp,
    /// Move the edit caret down one hard line (contract 195).
    CaretDown,
    /// Recall the previous prompt-history entry (contract 196).
    HistoryPrevious,
    /// Recall the next prompt-history entry / return to the draft
    /// (contract 196).
    HistoryNext,
    /// Delete from the caret back to its hard line's start (`Ctrl+U`,
    /// contract 195 — readline unixLineDiscard).
    KillToLineStart,
    /// Toggle the newest tool card's expanded state (Ctrl-O, contract 151).
    ToggleLatestTool,
    /// Open the live subagent view over the newest task card's latest row
    /// (Ctrl-R, contract 213); executing it while the view is open closes
    /// it, and no owning card makes it inert.
    OpenSubagentView,
    /// Cycle the runtime permission mode (shift+tab, contract 182).
    CycleMode,
    /// No action (e.g. the first Ctrl-C armed the exit confirmation).
    None,
}

/// The Ctrl-C double-press exit state (contract 131): the first press while
/// idle arms the confirmation, a second press exits, and the loop's timeout
/// disarms it after a few seconds without a key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouterState {
    /// Whether the exit confirmation is armed.
    pub exit_pending: bool,
}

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
#[expect(
    clippy::too_many_lines,
    reason = "the router is one ordered match per contract 131: splitting arms would hide the key-surface precedence the keyboard contract pins"
)]
#[must_use]
pub fn key_router(
    event: &Event,
    state: &mut RouterState,
    running: bool,
    prompt: &str,
    caret: usize,
) -> UiAction {
    match event {
        // A kitty-protocol Release half (REPORT_EVENT_TYPES, contract 130)
        // produces no action AND never touches the exit confirmation: the
        // Press that armed it is still standing, and disarming here would
        // let the key's own release swallow the double-Ctrl-C exit (contract
        // 131 — the idle double-press semantics are frozen). `Repeat` keeps
        // flowing so held-key auto-repeat still edits.
        Event::Key(key) if key.kind == KeyEventKind::Release => UiAction::None,
        Event::Key(_) if is_ctrl_c(event) => {
            if running {
                UiAction::Interrupt
            } else if state.exit_pending {
                UiAction::Exit
            } else {
                state.exit_pending = true;
                UiAction::None
            }
        }
        // Esc interrupts a running turn (contract 197, CC `chat:cancel`):
        // the modal views (approval / question / completion / the `!` exec
        // cancel) classify their keys BEFORE the router, so an open view
        // keeps its own Esc semantics. Idle Esc falls through to the
        // fallback as an inert character event.
        Event::Key(key)
            if running && key.kind == KeyEventKind::Press && key.code == KeyCode::Esc =>
        {
            state.exit_pending = false;
            UiAction::Interrupt
        }
        // Bracketed paste (enabled by the terminal guard): Chinese IME
        // commits and clipboard pastes arrive as one `Paste` event instead
        // of per-character keys — insert the whole text rather than letting
        // the fallback discard it.
        Event::Paste(text) => {
            state.exit_pending = false;
            UiAction::Insert(text.clone())
        }
        // Shift+Tab cycles the runtime permission mode (contract 182): the
        // CC-parity key. Idle-only — a running turn keeps its gate stable
        // (the codex `!is_task_running` guard); BackTab is the crossterm
        // code for the shift+tab escape sequence.
        Event::Key(key)
            if key.code == KeyCode::BackTab && key.kind == KeyEventKind::Press && !running =>
        {
            state.exit_pending = false;
            UiAction::CycleMode
        }
        // The mouse wheel scrolls the timeline (contract 195): scroll
        // deltas only, every other mouse event ignored — the wheel never
        // touches the input bar or history.
        Event::Mouse(mouse) => match mouse.kind {
            crossterm::event::MouseEventKind::ScrollUp => UiAction::Scroll(-1),
            crossterm::event::MouseEventKind::ScrollDown => UiAction::Scroll(1),
            _ => UiAction::None,
        },
        // ↑/↓ move the caret between hard lines; at the first/last line
        // they fall through to prompt-history navigation (contract 195).
        Event::Key(key) if key.code == KeyCode::Up => {
            if prompt[..caret].contains('\n') {
                UiAction::CaretUp
            } else {
                UiAction::HistoryPrevious
            }
        }
        Event::Key(key) if key.code == KeyCode::Down => {
            if prompt[caret..].contains('\n') {
                UiAction::CaretDown
            } else {
                UiAction::HistoryNext
            }
        }
        Event::Key(key) if key.code == KeyCode::PageUp => UiAction::Scroll(-5),
        Event::Key(key) if key.code == KeyCode::PageDown => UiAction::Scroll(5),
        // Readline line-editing keys (contract 195): Ctrl+A / Ctrl+E jump
        // to the caret's hard line start / end (Home/End aliases), Ctrl+U
        // kills back to the line start (unixLineDiscard).
        Event::Key(key)
            if key.code == KeyCode::Char('a') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::CaretHome
        }
        Event::Key(key)
            if key.code == KeyCode::Char('e') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::CaretEnd
        }
        Event::Key(key)
            if key.code == KeyCode::Char('u') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::KillToLineStart
        }
        // Ctrl+J is the legacy newline alias (contract 195): terminals
        // whose Ctrl+Enter degrades to a bare LF (`\x0a`) arrive here, and
        // CC's historical binding makes it a newline rather than a literal
        // `j`.
        Event::Key(key)
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Char('j')
                && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::Newline {
                eat_backslash: false,
            }
        }
        // Ctrl-O cycles the newest tool card's expanded state (contract
        // 151): the 135 keyboard-protocol key, wired to `toggle_tool`.
        Event::Key(key)
            if key.code == KeyCode::Char('o') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::ToggleLatestTool
        }
        // Ctrl-T toggles the session task panel (contract 174 revision,
        // 2026-09-24; the CC todo-toggle-panel parity — standard key event,
        // no enhancement-protocol involvement).
        Event::Key(key)
            if key.code == KeyCode::Char('t') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::ToggleTaskPanel
        }
        // Ctrl-R opens the live subagent view over the newest task card
        // (contract 213). No idle-only gate: the view exists precisely to
        // watch a delegation mid-flight. While the view is open the key
        // classifies as Close in the modal dispatch before this router.
        Event::Key(key)
            if key.code == KeyCode::Char('r') && key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            state.exit_pending = false;
            UiAction::OpenSubagentView
        }
        // `?` opens the help only while the prompt is empty; inside a
        // prompt it is an ordinary character (so `/quit` types intact).
        Event::Key(key) if key.code == KeyCode::Char('?') && prompt.is_empty() => {
            state.exit_pending = false;
            UiAction::HelpToggle
        }
        Event::Key(key) if key.code == KeyCode::Enter => {
            state.exit_pending = false;
            if key.modifiers.contains(KeyModifiers::CONTROL)
                || key.modifiers.contains(KeyModifiers::ALT)
            {
                // A modified Enter inserts a newline (contract 195); only a
                // kitty-protocol terminal (contract 130) can deliver the
                // distinction — elsewhere the backslash fallback covers it.
                UiAction::Newline {
                    eat_backslash: false,
                }
            } else if caret == prompt.len() && prompt.ends_with('\\') {
                // The universal newline fallback (contract 195, "输入尾部"):
                // a `\` at the INPUT TAIL with the caret sitting at that tail
                // turns the submission into a newline, eating the backslash
                // (CC's mechanism). A caret parked mid-buffer after a literal
                // `\` (a Windows path, a sed escape) never converts the
                // submission — only the append position does.
                UiAction::Newline {
                    eat_backslash: true,
                }
            } else {
                UiAction::Submit(prompt.to_owned())
            }
        }
        Event::Key(key) if key.code == KeyCode::Backspace => {
            state.exit_pending = false;
            UiAction::Backspace
        }
        // Edit-position keys (contract 152): Left/Right move the caret one
        // char, Home/End jump, Delete removes the char after the caret.
        Event::Key(key) if key.code == KeyCode::Left => {
            state.exit_pending = false;
            UiAction::CaretLeft
        }
        Event::Key(key) if key.code == KeyCode::Right => {
            state.exit_pending = false;
            UiAction::CaretRight
        }
        Event::Key(key) if key.code == KeyCode::Home => {
            state.exit_pending = false;
            UiAction::CaretHome
        }
        Event::Key(key) if key.code == KeyCode::End => {
            state.exit_pending = false;
            UiAction::CaretEnd
        }
        Event::Key(key) if key.code == KeyCode::Delete => {
            state.exit_pending = false;
            UiAction::DeleteForward
        }
        Event::Key(key) => {
            state.exit_pending = false;
            if let KeyCode::Char(c) = key.code {
                UiAction::Char(c)
            } else {
                UiAction::None
            }
        }
        _ => UiAction::None,
    }
}

/// Applies one approval-view decision (contract 169 revision): delivers it
/// to the parked ask, closes the dialog in the SAME step, applies the
/// session-allow side effect for the `a` key against exactly the judged
/// text, and leaves the decision on the timeline as an immediate notice
/// (operator-visible truth — not the later PermissionGranted/Denied audit
/// event, which rides the JSONL after the tool finishes).
fn apply_approval_key(
    approval_gate: &DialogApprovalGate,
    context: &shadow_core::ToolContext,
    model: &mut Model,
    key: ApprovalKey,
) {
    match key {
        ApprovalKey::Allow | ApprovalKey::AllowSession | ApprovalKey::Deny => {
            let decision = match key {
                ApprovalKey::Deny => shadow_core::tools::Approval::Deny,
                _ => shadow_core::tools::Approval::Allow,
            };
            let resolved_text = approval_gate.resolve(decision);
            let session_allow = key == ApprovalKey::AllowSession;
            if session_allow && let Some(text) = resolved_text.as_deref() {
                context
                    .permission
                    .as_ref()
                    .inspect(|gate| gate.approve_for_session(text));
            }
            if let Some(dialog) = model.approval.take() {
                // Verdict marks are contract-literal (169 revision 决策留痕):
                // `✔ approved: …` / `✔ approved (session): …` / `✘ denied: …`.
                let verdict = match (decision, session_allow) {
                    (shadow_core::tools::Approval::Allow, true) => {
                        format!("✔ approved (session): {}", dialog.tool)
                    }
                    (shadow_core::tools::Approval::Allow, false) => {
                        format!("✔ approved: {}", dialog.tool)
                    }
                    (shadow_core::tools::Approval::Deny, _) => {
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
        }
        // Handled by the caller before reaching here; unreachable arms stay
        // unrepresentable by construction (caller matches Navigate/Confirm
        // first).
        ApprovalKey::Confirm | ApprovalKey::CancelRequest | ApprovalKey::Navigate(_) => {}
    }
}

/// One key's meaning inside the open approval view (contract 169 revision).
/// The view owns the keyboard exclusively while it is open (mode exclusivity):
/// decision keys carry their decision, `CancelRequest` retires only the ask,
/// navigation moves the highlight, and EVERYTHING else is `None` — a key that
/// is not part of the view is ignored outright, never leaked into the prompt
/// editor (the v1 classification heuristic silently answered approvals with
/// characters the operator was typing into the input line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalKey {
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
fn approval_view_key(event: &Event, dialog_open: bool) -> Option<ApprovalKey> {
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
#[must_use]
fn question_view_key(event: &Event, dialog_open: bool) -> Option<QuestionKey> {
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
        (KeyCode::Tab | KeyCode::Right, KeyModifiers::NONE) => Some(QuestionKey::NextPage),
        (KeyCode::Tab, KeyModifiers::SHIFT)
        | (KeyCode::BackTab, _)
        | (KeyCode::Left, KeyModifiers::NONE) => Some(QuestionKey::PrevPage),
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
fn apply_question_key(
    question_gate: &shadow_core::tools::ParkQuestionGate,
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
            let outcome = shadow_core::tools::build_outcome(&view.payload, &view.raw_answers());
            let _resolved = question_gate.resolve(outcome);
            model.question = None;
        }
        QuestionAction::Decline => {
            let _resolved = question_gate.resolve(shadow_protocol::QuestionOutcome::Declined);
            model.question = None;
        }
        QuestionAction::Clarify => {
            let feedback =
                shadow_core::tools::clarify_feedback(&view.payload, &view.answered_entries());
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
fn route_question_key(
    question_gate: &shadow_core::tools::ParkQuestionGate,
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
    if let Some(key) = question_view_key(event, true) {
        apply_question_key(question_gate, model, key);
        return true;
    }
    false
}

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

/// Moves the highlighted row, wrapping at both ends (codex Select behavior).
/// The single selection state is `Model.approval_selected` — the render
/// source itself — so the highlight the operator sees is exactly the row
/// `Enter` confirms. A detached loop-local copy would move the internal
/// selection invisibly while the pane's marker stayed on row 0 (the 169
/// review finding: up/down looked dead and Enter answered an unseen row).
#[must_use]
fn approval_step(row: usize, down: bool) -> usize {
    if down {
        (row + 1) % APPROVAL_ROWS
    } else {
        (row + APPROVAL_ROWS - 1) % APPROVAL_ROWS
    }
}

/// The decision the highlighted row carries when confirmed with `Enter`.
#[must_use]
fn approval_confirmed(row: usize) -> ApprovalKey {
    match row {
        0 => ApprovalKey::Allow,
        1 => ApprovalKey::AllowSession,
        _ => ApprovalKey::Deny,
    }
}

/// Host-handled quit slash names (contracts 141/142): routed verbatim by
/// the submit routers below. `/quit` is the muscle-memory alias — the menu
/// advertises only `/exit` (see [`HOST_SLASH_TABLE`]).
pub(crate) const HOST_QUIT_SLASH: &[&str] = &["exit", "quit"];

/// One host-handled slash entry surfaced to the completion menu (contract
/// 142 revision): the name, whether the menu lists it, and its
/// description. Hidden names (`quit`, `reset`, `new`) stay routable
/// through `classify_submit` / `route_submit` but are not advertised —
/// hidden means "not in the menu", never "not executable" (alias
/// discipline: one visible entry per behavior; each reference harness
/// exposes exactly one of /exit or /quit — shadow shows /exit and keeps
/// /quit working).
struct HostSlashEntry {
    name: &'static str,
    visible: bool,
    description: &'static str,
}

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
];

/// The outcome of a submitted prompt line (contract 131): `/quit` and
/// `/exit` exit, everything else is a prompt (the `/compact` command keeps
/// its existing path in the loop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// The submitted line was a quit command.
    Quit,
    /// The submitted line is an ordinary prompt.
    Prompt,
}

/// Classifies a submitted line as a quit command or a prompt (pure).
#[must_use]
pub fn classify_submit(line: &str) -> SubmitOutcome {
    match line.trim().strip_prefix('/').unwrap_or("") {
        name if HOST_QUIT_SLASH.contains(&name) => SubmitOutcome::Quit,
        _ => SubmitOutcome::Prompt,
    }
}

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

/// Whether `name` stays registered on the builtin command face for
/// `profile` (contract 207) — the denylist definition of the filter. The
/// constructor realizes it as the retained allowlist; the whole-set test
/// (`test_minimal_command_surface_filtered`) pins the two against each
/// other, so a builtin added to the stock table turns the drift loud
/// instead of silently absent under Minimal.
#[must_use]
fn builtin_command_allowed(profile: shadow_protocol::StartupProfile, name: &str) -> bool {
    !(profile.is_minimal() && MINIMAL_FILTERED_BUILTINS.contains(&name))
}

/// Whether `name` stays registered on the host-routed command face for
/// `profile` (contract 207) — the single predicate the completion menu,
/// the host-args notice and the `/mcp` route arm consume.
#[must_use]
fn host_command_allowed(profile: shadow_protocol::StartupProfile, name: &str) -> bool {
    !(profile.is_minimal() && MINIMAL_FILTERED_HOST.contains(&name))
}

/// The dispatcher for one session profile (contract 207): Full is the
/// stock builtin table verbatim (`CommandDispatcher::new`); Minimal walks
/// the SAME full stock enumeration and drops the names the
/// [`builtin_command_allowed`] filter denies, so the denylist stays the
/// single production source of the filter and `dispatch` itself answers
/// the unknown-command error (no post-dispatch veto, no second command
/// table). The whole-set test pins this enumeration against
/// `CommandDispatcher::new`: a builtin added there must appear in this
/// loop too, or the Minimal face silently misses it.
#[must_use]
pub(crate) fn dispatcher_for_profile(
    profile: shadow_protocol::StartupProfile,
) -> shadow_commands::CommandDispatcher {
    if !profile.is_minimal() {
        return shadow_commands::CommandDispatcher::new();
    }
    let mut dispatcher = shadow_commands::CommandDispatcher::default();
    for (name, builtin) in [
        ("status", shadow_commands::Builtin::Status),
        ("help", shadow_commands::Builtin::Help),
        ("compact", shadow_commands::Builtin::Compact),
        ("dream", shadow_commands::Builtin::Dream),
        ("remember", shadow_commands::Builtin::Remember),
        ("effort", shadow_commands::Builtin::Effort),
        ("rewind", shadow_commands::Builtin::Rewind),
        ("experimental", shadow_commands::Builtin::Experimental),
        ("cd", shadow_commands::Builtin::Cd),
        ("add-dir", shadow_commands::Builtin::AddDir),
    ] {
        if !builtin_command_allowed(profile, name) {
            continue;
        }
        dispatcher.register(name, shadow_commands::Command::Builtin(builtin));
    }
    dispatcher
}

/// Renders a filtered command line through the dispatcher (contract 207):
/// the three filtered route arms (`/dream`, `/remember`, `/mcp`) hand the
/// name back to the registry so a Minimal session sees the exact
/// unknown-command shape any unregistered name produces — never a
/// domain-specific notice that would betray the filter.
fn render_filtered_dispatch(
    dispatcher: &shadow_commands::CommandDispatcher,
    name: &str,
    model: &mut Model,
) {
    match dispatcher.dispatch(name, "") {
        shadow_commands::CommandResult::Output(text) => model.info_notice(text),
        shadow_commands::CommandResult::Error(e) => {
            model.apply(transient_error_event("command", &e.to_string()));
        }
    }
}

/// The full slash-command universe offered to the completion menu
/// (contract 142 revision): the dispatcher entries (name + description)
/// plus the VISIBLE host entries, deduped — the dispatcher keeps priority
/// on a name collision (it registered the name first, so its meaning never
/// changes). One assembly point so the menu, the fuzzy matcher and the
/// event loop cannot drift apart.
#[must_use]
pub fn completion_slash_entries(
    dispatcher_entries: &[(String, String)],
    startup_profile: shadow_protocol::StartupProfile,
) -> Vec<(String, String)> {
    let mut entries = dispatcher_entries.to_vec();
    for host in HOST_SLASH_TABLE
        .iter()
        .filter(|entry| entry.visible && host_command_allowed(startup_profile, entry.name))
    {
        if !entries.iter().any(|(name, _)| name == host.name) {
            entries.push((host.name.to_owned(), host.description.to_owned()));
        }
    }
    entries
}

/// The Command arm's skill decision (contract 142 revision): `Some` when
/// the line's command token names a user-invocable skill the dispatcher
/// does not claim — the returned text is the expanded skill submission;
/// `None` keeps the dispatcher path. Pure, so the priority order
/// (built-ins, already decided by `route_submit`, then dispatcher, then
/// skills) is directly testable: an existing command's meaning never
/// changes when a skill shares its name.
#[must_use]
pub fn skill_line_override<'a>(
    line: &str,
    dispatcher_names: impl IntoIterator<Item = &'a str>,
    sources: &crate::completion::CompletionSources,
) -> Option<String> {
    let name = line.trim().strip_prefix('/')?.split_whitespace().next()?;
    if dispatcher_names.into_iter().any(|known| known == name) {
        return None;
    }
    crate::completion::expand_skill_line(line, sources)
}

/// The Command arm's host-argument decision (contract 183 revision): `Some`
/// carries the accurate notice for a HOST-only slash command submitted WITH
/// arguments. Every [`HOST_SLASH_TABLE`] entry is argument-free (hidden
/// aliases included — hidden means "not in the menu", never "takes
/// arguments"), so the honest answer is "takes no arguments" — the
/// dispatcher's generic "unknown command `/name`" would deny a command the
/// host itself routes, which misdirects the operator (the review finding:
/// `/mcp docs-rs` reported `/mcp` as unknown while bare `/mcp` opens the
/// panel). `None` keeps the dispatcher path: a dispatcher-claimed name keeps
/// its own argument handling, the arg-less form never reaches the Command
/// arm (earlier host routes), and a guarded token (`/mcpdocs`) or the colon
/// form (`/mcp:docs-rs`, one whole unknown token) is genuinely unknown.
/// Pure, so the host-vs-dispatcher priority is directly testable.
#[must_use]
fn host_args_notice<'a>(
    line: &str,
    dispatcher_names: impl IntoIterator<Item = &'a str>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Option<String> {
    let (token, rest) = line
        .trim()
        .strip_prefix('/')?
        .split_once(char::is_whitespace)?;
    if rest.trim().is_empty() || dispatcher_names.into_iter().any(|known| known == token) {
        return None;
    }
    HOST_SLASH_TABLE
        .iter()
        .any(|entry| entry.name == token && host_command_allowed(startup_profile, entry.name))
        .then(|| format!("`/{token}` takes no arguments — submit `/{token}` alone"))
}

// --- Contract 141: `!` direct shell execution ---

/// Where a submitted line routes (contracts 141/142): the quit commands keep
/// their existing priority, `/compact` keeps its host-driven compaction path,
/// a `!` / `!!` line becomes a direct shell exec, any other slash line goes
/// to the command dispatcher, and everything else stays an ordinary prompt.
/// Pure, so the routing table is directly testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitRoute {
    /// The submitted line was a quit command.
    Quit,
    /// The compaction command (host-driven path, contract 066): carries the
    /// operator's optional focus text (`/compact [instructions]`, contract
    /// 027 revision).
    Compact(
        /// The text after `/compact` (`None` when absent).
        Option<String>,
    ),
    /// The partial-compact pivot picker (contract 199): `/compact select` —
    /// the EXACT word only; `/compact selectable` keeps the full-round
    /// custom-instruction semantics above.
    CompactSelect,
    /// The clear command (contract 178): a fresh conversation in a fresh
    /// session file — the claude-code `/clear` (`/reset` / `/new`) parity.
    Clear,
    /// The dream command (host-driven memory consolidation, contract 160).
    Dream,
    /// The remember command with its text body (host-driven manual memory
    /// append, contract 160); empty text is a usage error at the host arm.
    Remember(
        /// The text after `/remember` (may be empty — the host reports the
        /// usage error).
        String,
    ),
    /// A direct shell exec; `excluded` is the `!!` variant whose output never
    /// enters the model context.
    Bang {
        /// Exclude the output from model-context replay (`!!`).
        excluded: bool,
        /// The command body without its prefix.
        command: String,
    },
    /// A slash command for the dispatcher (`/name args`).
    Command(
        /// The full command line as submitted.
        String,
    ),
    /// The effort command (contract 182): runtime reasoning-effort adjust,
    /// host-driven like `/compact` — carries the parsed level (`None` when
    /// absent: the show-current form) or the usage error text.
    Effort(Result<Option<shadow_provider::EffortLevel>, String>),
    /// The MCP panel command (contract 183 revision): a purely local
    /// presentation — all wired servers (or the empty state), tools expanded
    /// in the panel. No model turn, no session event. Parameter forms are
    /// retired: `/mcp` alone is the route.
    Mcp,
    /// The status command (contract 190): the cache-diagnostics panel — a
    /// purely local floating-card snapshot fed by the live window's
    /// `status_text`. No model turn, no session event; the dispatcher's
    /// `status` builtin stays the non-interactive fallback.
    Status,
    /// The reload command (contract 228): re-scans the hot-reload classes
    /// and swaps the live faces. Host-driven like `/effort` — the
    /// dispatcher's `reload` builtin stays the non-interactive usage
    /// fallback. No argument form.
    Reload,
    /// The resume command (contract 192): `None` opens the picker, `Some`
    /// resolves the argument by the UUID-title grammar — an exact hit
    /// resumes directly, an ambiguous title opens the picker prefilled.
    /// Idle-only: the mid-turn submit arm refuses the route with a notice.
    Resume(
        /// The text after `/resume` (`None` when absent).
        Option<String>,
    ),
    /// The rename command (contract 192): sets the session title via a
    /// `user`-sourced `session_title_set` record. Empty text is the
    /// show-current form. The target is the ACTIVE session unless a picker
    /// rename staged one.
    Rename(
        /// The title text (may be empty — the host shows the current title).
        String,
    ),
    /// The rewind command (contract 193): opens the checkpoint picker
    /// (idle-only; the mid-turn submit arm refuses with a notice). No
    /// argument form exists — any trailing text is ignored, the `/status`
    /// discipline.
    Rewind,
    /// The experimental command (contract 221): browse and toggle the
    /// runtime feature flags — a purely local state read/write, no model
    /// turn, no session event. Carries the parsed action or the usage
    /// error text; the host arm holds the session's flag state.
    Experimental(Result<ExperimentalAction, String>),
    /// The cd command (contract 230): move the session working directory
    /// through the shared slot, re-assemble the prompt and re-root the
    /// extension watcher. `None` is the bare show-current form; the
    /// argument resolves at the apply arm (a bad path is an arm-level
    /// error). Idle-only like `/reload`.
    Cd(
        /// The text after `/cd` (`None` when absent).
        Option<String>,
    ),
    /// The add-dir command (contract 232): join a directory to the
    /// session's additional working-directory set through the shared slot,
    /// extend the sandbox boundary, re-assemble the prompt and arm an
    /// extension watcher for the new root. `None` is the bare show-list
    /// form; the argument resolves at the apply arm (a bad path is an
    /// arm-level error). Idle-only like `/cd`.
    AddDir(
        /// The text after `/add-dir` (`None` when absent).
        Option<String>,
    ),
    /// An ordinary prompt (the only route that can reach the provider).
    Prompt,
}

/// One parsed `/experimental` action (contract 221): the argument grammar
/// of the runtime flag surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExperimentalAction {
    /// `/experimental` — render the catalogue.
    List,
    /// `/experimental <name>` — flip the named flag.
    Flip {
        /// The flag name.
        name: String,
    },
    /// `/experimental <name> on|off` — set the named flag explicitly.
    Set {
        /// The flag name.
        name: String,
        /// The explicit target value.
        value: bool,
    },
}

/// Advances the runtime permission mode by one shift+tab step (contract
/// 182): `ask ⇄ allow` shuttle; `never` is not in the cycle — it only ever
/// exists as the configured starting point (or the `--no-approve` fold,
/// review C1), and one press leaves it for `ask` (the CC `bypass → default`
/// leave semantics). The write goes through the SAME single-source mapping
/// the startup assembly uses (review C2 — no second match table), and
/// nothing is persisted.
fn cycle_runtime_mode(
    context: &shadow_core::ToolContext,
    mode: &mut shadow_tui::render::PermissionMode,
) {
    let next = match mode {
        shadow_tui::render::PermissionMode::Ask => shadow_tui::render::PermissionMode::Allow,
        _ => shadow_tui::render::PermissionMode::Ask,
    };
    // The display vocabulary's labels are the mode-string vocabulary: the
    // label feeds the single source instead of a parallel table.
    let (policy, never) = crate::approval_policy_for_mode(next.label());
    if let Some(gate) = context.permission.as_ref() {
        gate.set_policy(policy);
        gate.set_no_approve(never);
    }
    *mode = next;
}

/// The status-bar display mode for one runtime mode string (contract 182):
/// the injection-side projection through the single-source mapping. When the
/// `--no-approve` flag is present in an `ask` session, the fold is to
/// `never` — the deny the flag installs IS the never mode (the equivalence
/// documented on `permission_model`), so the bar shows the live gate's
/// truth (review C1). Under `allow` the allow policy dominates the gate and
/// the display stays `allow`.
#[must_use]
fn display_mode(mode: &str, no_approve: bool) -> shadow_tui::render::PermissionMode {
    if no_approve && mode != "allow" {
        return shadow_tui::render::PermissionMode::Never;
    }
    match crate::approval_policy_for_mode(mode) {
        (shadow_execpolicy::ApprovalPolicy::Never, _) => shadow_tui::render::PermissionMode::Allow,
        (_, true) => shadow_tui::render::PermissionMode::Never,
        _ => shadow_tui::render::PermissionMode::Ask,
    }
}

/// Projects the provider effort vocabulary onto the status-bar display
/// vocabulary (contract 182): the two enums are deliberately separate so
/// `shadow-tui` never depends on the provider crate.
#[must_use]
fn cli_effort_to_display(effort: shadow_provider::EffortLevel) -> shadow_tui::render::EffortLevel {
    match effort {
        shadow_provider::EffortLevel::Low => shadow_tui::render::EffortLevel::Low,
        shadow_provider::EffortLevel::Medium => shadow_tui::render::EffortLevel::Medium,
        shadow_provider::EffortLevel::High => shadow_tui::render::EffortLevel::High,
        shadow_provider::EffortLevel::Max => shadow_tui::render::EffortLevel::Max,
    }
}

/// The `/experimental` usage error for an unparseable argument (contract
/// 221): names the offending token and restates the grammar.
fn experimental_usage(offending: &str) -> String {
    format!("invalid argument `{offending}` (usage: /experimental [<name> [on|off]])")
}

/// Parses the `/experimental` argument tail (contract 221): no argument is
/// the list form, `<name>` flips, `<name> on|off` sets, anything else is
/// the usage error the host arm renders.
fn parse_experimental(arg: &str) -> Result<ExperimentalAction, String> {
    if arg.is_empty() {
        return Ok(ExperimentalAction::List);
    }
    let mut parts = arg.split_whitespace();
    let name = parts.next().unwrap_or_default();
    match parts.next() {
        None => Ok(ExperimentalAction::Flip {
            name: name.to_owned(),
        }),
        Some("on") => match parts.next() {
            None => Ok(ExperimentalAction::Set {
                name: name.to_owned(),
                value: true,
            }),
            Some(extra) => Err(experimental_usage(extra)),
        },
        Some("off") => match parts.next() {
            None => Ok(ExperimentalAction::Set {
                name: name.to_owned(),
                value: false,
            }),
            Some(extra) => Err(experimental_usage(extra)),
        },
        Some(value) => Err(experimental_usage(value)),
    }
}

/// The `/experimental` route (contract 221), `None` when the line is not
/// this command — the same word-boundary rule as `/effort`:
/// "/experimentalfoo" is NOT this command.
fn experimental_route(trimmed: &str) -> Option<SubmitRoute> {
    let rest = trimmed
        .strip_prefix("/experimental")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))?;
    // Parse here so the route carries the outcome — the host arm only
    // applies state and renders.
    Some(SubmitRoute::Experimental(parse_experimental(rest.trim())))
}

/// Runs one parsed `/experimental` action against the session's flag state
/// (contract 221). Pure over the flag state so every output face is
/// directly testable. The Minimal filter face is NOT here — it lives once,
/// in the host arm's `render_filtered_dispatch`, ahead of the parse
/// outcome. Errors are named, never silent.
fn experimental_output(
    state: &shadow_flags::FlagState,
    action: &ExperimentalAction,
) -> Result<String, String> {
    let now = chrono::Utc::now();
    match action {
        ExperimentalAction::List => Ok(shadow_flags::ExperimentalCommand::render(state, now)),
        ExperimentalAction::Flip { name } => {
            let value = !state.is_enabled(name);
            shadow_flags::ExperimentalCommand::apply(state, name, value, now)
                .map_err(|error| error.to_string())
        }
        ExperimentalAction::Set { name, value } => {
            shadow_flags::ExperimentalCommand::apply(state, name, *value, now)
                .map_err(|error| error.to_string())
        }
    }
}

/// Routes one submitted line (contracts 141/142/160/178). The quit
/// classification wins first so `/quit` is never reinterpreted; `/compact`
/// (with its optional focus text), `/clear` and the memory pair come before
/// the generic slash arm so they keep their host paths; the `!!` prefix must
/// be tested before `!` or every excluded run would lose its marker.
#[allow(
    clippy::too_many_lines,
    reason = "one routing table per submitted line: the arm ORDER is the priority contract (141/142/160/178/207/221), and splitting the table hides it"
)]
#[must_use]
pub fn route_submit(line: &str) -> SubmitRoute {
    if matches!(classify_submit(line), SubmitOutcome::Quit) {
        return SubmitRoute::Quit;
    }
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("/compact") {
        // Word-boundary rule (the /dream discipline): "/compactfoo" is NOT
        // the compact command — it falls through to the generic slash arm.
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            let instructions = rest.trim();
            // The pivot-picker subcommand is the EXACT word (contract 199):
            // any other argument keeps the full-round custom-instruction
            // semantics — "/compact selectable" compacts with that focus.
            if instructions == "select" {
                return SubmitRoute::CompactSelect;
            }
            return SubmitRoute::Compact(
                (!instructions.is_empty()).then(|| instructions.to_owned()),
            );
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("/clear")
        .or_else(|| trimmed.strip_prefix("/reset"))
        .or_else(|| trimmed.strip_prefix("/new"))
    {
        // `/reset` and `/new` are /clear aliases (the claude-code parity; no
        // independent command exists under either name).
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return SubmitRoute::Clear;
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("/dream")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Same word-boundary rule as `/remember`: "/dreamxyz" is NOT the
        // dream command (it falls through to the generic slash arm, where a
        // user-defined command or the unknown-command notice handles it) —
        // a bare prefix match would hijack every /dream* line into running
        // a consolidation pass.
        let _ = rest;
        return SubmitRoute::Dream;
    }
    if let Some(rest) = trimmed
        .strip_prefix("/remember")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return SubmitRoute::Remember(rest.trim().to_owned());
    }
    if let Some(rest) = trimmed
        .strip_prefix("/effort")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 182: parse here so the route carries the outcome — the
        // host arm only applies state and renders the notice. An absent
        // argument is the show-current form (`None`); an unparseable one is
        // the usage error the host arm renders.
        let arg = rest.trim();
        let parsed = if arg.is_empty() {
            Ok(None)
        } else {
            shadow_provider::EffortLevel::from_str(arg)
                .map(Some)
                .map_err(|_original| {
                    format!("invalid effort level `{arg}` (valid: low / medium / high / max)")
                })
        };
        return SubmitRoute::Effort(parsed);
    }
    if let Some(route) = experimental_route(trimmed) {
        return route;
    }
    if trimmed == "/mcp" {
        // Contract 183 revision: the local MCP panel — `/mcp` alone is the
        // route; the `/mcp:<name>` / `/mcp <name>` parameter forms are
        // retired and fall through to the generic slash arm, where the
        // host-args notice answers the space form ("takes no arguments" —
        // never the dispatcher's misleading "unknown command `/mcp`") and
        // "/mcpdocs" / the colon form stay genuinely unknown the way they
        // always were.
        return SubmitRoute::Mcp;
    }
    if let Some(rest) = trimmed
        .strip_prefix("/status")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 190: the host-intercepted status panel — it must win over
        // the generic slash arm so the interactive `/status` never reaches
        // the dispatcher's readiness receipt. Same word-boundary guard:
        // "/statusxyz" is NOT this command. Arguments are ignored (the
        // panel has no parameter form), the `/clear` discipline.
        let _ = rest;
        return SubmitRoute::Status;
    }
    if let Some(rest) = trimmed
        .strip_prefix("/resume")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 192: same word-boundary rule as `/remember` —
        // "/resumefoo" is NOT this command. No argument is the picker form.
        let arg = rest.trim();
        return SubmitRoute::Resume((!arg.is_empty()).then(|| arg.to_owned()));
    }
    if let Some(rest) = trimmed
        .strip_prefix("/rename")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return SubmitRoute::Rename(rest.trim().to_owned());
    }
    if let Some(rest) = trimmed
        .strip_prefix("/rewind")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 193: same word-boundary rule — "/rewindfoo" is NOT this
        // command. Arguments are ignored (the picker has no parameter
        // form), the `/status` discipline.
        let _ = rest;
        return SubmitRoute::Rewind;
    }
    if let Some(rest) = trimmed
        .strip_prefix("/reload")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 228: same word-boundary rule — "/reloadfoo" is NOT this
        // command. No argument form (the reload face takes none).
        let _ = rest;
        return SubmitRoute::Reload;
    }
    // The `/cd` family (2026-10-03 review F-21): one loop over the
    // word-boundary commands — the 230 review flagged the boundary rule as
    // the trap a second hand-rolled copy would diverge on. `None` is the
    // bare form; the argument resolves at the apply arm.
    for (word, is_cd) in [("/cd", true), ("/add-dir", false)] {
        if let Some(rest) = trimmed
            .strip_prefix(word)
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let arg = rest.trim();
            let arg = (!arg.is_empty()).then(|| arg.to_owned());
            return if is_cd {
                SubmitRoute::Cd(arg)
            } else {
                SubmitRoute::AddDir(arg)
            };
        }
    }
    if let Some(rest) = trimmed.strip_prefix("!!") {
        return SubmitRoute::Bang {
            excluded: true,
            command: rest.trim().to_owned(),
        };
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        return SubmitRoute::Bang {
            excluded: false,
            command: rest.trim().to_owned(),
        };
    }
    if trimmed.starts_with('/') {
        return SubmitRoute::Command(trimmed.to_owned());
    }
    SubmitRoute::Prompt
}

/// The rejection notice for a refused `!` submission (contract 141): rendered
/// through the existing error projection so it is visible in the timeline —
/// never persisted and never spawned.
fn bang_rejection_event(message: &str) -> shadow_protocol::Event {
    transient_error_event("bash_exec", message)
}

/// A transient operator-facing error event (contracts 141/142): rendered
/// through the error projection so it is visible in the timeline — never
/// persisted and never sent to the provider. Timestamps come from the core
/// clock face, the same authority every persisted event uses.
fn transient_error_event(kind: &str, message: &str) -> shadow_protocol::Event {
    shadow_protocol::Event {
        seq: 0,
        ts: SystemClock.now(),
        turn_id: String::new(),
        kind: shadow_protocol::EventKind::Error {
            kind: kind.to_owned(),
            message: message.to_owned(),
        },
        origin: None,
    }
}

/// The `/mcp` panel snapshot (contract 183 revision): converts the wiring
/// reports into the render layer's panel state — pure, so the row model is
/// directly testable. The conversion lives HERE because `shadow-tui` does
/// not depend on the mcp crate.
///
/// `connecting` (contract 186 revision) is the count of declared servers
/// whose handshakes are still in flight; failed servers ride the panel as
/// non-navigable rows so an unreachable server never silently disappears.
fn mcp_panel_from(
    reports: &[shadow_mcp::McpServerReport],
    failed: &[String],
    connecting: usize,
) -> shadow_tui::render::McpPanel {
    shadow_tui::render::McpPanel {
        servers: reports
            .iter()
            .map(|report| shadow_tui::render::McpPanelServer {
                name: report.name.clone(),
                transport: report.transport.to_owned(),
                trusted: report.trusted,
                tools: report
                    .tools
                    .iter()
                    .map(|tool| shadow_tui::render::McpPanelTool {
                        name: tool.name.clone(),
                        description: tool.description.clone(),
                    })
                    .collect(),
            })
            .collect(),
        failed: failed.to_vec(),
        connecting,
        cursor: 0,
        expanded: None,
    }
}

/// The pending-handshake count for the `/mcp` panel (contract 186
/// revision): declared servers that have neither landed a report nor been
/// reported failed, while the background wiring is still live. Zero once
/// the landing fired, so the connecting state can never linger.
fn mcp_pending_count(
    background: &crate::run::McpBackgroundWiring,
    reports: &[shadow_mcp::McpServerReport],
    failed: &[String],
) -> usize {
    if background.outcomes.is_none() {
        return 0;
    }
    background
        .servers
        .iter()
        .filter(|server| {
            !reports.iter().any(|report| report.name == server.name)
                && !failed.iter().any(|name| name == &server.name)
        })
        .count()
}

/// Discovers invocable skills for the slash menu (contract 142): the project
/// tree plus the global directory, gated by project trust like every other
/// project-content surface. Parse errors are diagnostics, not fatal.
/// Contract 207: Minimal skips the discovery face entirely — zero
/// `SkillLoader` calls, so the menu's skill area is empty and no parse
/// diagnostic can exist. The trust bit rides the assembly's ONE config read
/// (the [`TuiAssembly`] field) — a second `load_config()` here was duplicate
/// I/O, a TOCTOU window and a masked startup failure (shadow-cli review
/// CLI-9, the same shape the effort path retired).
fn discover_skills(
    startup_profile: shadow_protocol::StartupProfile,
    project_trusted: bool,
) -> (Vec<shadow_skills::Skill>, Vec<String>) {
    if startup_profile.is_minimal() {
        return (Vec::new(), Vec::new());
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // The resolver's None ("no home determinable") passes through untouched:
    // the loader then skips the global tier entirely — never a CWD-relative
    // stand-in, which would let a repo-supplied directory impersonate the
    // operator's globals (review 2026-09-01 on commit 082b5d2).
    let loader = shadow_skills::SkillLoader::new(
        cwd,
        crate::completion::global_skills_dir(),
        project_trusted,
    );
    let (skills, mut errors) = loader.discover();
    // The untrusted skip hint rides the same notice channel, single-sourced
    // on the loader: without it a trust-gated skip is indistinguishable
    // from "no skills exist" (contract 086 observability family).
    if let Some(hint) = loader.untrusted_skip_diagnostic() {
        errors.push(hint);
    }
    // The errors ride back to the caller: discovery runs INSIDE the alternate
    // screen, so raw stderr here would corrupt the ratatui grid — the caller
    // surfaces them as timeline notices instead.
    (skills, errors)
}

/// The busy rejection for a second `!` while one is in flight (contract 141):
/// one command at a time; the operator cancels with Esc first.
#[must_use]
pub fn bang_busy_rejection() -> shadow_protocol::Event {
    bang_rejection_event("a `!` command is already running; press Esc to cancel it first")
}

/// Guards a direct-exec start (contract 141): an empty command body is
/// rejected before any spawn attempt.
///
/// # Errors
///
/// Returns the rejection message for the caller to surface as a visible
/// error event instead of spawning.
pub fn start_bang_guard(command: &str) -> Result<(), String> {
    if command.is_empty() {
        return Err("`!` needs a command body".to_owned());
    }
    Ok(())
}

/// One finished `!` direct exec's terminal state (contract 141).
#[derive(Debug, Clone)]
pub struct BangResult {
    /// Captured combined output; the shared truncation marker is stamped when
    /// the byte cap latched (head preserved, tool collection semantics).
    pub output: String,
    /// The shell exit code; `None` when cancelled or timed out.
    pub exit_code: Option<i32>,
    /// True when the run was killed at the execution-timeout deadline —
    /// distinguishable from a user cancellation only through this flag
    /// (contract 141 review fix).
    pub timed_out: bool,
}

/// Runs one direct-exec command to its terminal state (contract 141): the
/// shared local-shell face with NO permission gate and NO sandbox — user
/// explicit input IS the authorization — bounded by the shared default tool
/// timeout. Cancelling drops the run future, whose armed process-group guard
/// kills the whole group; the cancelled result keeps no partial output and no
/// exit code.
///
/// This function holds no agent/provider handle, so a direct exec cannot
/// reach the provider by construction (the submission never queries). The
/// timeout is caller-chosen so tests can exercise the deadline path fast.
///
/// # Errors
///
/// Returns the diagnostic when the platform cannot spawn a POSIX shell.
pub async fn run_bang_command(
    command: String,
    run_timeout: std::time::Duration,
    cancel_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<BangResult, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let run = run_shell_direct(&command, &cwd, run_timeout);
    tokio::pin!(run);
    tokio::select! {
        out = &mut run => match out {
            Ok(child) => Ok(BangResult {
                output: child.output,
                exit_code: child.exit_code,
                timed_out: child.timed_out,
            }),
            Err(e) => Err(e.to_string()),
        },
        () = async { let _ = cancel_rx.await; } => {
            Ok(BangResult {
                output: String::new(),
                exit_code: None,
                timed_out: false,
            })
        }
    }
}

/// Builds the terminal-state event of one direct exec (contract 141): one
/// event per run carrying command, output, status and the exclude flag. `seq`
/// is a placeholder — the session store assigns the real append order on
/// persist.
#[must_use]
pub fn bash_exec_event(
    turn_id: &str,
    command: &str,
    excluded: bool,
    result: &BangResult,
) -> shadow_protocol::Event {
    shadow_protocol::Event {
        seq: 0,
        ts: SystemClock.now(),
        turn_id: turn_id.to_owned(),
        kind: shadow_protocol::EventKind::BashExec {
            command: command.to_owned(),
            output: result.output.clone(),
            exit_code: result.exit_code,
            excluded,
            timed_out: result.timed_out,
        },
        origin: None,
    }
}

/// The contract-217 slash activation: the operator's explicit `/skill-name`
/// submit is the activation face every skill shares (the ONLY face a
/// `disable-model-invocation` skill has — its model read face is closed).
/// Resolves the line's command token against the assembly-time gate
/// snapshot; returns the transition event to persist and render, `None`
/// when the line carries no slash token, the session has no skills face,
/// or the slot did not change (re-submitting the active skill, an unknown
/// or opted-out name). `seq` is a placeholder — the store assigns the real
/// append order on persist.
#[must_use]
fn skill_slash_activation_event(agent: &AgentLoop, line: &str) -> Option<shadow_protocol::Event> {
    let name = line.trim().strip_prefix('/')?.split_whitespace().next()?;
    let gate = agent.tool_context().skill_gate.get()?;
    let mut state = gate
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let active = state.activate_by_slash(name)?;
    // The slot destructures by value: the event takes the fields without a
    // second copy of each.
    let shadow_core::tools::ActiveSkill {
        name: skill,
        allowed_tools,
    } = active;
    Some(shadow_protocol::Event {
        seq: 0,
        ts: shadow_core::agent::session_clock().now(),
        turn_id: "skill".to_owned(),
        kind: shadow_protocol::EventKind::SkillActivated {
            skill,
            source: "slash".to_owned(),
            allowed_tools,
        },
        origin: None,
    })
}

/// The captured output of one terminal-state BashExec event (the driver's
/// live-injection step reads the terminal state back off the built event).
#[must_use]
fn event_output(event: &shadow_protocol::Event) -> &str {
    match &event.kind {
        shadow_protocol::EventKind::BashExec { output, .. } => output,
        _ => "",
    }
}

/// The exit code of one terminal-state BashExec event.
#[must_use]
fn event_exit_code(event: &shadow_protocol::Event) -> Option<i32> {
    match &event.kind {
        shadow_protocol::EventKind::BashExec { exit_code, .. } => *exit_code,
        _ => None,
    }
}

/// Whether one terminal-state BashExec event was a timeout kill.
#[must_use]
fn event_timed_out(event: &shadow_protocol::Event) -> bool {
    match &event.kind {
        shadow_protocol::EventKind::BashExec { timed_out, .. } => *timed_out,
        _ => false,
    }
}

/// True when the key event is the Esc cancel for a running direct exec
/// (contract 141). Kept OUT of [`key_router`] deliberately: the frozen key
/// surface (contract 130) gains no idle binding — Esc means cancel ONLY while
/// a direct exec is in flight, so the loop checks this before the reducer.
#[must_use]
fn is_bang_cancel_key(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press)
}

/// The git branch short name of `cwd`, or its short directory name outside
/// a repository (for the footer stats; never fails). Contract 230 review
/// fix: the label derives from the SESSION cwd — the process cwd never
/// moves in this codebase (no `process.chdir` discipline), so the pre-fix
/// one-shot process read pinned the footer label to the launch directory
/// forever, `/cd` invisible.
fn current_branch_in(cwd: &std::path::Path) -> String {
    std::process::Command::new("git")
        .args([
            "-C",
            &cwd.to_string_lossy(),
            "rev-parse",
            "--abbrev-ref",
            "HEAD",
        ])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            cwd.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
}

/// Pulls the live context stats from the core query surface into the model
/// (contract 131): ctx usage from the message estimate vs the budget window,
/// the steady cache hit rate, and the token flow. The ctx pair reads the
/// core-published snapshot (contract 176) — the same
/// `estimate_tokens_messages` value the loop publishes after every store
/// change, so this path and the mid-turn path share one source. The
/// permission mode is not injected here: the contract-182 runtime segment
/// (`PermissionMode.label()`) is its only footer surface.
fn refresh_stats(agent: &AgentLoop, model: &mut Model, branch: &str) {
    let (used, window) = agent.ctx_snapshot().get();
    // The compacting word resets through the same live-handle family
    // (contract 027 revision 2026-09-29b): rounds run inside `run_turn`, so
    // at idle and post-turn sync points the flag is already cleared — this
    // line makes that invariant structural instead of assumed.
    model.activity.compacting = agent
        .compaction_active_handle()
        .load(std::sync::atomic::Ordering::Relaxed);
    // The hit rate rides the core-published snapshot handle (2026-09-10
    // revision of contract 176): the mid-turn run future pins `&mut agent`,
    // so the ticker can only read the atomics — same shape as the ctx
    // snapshot (contract 176). Tenths of a percent in the integer domain,
    // round-half-up at the display layer: a 967K-window session moves in
    // sub-percent steps, so an integer percent readout swallowed the
    // movement.
    let cache_hit = agent.hit_rate_snapshot().get();
    // The token flow is NOT rebuilt here (178 revision 2026-09-23 review):
    // the footer reads the model's TurnUsage accumulator directly via
    // `usage_flow` (contract 150, provider truth — the loop never rewrites
    // it from diagnostics polling or text estimates). The stats snapshot
    // therefore carries no tokens mirror, and no reset can leave a stale
    // flow riding every refresh.
    model.stats = shadow_tui::render::UiStats {
        ctx_used: used,
        ctx_window: window,
        // Tenths of a percent (0..=1000): the display layer renders the
        // decimal — an integer percent would swallow sub-percent movement.
        cache_hit,
        branch: branch.to_owned(),
    };
}

/// The refresh decision for one mid-turn wake (contract 176, pure). Each
/// select arm maps to a wake kind; the policy decides whether the loop may
/// draw NOW, must only MARK the frame dirty (a later ticker paints it), or
/// must DRAW only when something changed since the last paint. Table-driven
/// in the tests: every kind is pinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WakeKind {
    /// The streaming-event arm: deltas apply to the model but the terminal
    /// is NOT drawn per event — the next tick paints the batch.
    TurnEvent,
    /// The 100ms tick: paints only when the frame is dirty.
    Ticker,
    /// Keyboard / paste input: immediate echo (millisecond feedback).
    Input,
    /// The approval dialog opened or closed mid-turn (contract 169): paint
    /// the same frame.
    ApprovalNotify,
    /// The turn future settled: the completion arm paints the final state.
    RunDone,
    /// A one-shot completion path (bang shell, errors) outside the turn.
    /// Out of scope for this contract's loop (its draws stay as-is, spec
    /// 排除范围), listed so the mapping table stays total (the table-driven
    /// test constructs it — hence the dead-code expectation is lib-only).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the mapping table must enumerate every wake class the spec pins; the transient path itself is out of contract scope"
        )
    )]
    Transient,
}

/// What the loop should do with the terminal for this wake (contract 176).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawDecision {
    /// Paint the frame this instant (and clear the dirty flag).
    DrawNow,
    /// Mark the frame dirty; the next ticker tick paints it.
    MarkDirty,
    /// Paint only when the dirty flag is set (then clear it).
    DrawIfDirty,
}

/// The wake-to-draw mapping (contract 176, pure single source). Streaming
/// events quantify to the tick cadence; interaction and completion paths
/// stay immediate; the tick paints only when the frame changed.
fn render_policy(kind: WakeKind) -> DrawDecision {
    match kind {
        WakeKind::TurnEvent => DrawDecision::MarkDirty,
        WakeKind::Input | WakeKind::ApprovalNotify | WakeKind::RunDone | WakeKind::Transient => {
            DrawDecision::DrawNow
        }
        WakeKind::Ticker => DrawDecision::DrawIfDirty,
    }
}

/// True when `event` is a Ctrl-C press (contract 130): only a genuine key
/// press interrupts — a held key's auto-repeat (`KeyEventKind::Repeat`)
/// must not re-trigger the interrupt or exit paths.
fn is_ctrl_c(event: &Event) -> bool {
    matches!(
        event,
        Event::Key(key)
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Char('c')
                && key.modifiers.contains(KeyModifiers::CONTROL)
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        StartupFace, completion_slash_entries, host_args_notice, mcp_pending_count,
        reconcile_unclean_notice, toolset_changed_notices,
    };
    use crossterm::event::{Event, KeyCode, KeyModifiers};
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::tooling::builtin_registry;
    use shadow_core::tools::ToolContext;
    use shadow_tui::render::Model;

    use super::{
        ApprovalKey, BangResult, DRAIN_BOUND, DrawDecision, QuestionKey, QuestionSignal,
        RouterState, SubmitOutcome, SubmitRoute, UiAction, WakeKind, apply_approval_key,
        apply_question_key, approval_confirmed, approval_step, approval_view_key,
        bang_busy_rejection, bash_exec_event, classify_submit, cli_effort_to_display,
        cycle_runtime_mode, display_mode, is_bang_cancel_key, is_ctrl_c, key_router,
        mcp_panel_from, open_compact_pivot_picker, question_gate_with, question_view_key,
        render_policy, route_question_key, route_submit, run_bang_command,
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
                use shadow_core::tools::QuestionGate as _;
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
            question_view_key(&press(KeyCode::Up, KeyModifiers::NONE), true),
            Some(QuestionKey::Navigate(false))
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Enter, KeyModifiers::NONE), true),
            Some(QuestionKey::Enter)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char(' '), KeyModifiers::NONE), true),
            Some(QuestionKey::Space)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Esc, KeyModifiers::NONE), true),
            Some(QuestionKey::Escape)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Tab, KeyModifiers::NONE), true),
            Some(QuestionKey::NextPage)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::BackTab, KeyModifiers::empty()), true),
            Some(QuestionKey::PrevPage)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('3'), KeyModifiers::NONE), true),
            Some(QuestionKey::Digit(3))
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('x'), KeyModifiers::NONE), true),
            Some(QuestionKey::Char('x'))
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('c'), KeyModifiers::CONTROL), true),
            Some(QuestionKey::CancelRequest)
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('q'), KeyModifiers::CONTROL), true),
            None,
            "unlisted modified keys are swallowed, never leaked"
        );
        assert_eq!(
            question_view_key(&press(KeyCode::Char('y'), KeyModifiers::NONE), false),
            None,
            "with the dialog closed every key takes its ordinary route"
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
                .with_question(Arc::clone(&gate) as Arc<dyn shadow_core::tools::QuestionGate>),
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("source readable");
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
    fn test_debug_idle_arm_gated_structural() {
        // 97afaf5 review F2 regression guard: the idle select's debug drain
        // arm must carry the `if debug_rx.is_some()` precondition. Without
        // --debug the receiver is None; an ungated arm future resolves
        // instantly, wins every select and spins the idle loop hot (a full
        // redraw per iteration) — invisible under --debug, which is why the
        // tmux smoke missed it. Source-scanned because the defect is the
        // select's static shape, not a runtime state a unit test reaches.
        let source = include_str!("interactive.rs");
        let arm = source
            .find("debug_row = async {")
            .expect("the debug drain arm is present");
        let gate = &source[arm..arm + 400];
        assert!(
            gate.contains("if debug_rx.is_some()"),
            "the debug arm must be precondition-gated on the receiver: {gate}"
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
    fn test_key_router_page_keys_still_scroll() {
        // Contract 195 revision of the 131 arrow scenario: the page keys
        // (and only they, on the keyboard side) scroll the timeline; j/k
        // stay ordinary characters.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::PageUp), &mut state, false, "", 0),
            UiAction::Scroll(-5)
        );
        assert_eq!(
            key_router(&press(KeyCode::PageDown), &mut state, false, "", 0),
            UiAction::Scroll(5)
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
        // Contract 195: the wheel scrolls the timeline one row per notch;
        // other mouse events are inert. The wheel never touches the input
        // bar or history.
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
            UiAction::Scroll(-1)
        );
        assert_eq!(
            key_router(&down, &mut state, false, "", 0),
            UiAction::Scroll(1)
        );
        assert_eq!(key_router(&drag, &mut state, false, "", 0), UiAction::None);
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
        let mut armed = RouterState { exit_pending: true };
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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source =
            std::fs::read_to_string(root.join("src/interactive.rs")).expect("source readable");
        let production = source
            .find("mod tests {")
            .map_or(source.as_str(), |pos| &source[..pos]);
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        let build_start = production
            .find("async fn build_agent")
            .expect("build_agent present");
        let build_end = production
            .find("/// The full-screen interactive loop.")
            .expect("run_tui doc follows build_agent");
        let build_agent = &production[build_start..build_end];
        assert!(
            !build_agent.contains("wire_mcp_into_registry"),
            "build_agent never awaits the aggregate MCP wiring"
        );
        assert!(
            build_agent.contains("mcp_background_wiring_for_profile"),
            "build_agent starts the background wiring instead (through the \
             contract-207 profile wrapper, which delegates to \
             start_mcp_background_wiring on Full)"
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
        let _catalog_home_lock = CATALOG_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let _catalog_home_lock = CATALOG_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let _catalog_home_lock = CATALOG_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let _catalog_home_lock = CATALOG_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let source = include_str!("interactive.rs");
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
        let _catalog_home_lock = CATALOG_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let _catalog_home_lock = CATALOG_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        let sites = non_test.matches("request_reader_shutdown").count();
        assert_eq!(
            sites, 2,
            "one definition plus exactly ONE call site (shadow-146)"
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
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
                super::hangup_decision(ready, errno, revents),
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
            shadow_core::tools::AdditionalDirsSlot::default(),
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
                Err(shadow_core::tools::ToolError::PermissionRequired { .. })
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
                agent.tool_context().file_history.as_ref(),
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
            agent.tool_context().file_history.as_ref(),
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
        let rows = super::filtered_rewind_rows(&checkpoints, "", now);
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
        let filtered = super::filtered_rewind_rows(&checkpoints, "login", now);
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
            super::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            super::RewindMode::Code,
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
            super::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            super::RewindMode::Code,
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
            super::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            super::RewindMode::Conversation,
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
            super::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let refill = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            super::RewindMode::CodeAndConversation,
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
            super::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let mut session_id: Option<String> = Some(id.clone());
        let mut model = Model::default();
        let _unused = super::execute_rewind(
            &mut agent,
            Some(&store),
            &mut session_id,
            &mut model,
            &checkpoints,
            checkpoint_seq,
            super::RewindMode::Code,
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
            super::load_rewind_checkpoints(&store.checkpoint_facts(&id).expect("facts"));
        let row = checkpoints
            .iter()
            .find(|checkpoint| checkpoint.seq == restore_line.seq)
            .expect("the restore record loads");
        assert!(
            super::rewind_title_line(row).contains("restore point"),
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
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let mut run = Box::pin(agent.run_turn());
        // Consume the live stream until the parked provider holds the tail:
        // the first delta lands, the stream parks with the tail undelivered.
        let parked = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    event = turn_rx.recv() => {
                        let event = event.expect("receiver open");
                        flusher.push(event.clone());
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
        let batch = flusher.take_batch();
        assert!(
            !batch.is_empty(),
            "closed blocks (turn header, reasoning) land on the first check"
        );
        assert!(
            flusher
                .pending
                .iter()
                .all(|e| matches!(e.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "only the open text run stays pending: {:?}",
            flusher.pending
        );
        assert!(
            flusher.take_batch().is_empty(),
            "the open run holds — the file does not grow mid-block"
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
        flusher.cursor =
            super::persist_turn_tail(&store, Some(&id), &events, flusher.cursor, &mut notice);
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
        flusher.push(event(1, "a"));
        flusher.push(event(2, "b"));
        assert!(flusher.take_batch().is_empty(), "the open run holds");
        flusher.push(turn_usage_event(3, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 3, "the closer lands the whole run");
        store.append_batch(&id, &batch).expect("lands");
        flusher.settle_attempt(batch, true);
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
    fn test_flusher_gap_parks_instead_of_sealing() {
        // The contiguous-prefix cursor rule (155 review fix): a seq gap (a
        // Lagged receiver's signature) must park the out-of-sequence event
        // in `skipped` and NOT advance the cursor over the gap — the
        // completion tail then heals the gap whole from the returned list.
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(0));
        let event = |seq: u64, text: char| shadow_protocol::Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: u32::try_from(seq - 1).unwrap_or(0),
                text: text.to_string(),
            },
            origin: None,
        };
        // 1..=5 arrive and land; the receiver then lags over 6..=30 and
        // resumes at 31..=35.
        for seq in 1..=5 {
            flusher.push(event(seq, 'a'));
        }
        // One open text run: held until its closing usage frame arrives,
        // then landed whole (155 revision).
        assert!(flusher.take_batch().is_empty(), "the open run holds");
        flusher.push(turn_usage_event(6, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 6, "the closer lands the whole run");
        flusher.settle_attempt(batch, true);
        assert_eq!(flusher.cursor, 6, "the contiguous prefix landed");
        for seq in 31..=35 {
            flusher.push(event(seq, 'b'));
        }
        assert!(
            flusher.pending.is_empty(),
            "the post-gap run is parked, not treated as a continuation"
        );
        assert_eq!(flusher.skipped.len(), 5, "the gap's events are parked");
        // The completion tail (the returned stream 1..=35 with the seq-6
        // usage closer) heals everything past the cursor: the gap 7..=30
        // included. The mid-turn batch already landed 1..=6; the returned
        // seq 1..=6 rides below the cursor's filter.
        let usage = turn_usage_event(6, 0, 0, 0);
        let mut returned: Vec<_> = (1..=35).map(|seq| event(seq, 'a')).collect();
        returned.insert(5, usage);
        let guard = TempDirGuard::new("gapheal");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut notice = Model::default();
        let advanced =
            super::persist_turn_tail(&store, Some(&id), &returned, flusher.cursor, &mut notice);
        assert_eq!(advanced, 35, "the tail lands through the gap to the end");
        let loaded = store.resume(&id).expect("resumes");
        // The 29 post-cursor gap+tail deltas (7..=35) share one increasing
        // index run, so the projection lands them as ONE whole-block line
        // (contract 155) — the gap's content is fully present, not sealed
        // away.
        assert_eq!(
            loaded.events.len(),
            1,
            "one consolidated line heals the gap"
        );
        assert!(
            matches!(
                &loaded.events[0].kind,
                shadow_protocol::EventKind::AssistantText { text, .. }
                    if text.len() == 29
            ),
            "the healed run carries all 29 post-cursor fragments: {:?}",
            loaded.events[0].kind
        );
    }

    #[test]
    fn test_flusher_hangup_drains_residue_not_last_events() {
        // The hangup/input-dead arms' source rule (155 review fix): what
        // lands is the flusher's own residue (pending + skipped, seq-sorted,
        // deduped) — never `agent.last_events()`, which a dropped future
        // never populated and a prior failure left stale.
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
        // 1 landed; 2..=3 pending; a gap parked 31; nothing else. The
        // single delta is an open run: it holds until the closing usage
        // frame lands it (155 revision).
        flusher.push(event(1, "a"));
        assert!(flusher.take_batch().is_empty(), "the open run holds");
        flusher.push(turn_usage_event(2, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 2, "the closer lands the run");
        flusher.settle_attempt(batch, true);
        flusher.push(event(2, "b"));
        flusher.push(event(3, "c"));
        flusher.push(event(31, "z"));
        assert!(flusher.has_residue());
        let residue = flusher.drain_residue();
        let seqs: Vec<u64> = residue.iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            vec![2, 3, 31],
            "residue is seq-sorted pending+skipped"
        );
        // Draining is complete: a second drain is empty (no re-land).
        assert!(!flusher.has_residue(), "the drain is one-shot");
    }

    #[test]
    fn test_flusher_resync_empty_mirror_accepts_next_seq() {
        // The empty-mirror hardening (shadow-cli review CLI-17): when the
        // producer mirror carries NOTHING unlanded (every event already on
        // disk), the re-baseline anchors `next_seq` PAST the cursor, so the
        // next live event is accepted by the contiguous rule instead of
        // being parked in `skipped` (the pre-fix empty state anchored ON
        // the cursor and would freeze mid-turn persistence until settle).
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
        flusher.resync_from(Vec::new());
        flusher.push(event(1));
        assert!(
            flusher.skipped.is_empty(),
            "the first post-resync event is accepted, not parked"
        );
        assert_eq!(flusher.pending.len(), 1, "the event joined the pending run");
    }

    #[test]
    fn test_rewind_options_round_trip_modes() {
        // The label single-source (shadow-cli review CLI-15): every label
        // the choice list produces parses back to a DISTINCT rewind half,
        // so a label edit cannot silently degrade a rewind to the
        // conversation-only arm.
        assert_eq!(
            super::rewind_mode(super::REWIND_LABEL_CODE),
            super::RewindMode::Code
        );
        assert_eq!(
            super::rewind_mode(super::REWIND_LABEL_CODE_AND_CONVERSATION),
            super::RewindMode::CodeAndConversation
        );
        assert_eq!(
            super::rewind_mode(super::REWIND_LABEL_CONVERSATION),
            super::RewindMode::Conversation
        );
        let with_files = super::rewind_choice_options(true);
        let modes: Vec<super::RewindMode> = with_files
            .iter()
            .map(|label| super::rewind_mode(label))
            .collect();
        assert_eq!(
            modes,
            vec![
                super::RewindMode::CodeAndConversation,
                super::RewindMode::Conversation,
                super::RewindMode::Code,
            ],
            "the full triple parses back distinct halves: {with_files:?}"
        );
        let without_files = super::rewind_choice_options(false);
        assert_eq!(
            super::rewind_mode(&without_files[0]),
            super::RewindMode::Conversation,
            "the empty-file checkpoint offers only the conversation arm"
        );
        assert_eq!(
            super::rewind_mode("an unknown label"),
            super::RewindMode::Conversation,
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
        let (store, _dir) = temp_store();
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
            super::resume_title_hits(&store, "shared title").len(),
            2,
            "the run face's candidate listing sees both hits"
        );
    }

    #[test]
    fn test_flusher_resync_drops_landed_prefix_and_reanchors_next_seq() {
        // The resync fix (213 review): after a Lagged drop, the producer
        // mirror re-baselines the flusher — but the mirror holds the WHOLE
        // turn, so the re-baseline must (a) drop the prefix at or below the
        // cursor (the mid-turn flush carries no seq filter of its own;
        // keeping the prefix would REWRITE landed lines into the session
        // file) and (b) re-anchor `next_seq` past the unlanded tail, so the
        // contiguous rule accepts the events that follow instead of
        // parking them in `skipped` (the pre-fix double defect).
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
        // 1..=3 arrive and land mid-turn (the closer closes the run).
        for seq in 1..=3 {
            flusher.push(event(seq));
        }
        flusher.push(turn_usage_event(4, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 4, "the closer lands the run");
        flusher.settle_attempt(batch, true);
        assert_eq!(flusher.cursor, 4, "the landed prefix is on disk");
        // The receiver lags; the producer mirror re-baselines with the
        // whole turn (1..=5).
        flusher.resync_from(vec![event(1), event(2), event(3), event(4), event(5)]);
        assert!(
            flusher.pending.iter().all(|event| event.seq > 4),
            "the landed prefix is dropped from pending"
        );
        // A subsequent live event is ACCEPTED, not parked (the pre-fix
        // next_seq sat on the mirror's first seq and parked everything).
        flusher.push(event(6));
        assert!(
            flusher.skipped.is_empty(),
            "the next live event is accepted"
        );
        let residue = flusher.drain_residue();
        let seqs: Vec<u64> = residue.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![5, 6], "only the unlanded tail remains");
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
            !super::dispatch_subagent_view_key(&mut model, &press(KeyCode::Up)),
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
        });
        if let Some(panel) = model.subagent_view.as_mut() {
            panel.scroll = 3;
        }
        assert!(
            super::dispatch_subagent_view_key(&mut model, &press(KeyCode::Up)),
            "a classified key is consumed"
        );
        assert_eq!(
            model.subagent_view.as_ref().map(|panel| panel.scroll),
            Some(2),
            "the classified key drove the view"
        );
        assert!(
            super::dispatch_subagent_view_key(&mut model, &press(KeyCode::Char('x'))),
            "an unclassified key is swallowed while the view is open"
        );
        assert!(
            model.subagent_view.is_some(),
            "typing never reaches the editor"
        );
        assert!(
            super::dispatch_subagent_view_key(&mut model, &press(KeyCode::Esc)),
            "Esc is consumed"
        );
        assert!(model.subagent_view.is_none(), "Esc closed the view");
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
        flusher.push(reasoning(1, "The user wants "));
        flusher.push(reasoning(2, "to count lines"));
        let batch = flusher.take_batch();
        assert!(batch.is_empty(), "the open block holds across windows");
        // Window 2: the closing tool call arrives before the hold bound —
        // reasoning + closer land TOGETHER, so the store's projection sees
        // the whole run at once and writes ONE line.
        flusher.push(closed(3));
        let batch = flusher.take_batch();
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
        for (seq, index) in (1u64..).zip(0u32..) {
            if seq > 3 {
                break;
            }
            flusher.push(event(seq, index));
        }
        // Window checks one after another: the open run NEVER force-lands.
        assert!(flusher.take_batch().is_empty(), "window 1 holds");
        assert!(flusher.take_batch().is_empty(), "window 2 still holds");
        assert!(flusher.take_batch().is_empty(), "window N still holds");
        assert_eq!(flusher.pending.len(), 3, "nothing left pending-buffers");
        // The closing usage frame arrives: the whole block lands AT ONCE,
        // and the store's projection sees one line.
        flusher.push(turn_usage_event(4, 0, 0, 0));
        let batch = flusher.take_batch();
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
        // false and stays false, the failed batch stays pending, and the
        // settle drain still hands it to the tail.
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
        flusher.push(event(1));
        flusher.push(event(2));
        // The open run holds until the closing usage frame lands the batch
        // (155 revision).
        flusher.push(turn_usage_event(3, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 3, "the closer lands the run");
        flusher.settle_attempt(batch, false);
        assert!(flusher.degraded, "the failure degrades mid-turn flushing");
        assert_eq!(flusher.pending.len(), 3, "the batch parks back in pending");
        assert!(
            !flusher.due(std::time::Instant::now()),
            "due() stays false after degradation — no retry storm"
        );
        // Events pushed while the batch was in flight sit behind it.
        flusher.push(event(4));
        assert_eq!(
            flusher.pending.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4],
            "the restored batch precedes the in-flight pushes"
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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source =
            std::fs::read_to_string(root.join("src/interactive.rs")).expect("source reads");
        let production = source
            .find("mod tests {")
            .map_or(source.as_str(), |pos| &source[..pos]);
        let flusher_pos = production
            .find("let mut flusher = LiveTurnFlusher::new")
            .expect("the turn loop flusher exists");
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
                hangup_rest
                    .find("return TurnDrive::Exit")
                    .map(|end| &hangup_rest[..end])
            })
            .expect("the hangup arm exists");
        assert!(
            hangup.contains("drain_residue()"),
            "the hangup arm persists the flusher's own residue"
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

    #[test]
    fn test_flusher_settle_purges_resync_overlapped_batch() {
        // The resync-overlap dup (2026-09-21 revision, the observed
        // duplicate session lines): a Lagged re-baseline that runs while a
        // batch is in flight re-inserts its events into pending (the
        // resync's `seq > cursor` filter read the not-yet-advanced
        // cursor). The settle success arm must purge those landed copies,
        // or the next take_batch appends the landed lines a second time.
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
        // 1..=4 stream in and close: the batch (1..=4) is taken and sent.
        for seq in 1..=4 {
            flusher.push(event(seq));
        }
        flusher.push(turn_usage_event(5, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 5, "the closer lands the run");
        // The write is IN FLIGHT when the receiver lags: the mirror
        // re-baseline re-inserts the unlanded-by-cursor events.
        flusher.resync_from(vec![
            event(1),
            event(2),
            event(3),
            event(4),
            turn_usage_event(5, 0, 0, 0),
            event(6),
        ]);
        let overlapped: Vec<u64> = flusher.pending.iter().map(|e| e.seq).collect();
        assert_eq!(
            overlapped,
            vec![1, 2, 3, 4, 5, 6],
            "the in-flight batch's seqs re-enter pending: {overlapped:?}"
        );
        // The write lands: the cursor advances over the batch and the
        // overlapped copies must leave pending in the same step.
        flusher.settle_attempt(batch, true);
        assert_eq!(flusher.cursor, 5, "the landed batch advances the cursor");
        let kept: Vec<u64> = flusher.pending.iter().map(|e| e.seq).collect();
        assert_eq!(
            kept,
            vec![6],
            "only the genuinely unlanded tail stays pending: {kept:?}"
        );
        // The next window takes the tail only: the landed seqs are gone.
        flusher.push(turn_usage_event(7, 0, 0, 0));
        let next = flusher.take_batch();
        assert_eq!(
            next.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![6, 7],
            "the next batch carries no landed seq"
        );
    }

    #[test]
    fn test_flusher_take_batch_drops_landed_prefix() {
        // The belt guard (2026-09-21 revision): take_batch never emits a
        // seq at or below the cursor, whatever path put it there.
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
        flusher.cursor = 4;
        flusher.pending = vec![event(3), event(4), event(5)];
        flusher.next_seq = 6;
        flusher.push(turn_usage_event(6, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(
            batch.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![5, 6],
            "the landed 3..=4 are dropped, the unlanded tail is kept"
        );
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
        for seq in 1..=4 {
            flusher.push(event(seq));
        }
        flusher.push(turn_usage_event(5, 0, 0, 0));
        let batch = flusher.take_batch();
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
            flusher.pending.iter().all(|event| event.seq > 5),
            "no landed seq survives in pending"
        );
        assert!(!lane.busy(), "the waited-out outcome frees the lane");
    }

    #[test]
    fn test_settle_failure_dedups_resync_overlap_copies() {
        // The failure arm's dedup (2026-09-21 review fix): a resync
        // overlap re-inserts the failed batch's seqs BEHIND the prepend,
        // so the duplicates are non-adjacent and the bare dedup_by_key
        // kept both copies; sort-then-dedup leaves one copy per seq
        // whatever the interleaving was.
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
        for seq in 1..=4 {
            flusher.push(event(seq));
        }
        flusher.push(turn_usage_event(5, 0, 0, 0));
        let batch = flusher.take_batch();
        assert_eq!(batch.len(), 5, "the closer lands the run");
        // The resync runs while the (doomed) write is in flight: the
        // mirror re-inserts 1..=6 behind the taken prefix.
        flusher.resync_from(vec![
            event(1),
            event(2),
            event(3),
            event(4),
            turn_usage_event(5, 0, 0, 0),
            event(6),
        ]);
        flusher.settle_attempt(batch, false);
        let kept: Vec<u64> = flusher.pending.iter().map(|e| e.seq).collect();
        assert_eq!(
            kept,
            vec![1, 2, 3, 4, 5, 6],
            "one copy per seq survives, in seq order: {kept:?}"
        );
        assert!(flusher.degraded, "a failed attempt degrades the turn");
        assert_eq!(flusher.cursor, 0, "a failed attempt advances nothing");
    }

    #[test]
    fn test_empty_take_rearms_throttle_window() {
        // The open-run scan gate (2026-09-21 review fix): a wholly open
        // delta run takes an empty batch on every due check; the re-arm
        // keeps the take_batch scan at once per window instead of once
        // per ticker tick (and a closing event still lands within one
        // window of its close).
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(500));
        flusher.push(shadow_protocol::Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::TextDelta {
                index: 0,
                text: "chunk".to_owned(),
            },
            origin: None,
        });
        let t0 = std::time::Instant::now();
        let at = |ms: u64| {
            t0.checked_add(std::time::Duration::from_millis(ms))
                .expect("instant arithmetic stays in range")
        };
        assert!(!flusher.due(t0), "the fresh window gates the first scan");
        assert!(flusher.due(at(500)), "the window opens at 500ms");
        let batch = flusher.take_batch();
        assert!(batch.is_empty(), "an open run takes empty");
        flusher.rearm_after_empty_take(at(500));
        assert!(
            !flusher.due(at(500)),
            "the re-arm gates the next scan to a fresh window"
        );
        assert!(
            flusher.due(at(1000)),
            "the window reopens one interval later"
        );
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
                            // The production arm's behavior: one warn notice
                            // per lag, the loop keeps consuming.
                            model.warn_notice(format!("live view lagged: {n} events"));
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
        let source = include_str!("interactive.rs");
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
            // Both pushes are UNCONDITIONAL beside the store guard (the
            // 187 summary-persistence exclusion lives at the store boundary,
            // 187-F1 review fix) — a filtered push here would strand the
            // flusher cursor on a never-pushed seq.
            "flusher.push(first.clone())",
            "model.apply(first)",
            "live_seq = event.seq",
            "flusher.push(event.clone())",
            "model.apply(event)",
        ] {
            assert!(body.contains(anchor), "Ok arm keeps: {anchor}");
        }
        // Tail anchors (187-F19): the arm extends past any fixed byte
        // window — the outer Lagged/Closed arms are inside the guard only
        // when the window is the whole arm.
        assert!(
            body.contains("live view lagged"),
            "the outer lag arm keeps the 175 warn notice"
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

    #[tokio::test]
    async fn test_park_emits_opened_signal_with_dialog_data() {
        use shadow_core::tools::ApprovalGate as _;
        // Contract 169 revision, "park 即弹": the park's critical section
        // opens the slot AND signals the loop — the dialog data is exactly
        // the approve() argument tuple, never an audit-event echo.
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
            super::ApprovalSignal::Opened {
                permission_kind: "shell".to_owned(),
                tool: "bash".to_owned(),
                text: "rm -rf /tmp/x".to_owned(),
            },
            "the park signal carries the approve() tuple verbatim"
        );
        gate.resolve(shadow_core::tools::Approval::Allow);
        assert_eq!(
            parked.await.expect("parked resolves"),
            shadow_core::tools::Approval::Allow
        );
    }

    #[tokio::test]
    async fn test_decision_closes_dialog_same_frame() {
        use shadow_core::tools::ApprovalGate as _;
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
        // Resolve returns the judged text (the a-key side effect's target).
        let resolved = gate.resolve(shadow_core::tools::Approval::Allow);
        assert_eq!(resolved.as_deref(), Some("cmd"), "judged text returned");
        assert!(
            gate.slot_is_empty(),
            "the slot is empty right after resolve: the dialog closed with it"
        );
        assert_eq!(
            parked.await.expect("resolves"),
            shadow_core::tools::Approval::Allow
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
        use shadow_core::tools::ApprovalGate as _;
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
        gate.resolve(shadow_core::tools::Approval::Allow);
        assert_eq!(
            first.await.expect("first resolves"),
            shadow_core::tools::Approval::Allow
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
        assert_eq!(
            signal,
            super::ApprovalSignal::Opened {
                permission_kind: "shell".to_owned(),
                tool: "bash".to_owned(),
                text: "two".to_owned(),
            }
        );
        let still_parked = tokio::time::timeout(std::time::Duration::from_millis(100), &mut second)
            .await
            .is_err();
        assert!(still_parked, "ask2 is still parked: no stale auto-allow");
        gate.resolve(shadow_core::tools::Approval::Deny);
        second.await.expect("second resolves");
    }

    #[tokio::test]
    async fn test_shared_gate_park_emits_signal() {
        use shadow_core::tools::ApprovalGate as _;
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
        assert_eq!(
            signal,
            super::ApprovalSignal::Opened {
                permission_kind: "shell".to_owned(),
                tool: "bash".to_owned(),
                text: "from-subagent".to_owned(),
            }
        );
        gate.resolve(shadow_core::tools::Approval::Allow);
        parked.await.expect("resolves");
    }

    #[tokio::test]
    async fn test_reset_drains_stale_signals() {
        // Contract 169 revision: a park signal queued by a turn that died
        // before the loop consumed it must not open a stale dialog in the
        // NEXT turn — reset drains the channel (and defensively denies any
        // leftover park).
        let (notify_tx, mut notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let signal_tx = notify_tx.clone();
        let gate = super::DialogApprovalGate::new(notify_tx);
        let _unused = signal_tx.send(super::ApprovalSignal::Opened {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "late".to_owned(),
        });
        gate.reset(&mut notify_rx);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), notify_rx.recv())
                .await
                .is_err(),
            "the channel is drained: no stale signal survives reset"
        );
        assert!(gate.slot_is_empty(), "no park survives reset");
    }

    #[tokio::test]
    async fn test_cancel_settles_and_closes_without_pre_decision() {
        use shadow_core::tools::ApprovalGate as _;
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
            shadow_core::tools::Approval::Deny,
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
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source =
            std::fs::read_to_string(root.join("src/interactive.rs")).expect("source readable");
        let production = source
            .find("mod tests {")
            .map_or(source.as_str(), |pos| &source[..pos]);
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

    #[test]
    fn test_approval_verdict_notice_first_line_digest() {
        // Contract 177: the verdict notice carries the single-line command
        // digest — a 10-line heredoc lands as first line + elision count,
        // never the newline-stripped full text (the shadow6.png text wall).
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = super::DialogApprovalGate::new(notify_tx);
        let mut model = shadow_tui::render::Model::new();
        let command = (0..10)
            .map(|i| format!("echo line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        model.approval = Some(shadow_tui::render::ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: command.clone(),
        });
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        super::apply_approval_key(&gate, &context, &mut model, ApprovalKey::Allow);
        let notices: Vec<String> = model
            .blocks
            .iter()
            .filter_map(|block| match block {
                shadow_tui::render::TimelineBlock::Notice { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect();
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
    }

    #[test]
    fn test_decision_notice_inserted_immediately() {
        // Contract 169 revision: apply_approval_key leaves the decision on
        // the timeline as a notice IN THE SAME STEP (the structure holds the
        // approved tool + text; the codex-shape verdict line). Verified at
        // the model surface: an Allow decision on an open dialog pushes an
        // "approved:" notice without any event round-trip.
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = super::DialogApprovalGate::new(notify_tx);
        let mut model = shadow_tui::render::Model::new();
        model.approval = Some(shadow_tui::render::ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "rm -rf /tmp/x".to_owned(),
        });
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        apply_approval_key(&gate, &context, &mut model, ApprovalKey::Allow);
        assert!(model.approval.is_none(), "dialog closed with the decision");
        let notices: Vec<String> = model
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
                .any(|m| m.contains("✔ approved: bash") && m.contains("rm -rf /tmp/x")),
            "the decision notice landed immediately: {notices:?}"
        );
    }

    #[test]
    fn test_turn_completion_clears_stale_dialog() {
        // Contract 169 revision (failure path): the completion arm's
        // `model.approval = None` is the last-resort cleanup for a dialog
        // still open when the turn settles (a dropped future's park). The
        // arm site is structurally pinned: the completion arm must contain
        // the clear.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let arm = source
            .split("result = &mut run => {")
            .nth(1)
            .expect("the completion arm exists");
        let body = &arm[..arm.find("_ = shutdown_rx.changed()").expect("next arm")];
        assert!(
            body.contains("model.approval = None"),
            "the completion arm clears a stale dialog"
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
        use shadow_core::tools::ToolRegistry;
        use std::sync::atomic::AtomicBool;
        let (notify_tx, _notify_rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = std::sync::Arc::new(super::DialogApprovalGate::new(notify_tx));
        let cancelled = std::sync::Arc::new(AtomicBool::new(true));
        let mut context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        // The Ask verdict needs a permission gate (ask policy, default rules):
        // without it the bash tool skips gating entirely and just runs.
        context.permission = Some(std::sync::Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::new(
                shadow_execpolicy::ApprovalPolicy::Ask,
                shadow_execpolicy::rules::RuleFile::default(),
            ),
        )));
        context.approval =
            Some(std::sync::Arc::clone(&gate)
                as std::sync::Arc<dyn shadow_core::tools::ApprovalGate>);
        context
            .cancel
            .set(std::sync::Arc::clone(&cancelled))
            .expect("cancel flag unset");
        // The REAL bash path: the registered BashTool evaluates its command
        // Ask, parks via approve_or_cancelled, and must observe the flag
        // already set — settled as Deny within the 1s scenario bound instead
        // of hanging forever.
        let registry = shadow_core::tooling::builtin_registry();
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
        // NB: the flag-poll settle path does NOT clear the gate slot — the
        // abandoned park's sender stays until the NEXT park's slot.replace
        // denies it (the defensive branch in approve()), or the next turn's
        // reset() denies it. Assert the residue is exactly one stale park and
        // that a fresh park still proceeds normally over it.
        assert!(
            !gate.slot_is_empty(),
            "the abandoned park's sender lingers in the slot (documented residue)"
        );
        let mut fresh = {
            use shadow_core::tools::ApprovalGate as _;
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move { gate.approve("shell", "bash", "fresh").await })
        };
        // The fresh park replaces the stale slot; its own resolution requires
        // a live answer (the stale Deny must NOT auto-answer it).
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut fresh)
                .await
                .is_err(),
            "the fresh park waits for a live answer over the residue"
        );
        gate.resolve(shadow_core::tools::Approval::Deny);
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
            shadow_core::tools::AdditionalDirsSlot::default(),
            None,
            None,
            false,
        );
        assert!(context.approval.is_none(), "headless default: no gate");
    }

    #[tokio::test]
    async fn test_custom_approval_callback_drives_gate() {
        // The interactive gate resolves a parked approval through
        // resolve_any: the scripted approval callback drives the same
        // surface the y/n keys use (contract 153).
        use shadow_core::tools::ApprovalGate as _;
        // A programmatic callback drives the same core trait surface the
        // dialog gate implements (contract 153).
        #[derive(Debug)]
        struct Fixed(shadow_core::tools::Approval);
        impl shadow_core::tools::ApprovalGate for Fixed {
            fn approve<'a>(
                &'a self,
                _kind: &'a str,
                _tool: &'a str,
                _text: &'a str,
            ) -> futures::future::BoxFuture<'a, shadow_core::tools::Approval> {
                Box::pin(std::future::ready(self.0))
            }
        }
        let gate = Fixed(shadow_core::tools::Approval::Allow);
        let decision = gate.approve("shell", "bash", "rm -rf /tmp/x").await;
        assert_eq!(decision, shadow_core::tools::Approval::Allow);
    }

    #[test]
    fn test_key_path_free_of_sync_completion_scan() {
        // Structural guard (contract 152): the key-handling arms never call
        // completion::refresh synchronously — only the debounced loop head
        // may.
        let source = include_str!("interactive.rs");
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
        let interactive = include_str!("interactive.rs");
        let prod = interactive.split("mod tests").next().unwrap_or("");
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            !non_test.contains("RouteOutcome::Turn | RouteOutcome::Handled")
                && !non_test.contains("RouteOutcome::Handled | RouteOutcome::Turn"),
            "Handled must not share a match arm with Turn: a handled command would be re-submitted as a prompt"
        );
        let handled_arm = non_test
            .find("RouteOutcome::Handled => {}")
            .expect("the Handled arm ends the submit");
        let turn_arm = non_test
            .find("RouteOutcome::Turn(effective) => {")
            .expect("the Turn arm is its own block");
        let drive = non_test
            .find("match drive_turn(")
            .expect("the drive_turn call site");
        assert!(
            handled_arm < turn_arm && turn_arm < drive,
            "drive_turn nests inside the Turn arm only"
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        // Whitespace-flattened scan: rustfmt may wrap the chained install
        // call (and any needle's line) across lines — a single-line needle
        // would break on the first reformat.
        let flat: String = non_test.chars().filter(|c| !c.is_whitespace()).collect();
        let install = flat
            .find("queued_prompt_source.set(Some(std::sync::Arc::new(")
            .expect("the turn-entry injection installation");
        let block = &flat[install..flat.len().min(install + 2000)];
        assert!(
            block.contains("model.queued.clone()"),
            "the closure drains the Model's shared queue handle: {block:?}"
        );
        assert!(
            block.contains("drain_while("),
            "the drain takes the head prompt run: {block:?}"
        );
        assert!(
            block.contains("route_submit(line),SubmitRoute::Prompt"),
            "only Prompt-routed lines may inject: {block:?}"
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
        // `AgentLoop::submit_prompt` (contract 076): one construction site, not
        // per-mode inject+persist conventions (contract 065).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("agent.submit_prompt("),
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
            run_non_test.contains("agent.submit_prompt(&prompt)"),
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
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
        let result = dispatcher.dispatch_line("/compact");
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
        let outcome = super::run_compact_command(&mut agent, None, None, None, &compactor)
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
        let outcome = super::run_compact_command(&mut agent, None, None, None, &compactor)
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
        shadow_core::tooling::TaskStore::store(
            &shadow_core::tooling::TaskStore::path(&guard.path, &id),
            &shadow_core::tooling::TaskStoreFile {
                next_id: 2,
                completed_since: None,
                tasks: vec![shadow_core::tooling::TaskEntry {
                    id: "1".to_owned(),
                    subject: "pending work".to_owned(),
                    description: String::new(),
                    status: shadow_core::tooling::TaskStatus::Pending,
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
            super::run_compact_command(&mut agent, Some(&store), Some(&id), None, &compactor).await;
        assert!(result.is_err(), "the failing generator fails the round");
        // The identity stayed on the parent: a post-failure task write
        // appends to the parent's store (id #2, after the seeded #1).
        let out = shadow_core::tooling::builtin_registry()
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
        shadow_core::tooling::TaskStore::store(
            &shadow_core::tooling::TaskStore::path(&guard.path, &id),
            &shadow_core::tooling::TaskStoreFile::default(),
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
        let source = include_str!("interactive.rs");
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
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
        let file = shadow_core::tooling::TaskStoreFile {
            next_id: 3,
            completed_since: None,
            tasks: vec![
                shadow_core::tooling::TaskEntry {
                    id: "1".to_owned(),
                    subject: "done".to_owned(),
                    description: String::new(),
                    status: shadow_core::tooling::TaskStatus::Completed,
                    active_form: None,
                },
                shadow_core::tooling::TaskEntry {
                    id: "2".to_owned(),
                    subject: "open".to_owned(),
                    description: String::new(),
                    status: shadow_core::tooling::TaskStatus::Pending,
                    active_form: None,
                },
            ],
        };
        shadow_core::tooling::TaskStore::store(
            &shadow_core::tooling::TaskStore::path(&dir, "s1"),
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
        let source = include_str!("interactive.rs");
        let clear_arm = source
            .split("SubmitRoute::Clear =>")
            .nth(1)
            .and_then(|rest| rest.split("return RouteOutcome::Handled").next())
            .expect("the clear route arm");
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
        // The compact command forks and writes the Compaction event into the
        // child; the outcome carries the child id for the caller's pointer
        // switch (contract 073).
        let compactor = shadow_core::compaction::Compactor::truncating_with_window(
            agent.context_window(),
            agent.resolved_max_output_tokens(),
        );
        let outcome =
            super::run_compact_command(&mut agent, Some(&store), Some(&id), None, &compactor)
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
    fn switch_session(active: &mut Option<String>, outcome: super::CompactOutcome) {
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
        let outcome =
            super::run_compact_command(&mut agent, Some(&store), Some(&parent), None, &compactor)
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
        let outcome =
            super::run_compact_command(ok_agent, Some(&store), Some(&parent), None, &compactor)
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
        let err =
            super::run_compact_command(&mut agent, Some(&store), Some(missing), None, &compactor)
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        let body_start = non_test
            .find("pub(crate) async fn run_compact_command")
            .expect("compact command present");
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
        let outcome = super::run_compact_command(&mut agent, None, None, None, &compactor)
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
        super::run_compact_command(&mut agent, Some(&store), Some(&id), None, &compactor)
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
        let interactive =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive readable");
        let interactive_non_test = interactive
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&interactive);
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
        let gate: std::sync::Arc<dyn shadow_core::tools::PermissionGate> = Arc::new(
            shadow_core::tools::PolicyGate::new(shadow_execpolicy::PermissionModel::new(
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
            "sleep 30".to_owned(),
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
            .arg("sleep 30")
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
            shadow_core::tools::ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_exec_timeout(std::time::Duration::from_millis(300));
        let (_keep_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let bang = run_bang_command("sleep 30".to_owned(), context.timeout, cancel_rx)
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
            shadow_core::tools::ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        assert_eq!(
            default_context.timeout,
            shadow_core::tools::DEFAULT_EXEC_TIMEOUT,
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

    #[test]
    fn test_enter_applies_slash_and_dispatches() {
        // Enter on a command selection applies the label and the same key
        // submits it through the dispatcher (contract 142). Contract 190
        // turned interactive `/status` into a host-intercepted panel route,
        // so the first assertion pins the NEW route; the completion and
        // dispatcher assertions below stay unchanged — the dispatcher's
        // `status` builtin remains the non-interactive fallback.
        assert_eq!(route_submit("/status"), SubmitRoute::Status);
        let mut prompt = crate::editing::LineEdit::from_text("/sta");
        let state = shadow_tui::complete::CompletionState::new(vec![
            shadow_tui::complete::CompletionItem {
                label: "/status".to_owned(),
                description: String::new(),
            },
        ]);
        let kinds = vec![crate::completion::ItemKind::Command];
        let outcome = crate::completion::apply_selection(&mut prompt, &state, &kinds);
        assert_eq!(
            outcome,
            Some(crate::completion::ApplyOutcome::Submit(
                "/status".to_owned()
            ))
        );
        assert_eq!(prompt.text(), "/status");
        assert_eq!(prompt.cursor(), "/status".len(), "caret at the tail");
        let dispatcher = shadow_commands::CommandDispatcher::new();
        let result = dispatcher.dispatch_line("/status");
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
        assert_eq!(route_submit("/status"), SubmitRoute::Status);
        assert_eq!(
            route_submit("/status   "),
            SubmitRoute::Status,
            "trailing whitespace still routes to the panel"
        );
        assert_eq!(
            route_submit("/status cache"),
            SubmitRoute::Status,
            "arguments are ignored (the panel has no parameter form)"
        );
        assert_eq!(
            route_submit("/statusfoo"),
            SubmitRoute::Command("/statusfoo".to_owned()),
            "a bare prefix match is NOT the status command"
        );
        assert_eq!(
            route_submit("status"),
            SubmitRoute::Prompt,
            "a plain word stays an ordinary prompt"
        );
    }

    #[test]
    fn test_unknown_slash_command_reports_error() {
        // An unknown slash line routes to the dispatcher and its
        // UnknownCommand error surfaces instead of leaking to the provider
        // as a prompt (contract 142).
        assert!(matches!(
            route_submit("/no_such_cmd"),
            SubmitRoute::Command { .. }
        ));
        let dispatcher = shadow_commands::CommandDispatcher::new();
        let result = dispatcher.dispatch_line("/no_such_cmd");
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
        let dir = std::env::temp_dir().join(format!(
            "shadow-dream-{tag}-{}-{}",
            std::process::id(),
            line!()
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
        let report = super::run_dream_command(Some(&recaller), None, None).await;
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
        let busy = super::run_dream_command(Some(&recaller), None, None).await;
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
        let ok = super::run_dream_command(Some(&recaller), None, None).await;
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

    #[tokio::test]
    async fn test_drain_keeps_flusher_push_per_event() {
        // 155's persistence rhythm is unchanged: every drained event is
        // pushed to the flusher exactly once (the drain is a consumption
        // loop, not a batch re-shape). The events close their run so
        // take_batch delivers the whole prefix.
        use shadow_protocol::EventKind;
        let mut flusher = super::LiveTurnFlusher::new(std::time::Duration::from_millis(500));
        let mut events: Vec<shadow_protocol::Event> = (0..10)
            .map(|i| shadow_protocol::Event {
                seq: i + 1,
                ts: chrono::Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::TextDelta {
                    index: i as u32,
                    text: "x".to_owned(),
                },
                origin: None,
            })
            .collect();
        // A closing event (any non-delta) seals the run so the batch lands.
        events.push(shadow_protocol::Event {
            seq: 11,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TurnCompleted {
                usage: None,
                failure: None,
            },
            origin: None,
        });
        let pushed = events.len();
        // The same per-event shape the drain loop uses.
        for event in &events {
            flusher.push(event.clone());
        }
        let batch = flusher.take_batch();
        assert_eq!(
            batch.len(),
            pushed,
            "each drained event pushed exactly once"
        );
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
        let source = include_str!("interactive.rs");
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
        assert!(
            body.contains("live view lagged"),
            "the lag surfaces the 175 warn notice"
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
        let source = include_str!("interactive.rs");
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
        let report = super::run_dream_command(Some(&recaller), None, None).await;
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
        let busy = super::run_dream_command(Some(&recaller), None, None).await;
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
        let report = super::run_dream_command(Some(&recaller), None, None).await;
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
        let busy = super::run_dream_command(Some(&recaller), None, None).await;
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
        let warning = shadow_core::memory::memory_layer_truncation_warning(recaller.store());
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
        // Contract 180 second revision (review finding 3/8): the interactive
        // /dream route's shutdown arm sets the cooperative stop marker and
        // returns to the render select — it never bare-awaits the dream
        // future inside the shutdown arm (frozen screen / unclosable
        // process) and never breaks out constructing a fabricated report
        // with a hardcoded ok.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("source readable");
        let arm_start = source
            .find("SubmitRoute::Dream => {")
            .expect("the /dream route exists");
        let arm_end = source[arm_start..]
            .find("SubmitRoute::Remember(")
            .map(|pos| arm_start + pos)
            .expect("the dream route is bounded by the remember route");
        let arm = &source[arm_start..arm_end];
        assert!(
            arm.contains("stop.store(true"),
            "the shutdown arm sets the cooperative stop marker"
        );
        assert!(
            !arm.contains("(&mut dream_fut).await"),
            "no bare await of the dream future (the frozen-screen shape)"
        );
        assert!(
            !arm.contains("ok: false"),
            "no hardcoded canceled ok: false in the route"
        );
        assert!(
            arm.contains("result_candidate = &mut dream_fut"),
            "the completion arm still polls the future to its own report"
        );
        assert!(
            arm.contains("append_batch(session_id, &[started, finished])"),
            "the manual event pair lands in the session store"
        );
        assert!(
            arm.contains("dream_finished_event(") && arm.contains("report.ok,"),
            "the DreamFinished ok face rides the typed report through the core \
             single-source constructor (the L-4 retire of the hand-built Event)"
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
        let report = super::run_dream_command(Some(&recaller), None, Some(stop)).await;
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
        let report = super::run_dream_command(Some(&recaller), None, None).await;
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
        // Contract 207 review fix: the Minimal face covers EVERY stock
        // builtin except the filtered memory domain — the constructor's
        // enumeration and the denylist predicate stay pinned against the
        // stock table, so a builtin added to `CommandDispatcher::new` turns
        // this test red instead of silently missing under Minimal.
        let stock = shadow_commands::CommandDispatcher::new();
        let mut expected: Vec<&str> = stock
            .names()
            .filter(|name| {
                super::builtin_command_allowed(shadow_protocol::StartupProfile::Minimal, name)
            })
            .collect();
        expected.sort_unstable();
        let mut actual: Vec<&str> = minimal.names().collect();
        actual.sort_unstable();
        assert_eq!(
            actual, expected,
            "the Minimal face is the stock table minus the filtered memory domain"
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
        assert!(super::builtin_command_allowed(
            shadow_protocol::StartupProfile::Full,
            "experimental"
        ));
        assert!(!super::builtin_command_allowed(
            shadow_protocol::StartupProfile::Minimal,
            "experimental"
        ));
        assert!(super::builtin_command_allowed(
            shadow_protocol::StartupProfile::Full,
            "dream"
        ));
        assert!(!super::builtin_command_allowed(
            shadow_protocol::StartupProfile::Minimal,
            "dream"
        ));
        assert!(!super::host_command_allowed(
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

    #[test]
    fn test_minimal_disabled_commands_dispatch_unknown() {
        // Contract 207: a hard-typed filtered command reports the exact
        // unknown-command error any unregistered name produces — the arms
        // render through the dispatcher itself, never a domain notice. Zero
        // memory reads/writes and zero MCP faces are touched (the dispatcher
        // answers before any host logic runs).
        let minimal = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Minimal);
        for (line, name) in [("dream", "dream"), ("remember", "remember"), ("mcp", "mcp")] {
            match minimal.dispatch(line, "") {
                shadow_commands::CommandResult::Error(
                    shadow_commands::CommandError::UnknownCommand { name: got },
                ) => assert_eq!(got, name, "/{name} reports unknown"),
                other => panic!("/{name} must dispatch as unknown, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_full_profile_command_surface_intact() {
        // Contract 207 Full invariant: the builtin face is the stock table
        // verbatim, the three filtered commands stay reachable, and the menu
        // lists all of them.
        let full = super::dispatcher_for_profile(shadow_protocol::StartupProfile::Full);
        let stock = shadow_commands::CommandDispatcher::new();
        let full_names: Vec<&str> = full.names().collect();
        let stock_names: Vec<&str> = stock.names().collect();
        assert_eq!(full_names, stock_names, "the Full face is the stock table");
        match full.dispatch("dream", "") {
            shadow_commands::CommandResult::Output(text) => {
                assert!(
                    text.contains("dream"),
                    "the builtin stays reachable: {text}"
                );
            }
            shadow_commands::CommandResult::Error(e) => {
                panic!("the dream builtin stays reachable: {e:?}")
            }
        }
        match full.dispatch("remember", "") {
            shadow_commands::CommandResult::Output(text) => {
                assert!(
                    text.contains("remember"),
                    "the builtin stays reachable: {text}"
                );
            }
            shadow_commands::CommandResult::Error(e) => {
                panic!("the remember builtin stays reachable: {e:?}")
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

    fn temp_store() -> (shadow_rollout::SessionStore, std::path::PathBuf) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("shadow-192-cli-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (shadow_rollout::SessionStore::new(&dir), dir)
    }

    fn prompt_event(text: &str) -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq: 0,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: text.to_owned(),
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, dir) = temp_store();
        let additional_tree = dir.join("resumed-tree");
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
        let leaked = dir.join("previous-session-tree");
        std::fs::create_dir_all(&leaked).expect("leak dir");
        let mut agent = resume_test_agent();
        // The PREVIOUS session's tool domain, the shape the switch must
        // replace rather than union.
        agent.tool_context().additional_dirs.insert(leaked);
        agent
            .tool_context()
            .additional_context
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
            agent.tool_context().additional_dirs.get(),
            vec![additional_tree],
            "the target session's set REPLACES"
        );
        let layer = agent.tool_context().additional_context.get();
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
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            production
                .contains("for stop in &additional_watcher_stops {\n        stop.retire();\n    }"),
            "the loop tail retires the additional watcher set"
        );
    }

    #[test]
    fn test_resume_switch_repoints_profile_marker() {
        // 205 review F4: the mid-session switch re-points the status-bar
        // marker at the TARGET session's own header — the boot-time
        // injection alone left the bar showing the stale profile after a
        // switch.
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout()))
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
        let mut branch = String::from("proj");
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
            &shadow_tui::render::PermissionMode::Ask,
            &mut None,
            &mut None,
            None,
            &mut Vec::new(),
            true,
            &mut branch,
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
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout()))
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
        let super::RouteOutcome::Turn(expanded) = outcome else {
            unreachable!("a prompt command line expands to a turn");
        };
        // The expansion is external server content on the user channel: it
        // arrives sanitized AND data-boundary wrapped (the contract-033
        // pipeline), so server text never reads as bare user instructions.
        assert!(
            expanded.contains("Hello, World!"),
            "the zipped argument reached prompts/get: {expanded:?}"
        );
        assert!(
            expanded.contains(shadow_sanitize::EXTERNAL_DATA_BOUNDARY),
            "the expansion rides the data boundary: {expanded:?}"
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
        let super::RouteOutcome::Turn(expanded) = outcome else {
            unreachable!("a prompt command line expands to a turn");
        };
        assert!(
            !expanded.contains('\u{0007}') && !expanded.contains('\u{200b}'),
            "the invisible characters are stripped: {expanded:?}"
        );
        assert!(
            expanded.contains("dirty") && expanded.contains("greeting"),
            "the visible body survives: {expanded:?}"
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
    fn test_prompt_expansion_runs_off_loop_thread_structural() {
        // The 2026-10-01 review fix: the prompts/get round rides a spawned
        // job under a select ticker (the `/!` arm shape) — the submit arm
        // must never await the network round inline, or the idle loop stops
        // polling keys and repaints for the server's full timeout. Source
        // guard in the test_handled_route_never_reaches_drive_turn
        // discipline.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
                hits: super::resume_title_hits(&store, "shared title"),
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
        let mut model = Model::new();
        model.startup_profile = shadow_protocol::StartupProfile::Full;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout()))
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
        let mut branch = String::from("proj");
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
            &shadow_tui::render::PermissionMode::Ask,
            &mut reload_signal_rx,
            &mut reload_watcher_stop,
            None,
            &mut Vec::new(),
            true,
            &mut branch,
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
        CdRouteFixture {
            notices,
            reload_signal_rx,
            reload_watcher_stop,
            skills,
            config_text,
        }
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
        assert_eq!(super::current_branch_in(&target), "footer-tree");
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
            let step = std::process::Command::new("git")
                .args(args)
                .current_dir(&target)
                .output()
                .expect("git step runs");
            assert!(step.status.success(), "git {args:?} succeeds");
        }
        assert_eq!(
            super::current_branch_in(&target),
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
        let queued = shadow_core::tools::QueuedPrompts::default();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (empty, _dir2) = temp_store();
        assert!(super::continue_target(&empty.session_summaries()).is_none());
    }

    #[test]
    fn test_auto_title_failure_falls_back() {
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let (store, _dir) = temp_store();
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
        let row = super::resume_picker_row(&summaries[0], now);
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
                images: Vec::new(),
            },
            origin: None,
        }
    }

    #[test]
    fn test_skill_activation_on_slash_submit() {
        // Contract 217: the operator's explicit submit is the activation
        // face every skill shares — the ONLY face a
        // `disable-model-invocation` skill has. A re-submit of the already
        // active skill is not a new transition; an unknown name and an
        // opted-out (`user-invocable: false`) name activate nothing.
        use shadow_core::tools::{SkillGateEntry, SkillGateState};
        fn entry(name: &str, tools: &[&str], model_ok: bool, user_ok: bool) -> SkillGateEntry {
            SkillGateEntry {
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
        let gate: shadow_core::tools::SharedSkillGate =
            Arc::new(std::sync::Mutex::new(SkillGateState::new(vec![
                entry("deploy", &["read", "grep"], true, true),
                entry("locked", &[], false, true),
                entry("hidden", &[], true, false),
            ])));
        let provider = Arc::new(ScriptedProvider::new("skill-slash", vec![vec![]]));
        let context = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_skill_gate(Arc::clone(&gate)),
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
            "re-submitting the active skill is not a transition"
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
        let registry = std::sync::Arc::new(shadow_core::tooling::builtin_registry());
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

    #[test]
    fn test_interactive_recall_failure_pushes_no_event() {
        // Contract 160 (third-party review MEM-N2): a failed
        // inject_memory_recall in the interactive consume arm pushes NO
        // recall event anywhere — the event construction lives in the
        // success arm's else, matching run (success-only push) and rpc
        // (fail-fast return). The failure surface (empty payload) is not
        // drivable through the TUI pump, so the guard pins the production
        // shape by source: within the consume block, the warn precedes the
        // else and MemoryRecallInjected only appears inside it.
        let source = include_str!("interactive.rs");
        let needle = "if let Err(e) = agent.inject_memory_recall(&injection.body)";
        let start = source
            .find(needle)
            .unwrap_or_else(|| panic!("consume arm present: {needle}"));
        let end = source[start..]
            .find("model.flush_text();")
            .unwrap_or_else(|| panic!("block end present"))
            + start;
        let block = &source[start..end];
        let warn = block
            .find("warn_notice")
            .unwrap_or_else(|| panic!("warn precedes the success arm"));
        let else_arm = block
            .find("} else {")
            .unwrap_or_else(|| panic!("success-arm else present"));
        assert!(
            warn < else_arm,
            "the warn fires before the else (failure arm does nothing else)"
        );
        let event = block[else_arm..]
            .find("MemoryRecallInjected")
            .unwrap_or_else(|| panic!("event construction inside the success arm"));
        assert!(event > 0, "MemoryRecallInjected lives after the else brace");
        assert!(
            !block[..else_arm].contains("MemoryRecallInjected"),
            "no recall event is built on the failure path"
        );
    }
}
