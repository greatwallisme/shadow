//! Signal handling (contract 011 env robustness).
//!
//! The production surface is [`install_signal_loop`]: shutdown signals
//! (`SIGHUP` / `SIGINT` / `SIGTERM`) flip the caller-provided callback (the
//! interactive loop's shutdown watch), and `SIGWINCH` runs the resize
//! callback. Resize REDRAW is owned by crossterm's event source — it
//! registers its own SIGWINCH pipe and delivers `Event::Resize` — so the
//! loop's head-of-loop draw relayouts at the new size without a second
//! signal listener (TU-1, 2026-10-04 third-party review: the former
//! `on_sighup` / `on_sigwinch` / `on_stdin_eof` helpers were plain
//! invoke-the-callback functions with zero production consumers; they are
//! retired and the contract-011 scenarios bind the production path).
//! stdin EOF likewise never routes through here: the tty watchdog flips
//! the same shutdown watch (shadow-145).

#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};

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
        let _ = (&mut on_shutdown, &mut on_resize);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// TU-1 (2026-10-04 third-party review): the retired per-signal helpers
    /// (`on_sighup` / `on_sigwinch` / `on_stdin_eof` / `EofAction`) must not
    /// come back — production routes every cue through `install_signal_loop`
    /// (shutdown signals and SIGWINCH) plus crossterm's own SIGWINCH pipe
    /// (resize redraws) plus the tty watchdog (stdin EOF / hangup). The
    /// dead-layer shape was three functions that only invoked the callback
    /// the test passed in — assertions on a tautology.
    #[test]
    fn test_signal_helper_dead_layer_stays_retired() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        let source = std::fs::read_to_string(root.join("crates/shadow-tui/src/env/signal.rs"))
            .expect("signal source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        for retired in [
            "fn on_sighup",
            "fn on_sigwinch",
            "fn on_stdin_eof",
            "EofAction",
        ] {
            assert!(
                !non_test.contains(retired),
                "{retired} is retired (TU-1): no re-introduction without a production consumer"
            );
        }
        assert!(
            non_test.contains("pub async fn install_signal_loop"),
            "the production signal loop stays"
        );
    }

    /// Contract 011 (SIGHUP / stdin-EOF clean-exit face, rebound from the
    /// retired helper): the PRODUCTION hangup path converges on the
    /// shutdown watch — the signal loop's shutdown callback, the torn-tty
    /// watchdog and the reader-thread death all flip `hangup_tx`, and the
    /// interactive loop observes the flip through `shutdown_rx` on every
    /// path (idle select arm + post-draw check). Pinned structurally over
    /// the interactive assembly: every flip source must feed the SAME
    /// watch, and the loop must consult it.
    #[test]
    fn test_hangup_paths_converge_on_shutdown_watch() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        let cli = std::fs::read_to_string(root.join("crates/shadow-cli/src/interactive.rs"))
            .expect("interactive source readable");
        let non_test = cli.split("#[cfg(test)]").next().unwrap_or(&cli);
        // The signal loop is spawned with a shutdown-watch flip.
        assert!(
            non_test.contains("install_signal_loop("),
            "the signal loop is wired at assembly"
        );
        // The tty watchdog (hangup / EOF last resort) flips the SAME watch.
        assert!(
            non_test.contains("spawn_torn_tty_watchdog"),
            "the torn-tty watchdog is wired (hangup/EOF converge on the watch)"
        );
        // The reader death path flips it too.
        assert!(
            non_test.contains("Terminal died between poll and read"),
            "reader death flips the hangup watch"
        );
        // The idle loop observes the watch (the shutdown select arm) and
        // the post-draw liveness check reads it — POSITIONALLY inside the
        // loop body (F8: a needle without position also matches setup
        // text, so deleting the in-loop check would stay green).
        assert!(
            non_test.contains("shutdown_rx.changed()"),
            "the idle loop parks on the shutdown watch"
        );
        let loop_start = non_test
            .find("async fn event_loop")
            .map(|fn_start| {
                non_test[fn_start..]
                    .find("loop {")
                    .map(|rel| fn_start + rel)
                    .expect("event_loop contains its select loop")
            })
            .expect("event_loop exists");
        let borrow_check = non_test
            .find("if *shutdown_rx.borrow()")
            .expect("the post-draw liveness check exists (contract 050)");
        assert!(
            borrow_check > loop_start,
            "the liveness check must sit inside event_loop's loop body, not the setup region"
        );
    }
}
