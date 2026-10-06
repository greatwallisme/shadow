//! Terminal lifecycle management: raw mode, alternate screen, bracketed paste.
//!
//! [`TerminalGuard`] is an RAII guard: whichever way the process exits — normal
//! shutdown, `SIGHUP`, `SIGTERM`, or a panic — `Drop` restores the terminal to
//! its prior state so raw mode and the alternate screen never leak.

use std::fmt::Debug;
use std::io;

use crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};

use crate::error::TuiError;

/// Controls the low-level terminal modes required by the TUI.
///
/// The trait exists so tests can substitute a recording mock; the production
/// implementation is [`CrosstermControl`].
pub trait TerminalControl: Debug {
    /// Enables crossterm raw mode.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the terminal cannot switch to raw mode.
    fn enable_raw_mode(&mut self) -> io::Result<()>;
    /// Restores the terminal to its previous cooked mode.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when cooked mode cannot be restored.
    fn disable_raw_mode(&mut self) -> io::Result<()>;
    /// Enters the alternate screen.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the alternate screen cannot be entered.
    fn enter_alternate_screen(&mut self) -> io::Result<()>;
    /// Leaves the alternate screen.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the alternate screen cannot be left.
    fn leave_alternate_screen(&mut self) -> io::Result<()>;
    /// Enables bracketed paste.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when bracketed paste cannot be enabled.
    fn enable_bracketed_paste(&mut self) -> io::Result<()>;
    /// Disables bracketed paste.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when bracketed paste cannot be disabled.
    fn disable_bracketed_paste(&mut self) -> io::Result<()>;
    /// Enables the enhanced keyboard protocol (kitty / CSI u, contract 130):
    /// precise key events — disambiguated escapes, event types, alternate
    /// key names — on supporting terminals.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the protocol cannot be enabled.
    fn enable_keyboard_enhancement(&mut self) -> io::Result<()>;
    /// Restores the legacy (standard) key encoding.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the protocol cannot be disabled.
    fn disable_keyboard_enhancement(&mut self) -> io::Result<()>;

    /// Enables mouse capture: the terminal reports wheel / click events
    /// instead of scrolling its own (alternate-screen-empty) scrollback.
    /// Contract 195: the wheel drives the timeline scroll.
    fn enable_mouse_capture(&mut self) -> io::Result<()>;

    /// Disables mouse capture (the restore twin of
    /// [`TerminalControl::enable_mouse_capture`]).
    fn disable_mouse_capture(&mut self) -> io::Result<()>;
}

/// The production [`TerminalControl`] backed by crossterm.
#[derive(Debug, Default)]
pub struct CrosstermControl;

impl TerminalControl for CrosstermControl {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        crossterm::terminal::enable_raw_mode()
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        crossterm::terminal::disable_raw_mode()
    }

    fn enter_alternate_screen(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), crossterm::terminal::EnterAlternateScreen)
    }

    fn leave_alternate_screen(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), crossterm::terminal::LeaveAlternateScreen)
    }

    fn enable_bracketed_paste(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste)
    }

    fn disable_bracketed_paste(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste)
    }

    fn enable_keyboard_enhancement(&mut self) -> io::Result<()> {
        crossterm::execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(
                KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                    | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                    | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
            )
        )
    }

    fn disable_keyboard_enhancement(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), PopKeyboardEnhancementFlags)
    }

    fn enable_mouse_capture(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture)
    }

    fn disable_mouse_capture(&mut self) -> io::Result<()> {
        crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture)
    }
}

/// RAII ownership of the terminal's interactive modes.
///
/// Constructing a guard enters raw mode (and, when negotiated, the alternate
/// screen and bracketed paste). Dropping the guard — on any exit path —
/// restores the terminal; [`TerminalGuard::restore`] may also be called
/// explicitly and is idempotent.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one boolean per negotiated terminal mode (raw / alternate screen / bracketed paste / enhanced keyboard, contract 011/130): the parallel enable–restore symmetry reads clearer than a bitfield"
)]
pub struct TerminalGuard<C: TerminalControl> {
    control: C,
    raw: bool,
    alt_screen: bool,
    bracketed: bool,
    keyboard_enhancement: bool,
    mouse_capture: bool,
}

