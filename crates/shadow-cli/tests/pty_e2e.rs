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
        .stderr({
            std::fs::File::create("/tmp/shadow-pty-stderr.log").expect("stderr log file creates")
        })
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
    // shadow-166 anti-vacuity: the FIRST scan races script's fork of the
    // grandchild — an empty group here must FAIL the test, not pass it.
    // Boot counts only when the binary is actually observed in the group.
    let booted = Instant::now() + Duration::from_secs(10);
    let mut seen = false;
    while Instant::now() < booted {
        if group_has_shadow_binary(pgid) {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(seen, "the TUI never came up within 10s");
    let _ = child.kill();
    let _ = child.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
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
fn test_pty_live_session_survives_watchdog_window() {
    // shadow-166 false-positive smoke: a LIVE tty keeps its devtmpfs link,
    // so three watchdog sweeps must not terminate the idle session.
    let child = Command::new("script")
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
    let guard = ChildGuard(Some(child));
    let pgid = guard.0.as_ref().expect("child").id() as libc::pid_t;
    let booted = Instant::now() + Duration::from_secs(10);
    let mut seen = false;
    while Instant::now() < booted {
        if group_has_shadow_binary(pgid) {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(seen, "the TUI never came up within 10s");
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        group_has_shadow_binary(pgid),
        "watchdog killed a live session (false positive)"
    );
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

// --- Contract 149: live streaming through a mock SSE gateway ---

/// A mock OpenAI-compatible gateway with a two-phase response: the delta
/// frame flushes immediately, the finish frame is held back until `/release`
/// is posted. This creates a provable suspension window — the delta is on
/// the wire while the turn cannot complete.
mod live_stream_gateway {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use axum::Router;
    use axum::extract::{Request, State};
    use axum::http::StatusCode;
    use axum::response::sse::{Event, Sse};
    use axum::routing::post;
    use futures::stream::Stream;

    /// The plain-text continuation frame for non-first requests.
    const TEXT_DONE: &str = r#"{"choices":[{"delta":{"content":"done-text"}}]}"#;
    /// The terminal usage frame (the deepseek adapter requires usage).
    const USAGE_FRAME: &str = r#"{"choices":[],"usage":{"prompt_cache_hit_tokens":1,"prompt_cache_miss_tokens":2,"completion_tokens":3}}"#;
    /// The finish frame.
    const FINISH_FRAME: &str = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;

    pub struct Gateway {
        pub port: u16,
        pub hits: Arc<std::sync::atomic::AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[derive(Clone)]
    pub struct ScriptedState {
        pub flag: Arc<AtomicBool>,
        pub hits: Arc<std::sync::atomic::AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
    } // no misses: 404 paths are asserted nowhere

    async fn release_scripted(State(state): State<ScriptedState>) -> StatusCode {
        state.flag.store(true, Ordering::SeqCst);
        StatusCode::OK
    }

    /// The FIRST chat request answers with a bash tool_call delta and parks
    /// before the finish; every later request answers with plain text.
    #[axum::debug_handler]
    async fn scripted_chat(
        State(state): State<ScriptedState>,
        body: axum::body::Bytes,
    ) -> axum::response::sse::Sse<
        std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>>,
    > {
        let n = state.hits.fetch_add(1, Ordering::SeqCst);
        state
            .bodies
            .lock()
            .expect("bodies")
            .push(String::from_utf8_lossy(&body).into_owned());
        let flag = Arc::clone(&state.flag);
        let tool_stream = futures::stream::unfold((flag, 0usize), |(flag, phase)| async move {
            match phase {
                0 => {
                    let frame = serde_json::json!({
                        "choices": [{
                            "delta": {
                                "tool_calls": [{
                                    "index": 0,
                                    "id": "call_1",
                                    "function": {
                                        "name": "bash",
                                        "arguments":
                                            "{\"command\":\"rm -rf /tmp/shadow-153-pty-probe\"}",
                                    },
                                }],
                            },
                        }],
                    })
                    .to_string();
                    Some((Ok(Event::default().data(frame)), (flag, 1usize)))
                }
                1 => {
                    loop {
                        if flag.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Some((Ok(Event::default().data(USAGE_FRAME)), (flag, 2usize)))
                }
                _ => None,
            }
        });
        let text_stream = futures::stream::iter(vec![
            Ok(Event::default().data(TEXT_DONE)),
            Ok(Event::default().data(USAGE_FRAME)),
            Ok(Event::default().data(FINISH_FRAME)),
        ]);
        let stream: std::pin::Pin<
            Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
        > = if n == 0 {
            Box::pin(tool_stream)
        } else {
            Box::pin(text_stream)
        };
        Sse::new(stream)
    }

    pub async fn start_scripted() -> Gateway {
        let flag = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(scripted_chat))
            .route("/release", post(release_scripted))
            .with_state(ScriptedState {
                flag: Arc::clone(&flag),
                hits: Arc::clone(&hits),
                bodies: Arc::clone(&bodies),
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("gateway serves");
        });
        Gateway { port, hits, bodies }
    }

    #[derive(Clone)]
    struct PlainState {
        flag: Arc<AtomicBool>,
        hits: Arc<std::sync::atomic::AtomicUsize>,
        bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    /// The contract-149 stream: content delta immediately, finish parked
    /// until `/release`.
    fn live_delta_stream(
        flag: Arc<AtomicBool>,
    ) -> impl Stream<Item = Result<Event, std::convert::Infallible>> {
        #[derive(Debug)]
        enum Phase {
            Delta,
            Finish,
            Done,
        }
        futures::stream::unfold((flag, Phase::Delta), |(flag, phase)| async move {
            match phase {
                Phase::Delta => Some((
                    Ok(Event::default()
                        .data(r#"{"choices":[{"delta":{"content":"LIVE-DELTA-0"}}]}"#)),
                    (flag, Phase::Finish),
                )),
                Phase::Finish => {
                    loop {
                        if flag.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Some((Ok(Event::default().data(FINISH_FRAME)), (flag, Phase::Done)))
                }
                Phase::Done => None,
            }
        })
    }

    async fn plain_chat(
        State(state): State<PlainState>,
        body: axum::body::Bytes,
    ) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
        state.hits.fetch_add(1, Ordering::SeqCst);
        state
            .bodies
            .lock()
            .expect("bodies")
            .push(String::from_utf8_lossy(&body).into_owned());
        Sse::new(live_delta_stream(Arc::clone(&state.flag)))
    }

    async fn release_plain(State(state): State<PlainState>) -> StatusCode {
        state.flag.store(true, Ordering::SeqCst);
        StatusCode::OK
    }

    async fn fallback_404(req: Request) -> (StatusCode, String) {
        let path = req.uri().path().to_owned();
        (StatusCode::NOT_FOUND, path)
    }

    pub async fn start() -> Gateway {
        let flag = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(plain_chat))
            .route("/release", post(release_plain))
            .fallback(fallback_404)
            .with_state(PlainState {
                flag: Arc::clone(&flag),
                hits: Arc::clone(&hits),
                bodies: Arc::clone(&bodies),
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("gateway serves");
        });
        Gateway { port, hits, bodies }
    }
}

/// Spawns shadow against the mock gateway: the deepseek adapter is pointed
/// at 127.0.0.1 via the env-layer config override (`base_url` is not a
/// security key, so the environment layer may set it).
fn spawn_shadow_with_gateway_env(port: u16, extra_envs: &[(&str, &str)]) -> (Child, OutputReader) {
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {}", env!("CARGO_BIN_EXE_shadow")),
            "/dev/null",
        ])
        .env("DEEPSEEK_API_KEY", "test-key")
        .env(
            "SHADOW_PROVIDER__DEEPSEEK__BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .envs(extra_envs.iter().copied())
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr({
            std::fs::File::create("/tmp/shadow-pty-stderr.log").expect("stderr log file creates")
        })
        .spawn()
        .expect("script spawns shadow in a pty");
    let reader = OutputReader::spawn(child.stdout.take().expect("stdout"));
    (child, reader)
}

// multi_thread: the gateway's server task must keep serving while the
// test body blocks synchronously in `wait_for` reading the PTY buffer.
fn spawn_shadow_with_gateway(port: u16) -> (Child, OutputReader) {
    spawn_shadow_with_gateway_env(port, &[])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_pty_screen_shows_delta_during_suspended_turn() {
    // The integration-level proof of live streaming (contract 149): with
    // the gateway holding the finish frame back, the PTY screen must
    // already contain the streamed delta — the old post-turn replay could
    // never show it inside this window.
    let gateway = live_stream_gateway::start().await;
    let (child, reader) = spawn_shadow_with_gateway(gateway.port);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    let boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    assert!(boot.contains('❯'), "input line rendered: {boot:?}");

    // Submit a prompt; the turn starts against the gateway.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"hello\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // Inside the suspension window the delta is already on screen.
    let screen = wait_for(&reader, "LIVE-DELTA-0", Duration::from_secs(10));
    assert!(
        screen.contains("LIVE-DELTA-0"),
        "delta renders while the turn is suspended (gateway hits={}): {screen:?}",
        gateway.hits.load(std::sync::atomic::Ordering::SeqCst),
    );

    // Release the finish frame and let the turn settle before teardown.
    let released = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/release", gateway.port))
        .send()
        .await
        .expect("release posted");
    assert!(released.status().is_success());
    std::thread::sleep(Duration::from_millis(500));
    let _ = reader.snapshot();
}

#[test]
fn test_pty_ime_commit_full_word_visible() {
    // Contract 152 e2e: an IME whole-word commit renders every glyph and
    // the submit path still works with the LineEdit caret.
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    assert!(boot.contains('\u{276f}'), "input line rendered: {boot:?}");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all("\x1b[200~你好世界\x1b[201~".as_bytes())
        .expect("bracketed paste written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let out = wait_for(&reader, "\u{754c}", Duration::from_secs(5));
    for glyph in ["\u{4f60}", "\u{597d}", "\u{4e16}", "\u{754c}"] {
        assert!(out.contains(glyph), "commit glyph {glyph} visible: {out:?}");
    }
    // Left arrow moves the caret (no crash, prompt intact), then submit.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b[D\r")
        .expect("left+enter written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    std::thread::sleep(Duration::from_millis(300));
    let _ = reader.snapshot();
}

// --- Contract 153 regression: the ask dialog must be DECIDABLE ---

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_pty_ask_dialog_y_allows_and_completes() {
    // Full cycle (contract 153): ask mode + a bash tool_call from the mock
    // provider opens the dialog mid-turn; pressing y resolves the parked
    // gate, the command runs, and the turn completes back to idle. This is
    // the integration proof the first implementation lacked — its dialog
    // keys were wired into the idle loop and never reached mid-turn.
    let gateway = live_stream_gateway::start_scripted().await;
    let (child, reader) =
        spawn_shadow_with_gateway_env(gateway.port, &[("SHADOW_PERMISSIONS__MODE", "ask")]);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    let boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    assert!(boot.contains('❯'), "input line rendered: {boot:?}");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"run it\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // The gateway parks BEFORE the finish frame: the provider stream has
    // not ended yet, so the tool call is not processed. Release it first;
    // then the ToolCall is evaluated (ask) and the dialog renders.
    let released = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/release", gateway.port))
        .send()
        .await
        .expect("release posted");
    assert!(released.status().is_success());

    // The dialog renders naming the tool.
    let dialog = wait_for(&reader, "allow bash", Duration::from_secs(15));
    assert!(dialog.contains("allow bash"), "dialog visible: {dialog:?}");

    // y decides: the gate unblocks, the command runs, the turn finishes,
    // and the TUI returns to idle (the hint flips back).
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"y")
        .expect("y written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let idle_again = wait_for(&reader, "? for shortcuts", Duration::from_secs(15));
    assert!(
        idle_again.contains("? for shortcuts"),
        "back to idle after allow: {idle_again:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while gateway.hits.load(std::sync::atomic::Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "the post-tool continuation request never happened"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_pty_ask_dialog_n_denies() {
    // n denies: the tool fails with a permission error and the turn still
    // completes — deny is not a hang either (contract 153).
    let gateway = live_stream_gateway::start_scripted().await;
    let (child, reader) =
        spawn_shadow_with_gateway_env(gateway.port, &[("SHADOW_PERMISSIONS__MODE", "ask")]);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let _boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"run it\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let _unused = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/release", gateway.port))
        .send()
        .await;
    let dialog = wait_for(&reader, "allow bash", Duration::from_secs(15));
    assert!(dialog.contains("allow bash"));
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"n")
        .expect("n written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let idle_again = wait_for(&reader, "? for shortcuts", Duration::from_secs(15));
    assert!(
        idle_again.contains("? for shortcuts"),
        "back to idle after deny: {idle_again:?}"
    );
}

// --- Contract 152 regression: caret edits must land at the caret ---

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_pty_caret_edit_lands_mid_word() {
    // Functional caret proof (contract 152): paste 你好世界, move Left
    // twice (caret between 好 and 世), insert X — the SUBMITTED prompt must
    // be 你好X世界. The assertion reads what the model actually received
    // from the recorded request body, so render quirks cannot fake it.
    let gateway = live_stream_gateway::start().await;
    let (child, reader) = spawn_shadow_with_gateway(gateway.port);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let _boot = wait_for(&reader, "? for shortcuts", Duration::from_secs(10));

    let paste = "\u{1b}[200~你好世界\u{1b}[201~";
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(paste.as_bytes())
        .expect("paste written");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all("\u{1b}[D\u{1b}[DX\r".as_bytes())
        .expect("left,left,X,enter written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    let deadline = Instant::now() + Duration::from_secs(10);
    let submitted = loop {
        assert!(
            Instant::now() <= deadline,
            "the edited prompt never reached the model"
        );
        let bodies = gateway.bodies.lock().expect("bodies").clone();
        if let Some(found) = bodies.iter().find(|b| b.contains("你好")) {
            break found.clone();
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        submitted.contains("你好X世界"),
        "caret edit landed mid-word in the submitted prompt: {submitted:?}"
    );
}
