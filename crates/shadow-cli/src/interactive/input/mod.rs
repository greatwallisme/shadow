//! The keyboard owner layer (opt-cli §2.4, batch B18).
//!
//! `event_loop` used to decide who owns a key by walking fourteen nested
//! `if model.<panel>.is_some()` blocks, each reachable only by reading the
//! ones above it. The ownership fact was already in the [`Model`] — its
//! `Option<...Panel>` fields say exactly which modal is up — it just had no
//! name, so the loop could not act on it without re-deriving it inline.
//!
//! [`key_owner`] names it. The decision borrows the model IMMUTABLY and
//! returns a plain [`KeyOwner`]; the handlers below then take the mutable
//! faces. That two-phase split is the borrow fix opt-cli §六 risk 1 named: the
//! entanglement (`agent` `&mut`, `model` `&mut`, `rx` `&mut` live across one
//! arm) exists only while deciding and executing in one expression.
//!
//! The precedence order in [`key_owner`] is the original nesting verbatim —
//! it is behaviour, not style: the direction overlay stacks on the pivot
//! picker, the rewind choice stacks on the rewind picker, and every modal
//! outranks the completion menu.

use crossterm::event::Event;
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_tui::render::{EffortLevel, Model, PermissionMode, Renderer};

use super::{
    AgentLoop, ApprovalSignal, DreamBackground, QuestionSignal, RouterState, UiAction,
    is_bang_cancel_key, is_ctrl_c,
};

pub(super) mod editor;
pub(super) mod menu;
pub(super) mod overlays;
pub(super) mod panels;
pub(super) mod wake;

/// Which handler owns this key: exactly one owner per event.
///
/// [`KeyOwner::Modal`] and [`KeyOwner::Editor`] are the two poles — a modal
/// swallows everything (the editor suspends, the timeline freezes), the
/// editor owns the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyOwner {
    /// A full-screen modal is open: it owns the keyboard exclusively.
    Modal(ModalKind),
    /// The completion menu is open and this is one of its navigation keys
    /// (contract 142: a menu outranks the editor, a modal outranks the menu).
    Completion,
    /// The task panel claims this key (contract 174 revision: a non-modal
    /// overlay whose Esc / Ctrl-C must mean "close", not "interrupt").
    TaskPanel,
    /// A detached dream pass is running and this is its stop key (the
    /// 2026-10-14 revision).
    DreamStop,
    /// The question dialog owns this key (contract 189). Unlike the approval
    /// view it does NOT swallow the whole keyboard: an unclassified key is
    /// handed back down, which is why this owner can fall through.
    Question,
    /// Nothing claimed it: the pure router and the editor.
    Editor,
}

/// The full-screen modals, declared in dispatch precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModalKind {
    CompactDirection,
    CompactPivot,
    RewindChoice,
    RewindPicker,
    SubagentView,
    ResumePicker,
    McpPanel,
    VaultPanel,
    StatusPanel,
    Approval,
}

/// What a handler asks the loop to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InputFlow {
    /// The event is consumed: redraw at the loop head and wait for the next.
    Consumed,
    /// The session ends here; the caller returns `Ok(())`.
    Exit,
}

/// Names the key's owner.
///
/// Pure by construction: it reads `&Model`, the router's exit latch, whether
/// a completion menu is open, whether a dream pass runs, and the event itself
/// (three owners claim a specific KEY rather than the whole keyboard). No
/// handler runs here, so the caller may take `&mut` freely afterwards.
pub(super) fn key_owner(
    model: &Model,
    router: RouterState,
    has_menu: bool,
    dream_running: bool,
    event: &Event,
) -> KeyOwner {
    // The modal ladder — the original nesting order verbatim (contracts 199,
    // 193, 213, 192, 183, 040, 190, 153).
    if model.compact_direction.is_some() {
        return KeyOwner::Modal(ModalKind::CompactDirection);
    }
    if model.compact_pivot.is_some() {
        return KeyOwner::Modal(ModalKind::CompactPivot);
    }
    if model.rewind_choice.is_some() {
        return KeyOwner::Modal(ModalKind::RewindChoice);
    }
    if model.rewind_picker.is_some() {
        return KeyOwner::Modal(ModalKind::RewindPicker);
    }
    if model.subagent_view.is_some() {
        return KeyOwner::Modal(ModalKind::SubagentView);
    }
    if model.resume_picker.is_some() {
        return KeyOwner::Modal(ModalKind::ResumePicker);
    }
    if model.mcp_panel.is_some() {
        return KeyOwner::Modal(ModalKind::McpPanel);
    }
    if model.vault_panel.is_some() {
        return KeyOwner::Modal(ModalKind::VaultPanel);
    }
    if model.status_panel.is_some() {
        return KeyOwner::Modal(ModalKind::StatusPanel);
    }
    if !router.exit_pending && has_menu && crate::completion::nav_key(event).is_some() {
        return KeyOwner::Completion;
    }
    if model.approval.is_some() {
        return KeyOwner::Modal(ModalKind::Approval);
    }
    if model.question.is_some() {
        return KeyOwner::Question;
    }
    if task_panel_claims(model, event) {
        return KeyOwner::TaskPanel;
    }
    if dream_running && is_bang_cancel_key(event) {
        return KeyOwner::DreamStop;
    }
    KeyOwner::Editor
}

