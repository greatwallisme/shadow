//! File-system seam for the checkpoint engine (contract 193).
//!
//! Every engine file operation dispatches through [`CheckpointFs`]:
//! production wires [`RealFs`], failure-injection and fixed-clock tests
//! bind a stand-in (the 179 RestoreReader precedent). The platform split
//! lives ONLY in the accessors at the bottom of this file — unix carries
//! the full permission word, windows the single read-only bit projected
//! into the same `u32`; the engine logic above stays platform-neutral.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
// The unix hardlink probe reads `nlink` and the permission accessors use
// `PermissionsExt` — the imports ride the same cfg as their only users.
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

/// The engine's view of one file's stat: size, mtime and the captured
/// permission word. A plain record (not `std::fs::Metadata`) so seam
/// stand-ins can fabricate fixed-clock fingerprints for tests.
#[derive(Debug, Clone, Copy)]
pub struct FileStat {
    /// Length in bytes.
    pub size: u64,
    /// The last-modification time.
    pub mtime: SystemTime,
    /// The captured permission word ([`mode_of`] projection).
    pub mode: u32,
}

/// One pool entry as the sweep face sees it (contract 193 cleanup): the
/// file name plus its mtime and size in bytes.
#[derive(Debug, Clone)]
pub struct PoolEntry {
    /// The file name inside the pool directory.
    pub name: String,
    /// The last-modification time.
    pub mtime: SystemTime,
    /// Length in bytes.
    pub size: u64,
}

/// The engine's file-system boundary (contract 193 injection seam).
pub trait CheckpointFs: Send + Sync + std::fmt::Debug {
    /// Followed stat for size / mtime / mode probes.
    ///
    /// # Errors
    ///
    /// Propagates [`std::fs::metadata`]'s IO errors verbatim (NotFound
    /// included — the absent-marker arms match on it).
    fn stat(&self, path: &Path) -> io::Result<FileStat>;

    /// Reads the whole file.
    ///
    /// # Errors
    ///
    /// Propagates [`std::fs::read`]'s IO errors verbatim.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;

    /// True only for a regular file that is not a symlink and (unix) not a
    /// hardlink — the capture/restore safety probe (CC v2.1.216 skip rule).
    /// A missing path is `false`; the absent-marker logic checks
    /// [`CheckpointFs::stat`] separately.
    fn is_trackable_file(&self, path: &Path) -> bool;

    /// Writes the blob `{dir}/{hash}` atomically (tmp + rename), so two
    /// writers racing the same content converge on one identical file.
    ///
    /// # Errors
    ///
    /// Propagates IO errors when the tmp write or rename fails.
    fn write_blob(&self, dir: &Path, hash: &str, bytes: &[u8]) -> io::Result<()>;

    /// True when the blob exists.
    fn blob_exists(&self, dir: &Path, hash: &str) -> bool;

    /// Copies the blob `{dir}/{hash}` to `dest` (creating `dest` fresh or
    /// overwriting it).
    ///
    /// # Errors
    ///
    /// Propagates IO errors when the blob is missing or the copy fails.
    fn copy_blob(&self, dir: &Path, hash: &str, dest: &Path) -> io::Result<()>;

    /// Deletes a file (the witnessed-birth rewind arm).
    ///
    /// # Errors
    ///
    /// Propagates IO errors verbatim.
    fn remove_file(&self, path: &Path) -> io::Result<()>;

    /// Lists the pool directory's regular-file entries (contract 193
    /// cleanup). A missing directory yields an empty list — the sweep is a
    /// no-op there, never an error.
    fn list_pool(&self, dir: &Path) -> Vec<PoolEntry>;

    /// Deletes the pool file `{dir}/{name}` (the sweep face; the sweep only
    /// ever targets entries it listed from the same directory).
    ///
    /// # Errors
    ///
    /// Propagates IO errors verbatim.
    fn remove_blob(&self, dir: &Path, name: &str) -> io::Result<()>;

    /// Creates `path` and every missing parent.
    ///
    /// # Errors
    ///
    /// Propagates IO errors verbatim.
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;

    /// Restores the captured permission word.
    ///
    /// # Errors
    ///
    /// Propagates IO errors from the chmod face.
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()>;
}

/// The production seam binding: plain `std::fs`.
#[derive(Debug)]
pub struct RealFs;

