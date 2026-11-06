//! REQ-SHADOW-052: the project lock — one entry per live shadow process.
//!
//! Two writable shadow faces (TUI / run / rpc / serve) can work on the same
//! project at once without either knowing. A directory of per-pid entries is
//! the cross-process declaration: every face writes its own entry and scans
//! the rest, so a second process sees the first, and whichever exits first
//! removes only its own file. A single shared lock FILE cannot do that — the
//! second process would either have to decline the lock (then its own work is
//! invisible to a third) or overwrite it (then the first exit deletes the
//! second's lock).
//!
//! Release has two arms because SIGKILL has no user-space code:
//!
//! - normal exit / panic unwind: the [`ProjectLock`] Drop deletes the entry;
//! - hard kill: the NEXT acquire reclaims stale entries (dead pid, or a live
//!   pid whose process start time differs — PID reuse).
//!
//! A conflict is reported, never enforced: the operator asked to be told, not
//! blocked. Two faces on one project is sometimes exactly what is wanted.

#[cfg(windows)]
use windows_sys::Win32::Foundation::CloseHandle;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{OpenProcess, SYNCHRONIZE, WaitForSingleObject};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The lock directory under the project root.
const LOCK_RELATIVE: &str = ".shadow/project.lock";

/// One process's declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LockEntry {
    /// Process id.
    pub pid: u32,
    /// Linux process start time in clock ticks (`/proc/<pid>/stat` field 22);
    /// distinguishes a live pid from a reused one. `None` on platforms with no
    /// cheap probe — liveness then falls back to the pid alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_token: Option<String>,
    /// `tui` / `run` / `rpc` / `serve`.
    pub surface: String,
    /// The process's permission mode (`ask` / `allow`).
    pub mode: String,
    /// RFC 3339 start time, operator-facing.
    pub started_at: String,
    /// The project root the entry belongs to.
    pub cwd: String,
}

impl LockEntry {
    /// The operator-facing one-line description of this holder.
    #[must_use]
    pub(crate) fn describe(&self) -> String {
        format!(
            "pid {} ({} / {}, started {})",
            self.pid, self.surface, self.mode, self.started_at
        )
    }

    /// True while the process that wrote this entry is still the one running.
    fn is_live(&self) -> bool {
        if self.pid == 0 || !pid_alive(self.pid) {
            return false;
        }
        match (self.start_token.as_deref(), process_start_token(self.pid)) {
            (Some(stored), Some(current)) => stored == current,
            // No probe on this platform (or on the writer): trust the pid.
            _ => true,
        }
    }
}

/// The held lock: the directory plus this process's entry path.
#[derive(Debug)]
pub(crate) struct ProjectLock {
    dir: PathBuf,
    path: PathBuf,
}