/// The ownership predicate behind [`super::dispatch_task_panel_key`], held
/// apart so the decision stays pure.
///
/// Both halves are spelled from the SAME sources the mutating dispatch uses —
/// `is_ctrl_c` (the router's own interrupt predicate) and the Esc-press shape
/// — so the owner cannot claim a key the handler refuses, or the reverse.
fn task_panel_claims(model: &Model, event: &Event) -> bool {
    if !model.tasks_panel_open {
        return false;
    }
    let is_esc_press = matches!(
        event,
        Event::Key(key)
            if key.kind == crossterm::event::KeyEventKind::Press
                && key.code == crossterm::event::KeyCode::Esc
    );
    // Idle-only verbosity: both keys close the panel (the StatusPanel
    // discipline, contract 174 decision row).
    is_esc_press || is_ctrl_c(event)
}

/// Every collaborator the key handlers touch: the loop's whole working set,
/// threaded once.
///
/// The same forwarding-bag shape as [`super::RouteCtx`], one level up — that
/// bag is the submit face, this one is the key face — so a new collaborator
/// is added in one place and the compiler keeps the field set honest (a
/// missing field is an unresolved name, an unused binding an unused variable).
/// Fields carry no individual docs: each keeps the doc its loop local already
/// had.
pub(super) struct KeyCtx<'a> {
    pub(super) agent: &'a mut AgentLoop,
    pub(super) model: &'a mut Model,
    pub(super) terminal: &'a mut Terminal<CrosstermBackend<std::io::Stdout>>,
    pub(super) renderer: &'a Renderer,
    pub(super) store: &'a Option<shadow_rollout::SessionStore>,
    pub(super) session_id: &'a mut Option<String>,
    pub(super) runtime_effort: &'a mut EffortLevel,
    pub(super) runtime_mode: &'a mut PermissionMode,
    pub(super) prompt: &'a mut crate::editing::LineEdit,
    pub(super) router: &'a mut RouterState,
    pub(super) menu: &'a mut Option<crate::completion::MenuState>,
    pub(super) completion_dirty: &'a mut bool,
    /// The completion debounce anchor (contract 152): the wake layer stamps
    /// it on every key and the loop head compares against it.
    pub(super) last_key_at: &'a mut std::time::Instant,
    /// REQ-SHADOW-049-PILL: the connection keys whose pill the operator
    /// dismissed. A dismissal writes the CURRENTLY showing key here, so the
    /// next editor event on that same window does not resurrect it.
    pub(super) ide_pill_dismissed: &'a mut std::collections::HashSet<u16>,
    /// The memory arms' live face and the `--debug` trace drain (both wake
    /// the idle select; `None` retires their arms).
    pub(super) memory_rx: &'a mut tokio::sync::mpsc::UnboundedReceiver<shadow_protocol::Event>,
    /// The diagnostics alert arm's open gate (a closed channel would spin the
    /// select hot — the 97afaf5 F2 lesson).
    pub(super) diag_alerts_open: &'a mut bool,
    /// Contract 232: the additional roots' combiner channel.
    pub(super) additional_signal_rx: &'a mut Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    pub(super) history_entries: &'a mut Vec<shadow_rollout::HistoryEntry>,
    pub(super) history_entries_session: &'a mut Option<String>,
    pub(super) history_nav: &'a mut crate::history::HistoryNav,
    pub(super) history: &'a Option<shadow_rollout::HistoryLog>,
    pub(super) exec_counter: &'a mut u64,
    pub(super) rx: &'a mut tokio::sync::mpsc::Receiver<Event>,
    /// A per-event clone: the submit and turn faces take the watch
    /// receiver by value (their select arms need ownership), so the bag
    /// carries an owned handle and the bodies keep their original text.
    pub(super) shutdown_rx: tokio::sync::watch::Receiver<bool>,
    pub(super) tool_context: &'a shadow_core::ToolContext,
    pub(super) recaller: Option<&'a shadow_core::memory::MemoryRecaller>,
    /// A per-event clone for the same reason as `shutdown_rx`.
    pub(super) recaller_shared: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    pub(super) memory_arms: &'a super::MemoryArms,
    /// A per-event clone (the submit face takes it by value).
    pub(super) memory_tx: Option<tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    pub(super) dream: &'a mut Option<DreamBackground>,
    pub(super) dispatcher: &'a mut shadow_commands::CommandDispatcher,
    pub(super) flags: Option<&'a shadow_flags::FlagState>,
    pub(super) command_profile: shadow_protocol::StartupProfile,
    pub(super) sources: &'a mut crate::completion::CompletionSources,
    pub(super) cwd: &'a std::path::Path,
    pub(super) mcp_background: &'a mut crate::run::McpBackgroundWiring,
    pub(super) mcp_reports: &'a mut Vec<shadow_mcp::McpServerReport>,
    pub(super) mcp_failed: &'a mut Vec<String>,
    pub(super) mcp_face: &'a mut shadow_mcp::McpCapabilityFace,
    pub(super) resume_all: &'a mut Vec<shadow_rollout::SessionSummary>,
    pub(super) rename_target: &'a mut Option<String>,
    pub(super) rewind_checkpoints: &'a mut Vec<shadow_rollout::CheckpointFact>,
    pub(super) skills: &'a mut Vec<shadow_skills::Skill>,
    pub(super) config_text: &'a mut Option<String>,
    pub(super) local_config_text: &'a mut Option<String>,
    pub(super) hinted_config_text: &'a mut Option<String>,
    pub(super) lua_commands: &'a mut Vec<shadow_lua::LuaCommandBinding>,
    pub(super) lua_hooks: &'a mut Vec<shadow_hooks::HookSpec>,
    pub(super) commands_baseline: &'a mut Vec<(String, u64)>,
    pub(super) no_approve: bool,
    pub(super) project_trusted: bool,
    pub(super) approval_gate: &'a super::DialogApprovalGate,
    pub(super) question_gate: &'a shadow_core::toolkit::ParkQuestionGate,
    /// The approval / question dialog wake signals (the idle select's arms).
    pub(super) notify_rx: &'a mut tokio::sync::mpsc::UnboundedReceiver<ApprovalSignal>,
    pub(super) question_rx: &'a mut tokio::sync::mpsc::UnboundedReceiver<QuestionSignal>,
    pub(super) cancel: &'a shadow_core::agent::CancelSignal,
    /// The loop's debug emitter (REQ-SHADOW-DEBUG): rows land on the session
    /// sink, never on the timeline.
    pub(super) debug: &'a shadow_core::agent::DebugEmitter,
    pub(super) title_pending: &'a mut bool,
    pub(super) rewake_chain: &'a std::sync::Arc<std::sync::atomic::AtomicU32>,
    pub(super) diag: &'a Option<shadow_debug::DiagShare>,
    pub(super) diag_alert_rx:
        &'a mut tokio::sync::mpsc::UnboundedReceiver<shadow_debug::AlertRecord>,
    pub(super) reload_signal_rx: &'a mut Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    pub(super) reload_watcher_stop: &'a mut Option<crate::reload::WatcherStop>,
    /// A per-event clone (the submit face takes it by value).
    pub(super) additional_signal_tx: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    pub(super) additional_watcher_stops: &'a mut Vec<crate::reload::WatcherStop>,
    pub(super) branch: &'a crate::interactive::BranchShare,
    pub(super) ide_client: &'a mut Option<shadow_ide::IdeClient>,
    pub(super) ide_cache: &'a shadow_ide::CachedSelection,
}