impl<C: TerminalControl> TerminalGuard<C> {
    /// Enters the negotiated terminal modes.
    ///
    /// # Errors
    ///
    /// Returns an error when raw mode, the alternate screen, bracketed
    /// paste or the enhanced keyboard protocol cannot be enabled. Modes
    /// already enabled before the failure are rolled back before returning.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "one boolean per negotiated terminal mode (contract 011/130/195): the parallel enable list reads clearer than a modes struct, same rationale as the field list above"
    )]
    pub fn enter(
        control: C,
        use_alt_screen: bool,
        use_bracketed_paste: bool,
        use_keyboard_enhancement: bool,
        use_mouse_capture: bool,
    ) -> Result<Self, TuiError> {
        let mut guard = Self {
            control,
            raw: false,
            alt_screen: false,
            bracketed: false,
            keyboard_enhancement: false,
            mouse_capture: false,
        };
        guard.enable_all(
            use_alt_screen,
            use_bracketed_paste,
            use_keyboard_enhancement,
            use_mouse_capture,
        )?;
        Ok(guard)
    }

    /// Restores every enabled mode. Idempotent; safe to call multiple times.
    ///
    /// # Errors
    ///
    /// Returns an error when restoring any mode fails; remaining modes are
    /// still restored before the error is returned.
    pub fn restore(&mut self) -> Result<(), TuiError> {
        let mut failure = None;
        if self.keyboard_enhancement {
            if let Err(error) = self.control.disable_keyboard_enhancement() {
                failure = Some(error);
            }
            self.keyboard_enhancement = false;
        }
        if self.bracketed {
            if let Err(error) = self.control.disable_bracketed_paste() {
                failure = Some(error);
            }
            self.bracketed = false;
        }
        if self.mouse_capture {
            if let Err(error) = self.control.disable_mouse_capture() {
                failure = Some(error);
            }
            self.mouse_capture = false;
        }
        if self.alt_screen {
            if let Err(error) = self.control.leave_alternate_screen() {
                failure.get_or_insert(error);
            }
            self.alt_screen = false;
        }
        if self.raw {
            if let Err(error) = self.control.disable_raw_mode() {
                failure.get_or_insert(error);
            }
            self.raw = false;
        }
        match failure {
            Some(error) => Err(TuiError::Io(error)),
            None => Ok(()),
        }
    }

    /// Whether raw mode is currently active on the terminal.
    #[must_use]
    pub fn raw_mode_active(&self) -> bool {
        self.raw
    }

    /// Whether the alternate screen is currently active.
    #[must_use]
    pub fn alternate_screen_active(&self) -> bool {
        self.alt_screen
    }

    /// Whether bracketed paste is currently active.
    #[must_use]
    pub fn bracketed_paste_active(&self) -> bool {
        self.bracketed
    }

    /// Whether the enhanced keyboard protocol is currently active.
    #[must_use]
    pub fn keyboard_enhancement_active(&self) -> bool {
        self.keyboard_enhancement
    }

    /// Borrows the underlying control (used by tests to inspect recorded calls).
    #[must_use]
    pub const fn control(&self) -> &C {
        &self.control
    }

    /// Enables the enhanced keyboard protocol on an already-entered guard
    /// (contract 132): the startup probe now runs in raw mode, so the
    /// negotiation result arrives after [`TerminalGuard::enter`] — the CLI
    /// enters without enhancement, probes, then applies the result here.
    /// A failure keeps the standard key events with the remaining modes
    /// intact (degradation, not a crash).
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the protocol cannot be enabled; the guard
    /// stays otherwise intact.
    pub fn enable_keyboard_enhancement(&mut self) -> Result<(), TuiError> {
        self.control
            .enable_keyboard_enhancement()
            .map_err(TuiError::Io)?;
        self.keyboard_enhancement = true;
        Ok(())
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "one boolean per negotiated terminal mode (contract 011/130/195), mirroring enter()"
    )]
    fn enable_all(
        &mut self,
        use_alt_screen: bool,
        use_bracketed_paste: bool,
        use_keyboard_enhancement: bool,
        use_mouse_capture: bool,
    ) -> Result<(), TuiError> {
        self.control.enable_raw_mode().map_err(TuiError::Io)?;
        self.raw = true;
        if use_alt_screen {
            self.control
                .enter_alternate_screen()
                .map_err(TuiError::Io)?;
            self.alt_screen = true;
        }
        if use_bracketed_paste {
            self.control
                .enable_bracketed_paste()
                .map_err(TuiError::Io)?;
            self.bracketed = true;
        }
        if use_keyboard_enhancement {
            self.control
                .enable_keyboard_enhancement()
                .map_err(TuiError::Io)?;
            self.keyboard_enhancement = true;
        }
        if use_mouse_capture {
            self.control.enable_mouse_capture().map_err(TuiError::Io)?;
            self.mouse_capture = true;
        }
        Ok(())
    }
}

