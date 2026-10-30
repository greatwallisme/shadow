//! `shadow.process` — platform-shell process execution (contract 016).
//!
//! The only platform-specific branch in the stdlib: `cmd /C` on windows, `sh
//! -c` elsewhere. Callers use the same API on every platform.

use std::io::Read;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

#[cfg(unix)]
use std::os::unix::process::CommandExt as _;

/// How often the child's exit status is polled while draining pipes.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Grace period for the pipe readers to observe EOF after a tree kill.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// Installs the `shadow.process` module table (global tier only).
///
/// Both `run` and `run_with_timeout` bound execution by a wall-clock deadline,
/// so a blocking subprocess cannot outlive the sandbox's own timeout (the
/// instruction-hook watchdog cannot interrupt a native call). A script-
/// supplied timeout outside `(0, sandbox_timeout]` — negative, zero, NaN,
/// infinite or overflowing — falls back to the sandbox timeout, so no
/// script path can produce an unbounded deadline (contract 077).
pub(super) fn install(lua: &Lua, sandbox_timeout: Duration) -> Result<Table, SandboxError> {
    let process = lua.create_table()?;
    process.set(
        "run",
        lua.create_function(move |_lua, command: String| run(&command, sandbox_timeout))?,
    )?;
    process.set(
        "run_with_timeout",
        lua.create_function(move |_lua, (command, timeout_secs): (String, f64)| {
            run(&command, script_timeout(timeout_secs, sandbox_timeout))
        })?,
    )?;
    Ok(process)
}

/// Runs `command` through the platform shell, aborting after `timeout`
/// (`Duration::ZERO` = unbounded, matching `SandboxLimits::timeout`).
///
/// The whole call — child execution AND pipe draining — is bounded by the
/// deadline: a backgrounded grandchild inherits the stdout pipe and would
/// otherwise keep the reader threads blocked long after the shell exits. On
/// timeout the whole process tree is killed, so pipe writers die and the
/// readers observe EOF instead of wedging the sandbox.
fn run(command: &str, timeout: Duration) -> Result<String, mlua::Error> {
    let deadline = (!timeout.is_zero()).then(|| Instant::now() + timeout);
    let mut child = shell_command(command)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(mlua::Error::external)?;
    // The child leads its own process group (see `shell_command`), so the
    // group id is the child's pid even after the child itself is reaped.
    let pgid = child.id();
    let stdout_rx = spawn_reader(child.stdout.take());
    let stderr_rx = spawn_reader(child.stderr.take());

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(mlua::Error::external)? {
            break status;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            timed_out = true;
            kill_tree(pgid);
            break child.wait().map_err(mlua::Error::external)?;
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    let (stdout, stdout_truncated, stdout_late) = collect_reader(stdout_rx, deadline, pgid);
    let (stderr, stderr_truncated, stderr_late) = collect_reader(stderr_rx, deadline, pgid);
    if timed_out || stdout_late || stderr_late {
        return Err(mlua::Error::RuntimeError("process timed out".to_owned()));
    }
    if status.success() {
        let mut text = String::from_utf8_lossy(&stdout).into_owned();
        if stdout_truncated {
            text.push('\n');
            text.push_str(CHILD_OUTPUT_TRUNCATION_MARKER);
        }
        Ok(text)
    } else {
        let mut detail = String::from_utf8_lossy(&stderr).trim().to_owned();
        if stderr_truncated {
            detail.push('\n');
            detail.push_str(CHILD_OUTPUT_TRUNCATION_MARKER);
        }
        Err(exit_error(status.code(), &detail))
    }
}

// Byte cap on one collected process stream (contract 127 R8): past it
// buffering stops and the truncation marker is stamped, while the drain
// keeps reading to EOF (discarding) so the process's real exit code
// survives — truncation is not a failure. Single-sourced in
// `shadow-protocol` (`CHILD_OUTPUT_CAP_BYTES`, imported below) — the same
// constant core and hooks consume, so the family cannot drift.
use shadow_protocol::CHILD_OUTPUT_CAP_BYTES;

/// The truncation marker stamped into a capped process stream (contract
/// 127 R8). Single-sourced in `shadow-protocol` (`TRUNCATION_MARKER`) —
/// the same constant core and hooks consume, so the family cannot drift.
const CHILD_OUTPUT_TRUNCATION_MARKER: &str = shadow_protocol::TRUNCATION_MARKER;

/// Drains one pipe on a reader thread, reporting the capped buffer over a
/// channel so the caller can bound how long it waits for EOF. The cap
/// latches on the reader thread itself: past it the reader keeps draining
/// (discarding) until EOF, so an immortal producer can neither exhaust
/// memory nor wedge the deadline (contract 127 R8). The second channel
/// value latches truncation ONLY when bytes were actually discarded
/// (`total > CAP`) — an output ending exactly at the cap is complete, not
/// truncated, matching core/hooks strict `>` semantics (contract 128 R9
/// F4).
fn spawn_reader(pipe: Option<impl Read + Send + 'static>) -> Option<Receiver<(Vec<u8>, bool)>> {
    let mut pipe = pipe?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut total = 0usize;
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    total += n;
                    if buffer.len() < CHILD_OUTPUT_CAP_BYTES {
                        let room = CHILD_OUTPUT_CAP_BYTES - buffer.len();
                        buffer.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
            }
        }
        let truncated = total > CHILD_OUTPUT_CAP_BYTES;
        let _ = tx.send((buffer, truncated));
    });
    Some(rx)
}

