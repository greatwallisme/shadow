//! Terminal environment adaptation (contract 011).
//!
//! Decides how the harness should present itself based on the surrounding
//! process environment: TTY presence, `TERM`, `COLORTERM`, `NO_COLOR` and
//! tmux/screen nesting. Interactive output is always routed to stderr so stdout
//! stays reserved for data (JSON, pipes, SDK payloads).

use std::fmt::Debug;
use std::io::{self, IsTerminal as _, Write};

mod keyboard;
mod lifecycle;
mod signal;

pub use keyboard::{
    csi_u_response_supported, keyboard_probe_applicable, probe_keyboard_enhancement,
};
pub use lifecycle::{CrosstermControl, TerminalControl, TerminalGuard};
pub use signal::install_signal_loop;

/// How the harness presents itself to the surrounding environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A full-screen interactive TUI on a terminal.
    Tui,
    /// Plain-text degrade with ANSI disabled (`TERM=dumb` or unset).
    Plain,
    /// No terminal available; render nothing and keep stdout for data.
    Headless,
}

/// Negotiated color capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    /// No colors at all (`NO_COLOR` or a `dumb` terminal).
    None,
    /// Classic 16-color palette.
    Sixteen,
    /// 256-color palette (`TERM=xterm-256color` or a tmux/screen variant).
    TwoFiftySix,
    /// Truecolor / 24-bit color (`COLORTERM=truecolor` or `24bit`).
    TrueColor,
}

/// A snapshot of the terminal-relevant process environment.
///
/// Detection is deliberately a pure projection of observable environment
/// probes; tests construct instances directly with [`TermContext::new`].
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent environment probe (stdin TTY, stdout TTY, NO_COLOR, tmux, screen)"
)]
pub struct TermContext {
    /// Whether stdin is attached to a terminal.
    pub stdin_tty: bool,
    /// Whether stdout is attached to a terminal.
    pub stdout_tty: bool,
    /// Value of `TERM`, when set.
    pub term: Option<String>,
    /// Value of `COLORTERM`, when set.
    pub colorterm: Option<String>,
    /// Whether `NO_COLOR` is set (any value).
    pub no_color: bool,
    /// Whether running inside tmux (`TMUX` set or a tmux TERM variant).
    pub in_tmux: bool,
    /// Whether running inside GNU screen (`STY` set or a screen TERM variant).
    pub in_screen: bool,
}

impl TermContext {
    /// Detects the environment from the live process.
    #[must_use]
    pub fn detect() -> Self {
        Self {
            stdin_tty: io::stdin().is_terminal(),
            stdout_tty: io::stdout().is_terminal(),
            term: std::env::var("TERM").ok(),
            colorterm: std::env::var("COLORTERM").ok(),
            no_color: std::env::var_os("NO_COLOR").is_some(),
            in_tmux: std::env::var_os("TMUX").is_some(),
            in_screen: std::env::var_os("STY").is_some(),
        }
    }

    /// Constructs a context from explicit environment probes (used by tests
    /// and embedders that supply their own environment).
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "each bool is an independent environment probe; grouping them hides their meaning"
    )]
    pub fn new(
        stdin_tty: bool,
        stdout_tty: bool,
        term: Option<String>,
        colorterm: Option<String>,
        no_color: bool,
        in_tmux: bool,
        in_screen: bool,
    ) -> Self {
        Self {
            stdin_tty,
            stdout_tty,
            term,
            colorterm,
            no_color,
            in_tmux,
            in_screen,
        }
    }

    /// The presentation mode implied by this environment.
    ///
    /// A non-TTY stdin (e.g. `shadow < input.txt`) degrades out of the full
    /// TUI: interactive key handling would fail, so the mode never enters raw
    /// mode / alternate screen (contract 052).
    #[must_use]
    pub fn mode(&self) -> Mode {
        if !self.stdout_tty || !self.stdin_tty {
            return Mode::Headless;
        }
        match self.term.as_deref() {
            None | Some("" | "dumb") => Mode::Plain,
            Some(_) => Mode::Tui,
        }
    }

    /// Whether a full interactive TUI is usable.
    #[must_use]
    pub fn is_interactive(&self) -> bool {
        self.mode() == Mode::Tui
    }

    /// Whether the process is nested inside tmux or GNU screen.
    #[must_use]
    pub fn is_nested(&self) -> bool {
        self.in_tmux || self.in_screen
    }

    /// Whether to take over the alternate screen.
    ///
    /// Nested terminals (tmux/screen) already manage their own screen; grabbing
    /// the alternate screen there would fight the outer multiplexer, so it is
    /// left untouched and the TUI renders inline.
    #[must_use]
    pub fn use_alternate_screen(&self) -> bool {
        self.is_interactive() && !self.is_nested()
    }

    /// Whether bracketed paste should be enabled.
    #[must_use]
    pub fn use_bracketed_paste(&self) -> bool {
        self.is_interactive()
    }

    /// The color capability implied by this environment.
    ///
    /// `NO_COLOR` and `TERM=dumb` both force colors off. `COLORTERM=truecolor`
    /// or `24bit` wins over everything else; `TERM` variants containing
    /// `256color` (including tmux/screen TERMs) downgrade to 256 colors.
    #[must_use]
    pub fn color_mode(&self) -> ColorMode {
        if self.no_color || self.mode() == Mode::Plain {
            return ColorMode::None;
        }
        if let Some("truecolor" | "24bit") = self.colorterm.as_deref() {
            return ColorMode::TrueColor;
        }
        let term = self.term.as_deref().unwrap_or_default();
        if term.contains("256color") || term.starts_with("tmux") || term.starts_with("screen") {
            ColorMode::TwoFiftySix
        } else {
            ColorMode::Sixteen
        }
    }

    /// Whether any color should be applied to output.
    #[must_use]
    pub fn use_color(&self) -> bool {
        self.color_mode() != ColorMode::None
    }
}

