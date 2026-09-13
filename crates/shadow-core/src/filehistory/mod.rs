//! File checkpointing engine (contract 193): the shadow-core submodule
//! backing per-turn file snapshots, write-before-edit backups and the
//! file half of `/rewind`.
//!
//! Shape (contract 193 decisions):
//! - Content-addressed blob store under the shadow home
//!   (`~/.shadow/file-history/{sha256}`), flat and global — a fork- or
//!   resume-derived session id restores through the same pool, identical
//!   content is stored once.
//! - Per-turn snapshot: before each turn's `UserPrompt` line the host
//!   appends one `FileCheckpoint { source: "turn" }` carrying every
//!   tracked path's `{path, hash, mode}`.
//! - Write-before-edit backup: the edit / write / apply_patch tools call
//!   [`FileHistory::backup_before_write`] immediately before their disk
//!   write; the call is fail-open (an IO failure logs and proceeds — the
//!   backup is a safety net, not a gate).
//! - Restore safety: the host appends a `FileCheckpoint { source:
//!   "restore" }` before any restore (the rewind itself is reversible),
//!   then [`FileHistory::restore`] walks the target entries with the
//!   witnessed-birth deletion rule and per-path skip accounting.
//!
//! Tracked state is a session-scoped fact with no independent store: it is
//! the union of the session's `FileCheckpoint` events, rebuilt by
//! [`FileHistory::adopt_stream`] on resume/fork (003 append-only single
//! source). All file IO dispatches through the [`CheckpointFs`] seam.

mod fs;
mod restore;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use sha2::Digest as _;
use shadow_protocol::{
    Event, EventKind, FILE_CHECKPOINT_SOURCE_RESTORE, FILE_CHECKPOINT_SOURCE_TURN,
    FileCheckpointEntry,
};
use std::fmt::Write as _;

pub use fs::{CheckpointFs, FileStat, RealFs, apply_mode, blob_path, mode_of};
pub use restore::{RestoreReport, SkipReason, skip_labels};

/// The SHA-256 content hash of `bytes`, lowercase hex (the blob key).
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    let digest = sha2::Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        // 64 iterations; a table would be noise for a per-write cold path.
        let _unused = write!(hex, "{byte:02x}");
    }
    hex
}

/// The latest observed state of one tracked path. `hash: None` is the
/// absent marker (the path did not exist at the last observation — the
/// witnessed-birth deletion rule reads it). `size` / `mtime` power the
/// fingerprint shortcut; a rebuilt-from-stream entry carries the epoch
/// values, which simply disables the shortcut until the next observation
/// (the shortcut requires a strictly-earlier mtime, and no clock reads
/// before the epoch).
#[derive(Debug, Clone)]
struct Tracked {
    size: u64,
    mtime: SystemTime,
    hash: Option<String>,
    mode: Option<u32>,
}

/// The outcome of one [`FileHistory::backup_before_write`] call — the
/// test-observable face of the fail-open contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupOutcome {
    /// The pre-write content landed as a blob and the path's fingerprint
    /// advanced.
    Recorded,
    /// The current content is already the recorded hash (or the mtime
    /// fingerprint proved it unchanged) — no new blob.
    Unchanged,
    /// The path did not exist: it entered tracking as an absent marker,
    /// no blob (the create-file arm, CC's `createBackup: null`).
    Absent,
    /// The path exists but is not a trackable regular file (symlink /
    /// hardlink / directory / other): skipped, untracked.
    NotTrackable,
}

/// The checkpoint engine. Shared as `Arc` between the tool context (the
/// write-before-edit backup single point) and the host faces (turn
/// snapshots, restore); interior state sits behind one short-critical
/// section [`Mutex`] with no await inside.
pub struct FileHistory {
    root: PathBuf,
    cwd: PathBuf,
    fs: Arc<dyn CheckpointFs>,
    state: Mutex<BTreeMap<String, Tracked>>,
}

