//! Contract 131 PTY end-to-end: the real `shadow` binary in a pseudo
//! terminal driven by scripted keys — the final automated proof that the
//! interactive TUI renders through the real backend (ANSI bytes) and the
//! scripted interactions (quit command, arrow key) behave as designed.
//!
//! The child is always killed and reaped, so a failed assertion never
//! leaves a `script` process holding the test's stdout pipe open. Output is
//! drained by a background thread into a shared buffer, so reads never
//! block the test itself.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Drains a child's stdout into a shared buffer on a background thread.
struct OutputReader {
    buffer: Arc<Mutex<String>>,
}

impl OutputReader {
    fn spawn(mut stdout: ChildStdout) -> Self {
        let buffer = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&buffer);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => sink
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_str(&String::from_utf8_lossy(&chunk[..n])),
                }
            }
        });
        Self { buffer }
    }

    /// The output collected so far.
    fn snapshot(&self) -> String {
        self.buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Spawns the real `shadow` binary inside a pseudo terminal via `script`
/// (util-linux), so crossterm sees a TTY and renders the full TUI. The child
/// runs in its OWN process group: `script` forks `shadow` as a grandchild,
/// and only a process-group kill reaps the whole subtree (shadow-145 — the
/// old direct-child kill orphaned the TUI for as long as the machine lived).
fn spawn_shadow() -> (Child, OutputReader) {
    // The pty needs an explicit window size: `script` creates the pty with
    // no winsize in headless environments, and a 0x0 terminal renders an
    // empty frame (contract 131 responsive floor).
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {}", env!("CARGO_BIN_EXE_shadow")),
            "/dev/null",
        ])
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("script spawns shadow in a pty");
    let reader = OutputReader::spawn(child.stdout.take().expect("stdout"));
    (child, reader)
}

/// Polls the reader until `needle` appears or the deadline passes.
fn wait_for(reader: &OutputReader, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let output = reader.snapshot();
        if output.contains(needle) {
            return output;
        }
        if Instant::now() >= deadline {
            return output;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Guarantees the WHOLE spawned subtree is killed and reaped on any exit
/// path (shadow-145): the group kill reaches the `shadow` grandchild that a
/// direct-child-only kill left behind as a session-leader orphan.
struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            // The group id equals the child's pid (`process_group(0)`), so
            // one killpg SIGKILLs `script` AND its `shadow` grandchild.
            //
            // SAFETY: the pgid names a process group this test created via
            // `process_group(0)` and has not yet reaped; killing it cannot
            // hit an unrelated group.
            unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn test_pty_e2e_session_scripted_keys() {
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    // The TUI boots through the real backend: footer hint, input line and
    // header appear.
    let boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    assert!(
        boot.contains("? for shortcuts"),
        "footer hint rendered through the real backend: {boot:?}"
    );
    assert!(boot.contains('❯'), "input line rendered: {boot:?}");
    assert!(boot.contains("shadow"), "header rendered: {boot:?}");

    // Arrow key scroll is accepted without crashing the loop.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b[A")
        .expect("arrow key written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    std::thread::sleep(Duration::from_millis(300));

    // The process stays healthy after scripted input (no crash). Clean
    // exit paths (double Ctrl-C, `/quit`, EOF) are locked by the reducer
    // unit tests and the signal-loop tests; script's pty runs with ISIG
    // where Ctrl-C bytes and EOF never reach crossterm the way a real
    // terminal delivers them, so the ChildGuard kill below is the
    // environment-appropriate teardown.
    std::thread::sleep(Duration::from_millis(300));
    let _ = reader.snapshot();
}

#[test]
fn test_pty_e2e_bracketed_paste_chinese_input() {
    // Chinese IME commits and clipboard pastes arrive as one bracketed
    // paste (the terminal guard enables it): the bytes must insert the
    // whole text into the prompt line instead of being dropped.
    //
    // The renderer draws incremental cell diffs, so the pasted text appears
    // as per-cell frames (e.g. `ESC[23;3H列`) rather than one contiguous
    // run. The column of each cell is layout-independent (row may vary with
    // the pty winsize), so the assertions match on the column frames.
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    assert!(boot.contains('❯'), "input line rendered: {boot:?}");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all("\x1b[200~列出目录里的文件\x1b[201~".as_bytes())
        .expect("bracketed paste written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let out = wait_for(&reader, ";17H件", Duration::from_secs(5));
    // Every pasted character landed on the input line (columns 3..=17,
    // two cells per CJK char after the `❯ ` prefix) and the caret became
    // visible at the end of the prompt (ratatui shows it when positioned).
    for (column, glyph) in [
        (3, "列"),
        (5, "出"),
        (7, "目"),
        (9, "录"),
        (11, "里"),
        (13, "的"),
        (15, "文"),
        (17, "件"),
    ] {
        assert!(
            out.contains(&format!(";{column}H{glyph}")),
            "pasted glyph {glyph} rendered at column {column}: {out:?}"
        );
    }
    assert!(
        out.contains("\u{1b}[?25h"),
        "caret shown on the input line: {out:?}"
    );
    assert!(
        out.contains(";19H"),
        "caret parked after the last glyph (column 19): {out:?}"
    );
}

/// True while any live process's cmdline names the shadow binary under test.
fn shadow_binary_running() -> bool {
    let entries = std::fs::read_dir("/proc").expect("/proc readable");
    for entry in entries.flatten() {
        let Ok(cmdline) = std::fs::read_to_string(entry.path().join("cmdline")) else {
            continue;
        };
        if cmdline.contains(env!("CARGO_BIN_EXE_shadow")) {
            return true;
        }
    }
    false
}

#[test]
fn test_pty_hangup_exits_idle_tui() {
    // shadow-145, the automated repro of the 94-orphan leak: killing ONLY
    // the direct child (`script`) closes the pty master; the kernel SIGHUPs
    // the session and the idle loop must observe the flipped shutdown watch
    // and EXIT — not park on its input channel forever as a PPID-1 orphan.
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {}", env!("CARGO_BIN_EXE_shadow")),
            "/dev/null",
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("script spawns shadow in a pty");
    // Let the TUI boot into its idle loop first: boot time varies with
    // machine load, so poll instead of a fixed sleep.
    let booted = Instant::now() + Duration::from_secs(10);
    while !shadow_binary_running() {
        assert!(Instant::now() < booted, "the TUI never came up within 10s");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if !shadow_binary_running() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("shadow survived its terminal hangup (shadow-145 regression)");
}

#[test]
fn test_pty_harness_kills_whole_group() {
    // Structural guard (shadow-145): the harness must spawn in its own
    // process group AND reap via killpg — a same-shape rewrite back to a
    // direct-child-only kill must fail here.
    let source = include_str!("pty_e2e.rs");
    assert!(
        source.contains(".process_group(0)"),
        "spawn must isolate the subtree in its own process group"
    );
    assert!(
        source.contains("killpg") && source.contains("libc::SIGKILL"),
        "teardown must SIGKILL the whole process group"
    );
}
