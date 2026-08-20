//! Enhanced keyboard protocol (contract 130): startup probe and response
//! parsing for the kitty keyboard protocol / CSI u, so the TUI receives
//! precise key events (disambiguated escape codes, event types, alternate
//! key names) on supporting terminals and standard key events everywhere
//! else.

use std::io::{IsTerminal as _, Write as _};

use tokio::io::AsyncReadExt as _;

/// An in-enhancement-mode report frame (kitty DSR response).
///
/// The enhanced keyboard protocol answers the startup `CSI ? u` query with
/// `CSI ? {mode};{flags};{modifiers}` terminated by `$u` (private-mode DSR
/// frame). Any frame ending `$u` — preceded by the `CSI ?` introducer —
/// means the terminal understood the query and reports its current
/// enhancement state; absent a frame the terminal does not speak the
/// protocol and must keep the legacy key encoding.
#[must_use]
pub fn csi_u_response_supported(bytes: &[u8]) -> bool {
    for (i, window) in bytes.windows(3).enumerate() {
        if window == b"\x1b[?" {
            let mut j = i + 3;
            while j + 1 < bytes.len() && bytes[j] != 0x1b {
                if bytes[j] == b'$' && bytes[j + 1] == b'u' {
                    return true;
                }
                j += 1;
            }
        }
    }
    false
}

/// Whether the enhanced-keyboard probe may run at all (contract 130): both
/// stdio ends must be terminals — the protocol only negotiates on an
/// interactive terminal, never on pipes / CI / redirected stdin (the 011
/// non-TTY degradation family).
#[must_use]
pub fn keyboard_probe_applicable(input_is_tty: bool, output_is_tty: bool) -> bool {
    input_is_tty && output_is_tty
}

/// Startup enhanced-keyboard probe (contract 130): writes the `CSI ? u`
/// query and reads stdin for one short, exclusive window before the
/// crossterm event reader hands keys to the loop, returning whether the
/// terminal answered with a CSI-u frame.
///
/// Timeout, non-terminal stdio, or an empty/foreign reply all degrade to
/// `false` — the TUI then keeps the standard key events with zero behavior
/// difference. The probe owns stdin briefly and does not replay bytes read
/// during the window (the same documented trade-off codex's
/// `terminal_probe` makes).
pub async fn probe_keyboard_enhancement() -> bool {
    if !keyboard_probe_applicable(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        return false;
    }
    {
        let mut stdout = std::io::stdout().lock();
        if stdout
            .write_all(b"\x1b[?u")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return false;
        }
    }
    let mut buffer = [0u8; 128];
    let read = tokio::time::timeout(std::time::Duration::from_millis(100), async {
        let mut stdin = tokio::io::stdin();
        let _ = stdin.read(&mut buffer).await;
        csi_u_response_supported(&buffer)
    });
    matches!(read.await, Ok(true))
}

#[cfg(test)]
mod tests {
    use super::{csi_u_response_supported, keyboard_probe_applicable};

    #[test]
    fn test_keyboard_probe_parses_supported() {
        // Contract 130: a CSI-u DSR response frame ends `$u` after the
        // `CSI ?` introducer — the terminal reports its enhancement state.
        assert!(
            csi_u_response_supported(b"\x1b[?1;2;3$u"),
            "an in-enhancement report frame is recognized"
        );
        assert!(
            csi_u_response_supported(b"\x1b[?0;0;0$u"),
            "a zero-state report still answers the query (support signal)"
        );
        // Response may arrive with unrelated preceding bytes.
        assert!(
            csi_u_response_supported(b"\x1b[6n\x1b[?1;2;3$u"),
            "the frame is found after earlier probe replies"
        );
    }

    #[test]
    fn test_keyboard_probe_timeout_degrades() {
        // Contract 130: an empty / foreign reply means the terminal does
        // not speak the protocol — the TUI keeps standard key events.
        assert!(
            !csi_u_response_supported(b""),
            "no reply degrades to standard keys"
        );
        assert!(
            !csi_u_response_supported(b"\x1b[$"),
            "a truncated frame (no terminating `u`) is not support"
        );
        assert!(
            !csi_u_response_supported(b"hello"),
            "arbitrary non-protocol input is not support"
        );
        assert!(
            !csi_u_response_supported(b"\x1b[?1;2;3"),
            "a `CSI ?` frame without the `$u` terminator is not support"
        );
    }

    #[test]
    fn test_keyboard_probe_applicable_non_tty() {
        // Contract 130 non-TTY degradation (011 family): the protocol is
        // negotiated only when both stdio ends are terminals — pipes / CI
        // never run the probe.
        assert!(keyboard_probe_applicable(true, true));
        assert!(!keyboard_probe_applicable(false, true));
        assert!(!keyboard_probe_applicable(true, false));
        assert!(!keyboard_probe_applicable(false, false));
    }
}
