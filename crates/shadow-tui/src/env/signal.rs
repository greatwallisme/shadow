//! Signal and stdin-EOF handling (contract 011 env robustness).
//!
//! The handlers are plain functions so tests can invoke them hermetically;
//! [`install_signal_loop`] wires them to real OS signals on a tokio runtime.

#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};

/// How the interactive loop should react to an external shutdown cue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EofAction {
    /// Leave the interactive loop and exit cleanly.
    Exit,
    /// Pause the loop (reserved for session pause/resume flows).
    Pause,
}

/// Handles a `SIGHUP` (SSH disconnect): runs the cleanup routine.
///
/// The session store persists events continuously, so after cleanup the
/// session is already resumable with `--resume`; this handler only needs to
/// restore the terminal and let the caller exit.
pub fn on_sighup(cleanup: &mut dyn FnMut()) {
    cleanup();
}

/// Handles a `SIGWINCH` (terminal resize): runs the relayout routine.
///
/// tmux/screen forward resize events to attached clients; relaying them to the
/// renderer keeps the view consistent across detach/reattach cycles.
pub fn on_sigwinch(relayout: &mut dyn FnMut()) {
    relayout();
}

/// Handles stdin EOF (piped input closing or Ctrl-D).
///
/// Restores the terminal and signals a clean exit so no half-entered state is
/// left behind.
#[must_use]
pub fn on_stdin_eof(cleanup: &mut dyn FnMut()) -> EofAction {
    cleanup();
    EofAction::Exit
}

/// Listens for shutdown and resize signals on a tokio runtime.
///
/// Returns when a shutdown signal (`SIGHUP`, `SIGINT` or `SIGTERM`) arrives,
/// after running `on_shutdown`. `on_resize` runs for every `SIGWINCH`. On
/// non-Unix platforms this is a no-op.
///
/// # Errors
///
/// Returns an error when the signal listeners cannot be registered.
pub async fn install_signal_loop(
    mut on_shutdown: impl FnMut(),
    mut on_resize: impl FnMut(),
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut hup = signal(SignalKind::hangup())?;
        let mut int = signal(SignalKind::interrupt())?;
        let mut term = signal(SignalKind::terminate())?;
        let mut winch = signal(SignalKind::window_change())?;
        loop {
            tokio::select! {
                _ = hup.recv() => {
                    on_shutdown();
                    return Ok(());
                }
                _ = int.recv() => {
                    on_shutdown();
                    return Ok(());
                }
                _ = term.recv() => {
                    on_shutdown();
                    return Ok(());
                }
                _ = winch.recv() => on_resize(),
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (on_shutdown, on_resize);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{EofAction, on_sighup, on_sigwinch, on_stdin_eof};

    #[test]
    fn test_ssh_sighup_clean_exit() {
        let mut restored = false;
        on_sighup(&mut || restored = true);
        assert!(restored, "SIGHUP cleanup routine must run");
    }

    #[test]
    fn test_stdin_eof_clean_exit() {
        let mut cleaned = false;
        let action = on_stdin_eof(&mut || cleaned = true);
        assert_eq!(action, EofAction::Exit);
        assert!(cleaned, "EOF cleanup routine must run");
    }

    #[test]
    fn test_sigwinch_runs_relayout() {
        let mut resized = false;
        on_sigwinch(&mut || resized = true);
        assert!(resized, "SIGWINCH relayout routine must run");
    }
}