/// Routes output: data to stdout, interactive/progress output to stderr.
///
/// The contract that interactive output never pollutes stdout is enforced by
/// the sink types: embedders may substitute any `Write` (buffers in tests,
/// files in headless deployments) while the routing logic stays identical.
#[derive(Debug)]
pub struct OutputRouter<D: Write + Debug, I: Write + Debug> {
    stdout: D,
    stderr: I,
}

impl OutputRouter<io::Stdout, io::Stderr> {
    /// Routes to the real process stdout and stderr.
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            stdout: io::stdout(),
            stderr: io::stderr(),
        }
    }
}

impl<D: Write + Debug, I: Write + Debug> OutputRouter<D, I> {
    /// Routes data to `stdout` and interactive output to `stderr`.
    #[must_use]
    pub const fn new(stdout: D, stderr: I) -> Self {
        Self { stdout, stderr }
    }

    /// Writes data output to the stdout sink.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the stdout sink cannot be written.
    pub fn write_data(&mut self, text: &str) -> io::Result<()> {
        self.stdout.write_all(text.as_bytes())
    }

    /// Writes interactive or progress output to the stderr sink.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the stderr sink cannot be written.
    pub fn write_status(&mut self, text: &str) -> io::Result<()> {
        self.stderr.write_all(text.as_bytes())
    }

    /// Writes a plain-text status line (with trailing newline) to stderr.
    ///
    /// Used by the `TERM=dumb` / headless degrade paths where ANSI control
    /// sequences must never reach the terminal. The text is written verbatim,
    /// so callers must not embed escape sequences.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the stderr sink cannot be written.
    pub fn print_status(&mut self, line: &str) -> io::Result<()> {
        self.write_status(line)?;
        self.write_status("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::{ColorMode, Mode, OutputRouter, TermContext};

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "test helper mirrors the environment probes of TermContext::new"
    )]
    fn ctx(
        stdin_tty: bool,
        stdout_tty: bool,
        term: Option<&str>,
        colorterm: Option<&str>,
        no_color: bool,
        in_tmux: bool,
        in_screen: bool,
    ) -> TermContext {
        TermContext::new(
            stdin_tty,
            stdout_tty,
            term.map(str::to_owned),
            colorterm.map(str::to_owned),
            no_color,
            in_tmux,
            in_screen,
        )
    }

    fn router() -> OutputRouter<Vec<u8>, Vec<u8>> {
        OutputRouter::new(Vec::new(), Vec::new())
    }

    #[test]
    fn test_non_tty_headless_fallback() {
        let env = ctx(
            true,
            false,
            Some("xterm-256color"),
            None,
            false,
            false,
            false,
        );
        assert_eq!(env.mode(), Mode::Headless);
        assert!(!env.is_interactive());
        assert!(!env.use_alternate_screen());
        assert!(!env.use_bracketed_paste());
    }

    #[test]
    fn test_piped_stdin_mode_not_tui() {
        // A TTY stdout with a piped stdin (`shadow < input.txt`) must degrade
        // out of the full TUI: key handling would fail, so the mode never
        // enters raw mode / alternate screen (contract 052).
        let env = ctx(
            false,
            true,
            Some("xterm-256color"),
            None,
            false,
            false,
            false,
        );
        assert_ne!(env.mode(), Mode::Tui, "a piped stdin is not the full TUI");
        assert!(
            matches!(env.mode(), Mode::Plain | Mode::Headless),
            "degrades to Plain or Headless, got {:?}",
            env.mode()
        );
        assert!(!env.use_alternate_screen());
    }

