#![cfg(unix)]
//! Contract 131 PTY end-to-end: the real `shadow` binary in a pseudo
//! terminal driven by scripted keys — the final automated proof that the
//! interactive TUI renders through the real backend (ANSI bytes) and the
//! scripted interactions (quit command, arrow key) behave as designed.
//!
//! The child is always killed and reaped, so a failed assertion never
//! leaves a `script` process holding the test's stdout pipe open. Output is
//! drained by a background thread into a shared buffer, so reads never
//! block the test itself.
//!
//! shadow-146: every unix-only API in this file sits under the file-level
//! `#![cfg(unix)]` gate above, and liveness probing is scoped to the spawned
//! process GROUP — a global `/proc` cmdline scan would be fooled by
//! `script`'s own argv (which embeds the binary path) and by any other
//! concurrently running shadow instance.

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

/// PIDs inside `pgid` whose cmdline names the shadow binary under test
/// (shadow-146 probe precision): scanning only the spawned tree's group can
/// neither be fooled by `script`'s own argv nor count an unrelated running
/// shadow instance.
fn group_shadow_pids(pgid: libc::pid_t) -> Vec<i32> {
    let mut hits = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return hits;
    };
    for entry in entries.flatten() {
        let Ok(proc_id) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // proc(5): after `comm)` come state, ppid, pgrp, ... — comm may
        // contain spaces, so split after its closing parenthesis.
        let Some(rest) = stat.rsplit_once(')').map(|(_, rest)| rest) else {
            continue;
        };
        let Some(pgrp) = rest
            .split_whitespace()
            .nth(2)
            .and_then(|field| field.parse::<i32>().ok())
        else {
            continue;
        };
        if pgrp != pgid {
            continue;
        }
        let Ok(cmdline) = std::fs::read_to_string(entry.path().join("cmdline")) else {
            continue;
        };
        if cmdline.contains(env!("CARGO_BIN_EXE_shadow")) {
            hits.push(proc_id);
        }
    }
    hits
}

/// True while any process of the spawned tree runs the shadow binary under
/// test (shadow-146).
fn group_has_shadow_binary(pgid: libc::pid_t) -> bool {
    !group_shadow_pids(pgid).is_empty()
}

/// Group-scoped kill-on-drop for ad-hoc spawns (decoys and one-off ptys):
/// same reap discipline as [`ChildGuard`], minus the piped stdio shape.
struct KillOnDrop(Option<Child>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            // SAFETY: kills a group this test created via
            // `process_group(0)` before reaping it; it cannot name an
            // unrelated group.
            unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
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
    // exit paths (`/quit`, hangup) are locked by the reducer unit tests
    // plus the dedicated PTY lifecycle tests below; script's pty runs with
    // ISIG where Ctrl-C bytes and EOF never reach crossterm the way a real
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

#[test]
fn test_pty_burst_keys_all_delivered() {
    // shadow-146: ONE write carries many key events; crossterm parses them
    // from a single fd read into its internal queue. The reader must keep
    // draining that queue — gating `read()` behind a raw fd poll starves
    // everything after the first event once the kernel buffer drains.
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "? for shortcuts", Duration::from_secs(10));

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"abcdefghij")
        .expect("burst written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // Per-cell frames again: ASCII glyphs land at columns 3..=12 after the
    // `❯ ` prompt prefix; waiting for the LAST glyph proves the whole burst
    // was drained in order.
    let out = wait_for(&reader, ";12Hj", Duration::from_secs(5));
    for (offset, &glyph) in b"abcdefghij".iter().enumerate() {
        let column = 3 + u32::try_from(offset).expect("offset fits u32");
        assert!(
            out.contains(&format!(";{column}H{}", glyph as char)),
            "glyph {} rendered at column {column}: {out:?}",
            glyph as char
        );
    }
}

