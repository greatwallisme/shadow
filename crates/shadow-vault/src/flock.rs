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
/// of one persist (temp write + rename); the same fd also fsyncs the
/// directory after the rename so the swap itself is durable.
#[cfg(unix)]
pub(crate) struct DirLock(fs::File);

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

    /// fsyncs the directory after the rename: without this the confirmed
    /// swap can silently roll back to the previous frame on a power loss.
    ///
    /// # Errors
    ///
    /// Returns the OS error from the directory fsync.
    pub(crate) fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// Windows has no flock; the temp+rename swap alone guards frame integrity.
#[cfg(not(unix))]
pub(crate) struct DirLock;

// The signatures mirror the unix face exactly (callers are shared), so the
// no-op bodies trip `unnecessary_wraps` / `unused_self` on this platform only.
// Keeping the signatures is the point: the alternative is a `cfg` at every
// call site. Both expectations are scoped to this impl.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the unix face returns io::Result and shares these signatures; a different return type here would split every caller"
)]
impl DirLock {
    /// No-op lock acquisition on platforms without flock.
    ///
    /// # Errors
    ///
    /// Never.
    pub(crate) fn acquire(_dir: &Path) -> io::Result<Self> {
        Ok(Self)
    }

    /// No-op directory sync on platforms without flock.
    ///
    /// # Errors
    ///
    /// Never.
    #[expect(
        clippy::unused_self,
        reason = "the unix face reads self for the real fsync; the receiver is kept so call sites are identical on both platforms"
    )]
    pub(crate) fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}
