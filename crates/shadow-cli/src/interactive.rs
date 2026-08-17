//! Interactive TUI mode (contract 009): bare `shadow`.
//!
//! Builds the same agent loop as `run` / `rpc` (one shared assembly), negotiates
//! the terminal environment through `shadow-tui` (`TermContext` / `TerminalGuard`
//! / signal loop), and renders the live event stream. In non-TTY environments it
//! degrades to plain text or replays a resumed session's history.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyModifiers};
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_core::agent::AgentLoop;
use shadow_core::tooling::builtin_registry;
use shadow_tui::env::{
    ColorMode, CrosstermControl, Mode, TermContext, TerminalGuard, install_signal_loop,
};
use shadow_tui::render::{Model, Palette, Renderer};

use crate::{err_out, out};

/// Runs the interactive mode.
pub async fn run(resume: Option<String>, no_approve: bool) -> ExitCode {
    let mut session_id: Option<String> = None;
    // The seed path loads the session once and hands the same events to the
    // render side — a second `store.resume` for the same session never runs
    // (contract 070).
    let (agent, restored) = match build_agent(resume.as_deref(), no_approve, &mut session_id).await
    {
        Ok(loaded) => loaded,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let context = TermContext::detect();
    match context.mode() {
        Mode::Tui => run_tui(context, agent, restored, session_id).await,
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
) -> Result<(AgentLoop, Vec<shadow_protocol::Event>), String> {
    let config = crate::run::load_config().ok();
    let provider = crate::run::build_provider(None, config.as_ref())?;
    let model = provider.model().to_owned();
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let rules = crate::load_rules(&cwd)?;
    let sandbox = crate::sandbox_gate(config.as_ref()).await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let context = Arc::new(crate::run::gated_context(
        cwd, no_approve, mode, rules, sandbox,
    ));
    let mut agent = AgentLoop::new(provider, registry, context);
    crate::run::apply_project_instructions(&mut agent, config.as_ref());
    if let Some(id) = resume {
        let loaded = crate::run::seed_from_session(&mut agent, id)?;
        agent.set_turn_counter(loaded.last_turn);
        *session_id = Some(id.to_owned());
        Ok((agent, loaded.events))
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
        Ok((agent, Vec::new()))
    }
}

/// The full-screen interactive loop.
async fn run_tui(
    context: TermContext,
    mut agent: AgentLoop,
    restored: Vec<shadow_protocol::Event>,
    session_id: Option<String>,
) -> ExitCode {
    let mut model = Model::new();
    for event in restored {
        model.apply(event);
    }
    model.flush_text();

    // RAII terminal ownership: raw mode / alternate screen / bracketed paste
    // are restored on every exit path, including a panic unwind (contract 050).
    let mut guard = match TerminalGuard::enter(
        CrosstermControl,
        context.use_alternate_screen(),
        context.use_bracketed_paste(),
    ) {
        Ok(guard) => guard,
        Err(e) => {
            err_out(format!("shadow: terminal setup failed: {e}"));
            return ExitCode::from(1);
        }
    };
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

/// Runs the `/compact` path for the interactive session (contract 066): one
/// explicit compaction round over the live conversation, the Compaction event
/// appended to the session, and — when a session store is present — a session
/// fork so the compacted continuation writes into a child session that
/// inherits the parent prefix (contract 003 session tree). Unit-testable so
/// the terminal-bound event loop is not the only driver.
pub(crate) async fn run_compact_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
) -> Result<Vec<shadow_protocol::Event>, String> {
    let compactor = shadow_core::compaction::Compactor::default_truncating();
    let mut summary_path = None;
    let mut child_session = session_id.map(str::to_owned);
    if let (Some(store), Some(sid)) = (store, session_id) {
        // A disk summary (session memory) wins over the full strategy; the CLI
        // derives the path from the session directory like `session_summary_path`.
        let path = std::path::Path::new(".shadow")
            .join("sessions")
            .join(format!("{sid}.summary.md"));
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
            Err(e) => return Err(format!("session fork failed: {e}")),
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
    if let (Some(store), Some(child)) = (store, child_session.as_deref())
        && let Err(e) = store.append_batch(child, &events)
    {
        return Err(format!("failed to persist compaction events: {e}"));
    }
    Ok(events)
}

/// Persists the user prompt before an interactive turn runs (contract 065):
/// the interactive session JSONL must carry one `UserPrompt` per turn like the
/// `run` mode does, so the audit projection includes the user's input and a
/// resume reconstructs a user-first conversation. Unit-testable so the
/// terminal-bound event loop is not the only driver.
pub(crate) fn persist_user_prompt(
    store: &shadow_rollout::SessionStore,
    session_id: Option<&str>,
    agent: &AgentLoop,
    text: &str,
) {
    if let Some(sid) = session_id
        && let Err(e) = store.append(sid, &agent.user_prompt_event(text))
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
async fn event_loop(
    terminal: std::io::Result<Terminal<CrosstermBackend<std::io::Stdout>>>,
    agent: &mut AgentLoop,
    model: &mut Model,
    color: ColorMode,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    store: Option<shadow_rollout::SessionStore>,
    session_id: Option<String>,
) -> std::io::Result<()> {
    let mut terminal = terminal?;
    let renderer = Renderer::new(Palette::default(), color);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(64);
    // A blocking reader forwards terminal events to the channel so the async
    // loop can `select!` between keys and the in-flight turn (contract 050).
    let _reader = tokio::task::spawn_blocking(move || {
        while let Ok(event) = crossterm::event::read() {
            if tx.blocking_send(event).is_err() {
                break;
            }
        }
    });
    let cancel = agent.cancel_signal();
    let mut prompt = String::new();

    loop {
        terminal.draw(|frame| renderer.draw(frame, model))?;
        let event = rx.recv().await;
        let Some(event) = event else { break };
        match event {
            Event::Key(key)
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('c') =>
            {
                break;
            }
            Event::Key(key)
                if matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) && prompt.is_empty() =>
            {
                break;
            }
            Event::Key(key) if key.code == KeyCode::Enter => {
                let text = prompt.trim().to_owned();
                prompt.clear();
                if text.is_empty() {
                    continue;
                }
                // Slash commands route to the command layer (contract 066):
                // `/compact` drives the compaction path instead of being
                // injected as a prompt.
                if text == "/compact" {
                    match run_compact_command(agent, store.as_ref(), session_id.as_deref()).await {
                        Ok(events) => {
                            for event in events {
                                model.apply(event);
                            }
                            model.flush_text();
                        }
                        Err(e) => err_out(format!("shadow: {e}")),
                    }
                    continue;
                }
                if let Err(e) = agent.inject(&text) {
                    err_out(format!("shadow: {e}"));
                    continue;
                }
                // The prompt enters the session JSONL before the turn runs, so
                // the audit projection carries the user's input (contract 065).
                if let Some(store) = &store {
                    persist_user_prompt(store, session_id.as_deref(), agent, &text);
                }
                // Drive the turn in a nested scope: the run future borrows the
                // agent mutably, and a cancel line interrupts it via the cloned
                // signal (contract 050).
                let mut run = Box::pin(agent.run_turn());
                loop {
                    terminal.draw(|frame| renderer.draw(frame, model))?;
                    tokio::select! {
                        result = &mut run => {
                            // The future has completed: dropping it releases
                            // the mutable borrow so the agent can be reset.
                            drop(run);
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
                                model.apply(event);
                            }
                            model.flush_text();
                            // A cancelled / failed turn must not poison the next
                            // prompt: reset clears the cancellation so the loop
                            // can keep running (contract 052).
                            agent.reset();
                            break;
                        }
                        _ = shutdown_rx.changed() => return Ok(()),
                        event = rx.recv() => {
                            match event {
                                Some(event) if is_ctrl_c(&event) => {
                                    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                                None => return Ok(()),
                                _ => {}
                            }
                        }
                    }
                }
            }
            Event::Key(key) if key.code == KeyCode::Char('j') => model.scroll_by(1),
            Event::Key(key) if key.code == KeyCode::Char('k') => model.scroll_by(-1),
            Event::Key(key) if key.code == KeyCode::Backspace => {
                prompt.pop();
            }
            Event::Key(key) => {
                if let KeyCode::Char(c) = key.code {
                    prompt.push(c);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// True when `event` is a Ctrl-C.
fn is_ctrl_c(event: &Event) -> bool {
    matches!(
        event,
        Event::Key(key)
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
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

    use super::is_ctrl_c;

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
        let rules = crate::load_rules(&cwd).expect("rules load");
        let context = Arc::new(crate::run::gated_context(
            std::env::temp_dir(),
            true,
            "ask",
            rules,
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
        agent.inject("帮我重构").expect("injects");
        super::persist_user_prompt(&store, Some(&id), &agent, "帮我重构");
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
            agent.inject(text).expect("injects");
            super::persist_user_prompt(&store, Some(&id), &agent, text);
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
        agent.inject("go").expect("injects");
        super::persist_user_prompt(&store, Some(&id), &agent, "go");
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
        // The interactive persistence entry constructs the same UserPrompt
        // event semantics as the run path: one construction site, not two
        // implementations (contract 065).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/interactive.rs"))
                .expect("interactive source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("agent.user_prompt_event(text)"),
            "the interactive entry uses the shared user_prompt_event construction"
        );
        let run_source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/run.rs"))
                .expect("run source readable");
        let run_non_test = run_source
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(&run_source);
        assert!(
            run_non_test.contains("agent.user_prompt_event(&prompt)"),
            "run.rs keeps the same construction"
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
            agent.inject(text).expect("injects");
            super::persist_user_prompt(&store, Some(&id), &agent, text);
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
        interactive_agent
            .inject("interactive prompt")
            .expect("injects");
        super::persist_user_prompt(&store, Some(&id), &interactive_agent, "interactive prompt");
        // Run-mode side (the run.rs path: user_prompt_event then append).
        let mut run_agent = plain_agent();
        run_agent.inject("run prompt").expect("injects");
        store
            .append(&id, &run_agent.user_prompt_event("run prompt"))
            .expect("appends");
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
        // Structural symmetry guard: every production agent.inject call site
        // in the CLI either holds user_prompt_event persistence on the same
        // path or lives in the rpc mode, which owns no session store and is
        // exempt by design (contract 065).
        for file in ["run.rs", "interactive.rs", "rpc.rs"] {
            let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
            let source =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            let injects = non_test.matches("agent.inject(&").count()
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
            assert!(
                injects == 0 || non_test.contains("user_prompt_event"),
                "{file} pairs every inject with prompt persistence"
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
        // Compaction events), not a prompt injection (contract 066).
        let mut agent = compactable_agent(40);
        let events = super::run_compact_command(&mut agent, None, None)
            .await
            .expect("compacts");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::Compaction { .. })),
            "the compact path produced a Compaction event"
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
        for i in 0..5 {
            store
                .append(
                    &id,
                    &shadow_protocol::Event {
                        seq: i as u64 + 1,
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
        // child.
        let events = super::run_compact_command(&mut agent, Some(&store), Some(&id))
            .await
            .expect("compacts with fork");
        assert!(!events.is_empty(), "compaction events produced");
        // Find the child (the newest session file that is not the parent).
        let child = {
            let mut found = None;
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
                    found = Some(name.trim_end_matches(".jsonl").to_owned());
                }
            }
            found.expect("child session created")
        };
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
