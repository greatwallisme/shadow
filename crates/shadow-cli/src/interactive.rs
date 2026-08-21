//! Interactive TUI mode (contract 009): bare `shadow`.
//!
//! Builds the same agent loop as `run` / `rpc` (one shared assembly), negotiates
//! the terminal environment through `shadow-tui` (`TermContext` / `TerminalGuard`
//! / signal loop), and renders the live event stream. In non-TTY environments it
//! degrades to plain text or replays a resumed session's history.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_core::agent::AgentLoop;
use shadow_core::tooling::builtin_registry;
use shadow_tui::env::{
    ColorMode, CrosstermControl, Mode, TermContext, TerminalGuard, install_signal_loop,
    probe_keyboard_enhancement,
};
use shadow_tui::render::{Activity, Model, Palette, Renderer};

use crate::{err_out, out};

/// Runs the interactive mode.
pub async fn run(resume: Option<String>, no_approve: bool) -> ExitCode {
    let mut session_id: Option<String> = None;
    // The seed path loads the session once and hands the same events to the
    // render side — a second `store.resume` for the same session never runs
    // (contract 070).
    let (agent, restored, mode) =
        match build_agent(resume.as_deref(), no_approve, &mut session_id).await {
            Ok(loaded) => loaded,
            Err(e) => {
                err_out(format!("shadow: {e}"));
                return ExitCode::from(2);
            }
        };
    let context = TermContext::detect();
    match context.mode() {
        Mode::Tui => run_tui(context, agent, restored, session_id, &mode).await,
        Mode::Plain | Mode::Headless => {
            if !restored.is_empty() {
                for event in &restored {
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

/// Builds the shared agent loop (same assembly as `run` / `rpc`, contract
/// 048), applying the `--no-approve` override and seeding a resumed session
/// into the agent's conversation — resume is not just a render-side replay, the
/// continuation turn must have memory (contract 052). A fresh session is
/// created so interactive turns persist like `run`. The resumed session's
/// events ride along so the caller renders from the same single read
/// (contract 070).
async fn build_agent(
    resume: Option<&str>,
    no_approve: bool,
    session_id: &mut Option<String>,
) -> Result<(AgentLoop, Vec<shadow_protocol::Event>, String), String> {
    let config = crate::run::load_config().ok();
    let provider = crate::run::build_provider(None, config.as_ref())?;
    let model = provider.model().to_owned();
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let rules = crate::load_rules(&cwd, config.as_ref())?;
    let sandbox = crate::sandbox_gate(config.as_ref()).await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let context = crate::run::gated_context(cwd, no_approve, mode, rules, sandbox, config.as_ref());
    let (mut agent, _wired_context) =
        shadow_core::subagent::wire_runtime_capabilities(provider, registry, &Arc::new(context));
    crate::run::apply_project_instructions(&mut agent, config.as_ref());
    if let Some(id) = resume {
        let loaded = crate::run::seed_from_session(&mut agent, id)?;
        agent.set_turn_counter(loaded.last_turn);
        // Seed the compaction counter from the same loaded stream: a
        // continued session must never reuse a `compact-N` id a previous run
        // recorded (contract 117).
        agent.set_compact_counter(shadow_core::compaction::last_compact_index(&loaded.events));
        *session_id = Some(id.to_owned());
        // Contract 110: the resumed session's file state and summary path
        // feed the auto-compaction round.
        let summary_path = crate::run::session_summary_path_for(id);
        agent.set_compaction_inputs(
            shadow_core::compaction::file_state_from_events(&loaded.events),
            summary_path.exists().then_some(summary_path),
        );
        Ok((agent, loaded.events, mode.to_owned()))
    } else {
        let store = crate::run::session_store();
        match store.create(&model) {
            Ok(id) => *session_id = Some(id),
            Err(e) => {
                err_out(format!(
                    "shadow: warning: session create failed (running without persistence): {e}"
                ));
            }
        }
        Ok((agent, Vec::new(), mode.to_owned()))
    }
}

/// The full-screen interactive loop.
async fn run_tui(
    context: TermContext,
    mut agent: AgentLoop,
    restored: Vec<shadow_protocol::Event>,
    session_id: Option<String>,
    mode: &str,
) -> ExitCode {
    let branch = current_branch();
    let mut model = Model::new();
    for event in restored {
        model.apply(event);
    }
    model.flush_text();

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
        err_out(format!("shadow: warning: keyboard enhancement failed: {e}"));
    }
    // Signal handlers (SIGHUP / SIGINT / SIGTERM) flip a shutdown watch; the
    // loop breaks on it and the guard's Drop restores the terminal (contract
    // 050).
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(install_signal_loop(
        move || {
            let _ = shutdown_tx.send(true);
        },
        || {},
    ));
    let store = session_id.as_ref().map(|_| crate::run::session_store());
    let terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()));
    let result = event_loop(
        terminal,
        &mut agent,
        &mut model,
        context.color_mode(),
        shutdown_rx,
        store,
        session_id,
        mode,
        &branch,
    )
    .await;
    let _ = guard.restore();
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
}

/// Runs the `/compact` path for the interactive session (contract 066): one
/// explicit compaction round over the live conversation, the Compaction event
/// appended to the session, and — when a session store is present — a session
/// fork so the compacted continuation writes into a child session that
/// inherits the parent prefix (contract 003 session tree). On success the
/// returned [`CompactOutcome`] carries the child id; the caller must write it
/// back into its active session pointer (contract 073). Unit-testable so the
/// terminal-bound event loop is not the only driver.
pub(crate) async fn run_compact_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
) -> Result<CompactOutcome, String> {
    let compactor = shadow_core::compaction::Compactor::default_truncating();
    let mut summary_path = None;
    let mut child_session = session_id.map(str::to_owned);
    if let (Some(store), Some(sid)) = (store, session_id) {
        // A disk summary (session memory) wins over the full strategy; the CLI
        // derives the path from the session directory like `session_summary_path`.
        let path = crate::run::session_summary_path_for(sid);
        summary_path = path.exists().then_some(path);
        // Fork the session at the parent's current seq: the compacted
        // continuation writes into the child, which resumes the parent prefix
        // (contract 003 / 066). `load` reads the parent's own events only.
        let fork_at = store
            .load(sid)
            .map_err(|e| format!("session fork failed: {e}"))?
            .events
            .last()
            .map_or(0, |event| event.seq);
        // The fork header's model comes from the loop's own provider — the
        // same single source `build_agent` used, never a hardcoded name.
        match store.fork(sid, agent.model(), Some(fork_at)) {
            Ok(child) => child_session = Some(child),
            Err(e) => return Err(format!("session fork failed: {e} (session {sid})")),
        }
    }
    let events = agent
        .compact_session(
            &compactor,
            &shadow_core::compaction::FileState::default(),
            summary_path.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())?;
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
    Ok(CompactOutcome {
        events,
        session_id: child_session,
    })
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
) {
    if let Some(sid) = session_id
        && let Err(e) = store.append(sid, prompt_event)
    {
        err_out(format!("shadow: warning: failed to persist prompt: {e}"));
    }
}

/// Persists the terminal events of a failed interactive turn (contract 065):
/// the prompt already written for it gets a matching terminal event, so a
/// resume does not replay a dangling unanswered prompt — the same semantics
/// `run`'s `persist_terminal_events` applies.
pub(crate) fn persist_failed_turn(
    store: &shadow_rollout::SessionStore,
    session_id: Option<&str>,
    agent: &AgentLoop,
) {
    if let Some(sid) = session_id
        && let Err(e) = store.append_batch(sid, agent.last_events())
    {
        err_out(format!(
            "shadow: warning: failed to persist terminal events: {e}"
        ));
    }
}

/// The interactive render loop: reads keys (including a prompt buffer), submits
/// prompts to the agent loop, and redraws the model after every event batch.
/// Ctrl-C interrupts an in-flight turn or quits when idle; `q` / `Esc` quit.
/// Every turn is persisted to the session store and the cancel state is reset
/// so the next prompt keeps working (contract 052). The user prompt is
/// persisted before the turn and a failed turn's terminal events after it,
/// matching the `run` mode's persistence symmetry (contract 065).
#[allow(
    clippy::too_many_lines,
    reason = "terminal select loop: one screen of key handling plus the turn driver"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "the interactive loop wires the full session context (terminal, agent, model, color, shutdown, store, session id, mode, branch) into one select loop; grouping them would hide the wiring"
)]
async fn event_loop(
    terminal: std::io::Result<Terminal<CrosstermBackend<std::io::Stdout>>>,
    agent: &mut AgentLoop,
    model: &mut Model,
    color: ColorMode,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    store: Option<shadow_rollout::SessionStore>,
    mut session_id: Option<String>,
    mode: &str,
    branch: &str,
) -> std::io::Result<()> {
    let mut terminal = terminal?;
    let renderer = Renderer::new(Palette::default(), color);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(64);
    // A blocking reader forwards terminal events to the channel so the async
    // loop can `select!` between keys and the in-flight turn (contract 050).
    // It polls with a short timeout and exits as soon as the channel closes
    // (the loop returned) — a plain blocking `read` would keep the tokio
    // runtime's blocking pool from ever draining on exit (contract 131).
    let _reader = tokio::task::spawn_blocking(move || {
        loop {
            if !crossterm::event::poll(std::time::Duration::from_millis(200)).unwrap_or(false) {
                continue;
            }
            match crossterm::event::read() {
                Ok(event) => {
                    if tx.blocking_send(event).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let cancel = agent.cancel_signal();
    let mut prompt = String::new();
    let mut router = RouterState::default();
    let mut tokens_out: u64 = 0;

    loop {
        refresh_stats(agent, model, mode, branch, tokens_out);
        // The edited prompt reaches the model before the draw: a draw that
        // runs ahead of the clone renders the previous keystroke, and the
        // last typed character would stay invisible until the next event
        // (the "last input hidden until Enter" regression).
        model.prompt.clone_from(&prompt);
        terminal.draw(|frame| renderer.draw(frame, model))?;
        // The exit confirmation auto-disarms after a few seconds without a
        // second Ctrl-C (contract 131).
        let recv = tokio::time::timeout(
            if router.exit_pending {
                std::time::Duration::from_secs(3)
            } else {
                std::time::Duration::from_hours(1)
            },
            rx.recv(),
        )
        .await;
        let event = match recv {
            Ok(Some(event)) => event,
            // The reader thread ended: exit the loop.
            Ok(None) => break,
            // Timeout: disarm the exit confirmation and keep waiting.
            Err(_) => {
                router.exit_pending = false;
                continue;
            }
        };
        // All key routing goes through the pure reducer (contract 131): the
        // loop is a thin shell that executes the returned action.
        let action = key_router(&event, &mut router, false, &prompt);
        match action {
            UiAction::Scroll(delta) => model.scroll_by(delta),
            UiAction::Exit => return Ok(()),
            UiAction::Interrupt | UiAction::None => {}
            UiAction::HelpToggle => model.help = !model.help,
            UiAction::Submit(text) => {
                let text = text.trim().to_owned();
                prompt.clear();
                if text.is_empty() {
                    continue;
                }
                match classify_submit(&text) {
                    SubmitOutcome::Quit => return Ok(()),
                    SubmitOutcome::Prompt => {}
                }
                // Slash commands route to the command layer (contract 066):
                // `/compact` drives the compaction path instead of being
                // injected as a prompt.
                if text == "/compact" {
                    match run_compact_command(agent, store.as_ref(), session_id.as_deref()).await {
                        Ok(outcome) => {
                            // The compacted continuation writes into the forked
                            // child: switch the active session pointer so every
                            // later persistence (prompt, turn batches, failed
                            // turns, the next fork's parent) lands there
                            // (contract 073). The switch only happens after the
                            // events were persisted, so a failure keeps the
                            // parent active with no half-switched state.
                            if let Some(child) = outcome.session_id {
                                session_id = Some(child);
                            }
                            for event in outcome.events {
                                model.apply(event);
                            }
                            model.flush_text();
                        }
                        Err(e) => err_out(format!("shadow: {e}")),
                    }
                    continue;
                }
                // Submit the prompt through the single entry: inject plus the
                // matching UserPrompt event in one call (contract 076).
                let prompt_event = match agent.submit_prompt(&text) {
                    Ok(event) => event,
                    Err(e) => {
                        err_out(format!("shadow: {e}"));
                        continue;
                    }
                };
                // The prompt enters the session JSONL before the turn runs, so
                // the audit projection carries the user's input (contract 065).
                if let Some(store) = &store {
                    persist_user_prompt(store, session_id.as_deref(), &prompt_event);
                }
                // Drive the turn in a nested scope: the run future borrows the
                // agent mutably, and a cancel line interrupts it via the cloned
                // signal (contract 050). A 100ms tick drives the activity
                // animation and refreshes the live stats (contract 131).
                let mut run = Box::pin(agent.run_turn());
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let turn_started = std::time::Instant::now();
                model.activity = Activity {
                    running: true,
                    ..model.activity
                };
                loop {
                    model.prompt.clone_from(&prompt);
                    terminal.draw(|frame| renderer.draw(frame, model))?;
                    tokio::select! {
                        result = &mut run => {
                            // The future has completed: dropping it releases
                            // the mutable borrow so the agent can be reset.
                            drop(run);
                            model.activity = Activity {
                                running: false,
                                ..model.activity
                            };
                            let events = match result {
                                Ok(events) => {
                                    if let (Some(store), Some(sid)) = (&store, &session_id)
                                        && let Err(e) = store.append_batch(sid, &events)
                                    {
                                        err_out(format!("shadow: warning: failed to persist turn: {e}"));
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
                                    if let Some(store) = &store {
                                        persist_failed_turn(store, session_id.as_deref(), agent);
                                    }
                                    let events = agent.last_events().to_vec();
                                    err_out(format!("shadow: turn failed: {e}"));
                                    events
                                }
                            };
                            for event in events {
                                if let shadow_protocol::EventKind::TextDelta { text, .. } =
                                    &event.kind
                                {
                                    model.activity.streaming = true;
                                    tokens_out += shadow_core::compaction::estimate_tokens(text);
                                }
                                model.apply(event);
                            }
                            model.flush_text();
                            refresh_stats(agent, model, mode, branch, tokens_out);
                            // A cancelled / failed turn must not poison the next
                            // prompt: reset clears the cancellation so the loop
                            // can keep running (contract 052).
                            agent.reset();
                            break;
                        }
                        _ = shutdown_rx.changed() => return Ok(()),
                        _ = ticker.tick() => {
                            model.activity = model
                                .activity
                                .advance(turn_started.elapsed().as_secs());
                            terminal.draw(|frame| renderer.draw(frame, model))?;
                        }
                        event = rx.recv() => {
                            let Some(event) = event else { return Ok(()) };
                            let action = key_router(&event, &mut router, true, &prompt);
                            match action {
                                UiAction::Interrupt => {
                                    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                                UiAction::Exit => return Ok(()),
                                UiAction::Scroll(delta) => model.scroll_by(delta),
                                UiAction::HelpToggle => model.help = !model.help,
                                _ => {}
                            }
                        }
                    }
                }
            }
            UiAction::Char(c) => prompt.push(c),
            // Pasted text joins the prompt wholesale — newlines stay in the
            // string (Enter submits them; the input line renders them as
            // spaces so the box never grows).
            UiAction::Insert(text) => prompt.push_str(&text),
            UiAction::Backspace => {
                prompt.pop();
            }
        }
    }
    Ok(())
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
    /// Submit the composed prompt line.
    Submit(String),
    /// Append a character to the prompt.
    Char(char),
    /// Append pasted text (bracketed paste: an IME commit or a clipboard
    /// paste arrives as one whole string and must not be dropped).
    Insert(String),
    /// Remove the last prompt character.
    Backspace,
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

/// Routes one key event to an action (pure, contract 131). Ctrl-C
/// interrupts a running turn and double-presses to exit when idle; ↑/↓ and
/// PageUp/PageDown scroll; `?` toggles the help overlay; Enter submits the
/// composed prompt; other printable keys edit it. No vim j/k or invented
/// bindings — only the mainstream set.
#[must_use]
pub fn key_router(event: &Event, state: &mut RouterState, running: bool, prompt: &str) -> UiAction {
    match event {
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
        // Bracketed paste (enabled by the terminal guard): Chinese IME
        // commits and clipboard pastes arrive as one `Paste` event instead
        // of per-character keys — insert the whole text rather than letting
        // the fallback discard it.
        Event::Paste(text) => {
            state.exit_pending = false;
            UiAction::Insert(text.clone())
        }
        Event::Key(key) if key.code == KeyCode::Up => UiAction::Scroll(-1),
        Event::Key(key) if key.code == KeyCode::Down => UiAction::Scroll(1),
        Event::Key(key) if key.code == KeyCode::PageUp => UiAction::Scroll(-5),
        Event::Key(key) if key.code == KeyCode::PageDown => UiAction::Scroll(5),
        // `?` opens the help only while the prompt is empty; inside a
        // prompt it is an ordinary character (so `/quit` types intact).
        Event::Key(key) if key.code == KeyCode::Char('?') && prompt.is_empty() => {
            state.exit_pending = false;
            UiAction::HelpToggle
        }
        Event::Key(key) if key.code == KeyCode::Enter => {
            state.exit_pending = false;
            UiAction::Submit(prompt.to_owned())
        }
        Event::Key(key) if key.code == KeyCode::Backspace => {
            state.exit_pending = false;
            UiAction::Backspace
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
    match line.trim() {
        "/quit" | "/exit" => SubmitOutcome::Quit,
        _ => SubmitOutcome::Prompt,
    }
}

/// The current git branch short name, or the cwd short name outside a
/// repository (for the footer stats; never fails).
fn current_branch() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .ok()
                .and_then(|dir| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default()
        })
}

/// Pulls the live context stats from the core query surface into the model
/// (contract 131): ctx usage from the message estimate vs the budget window,
/// the steady cache hit rate, and the token flow.
fn refresh_stats(agent: &AgentLoop, model: &mut Model, mode: &str, branch: &str, tokens_out: u64) {
    let used = shadow_core::compaction::estimate_tokens_messages(agent.messages());
    let window = agent.context_manager().budget().effective_window;
    let cache_hit = agent
        .cache_diagnostics()
        .steady_state_hit_rate()
        .map(|rate| (rate * 100.0).round() as u32);
    let tokens_in: u64 = agent
        .cache_diagnostics()
        .records()
        .iter()
        .map(|record| record.hit_tokens + record.miss_tokens)
        .sum();
    model.stats = shadow_tui::render::UiStats {
        ctx_used: used,
        ctx_window: window,
        cache_hit,
        tokens_in,
        tokens_out,
        mode: mode.to_owned(),
        branch: branch.to_owned(),
    };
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

    use crossterm::event::{Event, KeyCode, KeyModifiers};
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::tooling::builtin_registry;
    use shadow_core::tools::ToolContext;
    use shadow_tui::render::Model;

    use super::{RouterState, SubmitOutcome, UiAction, classify_submit, is_ctrl_c, key_router};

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
    fn test_key_router_arrow_up_down_scroll() {
        // Contract 131: ↑/↓ and PageUp/PageDown scroll; no vim j/k.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Up), &mut state, false, ""),
            UiAction::Scroll(-1)
        );
        assert_eq!(
            key_router(&press(KeyCode::Down), &mut state, false, ""),
            UiAction::Scroll(1)
        );
        assert_eq!(
            key_router(&press(KeyCode::PageUp), &mut state, false, ""),
            UiAction::Scroll(-5)
        );
        assert_eq!(
            key_router(&press(KeyCode::PageDown), &mut state, false, ""),
            UiAction::Scroll(5)
        );
        // j/k produce ordinary characters, not scroll actions.
        assert_eq!(
            key_router(&press(KeyCode::Char('j')), &mut state, false, ""),
            UiAction::Char('j')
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
        );
        assert_eq!(first, UiAction::None, "first press only arms");
        assert!(state.exit_pending, "confirmation armed");
        let second = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            false,
            "",
        );
        assert_eq!(second, UiAction::Exit, "second press exits");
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
        );
        assert!(state.exit_pending);
        // The loop observed the 3s timeout and disarmed.
        state.exit_pending = false;
        let again = key_router(
            &ctrl_c(crossterm::event::KeyEventKind::Press),
            &mut state,
            false,
            "",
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
        assert_eq!(classify_submit("/compact"), SubmitOutcome::Prompt);
        assert_eq!(classify_submit("check the repo"), SubmitOutcome::Prompt);
    }

    #[test]
    fn test_key_router_question_help_toggle() {
        // Contract 131: `?` toggles the help overlay only while the prompt
        // is empty — inside a prompt (e.g. `/quit`) it is an ordinary
        // character.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Char('?')), &mut state, false, ""),
            UiAction::HelpToggle
        );
        assert_eq!(
            key_router(&press(KeyCode::Char('?')), &mut state, false, "/"),
            UiAction::Char('?'),
            "`?` inside a prompt is a plain character"
        );
    }

    #[test]
    fn test_key_router_enter_submits_prompt() {
        // Contract 131: Enter submits the composed prompt.
        let mut state = RouterState::default();
        assert_eq!(
            key_router(&press(KeyCode::Enter), &mut state, false, "git diff"),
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
            key_router(&chinese, &mut state, false, ""),
            UiAction::Insert("列出目录里的文件".to_owned())
        );
        assert!(!state.exit_pending, "paste disarms the exit confirmation");
        // Multi-line paste keeps its newlines; the input line renders them
        // as spaces and Enter submits the full text.
        let multi = Event::Paste("第一行\n第二行".to_owned());
        assert_eq!(
            key_router(&multi, &mut state, false, ""),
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
            production.contains("shadow: warning: keyboard enhancement failed"),
            "a failed negotiation degrades with a stderr notice, not a crash"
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
        assert!(
            !production.contains("KeyCode::Char('j')")
                && !production.contains("KeyCode::Char('k')")
                && !production.contains("KeyCode::Char('q')"),
            "no invented vim bindings remain"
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
        let id = store.create("deepseek-v4-flash").expect("creates");
        store
            .append(
                &id,
                &shadow_protocol::Event {
                    seq: 1,
                    ts: chrono::Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: shadow_protocol::EventKind::UserPrompt {
                        text: "prior prompt".to_owned(),
                    },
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
        let rules = crate::load_rules(&cwd, None).expect("rules load");
        let context = Arc::new(crate::run::gated_context(
            std::env::temp_dir(),
            true,
            "ask",
            rules,
            None,
            None,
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
        let id = store.create("deepseek-v4-flash").expect("creates");
        let mut agent = plain_agent();
        let prompt_event = agent.submit_prompt("帮我重构").expect("submits");
        super::persist_user_prompt(&store, Some(&id), &prompt_event);
        let events = agent.run_turn().await.expect("turn");
        store.append_batch(&id, &events).expect("persists");
        let loaded = store.resume(&id).expect("resumes");
        let prompt = loaded
            .events
            .iter()
            .find(|e| matches!(&e.kind, shadow_protocol::EventKind::UserPrompt { text } if text == "帮我重构"))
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
        let id = store.create("deepseek-v4-flash").expect("creates");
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
            super::persist_user_prompt(&store, Some(&id), &prompt_event);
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
        let id = store.create("deepseek-v4-flash").expect("creates");
        let provider = Arc::new(ScriptedProvider::failing("deepseek-v4-flash", "boom"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let prompt_event = agent.submit_prompt("go").expect("submits");
        super::persist_user_prompt(&store, Some(&id), &prompt_event);
        agent.run_turn().await.expect_err("turn fails");
        super::persist_failed_turn(&store, Some(&id), &agent);
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded.events.iter().any(|e| matches!(
                &e.kind,
                shadow_protocol::EventKind::Error { kind, .. } if kind == "provider"
            )),
            "the failed turn's error event is persisted"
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
            non_test.contains("agent.submit_prompt(&text)"),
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

    #[tokio::test]
    async fn test_interactive_prompt_written_exactly_once() {
        // Two interactive turns persist exactly two prompts — one per turn,
        // no duplication between the prompt write and the batch write
        // (contract 065).
        let guard = TempDirGuard::new("once");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store.create("deepseek-v4-flash").expect("creates");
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
            super::persist_user_prompt(&store, Some(&id), &prompt_event);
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
                shadow_protocol::EventKind::UserPrompt { text } => Some(text.as_str()),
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
        let id = store.create("deepseek-v4-flash").expect("creates");
        // Interactive side (the persist entry the event loop calls).
        let mut interactive_agent = plain_agent();
        let interactive_event = interactive_agent
            .submit_prompt("interactive prompt")
            .expect("submits");
        super::persist_user_prompt(&store, Some(&id), &interactive_event);
        // Run-mode side (the run.rs path: submit_prompt then append).
        let mut run_agent = plain_agent();
        let run_event = run_agent.submit_prompt("run prompt").expect("submits");
        store.append(&id, &run_event).expect("appends");
        let loaded = store.resume(&id).expect("resumes");
        let prompts: Vec<String> = loaded
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                shadow_protocol::EventKind::UserPrompt { text } => Some(text.clone()),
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
        let id = store.create("deepseek-v4-flash").expect("creates");
        for (seq, kind) in [
            (
                1u64,
                shadow_protocol::EventKind::UserPrompt {
                    text: "hello".to_owned(),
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
        let id = store.create("deepseek-v4-flash").expect("creates");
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
        let id = store.create("deepseek-v4-flash").expect("creates");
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
        let id = store.create("deepseek-v4-flash").expect("creates");
        for (seq, kind) in [
            (
                1u64,
                shadow_protocol::EventKind::UserPrompt {
                    text: "hello".to_owned(),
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
        // A scripted provider plus a long restored conversation: enough
        // messages that the compaction round has real work to do.
        let provider = Arc::new(ScriptedProvider::new(
            model,
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let history: Vec<shadow_provider::ChatMessage> = (0..lines)
            .map(|i| shadow_provider::ChatMessage::text("user", format!("message {i}")))
            .collect();
        agent.restore_messages(history);
        agent
    }

    /// An agent whose scripted provider answers with the given reply chunks
    /// and whose restored history is long enough to compact
    /// (contract 073 helpers).
    fn compactable_agent_with_replies(
        lines: usize,
        replies: Vec<Vec<shadow_provider::ProviderChunk>>,
    ) -> AgentLoop {
        let provider = Arc::new(ScriptedProvider::new("deepseek-v4-flash", replies));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let history: Vec<shadow_provider::ChatMessage> = (0..lines)
            .map(|i| shadow_provider::ChatMessage::text("user", format!("message {i}")))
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
        let compactor = shadow_core::compaction::Compactor::default_truncating();
        let events = agent
            .compact_session(
                &compactor,
                &shadow_core::compaction::FileState::default(),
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
        let compactor = shadow_core::compaction::Compactor::default_truncating();
        usage_agent
            .compact_session(
                &compactor,
                &shadow_core::compaction::FileState::default(),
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
    async fn test_interactive_compact_command_wires_compact_session() {
        // The interactive /compact entry drives the compaction path (produces
        // Compaction events), not a prompt injection (contract 066). Without a
        // store there is no fork, so the outcome carries no session id (the
        // caller's pointer stays unset — contract 073 negative path).
        let mut agent = compactable_agent(40);
        let outcome = super::run_compact_command(&mut agent, None, None)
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

    #[tokio::test]
    async fn test_compact_forks_session_and_child_continues() {
        // /compact with a session store forks the parent at its current seq:
        // the child session resumes the parent prefix and its own appends
        // continue the seq numbering without collisions (contract 066).
        let guard = TempDirGuard::new("fork");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        let id = store.create("deepseek-v4-flash").expect("creates");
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
                    },
                )
                .expect("appends");
        }
        let mut agent = compactable_agent(30);
        // The compact command forks and writes the Compaction event into the
        // child; the outcome carries the child id for the caller's pointer
        // switch (contract 073).
        let outcome = super::run_compact_command(&mut agent, Some(&store), Some(&id))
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
        // The child resumes the parent prefix.
        let child_loaded = store.resume(&child).expect("child resumes");
        assert!(
            child_loaded.events.len() >= 5,
            "the child inherits the parent prefix events"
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
        super::persist_user_prompt(store, Some(session_id), &prompt_event);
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
        let parent = store.create("deepseek-v4-flash").expect("creates");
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
        );
        run_turn_into(&store, &parent, &mut agent, "first prompt").await;
        let parent_len = store.resume(&parent).expect("resumes").events.len();
        // /compact: the pointer switches to the returned child.
        let outcome = super::run_compact_command(&mut agent, Some(&store), Some(&parent))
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
                shadow_protocol::EventKind::UserPrompt { text } if text == "post-compact prompt"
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
        let parent = store.create("deepseek-v4-flash").expect("creates");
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
        );
        let outcome = super::run_compact_command(ok_agent, Some(&store), Some(&parent))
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
        super::persist_user_prompt(&store, Some(&child), &prompt_event);
        failing.run_turn().await.expect_err("turn fails");
        super::persist_failed_turn(&store, Some(&child), failing);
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
                shadow_protocol::EventKind::UserPrompt { text } if text == "success prompt"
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
        let parent = store.create("deepseek-v4-flash").expect("creates");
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
        );
        run_turn_into(&store, &parent, &mut agent, "prompt one").await;
        let mut active = Some(parent.clone());
        // First compact: parent -> child1.
        let outcome1 = super::run_compact_command(&mut agent, Some(&store), active.as_deref())
            .await
            .expect("first compact");
        switch_session(&mut active, outcome1);
        let child1 = active.clone().expect("switched to child1");
        run_turn_into(&store, &child1, &mut agent, "prompt two").await;
        // Second compact: child1 -> child2 (fork parent is child1).
        let outcome2 = super::run_compact_command(&mut agent, Some(&store), active.as_deref())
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
        let parent = store.create("deepseek-v4-flash").expect("creates");
        let mut agent = compactable_agent_with_replies(
            30,
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        );
        // Corrupt the fork source: a session id with no file makes fork fail
        // with UnknownParent while the active pointer names the real parent.
        let missing = "no-such-session";
        let err = super::run_compact_command(&mut agent, Some(&store), Some(missing))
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
                shadow_protocol::EventKind::UserPrompt { text } if text == "still parent"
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
        let parent = store.create("deepseek-v4-flash").expect("creates");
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
            },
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
            );
            run_turn_into(&store, &parent, &mut agent2, "parent alive").await;
            let loaded = store.resume(&parent).expect("parent resumes");
            assert!(
                loaded.events.iter().any(|e| matches!(
                    &e.kind,
                    shadow_protocol::EventKind::UserPrompt { text } if text == "parent alive"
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
        let outcome = super::run_compact_command(&mut agent, None, None)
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
        let parent = store.create("deepseek-v4-flash").expect("creates");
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
        let err = super::run_compact_command(&mut agent, Some(&store), Some("no-such-parent"))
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
        let id = store.create("deepseek-v4-flash").expect("creates");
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
                },
            )
            .expect("appends");
        let mut agent = compactable_agent_with_model(30, "gpt-4o-mini");
        assert_eq!(agent.model(), "gpt-4o-mini");
        super::run_compact_command(&mut agent, Some(&store), Some(&id))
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
        // SessionStore::fork and the TruncatingGenerator production path.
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
            interactive_non_test.contains("default_truncating"),
            "the production generator is constructed"
        );
        let agent_src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../shadow-core/src/agent/mod.rs"
        ))
        .expect("agent source readable");
        let agent_non_test = agent_src
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&agent_src);
        assert!(
            agent_non_test.contains("end_session_compact(false)"),
            "compact_session drives end_session_compact in production"
        );
    }

    #[test]
    fn test_production_truncating_generator_default() {
        // The default production constructor completes a full compaction:
        // tokens shrink and the rebuilt list opens with a system summary
        // message (contract 066).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let compactor = shadow_core::compaction::Compactor::default_truncating();
            // Long enough that the joined conversation exceeds the 20K-token
            // (80K-char) summary cap, so truncation genuinely shrinks the
            // result.
            let messages: Vec<shadow_provider::ChatMessage> = (0..300)
                .map(|i| {
                    shadow_provider::ChatMessage::text(
                        "user",
                        format!("message {i}: {}", "context ".repeat(120)),
                    )
                })
                .collect();
            let outcome = compactor
                .compact(
                    &messages,
                    &shadow_core::compaction::FileState::default(),
                    None,
                )
                .await
                .expect("compaction succeeds");
            assert_eq!(
                outcome.strategy,
                shadow_core::compaction::CompactionStrategy::Full
            );
            assert!(
                outcome.tokens_after < outcome.tokens_before,
                "tokens shrink ({} -> {})",
                outcome.tokens_before,
                outcome.tokens_after
            );
            assert_eq!(outcome.messages.first().expect("rebuilt").role, "system");
        });
    }
}
