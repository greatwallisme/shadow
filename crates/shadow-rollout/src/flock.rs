//! The crate's single `flock` discipline: one guard, one SAFETY note, two
//! constructors. The session append face locks a creatable session file;
//! the history face locks the root directory (a rename that swaps a locked
//! FILE's inode would strand the lock on the dead inode — the directory
//! inode is stable). Lock POLICY (hard error vs best-effort degrade) lives
//! at the call sites, not here.

use std::io;
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
use std::path::Path;
// `fs` is only touched by the unix implementation (the Windows face is a
// no-op struct), so it is gated with the code that uses it.
#[cfg(unix)]
use std::fs;

/// An exclusive advisory lock held on an open file or directory for the
/// duration of a read→write critical section.
#[cfg(unix)]
pub(crate) struct FlockGuard(fs::File);

#[cfg(unix)]
impl FlockGuard {
    /// Takes the exclusive flock on an already-open `file`. A refusal is a
    /// hard error — the caller decides whether to degrade.
    ///
    /// # Errors
    ///
    /// Returns the OS error when `flock(LOCK_EX)` fails (e.g. a filesystem
    /// without working flock).
    pub(crate) fn acquire(file: fs::File) -> io::Result<Self> {
        // SAFETY: `flock` takes a raw fd from an owned File; the fd is valid
        // for the lifetime of `file` and this is a plain syscall with no
        // pointer arguments.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(file))
    }

    /// Opens `path` without creating and locks it. The target may be a
    /// directory.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error from the open or the lock.
    pub(crate) fn lock_existing(path: &Path) -> io::Result<Self> {
        Self::acquire(fs::File::open(path)?)
    }

    /// Opens `path` with create semantics and locks it (the session append
    /// critical section; the create is why callers validate the session id
    /// and refuse unknown ones BEFORE taking this lock).
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error from the open or the lock.
    pub(crate) fn lock_creatable(path: &Path) -> io::Result<Self> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        Self::acquire(file)
    }
}

#[cfg(unix)]
impl Drop for FlockGuard {
    fn drop(&mut self) {
        // LOCK_UN is best-effort: the OS releases the lock when the fd
        // closes anyway. SAFETY: `flock` takes a raw fd from an owned File;
        // the fd is valid for the lifetime of `self.0` and the syscall has
        // no pointer arguments.
        let _ = unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// No-op guard on platforms without flock (Windows): same-process writers
/// are serialized by `SessionStore`'s in-process append mutex, and the
/// history rewrite carries the same recorded cross-process limitation.
#[cfg(not(unix))]
pub(crate) struct FlockGuard;

/// No-op: no flock on this platform.
///
/// Only `lock_creatable` exists here. The unix twin also has
/// `lock_existing`, but its sole caller (`history::lock_history_best_effort`)
/// is itself `cfg(unix)` — carrying a Windows no-op that nothing calls made
/// the symbol dead code on the only platform it compiled for.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the unix face returns io::Result and call sites are shared; a plain Self here would split them"
)]
impl FlockGuard {
    /// No-op: no flock on this platform.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub(crate) fn lock_creatable(_path: &Path) -> io::Result<Self> {
        Ok(Self)
    }
}
