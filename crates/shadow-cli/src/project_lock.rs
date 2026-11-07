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
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, FILETIME, GetLastError};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    WaitForSingleObject,
};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The lock directory under the project root.
const LOCK_RELATIVE: &str = ".shadow/project.lock";

/// One process's declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LockEntry {
    /// Process id.
    pub pid: u32,
    /// The pid NAMESPACE the writer saw itself in, as an opaque host string
    /// (`<boot-id>:<ns-inode>` on Linux, the host name elsewhere). A pid is
    /// only meaningful inside its own namespace: a devcontainer sharing a
    /// bind-mounted project sees its OWN pids, so the host's `4242` is either
    /// absent or somebody else entirely. Absent on older entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// The process start time, platform-encoded ([`process_start_token`]);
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
    ///
    /// The fields come from an on-disk file that a project can ship, so they
    /// are run through [`terminal_safe`]: a `surface` of
    /// `"\u{1b}]52;c;<base64>\u{7}"` would otherwise rewrite the operator's
    /// clipboard or clear the screen on the very next startup warning.
    #[must_use]
    pub(crate) fn describe(&self) -> String {
        format!(
            "pid {} ({} / {}, started {})",
            self.pid,
            terminal_safe(&self.surface),
            terminal_safe(&self.mode),
            terminal_safe(&self.started_at)
        )
    }

    /// True while the process that wrote this entry is still the one running.
    ///
    /// An entry from ANOTHER pid namespace is never judged: its pid names a
    /// different process here (or none), so both "dead" and the reuse check
    /// would be answers about the wrong process. It counts as live —
    /// reporting a possible holder is the advisory lock's job, and deleting
    /// it would erase a working process's declaration for everyone.
    fn is_live(&self) -> bool {
        if self.pid == 0 {
            return false;
        }
        if self.namespace.as_deref() != Some(namespace_id()) {
            return true;
        }
        if !pid_alive(self.pid) {
            return false;
        }
        match (self.start_token.as_deref(), process_start_token(self.pid)) {
            (Some(stored), Some(current)) => stored == current,
            // No probe on this platform (or on the writer): trust the pid.
            _ => true,
        }
    }
}

/// The identity of the pid namespace this process sees, as one opaque token.
///
/// Linux is the platform where namespaces actually differ for shadow's users
/// (containers on a bind mount), so it combines the host's boot id with this
/// process's pid-namespace inode — both change exactly when the pid space
/// does. Elsewhere the host name is enough: two machines sharing a network
/// mount still get distinct tokens.
fn namespace_id() -> &'static str {
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        #[cfg(target_os = "linux")]
        {
            linux_namespace_id()
        }
        #[cfg(not(target_os = "linux"))]
        {
            host_identity()
        }
    })
}

/// `<boot-id>:<pid-namespace inode>`; both parts degrade to a fixed token when
/// the procfs entry is unreadable, so the identity still compares equal to
/// itself on this host.
#[cfg(target_os = "linux")]
fn linux_namespace_id() -> String {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map_or_else(|_| "no-boot-id".to_owned(), |text| text.trim().to_owned());
    // The inode NUMBER of the namespace link identifies the namespace.
    let ns = std::fs::metadata("/proc/self/ns/pid").map_or_else(
        |_| "no-ns".to_owned(),
        |meta| std::os::unix::fs::MetadataExt::ino(&meta).to_string(),
    );
    format!("{boot}:{ns}")
}

/// The host name, or `unknown` when it cannot be read (an unknown token still
/// compares equal to itself, so same-host entries stay judgeable).
#[cfg(not(target_os = "linux"))]
fn host_identity() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown-host".to_owned())
}

/// The held lock: the directory plus this process's entry path.
#[derive(Debug)]
pub(crate) struct ProjectLock {
    dir: PathBuf,
    path: PathBuf,
}

