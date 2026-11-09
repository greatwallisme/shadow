//! File checkpointing engine (contract 193): the shadow-core submodule
//! backing per-turn file snapshots, write-before-edit backups and the
//! file half of `/rewind`.
//!
//! Shape (contract 193 decisions, storage revised 2026-10-03):
//! - Content-addressed blob store under the PROJECT directory
//!   (`<project>/.shadow/file-history/{sha256}`), flat — a fork- or
//!   resume-derived session id restores through the same project pool,
//!   identical content is stored once per project. The pre-revision global
//!   pool (`~/.shadow/file-history`) is a READ-ONLY fallback source:
//!   restore reads miss the project pool fall back to it; writes and the
//!   sweep never touch it.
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
//!
//! Change detection is always by CONTENT, never by stat fingerprints: an
//! mtime-based "unchanged" shortcut is unsound (mtime-preserving writes —
//! `cp -p` / `rsync -a` / `tar -x` — and clock steps both defeat it), and a
//! missed change silently skips the write-before-edit backup. The cost is a
//! full read of each touched path per backup / snapshot call; the
//! content-hash compare against the recorded observation keeps the blob
//! store free of duplicate writes.

mod fs;
mod restore;
mod sweep;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use chrono::{DateTime, Utc};
use sha2::Digest as _;
use shadow_protocol::{Event, EventKind, FileCheckpointEntry, FileCheckpointSource};

pub use fs::{
    CheckpointFs, FileStat, PoolEntry, RealFs, apply_mode, blob_path, is_blob_name, mode_of,
};
pub use restore::{RestoreReport, SkipReason, skip_labels};
pub use sweep::{
    BLOB_ORPHAN_GRACE_HOURS, BLOB_ORPHAN_GRACE_SECS, BLOB_POOL_SOFT_CAP_BYTES,
    BLOB_POOL_SOFT_CAP_MB, SweepGate, SweepReport,
};

/// The SHA-256 content hash of `bytes`, lowercase hex (the blob key).
#[must_use]
pub fn content_hash(bytes: &[u8]) -> String {
    // The digest is the blob key, so its encoding comes from the workspace
    // single source: a local copy that rendered different case or width would
    // re-address every persisted blob while every write still "worked".
    shadow_protocol::hashing::hex_lower(&sha2::Sha256::digest(bytes))
}

/// The latest observed state of one tracked path. `hash: None` is the
/// absent marker (the path did not exist at the last observation — the
/// witnessed-birth deletion rule reads it). A rebuilt-from-stream entry
/// carries only what the stream records (hash + mode); the next observation
/// on disk completes it.
#[derive(Debug, Clone)]
struct Tracked {
    hash: Option<String>,
    mode: Option<u32>,
}

/// The outcome of one [`FileHistory::backup_before_write`] call — the
/// test-observable face of the fail-open contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupOutcome {
    /// The pre-write content landed as a blob and the path's hash advanced.
    Recorded,
    /// The current content is already the recorded hash — no new blob.
    Unchanged,
    /// The path did not exist: it entered tracking as an absent marker,
    /// no blob (the create-file arm, CC's `createBackup: null`).
    Absent,
    /// The path exists but is not a trackable regular file (symlink /
    /// hardlink / directory / other): skipped, untracked.
    NotTrackable,
    /// The engine stands down for this session (a pre-checkpoint file whose
    /// schema can no longer carry the vocabulary): no backup, no tracking.
    Disabled,
}