impl std::fmt::Debug for FileHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The tracked paths themselves are session bookkeeping, but their
        // count is not sensitive; contents and blob bytes never enter.
        let count = self.state.lock().map_or(0, |state| state.len());
        f.debug_struct("FileHistory")
            .field("root", &self.root)
            .field("cwd", &self.cwd)
            .field("tracked_paths", &count)
            .finish_non_exhaustive()
    }
}

impl FileHistory {
    /// Builds the engine over the blob directory `root` (the shadow
    /// home's `file-history` dir) and the workspace root `cwd` (the
    /// relativization anchor).
    #[must_use]
    pub fn new(root: PathBuf, cwd: PathBuf) -> Self {
        Self::with_fs(root, cwd, Arc::new(RealFs))
    }

    /// [`Self::new`] with an injected file-system seam (failure and
    /// fixed-clock stand-ins).
    #[must_use]
    pub fn with_fs(root: PathBuf, cwd: PathBuf, fs: Arc<dyn CheckpointFs>) -> Self {
        Self {
            root,
            cwd,
            fs,
            state: Mutex::new(BTreeMap::new()),
        }
    }

    /// The blob directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The number of tracked paths (test-observability face).
    #[must_use]
    pub fn tracked_count(&self) -> usize {
        self.state.lock().map_or(0, |state| state.len())
    }

    /// Maps a tool-facing absolute path to its stored form: cwd-relative
    /// with forward slashes inside the workspace, verbatim outside it
    /// (contract 193 path discipline).
    #[must_use]
    pub fn storage_path(&self, abs: &Path) -> String {
        match abs.strip_prefix(&self.cwd) {
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => abs.to_string_lossy().to_string(),
        }
    }

