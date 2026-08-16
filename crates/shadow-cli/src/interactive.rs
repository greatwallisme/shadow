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
use shadow_rollout::SessionStore;
use shadow_tui::env::{
    ColorMode, CrosstermControl, Mode, TermContext, TerminalGuard, install_signal_loop,
};
use shadow_tui::render::{Model, Palette, Renderer};

use crate::{err_out, out};

/// Restores a session's event history from the on-disk store.
fn restore_events(
    session_id: &str,
) -> Result<Vec<shadow_protocol::Event>, shadow_rollout::SessionError> {
    let root = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".shadow");
    let store = SessionStore::new(root);
    Ok(store.resume(session_id)?.events)
}

/// Runs the interactive mode.
pub async fn run(resume: Option<String>, no_approve: bool) -> ExitCode {
    let mut session_id: Option<String> = None;
    let agent = match build_agent(resume.as_deref(), no_approve, &mut session_id).await {
        Ok(agent) => agent,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let restored = match &session_id {
        Some(id) => match restore_events(id) {
            Ok(events) => events,
            Err(e) => {
                err_out(format!("shadow: resume failed: {e}"));
                return ExitCode::from(1);
            }
        },
        None => Vec::new(),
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
/// created so interactive turns persist like `run`.
async fn build_agent(
    resume: Option<&str>,
    no_approve: bool,
    session_id: &mut Option<String>,
) -> Result<AgentLoop, String> {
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
        let last_turn = crate::run::seed_from_session(&mut agent, id)?;
        agent.set_turn_counter(last_turn);
        *session_id = Some(id.to_owned());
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
    }
    Ok(agent)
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

/// The interactive render loop: reads keys (including a prompt buffer), submits
/// prompts to the agent loop, and redraws the model after every event batch.
/// Ctrl-C interrupts an in-flight turn or quits when idle; `q` / `Esc` quit.
/// Every turn is persisted to the session store and the cancel state is reset
/// so the next prompt keeps working (contract 052).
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
                if let Err(e) = agent.inject(&text) {
                    err_out(format!("shadow: {e}"));
                    continue;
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
                                    // 052).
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
        let last_turn = crate::run::seed_from_store(&mut agent, &id, &store).expect("seeds");
        agent.set_turn_counter(last_turn);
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
}