impl Drop for ProjectLock {
    fn drop(&mut self) {
        // Only OUR entry: another process may have joined after this one
        // started, and its lock must survive this exit.
        let _ = std::fs::remove_file(&self.path);
        // `remove_dir` only succeeds when the directory is empty, which is
        // exactly the "everyone left" condition.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// The acquire result. `Disabled` is the read-only (`permissions.mode =
/// never`) face: it can see others but declares nothing of its own.
#[derive(Debug)]
pub(crate) enum ProjectLockState {
    /// The entry was written; `conflicts` is empty when this process is alone.
    Held {
        /// The guard that releases the entry on drop.
        lock: ProjectLock,
        /// Other live holders found at acquire time.
        conflicts: Vec<LockEntry>,
    },
    /// The mode cannot modify the project, so it does not take the lock.
    Disabled,
    /// The lock could not be written or read (unwritable `.shadow`, a FILE
    /// where the directory should be, permissions). The session still runs:
    /// the lock is ADVISORY, and the projects where it cannot be written are
    /// exactly the degraded ones shadow already supports (`shadow run` on a
    /// `.shadow` FILE is pinned behaviour). The caller reports the reason
    /// once instead of pretending this process declared itself.
    Unavailable(String),
}

/// Writes this process's entry and returns the other live holders.
///
/// Never fails the caller: every IO problem becomes
/// [`ProjectLockState::Unavailable`] with its own reason, because a lock that
/// cannot be written must not turn a working session into a refused startup.
#[must_use]
pub(crate) fn acquire(cwd: &Path, surface: &str, mode: &str) -> ProjectLockState {
    if mode == "never" {
        return ProjectLockState::Disabled;
    }
    let dir = cwd.join(LOCK_RELATIVE);
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return ProjectLockState::Unavailable(format!("cannot create {}: {error}", dir.display()));
    }
    let pid = std::process::id();
    let path = dir.join(format!("{pid}.json"));
    let entry = LockEntry {
        pid,
        start_token: process_start_token(pid),
        surface: surface.to_owned(),
        mode: mode.to_owned(),
        started_at: chrono::Utc::now().to_rfc3339(),
        cwd: cwd.display().to_string(),
    };
    if let Err(error) = write_entry(&dir, &path, &entry) {
        return ProjectLockState::Unavailable(error);
    }
    match scan(&dir, &path) {
        Ok(conflicts) => ProjectLockState::Held {
            lock: ProjectLock { dir, path },
            conflicts,
        },
        Err(error) => {
            // Without a readable directory the conflict set is unknown; the
            // honest answer is "no declaration", not "alone". Drop our entry
            // so no stale file outlives the failure.
            let _ = std::fs::remove_file(&path);
            ProjectLockState::Unavailable(error)
        }
    }
}

/// Acquires in `cwd`, deriving the permission mode from the loaded config
/// (`ask` when no config resolved — the documented default).
#[must_use]
pub(crate) fn acquire_in(
    cwd: &Path,
    surface: &str,
    config: Option<&shadow_config::Config>,
) -> ProjectLockState {
    let mode = config.map_or("ask", shadow_config::Config::permission_mode);
    acquire(cwd, surface, mode)
}

/// Projections of the conflict set onto the transport's structured shape
/// (REQ-SHADOW-052): `/meta` publishes fields, never sentences, so the
/// browser can translate them into its own language.
#[must_use]
pub(crate) fn holders(conflicts: &[LockEntry]) -> Vec<shadow_server::ProjectLockHolder> {
    conflicts
        .iter()
        .map(|entry| shadow_server::ProjectLockHolder {
            pid: entry.pid,
            surface: entry.surface.clone(),
            mode: entry.mode.clone(),
            started_at: entry.started_at.clone(),
            cwd: entry.cwd.clone(),
        })
        .collect()
}

/// Acquires for a headless face (`run` / `rpc`), printing the conflict notice
/// on stderr — the reporter those faces already use for startup warnings.
///
/// Returns the guard the caller must keep alive for the process lifetime:
/// dropping it is what releases the entry. A surface that persists no
/// session (`rpc` contract 193) still declares itself — it can run tools.
#[must_use]
pub(crate) fn acquire_for_headless(
    cwd: &Path,
    surface: &str,
    config: Option<&shadow_config::Config>,
) -> Option<ProjectLock> {
    match acquire_in(cwd, surface, config) {
        ProjectLockState::Held { lock, conflicts } => {
            if let Some(notice) = conflict_notice(&conflicts) {
                crate::err_out(format!("shadow: warning: {notice}"));
            }
            Some(lock)
        }
        ProjectLockState::Disabled => None,
        ProjectLockState::Unavailable(reason) => {
            crate::err_out(format!(
                "shadow: warning: project lock unavailable — concurrent shadow processes will not see this session: {reason}"
            ));
            None
        }
    }
}

/// The one-line warning for a non-empty conflict set, or `None` when alone.
#[must_use]
pub(crate) fn conflict_notice(conflicts: &[LockEntry]) -> Option<String> {
    let first = conflicts.first()?;
    if conflicts.len() == 1 {
        Some(format!(
            "another shadow process is active in this project: {} — concurrent edits can overwrite each other",
            first.describe()
        ))
    } else {
        let holders = conflicts
            .iter()
            .map(LockEntry::describe)
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "{} other shadow processes are active in this project: {holders} — concurrent edits can overwrite each other",
            conflicts.len()
        ))
    }
}