impl CheckpointFs for RealFs {
    fn stat(&self, path: &Path) -> io::Result<FileStat> {
        // lstat, not stat (batch 4c2, third-party review FH-12): a DANGLING
        // symlink's following stat errors NotFound, which the backup face's
        // create-file arm misreads as "the path never existed" — an absent
        // marker where the truth is "the entry exists but is not
        // trackable". The trackable universe is regular files, where lstat
        // and stat agree byte-for-byte; every symlink shape now reaches
        // `is_trackable_file` and classifies `NotTrackable`.
        let metadata = std::fs::symlink_metadata(path)?;
        Ok(FileStat {
            size: metadata.len(),
            mtime: metadata.modified()?,
            mode: mode_of(&metadata),
        })
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn is_trackable_file(&self, path: &Path) -> bool {
        is_trackable_file_impl(path)
    }

    fn write_blob(&self, dir: &Path, hash: &str, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write as _;
        std::fs::create_dir_all(dir)?;
        let dest = blob_path(dir, hash);
        // The length check IS the fast path's integrity gate (third-party
        // review 2026-10-05, filehistory FH-5): the former bare
        // `dest.exists()` blindly trusted whatever occupied the name — a
        // zero-length or truncated leftover (a crashed writer, a lost
        // temp-file rename) read back as an empty backup and the
        // write-before-edit safety net silently did nothing. The
        // content-addressed name + agreeing length means the bytes are the
        // bytes (a same-length collision is SHA-level impossible); anything
        // else is rewritten below.
        let intact = |path: &Path| {
            std::fs::metadata(path).is_ok_and(|meta| meta.len() == bytes.len() as u64)
        };
        if intact(&dest) {
            return Ok(());
        }
        let tmp = dir.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            hash.get(..16).unwrap_or(hash)
        ));
        // Write + fsync BEFORE the rename: the blob pool is the
        // write-before-edit backup store — a torn blob discovered at
        // restore time is exactly the loss this pool exists to prevent
        // (the same discipline the session sidecar's atomic writer pins).
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // A concurrent writer may have renamed its own copy first; either
        // way `{hash}` now holds the same content, so an AlreadyExists /
        // lost race on rename is success (intact, per the gate above).
        if std::fs::rename(&tmp, &dest).is_ok() {
            return Ok(());
        }
        let _unused = std::fs::remove_file(&tmp);
        if intact(&dest) {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "concurrent blob write raced for {hash}"
            )))
        }
    }

    fn blob_exists(&self, dir: &Path, hash: &str) -> bool {
        blob_path(dir, hash).exists()
    }

    fn copy_blob(&self, dir: &Path, hash: &str, dest: &Path) -> io::Result<()> {
        std::fs::copy(blob_path(dir, hash), dest).map(|_| ())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn list_pool(&self, dir: &Path) -> Vec<PoolEntry> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let metadata = entry.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                Some(PoolEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    mtime: metadata.modified().ok()?,
                    size: metadata.len(),
                })
            })
            .collect()
    }

    fn remove_blob(&self, dir: &Path, name: &str) -> io::Result<()> {
        std::fs::remove_file(dir.join(name))
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        apply_mode(path, mode)
    }
}

/// The blob file name for a content hash (lowercase hex, flat directory —
/// contract 193: no per-session subdirectories, fork/resume-derived
/// session ids restore through the same project pool).
#[must_use]
pub fn blob_path(dir: &Path, hash: &str) -> PathBuf {
    dir.join(hash)
}

/// True for a 64-char lowercase-hex file name — the pool-entry naming
/// grammar, living beside [`blob_path`] as its read-side twin (2026-10-03
/// review F-16: one home for the naming rule, so no face hand-rolls a
/// drifting copy). Only entries this shape are sweep candidates;
/// subdirectories and anything else in the pool directory are untouchable
/// user data as far as the cleanup face is concerned.
#[must_use]
pub fn is_blob_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Captures the permission word of `metadata` — the capture face of the
/// permission accessor pair (unix: full bits; windows: the read-only bit
/// projected onto 0o444/0o644).
#[must_use]
pub fn mode_of(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(windows)]
    {
        if metadata.permissions().readonly() {
            0o444
        } else {
            0o644
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _unused = metadata;
        0o644
    }
}

/// Restores the captured permission word — the restore face of the
/// permission accessor pair, symmetric with [`mode_of`].
///
/// # Errors
///
/// Propagates IO errors from the chmod face.
pub fn apply_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let permissions = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(path, permissions)
    }
    #[cfg(windows)]
    {
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_readonly(mode & 0o222 == 0);
        std::fs::set_permissions(path, permissions)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _unused = (path, mode);
        Ok(())
    }
}

/// The trackable-file probe: a regular file that is not a symlink and
/// (unix) not a hardlink. This is the second face of the platform
/// accessor family — the skip rules read platform metadata only here.
fn is_trackable_file_impl(path: &Path) -> bool {
    let Ok(link) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if link.file_type().is_symlink() {
        return false;
    }
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        // A hardlink aliases bytes another name owns: restoring over one
        // path would silently rewrite its siblings (CC v2.1.216 skip rule).
        metadata.nlink() <= 1
    }
    #[cfg(not(unix))]
    {
        true
    }
}
