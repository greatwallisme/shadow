//! Test-fixture resource reclamation: the one implementation point.
//!
//! Fixtures create directories under `/tmp` and may spawn real child
//! processes (Chromium and its zygote/helpers, `shadow serve`). Those
//! resources have to be reclaimed on three exit paths, and the three paths do
//! not share a mechanism:
//!
//! 1. **Normal return and panic** — [`TempDir`]'s `Drop` removes the directory
//!    and the process guard terminates the child. Panic is `unwind` in this
//!    workspace (the release profile keeps it so terminal-state restoration
//!    can run), so `Drop` executes during unwinding.
//! 2. **`SIGKILL`** — no user-space code runs at all, so `Drop` cannot help.
//!    Debris is reclaimed by the *next* run when it creates a resource of the
//!    same family ([`reap_stale`]). Creation is the one point every run
//!    reaches; an exit-time sweep is exactly what a killed run never performs.
//! 3. **Child processes outliving the parent** — a process-group kill only
//!    answers "how do I kill the tree", not "who kills it once my parent is
//!    `SIGKILL`ed". [`die_with_parent`] arms the kernel's parent-death signal
//!    so the child disappears with the parent regardless.
//!
//! # Ownership, not age
//!
//! A reaped directory is identified by its name: `{family}-p{pid}-{seq}`. The
//! family prefix and a well-formed `-p<pid>` segment must BOTH match, and a
//! live owner is never touched — concurrent test binaries of the same crate
//! own their directories under their own pids. `EPERM` from the liveness probe
//! counts as alive: the probe asks whether the process exists, and "not
//! permitted to signal it" is proof that it does.
//!
//! # Platform gating
//!
//! The parent-death signal is a Linux primitive (`prctl(PR_SET_PDEATHSIG)`);
//! libc declares `prctl` only for Linux and Android and not for apple/bsd, so
//! the face is gated on `target_os = "linux"` rather than `unix`. Elsewhere
//! [`die_with_parent`] is an explicit no-op: the absence of the primitive must
//! not make a test suite fail to compile.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt as _;

/// The `{family}-p` marker that starts a reapable directory name.
fn family_marker(family: &str) -> String {
    format!("{family}-p")
}

/// True when `pid` names a live process.
///
/// The probe is signal 0: the kernel performs its existence and permission
/// check and delivers nothing. `EPERM` still proves existence — the process is
/// there, it is just not ours to signal.
///
/// A pid that does not fit `pid_t` cannot name a live process on this
/// platform, so it reports dead rather than wrapping into a different one.
#[cfg(target_os = "linux")]
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 is a no-op existence/permission probe; it has no
    // handler and transfers no data.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Non-Linux platforms cannot test liveness this way, so a directory is only
/// reaped when its owner pid cannot be probed at all.
///
/// Reporting "alive" here would leak every stale directory; reporting "dead"
/// would race a concurrent run. The conservative reading is to treat an
/// unprobeable owner as alive and leave the debris for a platform that can
/// judge it.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub const fn pid_alive(_pid: u32) -> bool {
    true
}

