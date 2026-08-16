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
pub async fn run(resume: Option<String>) -> ExitCode {
    let mut resumed_id = None;
    let restored = match resume {
        Some(id) => {
            resumed_id = Some(id.clone());
            match restore_events(&id) {
                Ok(events) => events,
                Err(e) => {
                    err_out(format!("shadow: resume failed: {e}"));
                    return ExitCode::from(1);
                }
            }
        }
        None => Vec::new(),
    };
    let context = TermContext::detect();
    match context.mode() {
        Mode::Tui => run_tui(context, restored).await,
        Mode::Plain | Mode::Headless => {
            if !restored.is_empty() {
                for event in &restored {
                    out(serde_json::to_string(event).expect("event serializes"));
                }
                let resumed_id = resumed_id.as_deref().unwrap_or("");
                err_out(format!(
                    "shadow: resumed session ({resumed_id}) on stdout; interactive mode requires a terminal"
                ));
                return ExitCode::SUCCESS;
            }
            err_out("shadow: interactive mode requires a terminal; use `shadow run` or `shadow rpc`");
            ExitCode::from(1)
        }
    }
}

/// Builds the shared agent loop (same assembly as `run` / `rpc`, contract 048).
async fn build_agent() -> Result<AgentLoop, String> {
    let config = crate::run::load_config().ok();
    let provider = crate::run::build_provider(None, config.as_ref())?;
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let rules = crate::load_rules(&cwd)?;
    let sandbox = crate::sandbox_gate(config.as_ref()).await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let context = Arc::new(crate::run::gated_context(cwd, false, mode, rules, sandbox));
    let mut agent = AgentLoop::new(provider, registry, context);
    crate::run::apply_project_instructions(&mut agent, config.as_ref());
    Ok(agent)
}

/// The full-screen interactive loop.
async fn run_tui(context: TermContext, restored: Vec<shadow_protocol::Event>) -> ExitCode {
    let mut agent = match build_agent().await {
        Ok(agent) => agent,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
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
    let terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()));
    let result = event_loop(terminal, &mut agent, &mut model, context.color_mode(), shutdown_rx)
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
async fn event_loop(
    terminal: std::io::Result<Terminal<CrosstermBackend<std::io::Stdout>>>,
    agent: &mut AgentLoop,
    model: &mut Model,
    color: ColorMode,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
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
            Event::Key(key) if matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) && prompt.is_empty() => {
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
                            let events = result.unwrap_or_default();
                            for event in events {
                                model.apply(event);
                            }
                            model.flush_text();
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
        let plain = Event::Key(crossterm::event::KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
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
        let context = Arc::new(ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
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
        assert!(non_test.contains("TerminalGuard::enter"), "uses TerminalGuard");
        assert!(non_test.contains("install_signal_loop"), "wires the signal loop");
        assert!(
            !non_test.contains("enable_raw_mode"),
            "does not hardcode raw mode entry"
        );
    }
}
