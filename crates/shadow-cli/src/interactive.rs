//! Interactive TUI mode (contract 009): bare `shadow`.
//!
//! Hosts the terminal lifecycle (raw mode + alternate screen) and projects the
//! session onto the `shadow-tui` renderer. In non-TTY environments it degrades
//! with a clear message, or replays a resumed session's history.

use std::path::PathBuf;
use std::process::ExitCode;

use crossterm::event::{Event, KeyCode, read};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_rollout::SessionStore;
use shadow_tui::env::ColorMode;
use shadow_tui::render::{Model, Palette, Renderer};
use std::io::IsTerminal;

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
#[allow(clippy::must_use_candidate, reason = "returns a process ExitCode")]
pub fn run(resume: Option<String>) -> ExitCode {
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

    let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !is_tty {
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
        return ExitCode::from(1);
    }

    run_terminal(restored)
}

/// Enters raw mode and renders the session until the user quits.
fn run_terminal(restored: Vec<shadow_protocol::Event>) -> ExitCode {
    if let Err(e) = enable_raw_mode() {
        err_out(format!("shadow: raw mode failed: {e}"));
        return ExitCode::from(1);
    }
    let mut stdout = std::io::stdout();
    let alt_entered = execute!(stdout, EnterAlternateScreen).is_ok();
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend);
    let result = (|| -> std::io::Result<()> {
        let mut terminal = terminal?;
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        for event in restored {
            model.apply(event);
        }
        loop {
            terminal.draw(|frame| renderer.draw(frame, &model))?;
            match read() {
                Ok(Event::Key(key)) => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('j') => model.scroll_by(1),
                    KeyCode::Char('k') => model.scroll_by(-1),
                    _ => {}
                },
                Ok(_) => {}
                Err(_) => break,
            }
        }
        Ok(())
    })();

    let _ = disable_raw_mode();
    if alt_entered {
        let mut stdout = std::io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            err_out(format!("shadow: terminal error: {e}"));
            ExitCode::from(1)
        }
    }
}