/// Removes directories of `family` whose owning process is gone.
///
/// A directory is a candidate only when its name is exactly
/// `{family}-p{pid}` or `{family}-p{pid}-{anything}`: the prefix must match,
/// the segment after `-p` must be all digits, and the following character (if
/// any) must be `-`. A name that merely starts with the family is not
/// authorization to delete it.
///
/// Returns how many directories were removed.
pub fn reap_stale(family: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return 0;
    };
    let marker = family_marker(family);
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(&marker) else {
            continue;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let Ok(pid) = digits.parse::<u32>() else {
            continue;
        };
        // A segment boundary keeps `-p12abc` from reading as pid 12.
        if !matches!(rest[digits.len()..].chars().next(), None | Some('-')) {
            continue;
        }
        if pid_alive(pid) {
            continue;
        }
        if std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// A temporary directory removed when this guard drops, including on unwind.
///
/// The directory name encodes its owner (`{family}-p{pid}-{seq}`) so a later
/// run can tell a dead run's debris from a live concurrent run's fixtures.
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Creates a unique directory for `family`, after reaping dead debris.
    ///
    /// The reap runs here rather than at exit on purpose: `SIGKILL` leaves no
    /// code to run, and creation is the one point every run reaches.
    ///
    /// # Panics
    ///
    /// Panics when the directory cannot be created — a fixture that cannot
    /// build its own workspace has nothing to test against, and continuing
    /// would silently assert against a directory that does not exist.
    #[must_use]
    pub fn new(family: &str) -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        reap_stale(family);
        let path = std::env::temp_dir().join(format!("{family}-p{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&path).expect("fixture temp dir creates");
        Self { path }
    }

    /// The guarded directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Arms the kernel's parent-death signal on the next spawn of `command`.
///
/// When the calling process dies — including by `SIGKILL`, which no `Drop`
/// guard observes — the kernel kills the child. On platforms without the
/// primitive this is an explicit no-op.
///
/// The parent identity is captured before the fork and re-checked after
/// arming: `PDEATHSIG` only fires on *future* parent deaths, so a child whose
/// parent already died in that window would be exactly the orphan this exists
/// to prevent, and it exits immediately instead.
pub fn die_with_parent(command: &mut Command) -> &mut Command {
    arm_parent_death(command, std::process::id())
}

/// Arms the parent-death signal against `expected_parent`.
///
/// Separated from [`die_with_parent`] so the fork→arming race check is
/// directly testable: arming against a parent that is not the real one makes
/// the child take the "already reparented" arm and exit non-zero.
#[cfg(target_os = "linux")]
fn arm_parent_death(command: &mut Command, expected_parent: u32) -> &mut Command {
    let parent = libc::pid_t::try_from(expected_parent).expect("a process id fits pid_t");
    // SAFETY: `pre_exec` runs in the forked child between fork and exec, where
    // only async-signal-safe calls are permitted. `prctl`, `getppid` and
    // `_exit` qualify, and the closure captures only integers.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                // The parent died between fork and arming; the signal will
                // never fire for a death that already happened.
                libc::_exit(1);
            }
            Ok(())
        })
    };
    command
}

/// Without the primitive there is nothing to arm; the spawn must still work.
#[cfg(not(target_os = "linux"))]
fn arm_parent_death(command: &mut Command, _expected_parent: u32) -> &mut Command {
    command
}

/// Process ids whose command line contains `needle`.
///
/// # Errors
///
/// Returns the reason the process table could not be read. Callers treat an
/// error as "cannot judge", never as "no processes".
#[cfg(target_os = "linux")]
pub fn processes_naming(needle: &Path) -> Result<Vec<u32>, String> {
    let needle = needle.to_string_lossy();
    let mut found = Vec::new();
    let entries = std::fs::read_dir("/proc").map_err(|e| format!("read /proc: {e}"))?;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if String::from_utf8_lossy(&cmdline).contains(needle.as_ref()) {
            found.push(pid);
        }
    }
    Ok(found)
}

/// No process table to walk on this platform.
///
/// # Errors
///
/// Never; the empty result means "no processes could be named here", which the
/// caller treats as nothing to kill.
#[cfg(not(target_os = "linux"))]
pub fn processes_naming(_needle: &Path) -> Result<Vec<u32>, String> {
    Ok(Vec::new())
}

