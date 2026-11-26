//! Enhanced keyboard protocol (contract 130): startup probe and response
//! parsing for the kitty keyboard protocol / CSI u, so the TUI receives
//! precise key events (disambiguated escape codes, event types, alternate
//! key names) on supporting terminals and standard key events everywhere
//! else.

use std::io::{IsTerminal as _, Write as _};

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

/// Reads the probe window until a CSI-u frame arrives or the deadline
/// passes. Pure over the read and wait closures so the deadline and
/// split-frame handling are directly testable (contract 132). The deadline
/// is checked at the top of every iteration — including the data path — so
/// sustained input (a paste or a held key during the window) cannot extend
/// the probe past its window: the old loop only checked the deadline on the
/// WouldBlock path and spun while data kept flowing.
// Unix-only: the sole production caller sits inside the `cfg(unix)` block of
// `probe_keyboard_enhancement` (the probe drives a non-blocking fd via fcntl).
// The unit tests that exercise it carry the same gate.
#[cfg(unix)]
fn probe_read_loop(
    mut read_chunk: impl FnMut(&mut [u8]) -> std::io::Result<usize>,
    deadline: std::time::Instant,
    mut wait: impl FnMut(),
) -> bool {
    let mut bytes = Vec::with_capacity(64);
    loop {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        let mut chunk = [0u8; 64];
        match read_chunk(&mut chunk) {
            Ok(0) => return false,
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                if csi_u_response_supported(&bytes) {
                    return true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => wait(),
            Err(_) => return false,
        }
    }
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
///
/// The window reads with a non-blocking fd (fcntl) instead of a blocking
/// `tokio::io::stdin` read: a cancelled blocking read leaves its reader
/// thread parked on the fd, stealing every later key from the crossterm
/// event reader for the whole session (the Chinese-IME / paste regression
/// surfaced this — all input vanished after the probe timed out).
///
/// The caller must have raw mode on before probing (contract 132): a
/// canonical-mode tty never delivers the DSR answer — the frame has no
/// newline, so the line discipline holds it back and the probe would always
/// time out (the contract 130 enhancement never activated on real
/// terminals). The CLI enters the terminal guard first, then probes, then
/// negotiates.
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
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd as _;

        let fd = std::io::stdin().as_raw_fd();
        // SAFETY: `fcntl` on the process stdin fd is a plain flag
        // read/modify/write with no aliasing side effects.
        let original_flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        // SAFETY: setting O_NONBLOCK on stdin; the fd stays open for the
        // whole probe and crossterm's reader tolerates either mode.
        let nonblock_armed = original_flags >= 0
            && unsafe { libc::fcntl(fd, libc::F_SETFL, original_flags | libc::O_NONBLOCK) } >= 0;
        if !nonblock_armed {
            return false;
        }
        let supported = probe_read_loop(
            |chunk| {
                // SAFETY: `fd` is stdin, valid while the process lives;
                // `chunk` is a local buffer large enough for the returned
                // count, and the raw read touches no other state.
                let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
                if n < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(n as usize)
                }
            },
            std::time::Instant::now() + std::time::Duration::from_millis(100),
            || std::thread::sleep(std::time::Duration::from_millis(5)),
        );
        // SAFETY: restoring the original blocking mode; the fd is still
        // open and owned by the process.
        unsafe { libc::fcntl(fd, libc::F_SETFL, original_flags) };
        supported
    }
    #[cfg(not(unix))]
    {
        // Windows: there is no fcntl/O_NONBLOCK, and a blocking stdin read
        // would risk the same lingering-reader loss against the console
        // input buffer — skip the probe and keep standard key events (the
        // contract 130 degradation path).
        false
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::probe_read_loop;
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

    #[cfg(unix)]
    #[test]
    fn test_probe_read_loop_response_found() {
        // Contract 132: a CSI-u frame on the first read answers the query
        // immediately — no waiting for the deadline.
        let supported = probe_read_loop(
            |buf| {
                buf[..8].copy_from_slice(b"\x1b[?1;1$u");
                Ok(8)
            },
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            || panic!("no wait expected on the data path"),
        );
        assert!(supported, "a complete frame on the first read is support");
    }

    #[cfg(unix)]
    #[test]
    fn test_probe_read_loop_split_frame() {
        // Contract 132: the frame may arrive split across reads (terminal
        // pacing) — the accumulated buffer is scanned after every read.
        let frame = b"\x1b[?1;1;2$u";
        let mut delivered = 0usize;
        let supported = probe_read_loop(
            |buf| {
                let n = (frame.len() - delivered).min(buf.len());
                buf[..n].copy_from_slice(&frame[delivered..delivered + n]);
                delivered += n;
                Ok(n)
            },
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            || panic!("no wait expected on the data path"),
        );
        assert!(supported, "a frame split across reads is recognized");
    }

    #[cfg(unix)]
    #[test]
    fn test_probe_read_loop_deadline_while_data_flows() {
        // Contract 132 C1 regression: sustained data without a frame must
        // still stop at the deadline — the old loop only checked it on the
        // WouldBlock path and spun while data kept flowing.
        let mut reads = 0usize;
        let supported = probe_read_loop(
            |buf| {
                buf[..4].copy_from_slice(b"data");
                reads += 1;
                Ok(4)
            },
            // A generous window keeps the test deterministic under parallel
            // load: the data path iterates far more than twice within it.
            std::time::Instant::now() + std::time::Duration::from_millis(200),
            || panic!("no wait expected on the data path"),
        );
        assert!(!supported, "sustained data without a frame is not support");
        assert!(reads >= 2, "the data path must iterate: {reads}");
    }

    #[cfg(unix)]
    #[test]
    fn test_probe_read_loop_would_block_until_deadline() {
        // Contract 132: a terminal that never answers keeps the probe
        // polling and stops at the deadline — the standard-key degradation.
        let supported = probe_read_loop(
            |_| Err(std::io::Error::from(std::io::ErrorKind::WouldBlock)),
            std::time::Instant::now() + std::time::Duration::from_millis(10),
            || {},
        );
        assert!(!supported, "no reply within the window is not support");
    }

    #[cfg(unix)]
    #[test]
    fn test_probe_read_loop_eof_and_error() {
        // Contract 132: EOF and hard read errors end the probe immediately.
        let far = std::time::Instant::now() + std::time::Duration::from_secs(10);
        assert!(
            !probe_read_loop(|_| Ok(0), far, || panic!("no wait expected")),
            "EOF ends the probe"
        );
        assert!(
            !probe_read_loop(
                |_| Err(std::io::Error::other("io")),
                far,
                || { panic!("no wait expected") }
            ),
            "a read error ends the probe"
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