/// Collects a reader's buffer, waiting at most until `deadline`. If the pipe
/// is still open at the deadline (a surviving grandchild holds the write end),
/// the tree is killed to force EOF; returns the buffer, whether the stream
/// was truncated at the cap, and whether that late kill happened.
fn collect_reader(
    rx: Option<Receiver<(Vec<u8>, bool)>>,
    deadline: Option<Instant>,
    pgid: u32,
) -> (Vec<u8>, bool, bool) {
    let Some(rx) = rx else {
        return (Vec::new(), false, false);
    };
    let budget = match deadline {
        Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        None => rx.recv().map_err(|recv_error| {
            let _ = recv_error;
            RecvTimeoutError::Disconnected
        }),
    };
    match budget {
        Ok((buffer, truncated)) => (buffer, truncated, false),
        Err(RecvTimeoutError::Timeout) => {
            kill_tree(pgid);
            let drained = rx.recv_timeout(DRAIN_GRACE);
            match drained {
                Ok((buffer, truncated)) => (buffer, truncated, true),
                Err(_) => (Vec::new(), false, true),
            }
        }
        // The reader thread always sends before exiting, so a disconnect
        // without a message means the thread died; treat as empty output.
        Err(RecvTimeoutError::Disconnected) => (Vec::new(), false, false),
    }
}

/// Builds a non-zero-exit error message, embedding stderr when present.
fn exit_error(code: Option<i32>, detail: &str) -> mlua::Error {
    mlua::Error::RuntimeError(if detail.is_empty() {
        format!("process exited with status {}", code.unwrap_or(-1))
    } else {
        format!(
            "process exited with status {}: {detail}",
            code.unwrap_or(-1)
        )
    })
}

/// Clamps a script-supplied timeout to `(0, sandbox_timeout]`, falling back
/// to `sandbox_timeout` for anything non-finite, non-positive or overflowing
/// (contract 077): the returned duration is always finite and positive, so
/// `run` can never treat a script path as unbounded, and
/// `Duration::from_secs_f64` can never panic on out-of-range input.
///
/// A ZERO sandbox timeout means "no sandbox deadline" (the `Deadline`
/// zero-check short-circuits every native call). The script's own finite
/// positive timeout then applies verbatim (lua L-3, 2026-10-05 批3c修订):
/// feeding it through the clamp used to produce `min(secs, 0)` → ~1ns —
/// "unbounded" inverted into an immediate expiry.
pub(crate) fn script_timeout(secs: f64, sandbox_timeout: Duration) -> Duration {
    const EPSILON: f64 = 1e-9;
    if !secs.is_finite() || secs <= EPSILON {
        return sandbox_timeout;
    }
    if sandbox_timeout.is_zero() {
        return Duration::from_secs_f64(secs);
    }
    let capped = secs.min(sandbox_timeout.as_secs_f64());
    Duration::from_secs_f64(capped.max(EPSILON))
}

/// Builds the platform shell command for `command`.
///
/// The child starts from a CLEARED environment: `shadow.process` is a
/// lower-trust face than the host process, and the full operator
/// environment (`AWS_SECRET_ACCESS_KEY`, `GITHUB_TOKEN`, ...) must not
/// leak through a plain `env` invocation — the `shadow.env.get` face is
/// the whitelist for that, and an uncleared child would bypass it
/// entirely. Only the operational minimum is re-seeded: PATH for program
/// resolution and the platform home variable for the toolchain's
/// configuration files (contract 079, single-sourced to
/// `shadow_protocol::child_env`).
fn shell_command(command: &str) -> std::process::Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd.env_clear();
        shadow_protocol::child_env::seed_operational_env(&mut cmd);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        // Run the shell in its own process group so a timeout can kill the
        // whole tree — including backgrounded grandchildren that would
        // otherwise keep the stdout pipe open and wedge the pipe readers.
        cmd.process_group(0);
        cmd.env_clear();
        shadow_protocol::child_env::seed_operational_env(&mut cmd);
        cmd
    }
}

/// Kills the process tree rooted at `pgid`, so pipe writers die and the reader
/// threads reach EOF instead of blocking forever on a surviving grandchild.
fn kill_tree(pgid: u32) {
    #[cfg(unix)]
    {
        // The tree shares the child's process group (see `shell_command`), so
        // a group-kill reaches every descendant, living or orphaned.
        let pgid = pgid as i32;
        // SAFETY: `libc::kill` only inspects the integer process-group id, and
        // the group belongs to a child this host spawned; the id can only be
        // recycled after the whole group was reaped, at which point it no
        // longer designates our tree.
        let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        // `cmd /C` may spawn its own children; taskkill /T removes the tree.
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pgid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}