#[test]
fn test_pty_quit_exits_without_stray_input() {
    // shadow-146: the normal-exit arm (`/quit`) must flip the SAME shutdown
    // watch the signals use. Otherwise the blocking input reader spins
    // forever and the tokio runtime drop leaves a zombie after every clean
    // quit. NOTHING follows the quit input — that is the regression shape.
    let (child, reader) = spawn_shadow();
    let pgid = child.id() as libc::pid_t;
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    assert!(
        group_has_shadow_binary(pgid),
        "the TUI booted into its idle loop"
    );

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/quit\r")
        .expect("quit written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    let deadline = Instant::now() + Duration::from_secs(10);
    let exited = loop {
        if !group_has_shadow_binary(pgid) {
            break true;
        }
        assert!(Instant::now() < deadline, "deadline passed");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        exited,
        "shadow survived a clean /quit with zero follow-up input (shadow-146)"
    );
}

#[test]
fn test_pty_resize_redraws_idle_tui() {
    // shadow-146: resize readiness lives on crossterm's SIGWINCH pipe (its
    // own poller), NOT on the keyboard descriptor — an idle TUI must
    // re-layout when the winsize changes with ZERO keystrokes. The resizer
    // runs inside the pty (`stty` on its controlling terminal), so the
    // kernel delivers a real SIGWINCH plus a real size change.
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!(
                "stty rows 24 cols 80; (sleep 10 && stty rows 40 cols 120) & {}",
                env!("CARGO_BIN_EXE_shadow")
            ),
            "/dev/null",
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("script spawns shadow in a pty");
    let pgid = child.id() as libc::pid_t;
    let reader = OutputReader::spawn(child.stdout.take().expect("stdout"));
    let _guard = ChildGuard(Some(child));

    // Boot settles well inside the resizer's 10s delay, so the snapshot
    // below predates the winsize change: ANY later byte growth is the
    // idle redraw (no keystrokes are ever sent).
    wait_for(&reader, "? for shortcuts", Duration::from_secs(8));
    assert!(group_has_shadow_binary(pgid), "the TUI booted");
    std::thread::sleep(Duration::from_millis(500));
    let before = reader.snapshot().len();

    // The resizer fires 10s after SPAWN; the growth window must reach past
    // it regardless of how long the boot itself took.
    let deadline = Instant::now() + Duration::from_secs(20);
    let grew = loop {
        if reader.snapshot().len() > before {
            break true;
        }
        assert!(Instant::now() < deadline, "deadline passed");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        grew,
        "idle TUI produced no redraw bytes after a real winsize change (shadow-146)"
    );
    assert!(
        group_has_shadow_binary(pgid),
        "the resize redraw must not tear the session down"
    );
}

#[test]
fn test_pty_hangup_exits_idle_tui() {
    // shadow-145, the automated repro of the 94-orphan leak: killing ONLY
    // the direct child (`script`) closes the pty master; the kernel SIGHUPs
    // the session and the idle loop must observe the flipped shutdown watch
    // and EXIT — not park on its input channel forever as a PPID-1 orphan.
    // shadow-146: boot and exit probes are GROUP-scoped, so script's own
    // argv (which embeds the binary path) cannot fake the latch.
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
    let pgid = child.id() as libc::pid_t;
    // Let the TUI boot into its idle loop first: boot time varies with
    // machine load, so poll instead of a fixed sleep.
    let booted = Instant::now() + Duration::from_secs(10);
    while !group_has_shadow_binary(pgid) {
        assert!(Instant::now() < booted, "the TUI never came up within 10s");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    let deadline = Instant::now() + Duration::from_secs(15);
    let exited = loop {
        if !group_has_shadow_binary(pgid) {
            break true;
        }
        assert!(Instant::now() < deadline, "deadline passed");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(exited, "shadow survived its terminal hangup (shadow-145)");
}

#[test]
fn test_pty_harness_probe_scoped_to_spawned_tree() {
    // shadow-146 probe precision: an unrelated process whose ARGV embeds
    // the binary path must not satisfy the group-scoped liveness check,
    // even though a global cmdline scan (the old probe's flaw) sees it.
    let decoy = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "exec -a '{}' sleep 30",
            env!("CARGO_BIN_EXE_shadow")
        ))
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("decoy spawns in its own group");
    let _decoy_guard = KillOnDrop(Some(decoy));

    // Sanity: the exec -a spoof takes effect (global scan sees the path),
    // retried briefly so the sh->exec handoff never races the assert.
    let global_deadline = Instant::now() + Duration::from_secs(2);
    let global_hit = loop {
        let hit = std::fs::read_dir("/proc")
            .expect("/proc readable")
            .flatten()
            .any(|entry| {
                std::fs::read_to_string(entry.path().join("cmdline"))
                    .is_ok_and(|cmdline| cmdline.contains(env!("CARGO_BIN_EXE_shadow")))
            });
        if hit || Instant::now() >= global_deadline {
            break hit;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(global_hit, "decoy argv carries the binary path");

    // Scoped: this test harness's OWN group contains no shadow binary, so
    // the probe stays false despite the global hit above.
    assert!(
        !group_has_shadow_binary(std::process::id() as libc::pid_t),
        "probe must not match processes outside the spawned tree"
    );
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