    #[test]
    fn test_term_dumb_degrade() {
        let env = ctx(true, true, Some("dumb"), None, false, false, false);
        assert_eq!(env.mode(), Mode::Plain);
        assert_eq!(env.color_mode(), ColorMode::None);
        assert!(!env.use_color());

        let mut router = router();
        router
            .print_status("shadow: tui disabled (TERM=dumb)")
            .expect("status written");
        assert!(
            router.stdout.is_empty(),
            "stdout must stay empty in degrade mode"
        );
        let status = String::from_utf8(router.stderr).expect("status is utf8");
        assert_eq!(status, "shadow: tui disabled (TERM=dumb)\n");
        assert!(
            !status.contains('\u{1b}'),
            "degraded output must not contain ANSI escapes"
        );
    }

    #[test]
    fn test_interactive_output_on_stderr() {
        let mut router = router();
        router.write_data("{\"seq\":1}\n").expect("data written");
        router
            .print_status("progress: 1/2")
            .expect("status written");

        let data = String::from_utf8(router.stdout).expect("data is utf8");
        let status = String::from_utf8(router.stderr).expect("status is utf8");
        assert_eq!(data, "{\"seq\":1}\n");
        assert_eq!(status, "progress: 1/2\n");
        assert!(
            !data.contains("progress"),
            "stdout must not carry interactive text"
        );
    }

    #[test]
    fn test_no_color_disables_color() {
        let env = ctx(
            true,
            true,
            Some("xterm-256color"),
            Some("truecolor"),
            true,
            false,
            false,
        );
        assert_eq!(env.color_mode(), ColorMode::None);
        assert!(!env.use_color());
    }

    #[test]
    fn test_color_capability_negotiation() {
        let truecolor = ctx(
            true,
            true,
            Some("xterm"),
            Some("truecolor"),
            false,
            false,
            false,
        );
        assert_eq!(truecolor.color_mode(), ColorMode::TrueColor);

        let twenty_four_bit = ctx(
            true,
            true,
            Some("xterm"),
            Some("24bit"),
            false,
            false,
            false,
        );
        assert_eq!(twenty_four_bit.color_mode(), ColorMode::TrueColor);

        let two_fifty_six = ctx(
            true,
            true,
            Some("xterm-256color"),
            None,
            false,
            false,
            false,
        );
        assert_eq!(two_fifty_six.color_mode(), ColorMode::TwoFiftySix);

        let tmux = ctx(true, true, Some("tmux-256color"), None, false, true, false);
        assert_eq!(tmux.color_mode(), ColorMode::TwoFiftySix);

        let screen = ctx(
            true,
            true,
            Some("screen-256color"),
            None,
            false,
            false,
            true,
        );
        assert_eq!(screen.color_mode(), ColorMode::TwoFiftySix);

        let plain = ctx(true, true, Some("xterm"), None, false, false, false);
        assert_eq!(plain.color_mode(), ColorMode::Sixteen);
    }

    #[test]
    fn test_tmux_detach_reattach() {
        // Inside tmux: nested, so no alternate-screen takeover.
        let tmux = ctx(true, true, Some("tmux-256color"), None, false, true, false);
        assert!(tmux.is_nested());
        assert!(!tmux.use_alternate_screen());
        assert!(tmux.use_bracketed_paste());

        // Outside a multiplexer, the alternate screen is available.
        let bare = ctx(
            true,
            true,
            Some("xterm-256color"),
            None,
            false,
            false,
            false,
        );
        assert!(!bare.is_nested());
        assert!(bare.use_alternate_screen());

        // TU-1 (2026-10-04 third-party review): the SIGWINCH relayout arm
        // is a production-consumer check, not a helper invocation — the
        // resize redraw path is crossterm's own SIGWINCH pipe delivering
        // Event::Resize (drained by the interactive loop's poll) plus the
        // head-of-loop draw; `install_signal_loop`'s resize callback stays
        // wired for the signal face. Pinned structurally: the loop's poll
        // is the resize wake source (shadow-146).
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        let cli = std::fs::read_to_string(root.join("crates/shadow-cli/src/interactive.rs"))
            .expect("interactive source readable");
        let non_test = cli.split("#[cfg(test)]").next().unwrap_or(&cli);
        assert!(
            non_test.contains("crossterm::event::poll"),
            "the idle loop drains crossterm's SIGWINCH-sourced events (the resize wake)"
        );
    }
}

#[cfg(test)]
mod m1r4_tests {
    use super::{ColorMode, Mode, TermContext};

    fn ctx(term: Option<&str>, colorterm: Option<&str>) -> TermContext {
        TermContext::new(
            true,
            true,
            term.map(str::to_owned),
            colorterm.map(str::to_owned),
            false,
            false,
            false,
        )
    }

    #[test]
    fn test_term_dumb_degrades_to_plain() {
        // TERM=dumb degrades to plain output: no alternate screen takeover,
        // no colors (contract 050).
        let env = ctx(Some("dumb"), None);
        assert_eq!(env.mode(), Mode::Plain);
        assert!(!env.is_interactive());
        assert!(!env.use_alternate_screen());
        assert_eq!(env.color_mode(), ColorMode::None);
    }
}