/// Terminates every process whose command line contains `needle`.
///
/// Returns how many were signalled. Best effort by design: a process that
/// exits between the scan and the kill is not an error.
///
/// # Errors
///
/// Returns the reason the process table could not be read.
pub fn terminate_processes_naming(needle: &Path) -> Result<usize, String> {
    let pids = processes_naming(needle)?;
    #[cfg(target_os = "linux")]
    for pid in &pids {
        if let Ok(pid) = libc::pid_t::try_from(*pid) {
            // SAFETY: signal 0-style best effort; the pid was observed in the
            // process table moments ago and a recycled id at worst signals an
            // unrelated process with SIGKILL, which is why the caller only
            // calls this for a path it owns.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
    Ok(pids.len())
}

/// Terminates processes naming `root`, then removes `root`.
///
/// Both halves are load-bearing: removing only the directory leaves the
/// processes writing into it (and the removal fails while they hold files);
/// killing only the processes leaves the directory.
///
/// Returns `(signalled, removed)`.
///
/// # Errors
///
/// Returns the reason the process table could not be read; the directory is
/// left in place in that case, because deleting a directory that live
/// processes still name would make the residue look smaller than it is.
pub fn reclaim_with_processes(root: &Path) -> Result<(usize, bool), String> {
    let signalled = terminate_processes_naming(root)?;
    // Give the kernel a moment to reap the victims so their files close
    // before the removal is attempted.
    if signalled > 0 {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok((signalled, std::fs::remove_dir_all(root).is_ok()))
}

/// True when `name` has the reapable shape for `family`.
///
/// Split out so the shape rule is asserted directly rather than inferred from
/// a filesystem round trip.
#[must_use]
pub fn is_owned_name(family: &str, name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(rest) = name.strip_prefix(&family_marker(family)) else {
        return false;
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    !digits.is_empty()
        && digits.parse::<u32>().is_ok()
        && matches!(rest[digits.len()..].chars().next(), None | Some('-'))
}

/// How often a bounded wait re-observes its condition.
///
/// 20 ms is the finest grain that stays cheap on a loaded machine: a longer
/// period lets a fast event finish between two observations (the wait reports
/// a stale state it never actually saw), and a shorter one burns a scheduler
/// slot per poll without shortening the wait.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

/// The default budget for a wait on a real process or terminal round trip.
///
/// Every caller in this workspace drives a real `shadow` binary through a pty,
/// a loopback HTTP gateway or a child process. 15 s is ~30x the observed
/// cold-boot figure and is a FAILURE budget, not an expected duration: a healthy
/// run returns in single-digit milliseconds, and only a genuinely stuck
/// condition spends the whole window.
pub const DEFAULT_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Wait until `condition` holds, returning the observed value.
///
/// This is the replacement for `sleep(n); assert!(...)`, which guesses how long
/// an event takes and then reads a possibly-stale state: under load the event
/// lands after the guess and the assertion fails even though the code is
/// correct. Polling makes the assertion about the CONDITION instead of a
/// duration, so a slow machine only makes the wait longer, never red.
///
/// `condition` returns `Some(observation)` once the awaited state is present.
/// Panics with `what` when the budget expires; keep diagnostics inside
/// `observation` so the caller's own assertion carries them.
///
/// Synchronous: the wait BLOCKS the calling thread. Inside an `async` test use
/// [`wait_until_async`] instead — a blocking poll on a current-thread runtime
/// starves every task on it, including the very task that would satisfy the
/// condition, so the wait can only ever time out.
///
/// # Panics
///
/// Panics when the condition is still false after `budget`.
pub fn wait_until<T>(
    what: &str,
    budget: std::time::Duration,
    mut condition: impl FnMut() -> Option<T>,
) -> T {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if let Some(value) = condition() {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{what}: not observed within {budget:?}"
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// The `async` form of [`wait_until`]: identical semantics, but the poll
/// yields to the runtime between observations.
///
/// The distinction is load bearing, not stylistic. A `#[tokio::test]` runs its
/// body as a task; when the awaited state is produced by ANOTHER task on the
/// same runtime (the server's persist step, a gateway handler), a blocking
/// poll stops that producer from ever running: the condition cannot become
/// true and the wait fails at its deadline with the producer untouched. Yielding
/// lets the producer make progress.
///
/// # Panics
///
/// Panics when the condition is still false after `budget`.
pub async fn wait_until_async<T>(
    what: &str,
    budget: std::time::Duration,
    mut condition: impl FnMut() -> Option<T>,
) -> T {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if let Some(value) = condition() {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{what}: not observed within {budget:?}"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Assert that `condition` stays false for a full `window`.
///
/// The negative twin of [`wait_until`], for "this must NOT happen" claims. A
/// bare `assert!(!x)` right after an action proves nothing — the action may
/// simply not have reached its effect yet. Holding the window is what makes the
/// absence meaningful, and the window must be long enough that the effect, if
/// it existed, would have landed: pass the same budget a positive wait for that
/// effect would use.
///
/// Returns the observation that ended the window (the last one seen).
///
/// # Panics
///
/// Panics as soon as the condition becomes true inside the window.
pub fn assert_stays_absent<T: std::fmt::Debug>(
    what: &str,
    window: std::time::Duration,
    mut condition: impl FnMut() -> Option<T>,
) -> Option<T> {
    let deadline = std::time::Instant::now() + window;
    loop {
        let seen = condition();
        assert!(
            seen.is_none(),
            "{what}: observed what must not happen: {seen:?}"
        );
        if std::time::Instant::now() >= deadline {
            return seen;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// The `async` form of [`assert_stays_absent`]: the same window, but the poll
/// yields so a producer task on the same runtime can reach its effect.
///
/// The blocking form silently inverts the assertion's meaning in an `async`
/// test: the observed-absent fact becomes "the producer never got to run",
/// which is true of every correct implementation too. Use this one whenever the
/// effect would be produced by another task.
///
/// # Panics
///
/// Panics as soon as the condition becomes true inside the window.
pub async fn assert_stays_absent_async<T: std::fmt::Debug>(
    what: &str,
    window: std::time::Duration,
    mut condition: impl FnMut() -> Option<T>,
) -> Option<T> {
    let deadline = std::time::Instant::now() + window;
    loop {
        let seen = condition();
        assert!(
            seen.is_none(),
            "{what}: observed what must not happen: {seen:?}"
        );
        if std::time::Instant::now() >= deadline {
            return seen;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests;