/// The checkpoint engine. Shared as `Arc` between the tool context (the
/// write-before-edit backup single point) and the host faces (turn
/// snapshots, restore); interior state sits behind one short-critical
/// section [`Mutex`] with no await inside.
pub struct FileHistory {
    root: PathBuf,
    legacy_root: Option<PathBuf>,
    cwd: PathBuf,
    fs: Arc<dyn CheckpointFs>,
    state: Mutex<BTreeMap<String, Tracked>>,
    enabled: AtomicBool,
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
            legacy_root: None,
            cwd,
            fs,
            state: Mutex::new(BTreeMap::new()),
            enabled: AtomicBool::new(true),
        }
    }

    /// Sets the legacy read-only fallback pool (the pre-revision global
    /// `~/.shadow/file-history`): restore reads that miss the project pool
    /// fall back to it so pre-revision sessions keep rewinding, while
    /// writes and the sweep never touch it (2026-10-03 revision).
    #[must_use]
    pub fn with_legacy_root(mut self, legacy_root: Option<PathBuf>) -> Self {
        self.legacy_root = legacy_root;
        self
    }

    /// The pool directory that currently holds `hash`: the project pool,
    /// else the legacy fallback when it has the blob, else the project pool
    /// again (the missing-blob arm then reports against the primary).
    fn source_dir(&self, hash: &str) -> PathBuf {
        if self.fs.blob_exists(&self.root, hash) {
            return self.root.clone();
        }
        if let Some(legacy) = &self.legacy_root
            && self.fs.blob_exists(legacy, hash)
        {
            return legacy.clone();
        }
        self.root.clone()
    }

    /// Stands the engine up or down for the current session (contract 193
    /// review): a pre-checkpoint file's schema never defines the
    /// `FileCheckpoint` kind, so its appends would be silently omitted by
    /// the persistence downgrade discipline — the engine stands down
    /// instead of writing backups no session line will ever index. A fork
    /// child (a fresh current-version file) stands it back up.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    /// Whether the engine is active for the current session.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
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
    /// (contract 193 path discipline). The separator normalization runs on
    /// Windows ONLY (FH-2, 2026-10-05 批3c修订): on unix a `\\` is a legal
    /// FILENAME byte, and rewriting it made the stored form unresolvable.
    /// Compatibility note: unix sessions RECORDED before this revision
    /// stored the rewritten (`/`) form for such names — those entries
    /// resolve to a DIFFERENT path and are dead (the pre-revision defect's
    /// own damage); only WINDOWS stored forms keep cross-version
    /// resolvability.
    #[must_use]
    pub fn storage_path(&self, abs: &Path) -> String {
        match abs.strip_prefix(&self.cwd) {
            Ok(relative) => {
                #[cfg(windows)]
                return relative.to_string_lossy().replace('\\', "/");
                #[cfg(not(windows))]
                return relative.to_string_lossy().to_string();
            }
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
        if !self.is_enabled() {
            return Ok(BackupOutcome::Disabled);
        }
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
        let mode = stat.mode;
        let bytes = self.fs.read(abs_path)?;
        let hash = content_hash(&bytes);
        let unchanged = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.get(&stored).and_then(|tracked| tracked.hash.clone()))
            .is_some_and(|recorded| recorded == hash);
        if unchanged {
            // Same content as the recorded observation — but the blob must
            // actually BE on disk (FH-3, 2026-10-05 批3c修订): a soft-cap
            // eviction can leave the hash tracked while the blob is gone,
            // and a restore would then fail silently on a hash with no
            // content. The bytes are in hand; rewrite in place.
            if !self.fs.blob_exists(&self.root, &hash) {
                self.fs.write_blob(&self.root, &hash, &bytes)?;
            }
            return self
                .track(&stored, Some(hash), Some(mode))
                .map(|()| BackupOutcome::Unchanged);
        }
        self.fs.write_blob(&self.root, &hash, &bytes)?;
        self.track(&stored, Some(hash), Some(mode))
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
        if !self.is_enabled() {
            return Vec::new();
        }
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

    /// Builds the session event for a snapshot (the source is the
    /// [`FileCheckpointSource`] constructor vocabulary — a host face cannot
    /// mint a string the projection would misread). The host appends this
    /// through `SessionStore::append_batch` — the single-event `append`
    /// path skips the version downgrade discipline (192 lesson), and this
    /// kind is v15 vocabulary.
    #[must_use]
    pub fn snapshot_event(
        &self,
        turn_id: &str,
        ts: DateTime<Utc>,
        source: FileCheckpointSource,
    ) -> Event {
        Event {
            seq: 0,
            ts,
            turn_id: turn_id.to_owned(),
            kind: EventKind::FileCheckpoint {
                source: source.as_str().to_owned(),
                files: self.snapshot_files(),
            },
            origin: None,
        }
    }

    /// Rebuilds tracked state from a session event stream (resume / fork
    /// seed): the state REPLACES whatever a previously active session left
    /// (tracking is session-scoped — a resume swap must not inherit the old
    /// session's paths), then every `FileCheckpoint` line's entries fold in
    /// append order, last writer wins per path. A stream entry knows only
    /// what the wire records (hash + mode); the next disk observation
    /// completes it.
    pub fn adopt_stream(&self, events: &[Event]) {
        // FH-10 (batch 4c2, third-party review): the fold took one lock
        // acquire PER CHECKPOINT ENTRY — a long session's resume paid
        // events×files acquire/release pairs for what is one bulk replace,
        // and a concurrent reader could observe the cleared-but-not-yet-
        // repopulated state mid-adopt. The fold now builds the final map
        // lock-free (insert = last writer wins, the same order the per-
        // entry inserts had) and takes the lock ONCE for the whole-replace.
        let mut folded: BTreeMap<String, Tracked> = BTreeMap::new();
        for event in events {
            let EventKind::FileCheckpoint { files, .. } = &event.kind else {
                continue;
            };
            for entry in files {
                folded.insert(
                    entry.path.clone(),
                    Tracked {
                        hash: entry.hash.clone(),
                        mode: entry.mode,
                    },
                );
            }
        }
        if let Ok(mut state) = self.state.lock() {
            *state = folded;
        }
    }

    /// The target entries for a rewind to the checkpoint at `target_seq`,
    /// plus the witnessed-birth set (paths any LATER snapshot saw exist)
    /// — the exact pair [`FileHistory::restore`] consumes. `facts` is the
    /// session's checkpoint projection in any order: selection is by seq
    /// equality (`target_seq`, whose own entries are the restore targets)
    /// and seq order (later seqs feed the witnessed set), never by
    /// position. The witnessed-birth rule's SINGLE SOURCE — the event and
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

    /// Snapshots one existing, trackable path: read, hash, and (when the
    /// content is new) land the blob.
    fn snapshot_existing(&self, stored: &str, abs: &Path, stat: &FileStat) -> FileCheckpointEntry {
        let mode = stat.mode;
        let Ok(bytes) = self.fs.read(abs) else {
            return self.previous_entry(stored);
        };
        let hash = content_hash(&bytes);
        // The snapshot's restore contract needs every recorded hash to
        // have its blob on disk — blob_exists makes the idempotent write
        // a stat for already-stored content. A FAILED write falls back to
        // the previous entry (FH-4, 2026-10-05 批3c修订): recording the new
        // hash without its blob would hand the picker an entry restore
        // cannot satisfy. Known trade-off: the fallback leaves the ON-DISK
        // file at its NEW content while the snapshot entry keeps the OLD
        // hash — a rewind to this snapshot restores the stale bytes
        // silently (fail-open for recoverability, the same direction the
        // stat/read failure arms take).
        if !self.fs.blob_exists(&self.root, &hash)
            && self.fs.write_blob(&self.root, &hash, &bytes).is_err()
        {
            return self.previous_entry(stored);
        }
        let _unused = self.track(stored, Some(hash.clone()), Some(mode));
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

    fn track(&self, stored: &str, hash: Option<String>, mode: Option<u32>) -> io::Result<()> {
        match self.state.lock() {
            Ok(mut state) => {
                state.insert(stored.to_owned(), Tracked { hash, mode });
                Ok(())
            }
            Err(poisoned) => Err(io::Error::other(poisoned.to_string())),
        }
    }

    fn track_absent(&self, stored: &str) -> io::Result<()> {
        self.track(stored, None, None)
    }
}

/// The turn's file checkpoint event (contract 193), keyed to the prompt it
/// guards: `None` when checkpointing is off or the engine stands down (a
/// pre-checkpoint session). Hosts capture this BEFORE the turn's tools run —
/// the snapshot is the pre-turn disk state a later rewind restores to; a
/// host that persists at turn end (serve) must therefore capture the event
/// early and prepend it to the persist batch.
#[must_use]
pub fn turn_checkpoint_event(
    file_history: Option<&Arc<FileHistory>>,
    prompt_event: &Event,
) -> Option<Event> {
    let engine = file_history?;
    if !engine.is_enabled() {
        return None;
    }
    Some(engine.snapshot_event(
        &prompt_event.turn_id,
        prompt_event.ts,
        FileCheckpointSource::Turn,
    ))
}

/// The persistence prefix every session-writing host shares (contract 193
/// review, single source): the turn's file checkpoint when active, then the
/// prompt itself — checkpoint first, so the rewind target precedes the
/// conversation it guards. The batch must go through
/// `SessionStore::append_batch`, the one path that applies the version
/// downgrade discipline (a single-event `append` would write the v15 kind
/// into a pre-v15 header file).
#[must_use]
pub fn checkpoint_prompt_batch(
    file_history: Option<&Arc<FileHistory>>,
    prompt_event: &Event,
) -> Vec<Event> {
    let mut batch = Vec::with_capacity(2);
    batch.extend(turn_checkpoint_event(file_history, prompt_event));
    batch.push(prompt_event.clone());
    batch
}