/// Writes the entry atomically: a reader must never observe a half-written
/// JSON document (it would look malformed and be reclaimed as stale).
fn write_entry(dir: &Path, path: &Path, entry: &LockEntry) -> Result<(), String> {
    let temp = dir.join(format!("{}.tmp", entry.pid));
    let body = serde_json::to_string_pretty(entry)
        .map_err(|error| format!("project lock: cannot encode the entry: {error}"))?;
    std::fs::write(&temp, body)
        .map_err(|error| format!("project lock: cannot write {}: {error}", temp.display()))?;
    // A previous process with the SAME pid (pid reuse) may have left an entry;
    // remove it first so `rename` replaces on every platform.
    let _ = std::fs::remove_file(path);
    std::fs::rename(&temp, path)
        .map_err(|error| format!("project lock: cannot publish {}: {error}", path.display()))
}

/// Reads every other entry, removing the stale ones.
fn scan(dir: &Path, own: &Path) -> Result<Vec<LockEntry>, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("project lock: cannot read {}: {error}", dir.display()))?;
    let mut conflicts = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path == own || path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(holder) = serde_json::from_str::<LockEntry>(&text) else {
            // Malformed JSON cannot be a live holder (writes are atomic), so
            // it is stale residue from an interrupted older version.
            let _ = std::fs::remove_file(&path);
            continue;
        };
        if holder.is_live() {
            conflicts.push(holder);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
    conflicts.sort_by(|a, b| a.started_at.cmp(&b.started_at).then(a.pid.cmp(&b.pid)));
    Ok(conflicts)
}

/// Whether a process with `pid` exists.
fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 performs no action; it only checks existence and
        // permission.
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if result == 0 {
            return true;
        }
        // EPERM means the process exists but belongs to another user; treating
        // it as dead would let two roots/owners share one project silently.
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        // SAFETY: SYNCHRONIZE is a read-only query; the handle is closed below.
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        // SAFETY: the handle was just opened and is non-null.
        let waited = unsafe { WaitForSingleObject(handle, 0) };
        // SAFETY: the handle is owned by this call and closed exactly once.
        unsafe { CloseHandle(handle) };
        // WAIT_TIMEOUT means it is still running.
        waited != 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

