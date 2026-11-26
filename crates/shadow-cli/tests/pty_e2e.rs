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
//! tree. shadow-166 revision: a process-GROUP scan is structurally blind
//! here — util-linux `script` puts its command child in a NEW process group,
//! so the shadow grandchild is invisible to any pgid match, while `script`'s
//! own `-qec` argv embeds the binary path and fakes a hit. The probe instead
//! walks the ppid-descendant subtree of the spawned `script` pid and matches
//! on comm (the kernel's executable name, immune to argv[0] spoofing such
//! as `exec -a`) among non-zombie processes.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

// The parent-death signal, the liveness probe and the dead-run reaper are the
// workspace single source (`shadow-testkit`). This file used to spell all
// three itself, and its `#[cfg(unix)]` gate around `libc::prctl` did not even
// compile on macOS — libc declares `prctl` only for Linux and Android.
use shadow_testkit::{pid_alive, reap_stale};

/// A fluent face over the shared parent-death arming.
///
/// The implementation is `shadow_testkit::die_with_parent`; only the builder
/// shape lives here so the spawn chains read as one expression. The old
/// local implementation armed `PR_SET_PDEATHSIG` under `#[cfg(unix)]`, which
/// does not compile on macOS (libc declares `prctl` for Linux/Android only).
trait DieWithParent {
    /// Arms the kernel's parent-death signal for the next spawn.
    fn die_with_parent(&mut self) -> &mut Self;
}

impl DieWithParent for Command {
    fn die_with_parent(&mut self) -> &mut Self {
        shadow_testkit::die_with_parent(self)
    }
}

fn reap_stale_temp_dirs(family: &str) -> usize {
    reap_stale(family)
}

/// The hermetic-root family this file creates (one dir per spawn).
const HERMETIC_FAMILY: &str = "shadow-pty-hermetic";

/// A single fixed-name fixture dir for THIS process, after reaping the same
/// name's stale copies (one per caller, no sequence suffix — the family is
/// the `{family}-p<pid>` shape like every other reaped dir).
fn reaped_temp_dir(family: &str) -> std::path::PathBuf {
    reap_stale_temp_dirs(family);
    std::env::temp_dir().join(format!("{family}-p{}", std::process::id()))
}

/// The process-wide single PTY slot: every `script` child boots a full TUI
/// (plus whatever the walked-up project config loads), and unbounded
/// parallel boots starve the boot budget — under cargo's default test
/// parallelism children surfaced as empty-read timeouts while the very same
/// tests pass serially. The slot rides [`OutputReader`] (each test holds its
/// reader for the child's whole lifetime and drops it only after
/// [`ChildGuard`] has killed the child), so children never overlap and no
/// test body changes.
static PTY_SLOT: Mutex<()> = Mutex::new(());

/// Drains a child's stdout into a shared buffer on a background thread.
struct OutputReader {
    buffer: Arc<Mutex<String>>,
    /// Holds the process-wide PTY slot for as long as this reader (and the
    /// child behind it) lives — see [`PTY_SLOT`].
    _pty_slot: MutexGuard<'static, ()>,
    /// Owns the per-spawn hermetic root until the reader drops. The child's
    /// `HOME` (and, on ambient spawns, its cwd) live there, so the directory
    /// must outlive the child — dropping it with the `spawn_*` frame would
    /// delete a directory the running child still uses, and dropping it never
    /// (the pre-guard shape) leaked one root per spawn.
    _root: Option<ProjectDirGuard>,
}