impl ProjectLock {
    /// This process's own entry file.
    ///
    /// The naming rule lives in ONE place ([`acquire`]); a test that
    /// re-derived `{pid}.json` would miss the namespace qualifier.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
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
    let namespace = namespace_id().to_owned();
    // The namespace is part of the NAME: two namespaces can hand out the same
    // pid (a container that starts its own pid 1, or a host process and a
    // container process both numbered 4242), and a shared `{pid}.json` would
    // make whichever exits first delete the other's declaration.
    let path = dir.join(format!("{}-{pid}.json", namespace.replace(':', "-")));
    let entry = LockEntry {
        pid,
        namespace: Some(namespace),
        start_token: process_start_token(pid),
        surface: surface.to_owned(),
        mode: mode.to_owned(),
        started_at: chrono::Utc::now().to_rfc3339(),
        cwd: cwd.display().to_string(),
    };
    if let Err(error) = write_entry(&dir, &path, &entry) {
        // `create_dir_all` above and this write are not atomic together: a
        // process holding the LAST entry can exit in between, and its Drop
        // removes the directory it just emptied. Re-create and retry ONCE
        // rather than reporting this process as undeclared (a spurious
        // "lock unavailable" would be the only visible result).
        let retried =
            std::fs::create_dir_all(&dir).is_ok() && write_entry(&dir, &path, &entry).is_ok();
        if !retried {
            return ProjectLockState::Unavailable(error);
        }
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
///
/// The project root stays OUT of the projection: `/meta` has no token gate
/// and the browser never reads that field.
#[must_use]
pub(crate) fn holders(conflicts: &[LockEntry]) -> Vec<shadow_server::ProjectLockHolder> {
    conflicts
        .iter()
        .map(|entry| shadow_server::ProjectLockHolder {
            pid: entry.pid,
            surface: entry.surface.clone(),
            mode: entry.mode.clone(),
            started_at: entry.started_at.clone(),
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
        if path == own {
            continue;
        }
        let extension = path.extension().and_then(|ext| ext.to_str());
        if extension == Some("tmp") {
            // A writer killed between `fs::write` and `rename` leaves its
            // staging file behind. Nothing else ever removes it, and a
            // non-empty directory means `Drop`'s `remove_dir` can never
            // succeed — so every hard kill would add one permanent residue
            // file. A live writer's own `fs::write` truncates its file, so
            // reclaiming it cannot corrupt a concurrent acquire.
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if extension != Some("json") {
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

/// Replaces every control character with `?` so a value read from disk cannot
/// drive the terminal it is printed on.
///
/// The lock entry is project-controlled data (a `.shadow/project.lock/*.json`
/// file can arrive with an archive or a shared directory) and it reaches both
/// `stderr` and the TUI timeline, which pass their text to the tty verbatim.
fn terminal_safe(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect()
}

/// Whether a process with `pid` exists.
fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // A pid is a signed type on the syscall boundary: a value above
        // `i32::MAX` cannot be a real pid, and the cast would turn it into a
        // NEGATIVE id that `kill` reads as a process GROUP (`-1` being "every
        // process", which always succeeds). An entry carrying such a pid is
        // garbage from a corrupt/foreign writer and must be reclaimed, never
        // reported as a live holder forever.
        let Ok(signed) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 performs no action; it only checks existence and
        // permission.
        let result = unsafe { libc::kill(signed, 0) };
        if result == 0 {
            return true;
        }
        // EPERM means the process exists but belongs to another user; treating
        // it as dead would let two roots/owners share one project silently.
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        // SAFETY: process-access query only; the handle is closed below.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            // `OpenProcess` fails for BOTH a dead pid (ERROR_INVALID_PARAMETER)
            // and a live process the caller may not open (a different user, a
            // higher integrity level). Only the latter is a holder: reporting
            // it dead would delete a live process's entry — the exact
            // fail-open the Unix EPERM arm refuses. Read the reason instead of
            // guessing from the null handle.
            // SAFETY: no arguments; reads this thread's last error.
            let error = unsafe { GetLastError() };
            return error == ERROR_ACCESS_DENIED;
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

/// The process start time, expressed as an opaque token the PID-reuse check
/// compares — for the pid the ENTRY recorded against the pid's CURRENT owner.
///
/// Every platform that can distinguish a live pid from a reused one must
/// implement it: without a token `is_live` has to trust the bare pid, and a
/// pid reused by an unrelated process then keeps a dead entry alive for good
/// (every startup warns about a phantom holder, with no way to clear it).
///
/// - Linux: field 22 of `/proc/<pid>/stat` (clock ticks since boot). Fields
///   after the parenthesized command name start at field 3 (`state`), so
///   field 22 is index 19; the command name may contain spaces and
///   parentheses, hence the LAST `)` split.
/// - macOS: `proc_pidinfo(PROC_PIDTBSDINFO)`'s `pbi_start_tvsec:usec`.
/// - Windows: `GetProcessTimes`' creation `FILETIME`.
fn process_start_token(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = stat.rsplit_once(')')?.1;
        rest.split_whitespace().nth(19).map(str::to_owned)
    }
    #[cfg(target_os = "macos")]
    {
        let signed = libc::pid_t::try_from(pid).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        // SAFETY: `proc_pidinfo` fills at most `buffersize` bytes into
        // `buffer`; the size passed is the real struct size, and the return
        // value is checked for a full write before the buffer is assumed
        // initialised.
        let written = unsafe {
            libc::proc_pidinfo(
                signed,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int,
            )
        };
        if written != std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int {
            return None;
        }
        // SAFETY: the full struct was written, so it is initialised.
        let info = unsafe { info.assume_init() };
        Some(format!(
            "{}.{:06}",
            info.pbi_start_tvsec, info.pbi_start_tvusec
        ))
    }
    #[cfg(windows)]
    {
        // QUERY_LIMITED_INFORMATION is the least privilege that reaches
        // `GetProcessTimes` and it works across integrity levels that a
        // stronger mask refuses.
        // SAFETY: a process-access query; the handle is closed below.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut created = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        // SAFETY: the handle is live and each out-pointer addresses a local.
        let ok = unsafe {
            GetProcessTimes(
                handle,
                &raw mut created,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        // SAFETY: the handle is owned by this call and closed exactly once.
        unsafe { CloseHandle(handle) };
        (ok != 0).then(|| {
            format!(
                "{:08x}{:08x}",
                created.dwHighDateTime, created.dwLowDateTime
            )
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = pid;
        None
    }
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
        // The fixture must live in THIS namespace, otherwise the entry is
        // deliberately reported as a holder regardless of liveness (see
        // `is_live`), and the "genuinely live pid" claim would not be tested.
        let first = LockEntry {
            pid,
            namespace: Some(super::namespace_id().to_owned()),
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
        let own: Vec<_> = std::fs::read_dir(&lock_dir)
            .expect("lock dir reads")
            .filter_map(Result::ok)
            .filter(|entry| entry.path() != first_path)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            own.len(),
            1,
            "this process wrote exactly one entry: {own:?}"
        );
        drop(lock);
    }

    #[test]
    fn test_project_lock_stale_entry_is_reclaimed() {
        let dir = project("stale");
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        std::fs::create_dir_all(&lock_dir).expect("lock dir");
        // `u32::MAX` is the trap the cast used to fall into: `pid as pid_t`
        // is -1, which `kill` reads as "every process" and answers with
        // success, so the entry stayed live forever. `u32::MAX - 1` becomes
        // -2 (process group 2). Both are garbage pids a corrupt/foreign
        // writer can produce, and both must be reclaimed.
        let mut stale_paths = Vec::new();
        for pid in [u32::MAX, u32::MAX - 1] {
            let path = lock_dir.join(format!("{pid}.json"));
            let stale = LockEntry {
                pid,
                namespace: Some(super::namespace_id().to_owned()),
                start_token: Some("bogus".to_owned()),
                surface: "run".to_owned(),
                mode: "ask".to_owned(),
                started_at: chrono::Utc::now().to_rfc3339(),
                cwd: dir.path().display().to_string(),
            };
            std::fs::write(&path, serde_json::to_string(&stale).expect("encode"))
                .expect("seed stale");
            stale_paths.push(path);
        }
        let (lock, conflicts) = held(acquire(dir.path(), "serve", "ask"));
        assert!(conflicts.is_empty(), "an impossible pid is not a conflict");
        for path in &stale_paths {
            assert!(!path.exists(), "the stale entry is removed: {path:?}");
        }
        drop(lock);
    }

    #[test]
    fn test_project_lock_never_judges_a_foreign_namespace_entry() {
        // A devcontainer sharing a bind-mounted project sees its OWN pids: the
        // host's `4242` is absent (or somebody else) in here. Deleting that
        // entry would erase a working process's declaration for everyone, so a
        // foreign-namespace entry counts as a holder — and its file name is
        // namespace-qualified so two namespaces cannot collide on one file.
        let dir = project("foreign");
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        std::fs::create_dir_all(&lock_dir).expect("lock dir");
        let foreign_path = lock_dir.join("other-host-4242.json");
        let foreign = LockEntry {
            pid: 4242,
            namespace: Some("other-host".to_owned()),
            // An impossible pid: if the entry were judged, it would be dead
            // and deleted. It must survive on the namespace rule alone.
            start_token: Some("bogus".to_owned()),
            surface: "tui".to_owned(),
            mode: "ask".to_owned(),
            started_at: chrono::Utc::now().to_rfc3339(),
            cwd: dir.path().display().to_string(),
        };
        std::fs::write(
            &foreign_path,
            serde_json::to_string(&foreign).expect("encode"),
        )
        .expect("seed foreign");
        let (lock, conflicts) = held(acquire(dir.path(), "serve", "ask"));
        assert_eq!(conflicts.len(), 1, "the foreign holder is reported");
        assert_eq!(conflicts[0].pid, 4242);
        assert!(
            foreign_path.exists(),
            "an entry this process cannot judge is never deleted"
        );
        drop(lock);
    }

    #[test]
    fn test_project_lock_reclaims_an_abandoned_temp_file() {
        // A writer killed between `fs::write` and `rename` leaves `<pid>.tmp`.
        // Nothing else sweeps it, and a non-empty directory means `Drop`'s
        // `remove_dir` can never succeed, so each hard kill would leak one
        // permanent file.
        let dir = project("temp");
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        std::fs::create_dir_all(&lock_dir).expect("lock dir");
        let residue = lock_dir.join("12345.tmp");
        std::fs::write(&residue, "{\"partial\"").expect("seed residue");
        let (lock, _conflicts) = held(acquire(dir.path(), "serve", "ask"));
        assert!(!residue.exists(), "the staging residue is reclaimed");
        drop(lock);
        assert!(!lock_dir.exists(), "and the empty directory goes with it");
    }

    #[test]
    fn test_project_lock_entry_text_cannot_drive_the_terminal() {
        // The entry file is project-controlled data (an archive or a shared
        // directory can carry one). Its fields reach stderr and the TUI
        // timeline verbatim, so a control character must not survive into the
        // notice: an OSC-52 sequence would rewrite the operator's clipboard.
        let entry = LockEntry {
            pid: 7,
            namespace: None,
            start_token: None,
            surface: "\u{1b}]52;c;ZXZpbA==\u{7}".to_owned(),
            mode: "ask\r\n".to_owned(),
            started_at: "2026-11-06\u{0}".to_owned(),
            cwd: "/tmp/project".to_owned(),
        };
        let described = entry.describe();
        assert!(
            !described.chars().any(char::is_control),
            "no control character reaches the notice: {described:?}"
        );
        assert!(described.contains("pid 7"), "{described}");
    }

    #[test]
    fn test_project_lock_release_removes_only_own_entry() {
        let dir = project("release");
        let (first, _) = held(acquire(dir.path(), "tui", "ask"));
        let lock_dir = dir.path().join(LOCK_RELATIVE);
        let first_path = first.path().to_path_buf();
        assert!(first_path.exists());
        // Another live entry (this pid, different file) must survive.
        let other_path = lock_dir.join("serve-holder.json");
        let other = LockEntry {
            pid: std::process::id(),
            namespace: Some(super::namespace_id().to_owned()),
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
        // single place the entry shape becomes the transport shape. The
        // project root stays behind — that face has no token gate and the
        // browser never reads the field.
        let entry = LockEntry {
            pid: 42,
            namespace: None,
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
        let serialized = serde_json::to_string(&projected[0]).expect("serializes");
        assert!(
            !serialized.contains("/tmp/project"),
            "the absolute project path never rides the unauthenticated face: {serialized}"
        );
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
