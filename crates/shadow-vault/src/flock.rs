//! Directory advisory lock around the persist swap section. The lock rides
//! the DIRECTORY, never the vault file: persist swaps the file's inode via
//! rename, and a file lock would strand on the dead inode (the rollout
//! crate's flock discipline, mirrored here).

#[cfg(unix)]
use std::os::unix::io::AsRawFd;
#[cfg(unix)]
use std::{fs, io, path::Path};
#[cfg(not(unix))]
use std::{io, path::Path};

/// Exclusive advisory lock on the vault's parent directory for the duration
/// of one persist (temp write + rename).
#[cfg(unix)]
pub(crate) struct DirLock(
    #[expect(dead_code, reason = "held for its Drop: the flock dies with the fd")] fs::File,
);

#[cfg(unix)]
impl DirLock {
    /// Opens `dir` and takes the exclusive flock.
    ///
    /// # Errors
    ///
    /// Returns the OS error when opening the directory or `flock(LOCK_EX)`
    /// fails (e.g. a filesystem without working flock).
    pub(crate) fn acquire(dir: &Path) -> io::Result<Self> {
        let file = fs::File::open(dir)?;
        // SAFETY: `flock` takes a raw fd from an owned File; the fd is valid
        // for the lifetime of `file` and this is a plain syscall with no
        // pointer arguments.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(file))
    }
}

/// Windows has no flock; the temp+rename swap alone guards frame integrity.
#[cfg(not(unix))]
pub(crate) struct DirLock;

#[cfg(not(unix))]
impl DirLock {
    /// No-op lock acquisition on platforms without flock.
    ///
    /// # Errors
    ///
    /// Never.
    pub(crate) fn acquire(_dir: &Path) -> io::Result<Self> {
        Ok(Self)
    }
}