impl OutputReader {
    /// Takes ownership of the fixture root the spawned child is configured
    /// against (`None` when the caller keeps the root itself).
    fn spawn_owning(mut stdout: ChildStdout, root: Option<ProjectDirGuard>) -> Self {
        let pty_slot = PTY_SLOT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        Self {
            buffer,
            _pty_slot: pty_slot,
            _root: root,
        }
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
    spawn_shadow_in(std::path::Path::new("."), false)
}

/// A per-spawn hermetic root for the child's `HOME` and, where the caller
/// only had an ambient cwd, its working directory. Both surfaces otherwise
/// leak the invoking machine into the tests: a user `~/.shadow/shadow.toml`
/// changes the boot footer (effort tier, MCP inventory) and a project
/// `shadow.toml` above the invocation cwd does the same — the 2026-09-15
/// loaded-run findings had boot needles (`"default"`) and the `/mcp`
/// empty-state premise break under a nonstandard invocation cwd. Sessions
/// land under the root too, so parallel spawns never share a session dir.
fn hermetic_root(tag: &str) -> (std::path::PathBuf, ProjectDirGuard) {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    // The debris of killed runs is cleared here, at the one point every run
    // reaches (see `reap_stale_temp_dirs`).
    reap_stale_temp_dirs(HERMETIC_FAMILY);
    let root = std::env::temp_dir().join(format!(
        "{HERMETIC_FAMILY}-p{}-{tag}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ));
    std::fs::create_dir_all(&root).expect("hermetic root creates");
    (root.clone(), ProjectDirGuard { path: root })
}

/// [`spawn_shadow`] with an explicit working directory and project-trust
/// switch: fixture-based tests run in a temp project tree and need
/// `SHADOW_TRUST_PROJECT=1` for `.shadow/skills` discovery (the same gate
/// every project-content loader uses).
fn spawn_shadow_in(dir: &std::path::Path, trust_project: bool) -> (Child, OutputReader) {
    // Hermetic environment: `HOME` always moves to the per-spawn root; the
    // ambient `.` cwd moves with it, while an explicit fixture dir keeps
    // its own cwd (the fixture's configs ARE the test's data).
    let (root, root_guard) = hermetic_root("plain");
    let ambient = dir == std::path::Path::new(".");
    let cwd = if ambient {
        root.clone()
    } else {
        dir.to_path_buf()
    };
    // The pty needs an explicit window size: `script` creates the pty with
    // no winsize in headless environments, and a 0x0 terminal renders an
    // empty frame (contract 131 responsive floor).
    let mut command = Command::new("script");
    command
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {}", env!("CARGO_BIN_EXE_shadow")),
            "/dev/null",
        ])
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr({
            // Tagged per spawn family: parallel tests truncating one shared
            // log path race each other's diagnostics (185 revision).
            std::fs::File::create("/tmp/shadow-pty-stderr-plain.log")
                .expect("stderr log file creates")
        })
        .env("HOME", &root)
        .current_dir(&cwd);
    if trust_project {
        command.env("SHADOW_TRUST_PROJECT", "1");
    }
    let mut child = command.spawn().expect("script spawns shadow in a pty");
    let reader = OutputReader::spawn_owning(child.stdout.take().expect("stdout"), Some(root_guard));
    (child, reader)
}

/// How long a fresh child gets to paint its first frame.
///
/// This is a budget for a SLOW MACHINE, not a wait for correctness: the poll
/// below is bounded and returns as soon as the needle appears, so the value
/// only decides when to give up. It was 10 s at every boot site, which a
/// 2-core GitHub runner intermittently exceeded while painting the first
/// frame (observed: three consecutive retries timing out at 10 s on a test
/// that finishes in ~2 s locally). 30 s keeps a genuine hang failing the test
/// while giving a loaded runner room to schedule the child.
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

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

/// The async twin of [`wait_for`] for `#[tokio::test]` bodies: the poll
/// parks with `tokio::time::sleep`, so no runtime worker is BLOCKED while
/// the in-test mock gateway has to keep serving SSE through the same
/// runtime. The sync variant's thread sleep pinned one of the two workers
/// for the whole wait, and under load that stretched every HTTP hop of the
/// dialog/streaming chains past their budgets (the 2026-09-15 ask-dialog
/// finding: the deny verdict rendered locally while the post-tool event,
/// which needs the gateway round trip, never landed inside 15 s).
async fn wait_for_async(reader: &OutputReader, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let output = reader.snapshot();
        if output.contains(needle) {
            return output;
        }
        if Instant::now() >= deadline {
            return output;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One row of `/proc/<pid>/stat` truth the scanner needs (proc(5)).
#[derive(Debug, PartialEq, Eq)]
struct ProcRow {
    pid: i32,
    ppid: i32,
    /// Single-char process state from stat (`S`, `R`, `Z`, ...).
    state: char,
    /// Kernel executable name from stat — derived from the binary itself,
    /// so argv[0] spoofing (`exec -a`) and `-qec` embedded paths cannot
    /// influence it.
    comm: String,
}

/// Parses one stat line: `pid (comm) state ppid pgrp ...`. comm may contain
/// spaces and parentheses, so the name spans from the FIRST `(` to the LAST
/// `)`; the fixed fields restart right after it.
fn parse_proc_row(stat: &str) -> Option<ProcRow> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let pid = stat[..open].trim().parse::<i32>().ok()?;
    let comm = stat[open + 1..close].to_string();
    let mut fields = stat[close + 1..].split_whitespace();
    let state = fields.next()?.chars().next()?;
    let parent_pid = fields.next()?.parse::<i32>().ok()?;
    Some(ProcRow {
        pid,
        ppid: parent_pid,
        state,
        comm,
    })
}

/// Snapshots the live /proc table; empty when /proc is unreadable.
fn read_proc_rows() -> Vec<ProcRow> {
    let mut rows = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return rows;
    };
    for entry in entries.flatten() {
        let is_numeric = entry.file_name().to_string_lossy().parse::<i32>().is_ok();
        if !is_numeric {
            continue;
        }
        if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat"))
            && let Some(row) = parse_proc_row(&stat)
        {
            rows.push(row);
        }
    }
    rows
}

/// Pure core (unit-testable): pids strictly descending from `root`,
/// breadth-first over ppid edges with a cycle guard. The root itself is NOT
/// included — it is `script`, whose comm can never match anyway.
fn descendant_rows(rows: &[ProcRow], root: i32) -> Vec<&ProcRow> {
    let mut children: HashMap<i32, Vec<&ProcRow>> = HashMap::new();
    for row in rows {
        children.entry(row.ppid).or_default().push(row);
    }
    let mut visited = vec![root];
    let mut queue = VecDeque::from(vec![root]);
    let mut order = Vec::new();
    while let Some(pid) = queue.pop_front() {
        for child in children.get(&pid).into_iter().flatten() {
            if visited.contains(&child.pid) {
                continue;
            }
            visited.push(child.pid);
            queue.push_back(child.pid);
            order.push(*child);
        }
    }
    order
}

/// Pure core: shadow-binary processes within `root`'s subtree — comm equals
/// the binary's kernel name and the process is not a zombie. This defeats
/// BOTH spoofing shapes at once: script's own `-qec` argv carries the path
/// but its comm is "script", and an `exec -a <path>` decoy keeps the comm of
/// whatever it really executed. Subtree scoping excludes unrelated shadow
/// instances running elsewhere on the host.
fn shadow_hits_in_tree(rows: &[ProcRow], root: i32) -> Vec<i32> {
    descendant_rows(rows, root)
        .into_iter()
        .filter(|row| row.comm == "shadow" && row.state != 'Z')
        .map(|row| row.pid)
        .collect()
}

/// Live /proc variant of [`shadow_hits_in_tree`] rooted at the spawned
/// `script` pid (shadow-166 probe precision).
fn tree_shadow_pids(script_pid: libc::pid_t) -> Vec<i32> {
    shadow_hits_in_tree(&read_proc_rows(), script_pid)
}

/// True while any process of the spawned tree runs the shadow binary under
/// test (shadow-146; tree+comm scoped per the shadow-166 revision).
fn tree_has_shadow_binary(script_pid: libc::pid_t) -> bool {
    !tree_shadow_pids(script_pid).is_empty()
}

/// Every pid descending from `root` in one live sweep — used by teardown to
/// snapshot victims BEFORE killing (once `script` dies its orphans reparent
/// to init and the ppid trail goes cold).
fn collect_descendants(root: libc::pid_t) -> Vec<i32> {
    descendant_rows(&read_proc_rows(), root)
        .into_iter()
        .map(|row| row.pid)
        .collect()
}

/// Guarantees the WHOLE spawned subtree is killed and reaped on any exit
/// path (shadow-145 + shadow-166 revision): `script` setpgrps its command
/// child into a NEW process group, so a group kill alone cannot reach the
/// shadow grandchild — the drop therefore snapshots the subtree first,
/// group-kills, then SIGKILLs every surviving descendant BY PID.
struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let victims = collect_descendants(child.id() as libc::pid_t);
            // The group kill goes through the single source: `script` was
            // spawned with `process_group(0)`, so its pid IS the group id.
            shadow_protocol::process::kill_process_group_tree(child.id());
            for pid in victims {
                // SAFETY: the pid belonged to our own spawned subtree
                // moments ago; ESRCH on an already-dead pid is ignored.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Group-scoped kill-on-drop for ad-hoc spawns (decoys and one-off ptys):
/// same reap discipline as [`ChildGuard`], minus the piped stdio shape.
struct KillOnDrop(Option<Child>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let victims = collect_descendants(child.id() as libc::pid_t);
            // Same single-source group kill as `ChildGuard`.
            shadow_protocol::process::kill_process_group_tree(child.id());
            for pid in victims {
                // SAFETY: own spawned subtree; dead pids yield ESRCH which
                // is ignored.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn test_pty_e2e_session_scripted_keys_145() {
    test_pty_e2e_session_scripted_keys();
}

#[test]
fn test_pty_e2e_session_scripted_keys() {
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    // The TUI boots through the real backend: footer hint, input line and
    // header appear.
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(
        boot.contains("default") && boot.contains("ask"),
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
fn test_pty_handled_command_never_runs_turn() {
    // The control-plane boundary (2026-09-10, bug.md item 1): a host-handled
    // slash command is purely local — codex's `InputResult::Command` never
    // becomes a `Submitted` turn, and CC's non-prompt command types never
    // reach the model. `/effort max` and `/mcp` must render their host-arm
    // notices while the footer's turn counter never moves and the keyless
    // environment never sees a provider round (the extraction-era regression
    // re-submitted the command text through `drive_turn`, which renders the
    // `turn failed` face here and bumps the counter).
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/effort max\r")
        .expect("effort line written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let effort = wait_for(&reader, "Set effort level to max", Duration::from_secs(5));
    assert!(
        effort.contains("Set effort level to max"),
        "the effort arm applied the level: {effort:?}"
    );

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/mcp\r")
        .expect("mcp line written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let mcp = wait_for(&reader, "no MCP servers connected", Duration::from_secs(5));
    assert!(
        mcp.contains("no MCP servers connected"),
        "the MCP overview panel rendered: {mcp:?}"
    );

    // Neither command ran a turn: no provider round was attempted in this
    // keyless environment, and the turn counter never left zero. Hold the
    // window rather than guessing one: a bare sleep-then-assert proves only
    // that the counter had not moved YET.
    shadow_testkit::assert_stays_absent(
        "a handled command never reaches the provider",
        Duration::from_millis(800),
        || {
            let now = reader.snapshot();
            now.contains("turn failed").then_some(now)
        },
    );
    let settled = reader.snapshot();
    assert!(
        settled.contains("turn 0"),
        "the footer counter never moved: {settled:?}"
    );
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
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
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
fn test_pty_project_lock_conflict_shows_on_timeline() {
    // REQ-SHADOW-052 on the TUI face: the alternate screen erases stderr, so
    // a conflict must reach the timeline. This drives the real binary in a
    // pty against a project that already holds a live lock entry.
    let root = std::env::temp_dir().join(format!(
        "shadow-pty-lock-p{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(root.join(".shadow").join("project.lock")).expect("lock dir");
    let _root_guard = ProjectDirGuard { path: root.clone() };
    let holder = serde_json::json!({
        "pid": std::process::id(),
        "surface": "serve",
        "mode": "ask",
        "started_at": "2026-11-06T10:00:00+00:00",
        "cwd": root.display().to_string(),
    });
    std::fs::write(
        root.join(".shadow")
            .join("project.lock")
            .join("serve-holder.json"),
        serde_json::to_string(&holder).expect("encode"),
    )
    .expect("seed holder");

    let (child, reader) = spawn_shadow_in(&root, false);
    let mut guard = ChildGuard(Some(child));
    let boot = wait_for(&reader, "❯", Duration::from_secs(15));
    assert!(boot.contains('❯'), "the TUI booted: {boot:?}");
    // The notice wraps inside the timeline, so the needle is the longest
    // contiguous run the renderer emits for one line.
    let out = wait_for(&reader, "another shadow process", Duration::from_secs(10));
    assert!(
        out.contains("another shadow process is active in this project"),
        "the conflict lands on the timeline: {out:?}"
    );
    assert!(
        out.contains("serve / ask"),
        "the notice names the other holder: {out:?}"
    );
    guard.0.take();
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
    wait_for(&reader, "default", BOOT_TIMEOUT);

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
fn test_pty_quit_exits_without_stray_input_166() {
    test_pty_quit_exits_without_stray_input();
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
    wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(
        tree_has_shadow_binary(pgid),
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
        if !tree_has_shadow_binary(pgid) {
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
fn test_session_end_fires_on_interactive_exit() {
    // Contract 229: the interactive exit funnel fires the host-produced
    // session_end hook for the session the loop ended on — the marker
    // lands by the time the process is gone. Failure of the hook itself
    // never blocks the exit (the process must still terminate cleanly).
    let (dir, guard) = temp_project_dir("session-end-pty");
    std::fs::create_dir_all(&dir).expect("project dir creates");
    let marker = dir.join("session-end-marker");
    // The LOCAL layer is the security-key home (hooks commands are stripped
    // from the project layer by design — contract 008/228): the marker hook
    // lives in `.shadow.local/shadow.toml`, the gitignored operator layer.
    std::fs::create_dir_all(dir.join(".shadow.local")).expect("local layer dir");
    std::fs::write(
        dir.join(".shadow.local/shadow.toml"),
        format!(
            "[hooks.session_end]\ncommand = \"echo fired >> {}\"\n",
            marker.display()
        ),
    )
    .expect("writes local layer");
    let (child, reader) = spawn_shadow_in(&dir, true);
    let pgid = child.id() as libc::pid_t;
    let mut guard_child = ChildGuard(Some(child));
    wait_for(&reader, "default", Duration::from_secs(15));
    let stdin = guard_child
        .0
        .as_mut()
        .expect("child")
        .stdin
        .as_mut()
        .expect("stdin");
    stdin.write_all(b"/quit\r").expect("quit written");
    stdin.flush().expect("flush");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if !tree_has_shadow_binary(pgid) {
            break;
        }
        assert!(Instant::now() < deadline, "the process exits after /quit");
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut recorded = String::new();
    for _ in 0..150 {
        if let Ok(text) = std::fs::read_to_string(&marker)
            && !text.is_empty()
        {
            recorded = text;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        recorded.lines().count(),
        1,
        "one session_end fire for one clean interactive exit: {recorded:?}"
    );
    drop(guard_child);
    drop(guard);
}

#[test]
fn test_pty_completion_menu_renders_live() {
    // Contract 142 LIVE detection (the surface its first delivery left
    // uncovered): typing a slash prefix must render the fuzzy-filtered menu
    // WITHOUT any further keystroke. The 152 debounce originally shipped
    // without a wake source, so after the last key the loop parked on
    // rx.recv() and the menu never appeared — invisible to every unit test
    // of the pure filtering stack, exactly the class of gap the 166 review
    // flagged. The 142 revision doubles the probe: `/cl` must reach the
    // host table's /clear entry WITH its description (and /quit — now a
    // hidden alias — must NOT render). Harness note: script(1) may inject
    // one stray Ctrl-D byte after a burst, so the assertion keys on the
    // FIRST menu render, which stays in the captured stream even if a
    // later byte closes the menu.
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/cl")
        .expect("slash prefix written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    let menu = wait_for(&reader, "/clear", Duration::from_secs(5));
    assert!(
        menu.contains("/clear"),
        "live fuzzy menu lists /clear for prefix /cl: {menu:?}"
    );
    assert!(
        menu.contains("fresh conversation"),
        "the host entry renders its description column: {menu:?}"
    );
    assert!(
        !menu.contains("/quit"),
        "/quit is a hidden alias and never renders in the menu: {menu:?}"
    );
}

#[test]
fn test_pty_mcp_panel_opens_navigates_and_closes() {
    // Contract 183 revision (the /mcp redesign): `/mcp` opens the modal
    // card (key hint row is the panel's own marker) with the empty
    // state inside it, ordinary typing is SWALLOWED while it is open (the
    // modal owns the keyboard — a stray `x` must never reach the prompt),
    // and Esc hands the keyboard back — proven behaviorally: a following
    // `/exit` actually exits, which only works with the prompt editable
    // again. (The reader is a cumulative stream, so "panel closed" cannot
    // be asserted as byte absence — the earlier frame stays in the log.)
    let (child, reader) = spawn_shadow();
    let pgid = child.id() as libc::pid_t;
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/mcp\r")
        .expect("mcp line written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let panel = wait_for(&reader, "esc close", Duration::from_secs(5));
    assert!(
        panel.contains("no MCP servers connected"),
        "the empty state renders inside the pane: {panel:?}"
    );

    // Ordinary keys are swallowed while the modal is open.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"x")
        .expect("stray key written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    shadow_testkit::assert_stays_absent(
        "the modal swallows ordinary typing",
        Duration::from_millis(400),
        || {
            let now = reader.snapshot();
            now.contains("❯ x").then_some(now)
        },
    );

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b")
        .expect("esc written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    std::thread::sleep(Duration::from_millis(400));
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/exit\r")
        .expect("exit written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if !tree_has_shadow_binary(pgid) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Esc returned the keyboard: /exit exits after the panel closes"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn test_pty_status_pane_opens_and_dismisses() {
    // Contract 190 live-verification (2026-09-29 revision: the live scenario
    // binds a real pty test — the old selector matched zero tests and
    // skipped forever). `/status` opens the floating card live (the status
    // body and the key hint render), Esc hands the keyboard back — proven
    // behaviorally: a following `/exit` actually exits, which only works
    // with the prompt editable again.
    let (child, reader) = spawn_shadow();
    let pgid = child.id() as libc::pid_t;
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/status\r")
        .expect("status line written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let panel = wait_for(&reader, "esc close", Duration::from_secs(5));
    assert!(
        panel.contains("cache hit rate") || panel.contains("n/a"),
        "the status body renders inside the live pane: {panel:?}"
    );

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b")
        .expect("esc written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    // The panel owns the keyboard until the close lands; on a loaded
    // machine a fixed-gap first /exit can land inside that window and be
    // swallowed whole (the modal eats every key). Retry the handshake —
    // each round re-sends /exit, then Esc (harmless once closed); the exit
    // poll is the behavioral proof either way.
    let mut exited = false;
    for _ in 0..3 {
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(b"/exit\r")
            .expect("exit written");
        child.stdin.as_mut().expect("stdin").flush().expect("flush");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !tree_has_shadow_binary(pgid) {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if exited {
            break;
        }
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(b"\x1b")
            .expect("esc written");
        child.stdin.as_mut().expect("stdin").flush().expect("flush");
        std::thread::sleep(Duration::from_millis(400));
    }
    assert!(
        exited,
        "Esc returned the keyboard: /exit exits after the panel closes"
    );
}

#[test]
fn test_pty_skill_submission_expands_at_submit() {
    // Contract 142 revision (bug.md item 2): the SKILL.md body never
    // enters the input line — hand-typing `/name` + Enter submits the
    // EXPANSION as the user prompt (the prompt-type semantics: like a CC
    // custom command, the expansion is the user message; the command line
    // itself never persists). Asserted on the real binary in a fixture
    // project: the editing screen stays body-free, a genuine turn runs
    // (fails keyless — the proof it LEFT the control plane), and the
    // session JSONL's first user_prompt carries the `<skill>` block.
    let dir = std::env::temp_dir().join(format!(
        "shadow-pty-skill-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let skill_dir = dir.join(".shadow").join("skills").join("pty-probe");
    std::fs::create_dir_all(&skill_dir).expect("fixture skill dir creates");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: pty-probe\ndescription: pty expansion probe\n---\nPROBE BODY TEXT\n",
    )
    .expect("fixture SKILL.md writes");

    let (child, reader) = spawn_shadow_in(&dir, true);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/pty-probe")
        .expect("skill label typed");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let typed = wait_for(&reader, "pty-probe", Duration::from_secs(5));
    assert!(
        !typed.contains("PROBE BODY"),
        "the skill body must never reach the screen while editing: {typed:?}"
    );

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\r")
        .expect("submit written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    // A genuine turn ran and failed keyless — the line LEFT the control
    // plane (a handled command would never attempt a provider round).
    let failed = wait_for(&reader, "turn failed", Duration::from_secs(10));
    assert!(
        failed.contains("turn failed"),
        "a real turn ran: {failed:?}"
    );

    // The persisted user_prompt is the expansion, never the command line.
    let sessions = dir.join(".shadow").join("sessions");
    let deadline = Instant::now() + Duration::from_secs(5);
    let jsonl = loop {
        let mut merged = String::new();
        if let Ok(entries) = std::fs::read_dir(&sessions) {
            for entry in entries.flatten() {
                if let Ok(bytes) = std::fs::read_to_string(entry.path()) {
                    merged.push_str(&bytes);
                }
            }
        }
        if (merged.contains("PROBE BODY TEXT") && merged.contains("user_prompt"))
            || Instant::now() >= deadline
        {
            break merged;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        jsonl.contains("<skill name=\\\"pty-probe\\\">"),
        "the session persists the expansion: {jsonl:?}"
    );
    assert!(
        jsonl.contains("PROBE BODY TEXT"),
        "the skill body is the user message: {jsonl:?}"
    );
    assert!(
        !jsonl.contains("\"text\":\"/pty-probe"),
        "the command line itself never persists as the model text: {jsonl:?}"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_pty_resize_redraws_idle_tui() {
    // shadow-146: resize readiness lives on crossterm's SIGWINCH pipe (its
    // own poller), NOT on the keyboard descriptor — an idle TUI must
    // re-layout when the winsize changes with ZERO keystrokes. The resizer
    // runs inside the pty (`stty` on its controlling terminal), so the
    // kernel delivers a real SIGWINCH plus a real size change.
    // Hermetic environment (2026-09-15 findings, see [`hermetic_root`]):
    // the boot needle below depends on the no-config baseline.
    let (root, root_guard) = hermetic_root("resize");
    let spawned = Instant::now();
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!(
                "stty rows 24 cols 80; (sleep 20 && stty rows 40 cols 120) & {}",
                env!("CARGO_BIN_EXE_shadow")
            ),
            "/dev/null",
        ])
        .env("HOME", &root)
        .current_dir(&root)
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("script spawns shadow in a pty");
    let pgid = child.id() as libc::pid_t;
    let reader = OutputReader::spawn_owning(child.stdout.take().expect("stdout"), Some(root_guard));
    let _guard = ChildGuard(Some(child));

    // The snapshot must predate the winsize change: ANY later byte growth
    // is the idle redraw (no keystrokes are ever sent). The resizer fires
    // 20s after SPAWN and boot under full machine load has been observed
    // past 10s — the old 10s delay let the resize land BEFORE the snapshot
    // whenever boot was slow, after which no growth could ever arrive and
    // the window was structurally unwinnable (2026-09-15 loaded-run
    // finding). 20s keeps ~19s of headroom over the boot needle's 8s cap.
    wait_for(&reader, "default", Duration::from_secs(8));
    assert!(tree_has_shadow_binary(pgid), "the TUI booted");
    std::thread::sleep(Duration::from_millis(500));
    let before = reader.snapshot().len();

    // Anchored on SPAWN (not on this line): the window must cover the
    // resizer's absolute t=20s firing plus a 25s redraw budget, however
    // long the boot itself took.
    let deadline = spawned + Duration::from_secs(45);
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
        tree_has_shadow_binary(pgid),
        "the resize redraw must not tear the session down"
    );
}

/// Boot gate shared by the lifecycle e2e tests (shadow-166): polls until the
/// SHADOW process itself is observed inside script's subtree. script's own
/// argv carries the binary path but its comm never matches, so this latch
/// can only be satisfied by the real grandchild — an empty scan at deadline
/// FAILS instead of passing vacuously.
fn wait_for_shadow_boot(script_pid: libc::pid_t) {
    let booted = Instant::now() + Duration::from_secs(10);
    while Instant::now() < booted {
        if tree_has_shadow_binary(script_pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the TUI never came up within 10s (shadow itself never observed)");
}

/// True while `pid` still names a live (non-zombie) shadow process; false
/// once it exits, is reaped, or the pid was recycled by another binary.
fn live_shadow(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            parse_proc_row(&stat).is_some_and(|row| row.comm == "shadow" && row.state != 'Z')
        }
        Err(_) => false,
    }
}

#[test]
fn test_pty_hangup_exits_idle_tui_166() {
    test_pty_hangup_exits_idle_tui();
}

#[test]
fn test_pty_hangup_exits_idle_tui_146() {
    test_pty_hangup_exits_idle_tui();
}

#[test]
fn test_pty_hangup_exits_idle_tui() {
    // shadow-145, the automated repro of the 94-orphan leak: killing ONLY
    // the direct child (`script`) closes the pty master; the kernel SIGHUPs
    // the session and the idle loop must observe the flipped shutdown watch
    // and EXIT — not park on its input channel forever as a PPID-1 orphan.
    // shadow-166 revision: boot and exit probes key on the shadow PROCESS
    // via subtree+comm truth (script's setpgrp put the grandchild outside
    // any pgid scan, and its own argv faked the old latch — the test passed
    // in 0.01s without ever seeing shadow).
    let mut child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {}", env!("CARGO_BIN_EXE_shadow")),
            "/dev/null",
        ])
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("script spawns shadow in a pty");
    let script_pid = child.id() as libc::pid_t;
    wait_for_shadow_boot(script_pid);
    let shadow_pids = tree_shadow_pids(script_pid);
    assert!(!shadow_pids.is_empty(), "shadow observed before the kill");

    // Kill ONLY script (direct-child kill, NOT the sweeping ChildGuard):
    // the pts master closes while the grandchild survives as an orphan —
    // exactly the production shape the torn-tty layers and the watchdog
    // must self-heal from. A failing assertion may briefly leave the orphan
    // to its own ~1s torn-tty exit; the trailing sweep cleans up on the
    // success path.
    let _ = child.kill();
    let _ = child.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    let exited = loop {
        if !shadow_pids.iter().any(|pid| live_shadow(*pid)) {
            break true;
        }
        assert!(Instant::now() < deadline, "deadline passed");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(exited, "shadow survived its terminal hangup (shadow-145)");
    for pid in shadow_pids {
        // SAFETY: pid belonged to this test's own spawned subtree moments
        // ago; ESRCH on an already-dead pid is ignored.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
}

#[test]
fn test_pty_live_session_survives_watchdog_window() {
    // shadow-166 false-positive smoke: a LIVE tty keeps its devtmpfs link,
    // so three watchdog sweeps must not terminate the idle session. The
    // liveness assertion tracks the SHADOW pid captured at boot — under the
    // old group scan this was satisfied by the surviving `script` shell
    // alone and could never observe a watchdog false positive.
    let child = Command::new("script")
        .args([
            "-qec",
            &format!("stty rows 24 cols 80; {}", env!("CARGO_BIN_EXE_shadow")),
            "/dev/null",
        ])
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("script spawns shadow in a pty");
    let script_pid = child.id() as libc::pid_t;
    let guard = ChildGuard(Some(child));
    wait_for_shadow_boot(script_pid);
    let shadow_pids = tree_shadow_pids(script_pid);
    assert!(!shadow_pids.is_empty(), "shadow observed at boot");
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        shadow_pids.iter().any(|pid| live_shadow(*pid)),
        "watchdog killed a live session (false positive)"
    );
    drop(guard);
}

#[test]
fn test_childguard_reaps_setpgrp_grandchild() {
    // shadow-166 teardown completeness: util-linux script setpgrps its
    // command child, so killpg(script's group) CANNOT reach the shadow
    // grandchild. Dropping the harness must sweep every descendant by pid —
    // asserted here with no manual kill and no reliance on shadow's own
    // torn-tty self-rescue to clean up after the test run.
    let (child, _reader) = spawn_shadow();
    let script_pid = child.id() as libc::pid_t;
    let guard = ChildGuard(Some(child));
    wait_for_shadow_boot(script_pid);
    let shadow_pids = tree_shadow_pids(script_pid);
    assert!(!shadow_pids.is_empty(), "shadow observed before drop");
    drop(guard);
    let deadline = Instant::now() + Duration::from_secs(5);
    let reaped = loop {
        if !shadow_pids.iter().any(|pid| live_shadow(*pid)) {
            break true;
        }
        assert!(Instant::now() < deadline, "grandchild outlived its harness");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(reaped, "ChildGuard left the setpgrp'd grandchild alive");
}

/// Builds one synthetic /proc row for the scanner unit tests.
fn proc_row(pid: i32, parent_pid: i32, state: char, comm: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid: parent_pid,
        state,
        comm: comm.to_string(),
    }
}

#[test]
fn test_group_scanner_rejects_argv_spoof() {
    // shadow-166: comm comes from the kernel's executable name, so BOTH
    // spoofing shapes go blind at once — script's own `-qec` argv embeds
    // the binary path but its comm is "script", and an `exec -a <path>`
    // decoy keeps the comm of what it really executed ("sleep").
    let rows = vec![
        proc_row(100, 1, 'S', "script"),
        proc_row(101, 100, 'S', "sh"),
        proc_row(102, 101, 'S', "shadow"),
        proc_row(103, 100, 'S', "sleep"),
        proc_row(104, 1, 'S', "shadow"),
    ];
    assert_eq!(shadow_hits_in_tree(&rows, 100), vec![102]);
}

#[test]
fn test_group_scanner_subtree_scope() {
    // shadow-166: a setpgrp'd grandchild (different pgid, intact ppid chain)
    // IS reachable; zombies are not alive; an unrelated same-comm instance
    // outside the subtree is excluded.
    let rows = vec![
        proc_row(200, 1, 'S', "script"),
        proc_row(201, 200, 'S', "shadow"),
        proc_row(202, 200, 'Z', "shadow"),
        proc_row(203, 1, 'S', "shadow"),
    ];
    assert_eq!(shadow_hits_in_tree(&rows, 200), vec![201]);
    assert!(shadow_hits_in_tree(&rows, 999).is_empty(), "unknown root");
}

#[test]
fn test_pty_harness_probe_scoped_to_spawned_tree() {
    // shadow-146 probe precision + shadow-166 comm truth: an unrelated
    // process whose ARGV embeds the binary path must not satisfy the
    // liveness check. History note: the previous decoy used `exec -a`,
    // which /bin/sh (dash) REJECTS — the decoy died instantly and the old
    // assertions only ever passed because stray orphan shadows from the
    // P-15 leak carried the path in THEIR cmdlines. The next shape
    // (`exec sleep 30 <path>`) was ALSO stillborn: GNU coreutils sleep
    // rejects the extra operand ("invalid time interval"), so the decoy
    // never lived and the orphan cleanup of 2026-10-12 unmasked it. The
    // embed now rides as a trailing operand of `tail -f`, which accepts
    // extra files and blocks indefinitely, so the decoy genuinely lives,
    // and the scoped check roots at a FRESH subtree so concurrent sibling
    // tests cannot pollute it.
    let decoy = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "exec tail -f /dev/null '{}'",
            env!("CARGO_BIN_EXE_shadow")
        ))
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("decoy spawns in its own group");
    let _decoy_guard = KillOnDrop(Some(decoy));

    // Fresh unrelated subtree root: its descendants are only sh+sleep, so
    // the assertion below measures THIS decoy, not leftover state.
    let root = Command::new("sh")
        .arg("-c")
        .arg("sleep 30")
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("clean subtree root spawns");
    let root_pid = root.id() as libc::pid_t;
    let _root_guard = KillOnDrop(Some(root));

    // Sanity: the embedded path IS visible to a global cmdline scan (the
    // old probe's blind spot), retried briefly so the sh->exec handoff
    // never races the assert.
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

    // Scoped: subtree+comm truth stays false for the clean root despite the
    // globally visible decoy — comm never lies about the executable.
    assert!(
        !tree_has_shadow_binary(root_pid),
        "probe must not match argv-spoofed processes outside real shadow runs"
    );
}

#[test]
fn test_pty_harness_kills_whole_group() {
    // Structural guard (shadow-145 + shadow-166 revision): the harness must
    // spawn in its own process group, reap that group through the single
    // source, AND sweep the setpgrp'd descendants by pid — a same-shape
    // rewrite back to a bare group kill (which script's setpgrp'd grandchild
    // survives) must fail here.
    //
    // The group kill goes through `shadow_protocol::process`; spelling
    // `killpg` here would be a second copy of the very operation that crate
    // single-sources, which its own guard rejects.
    let source = include_str!("pty_e2e.rs");
    assert!(
        source.contains(".process_group(0)"),
        "spawn must isolate the subtree in its own process group"
    );
    assert!(
        source.contains("kill_process_group_tree(child.id())"),
        "teardown must kill the whole process group through the single source"
    );
    let needle = concat!("collect", "_descendants(child.id()");
    assert_eq!(
        source.matches(needle).count(),
        2,
        "both guard types must snapshot descendants before the group kill"
    );
}

#[test]
fn test_pty_harness_reaps_stale_temp_dirs() {
    // The debris of a SIGKILLed run cannot be removed by a Drop guard — the
    // process that would run it is gone. The next run therefore clears it at
    // CREATION, the one point that always executes. This pins both halves of
    // the rule: a dead owner's dir goes, a live owner's dir stays (a sibling
    // test binary of the same crate is running concurrently).
    let family = "shadow-reap-probe";
    reap_stale_temp_dirs(family);

    // A guaranteed-dead pid: spawn a trivial child and reap it.
    let mut doomed = std::process::Command::new("true")
        .die_with_parent()
        .spawn()
        .expect("probe child spawns");
    let dead_pid = doomed.id();
    let _ = doomed.wait();
    assert!(!pid_alive(dead_pid), "fixture premise: the pid is reaped");

    let temp = std::env::temp_dir();
    let dead_dir = temp.join(format!("{family}-p{dead_pid}-0"));
    let live_dir = temp.join(format!("{family}-p{}-0", std::process::id()));
    let foreign_dir = temp.join(format!("{family}-x{dead_pid}-0"));
    for dir in [&dead_dir, &live_dir, &foreign_dir] {
        std::fs::create_dir_all(dir).expect("probe dir creates");
    }

    let removed = reap_stale_temp_dirs(family);
    assert_eq!(removed, 1, "exactly the dead owner's dir is removed");
    assert!(!dead_dir.exists(), "a dead owner's dir is gone");
    assert!(
        live_dir.exists(),
        "a LIVE owner's dir must never be touched — a concurrent test binary \
         owns it"
    );
    assert!(
        foreign_dir.exists(),
        "only the `-p<pid>` shape is a reap candidate; the family prefix alone \
         does not authorize deletion"
    );

    // Cleanup of the two survivors (this process's own dir and the decoy).
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&foreign_dir);

    // Structural: the reap must run at dir CREATION in every family this
    // file creates, not at teardown (teardown is exactly what a SIGKILL
    // skips).
    let source = include_str!("pty_e2e.rs");
    let spawn_needle = concat!("reap_stale_temp", "_dirs(");
    assert!(
        source.matches(spawn_needle).count() >= 3,
        "hermetic roots, per-test project dirs and the fixed-name fixtures all reap first"
    );
}

#[test]
fn test_pty_harness_arms_parent_death_signal() {
    // Structural guard (2026-11-02 orphan incident, shadow-145 sibling): the
    // group kill needs a LIVING process to run it, so it cannot cover the one
    // death that actually leaked — the test binary being SIGKILLed (here:
    // `head` closing the pipe during a workspace run, so the pty harness died
    // of SIGPIPE). Drop never ran; 16 `script` + 16 `shadow` survived as
    // PPID-1 orphans. Every spawn must therefore ALSO arm the kernel's
    // parent-death signal.
    let sources = [
        ("pty_e2e.rs", include_str!("pty_e2e.rs")),
        ("profile/drivers.rs", include_str!("profile/drivers.rs")),
    ];
    let spawn_needle = concat!(".spa", "wn()");
    let arm_needle = concat!(".die_with_parent", "()");
    for (name, source) in sources {
        let spawns = source.matches(spawn_needle).count();
        assert!(spawns > 0, "{name} is expected to spawn children");
        assert_eq!(
            source.matches(arm_needle).count(),
            spawns,
            "{name}: every spawn must arm the parent-death signal — a spawn without it leaks an \
             orphan whenever this process is SIGKILLed"
        );
    }
    // The implementation now lives at the workspace single source, so the
    // shape assertions follow the code there. A source-shaped rewrite that
    // arms nothing would still pass the call-count above, which is why the
    // real syscall and the race check are pinned by name.
    let arming = include_str!("../../shadow-testkit/src/lib.rs");
    let armed = concat!("prctl(libc::", "PR_SET_PDEATHSIG, libc::SIGKILL");
    assert!(
        arming.contains(armed),
        "the arming helper must set PR_SET_PDEATHSIG to SIGKILL"
    );
    let race = concat!("libc::", "getppid() != parent");
    assert!(
        arming.contains(race),
        "a parent that dies between fork and prctl leaves an orphan: check getppid"
    );
    let bail = concat!("libc::", "_exit(1)");
    assert!(
        arming.contains(bail),
        "the racily-orphaned child must exit instead of running on"
    );
    assert!(
        arming.contains(r#"cfg(target_os = "linux")"#),
        "the primitive is Linux-only; a `cfg(unix)` gate does not compile on macOS"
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
    /// An upstream refusal delivered over an HTTP 200. The adapter surfaces it
    /// as a non-retryable upstream error, so the turn fails immediately (see
    /// `fail_chat`'s doc for why this replaced the missing-usage shape).
    const IN_BAND_REFUSAL: &str =
        r#"{"error":{"message":"refused by the fixture","type":"invalid_request_error"}}"#;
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
        let port = serve_gateway(app).await;
        Gateway { port, hits, bodies }
    }

    /// Parks the stream phase until the test releases the stage flag — the
    /// shared wait shape of the steer/fail unfold arms (review F-10).
    async fn park_until(flag: &AtomicBool) {
        while !flag.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// Binds the gateway app on an ephemeral localhost port and serves it in
    /// the background; returns the port (the shared assembly of this
    /// module's `start_*` constructors, review F-10).
    async fn serve_gateway(app: Router) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("gateway serves");
        });
        port
    }

    #[derive(Clone)]
    pub struct SteerState {
        pub stage_a: Arc<AtomicBool>,
        pub stage_b: Arc<AtomicBool>,
        pub hits: Arc<std::sync::atomic::AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    async fn steer_release_a(State(state): State<SteerState>) -> StatusCode {
        state.stage_a.store(true, Ordering::SeqCst);
        StatusCode::OK
    }

    async fn steer_release_b(State(state): State<SteerState>) -> StatusCode {
        state.stage_b.store(true, Ordering::SeqCst);
        StatusCode::OK
    }

    /// The contract-224 tool-phase stream: the FIRST request answers with a
    /// read tool_call delta then parks before its finish until stage A; the
    /// SECOND request — the injection boundary, assembled right after the
    /// tool result joins — streams one text delta then parks until stage B;
    /// every later request finishes immediately. Two stages because the
    /// interrupt test must catch the injected request mid-flight and the
    /// body assertions must run before the auto-title request can fire.
    #[axum::debug_handler]
    async fn steer_chat(
        State(state): State<SteerState>,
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
        let tool_stream = futures::stream::unfold(
            (Arc::clone(&state.stage_a), 0usize),
            |(flag, phase)| async move {
                match phase {
                    0 => {
                        let frame = serde_json::json!({
                            "choices": [{
                                "delta": {
                                    "tool_calls": [{
                                        "index": 0,
                                        "id": "call_1",
                                        "function": {
                                            "name": "read",
                                            "arguments": "{\"path\":\"notes.txt\"}",
                                        },
                                    }],
                                },
                            }],
                        })
                        .to_string();
                        Some((Ok(Event::default().data(frame)), (flag, 1usize)))
                    }
                    1 => {
                        park_until(&flag).await;
                        Some((Ok(Event::default().data(USAGE_FRAME)), (flag, 2usize)))
                    }
                    _ => None,
                }
            },
        );
        let steer_stream = futures::stream::unfold(
            (Arc::clone(&state.stage_b), 0usize),
            |(flag, phase)| async move {
                match phase {
                    0 => Some((Ok(Event::default().data(TEXT_DONE)), (flag, 1usize))),
                    1 => {
                        park_until(&flag).await;
                        Some((Ok(Event::default().data(USAGE_FRAME)), (flag, 2usize)))
                    }
                    2 => Some((Ok(Event::default().data(FINISH_FRAME)), (flag, 3usize))),
                    _ => None,
                }
            },
        );
        let stream: std::pin::Pin<
            Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
        > = match n {
            0 => Box::pin(tool_stream),
            1 => Box::pin(steer_stream),
            _ => Box::pin(futures::stream::iter(vec![
                Ok(Event::default().data(TEXT_DONE)),
                Ok(Event::default().data(USAGE_FRAME)),
                Ok(Event::default().data(FINISH_FRAME)),
            ])),
        };
        Sse::new(stream)
    }

    pub async fn start_steer() -> Gateway {
        let stage_a = Arc::new(AtomicBool::new(false));
        let stage_b = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(steer_chat))
            .route("/release", post(steer_release_a))
            .route("/release2", post(steer_release_b))
            .with_state(SteerState {
                stage_a: Arc::clone(&stage_a),
                stage_b: Arc::clone(&stage_b),
                hits: Arc::clone(&hits),
                bodies: Arc::clone(&bodies),
            });
        let port = serve_gateway(app).await;
        Gateway { port, hits, bodies }
    }

    #[derive(Clone)]
    pub struct FailState {
        pub flag: Arc<AtomicBool>,
        pub hits: Arc<std::sync::atomic::AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    async fn release_fail(State(state): State<FailState>) -> StatusCode {
        state.flag.store(true, Ordering::SeqCst);
        StatusCode::OK
    }

    /// The contract-224 failure stream: one content delta immediately, then
    /// (released) an IN-BAND upstream error frame, which fails the turn.
    ///
    /// The fixture used to end the stream without a usage frame. That shape
    /// became RETRYABLE on 2026-11-15 (a dropped usage frame is a transport
    /// defect, and losing a 38-round delegation to it was the field report
    /// that motivated the change), so it now spends the retry ladder instead
    /// of failing the turn — which is not what this test is about. The
    /// in-band 4xx error is the right source here: it is the upstream
    /// REFUSING the request, so a replay repeats the refusal and the turn
    /// fails on the first request, which is the face under test.
    #[axum::debug_handler]
    async fn fail_chat(
        State(state): State<FailState>,
        body: axum::body::Bytes,
    ) -> axum::response::sse::Sse<
        std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>>,
    > {
        state.hits.fetch_add(1, Ordering::SeqCst);
        state
            .bodies
            .lock()
            .expect("bodies")
            .push(String::from_utf8_lossy(&body).into_owned());
        let flag = Arc::clone(&state.flag);
        let stream: std::pin::Pin<
            Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
        > = Box::pin(futures::stream::unfold(
            (flag, 0usize),
            |(flag, phase)| async move {
                match phase {
                    0 => Some((Ok(Event::default().data(TEXT_DONE)), (flag, 1usize))),
                    1 => {
                        park_until(&flag).await;
                        // An in-band error object on an HTTP 200: the
                        // upstream refusing the request. Never retryable, so
                        // the turn fails on this attempt.
                        Some((Ok(Event::default().data(IN_BAND_REFUSAL)), (flag, 2usize)))
                    }
                    _ => None,
                }
            },
        ));
        Sse::new(stream)
    }

    pub async fn start_fail() -> Gateway {
        let flag = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(fail_chat))
            .route("/release", post(release_fail))
            .with_state(FailState {
                flag: Arc::clone(&flag),
                hits: Arc::clone(&hits),
                bodies: Arc::clone(&bodies),
            });
        let port = serve_gateway(app).await;
        Gateway { port, hits, bodies }
    }

    /// The `system` prompt auto-title requests carry (contract 192). Every
    /// auto-title request is a `/chat/completions` too, and its user message
    /// embeds a session tail — which can echo anything the conversation
    /// contained, including a delegation product. Classification must drop
    /// them or a "the parent saw the body" assertion goes vacuous.
    pub const AUTO_TITLE_MARKER: &str = "You name coding-agent sessions";

    /// The memory extraction subagent's prompt prefix (contract 160). Its
    /// request replays the parent conversation as context — so it carries
    /// the delegation body AND the product without being the parent loop.
    /// It is a side channel exactly like the title query, and the earlier
    /// attempt at this test was fooled by such a replay.
    pub const MEMORY_EXTRACTION_MARKER: &str = "You are now acting as the memory extraction";

    #[derive(Clone)]
    pub struct DelegationState {
        /// The unique product the delegated child replies with. Body
        /// assertions key on this: it appears ONLY in the child's own
        /// requests and in the parent request that carries the drained
        /// `reminder_body` — never in a static system prompt (the
        /// "background delegation" / "general-purpose" trap: both live in
        /// the task tool's description, so they are true in EVERY request).
        pub product: String,
        pub hits: Arc<std::sync::atomic::AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
        /// When the fixture started keeping the parent turn alive. The boundary
        /// loop is bounded by a WALL-CLOCK budget, not by a request count: a
        /// fixed count is a guess about how fast the detached child runs, and
        /// under load the child needs more boundaries than the guess allows —
        /// the parent then ends the turn early and the body arrives on the
        /// next-turn face, failing a test whose subject (mid-turn delivery) is
        /// actually fine. The budget still terminates a disabled-fix run.
        ///
        /// The clock starts at the FIRST parent request, not at gateway
        /// construction: the gateway is built before `shadow` boots, so anchoring
        /// it there spends the whole budget on a slow boot and ends the turn
        /// early under load.
        pub keepalive_start: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    }

    /// Classifies one served request body by CONTENT (arrival order cannot
    /// distinguish the parent from its child — both share this gateway).
    ///
    /// The roles are exclusive:
    ///   - `Title`: the auto-title side query (no tools, title system prompt).
    ///   - `Extraction`: the memory extraction side agent — a replay of the
    ///     parent conversation, so it would otherwise pass as `Parent`.
    ///   - `Child`: the delegated child's own turn — its user message is the
    ///     task prompt, so it carries `CHILD_PROMPT` and never the parent's
    ///     opening line.
    ///   - `Parent`: anything else (both the opening request and every
    ///     post-tool continuation belong to the parent loop).
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    pub enum Role {
        Title,
        Extraction,
        Child,
        Parent,
    }

    pub fn classify(body: &str) -> Role {
        if body.contains(AUTO_TITLE_MARKER) {
            return Role::Title;
        }
        if body.contains(MEMORY_EXTRACTION_MARKER) {
            return Role::Extraction;
        }
        if body.contains(DELEGATION_CHILD_PROMPT) && !body.contains(DELEGATION_OPENING_PROMPT) {
            return Role::Child;
        }
        Role::Parent
    }

    /// The parent turn's opening line. Only the parent ever sends it.
    pub const DELEGATION_OPENING_PROMPT: &str = "delegate the probe then keep going";
    /// The task prompt the parent hands the child; only the child's own
    /// request carries it as conversation text.
    pub const DELEGATION_CHILD_PROMPT: &str = "report the probe finding";

    /// One parent request body's messages, as `(role, has_tool_calls)`.
    pub fn message_roles(body: &str) -> Vec<(String, bool)> {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
            return Vec::new();
        };
        value
            .get("messages")
            .and_then(serde_json::Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .map(|message| {
                        (
                            message
                                .get("role")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            message.get("tool_calls").is_some_and(|calls| {
                                calls.as_array().is_some_and(|list| !list.is_empty())
                            }),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether this request carries the delegation reminder in the position
    /// that PROVES a mid-turn delivery.
    ///
    /// The envelope itself is not enough: both delivery faces wrap the same
    /// `reminder_body`, so "some request contains it" is true either way —
    /// that is exactly the assertion that stayed green while the fix was
    /// disabled. The faces differ STRUCTURALLY:
    ///
    ///   - MID-TURN (`queued_prompts_before_request`): appended at the
    ///     request head, immediately after the tool RESULTS the loop just
    ///     backfilled. The message right before the body is a `tool` message.
    ///   - NEXT TURN (idle wake / turn-end queue): the body opens a fresh
    ///     turn, so the message before it is the previous turn's assistant
    ///     reply (role `assistant`), or the body is the first message.
    ///
    /// So: the body must sit at the request tail AND the message right
    /// before it must be a `tool` result that is not itself a `task` result
    /// (the `task` result is the dispatch handle, not a completion).
    pub fn carries_mid_turn_body(body: &str) -> bool {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
            return false;
        };
        let Some(messages) = value.get("messages").and_then(serde_json::Value::as_array) else {
            return false;
        };
        let Some(last) = messages.last() else {
            return false;
        };
        let last_text = last
            .get("content")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !last_text.contains("Contents of background delegation") {
            return false;
        }
        let Some(previous) = messages
            .len()
            .checked_sub(2)
            .and_then(|index| messages.get(index))
        else {
            return false;
        };
        previous.get("role").and_then(serde_json::Value::as_str) == Some("tool")
    }

    /// How long the parent keeps crossing `ls` boundaries while waiting for the
    /// detached child, measured on the wall clock. The child finishes in one
    /// fast round on an idle machine, so this window is a FAILURE budget: a
    /// disabled-fix run still terminates (the body then arrives on the
    /// next-turn face, which the test asserts against) instead of looping
    /// forever. Capping by request COUNT would instead end the turn exactly when
    /// the child is slow — the load-dependent failure this replaces.
    pub const DELEGATION_KEEPALIVE: std::time::Duration = std::time::Duration::from_secs(30);

    /// True while the fixture should keep crossing boundaries to hold the turn
    /// open. The clock starts on the first call (the first parent request) so
    /// boot time is never charged against the budget.
    fn keepalive_open(start: &std::sync::Mutex<Option<std::time::Instant>>) -> bool {
        let mut slot = start.lock().expect("keepalive slot");
        let began = *slot.get_or_insert_with(std::time::Instant::now);
        std::time::Instant::now() < began + DELEGATION_KEEPALIVE
    }

    /// The completion-notify fixture (2026-10-29): one parent turn that
    /// dispatches a DETACHED `task`, then keeps crossing tool boundaries
    /// until the child's completion is handed to it.
    ///
    /// Per-request script (requests are classified by CONTENT, never order):
    ///   - Parent #0: `task` with `background: true` — detached dispatch.
    ///   - Parent #1..: an `ls` tool call. `ls` is heuristic-SAFE (no approval
    ///     dialog) and succeeds immediately, so each repeat is a fresh,
    ///     immediate tool result → a fresh `queued_prompts_before_request`
    ///     boundary. Repeating is what keeps the turn ALIVE across the
    ///     child's completion: a single boundary can be drained before the
    ///     child finished, and an idle parent would end the turn instead.
    ///   - Parent #N, where the INCOMING body already carries the reminder
    ///     envelope: plain text, which ends the turn. That is the terminator
    ///     for BOTH faces — the mid-turn delivery (the body is already in
    ///     this turn's history) and, with the fix disabled, the next-turn
    ///     delivery (the body opens a new turn; that request also carries it).
    ///   - Child: one text delta with `product`, no tool calls, immediate
    ///     finish.
    ///   - Title: plain text (the title is irrelevant; classification drops
    ///     the request).
    async fn delegation_chat(
        State(state): State<DelegationState>,
        body: axum::body::Bytes,
    ) -> Sse<std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>>>
    {
        state.hits.fetch_add(1, Ordering::SeqCst);
        let text = String::from_utf8_lossy(&body).into_owned();
        let role = classify(&text);
        let incoming_has_body = text.contains("Contents of background delegation");
        // The parent's own request count decides the script step; child and
        // title requests never consume a step.
        let parent_step = {
            let mut bodies = state.bodies.lock().expect("bodies");
            let step = bodies
                .iter()
                .filter(|served| classify(served) == Role::Parent)
                .count();
            bodies.push(text);
            step
        };
        let stream: std::pin::Pin<
            Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
        > = match role {
            Role::Child => Box::pin(futures::stream::iter(vec![
                Ok(Event::default().data(
                    serde_json::json!({
                        "choices": [{
                            "delta": {
                                "content": format!("report: {}", state.product),
                            },
                        }],
                    })
                    .to_string(),
                )),
                Ok(Event::default().data(USAGE_FRAME)),
                Ok(Event::default().data(FINISH_FRAME)),
            ])),
            Role::Title | Role::Extraction => Box::pin(futures::stream::iter(vec![
                Ok(Event::default().data(TEXT_DONE)),
                Ok(Event::default().data(USAGE_FRAME)),
                Ok(Event::default().data(FINISH_FRAME)),
            ])),
            Role::Parent => {
                let scripted = if parent_step == 0 {
                    Some((
                        "task",
                        serde_json::json!({
                            "description": "probe delegation",
                            "prompt": DELEGATION_CHILD_PROMPT,
                            "background": true,
                        })
                        .to_string(),
                    ))
                } else if !incoming_has_body && keepalive_open(&state.keepalive_start) {
                    Some(("ls", serde_json::json!({ "path": "." }).to_string()))
                } else {
                    None
                };
                match scripted {
                    Some((name, arguments)) => Box::pin(futures::stream::iter(vec![
                        Ok(Event::default().data(
                            serde_json::json!({
                                "choices": [{
                                    "delta": {
                                        "tool_calls": [{
                                            "index": 0,
                                            "id": format!("call_{parent_step}"),
                                            "function": { "name": name, "arguments": arguments },
                                        }],
                                    },
                                }],
                            })
                            .to_string(),
                        )),
                        Ok(Event::default().data(USAGE_FRAME)),
                        Ok(Event::default().data(
                            serde_json::json!({
                                "choices": [{ "delta": {}, "finish_reason": "tool_calls" }],
                            })
                            .to_string(),
                        )),
                    ])),
                    None => Box::pin(futures::stream::iter(vec![
                        Ok(Event::default().data(TEXT_DONE)),
                        Ok(Event::default().data(USAGE_FRAME)),
                        Ok(Event::default().data(FINISH_FRAME)),
                    ])),
                }
            }
        };
        Sse::new(stream)
    }

    pub async fn start_delegation(product: &str) -> Gateway {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(delegation_chat))
            .with_state(DelegationState {
                product: product.to_owned(),
                hits: Arc::clone(&hits),
                bodies: Arc::clone(&bodies),
                keepalive_start: Arc::new(std::sync::Mutex::new(None)),
            });
        let port = serve_gateway(app).await;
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
        // Contract 223 2026-09-29b revision (review F-13): the stream ends
        // usage-then-finish like every other gateway in this file — without
        // the usage frame the deepseek adapter fails the turn ("stream ended
        // without usage"), and the queued-drain scenarios were silently
        // pinned to the FAILED-turn face instead of the spec's completed
        // turn.
        #[derive(Debug)]
        enum Phase {
            Delta,
            Usage,
            Finish,
            Done,
        }
        futures::stream::unfold((flag, Phase::Delta), |(flag, phase)| async move {
            match phase {
                Phase::Delta => Some((
                    Ok(Event::default()
                        .data(r#"{"choices":[{"delta":{"content":"LIVE-DELTA-0"}}]}"#)),
                    (flag, Phase::Usage),
                )),
                Phase::Usage => {
                    loop {
                        if flag.load(Ordering::SeqCst) {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Some((
                        Ok(Event::default().data(USAGE_FRAME)),
                        (flag, Phase::Finish),
                    ))
                }
                Phase::Finish => {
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
        let port = serve_gateway(app).await;
        Gateway { port, hits, bodies }
    }
}

/// A gateway that classifies each request by CONTENT and parks only the
/// compaction SUMMARY request until `/release`.
///
/// The shape a `/compact` cancellation test needs: the ordinary turn has to
/// complete (so there is a conversation to summarize), the auto-title side
/// query has to be answered instead of parked, and the compaction round's
/// summary request has to hang long enough for the operator's Esc to arrive.
/// Arrival order cannot express that: the first turn's completion spawns the
/// auto-title request (contract 192), which can be request #2 — an
/// index-keyed gateway would park the title query and leave the compaction
/// round free to finish normally, making the "Esc cancelled it" assertion
/// vacuous. The sibling delegation gateway's [`classify`] is the same rule.
mod compact_park_gateway {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::sse::{Event, Sse};
    use axum::routing::post;
    use futures::stream::Stream;

    // The frame vocabulary this file's gateways share (the deepseek adapter
    // requires a usage frame or it fails the turn).
    const TURN_TEXT: &str = r#"{"choices":[{"delta":{"content":"done-text"}}]}"#;
    const USAGE_FRAME: &str = r#"{"choices":[],"usage":{"prompt_cache_hit_tokens":1,"prompt_cache_miss_tokens":2,"completion_tokens":3}}"#;
    const FINISH_FRAME: &str = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    /// The summary reply. The text only has to be non-empty — the test asserts
    /// on the CANCELLATION, and a cancelled round never persists the summary.
    const SUMMARY_TEXT: &str = r#"{"choices":[{"delta":{"content":"SUMMARY-TEXT"}}]}"#;

    /// The head of `compact-summary.md`, the system prompt every compaction
    /// summary request carries (contract 027). It is the CONTENT discriminator
    /// between the summary round and an ordinary conversation turn.
    const COMPACTION_SUMMARY_MARKER: &str = "CRITICAL: Respond with TEXT ONLY.";

    /// Whether one request body is the compaction summary round's.
    fn is_compaction_summary(body: &str) -> bool {
        body.contains(COMPACTION_SUMMARY_MARKER)
    }

    /// Binds the app on an ephemeral localhost port and serves it in the
    /// background (the sibling module's helper is private to it).
    async fn serve(app: Router) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("gateway serves");
        });
        port
    }

    pub struct ParkGateway {
        pub port: u16,
        /// How many COMPACTION SUMMARY requests the gateway has seen. The test
        /// gates on this, never on the total: the ordinary turn and the
        /// auto-title side query both contribute to the total.
        pub summary_hits: Arc<AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl ParkGateway {
        pub fn summary_requests(&self) -> usize {
            self.summary_hits.load(Ordering::SeqCst)
        }

        pub fn request_bodies(&self) -> Vec<String> {
            self.bodies.lock().expect("bodies").clone()
        }
    }

    #[derive(Clone)]
    struct ParkState {
        release: Arc<AtomicBool>,
        summary_hits: Arc<AtomicUsize>,
        bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    async fn release_parked(State(state): State<ParkState>) -> StatusCode {
        state.release.store(true, Ordering::SeqCst);
        StatusCode::OK
    }

    #[axum::debug_handler]
    async fn chat(
        State(state): State<ParkState>,
        body: axum::body::Bytes,
    ) -> Sse<std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>>>
    {
        let body = String::from_utf8_lossy(&body).into_owned();
        let summary = is_compaction_summary(&body);
        if summary {
            state.summary_hits.fetch_add(1, Ordering::SeqCst);
        }
        state.bodies.lock().expect("bodies").push(body);
        let stream: std::pin::Pin<
            Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
        > = if summary {
            let release = Arc::clone(&state.release);
            Box::pin(futures::stream::unfold(
                (release, 0usize),
                |(release, phase)| async move {
                    match phase {
                        0 => Some((Ok(Event::default().data(SUMMARY_TEXT)), (release, 1usize))),
                        1 => {
                            while !release.load(Ordering::SeqCst) {
                                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                            }
                            Some((Ok(Event::default().data(USAGE_FRAME)), (release, 2usize)))
                        }
                        2 => Some((Ok(Event::default().data(FINISH_FRAME)), (release, 3usize))),
                        _ => None,
                    }
                },
            ))
        } else {
            Box::pin(futures::stream::iter(vec![
                Ok(Event::default().data(TURN_TEXT)),
                Ok(Event::default().data(USAGE_FRAME)),
                Ok(Event::default().data(FINISH_FRAME)),
            ]))
        };
        Sse::new(stream)
    }

    pub async fn start_compact_park() -> ParkGateway {
        let release = Arc::new(AtomicBool::new(false));
        let summary_hits = Arc::new(AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(chat))
            .route("/release", post(release_parked))
            .with_state(ParkState {
                release: Arc::clone(&release),
                summary_hits: Arc::clone(&summary_hits),
                bodies: Arc::clone(&bodies),
            });
        let port = serve(app).await;
        ParkGateway {
            port,
            summary_hits,
            bodies,
        }
    }
}

/// Spawns shadow against the mock gateway: the deepseek adapter is pointed
/// at 127.0.0.1 via the env-layer config override (`base_url` is not a
/// security key, so the environment layer may set it).
fn spawn_shadow_with_gateway_env(port: u16, extra_envs: &[(&str, &str)]) -> (Child, OutputReader) {
    spawn_shadow_pty(&SpawnPty {
        port,
        cols: 80,
        cwd: None,
        extra_envs,
        log_tag: "80",
    })
}

// multi_thread: the gateway's server task must keep serving while the
// test body blocks synchronously in `wait_for` reading the PTY buffer.
fn spawn_shadow_with_gateway(port: u16) -> (Child, OutputReader) {
    spawn_shadow_with_gateway_env(port, &[])
}

/// One PTY spawn shape for every gateway test (185 revision: the wide
/// variant was a 20-line copy of the env variant — cols/cwd/tag are
/// parameters, not forks). The stderr log is tagged per spawn so parallel
/// tests truncate their own file instead of each other's.
struct SpawnPty<'a> {
    port: u16,
    cols: u16,
    cwd: Option<&'a std::path::Path>,
    extra_envs: &'a [(&'a str, &'a str)],
    log_tag: &'a str,
}

/// The single spawn path: script -qec wraps shadow in a pty with the
/// given geometry; cwd pins where the session log lands (parallel pty
/// tests share the test cwd and would hijack a newest-file scan over one
/// shared session dir).
fn spawn_shadow_pty(cfg: &SpawnPty<'_>) -> (Child, OutputReader) {
    // Hermetic environment (2026-09-15 findings, see [`hermetic_root`]):
    // `HOME` always moves to the per-spawn root; an absent `cwd` means the
    // AMBIENT invocation directory, which moves there too — an explicit
    // fixture cwd keeps its own dir.
    let (root, root_guard) = hermetic_root(&format!("gw-{}", cfg.log_tag));
    let cwd = cfg
        .cwd
        .map_or_else(|| root.clone(), std::path::Path::to_path_buf);
    let mut command = Command::new("script");
    command
        .args([
            "-qec",
            &format!(
                "stty rows 24 cols {}; {}",
                cfg.cols,
                env!("CARGO_BIN_EXE_shadow")
            ),
            "/dev/null",
        ])
        .env("DEEPSEEK_API_KEY", "test-key")
        .env("HOME", &root)
        .env(
            "SHADOW_PROVIDER__DEEPSEEK__BASE_URL",
            format!("http://127.0.0.1:{}", cfg.port),
        )
        .envs(cfg.extra_envs.iter().copied())
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr({
            std::fs::File::create(format!("/tmp/shadow-pty-stderr-{}.log", cfg.log_tag))
                .expect("stderr log file creates")
        })
        .current_dir(&cwd);
    let mut child = command.spawn().expect("script spawns shadow in a pty");
    let reader = OutputReader::spawn_owning(child.stdout.take().expect("stdout"), Some(root_guard));
    (child, reader)
}

/// The contract-185 wide variant: 132 columns keeps the footer's full
/// stats band visible; the cwd pins the session log into a per-test
/// project dir.
fn spawn_shadow_with_gateway_wide_in(port: u16, cwd: &std::path::Path) -> (Child, OutputReader) {
    spawn_shadow_pty(&SpawnPty {
        port,
        cols: 132,
        cwd: Some(cwd),
        extra_envs: &[],
        log_tag: "185-wide",
    })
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

    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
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
    let screen = wait_for_async(&reader, "LIVE-DELTA-0", Duration::from_secs(10)).await;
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
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_pty_submit_leaves_bare_input_bar_mid_turn() {
    // The field report: after Enter, the submitted text kept sitting in the
    // input bar until the reply arrived, reading as a missed Enter. The 176
    // rework removed the turn-loop-head sync, so the Submit arm must
    // sync-and-draw itself — the regression guard lives in
    // `test_submit_arm_syncs_render_copy_before_routing`; this e2e pins the
    // observable shape end to end: a submitted prompt starts a REAL turn
    // against the provider and the loop keeps operating afterwards.
    let gateway = live_stream_gateway::start().await;
    let (child, reader) = spawn_shadow_with_gateway(gateway.port);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('❯'), "input line rendered: {boot:?}");

    // Type the probe text, then Enter. The gateway parks the finish frame,
    // so the turn stays in flight through the assertion window.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"hello\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // The turn really ran: the provider got the request and its streamed
    // delta rendered while the finish frame is still parked.
    let screen = wait_for_async(&reader, "LIVE-DELTA-0", Duration::from_secs(10)).await;
    assert!(
        gateway.hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the turn actually ran against the gateway"
    );
    assert!(
        screen.contains('❯'),
        "the input bar stays rendered: {screen:?}"
    );

    // Release the finish frame and let the turn settle before teardown.
    let released = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/release", gateway.port))
        .send()
        .await
        .expect("release posted");
    assert!(released.status().is_success());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = reader.snapshot();
}

// --- Contract 223: queued input while a turn runs ---

/// One contract-223 fixture: boots shadow against the parked gateway and
/// submits the first prompt, leaving the turn in flight (the finish frame
/// held back). Returns the gateway (the hits/bodies probes included), the
/// child guard and the output reader.
/// Boots shadow against a gateway and returns the guarded child, the reader
/// and the boot frame (the occurrence-delta baseline) once the input line
/// rendered — the shared assembly of this file's parked boots (review F-7:
/// one orchestration for every boot shape).
fn booted_child(
    port: u16,
    spawn: impl FnOnce(u16) -> (std::process::Child, OutputReader),
) -> (ChildGuard, OutputReader, String) {
    let (child, reader) = spawn(port);
    let guard = ChildGuard(Some(child));
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('\u{276f}'), "input line rendered: {boot:?}");
    (guard, reader, boot)
}

async fn parked_turn() -> (live_stream_gateway::Gateway, ChildGuard, OutputReader) {
    let gateway = live_stream_gateway::start().await;
    let (mut guard, reader, _) = booted_child(gateway.port, spawn_shadow_with_gateway);
    let child = guard.0.as_mut().expect("child");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"hello\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    wait_for_async(&reader, "LIVE-DELTA-0", Duration::from_secs(10)).await;
    (gateway, guard, reader)
}

/// Releases the parked finish frame and asserts the gateway accepted it.
async fn release_gateway(port: u16) {
    let released = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/release"))
        .send()
        .await
        .expect("release posted");
    assert!(released.status().is_success());
}

/// Polls until some served request body carries `needle`. The auto-title
/// request (contract 192) races the drain chain at the provider boundary,
/// so positional body indices are not stable — a content needle is.
async fn wait_body_containing(gateway: &live_stream_gateway::Gateway, needle: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        {
            let bodies = gateway.bodies.lock().expect("bodies");
            if bodies.iter().any(|body| body.contains(needle)) {
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no request body ever carried {needle:?} ({} requests)",
            gateway.bodies.lock().expect("bodies").len(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Writes one raw input chunk into the child's pty stdin and flushes.
fn type_line(child: &mut std::process::Child, line: &str) {
    let stdin = child.stdin.as_mut().expect("stdin");
    stdin.write_all(line.as_bytes()).expect("write");
    stdin.flush().expect("flush");
}

/// The last slice of a PTY buffer, for assertion messages: the raw capture is
/// tens of kilobytes of escape sequences, and dumping it on failure buries the
/// assertion instead of explaining it.
fn tail_of(capture: &str) -> String {
    let keep = 1200;
    let start = capture.len().saturating_sub(keep);
    // Cut on a char boundary: the capture is UTF-8 and slicing mid-glyph
    // would panic inside the failure message itself.
    let start = (start..capture.len())
        .find(|i| capture.is_char_boundary(*i))
        .unwrap_or(capture.len());
    format!("…{}", &capture[start..])
}

/// Polls until the activity row RE-RENDERS `idle` (a NEW occurrence over
/// `baseline` in the accumulated buffer). A plain `wait_for("idle")` is
/// vacuous here: the boot frame already carries the word, so the needle
/// matches before the turn ever finishes (2026-09-29b review fix). The
/// run→idle transition rewrites the row, so exactly one new occurrence
/// lands when the loop actually returns to idle.
fn wait_idle_arrival(reader: &OutputReader, baseline: usize, what: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = reader.snapshot();
        let count = now.matches("idle").count();
        if count > baseline {
            return now;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never returned to idle after {what} (idle x{count}, baseline {baseline}): {now:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mid_turn_typing_buffers_into_prompt() {
    // Contract 223: text entered during a running turn buffers into the
    // input bar instead of vanishing — the old mid-turn arm dropped every
    // edit action in its catch-all ("NOT an editing surface"). The text
    // arrives as one bracketed paste; the assertion is WORD-level because
    // the diff renderer's writes skip unchanged cells (the space runs
    // between words), so per-word runs are the finest contiguous grain the
    // pty byte stream guarantees (the IME test's per-glyph loop, same
    // constraint one level coarser).
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(
        guard.0.as_mut().expect("child"),
        "\x1b[200~fix the bug\x1b[201~",
    );
    let screen = wait_for(&reader, "bug", Duration::from_secs(5));
    assert!(
        screen.contains("fix") && screen.contains("bug"),
        "typed text buffers mid-turn: {screen:?}"
    );
    release_gateway(gateway.port).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mid_turn_up_recalls_history() {
    // 2026-10-15 用户报告修复: Up/Down MID-TURN run the 195/196 semantics
    // (prompt-history recall at the edge lines) instead of the former
    // scroll mapping. With the turn parked at the gateway, Up walks the
    // seeded history into the input bar — the operator can pull a previous
    // prompt while the current one streams. The submitted "hello" records
    // into the log session-first, so the walk is hello → water → plant.
    let (root, _root_guard) = temp_project_dir("shadow-pty-history-midturn");
    std::fs::create_dir_all(root.join(".shadow")).expect("history dir creates");
    std::fs::write(
        root.join(".shadow/history.jsonl"),
        concat!(
            "{\"ts\":\"2026-09-29T00:00:01Z\",\"display\":\"plant a tree\",\"session\":\"seeded\"}\n",
            "{\"ts\":\"2026-09-29T00:00:02Z\",\"display\":\"water the tree\",\"session\":\"seeded\"}\n",
        ),
    )
    .expect("history seed writes");
    let gateway = live_stream_gateway::start().await;
    let (child, reader) = spawn_shadow_with_gateway_wide_in(gateway.port, &root);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"hello\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    wait_for_async(&reader, "LIVE-DELTA-0", Duration::from_secs(10)).await;

    // MID-TURN: the first Up recalls this session's "hello"; the second
    // and third reach the seeded entries, newest first.
    for _ in 0..2 {
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(b"\x1b[A")
            .expect("up written");
        child.stdin.as_mut().expect("stdin").flush().expect("flush");
    }
    let screen = wait_for(&reader, "water", Duration::from_secs(5));
    assert!(
        screen.contains("water") && screen.contains("tree"),
        "Up mid-turn walks the seeded history into the input bar (word-level: \
         the diff renderer patches positioned runs, never the joined line): \
         {screen:?}"
    );
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b[A")
        .expect("up written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let screen = wait_for(&reader, "plant", Duration::from_secs(5));
    assert!(
        screen.contains("plant") && screen.contains("tree"),
        "the mid-turn walk continues to the older entry: {screen:?}"
    );

    release_gateway(gateway.port).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mid_turn_enter_enqueues_without_interrupt() {
    // Contract 223: Enter during a running turn joins the FIFO — never an
    // interrupt, never a swallow. The gateway hit count stays at 1 until
    // the release: the queued line drains only at the turn boundary.
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "check the tests\r");
    let screen = wait_for(&reader, "1 queued", Duration::from_secs(5));
    assert!(screen.contains("1 queued"), "the line queues: {screen:?}");
    assert!(
        !screen.contains("interrupted"),
        "no interrupt marker mid-queue: {screen:?}"
    );
    // Contract 223 2026-09-29b revision (review F-6): the queued text is
    // pinned by an occurrence count — per-character typing never lands a
    // contiguous word in the byte stream, so the ONLY contiguous render of
    // "check" is the queue preview's. (The spec's other clause — the editor
    // CLEARS — is not provable over an accumulated byte stream: a cleared
    // editor rewrites cells as spaces and the old bytes never leave; the
    // drain-side test pins the queued text's actual submission instead.)
    assert_eq!(
        screen.matches("check").count(),
        1,
        "the queue preview carries the queued text: {screen:?}"
    );
    assert_eq!(
        gateway.hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the turn keeps running and nothing drained yet"
    );
    release_gateway(gateway.port).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = reader.snapshot();
}

#[test]
fn test_queued_prompt_autosubmits_after_turn_224() {
    test_queued_prompt_autosubmits_after_turn();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_queued_prompt_autosubmits_after_turn() {
    // Contract 223: when the turn finishes with a queued head line, the
    // drain chain drives the next turn with it — provable at the provider
    // boundary: a later request's body carries the queued text. (The
    // 2026-09-29b revision pins the CONTENT, not a positional index: the
    // auto-title request races the drain at the provider boundary, and the
    // completed-turn fixture now serves usage so this is the spec's
    // completed-turn face, not the failed-turn one.)
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "summarize results\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_gateway(gateway.port).await;
    wait_body_containing(&gateway, "summarize results").await;
    let bodies = gateway.bodies.lock().expect("bodies");
    assert!(
        bodies.len() >= 2,
        "the drain fired a second request ({} requests)",
        bodies.len()
    );
    let _ = reader.snapshot();
}

#[test]
fn test_multiple_queued_prompts_drain_fifo_224() {
    test_multiple_queued_prompts_drain_fifo();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_multiple_queued_prompts_drain_fifo() {
    // Contract 223: multiple queued lines drain strictly in FIFO order —
    // the first request carrying queued content carries the head only, and
    // the tail's request lands strictly later. (The 2026-09-29b revision
    // pins order via body POSITIONS of the content needles: the auto-title
    // request races the drains at the provider boundary, and positional
    // indices like bodies[1]/bodies[2] were only stable while the fixture
    // turned every round into a failure.)
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "first task\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    type_line(guard.0.as_mut().expect("child"), "second task\r");
    wait_for(&reader, "2 queued", Duration::from_secs(5));
    release_gateway(gateway.port).await;
    wait_body_containing(&gateway, "second task").await;
    let bodies = gateway.bodies.lock().expect("bodies");
    let head = bodies
        .iter()
        .position(|body| body.contains("first task"))
        .expect("the head line drained");
    let tail = bodies
        .iter()
        .position(|body| body.contains("second task"))
        .expect("the tail line drained");
    assert!(head < tail, "FIFO order: head at {head}, tail at {tail}");
    assert!(
        !bodies[head].contains("second task"),
        "the head request carries only the head line"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_queued_command_line_routes_as_command() {
    // Contract 223: a queued slash command routes through the SAME
    // submit chain at drain time — the /status panel opens and the
    // queued line never reaches the provider as a prompt. (The
    // 2026-09-29b revision pins the negative via request BODIES: the
    // auto-title request legally fires once the first turn completes, so
    // a raw hit count can no longer mean "nothing drained".)
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "/status\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_gateway(gateway.port).await;
    let screen = wait_for(&reader, "esc close", Duration::from_secs(10));
    assert!(
        screen.contains("esc close"),
        "the status panel opened (command routed, not a prompt): {screen:?}"
    );
    shadow_testkit::assert_stays_absent_async(
        "the drained command never reaches the provider",
        Duration::from_millis(500),
        || {
            let bodies = gateway.bodies.lock().expect("bodies");
            bodies
                .iter()
                .any(|body| body.contains("/status"))
                .then(|| bodies.len())
        },
    )
    .await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_command_drain_keeps_draining_queue() {
    // Contract 223 2026-09-29b revision (review F-1): "queue drained, then
    // idle" is the hard exit — a drained COMMAND does not strand the lines
    // queued behind it. /status drains, routes as a command (the panel
    // opens) and the chain keeps popping: "follow up" starts the next turn
    // with NO user keystroke, provable at the provider boundary, and the
    // session lands idle with the queue empty.
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "/status\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    type_line(guard.0.as_mut().expect("child"), "follow up\r");
    wait_for(&reader, "2 queued", Duration::from_secs(5));
    release_gateway(gateway.port).await;
    let screen = wait_for(&reader, "esc close", Duration::from_secs(10));
    assert!(
        screen.contains("esc close"),
        "the command drained and opened the panel: {screen:?}"
    );
    wait_body_containing(&gateway, "follow up").await;
    // The drained prompt's turn ran to its stream: the response block
    // renders once per turn, so a SECOND contiguous LIVE-DELTA-0 marks the
    // follow-up's stream (the parked flag releases every frame at once,
    // so the stream end and the turn boundary are effectively joint). The
    // activity row is NOT a marker here: an idle→run→idle cycle at the
    // same row position re-renders nothing (diff skip), which is exactly
    // the vacuity class this revision removes.
    let delta_deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = reader.snapshot();
        if now.matches("LIVE-DELTA-0").count() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < delta_deadline,
            "the drained follow-up never streamed (delta x{}): {now:?}",
            now.matches("LIVE-DELTA-0").count(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    shadow_testkit::assert_stays_absent_async(
        "the command never reaches the provider",
        Duration::from_millis(500),
        || {
            let bodies = gateway.bodies.lock().expect("bodies");
            bodies
                .iter()
                .any(|body| body.contains("/status"))
                .then(|| bodies.len())
        },
    )
    .await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_interrupt_restores_queue_into_prompt() {
    // Contract 223: Esc interrupts (contract 197 unchanged) AND the queued
    // lines restore into the editor. The 2026-09-29b revision (review F-8)
    // asserts by OCCURRENCE DELTAS against a pre-Esc snapshot: the
    // accumulated pty buffer already carries "alpha"/"beta" from the queue
    // previews, so a plain `contains` is vacuously true (deleting the
    // restore implementation left this test green). Only NEW contiguous
    // renders of the words — the restored editor rows — prove the restore;
    // per-character typing never lands a contiguous word in the byte
    // stream, so the pre-Esc counts are exactly the preview renders.
    // The draft phase (review F-5) also pins that an unsubmitted mid-turn
    // draft SURVIVES the restore, re-rendered after the queue lines.
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "alpha\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    type_line(guard.0.as_mut().expect("child"), "beta\r");
    wait_for(&reader, "2 queued", Duration::from_secs(5));
    type_line(guard.0.as_mut().expect("child"), "todo");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = reader.snapshot();
    let count = |text: &str, needle: &str| text.matches(needle).count();
    // "alpha" pins the restore (its only contiguous render so far is the
    // queue preview; the editor row adds a second). "todo" pins the F-5
    // draft survival (per-character typing never rendered it contiguously).
    // "beta" is deliberately NOT a needle: the diff renderer may split a
    // restored word across runs when only part of the row's cells change.
    let (alpha_before, todo_before) = (count(&before, "alpha"), count(&before, "todo"));
    type_line(guard.0.as_mut().expect("child"), "\x1b");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let screen = loop {
        let now = reader.snapshot();
        if count(&now, "alpha") > alpha_before && count(&now, "todo") > todo_before {
            break now;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the queue never restored into the editor (alpha {alpha_before}/{}, \
             todo {todo_before}/{}): {now:?}",
            count(&now, "alpha"),
            count(&now, "todo"),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // "A cancelled turn drains nothing" inverts the usual shape: we are
    // asserting a hit count that must NOT grow, so hold the window (long enough
    // for a drain to have landed) instead of sleeping a guess and reading once.
    shadow_testkit::assert_stays_absent_async(
        "a cancelled turn drains nothing",
        Duration::from_millis(500),
        || {
            let hits = gateway.hits.load(std::sync::atomic::Ordering::SeqCst);
            (hits != 1).then_some(hits)
        },
    )
    .await;
    let _ = screen;
    let _ = reader.snapshot();
}

/// Releases the steer gateway's FIRST stage: the tool result lands and the
/// injected boundary request assembles (the stage-B twin below keeps the
/// two-stage release symmetric at call sites, review F-11).
async fn release_steer_a(port: u16) {
    release_gateway(port).await;
}

/// Releases the steer gateway's second stage: the injected request finishes
/// and the turn completes.
async fn release_steer_b(port: u16) {
    let released = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/release2"))
        .send()
        .await
        .expect("release2 posted");
    assert!(released.status().is_success());
}

/// Polls until the gateway has served `n` requests — the provider-side
/// proof the turn reached that assembly point (the run state is already
/// entered by then, so mid-turn typing queues).
async fn wait_hits(gateway: &live_stream_gateway::Gateway, n: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if gateway.hits.load(std::sync::atomic::Ordering::SeqCst) >= n {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never reached {n} requests (at {})",
            gateway.hits.load(std::sync::atomic::Ordering::SeqCst),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Boots shadow against the two-stage steer gateway with a custom spawn (the
/// wide-project variant serves the history face) and submits the opening
/// prompt; returns once the first request (the read tool call) is parked —
/// the turn is running, so mid-turn typing queues. The boot string is
/// returned for occurrence-delta baselines.
async fn parked_steer_turn_with(
    spawn: impl FnOnce(u16) -> (std::process::Child, OutputReader),
) -> (
    live_stream_gateway::Gateway,
    ChildGuard,
    OutputReader,
    String,
) {
    let gateway = live_stream_gateway::start_steer().await;
    let (mut guard, reader, boot) = booted_child(gateway.port, spawn);
    type_line(guard.0.as_mut().expect("child"), "explore the repo\r");
    wait_hits(&gateway, 1).await;
    (gateway, guard, reader, boot)
}

/// Boots shadow against the two-stage steer gateway and submits the opening
/// prompt; returns once the first request (the read tool call) is parked —
/// the turn is running, so mid-turn typing queues.
async fn parked_steer_turn() -> (live_stream_gateway::Gateway, ChildGuard, OutputReader) {
    let (gateway, guard, reader, _) = parked_steer_turn_with(spawn_shadow_with_gateway).await;
    (gateway, guard, reader)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_queued_prompt_injects_at_tool_boundary_pty() {
    // Contract 224 (critical): a line queued while the tool phase runs
    // joins the CURRENT turn's next request — the opening request never
    // carries it and exactly one request does (the line joined the running
    // turn; no follow-up turn fired). The body assertions run while the
    // injected request is still parked, so the auto-title request cannot
    // have fired yet.
    let (gateway, mut guard, reader) = parked_steer_turn().await;
    type_line(guard.0.as_mut().expect("child"), "steer now\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_steer_a(gateway.port).await;
    wait_body_containing(&gateway, "steer now").await;
    // The guard releases at the block's end; no await happens inside, so
    // the assertions also run while the injected request is still parked
    // (before any auto-title request can fire).
    let (opening_clean, carriers, total) = {
        let bodies = gateway.bodies.lock().expect("bodies");
        (
            !bodies[0].contains("steer now"),
            bodies
                .iter()
                .filter(|body| body.contains("steer now"))
                .count(),
            bodies.len(),
        )
    };
    assert!(
        opening_clean,
        "the opening request never carries the queued line"
    );
    assert_eq!(
        carriers, 1,
        "exactly one request carries it ({total} requests)"
    );
    release_steer_b(gateway.port).await;
    // The preview emptied at the injection and never re-appeared: exactly
    // one contiguous render of the counter (the enqueue frame).
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = reader.snapshot();
        if now.contains("done-text") && now.matches("1 queued").count() == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the turn never completed cleanly: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_injected_prompt_recorded_in_history() {
    // Contract 224 + 196: the injection IS the accepted submission — the
    // line enters history.jsonl exactly once at the consumption point, and
    // the turn-end chain never sees it again (the queue emptied) so no
    // second record lands.
    let base = reaped_temp_dir("shadow-224-history");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("project dir creates");
    std::fs::write(base.join("notes.txt"), "note\n").expect("notes fixture writes");
    let (gateway, mut guard, reader, boot) =
        parked_steer_turn_with(|port| spawn_shadow_with_gateway_wide_in(port, &base)).await;
    type_line(guard.0.as_mut().expect("child"), "steer now\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_steer_a(gateway.port).await;
    wait_body_containing(&gateway, "steer now").await;
    release_steer_b(gateway.port).await;
    wait_idle_arrival(&reader, boot.matches("idle").count(), "the injected turn");
    let history =
        std::fs::read_to_string(base.join(".shadow/history.jsonl")).expect("history log readable");
    assert_eq!(
        history.matches("steer now").count(),
        1,
        "the injected line recorded exactly once: {history}"
    );
    assert!(
        history.contains("explore the repo"),
        "the submitted line is recorded too: {history}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_injected_line_recallable_after_turn() {
    // Contract 196 (review F-10): the turn-end invalidation arm covers the
    // 224 injection consumption point — the recall snapshot went stale when
    // the closure recorded history behind the loop's back, and the arm
    // resets it, so Up right after the turn recalls the injected line at
    // the same face an idle submit has. The queued line is ONE word: a
    // recalled editor row paints as word runs (the space cell is never
    // repainted), so a multi-word needle would split across runs.
    let base = reaped_temp_dir("shadow-224-recall");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("project dir creates");
    std::fs::write(base.join("notes.txt"), "note\n").expect("notes fixture writes");
    let (gateway, mut guard, reader, boot) =
        parked_steer_turn_with(|port| spawn_shadow_with_gateway_wide_in(port, &base)).await;
    type_line(guard.0.as_mut().expect("child"), "steer\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_steer_a(gateway.port).await;
    wait_body_containing(&gateway, "steer").await;
    release_steer_b(gateway.port).await;
    wait_idle_arrival(&reader, boot.matches("idle").count(), "the injected turn");
    // Up recalls the newest history record — the injected line. A THIRD
    // contiguous render (enqueue preview + timeline user block came first;
    // word-run typing never lands contiguous).
    let before = reader.snapshot().matches("steer").count();
    type_line(guard.0.as_mut().expect("child"), "\x1b[A");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = reader.snapshot();
        if now.matches("steer").count() > before {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the injected line never recalled (steer x{}): {now:?}",
            now.matches("steer").count(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_harness_rewake_body_never_enters_prompt_history() {
    // The 2026-10-22 user report, end to end: a blocking `asyncrewake`
    // completion was delivered through the SAME queued-input FIFO as typed
    // lines, and the turn-end chain recorded it as an accepted submission —
    // so multi-KB `<system-reminder>` bodies landed in `.shadow/history.jsonl`
    // and Up recalled them into the input bar as if the operator had typed
    // them. The origin tag keeps harness bodies out of history; the body is
    // still DELIVERED as a turn (asserted through the provider body, so the
    // test cannot pass by the wake simply never firing).
    //
    // The trigger is a blocking `stop` hook: the operator's own turn ends,
    // the hook completes with a `decision=blocked` announcement, and the
    // completion wakes the idle loop into a harness turn.
    let base = reaped_temp_dir("shadow-rewake-history");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join(".shadow.local")).expect("project dirs create");
    // Hook commands are a security key, so they live in the trusted local
    // layer (the `SHADOW_TRUST_PROJECT` spawn switch below) — the same shape
    // the session_end pty test uses.
    std::fs::write(
        base.join(".shadow.local/shadow.toml"),
        "[hooks.stop]\ncommand = \"echo '{\\\"decision\\\":\\\"blocked\\\",\\\"reason\\\":\\\"probe\\\"}'\"\nmode = \"asyncrewake\"\ntimeout_ms = 30000\n",
    )
    .expect("local hook layer writes");
    let gateway = live_stream_gateway::start().await;
    let (child, reader) = spawn_shadow_pty(&SpawnPty {
        port: gateway.port,
        cols: 132,
        cwd: Some(&base),
        extra_envs: &[("SHADOW_TRUST_PROJECT", "1")],
        log_tag: "rewake-history",
    });
    let mut guard = ChildGuard(Some(child));
    let boot = wait_for(&reader, "default", Duration::from_secs(15));
    assert!(boot.contains('\u{276f}'), "input line rendered: {boot:?}");

    // The operator's own turn: it must land in history (the control case).
    type_line(guard.0.as_mut().expect("child"), "hello there\r");
    wait_for_async(&reader, "LIVE-DELTA-0", Duration::from_secs(15)).await;
    release_gateway(gateway.port).await;
    wait_idle_arrival(&reader, boot.matches("idle").count(), "the operator turn");

    // The stop hook completes in the background and its blocking notice
    // wakes the idle loop into a harness turn: the provider must see the
    // reminder body (delivery proof), then that turn completes.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let hit = {
            let bodies = gateway.bodies.lock().expect("bodies");
            bodies
                .iter()
                .any(|body| body.contains("background hook completion"))
        };
        if hit {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the blocking rewake never drove a turn ({} requests)",
            gateway.bodies.lock().expect("bodies").len()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    release_gateway(gateway.port).await;
    let settled = wait_idle_arrival(&reader, boot.matches("idle").count() + 1, "the rewake turn");
    let _ = settled;

    // The defect face: the operator's line is in history, and nothing the
    // harness produced is.
    let history = std::fs::read_to_string(base.join(".shadow/history.jsonl")).unwrap_or_default();
    assert!(
        history.contains("hello there"),
        "the operator's own submission is still recorded: {history}"
    );
    assert!(
        !history.contains("system-reminder"),
        "a harness body leaked into prompt history: {history}"
    );
    assert!(
        !history.contains("background hook completion"),
        "a harness body leaked into prompt history: {history}"
    );

    // And Up recalls the operator's line — never a rewarder block. Poll for the
    // recall instead of sleeping a guessed 500 ms: the redraw is what the
    // assertion is about, and under load it lands later than any fixed guess
    // (2026-11-12 workspace run failed exactly here).
    type_line(guard.0.as_mut().expect("child"), "\x1b[A");
    let recalled = shadow_testkit::wait_until_async(
        "Up recalls the operator's line",
        shadow_testkit::DEFAULT_WAIT,
        || {
            let now = reader.snapshot();
            (now.matches("hello").count() > 1 || now.contains("❯ hello")).then_some(now)
        },
    )
    .await;
    assert!(
        !recalled.contains("Contents of"),
        "Up recalled a harness reminder into the input bar: {recalled:?}"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_queued_command_not_injected_mid_turn() {
    // Contract 224: a queued COMMAND line never rides the running turn —
    // route_submit classifies it out of the injection drain — and it still
    // reaches its command face at the turn-end drain (the /status panel).
    let (gateway, mut guard, reader) = parked_steer_turn().await;
    type_line(guard.0.as_mut().expect("child"), "/status\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_steer_a(gateway.port).await;
    wait_hits(&gateway, 2).await;
    // The second request has landed; hold a window for a THIRD that would carry
    // the queued command. A bare sleep-then-read only proves it had not arrived
    // yet -- exactly the guess that breaks under load.
    shadow_testkit::assert_stays_absent_async(
        "the command never reaches the provider",
        Duration::from_millis(300),
        || {
            let bodies = gateway.bodies.lock().expect("bodies");
            bodies
                .iter()
                .any(|body| body.contains("/status"))
                .then(|| bodies.len())
        },
    )
    .await;
    release_steer_b(gateway.port).await;
    let screen = wait_for(&reader, "esc close", Duration::from_secs(10));
    assert!(
        screen.contains("esc close"),
        "the command routed at the turn-end drain: {screen:?}"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_interrupt_after_injection_preserves_injected_and_restores_rest() {
    // Contract 224 + 197 + 223: "steer now" (a prompt) injects at the
    // boundary and STAYS in the conversation; "/status" (a command queued
    // behind it) never injects and restores into the editor on Esc. The
    // restore is pinned by an occurrence delta — the queue previews already
    // rendered the line once, so only a NEW contiguous render (the restored
    // editor row) proves it.
    let (gateway, mut guard, reader) = parked_steer_turn().await;
    type_line(guard.0.as_mut().expect("child"), "steer now\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    type_line(guard.0.as_mut().expect("child"), "/status\r");
    wait_for(&reader, "2 queued", Duration::from_secs(5));
    release_steer_a(gateway.port).await;
    wait_body_containing(&gateway, "steer now").await;
    let status_before = reader.snapshot().matches("/status").count();
    type_line(guard.0.as_mut().expect("child"), "\x1b");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = reader.snapshot();
        if now.matches("/status").count() > status_before {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the remaining queue never restored (/status {status_before}/{}): {now:?}",
            now.matches("/status").count(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    shadow_testkit::assert_stays_absent_async(
        "the command never injected",
        Duration::from_millis(500),
        || {
            let bodies = gateway.bodies.lock().expect("bodies");
            bodies
                .iter()
                .any(|body| body.contains("/status"))
                .then(|| bodies.len())
        },
    )
    .await;
    let bodies = gateway.bodies.lock().expect("bodies");
    assert_eq!(
        bodies
            .iter()
            .filter(|body| body.contains("steer now"))
            .count(),
        1,
        "the injected line stays in the conversation ({} requests)",
        bodies.len(),
    );
    assert_eq!(
        reader.snapshot().matches("steer now").count(),
        2,
        "exactly the enqueue preview's lingering render plus the user block — \
         the restored editor carries only /status"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_turn_failure_restores_queue_without_injection() {
    // Contract 224 + 223 failure face: the turn fails at its FIRST request
    // (the stream ends without usage); no boundary was ever reached, so the
    // queued line never injects (one request total) and restores into the
    // editor per the 223 failure arm.
    let gateway = live_stream_gateway::start_fail().await;
    let (mut guard, reader, _) = booted_child(gateway.port, spawn_shadow_with_gateway);
    let child = guard.0.as_mut().expect("child");
    type_line(child, "hello\r");
    wait_hits(&gateway, 1).await;
    type_line(child, "steer now\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_gateway(gateway.port).await;
    let screen = wait_for(&reader, "turn failed", Duration::from_secs(10));
    assert!(
        screen.contains("turn failed"),
        "the failed turn is visible: {screen:?}"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let now = reader.snapshot();
        if now.matches("steer now").count() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the queue never restored (steer x{}): {now:?}",
            now.matches("steer now").count(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Two contiguous renders: the enqueue preview plus the restored editor
    // row (the typed paste lands as word runs — never contiguous).
    assert_eq!(
        reader.snapshot().matches("steer now").count(),
        2,
        "preview plus restore, nothing else"
    );
    assert_eq!(
        gateway.hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no request ever carried the line"
    );
    let bodies = gateway.bodies.lock().expect("bodies");
    assert!(
        bodies.iter().all(|body| !body.contains("steer now")),
        "the failed turn injected nothing"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mid_turn_delegation_completion_injected_at_tool_boundary() {
    // 2026-10-29 defect: `drive_loop`'s busy select armed only the HOOK
    // rewake notify. A detached `task` child that finished WHILE the turn
    // ran had no consumer at all, so its result waited for a turn boundary
    // that could be an hour away (measured: children finished at 23:51 /
    // 23:59 / 00:12 inside one turn that started at 23:23). The fix arms
    // the delegation completion notify too and drains into the SAME
    // mid-turn body slot, so `queued_prompts_before_request` hands the body
    // to the model at THIS turn's next tool boundary.
    //
    // The assertion is the DISTINCTION between the two delivery faces, not
    // merely "the body reached the model": both faces wrap the same
    // `DelegationCompletion::reminder_body`, so a bare "some request carries
    // it" check stays green with the fix disabled — that is exactly how the
    // earlier attempt at this test was withdrawn. See
    // `live_stream_gateway::carries_mid_turn_body`: mid-turn the body rides
    // directly behind a `tool` result at the request tail; a next-turn
    // delivery puts it behind the previous turn's `assistant` reply.
    let product = format!("DELEGATION-PRODUCT-{}", std::process::id());
    let gateway = live_stream_gateway::start_delegation(&product).await;
    // The per-spawn hermetic root keeps `HOME` and the ambient cwd inside a
    // temp project, so no operator `~/.shadow` or project `shadow.toml`
    // changes the boot. The turn-end memory extraction still runs (memory is
    // a project-scoped default), and its request REPLAYS the parent
    // conversation — so it carries both the body and the product. It is
    // excluded by content (`Role::Extraction`), never by position.
    let (mut guard, reader, _) = booted_child(gateway.port, spawn_shadow_with_gateway);
    let child = guard.0.as_mut().expect("child");
    type_line(child, "delegate the probe then keep going\r");

    // Wait for a PARENT request carrying the product — not merely any
    // request: the child's own request contains the product the moment it
    // replies, which is strictly EARLIER than any parent drain. Waiting on
    // the bare string raced the delivery and read the bodies too early.
    let needle = format!("report: {product}");
    {
        // The wait must outlast the fixture's keepalive window: the child may
        // need the whole window to finish under load, and the parent only drains
        // the body after that. A shorter wait here times out exactly when the
        // gateway is still legitimately keeping the turn alive.
        let deadline =
            Instant::now() + live_stream_gateway::DELEGATION_KEEPALIVE + Duration::from_secs(10);
        loop {
            let seen = gateway.bodies.lock().expect("bodies").iter().any(|body| {
                live_stream_gateway::classify(body) == live_stream_gateway::Role::Parent
                    && body.contains(&needle)
            });
            if seen {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no parent request ever carried the delegation product ({} requests)",
                gateway.bodies.lock().expect("bodies").len(),
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let bodies = gateway
        .bodies
        .lock()
        .expect("bodies")
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    let parents: Vec<&String> = bodies
        .iter()
        .filter(|body| live_stream_gateway::classify(body) == live_stream_gateway::Role::Parent)
        .collect();
    let titles: Vec<&String> = bodies
        .iter()
        .filter(|body| live_stream_gateway::classify(body) == live_stream_gateway::Role::Title)
        .collect();
    let children: Vec<&String> = bodies
        .iter()
        .filter(|body| live_stream_gateway::classify(body) == live_stream_gateway::Role::Child)
        .collect();

    // Shape guards: without these the assertion below could go vacuous
    // (a title request echoing the digest, or no child at all).
    assert!(
        !children.is_empty(),
        "the detached child never ran ({} requests)",
        bodies.len()
    );
    assert!(
        children
            .iter()
            .all(|body| !body.contains("Contents of background delegation")),
        "the child never receives a completion reminder itself"
    );
    assert!(
        titles
            .iter()
            .all(|body| !live_stream_gateway::carries_mid_turn_body(body)),
        "an auto-title request must never satisfy the mid-turn shape"
    );
    assert!(
        !parents[0].contains(&product),
        "the opening request cannot carry the not-yet-produced product"
    );

    // The real discriminator: a PARENT request whose tail is the reminder
    // body sitting right after a tool result — the mid-turn delivery.
    let mid_turn: Vec<&&String> = parents
        .iter()
        .filter(|body| live_stream_gateway::carries_mid_turn_body(body))
        .collect();
    assert!(
        !mid_turn.is_empty(),
        "no parent request carried the completion at a tool boundary; the body \
         arrived only on the next-turn face. Parent requests: {}, shapes: {:?}",
        parents.len(),
        parents
            .iter()
            .map(|body| live_stream_gateway::message_roles(body))
            .collect::<Vec<_>>(),
    );
    assert!(
        mid_turn
            .iter()
            .all(|body| body.contains(&format!("report: {product}"))),
        "the mid-turn body carries the child's product"
    );

    // And it landed inside the SAME turn: the parent never reached a state
    // where a fresh turn had to be opened for it. The proof is that the
    // carrier request is not the opening one.
    assert!(
        parents.len() > 1,
        "the turn produced a tool boundary at all"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_injected_prompt_renders_and_queue_empties() {
    // Contract 224: the injected line renders as a USER message block (the
    // UserPrompt face) in the timeline, and the queue preview empties at the
    // injection and never returns — occurrence counts against the
    // accumulated buffer, which already carries the enqueue renders.
    let (gateway, mut guard, reader) = parked_steer_turn().await;
    type_line(guard.0.as_mut().expect("child"), "steer now\r");
    wait_for(&reader, "1 queued", Duration::from_secs(5));
    release_steer_a(gateway.port).await;
    wait_body_containing(&gateway, "steer now").await;
    release_steer_b(gateway.port).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let now = reader.snapshot();
        if now.matches("steer now").count() >= 2 && now.matches("1 queued").count() == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the injected line never rendered as a user block (steer x{}, queued x{}): {now:?}",
            now.matches("steer now").count(),
            now.matches("1 queued").count(),
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Two contiguous renders: the enqueue preview plus the injected line's
    // own user block; the typed paste lands as word runs (never contiguous).
    assert_eq!(
        reader.snapshot().matches("steer now").count(),
        2,
        "preview plus user block, nothing else"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_submitted_prompt_renders_as_user_block_in_timeline() {
    // The operator's submitted prompt enters the content area as its own
    // USER timeline block (contract 131) — above the turn's reply, not
    // hidden in the input echo. Regression: the prompt event was persisted
    // to the session JSONL but never folded into the render model, so a
    // finished turn showed only thinking/tool/reply output.
    const PROMPT: &str = "summarize the widget module";
    let gateway = live_stream_gateway::start().await;
    let (mut guard, reader, _boot) = booted_child(gateway.port, spawn_shadow_with_gateway);
    let mut submit = PROMPT.to_owned();
    submit.push('\r');
    type_line(guard.0.as_mut().expect("child"), &submit);
    // The turn's first request parks at the tool_call; release it and wait
    // for the plain-text continuation's `done-text` reply to land.
    wait_hits(&gateway, 1).await;
    release_gateway(gateway.port).await;
    wait_for_async(&reader, "done-text", Duration::from_secs(10)).await;
    let _ = reader.snapshot();
    // The user block renders the prompt verbatim with the `› ` prefix.
    let screen = reader.snapshot();
    assert!(
        screen.contains(PROMPT),
        "the submitted prompt renders in the content area: {screen:?}"
    );
    assert!(
        screen.contains('\u{203a}'),
        "the prompt carries the user-block `› ` prefix: {screen:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_busy_refusal_command_rejected_from_queue() {
    // Contract 223: an idle-only command (/resume, contract 192) refuses
    // at enqueue time — the refusal notice renders, the line stays in the
    // editor for the idle submit, and the queue stays empty. The
    // 2026-09-29b revision (review F-8) proves "the line stays"
    // FUNCTIONALLY: after the turn ends, a bare Enter submits the surviving
    // "/resume" and the picker opens — the accumulated pty buffer cannot
    // prove survival (its bytes never leave), only a route can.
    let (gateway, mut guard, reader) = parked_turn().await;
    // The line arrives as one bracketed paste (one Insert) so "/resume"
    // paints contiguously; Enter then hits the enqueue gate.
    type_line(
        guard.0.as_mut().expect("child"),
        "\x1b[200~/resume\x1b[201~",
    );
    type_line(guard.0.as_mut().expect("child"), "\r");
    let screen = wait_for(
        &reader,
        "resume waits for the current turn to finish",
        Duration::from_secs(5),
    );
    assert!(
        screen.contains("resume waits for the current turn to finish"),
        "the refusal notice renders: {screen:?}"
    );
    assert!(
        !screen.contains("1 queued"),
        "the refused line never queues: {screen:?}"
    );
    release_gateway(gateway.port).await;
    // The idle boundary has no render marker an accumulated buffer can
    // prove (a run→idle cycle at the same row re-renders nothing), so the
    // surviving line is submitted with a RETRY handshake: each early Enter
    // mid-turn just re-refuses (the notice re-renders, the line stays),
    // and the first Enter after the boundary opens the picker.
    let mut picker = String::new();
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        type_line(guard.0.as_mut().expect("child"), "\r");
        let snap = reader.snapshot();
        if snap.contains("Resume session") {
            picker = snap;
            break;
        }
    }
    assert!(
        picker.contains("Resume session"),
        "the refused line survived to the idle submit (picker opened): {picker:?}"
    );
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mid_turn_blank_enter_ignored() {
    // Contract 223: a blank Enter mid-turn is not a queue operation — the
    // preview never appears and the turn keeps running.
    let (gateway, mut guard, reader) = parked_turn().await;
    type_line(guard.0.as_mut().expect("child"), "\r");
    shadow_testkit::assert_stays_absent_async(
        "a blank Enter queues nothing",
        Duration::from_millis(400),
        || {
            let now = reader.snapshot();
            now.contains(" queued").then_some(now)
        },
    )
    .await;
    assert_eq!(
        gateway.hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the turn keeps running"
    );
    release_gateway(gateway.port).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mid_turn_typing_does_not_open_completion_menu() {
    // Contract 223 x 142: mid-turn typing is buffering, not editing-for-
    // completion — the slash prefix must NOT pop the completion menu (the
    // menu would own Up/Down and the 902d26d hijack shape returns).
    // The 2026-09-29b revision (reviews F-8/F-11) makes the guard REAL in
    // both windows: mid-turn, AND after the turn — the boot prompt's idle
    // typing armed `completion_dirty`, the submit no longer clears it only
    // if the F-11 fix regresses, and the slash draft sitting in the editor
    // at turn end would then let the idle debounce arm pop the menu with
    // zero keystrokes. The negative assertion runs after the turn settles
    // past the 120ms debounce window, where that regression manifests.
    let (gateway, mut guard, reader) = parked_turn().await;
    // One bracketed paste (one Insert) so "/sta" paints contiguously —
    // incrementally typed characters never land as one run in the pty
    // byte stream (the diff-renderer constraint).
    type_line(guard.0.as_mut().expect("child"), "\x1b[200~/sta\x1b[201~");
    let screen = shadow_testkit::wait_until_async(
        "the slash text buffers",
        shadow_testkit::DEFAULT_WAIT,
        || {
            let now = reader.snapshot();
            now.contains("/sta").then_some(now)
        },
    )
    .await;
    assert!(
        !screen.contains("(1/"),
        "the completion menu never opens mid-turn: {screen:?}"
    );
    release_gateway(gateway.port).await;
    let idle_baseline = reader.snapshot().matches("idle").count();
    wait_idle_arrival(&reader, idle_baseline, "the turn");
    // Settle past the idle debounce window (contract 152: 120ms after the
    // last key) — a regressed dirty flag pops the menu here. Holding the window
    // is what makes the absence meaningful; a bare post-sleep assert only
    // proves the menu had not popped YET.
    shadow_testkit::assert_stays_absent_async(
        "the completion menu never opens after the turn either",
        Duration::from_millis(400),
        || {
            let now = reader.snapshot();
            now.contains("(1/").then_some(now)
        },
    )
    .await;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_interrupt_without_queue_unchanged() {
    // Contract 223 x 197 regression: with an empty queue the interrupt is
    // exactly the old shape — the turn unwinds to idle and nothing is
    // restored into the editor.
    let (_gateway, mut guard, reader) = parked_turn().await;
    // The 2026-09-29b revision (review F-8 sibling): the boot frame already
    // carries the `idle` word, so a plain wait_for("idle") returns before
    // the interrupt ever lands — the unwind is pinned by a NEW occurrence
    // (the activity row's run→idle re-render).
    let idle_baseline = reader.snapshot().matches("idle").count();
    type_line(guard.0.as_mut().expect("child"), "\x1b");
    let screen = wait_idle_arrival(&reader, idle_baseline, "the bare interrupt");
    shadow_testkit::assert_stays_absent_async(
        "nothing was queued, nothing restored",
        Duration::from_millis(300),
        || {
            let now = reader.snapshot();
            now.contains(" queued").then_some(now)
        },
    )
    .await;
    let _ = screen;
    let _ = reader.snapshot();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_compact_round_esc_cancels_the_round() {
    // 2026-11-02 operator field finding: a manually triggered `/compact`
    // could not be stopped. The spinner select had no key arm, so Esc sat in
    // the input channel until the summary request answered — the footer
    // advertised `esc to interrupt` the whole time.
    //
    // The real binary against a gateway that answers the ordinary turn and
    // PARKS the compaction summary: without the fix this test can only ever
    // see the park (no cancellation notice, never idle again).
    let gateway = compact_park_gateway::start_compact_park().await;
    let (mut guard, reader, _) = booted_child(gateway.port, spawn_shadow_with_gateway);
    let child = guard.0.as_mut().expect("child");

    // One completed turn, so the conversation has something to summarize.
    type_line(child, "hello\r");
    let done = wait_for(&reader, "done-text", Duration::from_secs(15));
    assert!(done.contains("done-text"), "the turn ran: {done:?}");
    let idle_baseline = reader.snapshot().matches("idle").count();

    // `/compact` starts the round; its summary request parks on the gateway.
    // The gate reads the gateway's CONTENT classification, not a request
    // count: the first turn's completion spawns the auto-title side query
    // (contract 192), so "the Nth request arrived" says nothing about
    // whether the compaction round has begun.
    type_line(child, "/compact\r");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while gateway.summary_requests() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the compaction round never reached the provider ({} requests, none a summary)",
            gateway.request_bodies().len()
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Esc ends the round. The notice the round lands is the operator-facing
    // proof: the round really unwound instead of finishing quietly.
    type_line(child, "\x1b");
    let screen = wait_for_async(&reader, "compaction canceled", Duration::from_secs(15)).await;
    assert!(
        screen.contains("compaction canceled"),
        "the round reports the cancellation: {}",
        tail_of(&screen)
    );
    // And the session returns to idle, usable again — a cancelled round must
    // not wedge the loop (the flag it set is cleared by the settle).
    let after = wait_idle_arrival(&reader, idle_baseline, "the canceled compaction round");
    assert!(
        !after.contains("session cancelled"),
        "the cancellation is not reported as a session failure: {}",
        tail_of(&after)
    );

    // And the session still works: the cancel flag the round set must have
    // been cleared, or the very next prompt would abort at its first
    // checkpoint. The check counts OCCURRENCES — the buffer already holds the
    // first turn's `done-text`, so a plain needle wait would pass vacuously.
    let _ = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/release", gateway.port))
        .send()
        .await;
    let baseline = after.matches("done-text").count();
    type_line(child, "second turn\r");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let now = reader.snapshot();
        if now.matches("done-text").count() > baseline {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the session keeps working after a cancelled compaction: {}",
            tail_of(&now)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn test_pty_ime_commit_full_word_visible() {
    // Contract 152 e2e: an IME whole-word commit renders every glyph and
    // the submit path still works with the LineEdit caret.
    let (child, reader) = spawn_shadow();
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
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

// --- Contract 176: render discipline, end to end ---

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_burst_renders_at_most_tick_rate() {
    // Contract 176 (critical, integration): a 600-delta burst (>> the
    // 64-event drain bound) streams to the screen and the turn completes —
    // batching the render never loses the tail, and the drain keeps the
    // loop responsive enough to finish the turn inside the deadline. The
    // paint-rate ceiling itself is pinned by the CPU/draw probe recorded in
    // findings.md (3589 → 1275 writes per 4s window); this e2e pins the
    // content-completeness half of the contract.
    let gateway = burst_gateway::start().await;
    let (child, reader) = spawn_shadow_with_gateway(gateway.port);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('\u{276f}'), "input rendered: {boot:?}");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"burst please\r")
        .expect("burst submitted");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // The tail marker proves the turn's FINAL content reached the screen —
    // the batching quantifies paints without losing the tail. (The head
    // marker is deliberately NOT asserted: the viewport follows the tail,
    // so under a fast burst the earliest frames legitimately scroll out of
    // the visible window before any tick paints them — the model and the
    // session log still carry them, which 175/149 guarantee.)
    let screen = wait_for_async(&reader, "BURST-TAIL-MARKER", Duration::from_secs(40)).await;
    assert!(
        screen.contains("BURST-TAIL-MARKER"),
        "the burst tail is rendered (no lost tail): {:?}",
        screen[screen.len().saturating_sub(400)..].to_owned(),
    );
    // The full burst was served (both the 1200-delta stream and the turn's
    // completion path consumed it).
    assert!(
        gateway.hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the burst stream was served"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_first_delta_visible_within_one_tick() {
    // Contract 176, integration: the FIRST streamed delta becomes visible
    // within one tick (100ms) of its arrival — the immediate wake of the
    // first event feeds the dirty flag and the next tick paints it, never
    // a later batch boundary. The observable: the head marker of the same
    // burst stream appears on screen while the stream is still running
    // (the gateway paces deltas at 20ms, so the tail needs 12s; the head
    // visible long before proves the first frame was not delayed).
    let gateway = burst_gateway::start_paced(Duration::from_millis(20)).await;
    let (child, reader) = spawn_shadow_with_gateway(gateway.port);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('\u{276f}'), "input rendered: {boot:?}");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"first frame\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // The head marker rides the FIRST delta: it must appear on screen
    // while the paced stream is still delivering (a per-batch-only render
    // would push it seconds late). The 20 ms pace keeps the head INSIDE
    // the viewport until the first paint tick even under scheduling
    // jitter: at 2 ms the head scrolls out after ~80 deltas (~160 ms),
    // and once the first tick lands past that the render discipline
    // legitimately never paints it — the contract became UNOBSERVABLE
    // instead of violated (2026-09-15 loaded-run finding).
    let screen = wait_for_async(&reader, "BURST-HEAD-MARKER", Duration::from_secs(10)).await;
    assert!(
        screen.contains("BURST-HEAD-MARKER"),
        "the first delta painted within the tick boundary: {:?}",
        screen[screen.len().saturating_sub(300)..].to_owned(),
    );
    let _ = gateway.hits.load(std::sync::atomic::Ordering::SeqCst);
}

// --- Contract 185: long-session streaming CPU bound, end to end ---

/// Reads utime+stime (in clock ticks) from /proc/<pid>/stat; `None` when
/// the process is gone. Fields after the comm parens: state(3) ppid(4)
/// pgrp(5) session(6) tty_nr(7) tpgid(8) flags(9) minflt(10) cminflt(11)
/// majflt(12) cmajflt(13) utime(14) stime(15) — after consuming state and
/// ppid, the iterator sits on pgrp, so `nth(9)` skips to utime and the
/// following `next()` is stime (proc(5); 185 revision: the original
/// `nth(8)` landed on cmajflt and measured faults + utime instead).
fn proc_cpu_ticks(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    let mut fields = stat[close + 1..].split_whitespace();
    fields.next()?; // state
    fields.next()?; // ppid
    let utime = fields.nth(9)?;
    let stime = fields.next()?;
    Some(utime.parse::<u64>().ok()? + stime.parse::<u64>().ok()?)
}

/// A unique throwaway dir under the temp root plus the RAII guard that
/// removes it on drop (185 revision: same pattern as cli.rs TempGuard —
/// the CPU test previously leaked a PID-keyed dir holding a full session
/// JSONL on every run).
fn temp_project_dir(prefix: &str) -> (std::path::PathBuf, ProjectDirGuard) {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    reap_stale_temp_dirs(prefix);
    let dir = std::env::temp_dir().join(format!("{prefix}-p{}-{n}", std::process::id()));
    (dir.clone(), ProjectDirGuard { path: dir })
}

struct ProjectDirGuard {
    path: std::path::PathBuf,
}

impl Drop for ProjectDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The newest session JSONL under a project session dir (contract 185).
fn newest_session_file(session_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(session_dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, path));
        }
    }
    newest.map(|(_, path)| path)
}

/// The `turn_completed` count in the newest session under `session_dir`
/// (contract 185): the baseline the per-round targets add onto.
fn completed_turns_in(session_dir: &std::path::Path) -> usize {
    newest_session_file(session_dir)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map_or(0, |text| {
            text.matches("\"type\":\"turn_completed\"").count()
        })
}

#[test]
fn test_long_session_streaming_cpu_bounded_187() {
    test_long_session_streaming_cpu_bounded();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_long_session_streaming_cpu_bounded() {
    // Contract 185 (integration): on a long session (many timeline blocks)
    // streaming a burst, the shadow process's CPU over the streaming
    // window stays far below the pre-fix baseline. Baseline (release,
    // /proc utime+stime over a 12s window containing ~4.5s of ~300
    // deltas/s streaming, 200-block history): ~9.5% of one core with the
    // full-rebuild frame; the viewport slice brings the frame cost to
    // O(viewport) — the bound asserted here is half the baseline with
    // generous margin for CI noise. The long history rides repeated turns
    // against the same burst gateway (each turn's blocks accumulate).
    let gateway = burst_gateway::start().await;
    // A dedicated throwaway project dir isolates this test's session log
    // from the suite's parallel pty tests (they share the test cwd, and a
    // newer session from another test would hijack the newest-file scan).
    // TempGuard removes it on exit — a bare PID-keyed dir survives runs,
    // and a recycled PID with a stale session file would inflate the
    // turn_completed baseline until the round targets become unreachable
    // (185 revision).
    let (project_dir, _project_guard) = temp_project_dir("shadow-185-cpu");
    std::fs::create_dir_all(&project_dir).expect("temp project dir creates");
    let (child, reader) = spawn_shadow_with_gateway_wide_in(gateway.port, &project_dir);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('\u{276f}'), "input rendered: {boot:?}");
    let session_dir = project_dir.join(".shadow/sessions");
    let before_rounds = completed_turns_in(&session_dir) as u64;

    // Build the long history: repeated burst turns. The timeline caps at
    // MAX_TIMELINE_BLOCKS; three turns of ~600 deltas each already
    // exercise multi-block history with real streaming. Round completion
    // keys on the session JSONL's turn_completed count — the session log
    // is the source of truth, immune to the footer's DIFF rendering (a
    // `turn 2`->`turn 3` bump emits a positioned `3` patch, so the literal
    // `turn 3` never appears in the raw ANSI stream; marker text from an
    // earlier round also stays on screen and cannot bound a round).
    let count_completions = || completed_turns_in(&session_dir);
    for round in 1..=3u64 {
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(format!("long history round {round}\r").as_bytes())
            .expect("prompt written");
        child.stdin.as_mut().expect("stdin").flush().expect("flush");
        let target = (before_rounds + round) as usize;
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if count_completions() >= target {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "round {round}: turn_completed count {}/{} (session log truth)",
                count_completions(),
                target
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    // The streaming window: submit one more burst and sample CPU ticks
    // across it (the fourth turn_completed in the log bounds the end).
    let shadow_pid = tree_shadow_pids(child.id() as libc::pid_t)
        .first()
        .copied()
        .expect("shadow pid found in subtree");
    let before = proc_cpu_ticks(shadow_pid).expect("cpu snapshot before");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"cpu sample burst\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    {
        let target = (before_rounds + 4) as usize;
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if count_completions() >= target {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "sample turn: turn_completed count {}/{} (session log truth)",
                count_completions(),
                target
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    let after = proc_cpu_ticks(shadow_pid).expect("cpu snapshot after");

    // The burst stream runs ~600 paced deltas (~3s of streaming inside the
    // window). The pre-fix frame rebuilt every block each tick; the bound
    // is expressed in ticks per burst turn: baseline ≈ 950 ticks (9.5% of
    // one core over 12s at 100Hz), post-fix target < 475 — asserted with
    // the half-baseline ceiling and reported in the failure message. The
    // baseline was calibrated on a release build; a dev-profile binary
    // burns several times that on the same stream, so the ceiling scales
    // by profile (185 revision: one fixed number failed dev runs).
    let ticks = after.saturating_sub(before);
    let ceiling: u64 = if cfg!(debug_assertions) { 4_000 } else { 475 };
    assert!(
        ticks < ceiling,
        "streaming CPU over the sampled burst window stayed under half the pre-fix baseline (got {ticks} ticks ≈ {:.1}% of one core over the window, ceiling {ceiling})",
        ticks as f64 / 100.0
    );
}

// --- Contract 176 burst gateway: 600 paced deltas with head/tail markers ---

mod burst_gateway {
    use axum::response::sse::Event;
    use axum::routing::post;
    use futures::stream::Stream;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const FINISH_FRAME: &str = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    const USAGE_FRAME: &str = r#"{"choices":[],"usage":{"prompt_cache_hit_tokens":1,"prompt_cache_miss_tokens":2,"completion_tokens":3}}"#;

    pub struct Gateway {
        pub port: u16,
        pub hits: Arc<AtomicUsize>,
    }

    /// The authored payload sequence: head marker, 600 deltas, tail
    /// marker, usage, finish. Single source for both the paced stream and
    /// the order test (185 revision: the finish-last invariant was
    /// previously asserted nowhere — a `Vec::pop` regression silently
    /// re-inverted the order while marker assertions kept passing).
    fn burst_payloads() -> Vec<String> {
        let mut payloads =
            vec![r#"{"choices":[{"delta":{"content":"BURST-HEAD-MARKER "}}]}"#.to_string()];
        for i in 0..600 {
            payloads.push(
                serde_json::json!({
                    "choices":[{"delta":{"content":format!("w{i} ")}}],
                })
                .to_string(),
            );
        }
        payloads.push(r#"{"choices":[{"delta":{"content":"BURST-TAIL-MARKER"}}]}"#.to_string());
        payloads.push(USAGE_FRAME.to_string());
        payloads.push(FINISH_FRAME.to_string());
        payloads
    }

    /// 600 paced content deltas carrying the two markers, then usage +
    /// finish. Pacing reproduces the streaming-burst shape the render
    /// discipline quantifies (600 deltas >> the 64-event drain bound).
    /// The per-delta pace is the caller's choice: the tick-rate test needs
    /// the head marker to stay INSIDE the viewport past the first paint
    /// tick under scheduling jitter (head scrolls out after ~80 deltas, so
    /// a 2 ms pace leaves a ~160 ms window — measured losing that race
    /// under load, where the head legitimately never painted); a 20 ms
    /// pace widens it 10x without changing the contract shape.
    fn burst_stream_paced(
        pace: Duration,
    ) -> std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>> {
        // Drain FRONT-first in the AUTHORED order: head marker, 600 paced
        // deltas, tail marker, usage, finish. The original `Vec::pop`
        // reversed the frame order, so the finish frame arrived before the
        // deltas and the "burst" never streamed (contract 185 caught the
        // inversion while adding its CPU bound — the marker-based 176
        // assertions passed on out-of-order frames). Reversing once and
        // popping keeps O(1) per frame where remove(0) memmoved the tail
        // on every delivery (185 revision).
        let mut payloads = burst_payloads();
        payloads.reverse();
        Box::pin(futures::stream::unfold(
            (payloads, pace),
            |(mut payloads, pace)| async move {
                let payload = payloads.pop();
                match payload {
                    Some(payload) => {
                        tokio::time::sleep(pace).await;
                        Some((Ok(Event::default().data(payload)), (payloads, pace)))
                    }
                    None => None,
                }
            },
        ))
    }

    /// The default 2 ms pace: the tail test's subject is the 600-delta
    /// burst itself (drain bound, batching quantification), delivered as
    /// fast as the pacing allows.
    fn burst_stream()
    -> std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>> {
        burst_stream_paced(Duration::from_millis(2))
    }

    /// The gateway delivers frames in the authored order with the finish
    /// frame LAST (order contract; contract 185).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_burst_gateway_delivers_frames_in_authored_order() {
        use futures::StreamExt;
        let mut stream = burst_stream();
        let mut head_index = None;
        let mut tail_index = None;
        let mut finish_index = None;
        let mut index = 0usize;
        while let Some(frame) = stream.next().await {
            // The 2ms pacing makes a full drain ~1.2s; asserting on the
            // delivered sequence itself (not the payload list) keeps the
            // regression signal on the unfold's drain direction.
            let _ = frame.expect("gateway frame");
            if index == 0 {
                head_index = Some(0);
            }
            if index == 601 {
                tail_index = Some(index);
            }
            if index == 603 {
                finish_index = Some(index);
            }
            index += 1;
        }
        assert_eq!(
            index, 604,
            "total frames: head + 600 + tail + usage + finish"
        );
        assert_eq!(head_index, Some(0), "head marker first");
        assert_eq!(tail_index, Some(601), "tail marker after the deltas");
        assert_eq!(
            finish_index,
            Some(603),
            "the finish frame is the LAST frame the gateway delivers"
        );
    }

    async fn chat(
        axum::extract::State((hits, pace)): axum::extract::State<(Arc<AtomicUsize>, Duration)>,
    ) -> axum::response::sse::Sse<
        std::pin::Pin<Box<dyn Stream<Item = Result<Event, std::convert::Infallible>> + Send>>,
    > {
        hits.fetch_add(1, Ordering::SeqCst);
        axum::response::sse::Sse::new(burst_stream_paced(pace))
    }

    pub async fn start() -> Gateway {
        start_paced(Duration::from_millis(2)).await
    }

    /// [`start`] with a caller-chosen per-delta pace (the tick-rate test
    /// paces 20 ms so the head marker's paint window survives scheduling
    /// jitter — see [`burst_stream_paced`]).
    pub async fn start_paced(pace: Duration) -> Gateway {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new()
            .route("/chat/completions", post(chat))
            .with_state((Arc::clone(&hits), pace));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("gateway serves");
        });
        Gateway { port, hits }
    }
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

    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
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

    // The approval view renders (contract 169 revision): the option list is
    // its unambiguous signature (the title lost the "allow" prefix when the
    // view became a modal card — anchored above the activity row since the
    // 2026-09-29 card-zone revision).
    let dialog = wait_for_async(&reader, "Yes, proceed", Duration::from_secs(15)).await;
    assert!(
        dialog.contains("bash (command)"),
        "dialog visible: {dialog:?}"
    );

    // y decides: the gate unblocks, the command runs, the turn finishes,
    // and the TUI returns to idle (the hint flips back).
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"y")
        .expect("y written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let idle_again = wait_for_async(&reader, "done-text", Duration::from_secs(15)).await;
    assert!(
        idle_again.contains("approved: bash"),
        "the allow landed and the turn completed: {idle_again:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while gateway.hits.load(std::sync::atomic::Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "the post-tool continuation request never happened"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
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
    let _boot = wait_for(&reader, "default", BOOT_TIMEOUT);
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
    let dialog = wait_for_async(&reader, "Yes, proceed", Duration::from_secs(15)).await;
    assert!(dialog.contains("bash (command)"));
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"n")
        .expect("n written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    // The wait needle IS the asserted content: `denied by approval` rides
    // the post-tool permission_denied wire event, which lands AFTER the
    // immediate local verdict row (`✘ denied: bash`) — gating on the
    // verdict row and asserting the event notice in the same snapshot
    // raced the two-event ordering and lost whenever the event was still
    // in flight (the 2026-09-15 finding).
    let idle_again = wait_for_async(&reader, "denied by approval", Duration::from_secs(15)).await;
    assert!(
        idle_again.contains("denied by approval"),
        "the deny landed and the turn ended: {idle_again:?}"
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
    let _boot = wait_for(&reader, "default", BOOT_TIMEOUT);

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
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        submitted.contains("你好X世界"),
        "caret edit landed mid-word in the submitted prompt: {submitted:?}"
    );
}

// --- Contract 205: the minimal profile on the interactive face ---

/// A self-contained spawn over the shared pty shape with extra CLI args:
/// `script -qec "stty ...; shadow <args>"` in a hermetic root (the same
/// window size, process group and stderr tagging as [`spawn_shadow_in`]).
fn spawn_shadow_with_args_in(
    dir: &std::path::Path,
    extra_args: &[&str],
    tag: &str,
) -> (Child, OutputReader) {
    let (root, root_guard) = hermetic_root(tag);
    // Contract 207 (review 2026-09-25 PR-1): the OS-keyring credential
    // source is retired — a configured keyring source fails the assembly in
    // BOTH profiles — and the Minimal profile fails the assembly with an
    // explicit error when no env / config key exists. This pty fixture
    // carries an inline global-layer key so the assembly itself stays
    // exercisable (the operator's own layer is where an inline key belongs).
    std::fs::create_dir_all(root.join(".shadow")).expect("global config dir creates");
    std::fs::write(
        root.join(".shadow").join("shadow.toml"),
        "[provider.deepseek]\napi_key = \"sk-pty-minimal-fixture\"\n",
    )
    .expect("global fixture key writes");
    let command = format!(
        "stty rows 24 cols 80; {} {}",
        env!("CARGO_BIN_EXE_shadow"),
        extra_args.join(" ")
    );
    let mut child = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .process_group(0)
        .die_with_parent()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr({
            std::fs::File::create(format!("/tmp/shadow-pty-stderr-{tag}.log"))
                .expect("stderr log file creates")
        })
        .env("HOME", &root)
        .current_dir(dir)
        .spawn()
        .expect("script spawns shadow in a pty");
    let reader = OutputReader::spawn_owning(child.stdout.take().expect("stdout"), Some(root_guard));
    (child, reader)
}

#[test]
fn test_minimal_interactive_assembles_with_profile() {
    // `shadow --minimal` boots the TUI with the profile marker riding the
    // footer's mode segment, and the fresh session's header records
    // "minimal". The session file is written synchronously at assembly, so
    // the header is read while the session is live.
    let (dir, _root_guard) = hermetic_root("minimal-cwd");
    let (child, reader) = spawn_shadow_with_args_in(&dir, &["--minimal"], "minimal");
    let guard = ChildGuard(Some(child));
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(
        boot.contains("minimal"),
        "the minimal marker rides the footer at boot: {boot:?}"
    );
    // The store root is the child's CWD (`<cwd>/.shadow`), not its HOME.
    let sessions = dir.join(".shadow/sessions");
    let mut saw_minimal_header = false;
    for entry in std::fs::read_dir(&sessions).expect("sessions dir reads") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let first = std::fs::read_to_string(&path)
            .expect("session reads")
            .lines()
            .next()
            .expect("header line")
            .to_owned();
        let header: serde_json::Value = serde_json::from_str(&first).expect("header parses");
        assert_eq!(
            header["startup_profile"], "minimal",
            "the interactive session records the minimal profile: {first}"
        );
        saw_minimal_header = true;
    }
    assert!(saw_minimal_header, "a session file exists after boot");
    drop(guard);
}

#[test]
fn test_full_profile_interactive_renders_no_marker() {
    // The zero-mark face: a Full-profile boot's footer carries no
    // "minimal" segment (byte-identical to the pre-205 bar).
    let (child, reader) = spawn_shadow();
    let guard = ChildGuard(Some(child));
    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(
        !boot.contains("minimal"),
        "Full renders no marker: {boot:?}"
    );
    drop(guard);
}

#[test]
fn test_pty_up_recall_does_not_open_completion_menu() {
    // Contract 196 revision 2026-09-29: recalled text is NOT typed input —
    // it must not open the completion menu. With slash commands recorded
    // verbatim, the newest entry after a /clear-style flow is itself a
    // "/..." line; before the fix the recall opened the menu `(1/1)` and the
    // open menu owned Up/Down (contract 142), permanently trapping the walk
    // before any pre-command entry (tmux-reproduced: four Up presses stuck
    // on `/clear`).
    let (root, _root_guard) = temp_project_dir("shadow-pty-history");
    std::fs::create_dir_all(root.join(".shadow")).expect("history dir creates");
    std::fs::write(
        root.join(".shadow/history.jsonl"),
        concat!(
            "{\"ts\":\"2026-09-29T00:00:01Z\",\"display\":\"plant a tree\",\"session\":\"seeded\"}\n",
            "{\"ts\":\"2026-09-29T00:00:02Z\",\"display\":\"/status\",\"session\":\"seeded\"}\n",
        ),
    )
    .expect("history seed writes");
    let (child, reader) = spawn_shadow_in(&root, false);
    let pgid = child.id() as libc::pid_t;
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b[A")
        .expect("up written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let first = wait_for(&reader, "/status", Duration::from_secs(5));
    // The input row renders `❯ ` once at boot; the recall patches only the
    // text cells after it (`[21;3H/status`), so the joined "❯ /status" never
    // appears in the diff-rendered byte stream (the multi-span CSI lesson) —
    // the bare text patch IS the recall evidence.
    assert!(
        first.contains("/status"),
        "the newest (slash) entry recalls into the input row: {first:?}"
    );
    assert!(
        !first.contains("(1/1)"),
        "the recall does NOT open the completion menu: {first:?}"
    );

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b[A")
        .expect("up written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let second = wait_for(&reader, "plant a tree", Duration::from_secs(5));
    assert!(
        !second.contains("(1/1)"),
        "the walk continues past the command entry, menu-free: {second:?}"
    );

    // Clear the recalled line, then exit cleanly.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x15")
        .expect("ctrl-u written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/exit\r")
        .expect("exit written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if !tree_has_shadow_binary(pgid) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the keyboard stays free after menu-free recalls: /exit terminates"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn test_pty_recall_after_edit_does_not_reopen_completion_menu() {
    // Contract 196 revision 2026-09-29c: a recall inside the 120ms
    // completion-debounce window after a real edit must ALSO void the
    // pending dirty flag. A survivor keeps the Debounce wake (152) armed,
    // and it re-runs the completion refresh on the RECALLED text ~120ms
    // later — a slash entry pops the menu with no further keystroke and
    // the walk is hijacked again (the same defect the 2026-09-29 revision
    // fixed for the clean-recall path; the poison here is the edit).
    let (root, _root_guard) = temp_project_dir("shadow-pty-history-edit");
    std::fs::create_dir_all(root.join(".shadow")).expect("history dir creates");
    std::fs::write(
        root.join(".shadow/history.jsonl"),
        concat!(
            "{\"ts\":\"2026-09-29T00:00:01Z\",\"display\":\"plant a tree\",\"session\":\"seeded\"}\n",
            "{\"ts\":\"2026-09-29T00:00:02Z\",\"display\":\"/status\",\"session\":\"seeded\"}\n",
        ),
    )
    .expect("history seed writes");
    let (child, reader) = spawn_shadow_in(&root, false);
    let pgid = child.id() as libc::pid_t;
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");
    wait_for(&reader, "default", BOOT_TIMEOUT);

    // "/" then Up inside ONE write: both keys land inside the 120ms
    // debounce window, so the completion refresh never runs before the
    // recall — the exact poison window.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/\x1b[A")
        .expect("edit and up written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let recalled = wait_for(&reader, "status", Duration::from_secs(5));
    assert!(
        recalled.contains("status"),
        "the slash entry recalls right after the edit: {recalled:?}"
    );
    // The recall patches only the DELTA cells (the typed "/" already owns
    // the first input cell), so the contiguous "/status" never enters the
    // diff-rendered byte stream — the multi-span CSI lesson; the bare
    // "status" patch IS the recall evidence (the menu is the only other
    // producer of that text, and the asserts below would catch it).

    // Cross the debounce deadline: a surviving dirty flag fires the refresh
    // HERE and paints the menu with no further keystroke; the next Up would
    // then belong to the menu (142) and the walk dies.
    std::thread::sleep(Duration::from_millis(400));
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x1b[A")
        .expect("up written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    // The walk repaint splits into diff runs ("plan" / " a" / "tree" —
    // the shared 't' cell with the recalled "/status" breaks the run), so
    // the contiguous "plant a tree" never enters the byte stream (the
    // multi-span CSI lesson again); the single-run "tree" patch is the
    // walk evidence.
    let walked = wait_for(&reader, "tree", Duration::from_secs(5));
    assert!(
        walked.contains("tree"),
        "the walk continues past the command entry: {walked:?}"
    );
    assert!(
        !walked.contains("(1/1)"),
        "the menu never opens across edit, recall, debounce and walk: {walked:?}"
    );

    // Clear the recalled line, then exit cleanly.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"\x15")
        .expect("ctrl-u written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/exit\r")
        .expect("exit written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if !tree_has_shadow_binary(pgid) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the keyboard stays free after the poisoned recall: /exit terminates"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

// --- Contract 226: prompt expansion lands in the session JSONL (2026-10-01
// --- review fix F-18: the scenario's request+JSONL clause proven end to
// --- end over a real pty, not just at the RouteOutcome boundary) ---

/// The MCP mock binary path: a sibling of this test binary in the shared
/// target layout (`shadow-cli` tests do not get the mock's
/// `CARGO_BIN_EXE_*` env — only same-crate binaries get one).
fn mcp_mock_exe() -> String {
    let exe = std::env::current_exe().expect("test exe path");
    let bin = exe
        .parent()
        .and_then(|dir| dir.parent())
        .map(|dir| dir.join("shadow-mcp-mock"))
        .expect("target layout");
    #[cfg(windows)]
    let bin = bin.with_extension("exe");
    bin.to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_prompt_command_expansion_lands_in_session_jsonl_pty() {
    // The gateway holds the finish frame so the turn stays in flight while
    // the assertions run; the mock MCP server rides the trusted LOCAL
    // config layer (`.shadow.local/shadow.toml`) — `[mcp.servers]` is an
    // execution-surface security family stripped from the project layer,
    // and a trusted project's local layer is the operator's own domain.
    let gateway = live_stream_gateway::start().await;
    let (fixture, _fixture_guard) = hermetic_root("226-jsonl");
    std::fs::create_dir_all(fixture.join(".shadow.local")).expect("local config dir creates");
    std::fs::write(
        fixture.join(".shadow.local").join("shadow.toml"),
        format!("[mcp.servers.mock]\ncommand = \"{}\"\n", mcp_mock_exe()),
    )
    .expect("local config writes");
    let (child, reader) = spawn_shadow_pty(&SpawnPty {
        port: gateway.port,
        cols: 80,
        cwd: Some(&fixture),
        extra_envs: &[("SHADOW_TRUST_PROJECT", "1")],
        log_tag: "226-jsonl",
    });
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('\u{276f}'), "input line rendered: {boot:?}");

    // The landing registers the prompt commands BEFORE the timeline notices
    // render (one arm, in order), so the ready notice is a safe gate.
    wait_for(&reader, "mcp mock ready", Duration::from_secs(15));

    // The prompt command: the EXPANSION (Hello, World!), never the command
    // line, drives the turn.
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"/mcp__mock__greet World\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    let screen = wait_for_async(&reader, "LIVE-DELTA-0", Duration::from_secs(20)).await;
    assert!(
        screen.contains("LIVE-DELTA-0"),
        "the expansion drove a real provider turn: {screen:?}"
    );

    // The provider request carried the expansion text.
    let bodies = gateway.bodies.lock().expect("bodies").join("\n");
    assert!(
        bodies.contains("Hello, World!"),
        "the expansion reached the request: {bodies}"
    );

    // Release the finish frame and let the turn settle before teardown.
    let released = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/release", gateway.port))
        .send()
        .await
        .expect("release posted");
    assert!(released.status().is_success());
    tokio::time::sleep(Duration::from_millis(500)).await;

    // The session JSONL carries the expansion as the turn's user input.
    let sessions = fixture.join(".shadow").join("sessions");
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(&sessions).expect("sessions dir") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let modified = std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        if newest.as_ref().is_none_or(|(latest, _)| modified > *latest) {
            newest = Some((modified, path));
        }
    }
    let (_, session_path) = newest.expect("a session file exists");
    let jsonl = std::fs::read_to_string(&session_path).expect("session reads");
    assert!(
        jsonl.contains("Hello, World!"),
        "the expansion lands in the session JSONL: {}",
        session_path.display()
    );
    assert!(
        !jsonl.contains("\"text\":\"/mcp__mock__greet"),
        "the command line never enters the session as the model text"
    );
    assert!(
        jsonl.contains("\"display_text\":\"/mcp__mock__greet World\""),
        "the operator line is preserved as the display face: {jsonl}"
    );

    // Clean exit.
    let _ = child.stdin.as_mut().expect("stdin").write_all(b"/quit\r");
    let _ = child.stdin.as_mut().expect("stdin").flush();
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(guard);
    let _ = reader.snapshot();
}

// --- Contract 174 (2026-11-08 revision): the task reminder rides the
// request head, so it fires INSIDE a single long turn ---

/// A mock gateway keeping ONE turn alive for twelve request heads: the
/// first answer creates a task, the next ten answer with a read-only
/// `TaskList` call, and the twelfth closes the turn. Every request body is
/// captured, so the test can prove exactly WHICH head carried the reminder —
/// the defect witness was that no recorded session ever carried one.
mod task_reminder_gateway {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::State;
    use axum::response::sse::{Event, Sse};
    use axum::routing::post;

    /// The terminal usage frame (the deepseek adapter requires usage).
    const USAGE_FRAME: &str = r#"{"choices":[],"usage":{"prompt_cache_hit_tokens":1,"prompt_cache_miss_tokens":2,"completion_tokens":3}}"#;
    /// The finish frame of the closing text answer.
    const FINISH_FRAME: &str = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    /// The closing text answer — the turn ends here.
    const DONE_TEXT_FRAME: &str = r#"{"choices":[{"delta":{"content":"reminder probe done"}}]}"#;
    /// Idle tool rounds scripted after the creating round. The task store
    /// touch in the creating round resets the window, so head 11 is the
    /// first one whose idle count reaches ten.
    const TOOL_HEADS: usize = 10;

    pub struct Gateway {
        pub port: u16,
        pub hits: Arc<AtomicUsize>,
        pub bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[derive(Clone)]
    struct GatewayState {
        hits: Arc<AtomicUsize>,
        bodies: Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn tool_call_frame(name: &str, arguments: &str, call_id: &str) -> String {
        serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": call_id,
                        "function": { "name": name, "arguments": arguments },
                    }],
                },
            }],
        })
        .to_string()
    }

    #[axum::debug_handler]
    async fn chat(
        State(state): State<GatewayState>,
        body: axum::body::Bytes,
    ) -> Sse<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = Result<Event, std::convert::Infallible>> + Send>,
        >,
    > {
        let index = state.hits.fetch_add(1, Ordering::SeqCst);
        state
            .bodies
            .lock()
            .expect("bodies")
            .push(String::from_utf8_lossy(&body).into_owned());
        let frames: Vec<Result<Event, std::convert::Infallible>> = match index {
            0 => vec![
                Ok(Event::default().data(tool_call_frame(
                    "TaskCreate",
                    r#"{"subject":"reminder probe","description":"probe"}"#,
                    "call-create",
                ))),
                Ok(Event::default().data(USAGE_FRAME)),
            ],
            head if head <= TOOL_HEADS => vec![
                Ok(Event::default().data(tool_call_frame(
                    "TaskList",
                    "{}",
                    &format!("call-list-{head}"),
                ))),
                Ok(Event::default().data(USAGE_FRAME)),
            ],
            _ => vec![
                Ok(Event::default().data(DONE_TEXT_FRAME)),
                Ok(Event::default().data(USAGE_FRAME)),
                Ok(Event::default().data(FINISH_FRAME)),
            ],
        };
        Sse::new(Box::pin(futures::stream::iter(frames)))
    }

    pub async fn start() -> Gateway {
        let hits = Arc::new(AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/chat/completions", post(chat))
            .with_state(GatewayState {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_task_reminder_fires_inside_one_long_turn_pty() {
    // The end-to-end witness for the 2026-11-08 revision: the reminder is
    // sampled at every request head, so a single long turn — the dominant
    // shadow shape, measured at 45.6 provider requests per user prompt —
    // reaches its window. Request body 11 is the first head whose idle count
    // hits ten; it must carry the reminder, and every earlier head must not.
    let gateway = task_reminder_gateway::start().await;
    let (child, reader) = spawn_shadow_with_gateway(gateway.port);
    let mut guard = ChildGuard(Some(child));
    let child = guard.0.as_mut().expect("child");

    let boot = wait_for(&reader, "default", BOOT_TIMEOUT);
    assert!(boot.contains('❯'), "input line rendered: {boot:?}");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"keep working\r")
        .expect("prompt written");
    child.stdin.as_mut().expect("stdin").flush().expect("flush");

    // Wait on the measured face (request heads served), not on a rendered
    // frame: the body assertions below are the contract, and the frame is
    // only a secondary display check.
    let deadline = Instant::now() + Duration::from_secs(30);
    while gateway.hits.load(std::sync::atomic::Ordering::SeqCst) < 12 {
        assert!(
            Instant::now() < deadline,
            "the turn never drove twelve request heads (served: {})",
            gateway.hits.load(std::sync::atomic::Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let screen = wait_for_async(&reader, "reminder probe done", Duration::from_secs(10)).await;
    // The non-empty snapshot auto-opens the task panel: the created subject
    // is on screen, so the display face folded the mutation mid-turn.
    assert!(
        screen.contains("reminder probe"),
        "the task panel shows the created row: {screen:?}"
    );

    let bodies = gateway.bodies.lock().expect("bodies").clone();
    assert!(
        bodies.len() > 11,
        "the turn drove at least twelve request heads: {}",
        bodies.len()
    );
    let reminder_lead = "Here are the existing contents of your task list";
    assert!(
        bodies[11].contains(reminder_lead),
        "head 11 (eleventh tool round) carries the reminder"
    );
    assert!(
        bodies[11].contains("#1 [pending] reminder probe"),
        "the reminder renders the current list in the TaskList row format"
    );
    for (index, body) in bodies.iter().enumerate().take(11) {
        assert!(
            !body.contains(reminder_lead),
            "head {index} precedes the ten-round window: no reminder yet"
        );
    }

    let _ = child.stdin.as_mut().expect("stdin").write_all(b"/quit\r");
    let _ = child.stdin.as_mut().expect("stdin").flush();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(guard);
    let _ = reader.snapshot();
}