/// Executes one event under its owner: phase two, where the mutable faces
/// are taken.
///
/// [`KeyOwner::Question`] and [`KeyOwner::Completion`] are resolved HERE and
/// inline because both may hand the event back down — question consumes only
/// the keys it classifies (contract 189), and the completion menu consumes
/// its navigation keys while a plain Enter falls through to submission on the
/// same key (contract 142). Resolving them first keeps the bag unmoved for
/// that fallthrough.
pub(super) async fn dispatch(
    ctx: KeyCtx<'_>,
    owner: KeyOwner,
    event: &Event,
) -> std::io::Result<InputFlow> {
    match owner {
        KeyOwner::Modal(ModalKind::Approval) => {
            overlays::approval(ctx.approval_gate, ctx.tool_context, ctx.model, event);
            Ok(InputFlow::Consumed)
        }
        KeyOwner::Modal(kind) => panels::dispatch(ctx, kind, event).await,
        KeyOwner::Question => {
            if super::route_question_key(ctx.question_gate, ctx.model, event) {
                return Ok(InputFlow::Consumed);
            }
            editor::dispatch(ctx, event).await
        }
        KeyOwner::TaskPanel => {
            super::dispatch_task_panel_key(ctx.model, event, true);
            Ok(InputFlow::Consumed)
        }
        KeyOwner::DreamStop => {
            overlays::dream_stop(ctx)?;
            Ok(InputFlow::Consumed)
        }
        KeyOwner::Completion => {
            if menu::dispatch(ctx.menu, ctx.prompt, ctx.sources, ctx.cwd, ctx.model, event) {
                return Ok(InputFlow::Consumed);
            }
            editor::dispatch(ctx, event).await
        }
        KeyOwner::Editor => editor::dispatch(ctx, event).await,
    }
}

/// The router's action for one event, through the pure reducer (contract
/// 131): the loop stays a thin shell that executes the returned action.
pub(super) fn route_editor_key(
    router: &mut RouterState,
    prompt: &crate::editing::LineEdit,
    event: &Event,
) -> UiAction {
    super::key_router(event, router, false, prompt.text(), prompt.cursor())
}
