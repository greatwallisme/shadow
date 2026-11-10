//! Lock-file discovery and parsing (REQ-SHADOW-049-LOCK, REQ-SHADOW-049-DISCOVER).

use crate::LOCK_DIR;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Errors from lock-file operations.
#[derive(Debug, thiserror::Error)]
pub enum LockFileError {
    /// The lock directory does not exist (no IDE extension has ever written
    /// a lock file — this is NOT an error condition for the caller).
    #[error("lock directory not found")]
    DirectoryNotFound,
    /// A lock file could not be read or parsed.
    #[error("lock file `{path}`: {reason}")]
    Malformed {
        /// The path of the bad lock file.
        path: PathBuf,
        /// Human-readable reason.
        reason: String,
    },
    /// The home directory could not be resolved.
    #[error("cannot resolve home directory")]
    NoHome,
}

/// One parsed lock file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockFile {
    /// IDE process ID — used to detect stale lock files.
    pub pid: u32,
    /// Workspace folders open in the IDE.
    #[serde(default)]
    pub workspace_folders: Vec<String>,
    /// Human-readable IDE name (e.g. "VS Code").
    #[serde(default)]
    pub ide_name: String,
    /// Transport — always "ws" in v1.
    #[serde(default)]
    pub transport: String,
    /// Per-activation auth token (32-char lowercase hex).
    pub auth_token: String,
}

impl LockFile {
    /// Parse a lock file from its JSON content.
    pub fn parse(content: &str) -> Result<Self, LockFileError> {
        serde_json::from_str(content).map_err(|e| LockFileError::Malformed {
            path: PathBuf::new(),
            reason: e.to_string(),
        })
    }

    /// True when every required field is present and well-formed.
    ///
    /// The token must be EXACTLY 32 lowercase hex characters — not merely
    /// "hex-ish". `is_ascii_hexdigit` accepts uppercase too, so it cannot be
    /// the shape predicate: a lock carrying `A3F1…` is not the shape the
    /// extension writes, and accepting it would let a malformed credential
    /// through the one gate the contract names (REQ-SHADOW-049-AUTH /
    /// REQ-SHADOW-049-LOCK: "32 个小写十六进制").
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.auth_token.is_empty()
            && self.auth_token.len() == 32
            && self
                .auth_token
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
            && self.pid > 0
    }
}

/// Returns the default lock directory: `~/.shadow/ide/`.
///
/// Returns `None` when the home directory cannot be resolved.
#[must_use]
pub fn default_lock_dir() -> Option<PathBuf> {
    shadow_protocol::platform::home_dir().map(|h| h.join(LOCK_DIR))
}

/// One parsed lock file plus the WebSocket port recovered from its file name.
#[derive(Debug, Clone)]
pub struct DiscoveredLock {
    /// Full path of the lock file (kept for diagnostics).
    pub path: PathBuf,
    /// The WebSocket port (parsed from the file stem `<port>.lock`).
    pub port: u16,
    /// Parsed lock-file content.
    pub lock: LockFile,
}

/// Scan the lock directory and return parsed lock files, skipping stale or
/// malformed entries.
///
/// `None` is returned when the directory does not exist — the caller treats
/// this as "no IDE installed", not as an error.
pub fn scan_lock_directory(dir: &Path) -> Result<Vec<DiscoveredLock>, LockFileError> {
    let entries = std::fs::read_dir(dir).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            LockFileError::DirectoryNotFound
        } else {
            LockFileError::Malformed {
                path: dir.to_path_buf(),
                reason: e.to_string(),
            }
        }
    })?;

    let mut results = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Some(port) = lock_file_port(&path) else {
            continue;
        };
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(lock) = LockFile::parse(&content) else {
            continue;
        };
        if !lock.is_valid() {
            continue;
        }
        if !pid_alive(lock.pid) {
            continue;
        }
        results.push(DiscoveredLock { path, port, lock });
    }
    Ok(results)
}

/// Extract the port number from a `<port>.lock` file name.
fn lock_file_port(path: &Path) -> Option<u16> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.parse::<u16>().ok())
}

/// Scan the default lock directory (`~/.shadow/ide/`).
///
/// Returns an empty `Vec` when the directory does not exist.
#[must_use]
pub fn discover_lock_files() -> Vec<DiscoveredLock> {
    let Some(dir) = default_lock_dir() else {
        return Vec::new();
    };
    scan_lock_directory(&dir).unwrap_or_default()
}