impl<C: TerminalControl> Drop for TerminalGuard<C> {
    fn drop(&mut self) {
        // Best effort: the terminal must never be left in a modified state,
        // including when the process is unwinding from a panic.
        let _ = self.restore();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::{TerminalControl, TerminalGuard};

    /// A recording control that never touches a real terminal.
    #[derive(Debug, Clone)]
    struct MockControl {
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Default for MockControl {
        fn default() -> Self {
            Self {
                log: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl MockControl {
        fn push(&self, event: &'static str) {
            self.log.lock().expect("mock log lock").push(event);
        }

        fn events(&self) -> Vec<&'static str> {
            self.log.lock().expect("mock log lock").clone()
        }
    }

    impl TerminalControl for MockControl {
        fn enable_raw_mode(&mut self) -> std::io::Result<()> {
            self.push("enable_raw");
            Ok(())
        }
        fn disable_raw_mode(&mut self) -> std::io::Result<()> {
            self.push("disable_raw");
            Ok(())
        }
        fn enter_alternate_screen(&mut self) -> std::io::Result<()> {
            self.push("enter_alt");
            Ok(())
        }
        fn leave_alternate_screen(&mut self) -> std::io::Result<()> {
            self.push("leave_alt");
            Ok(())
        }
        fn enable_bracketed_paste(&mut self) -> std::io::Result<()> {
            self.push("enable_bp");
            Ok(())
        }
        fn disable_bracketed_paste(&mut self) -> std::io::Result<()> {
            self.push("disable_bp");
            Ok(())
        }
        fn enable_keyboard_enhancement(&mut self) -> std::io::Result<()> {
            self.push("enable_kb");
            Ok(())
        }
        fn disable_keyboard_enhancement(&mut self) -> std::io::Result<()> {
            self.push("disable_kb");
            Ok(())
        }
        fn enable_mouse_capture(&mut self) -> std::io::Result<()> {
            self.push("enable_mouse");
            Ok(())
        }
        fn disable_mouse_capture(&mut self) -> std::io::Result<()> {
            self.push("disable_mouse");
            Ok(())
        }
    }

    #[test]
    fn test_terminal_guard_restores_mouse_capture() {
        // Contract 195: mouse capture is a negotiated guard mode — entered
        // with the rest, disabled EXACTLY once on restore, ahead of the
        // alt-screen/raw teardown (the 011 restore-family order).
        let control = MockControl::default();
        let mut guard =
            TerminalGuard::enter(control, true, true, false, true).expect("enter succeeds");
        guard.restore().expect("restore succeeds");
        guard.restore().expect("restore is idempotent");
        let events = guard.control().events();
        let enabled = events
            .iter()
            .filter(|event| **event == "enable_mouse")
            .count();
        let disabled = events
            .iter()
            .filter(|event| **event == "disable_mouse")
            .count();
        assert_eq!(enabled, 1, "exactly one EnableMouseCapture");
        assert_eq!(disabled, 1, "exactly one DisableMouseCapture");
        let disable_at = events
            .iter()
            .position(|event| *event == "disable_mouse")
            .expect("disable present");
        let leave_at = events
            .iter()
            .position(|event| *event == "leave_alt")
            .expect("alt teardown present");
        let raw_at = events
            .iter()
            .position(|event| *event == "disable_raw")
            .expect("raw teardown present");
        assert!(
            disable_at < leave_at && disable_at < raw_at,
            "mouse capture releases before the alt-screen/raw teardown"
        );
    }

    #[test]
    fn test_restore_sequence_is_ordered_and_idempotent() {
        let control = MockControl::default();
        let mut guard =
            TerminalGuard::enter(control, true, true, false, true).expect("enter succeeds");
        assert!(guard.raw_mode_active());
        assert!(guard.alternate_screen_active());
        assert!(guard.bracketed_paste_active());

        guard.restore().expect("restore succeeds");
        assert!(!guard.raw_mode_active());
        assert!(!guard.alternate_screen_active());
        assert!(!guard.bracketed_paste_active());

        // Restore is idempotent.
        guard.restore().expect("second restore succeeds");
        assert_eq!(
            guard.control().events(),
            [
                "enable_raw",
                "enter_alt",
                "enable_bp",
                "enable_mouse",
                "disable_bp",
                "disable_mouse",
                "leave_alt",
                "disable_raw",
            ]
        );
    }

    #[test]
    fn test_exit_restores_raw_mode() {
        // A forced exit (panic) must restore the terminal via Drop.
        let control = MockControl::default();
        let log = Arc::clone(&control.log);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard =
                TerminalGuard::enter(control, true, true, false, true).expect("enter succeeds");
            panic!("simulated forced exit");
        }));
        assert!(outcome.is_err(), "simulated panic must propagate");
        assert_eq!(
            *log.lock().expect("log lock"),
            [
                "enable_raw",
                "enter_alt",
                "enable_bp",
                "enable_mouse",
                "disable_bp",
                "disable_mouse",
                "leave_alt",
                "disable_raw"
            ],
            "Drop must restore raw mode and the alternate screen after a panic"
        );
    }

    #[test]
    fn test_terminal_restored_on_panic() {
        // A rendering closure that panics still restores raw mode and the
        // alternate screen via the guard's Drop (contract 050).
        let control = MockControl::default();
        let log = Arc::clone(&control.log);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard =
                TerminalGuard::enter(control, true, false, false, true).expect("enter succeeds");
            panic!("simulated render panic");
        }));
        assert!(outcome.is_err(), "the panic propagates");
        assert_eq!(
            *log.lock().expect("log lock"),
            [
                "enable_raw",
                "enter_alt",
                "enable_mouse",
                "disable_mouse",
                "leave_alt",
                "disable_raw",
            ],
            "guard Drop restores the terminal after a panic"
        );
    }

    #[test]
    fn test_restore_rolls_back_on_partial_enter_failure() {
        // A control whose alternate-screen entry fails must still restore raw mode.
        #[derive(Debug)]
        struct FailingAltControl;

        impl TerminalControl for FailingAltControl {
            fn enable_raw_mode(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn disable_raw_mode(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn enter_alternate_screen(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::other("no alt screen"))
            }
            fn leave_alternate_screen(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn enable_bracketed_paste(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn disable_bracketed_paste(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn enable_keyboard_enhancement(&mut self) -> std::io::Result<()> {
                Ok(())
            }
            fn disable_keyboard_enhancement(&mut self) -> std::io::Result<()> {
                Ok(())
            }

            fn enable_mouse_capture(&mut self) -> std::io::Result<()> {
                Ok(())
            }

            fn disable_mouse_capture(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let result = TerminalGuard::enter(FailingAltControl, true, true, true, false);
        assert!(result.is_err(), "enter must surface the failure");
    }

    #[test]
    fn test_terminal_guard_post_enter_keyboard_enhancement() {
        // Contract 132: the CLI enters without enhancement, probes in raw
        // mode, then enables via the guard — restore pops symmetrically,
        // exactly like the enter-time negotiation of contract 130.
        let control = MockControl::default();
        let mut guard =
            TerminalGuard::enter(control, true, true, false, true).expect("enter succeeds");
        assert!(!guard.keyboard_enhancement_active());
        guard
            .enable_keyboard_enhancement()
            .expect("enable succeeds");
        assert!(guard.keyboard_enhancement_active());
        guard.restore().expect("restore succeeds");
        assert!(!guard.keyboard_enhancement_active());
        assert_eq!(
            guard.control().events(),
            [
                "enable_raw",
                "enter_alt",
                "enable_bp",
                "enable_mouse",
                "enable_kb",
                "disable_kb",
                "disable_bp",
                "disable_mouse",
                "leave_alt",
                "disable_raw",
            ]
        );
    }

    #[test]
    fn test_terminal_guard_post_enter_enable_failure_degrades() {
        // Contract 132: a failed post-probe negotiation keeps the standard
        // key events and leaves the other modes intact — restore never pops
        // a disable_kb that was never pushed.
        #[derive(Debug)]
        struct FailingEnhancementControl {
            log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
        }

        impl TerminalControl for FailingEnhancementControl {
            fn enable_raw_mode(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("enable_raw");
                Ok(())
            }
            fn disable_raw_mode(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("disable_raw");
                Ok(())
            }
            fn enter_alternate_screen(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("enter_alt");
                Ok(())
            }
            fn leave_alternate_screen(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("leave_alt");
                Ok(())
            }
            fn enable_bracketed_paste(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("enable_bp");
                Ok(())
            }
            fn disable_bracketed_paste(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("disable_bp");
                Ok(())
            }
            fn enable_keyboard_enhancement(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::other("no enhancement"))
            }
            fn disable_keyboard_enhancement(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("disable_kb");
                Ok(())
            }
            fn enable_mouse_capture(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("enable_mouse");
                Ok(())
            }
            fn disable_mouse_capture(&mut self) -> std::io::Result<()> {
                self.log.lock().expect("log lock").push("disable_mouse");
                Ok(())
            }
        }

        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let control = FailingEnhancementControl {
            log: std::sync::Arc::clone(&log),
        };
        let mut guard =
            TerminalGuard::enter(control, true, true, false, true).expect("enter succeeds");
        assert!(guard.enable_keyboard_enhancement().is_err());
        assert!(!guard.keyboard_enhancement_active());
        assert!(guard.raw_mode_active());
        assert!(guard.alternate_screen_active());
        assert!(guard.bracketed_paste_active());
        guard.restore().expect("restore succeeds");
        assert_eq!(
            *log.lock().expect("log lock"),
            [
                "enable_raw",
                "enter_alt",
                "enable_bp",
                "enable_mouse",
                "disable_bp",
                "disable_mouse",
                "leave_alt",
                "disable_raw"
            ],
            "no disable_kb without a prior enable_kb"
        );
    }

    #[test]
    fn test_terminal_guard_keyboard_enhancement_pop_on_exit() {
        // Contract 130: the enhanced keyboard protocol follows the same
        // owner shape as bracketed paste — negotiate in (Push on enter),
        // restore out (Pop on exit), idempotent across repeated restore.
        let control = MockControl::default();
        let mut guard = TerminalGuard::enter(control, true, true, true, false)
            .expect("enter with keyboard enhancement succeeds");
        assert!(guard.keyboard_enhancement_active());

        guard.restore().expect("restore succeeds");
        assert!(!guard.keyboard_enhancement_active());
        guard.restore().expect("second restore succeeds");
        assert_eq!(
            guard.control().events(),
            [
                "enable_raw",
                "enter_alt",
                "enable_bp",
                "enable_kb",
                "disable_kb",
                "disable_bp",
                "leave_alt",
                "disable_raw",
            ]
        );
    }

    #[test]
    fn test_terminal_guard_keyboard_enhancement_pop_on_panic() {
        // Contract 130: a forced exit (panic) must restore the keyboard
        // protocol via Drop — the terminal is never left with enhanced keys
        // after an abnormal exit (the 011 restore family).
        let control = MockControl::default();
        let log = Arc::clone(&control.log);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard =
                TerminalGuard::enter(control, true, true, true, false).expect("enter succeeds");
            panic!("simulated forced exit");
        }));
        assert!(outcome.is_err(), "simulated panic must propagate");
        assert_eq!(
            *log.lock().expect("log lock"),
            [
                "enable_raw",
                "enter_alt",
                "enable_bp",
                "enable_kb",
                "disable_kb",
                "disable_bp",
                "leave_alt",
                "disable_raw"
            ],
            "Drop must restore the enhanced keyboard protocol after a panic"
        );
    }
}