/// The process start time in clock ticks (Linux only): the PID-reuse check.
///
/// `/proc/<pid>/stat` fields after the parenthesized command name start at
/// field 3 (`state`), so field 22 (`starttime`) is index 19. The command name
/// itself may contain spaces and parentheses, hence the LAST `)` split.
fn process_start_token(pid: u32) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{
        LOCK_RELATIVE, LockEntry, ProjectLockState, acquire, conflict_notice, process_start_token,
    };

    fn project(tag: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!("shadow-lock-{tag}-"))
            .tempdir()
            .expect("temp project")
    }

    fn held(state: ProjectLockState) -> (super::ProjectLock, Vec<LockEntry>) {
        match state {
            ProjectLockState::Held { lock, conflicts } => (lock, conflicts),
            ProjectLockState::Disabled => panic!("expected a held lock"),
            ProjectLockState::Unavailable(reason) => {
                panic!("expected a held lock, got unavailable: {reason}")
            }
        }
    }

    #[test]
    fn test_project_lock_second_holder_is_reported_not_blocked() {
        let dir = project("second");
        // A live holder entry: the test process itself, under a different
        // file name. Liveness is genuine (the pid exists), and no external
        // process is needed on any platform.
        let pid = std::process::id();
        let first = LockEntry {
            pid,
            start_token: process_start_token(pid),
            surface: "tui".to_owned(),
            mode: "ask".to_owned(),
            started_at: chrono::Utc::now().to_rfc3339(),
            cwd: dir.path().display().to_string(),
        };
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        std::fs::create_dir_all(&lock_dir).expect("lock dir");
        let first_path = lock_dir.join("tui-holder.json");
        std::fs::write(&first_path, serde_json::to_string(&first).expect("encode"))
            .expect("seed holder");

        let (lock, conflicts) = held(acquire(dir.path(), "serve", "ask"));
        assert_eq!(conflicts.len(), 1, "the live holder is reported");
        assert_eq!(conflicts[0].pid, pid);
        let notice = conflict_notice(&conflicts).expect("a notice exists");
        assert!(
            notice.contains("pid ") && notice.contains("tui / ask"),
            "{notice}"
        );
        // Both entries are present: the second holder did not take over.
        assert!(first_path.exists());
        assert!(
            lock_dir
                .join(format!("{}.json", std::process::id()))
                .exists(),
            "this process wrote its own entry"
        );
        drop(lock);
    }

    #[test]
    fn test_project_lock_stale_entry_is_reclaimed() {
        let dir = project("stale");
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        std::fs::create_dir_all(&lock_dir).expect("lock dir");
        let stale_path = lock_dir.join("4294967294.json");
        let stale = LockEntry {
            // A pid that cannot be running (max u32 minus one).
            pid: 4_294_967_294,
            start_token: Some("bogus".to_owned()),
            surface: "run".to_owned(),
            mode: "ask".to_owned(),
            started_at: chrono::Utc::now().to_rfc3339(),
            cwd: dir.path().display().to_string(),
        };
        std::fs::write(&stale_path, serde_json::to_string(&stale).expect("encode"))
            .expect("seed stale");
        let (lock, conflicts) = held(acquire(dir.path(), "serve", "ask"));
        assert!(conflicts.is_empty(), "a dead pid is not a conflict");
        assert!(!stale_path.exists(), "the stale entry is removed");
        drop(lock);
    }

    #[test]
    fn test_project_lock_release_removes_only_own_entry() {
        let dir = project("release");
        let (first, _) = held(acquire(dir.path(), "tui", "ask"));
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        let first_path = lock_dir.join(format!("{}.json", std::process::id()));
        assert!(first_path.exists());
        // Another live entry (this pid, different file) must survive.
        let other_path = lock_dir.join("serve-holder.json");
        let other = LockEntry {
            pid: std::process::id(),
            start_token: process_start_token(std::process::id()),
            surface: "serve".to_owned(),
            mode: "ask".to_owned(),
            started_at: chrono::Utc::now().to_rfc3339(),
            cwd: dir.path().display().to_string(),
        };
        std::fs::write(&other_path, serde_json::to_string(&other).expect("encode"))
            .expect("seed other");
        drop(first);
        assert!(!first_path.exists(), "own entry is gone");
        assert!(other_path.exists(), "the other holder keeps its lock");
    }

    #[test]
    fn test_project_lock_unwritable_is_advisory_not_fatal() {
        // A project whose `.shadow` is a FILE is a state shadow already
        // supports (`shadow run` warns and completes). The lock must degrade
        // the same way: an `Unavailable` reason, never a refused startup,
        // because a lock is advisory.
        let dir = project("unwritable");
        std::fs::write(dir.path().join(".shadow"), "blocked").expect("blocks .shadow");
        let state = acquire(dir.path(), "run", "ask");
        match state {
            ProjectLockState::Unavailable(reason) => {
                assert!(
                    reason.contains(".shadow") || reason.contains("project.lock"),
                    "the reason names what could not be written: {reason}"
                );
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[test]
    fn test_project_lock_holders_project_structured_fields() {
        // `/meta` publishes fields, never a sentence: the projection is the
        // single place the entry shape becomes the transport shape.
        let entry = LockEntry {
            pid: 42,
            start_token: Some("999".to_owned()),
            surface: "serve".to_owned(),
            mode: "ask".to_owned(),
            started_at: "2026-11-06T10:00:00+00:00".to_owned(),
            cwd: "/tmp/project".to_owned(),
        };
        let projected = super::holders(std::slice::from_ref(&entry));
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].pid, 42);
        assert_eq!(projected[0].surface, "serve");
        assert_eq!(projected[0].mode, "ask");
        assert_eq!(projected[0].started_at, "2026-11-06T10:00:00+00:00");
        assert_eq!(projected[0].cwd, "/tmp/project");
    }

    #[test]
    fn test_project_lock_skips_read_only_mode() {
        let dir = project("readonly");
        let state = acquire(dir.path(), "serve", "never");
        assert!(matches!(state, ProjectLockState::Disabled));
        assert!(
            !dir.path().join(LOCK_RELATIVE).exists(),
            "read-only mode writes nothing"
        );
    }
}