    /// Resolves a stored path back to its tool-facing form.
    #[must_use]
    pub fn resolve_path(&self, stored: &str) -> PathBuf {
        let candidate = Path::new(stored);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.cwd.join(stored)
        }
    }

    /// The write-before-edit backup (contract 193, fail-open): captures
    /// the current content as a blob BEFORE the caller overwrites the
    /// path. The caller logs an `Err` and proceeds — this is a safety
    /// net, never a gate.
    ///
    /// # Errors
    ///
    /// Returns IO errors from the stat / read / blob-write faces; the
    /// write tool treats every one as fail-open.
    pub fn backup_before_write(&self, abs_path: &Path) -> io::Result<BackupOutcome> {
        let stored = self.storage_path(abs_path);
        let stat = match self.fs.stat(abs_path) {
            // The create-file arm: track the path as absent, no blob (the
            // rewind may later delete what this session witnesses being
            // born — but only if a LATER snapshot sees it exist).
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return self.track_absent(&stored).map(|()| BackupOutcome::Absent);
            }
            Err(error) => return Err(error),
            Ok(stat) => stat,
        };
        if !self.fs.is_trackable_file(abs_path) {
            return Ok(BackupOutcome::NotTrackable);
        }
        let size = stat.size;
        let mtime = stat.mtime;
        let mode = stat.mode;
        // mtime STRICTLY earlier than the recorded fingerprint and the
        // same size: the file cannot have changed since the observation,
        // reuse the recorded hash without a read. (Equal-or-newer mtime
        // falls through to the content compare — the same-size same-tick
        // rewrite case.)
        let shortcut = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.get(&stored).cloned())
            .is_some_and(|previous| {
                previous.hash.is_some() && previous.size == size && mtime < previous.mtime
            });
        if shortcut {
            return Ok(BackupOutcome::Unchanged);
        }
        let bytes = self.fs.read(abs_path)?;
        let hash = content_hash(&bytes);
        let unchanged = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.get(&stored).and_then(|tracked| tracked.hash.clone()))
            .is_some_and(|recorded| recorded == hash);
        if unchanged {
            // Same content as the recorded observation: refresh the
            // fingerprint (mtime moved) without a second blob.
            return self
                .track(&stored, size, mtime, Some(hash), Some(mode))
                .map(|()| BackupOutcome::Unchanged);
        }
        self.fs.write_blob(&self.root, &hash, &bytes)?;
        self.track(&stored, size, mtime, Some(hash), Some(mode))
            .map(|()| BackupOutcome::Recorded)
    }

    /// Snapshots every tracked path (best-effort per path): the per-turn
    /// mapping the session carries. A path that vanished becomes an
    /// absent marker; a stat / read failure keeps the previous entry
    /// verbatim (fail-open, the snapshot is the recoverability net).
    ///
    /// Every recorded hash is guaranteed to have its blob on disk by the
    /// time the mapping is returned — the picker's restore depends on it.
    #[must_use]
    pub fn snapshot_files(&self) -> Vec<FileCheckpointEntry> {
        let stored_keys: Vec<String> = self
            .state
            .lock()
            .map(|state| state.keys().cloned().collect())
            .unwrap_or_default();
        let mut entries = Vec::with_capacity(stored_keys.len());
        for stored in stored_keys {
            let abs = self.resolve_path(&stored);
            let entry = match self.fs.stat(&abs) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let _unused = self.track_absent(&stored);
                    FileCheckpointEntry {
                        path: stored.clone(),
                        hash: None,
                        mode: None,
                    }
                }
                Err(_) => self.previous_entry(&stored),
                Ok(_) if !self.fs.is_trackable_file(&abs) => {
                    // A path that turned into a symlink / hardlink keeps
                    // its previous entry; the restore side re-probes and
                    // skips non-regular paths anyway.
                    self.previous_entry(&stored)
                }
                Ok(stat) => self.snapshot_existing(&stored, &abs, &stat),
            };
            entries.push(entry);
        }
        entries
    }

    /// Builds the session event for a snapshot (`source` is the
    /// `FILE_CHECKPOINT_SOURCE_*` single source). The host appends this
    /// through `SessionStore::append_batch` — the single-event `append`
    /// path skips the version downgrade discipline (192 lesson), and this
    /// kind is v15 vocabulary.
    #[must_use]
    pub fn snapshot_event(&self, turn_id: &str, ts: DateTime<Utc>, source: &'static str) -> Event {
        debug_assert!(
            source == FILE_CHECKPOINT_SOURCE_TURN || source == FILE_CHECKPOINT_SOURCE_RESTORE
        );
        Event {
            seq: 0,
            ts,
            turn_id: turn_id.to_owned(),
            kind: EventKind::FileCheckpoint {
                source: source.to_owned(),
                files: self.snapshot_files(),
            },
            origin: None,
        }
    }

    /// Rebuilds tracked state from a session event stream (resume / fork
    /// seed): every `FileCheckpoint` line's entries fold in append order,
    /// last writer wins per path. Fingerprint values from the wire are
    /// epoch sentinels — they disable the mtime shortcut until the next
    /// observation, never a wrong one (the shortcut requires a
    /// strictly-earlier mtime and no clock reads before the epoch).
    pub fn adopt_stream(&self, events: &[Event]) {
        for event in events {
            let EventKind::FileCheckpoint { files, .. } = &event.kind else {
                continue;
            };
            for entry in files {
                let tracked = Tracked {
                    size: 0,
                    mtime: SystemTime::UNIX_EPOCH,
                    hash: entry.hash.clone(),
                    mode: entry.mode,
                };
                if let Ok(mut state) = self.state.lock() {
                    state.insert(entry.path.clone(), tracked);
                }
            }
        }
    }

    /// The target entries for a rewind to the checkpoint at `target_seq`,
    /// plus the witnessed-birth set (paths any LATER snapshot saw exist)
    /// — the exact pair [`FileHistory::restore`] consumes. `facts` is the
    /// session's checkpoint projection in append order (seq + entries);
    /// the checkpoint at `target_seq` itself contributes only its own
    /// entries. The witnessed-birth rule's SINGLE SOURCE — the event and
    /// projection faces both funnel through here.
    #[must_use]
    pub fn rewind_plan_from_facts<'a, I>(
        facts: I,
        target_seq: u64,
    ) -> (Vec<FileCheckpointEntry>, HashSet<String>)
    where
        I: IntoIterator<Item = (u64, &'a [FileCheckpointEntry])>,
    {
        let mut target = Vec::new();
        let mut witnessed = HashSet::new();
        for (seq, files) in facts {
            if seq < target_seq {
                continue;
            }
            if seq == target_seq {
                target.extend_from_slice(files);
                continue;
            }
            for entry in files {
                if entry.hash.is_some() {
                    witnessed.insert(entry.path.clone());
                }
            }
        }
        (target, witnessed)
    }

    /// [`Self::rewind_plan_from_facts`] over a raw event stream.
    #[must_use]
    pub fn rewind_plan(
        events: &[Event],
        target_seq: u64,
    ) -> (Vec<FileCheckpointEntry>, HashSet<String>) {
        Self::rewind_plan_from_facts(
            events.iter().filter_map(|event| match &event.kind {
                EventKind::FileCheckpoint { files, .. } => Some((event.seq, files.as_slice())),
                _ => None,
            }),
            target_seq,
        )
    }

    // -- internals --------------------------------------------------------

    /// Snapshots one existing, trackable path: the fingerprint shortcut
    /// first, then the content compare / blob write.
    fn snapshot_existing(&self, stored: &str, abs: &Path, stat: &FileStat) -> FileCheckpointEntry {
        let size = stat.size;
        let mtime = stat.mtime;
        let mode = stat.mode;
        let previous = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.get(stored).cloned());
        if let Some(previous) = previous
            && previous.hash.is_some()
            && previous.size == size
            && mtime < previous.mtime
        {
            let hash = previous.hash.clone().unwrap_or_default();
            let _unused = self.track(stored, size, mtime, previous.hash, Some(mode));
            return FileCheckpointEntry {
                path: stored.to_owned(),
                hash: Some(hash),
                mode: Some(mode),
            };
        }
        let Ok(bytes) = self.fs.read(abs) else {
            return self.previous_entry(stored);
        };
        let hash = content_hash(&bytes);
        // The snapshot's restore contract needs every recorded hash to
        // have its blob on disk — blob_exists makes the idempotent write
        // a stat for already-stored content.
        if !self.fs.blob_exists(&self.root, &hash) {
            let _unused = self.fs.write_blob(&self.root, &hash, &bytes);
        }
        let _unused = self.track(stored, size, mtime, Some(hash.clone()), Some(mode));
        FileCheckpointEntry {
            path: stored.to_owned(),
            hash: Some(hash),
            mode: Some(mode),
        }
    }

    /// The previous observation as a verbatim entry (the fail-open keep
    /// face for stat / read failures).
    fn previous_entry(&self, stored: &str) -> FileCheckpointEntry {
        let tracked = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.get(stored).cloned());
        match tracked {
            Some(tracked) => FileCheckpointEntry {
                path: stored.to_owned(),
                hash: tracked.hash,
                mode: tracked.mode,
            },
            None => FileCheckpointEntry {
                path: stored.to_owned(),
                hash: None,
                mode: None,
            },
        }
    }

    fn track(
        &self,
        stored: &str,
        size: u64,
        mtime: SystemTime,
        hash: Option<String>,
        mode: Option<u32>,
    ) -> io::Result<()> {
        match self.state.lock() {
            Ok(mut state) => {
                state.insert(
                    stored.to_owned(),
                    Tracked {
                        size,
                        mtime,
                        hash,
                        mode,
                    },
                );
                Ok(())
            }
            Err(poisoned) => Err(io::Error::other(poisoned.to_string())),
        }
    }

    fn track_absent(&self, stored: &str) -> io::Result<()> {
        self.track(stored, 0, SystemTime::UNIX_EPOCH, None, None)
    }
}