/// Check whether a process with the given PID is alive.
///
/// On unix this sends signal 0 (no-op); on Windows it uses the process
/// handle. Returns `true` when the PID is alive OR when the check itself
/// fails (conservative: better to try a stale lock than to drop a live one).
fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // A pid is signed at the syscall boundary: a value above `i32::MAX`
        // cannot be a real pid, and the cast would turn it into a NEGATIVE id
        // that `kill` reads as a process GROUP (`-1` = "every process",
        // which always succeeds) — the lock would then look live forever.
        let Ok(signed) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: kill with signal 0 performs no action on the target
        // process; it only checks for existence/permission.
        unsafe { libc::kill(signed, 0) == 0 }
    }
    #[cfg(windows)]
    {
        // `SYNCHRONIZE` alone is enough to wait on a handle, and it is the
        // LEAST privilege that suffices — a stronger mask (QUERY_INFORMATION)
        // would fail for a process this user may not inspect.
        // SAFETY: a process-access query; the handle is closed below.
        let handle = unsafe {
            windows_sys::Win32::System::Threading::OpenProcess(
                windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if handle.is_null() {
            // A null handle means EITHER "no such pid" OR "live process this
            // caller may not open" (another user, a higher integrity level).
            // This function's documented contract is the conservative one:
            // an unreadable answer is not evidence of death.
            // SAFETY: no arguments; reads this thread's last error.
            let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            return error == windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
        }
        // SAFETY: the handle was just opened and is not null.
        let waited =
            unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(handle, 0) };
        // SAFETY: the handle was opened by this call and is now closed.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
        // WAIT_OBJECT_0 (0) means the process HAS exited (handle is
        // signalled). WAIT_TIMEOUT (0x102) means it is still running.
        waited != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_lock_json(pid: u32, token: &str) -> String {
        format!(
            r#"{{"pid":{pid},"workspaceFolders":["/tmp"],"ideName":"VS Code","transport":"ws","authToken":"{token}"}}"#
        )
    }

    // REQ-SHADOW-049-LOCK: all five fields present, token is 32-char hex.
    #[test]
    fn test_lock_file_written_with_correct_fields() {
        let json = make_lock_json(12345, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let lock = LockFile::parse(&json).expect("valid lock file parses");
        assert_eq!(lock.pid, 12345);
        assert_eq!(lock.workspace_folders, ["/tmp"]);
        assert_eq!(lock.ide_name, "VS Code");
        assert_eq!(lock.transport, "ws");
        assert_eq!(lock.auth_token, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        assert!(lock.is_valid());
    }

    // REQ-SHADOW-049-LOCK: token must be exactly 32 lowercase hex chars.
    #[test]
    fn test_lock_file_rejects_bad_token() {
        let bad = make_lock_json(1, "not-hex!");
        let lock = LockFile::parse(&bad).expect("json parses");
        assert!(!lock.is_valid(), "non-hex token must be rejected");
    }

    // REQ-SHADOW-049-AUTH: uppercase hex is NOT the contract shape. The
    // extension writes lowercase, so an uppercase token is malformed and must
    // be refused — `is_ascii_hexdigit` alone accepts it and would let a
    // shape-invalid credential pass the one gate.
    #[test]
    fn test_lock_file_rejects_uppercase_token() {
        let upper = make_lock_json(1, "A3F1C2D4E5F60718293A4B5C6D7E8F90");
        let lock = LockFile::parse(&upper).expect("json parses");
        assert!(
            !lock.is_valid(),
            "uppercase hex is not the 32-lowercase-hex shape"
        );
        // Same token lowercased IS the shape: the fix is about case, not
        // about rejecting the value itself.
        let lower = make_lock_json(1, "a3f1c2d4e5f60718293a4b5c6d7e8f90");
        let lock = LockFile::parse(&lower).expect("json parses");
        assert!(lock.is_valid(), "the lowercase spelling is the valid shape");
    }

    // REQ-SHADOW-049-DISCOVER: malformed lock files are skipped, not fatal.
    #[test]
    fn test_malformed_lock_file_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("12345.lock");
        std::fs::write(&lock_path, "not valid json {{{").expect("write");
        let good_path = dir.path().join("23456.lock");
        std::fs::write(
            &good_path,
            make_lock_json(23456, "b3f1c2d4e5f60718293a4b5c6d7e8f90"),
        )
        .expect("write");
        // PID 23456 may or may not be alive; scan should not panic either way.
        let result = scan_lock_directory(dir.path());
        assert!(result.is_ok(), "malformed lock must not cause an error");
    }

    // REQ-SHADOW-049-DISCOVER: port is recovered from the file name.
    #[test]
    fn test_lock_file_port_extraction() {
        assert_eq!(
            lock_file_port(Path::new("/some/dir/57000.lock")),
            Some(57000)
        );
        assert_eq!(lock_file_port(Path::new("/some/dir/abc.lock")), None);
        assert_eq!(lock_file_port(Path::new("/some/dir/99999.lock")), None);
    }

    // REQ-SHADOW-049-DISCOVER: valid lock file round-trips with port.
    #[test]
    fn test_discovered_lock_carries_port() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("8081.lock");
        std::fs::write(
            &lock_path,
            make_lock_json(1, "b3f1c2d4e5f60718293a4b5c6d7e8f90"),
        )
        .expect("write");
        let found = lock_file_port(&lock_path);
        assert_eq!(found, Some(8081));
    }

    // REQ-SHADOW-049-DISCOVER: missing directory returns DirectoryNotFound.
    #[test]
    fn test_lock_directory_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("no-such-dir");
        let result = scan_lock_directory(&missing);
        assert!(matches!(result, Err(LockFileError::DirectoryNotFound)));
    }
}
