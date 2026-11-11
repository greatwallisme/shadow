//! Engine unit tests for contract 193: content-addressed dedup,
//! content-based change detection (the mtime-preservation and same-tick
//! rewrite cases), the mode / symlink / missing-blob / witnessed-birth
//! restore rules. The fixed-clock and failure stand-ins bind through the
//! same [`CheckpointFs`] seam production uses — no test-only production
//! branches exist.

use std::io;
use std::path::Path;
// The mode roundtrip test reads the captured permission word back.
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use shadow_protocol::{Event, EventKind, FileCheckpointEntry, FileCheckpointSource};

use super::{BackupOutcome, CheckpointFs, FileHistory, RealFs, blob_path, content_hash};

/// The 24-hour orphan grace window in seconds: the day math lives in the
/// plain-integer const, so the `Duration` constructor takes a named path
/// and needs no lint suppression for its units choice.
const TEST_ORPHAN_GRACE_SECS: u64 = 24 * 60 * 60;
const TEST_ORPHAN_GRACE: Duration = Duration::from_secs(TEST_ORPHAN_GRACE_SECS);

/// The seam stand-in: real files and blobs, but every stat reports the
/// controllable test clock as the mtime (so tests can produce the
/// externally-preserved-timestamp shape) and blob writes can be made to
/// fail (the fail-open stand-in). The sweep face reads each blob's birth
/// clock as its mtime, so per-entry age ordering stays testable.
#[derive(Debug)]
struct TestFs {
    inner: RealFs,
    now: std::sync::Mutex<SystemTime>,
    fail_blob_writes: AtomicBool,
    births: std::sync::Mutex<std::collections::BTreeMap<String, SystemTime>>,
    /// Blob names whose removal fails (the sweep face's failure injection —
    /// the 2026-10-03 review F-10 accounting shape needs a stuck blob).
    fail_removals: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl TestFs {
    fn new() -> Self {
        Self {
            inner: RealFs,
            now: std::sync::Mutex::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000)),
            fail_blob_writes: AtomicBool::new(false),
            births: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            fail_removals: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Rewinds the test clock behind the previously observed timestamp —
    /// the shape an mtime-preserving rewrite (`cp -p` / `rsync -a`) leaves.
    fn rewind(&self, seconds: u64) {
        if let Ok(mut now) = self.now.lock() {
            *now -= Duration::from_secs(seconds);
        }
    }

    /// Advances the test clock forward (the sweep tests age blobs past the
    /// grace window this way).
    fn advance(&self, seconds: u64) {
        if let Ok(mut now) = self.now.lock() {
            *now += Duration::from_secs(seconds);
        }
    }

    fn set_failing(&self, failing: bool) {
        self.fail_blob_writes.store(failing, Ordering::SeqCst);
    }

    /// Makes `remove_blob` fail for one blob name (the stuck-blob shape the
    /// capacity accounting must survive).
    fn fail_removal(&self, hash: &str) {
        if let Ok(mut names) = self.fail_removals.lock() {
            names.insert(hash.to_owned());
        }
    }

    fn now(&self) -> SystemTime {
        self.now.lock().map_or(SystemTime::UNIX_EPOCH, |now| *now)
    }
}

impl CheckpointFs for TestFs {
    fn stat(&self, path: &Path) -> io::Result<super::FileStat> {
        // Mirrors the RealFs face it doubles (FH-12, batch 4c2): lstat, so
        // the test double classifies symlink shapes exactly like
        // production.
        let metadata = std::fs::symlink_metadata(path)?;
        Ok(super::FileStat {
            size: metadata.len(),
            mtime: self.now(),
            mode: super::mode_of(&metadata),
        })
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.inner.read(path)
    }

    fn is_trackable_file(&self, path: &Path) -> bool {
        self.inner.is_trackable_file(path)
    }

    fn write_blob(&self, dir: &Path, hash: &str, bytes: &[u8]) -> io::Result<()> {
        if self.fail_blob_writes.load(Ordering::SeqCst) {
            return Err(io::Error::other("injected blob-write failure"));
        }
        self.inner.write_blob(dir, hash, bytes)?;
        if let Ok(mut births) = self.births.lock() {
            births.insert(hash.to_owned(), self.now());
        }
        Ok(())
    }

    fn blob_exists(&self, dir: &Path, hash: &str) -> bool {
        self.inner.blob_exists(dir, hash)
    }

    fn copy_blob(&self, dir: &Path, hash: &str, dest: &Path) -> io::Result<()> {
        self.inner.copy_blob(dir, hash, dest)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_file(path)
    }

    fn list_pool(&self, dir: &Path) -> Vec<super::PoolEntry> {
        self.inner
            .list_pool(dir)
            .into_iter()
            .map(|entry| super::PoolEntry {
                mtime: self
                    .births
                    .lock()
                    .ok()
                    .and_then(|births| births.get(&entry.name).copied())
                    .unwrap_or(entry.mtime),
                ..entry
            })
            .collect()
    }

    fn remove_blob(&self, dir: &Path, name: &str) -> io::Result<()> {
        if self
            .fail_removals
            .lock()
            .ok()
            .is_some_and(|names| names.contains(name))
        {
            return Err(io::Error::other("injected blob-removal failure"));
        }
        self.inner.remove_blob(dir, name)?;
        if let Ok(mut births) = self.births.lock() {
            births.remove(name);
        }
        Ok(())
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(path)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.inner.set_mode(path, mode)
    }
}

struct Fixture {
    engine: FileHistory,
    fs: std::sync::Arc<TestFs>,
    dir: tempfile::TempDir,
    blobs: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp workspace");
        let blobs = tempfile::tempdir().expect("temp blob dir");
        let fs = std::sync::Arc::new(TestFs::new());
        let seam: std::sync::Arc<dyn CheckpointFs> = std::sync::Arc::<TestFs>::clone(&fs);
        let engine =
            FileHistory::with_fs(blobs.path().to_path_buf(), dir.path().to_path_buf(), seam);
        Self {
            engine,
            fs,
            dir,
            blobs,
        }
    }

    fn path(&self, relative: &str) -> std::path::PathBuf {
        self.dir.path().join(relative)
    }

    fn write(&self, relative: &str, content: &str) -> std::path::PathBuf {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent dirs");
        }
        std::fs::write(&path, content).expect("write");
        path
    }

    fn blob_count(&self) -> usize {
        std::fs::read_dir(self.blobs.path()).map_or(0, |entries| {
            entries.filter_map(std::result::Result::ok).count()
        })
    }
}

#[test]
fn test_write_blob_rewrites_truncated_leftover() {
    // Third-party review 2026-10-05 (filehistory FH-5): the fast path
    // trusts an existing name only when its LENGTH agrees — a zero-length
    // or truncated leftover (a crashed writer) is rewritten, not silently
    // served as an intact backup. The write also fsyncs before the rename,
    // so the rename can never publish torn bytes.
    let dir = std::env::temp_dir().join(format!(
        "shadow-fh5-blob-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock reads")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("dir creates");
    let hash = content_hash(b"the actual payload");
    let dest = blob_path(&dir, &hash);
    // A truncated leftover occupies the name.
    std::fs::write(&dest, b"").expect("leftover writes");
    RealFs
        .write_blob(&dir, &hash, b"the actual payload")
        .expect("the write rewrites the leftover");
    assert_eq!(
        std::fs::read(&dest).expect("the blob reads"),
        b"the actual payload",
        "the truncated leftover was rewritten with the real bytes"
    );
    // The intact fast path: a second write is a no-op that keeps content.
    RealFs
        .write_blob(&dir, &hash, b"the actual payload")
        .expect("the intact fast path succeeds");
    assert_eq!(
        std::fs::read(&dest).expect("the blob reads"),
        b"the actual payload"
    );
    // No staging residue.
    let residue: Vec<_> = std::fs::read_dir(&dir)
        .expect("dir reads")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
        .collect();
    assert!(residue.is_empty(), "no tmp residue: {residue:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_checkpoint_content_addressed_dedup() {
    // Contract 193: two different paths whose pre-write content is
    // identical produce exactly ONE blob — the content hash is the address.
    let fixture = Fixture::new();
    let a = fixture.write("a.txt", "same bytes");
    let b = fixture.write("b.txt", "same bytes");

    let first = fixture.engine.backup_before_write(&a).expect("backup a");
    let second = fixture.engine.backup_before_write(&b).expect("backup b");
    assert_eq!(first, BackupOutcome::Recorded);
    assert_eq!(second, BackupOutcome::Recorded);
    assert_eq!(fixture.blob_count(), 1, "identical content stores once");

    // Rewriting the same content onto the first path dedups too.
    std::fs::write(&a, "same bytes").expect("rewrite");
    let again = fixture
        .engine
        .backup_before_write(&a)
        .expect("backup again");
    assert_eq!(again, BackupOutcome::Unchanged);
    assert_eq!(fixture.blob_count(), 1);
}

#[test]
fn test_checkpoint_preserved_mtime_change_is_recorded() {
    // Contract 193 review fix: change detection is by CONTENT only. A
    // same-size rewrite whose mtime moves backward (the externally
    // preserved-timestamp shape: cp -p / rsync -a / tar -x) used to be
    // misread as "unchanged" by the stat-fingerprint shortcut, silently
    // skipping the write-before-edit backup — it must be recorded.
    let fixture = Fixture::new();
    let path = fixture.write("src/lib.rs", "AAAA");

    assert_eq!(
        fixture
            .engine
            .backup_before_write(&path)
            .expect("first backup"),
        BackupOutcome::Recorded
    );
    // Same-size rewrite, then the observed timestamp steps BACK below the
    // previous observation (the fixture clock is the reported mtime).
    std::fs::write(&path, "BBBB").expect("same-size rewrite");
    fixture.fs.rewind(5);
    assert_eq!(
        fixture
            .engine
            .backup_before_write(&path)
            .expect("backup after preserved-mtime rewrite"),
        BackupOutcome::Recorded,
        "the content compare sees through the preserved mtime"
    );
    assert_eq!(
        fixture.blob_count(),
        2,
        "the rewritten content lands as its own blob"
    );
    let entries = fixture.engine.snapshot_files();
    assert_eq!(
        entries[0].hash.as_deref(),
        Some(content_hash(b"BBBB").as_str()),
        "the fresh content hash is recorded"
    );
}

#[test]
fn test_checkpoint_same_tick_rewrite_is_recorded() {
    // Contract 193: a same-size rewrite whose mtime does NOT move past
    // the previous observation (the same-tick granularity shape) must
    // never reuse the stale hash — the content compare backs it up and
    // the new content lands as a new blob.
    let fixture = Fixture::new();
    let path = fixture.write("src/lib.rs", "AAAA");

    assert_eq!(
        fixture
            .engine
            .backup_before_write(&path)
            .expect("first backup"),
        BackupOutcome::Recorded
    );
    // Rewrite at the SAME clock tick (equal mtime).
    std::fs::write(&path, "BBBB").expect("same-size same-tick rewrite");
    assert_eq!(
        fixture
            .engine
            .backup_before_write(&path)
            .expect("collision backup"),
        BackupOutcome::Recorded,
        "the content compare wins over the equal-mtime shape"
    );
    assert_eq!(fixture.blob_count(), 2, "the rewritten content lands");
    let entries = fixture.engine.snapshot_files();
    assert_eq!(
        entries[0].hash.as_deref(),
        Some(content_hash(b"BBBB").as_str()),
        "the fresh content hash is recorded"
    );
}

#[test]
#[cfg(unix)]
fn test_backup_classifies_dangling_symlink_not_trackable() {
    // Batch 4c2 (third-party review FH-12): a DANGLING symlink's following
    // stat errors NotFound, which the backup face's create-file arm
    // misread as "the path never existed" — an absent marker where the
    // truth is a non-trackable entry. The lstat-based stat lets the
    // entry reach the trackability predicate and classify correctly.
    let fixture = Fixture::new();
    let path = fixture.write("src/real.txt", "content");
    let dangling = fixture.write("src/link.txt", "placeholder");
    std::fs::remove_file(&dangling).expect("removes the placeholder");
    std::os::unix::fs::symlink(&path, &dangling).expect("creates the symlink");
    // Break the target: the link now dangles.
    std::fs::remove_file(&path).expect("removes the target");
    let outcome = fixture
        .engine
        .backup_before_write(&dangling)
        .expect("the backup face answers");
    assert_eq!(
        outcome,
        BackupOutcome::NotTrackable,
        "a dangling symlink is not trackable, never an absent marker"
    );
    assert_eq!(
        fixture.engine.tracked_count(),
        0,
        "nothing entered tracking"
    );
}

#[test]
fn test_checkpoint_backup_io_failure_surfaces_as_err() {
    // Contract 193: with the blob store unwritable, the backup call
    // returns Err — the ENGINE's contract is to surface the failure; the
    // fail-open (log + proceed) lives at the write-tool call site, which
    // never lets this error reach the tool's own result.
    let fixture = Fixture::new();
    let path = fixture.write("src/lib.rs", "content");
    fixture.fs.set_failing(true);
    let outcome = fixture.engine.backup_before_write(&path);
    assert!(outcome.is_err(), "the injected failure surfaces");
    assert_eq!(fixture.blob_count(), 0, "no blob landed");
    assert_eq!(fixture.engine.tracked_count(), 0, "nothing tracked");
    // The file itself is untouched by the failed backup.
    assert_eq!(std::fs::read(&path).expect("read"), b"content");
}

#[test]
#[cfg(unix)]
fn test_rewind_preserves_file_mode() {
    // Contract 193: a restore brings back BOTH the content and the
    // captured permission word.
    let fixture = Fixture::new();
    let path = fixture.write("src/lib.rs", "original");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    // The tool flow backs the path up first; only then does the turn
    // snapshot cover it (tracking = the session's own touches).
    assert_eq!(
        fixture.engine.backup_before_write(&path).expect("backup"),
        BackupOutcome::Recorded
    );
    let entries = fixture.engine.snapshot_files();
    assert_eq!(entries[0].mode, Some(0o755), "capture reads the mode");

    // Diverge content AND mode, then restore.
    std::fs::write(&path, "rewritten").expect("rewrite");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");

    let report = fixture
        .engine
        .restore(&entries, &std::collections::HashSet::new());
    assert_eq!(report.restored, vec!["src/lib.rs".to_owned()]);
    assert_eq!(std::fs::read(&path).expect("read"), b"original");
    let mode = std::fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "the permission word is restored");
}

#[test]
#[cfg(unix)]
fn test_rewind_skips_symlinked_paths() {
    // Contract 193: a tracked path that became a symlink is never
    // rewritten through the alias — it is skipped and counted.
    let fixture = Fixture::new();
    let path = fixture.write("src/link.rs", "original");
    assert_eq!(
        fixture.engine.backup_before_write(&path).expect("backup"),
        BackupOutcome::Recorded
    );
    let entries = fixture.engine.snapshot_files();

    std::fs::remove_file(&path).expect("remove regular file");
    std::os::unix::fs::symlink(fixture.path("elsewhere.txt"), &path).expect("symlink");
    fixture.write("elsewhere.txt", "alias target");

    let report = fixture
        .engine
        .restore(&entries, &std::collections::HashSet::new());
    assert!(report.restored.is_empty(), "nothing restored");
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(
        report.skipped[0].reason,
        super::skip_labels::NON_REGULAR,
        "the skip names the non-regular rule"
    );
    assert!(
        std::fs::symlink_metadata(&path)
            .expect("stat")
            .file_type()
            .is_symlink(),
        "the symlink itself is untouched"
    );
}

#[test]
fn test_rewind_skips_missing_blob() {
    // Contract 193: a checkpoint whose blob was externally deleted skips
    // its path and COUNTS it, and the restore as a whole continues — the
    // second path still comes back.
    let fixture = Fixture::new();
    let gone = fixture.write("src/gone.rs", "unrecoverable");
    let kept = fixture.write("src/kept.rs", "recoverable");
    assert_eq!(
        fixture
            .engine
            .backup_before_write(&gone)
            .expect("backup gone"),
        BackupOutcome::Recorded
    );
    assert_eq!(
        fixture
            .engine
            .backup_before_write(&kept)
            .expect("backup kept"),
        BackupOutcome::Recorded
    );
    let entries = fixture.engine.snapshot_files();

    // Drop the blob backing src/gone.rs and diverge both files.
    let gone_hash = content_hash(b"unrecoverable");
    std::fs::remove_file(fixture.blobs.path().join(&gone_hash)).expect("drop blob");
    std::fs::write(&gone, "changed").expect("rewrite gone");
    std::fs::write(&kept, "changed").expect("rewrite kept");

    let report = fixture
        .engine
        .restore(&entries, &std::collections::HashSet::new());
    assert_eq!(report.restored, vec!["src/kept.rs".to_owned()]);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].path, "src/gone.rs");
    assert_eq!(
        report.skipped[0].reason,
        super::skip_labels::MISSING_BLOB,
        "the skip names the missing-blob rule"
    );
    assert_eq!(std::fs::read(&gone).expect("read"), b"changed");
    assert_eq!(std::fs::read(&kept).expect("read"), b"recoverable");
}

#[test]
fn test_rewind_skips_malformed_hash_no_traversal() {
    // Contract 193 批2修订 (third-party review FH-1): a tampered/corrupted
    // session's checkpoint entry can carry an arbitrary hash — an absolute
    // path or a `..`-bearing name joins the pool path verbatim and reads
    // ANY file to write ANYWHERE. The read-side gate refuses every
    // non-blob-name hash as MISSING_BLOB; the target file stays untouched.
    let fixture = Fixture::new();
    let secret = fixture.dir.path().join("secret.txt");
    std::fs::write(&secret, "sensitive bytes").expect("writes the secret");
    let target = checkpoint_event(
        4,
        vec![FileCheckpointEntry {
            path: "src/escape.rs".to_owned(),
            hash: Some(secret.to_string_lossy().to_string()),
            mode: Some(0o644),
        }],
    );
    let (target_entries, witnessed) = FileHistory::rewind_plan(&[target], 4);
    let report = fixture.engine.restore(&target_entries, &witnessed);
    assert_eq!(
        report.restored.len(),
        0,
        "the traversal entry restores nothing: {report:?}"
    );
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(
        report.skipped[0].reason,
        super::skip_labels::MISSING_BLOB,
        "the skip names the blob rule, not a panic"
    );
    assert_eq!(
        std::fs::read_to_string(&secret).expect("the secret survives"),
        "sensitive bytes"
    );
    assert!(
        !fixture.dir.path().join("src/escape.rs").exists(),
        "no file landed at the injected path"
    );
}

fn checkpoint_event(seq: u64, entries: Vec<FileCheckpointEntry>) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: "turn-1".to_owned(),
        kind: EventKind::FileCheckpoint {
            source: FileCheckpointSource::Turn.as_str().to_owned(),
            files: entries,
        },
        origin: None,
    }
}

#[test]
fn test_checkpoint_disabled_engine_stands_down() {
    // Contract 193 review fix: a pre-checkpoint session's file schema can
    // no longer carry the vocabulary, so the host stands the engine down —
    // no backup, no snapshot, and the persistence prefix stays prompt-only.
    let fixture = Fixture::new();
    let path = fixture.write("src/lib.rs", "content");
    fixture.engine.set_enabled(false);

    assert_eq!(
        fixture
            .engine
            .backup_before_write(&path)
            .expect("disabled backup"),
        BackupOutcome::Disabled,
        "the stand-down is observable, not a silent skip"
    );
    assert!(
        fixture.engine.snapshot_files().is_empty(),
        "no snapshot entries while disabled"
    );
    assert_eq!(fixture.engine.tracked_count(), 0, "nothing tracked");
    let prompt = Event {
        seq: 0,
        ts: chrono::Utc::now(),
        turn_id: "turn-1".to_owned(),
        kind: EventKind::UserPrompt {
            text: "hi".to_owned(),
            display_text: String::new(),
            ide_summary: String::new(),
            images: Vec::new(),
        },
        origin: None,
    };
    assert!(
        super::turn_checkpoint_event(
            Some(&std::sync::Arc::new(FileHistory::with_fs(
                fixture.blobs.path().to_path_buf(),
                fixture.dir.path().to_path_buf(),
                std::sync::Arc::new(TestFs::new()),
            ))),
            &prompt
        )
        .is_some(),
        "a fresh engine participates"
    );
    fixture.engine.set_enabled(true);
    assert_eq!(
        fixture
            .engine
            .backup_before_write(&path)
            .expect("re-enabled backup"),
        BackupOutcome::Recorded,
        "standing back up resumes the backups"
    );
}

#[test]
fn test_rewind_deletes_witnessed_birth_file() {
    // Contract 193: the target snapshot marks the path ABSENT and a later
    // snapshot witnessed it exist — the restore deletes it (counted).
    let fixture = Fixture::new();
    let path = fixture.write("src/new.rs", "born mid-session");
    assert_eq!(
        fixture.engine.backup_before_write(&path).expect("backup"),
        BackupOutcome::Recorded
    );
    let birth = fixture.engine.snapshot_files();
    assert_eq!(birth[0].path, "src/new.rs");

    // Target checkpoint: BEFORE the birth, the path is an absent marker.
    let target = checkpoint_event(
        4,
        vec![FileCheckpointEntry {
            path: "src/new.rs".to_owned(),
            hash: None,
            mode: None,
        }],
    );
    let later = checkpoint_event(9, birth);
    let (target_entries, witnessed) = FileHistory::rewind_plan(&[target, later], 4);
    assert!(
        witnessed.contains("src/new.rs"),
        "the later snapshot saw it"
    );

    let report = fixture.engine.restore(&target_entries, &witnessed);
    assert_eq!(report.deleted, vec!["src/new.rs".to_owned()]);
    assert!(!path.exists(), "the witnessed birth is rolled back");
}

#[test]
fn test_rewind_skips_unwitnessed_file_deletion() {
    // Contract 193: the target snapshot marks the path absent but NO
    // later snapshot ever saw it exist — the deletion rule refuses to act
    // on an unwitnessed birth: the file stays, the skip is counted.
    let fixture = Fixture::new();
    let path = fixture.write("src/preexisting.rs", "never snapshotted existing");

    let target = checkpoint_event(
        4,
        vec![FileCheckpointEntry {
            path: "src/preexisting.rs".to_owned(),
            hash: None,
            mode: None,
        }],
    );
    let (target_entries, witnessed) = FileHistory::rewind_plan(&[target], 4);
    assert!(!witnessed.contains("src/preexisting.rs"));

    let report = fixture.engine.restore(&target_entries, &witnessed);
    assert!(report.deleted.is_empty());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].reason, super::skip_labels::NOT_WITNESSED);
    assert_eq!(
        std::fs::read(&path).expect("read"),
        b"never snapshotted existing"
    );
}

#[test]
fn test_checkpoint_snapshot_event_and_adopt_stream_roundtrip() {
    // The snapshot event carries the mapping verbatim; a fresh engine
    // rebuilt from the stream via adopt_stream produces the same mapping
    // (the resume/fork rebuild face) — and the recorded hash keeps its
    // blob guarantee.
    let fixture = Fixture::new();
    let path = fixture.write("src/lib.rs", "body");
    assert_eq!(
        fixture.engine.backup_before_write(&path).expect("backup"),
        BackupOutcome::Recorded
    );
    let event =
        fixture
            .engine
            .snapshot_event("turn-1", chrono::Utc::now(), FileCheckpointSource::Turn);
    assert!(
        matches!(event.kind, EventKind::FileCheckpoint { .. }),
        "snapshot builds the checkpoint kind"
    );
    let EventKind::FileCheckpoint { files, source } = &event.kind else {
        // Unreachable: the assert above pins the kind; let-else only
        // satisfies the compiler.
        return;
    };
    assert_eq!(
        source.as_str(),
        shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN
    );
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "src/lib.rs");
    assert!(files[0].hash.is_some());

    // The resume face: a FRESH engine over the same workspace and the
    // same blob pool rebuilds its tracked state from the stream alone.
    let rebuilt = FileHistory::with_fs(
        fixture.blobs.path().to_path_buf(),
        fixture.dir.path().to_path_buf(),
        std::sync::Arc::new(RealFs),
    );
    rebuilt.adopt_stream(std::slice::from_ref(&event));
    assert_eq!(rebuilt.tracked_count(), 1);
    let entries = rebuilt.snapshot_files();
    assert_eq!(entries[0].hash, files[0].hash, "the mapping survives");
    assert!(
        rebuilt
            .root()
            .join(files[0].hash.as_deref().unwrap_or_default())
            .exists(),
        "the rebuilt engine re-arms the blob guarantee"
    );
}

#[test]
fn test_filehistory_backup_entry_structural() {
    // Contract 193 structural guard: every disk write inside the edit /
    // write / apply_patch tool bodies funnels through the
    // `tracked_write` single point — no direct `std::fs::write` bypass
    // survives in those three impl ranges (subagent fan-out coverage
    // depends on the single point staying the ONLY write path).
    let source = include_str!("../builtin/mod.rs");
    let edit_start = source
        .find("struct EditTool")
        .expect("EditTool present in tooling source");
    let write_start = source
        .find("struct WriteTool")
        .expect("WriteTool present in tooling source");
    let patch_start = source
        .find("struct ApplyPatchTool")
        .expect("ApplyPatchTool present in tooling source");
    let patch_end = source
        .find("fn apply_line_patch")
        .expect("apply_line_patch terminates the patch tool range");
    assert!(
        edit_start < write_start && write_start < patch_start && patch_start < patch_end,
        "the three tool ranges are ordered and disjoint"
    );
    for (name, range) in [
        ("edit", edit_start..write_start),
        ("write", write_start..patch_start),
        ("apply_patch", patch_start..patch_end),
    ] {
        let body = &source[range];
        assert!(
            body.contains("tracked_write("),
            "{name} routes its write through the backup single point"
        );
        assert!(
            !body.contains("std::fs::write("),
            "{name} has no direct-write bypass of the single point"
        );
    }
}

#[test]
fn test_rewind_reports_restored_deleted_skipped() {
    // Contract 193: one restore pass hits all three buckets — restored
    // (content differs, blob present), deleted (witnessed birth), skipped
    // (blob externally deleted) — and the notice names all three counts.
    let fixture = Fixture::new();
    let a = fixture.write("src/a.rs", "content a");
    let b = fixture.write("src/b.rs", "content b");
    assert_eq!(
        fixture.engine.backup_before_write(&a).expect("backup a"),
        BackupOutcome::Recorded
    );
    assert_eq!(
        fixture.engine.backup_before_write(&b).expect("backup b"),
        BackupOutcome::Recorded
    );

    // Target checkpoint: a restored, b restored, c absent-but-witnessed,
    // d references a blob that no longer exists.
    let target = vec![
        FileCheckpointEntry {
            path: "src/a.rs".to_owned(),
            hash: Some(content_hash(b"original a")),
            mode: Some(0o644),
        },
        FileCheckpointEntry {
            path: "src/c.rs".to_owned(),
            hash: None,
            mode: None,
        },
        FileCheckpointEntry {
            path: "src/d.rs".to_owned(),
            hash: Some(content_hash(b"doomed")),
            mode: Some(0o644),
        },
    ];
    let witnessed: std::collections::HashSet<String> = ["src/c.rs".to_owned()].into();

    // Arm the world: a's blob (differs from current), c was born later
    // (exists now), d's blob is deleted and its file diverged.
    fixture.fs.set_failing(false);
    let a_blob_dir = fixture.blobs.path().to_path_buf();
    std::fs::write(a_blob_dir.join(content_hash(b"original a")), b"original a")
        .expect("seed a blob");
    fixture.write("src/c.rs", "born after target");
    std::fs::write(a_blob_dir.join(content_hash(b"doomed")), b"doomed").expect("seed d blob");
    std::fs::remove_file(a_blob_dir.join(content_hash(b"doomed"))).expect("drop d blob");
    std::fs::write(&a, "changed a").expect("diverge a");
    std::fs::write(&b, "content b").expect("b unchanged");

    let report = fixture.engine.restore(&target, &witnessed);
    assert_eq!(report.restored, vec!["src/a.rs".to_owned()]);
    assert_eq!(report.deleted, vec!["src/c.rs".to_owned()]);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].path, "src/d.rs");
    let notice = report.notice_text();
    assert!(
        notice.contains("restored 1")
            && notice.contains("deleted 1")
            && notice.contains("skipped 1"),
        "all three counts ride the notice: {notice}"
    );
}

#[test]
fn test_backup_lands_in_project_scoped_pool() {
    // Contract 193 (2026-10-03 storage revision): the pool is project-local
    // — a backup lands under <project>/.shadow/file-history and the legacy
    // global pool gains nothing.
    let project = tempfile::tempdir().expect("temp project");
    let legacy = tempfile::tempdir().expect("temp legacy pool");
    let sentinel = "0".repeat(64);
    std::fs::write(legacy.path().join(&sentinel), b"sentinel").expect("legacy sentinel");
    let path = project.path().join("src/lib.rs");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dirs");
    std::fs::write(&path, "changed").expect("current content");
    let engine = FileHistory::new(
        project.path().join(".shadow").join("file-history"),
        project.path().to_path_buf(),
    );
    let outcome = engine.backup_before_write(&path).expect("backup");
    assert_eq!(outcome, BackupOutcome::Recorded);
    let pool = project.path().join(".shadow").join("file-history");
    let names: Vec<String> = std::fs::read_dir(&pool)
        .expect("pool exists")
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec![content_hash(b"changed")]);
    let legacy_count = std::fs::read_dir(legacy.path()).expect("legacy").count();
    assert_eq!(legacy_count, 1, "legacy pool untouched by writes");
}

#[test]
fn test_restore_falls_back_to_legacy_pool() {
    // Contract 193 (2026-10-03 storage revision): a blob that only exists
    // in the legacy global pool restores through the read-only fallback —
    // and the legacy copy stays exactly where it is.
    let project = tempfile::tempdir().expect("temp project");
    let legacy = tempfile::tempdir().expect("temp legacy pool");
    let blob_name = content_hash(b"original");
    std::fs::write(legacy.path().join(&blob_name), b"original").expect("legacy blob");
    let path = project.path().join("src/lib.rs");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dirs");
    std::fs::write(&path, "diverged").expect("current content");
    let engine = FileHistory::new(
        project.path().join(".shadow").join("file-history"),
        project.path().to_path_buf(),
    )
    .with_legacy_root(Some(legacy.path().to_path_buf()));
    let target = vec![FileCheckpointEntry {
        path: "src/lib.rs".to_owned(),
        hash: Some(blob_name.clone()),
        mode: None,
    }];
    let witnessed = std::collections::HashSet::new();
    let report = engine.restore(&target, &witnessed);
    assert_eq!(report.restored, vec!["src/lib.rs".to_owned()]);
    assert_eq!(std::fs::read(&path).expect("read back"), b"original");
    assert!(
        legacy.path().join(&blob_name).exists(),
        "the legacy blob is a read-only source"
    );
}

#[test]
fn test_blob_sweep_removes_crash_tmp_residue() {
    // Batch 4c2 (third-party review FH-9): a `write_blob` staging file
    // (`.tmp-{pid}-{seq}`) orphaned by a killed process is invisible to
    // `is_blob_name` and used to survive every sweep — one file per crash,
    // growing without bound. Past the grace window it cannot belong to a
    // live writer, so the sweep removes it (counted in `residue_removed`,
    // apart from `deleted` — it is not a blob); a FRESH staging file stays.
    let fixture = Fixture::new();
    let blob = content_hash(b"real blob");
    fixture
        .fs
        .write_blob(fixture.blobs.path(), &blob, b"real blob")
        .expect("seeds blob");
    let residue = fixture.blobs.path().join(".tmp-999-0");
    std::fs::write(&residue, b"partial").expect("seeds residue");
    // The fixture's fake clock owns mtime truth through the births map —
    // register the residue at the CURRENT (pre-advance) fake time, exactly
    // what a fixture-path write would do.
    if let Ok(mut births) = fixture.fs.births.lock() {
        births.insert(".tmp-999-0".to_owned(), fixture.fs.now());
    }
    fixture.fs.advance(48 * 3600);
    // A live writer's staging file: fresh, must survive.
    let live = fixture.blobs.path().join(".tmp-1000-0");
    std::fs::write(&live, b"in flight").expect("seeds live residue");
    if let Ok(mut births) = fixture.fs.births.lock() {
        births.insert(".tmp-1000-0".to_owned(), fixture.fs.now());
    }
    let referenced: std::collections::HashSet<String> = [blob.clone()].into();
    let report = fixture.engine.sweep(
        &referenced,
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert_eq!(report.residue_removed, 1, "the stale orphan is counted");
    // Review round 2 (C1): the residue is NOT a blob — it must stay out of
    // the deleted/bytes ledger the `shadow gc` report prints as "N blobs
    // (M bytes)".
    assert!(
        !report.deleted.iter().any(|name| name.starts_with(".tmp-")),
        "residue never enters the blob ledger: {:?}",
        report.deleted
    );
    assert_eq!(report.bytes, 0, "residue bytes are not blob bytes");
    assert!(!residue.exists(), "the staging orphan past grace is swept");
    assert!(live.exists(), "a live writer's staging file stays");
    assert!(
        fixture.blobs.path().join(&blob).exists(),
        "the referenced blob survives untouched"
    );
}

#[test]
fn test_blob_sweep_spares_referenced_blobs() {
    // Contract 193 cleanup: a blob referenced by a surviving session stays
    // even when its mtime is far past the orphan grace window.
    let fixture = Fixture::new();
    let keep = content_hash(b"keep me");
    let drop = content_hash(b"drop me");
    fixture
        .fs
        .write_blob(fixture.blobs.path(), &keep, b"keep me")
        .expect("seed keep");
    fixture
        .fs
        .write_blob(fixture.blobs.path(), &drop, b"drop me")
        .expect("seed drop");
    fixture.fs.advance(48 * 3600);
    let referenced: std::collections::HashSet<String> = [keep.clone()].into();
    let report = fixture.engine.sweep(
        &referenced,
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert_eq!(report.deleted, vec![drop.clone()]);
    assert_eq!(report.skipped, 0);
    assert!(
        fixture.blobs.path().join(&keep).exists(),
        "the referenced blob survives"
    );
    assert!(!fixture.blobs.path().join(&drop).exists());
}

#[test]
fn test_blob_sweep_spares_fresh_orphans() {
    // Contract 193 cleanup: an unreferenced blob inside the grace window
    // stays — the write-before-edit backup is legitimately unreferenced
    // until the next checkpoint event lands. The clock sits far past the
    // grace so the cutoff EXISTS and the `mtime < cutoff` comparison is
    // what spares the blob (2026-10-03 review F-7: spared via the
    // underflow arm proves nothing) — and crossing the window flips the
    // verdict, so an inverted comparison turns this test red.
    let fixture = Fixture::new();
    let fresh = content_hash(b"fresh backup");
    fixture.fs.advance(10 * 24 * 3600);
    fixture
        .fs
        .write_blob(fixture.blobs.path(), &fresh, b"fresh backup")
        .expect("seed fresh");
    fixture.fs.advance(23 * 3600);
    let inside = fixture.engine.sweep(
        &std::collections::HashSet::new(),
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert!(
        inside.deleted.is_empty(),
        "one hour inside the grace window stays: {inside:?}"
    );
    assert!(fixture.blobs.path().join(&fresh).exists());
    fixture.fs.advance(2 * 3600);
    let outside = fixture.engine.sweep(
        &std::collections::HashSet::new(),
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert_eq!(
        outside.deleted,
        vec![fresh.clone()],
        "one hour past the window goes: {outside:?}"
    );
    assert!(!fixture.blobs.path().join(&fresh).exists());
}

#[test]
fn test_blob_sweep_counts_failed_removal_toward_cap() {
    // Contract 193 cleanup (2026-10-03 review F-10): a blob whose orphan
    // deletion fails is still on disk, so its bytes stay in the capacity
    // total — the cap phase sees the pool AS IT IS. The fixture is the
    // discriminating shape: survivors alone (10 bytes) fit the 15-byte
    // cap, but `survivors + stuck` (20) does not, so the stuck bytes MUST
    // flush one more eviction; a sweep that loses the failed bytes stops
    // early and this test turns red.
    let fixture = Fixture::new();
    let stuck = content_hash(b"0123456789");
    let first = content_hash(b"first");
    let second = content_hash(b"secon");
    for (hash, body) in [
        (&stuck, &b"0123456789"[..]),
        (&first, &b"first"[..]),
        (&second, &b"secon"[..]),
    ] {
        fixture
            .fs
            .write_blob(fixture.blobs.path(), hash, body)
            .expect("seed blob");
        fixture.fs.advance(10);
    }
    fixture.fs.fail_removal(&stuck);
    let referenced: std::collections::HashSet<String> = [first.clone(), second.clone()].into();
    let report = fixture
        .engine
        .sweep(&referenced, fixture.fs.now(), TEST_ORPHAN_GRACE, 15, true);
    assert_eq!(report.skipped, 1, "the stuck blob counts as one failure");
    assert_eq!(
        report.deleted,
        vec![first.clone()],
        "the stuck bytes flush the oldest survivor: {report:?}"
    );
    assert!(
        fixture.blobs.path().join(&stuck).exists(),
        "the stuck blob itself stays"
    );
    assert!(
        fixture.blobs.path().join(&second).exists(),
        "the cap stops once the pool as it is fits"
    );
}

#[test]
fn test_blob_sweep_cap_evicts_oldest_first() {
    // Contract 193 cleanup: past the soft cap the sweep evicts oldest
    // mtime first — referenced blobs included, the cap is a backstop.
    let fixture = Fixture::new();
    let old = content_hash(b"old-content");
    let mid = content_hash(b"mid-content");
    let new = content_hash(b"new-content");
    for (hash, body) in [
        (&old, &b"old-content"[..]),
        (&mid, b"mid-content"),
        (&new, b"new-content"),
    ] {
        fixture
            .fs
            .write_blob(fixture.blobs.path(), hash, body)
            .expect("seed blob");
        fixture.fs.advance(10);
    }
    let referenced: std::collections::HashSet<String> =
        [old.clone(), mid.clone(), new.clone()].into();
    // The grace is inert here — every blob is referenced, so the orphan
    // phase never fires and the cap phase is what this test isolates.
    let report = fixture
        .engine
        .sweep(&referenced, fixture.fs.now(), TEST_ORPHAN_GRACE, 22, true);
    assert_eq!(report.deleted, vec![old.clone()], "oldest evicted first");
    assert_eq!(report.bytes, 11);
    assert!(fixture.blobs.path().join(mid).exists());
    assert!(fixture.blobs.path().join(new).exists());
}

#[test]
fn test_blob_sweep_ignores_non_hash_entries() {
    // Contract 193 cleanup: subdirectories and non-hex names in the pool
    // directory are untouchable — only 64-char lowercase-hex entries are
    // sweep candidates.
    let fixture = Fixture::new();
    let pool = fixture.blobs.path().to_path_buf();
    std::fs::create_dir_all(pool.join("subdir")).expect("subdir");
    std::fs::write(pool.join("junk.txt"), b"junk").expect("junk file");
    std::fs::write(pool.join("NOT-VALID-NAME"), b"x").expect("odd name");
    fixture.fs.advance(48 * 3600);
    let report = fixture.engine.sweep(
        &std::collections::HashSet::new(),
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert!(report.deleted.is_empty());
    assert!(pool.join("subdir").exists());
    assert!(pool.join("junk.txt").exists());
    assert!(pool.join("NOT-VALID-NAME").exists());
}

#[test]
fn test_blob_sweep_dry_run_reports_without_deleting() {
    // Contract 193 cleanup: the dry-run face computes and reports the
    // identical candidate set while the pool stays byte-for-byte intact.
    let fixture = Fixture::new();
    let gone = content_hash(b"doomed");
    fixture
        .fs
        .write_blob(fixture.blobs.path(), &gone, b"doomed")
        .expect("seed doomed");
    fixture.fs.advance(48 * 3600);
    let dry = fixture.engine.sweep(
        &std::collections::HashSet::new(),
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        false,
    );
    let wet = fixture.engine.sweep(
        &std::collections::HashSet::new(),
        fixture.fs.now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert_eq!(dry.deleted, wet.deleted);
    assert_eq!(dry.bytes, wet.bytes);
    assert!(
        !fixture.blobs.path().join(gone).exists(),
        "wet run removed it"
    );
}

#[test]
fn test_blob_sweep_noop_when_pool_missing() {
    // Contract 193 cleanup: a missing pool directory is an empty no-op —
    // never an error, and the sweep must not create the directory.
    let missing = tempfile::tempdir().expect("temp root");
    let pool = missing.path().join("never-created");
    let engine = FileHistory::new(pool.clone(), missing.path().to_path_buf());
    let report = engine.sweep(
        &std::collections::HashSet::new(),
        SystemTime::now(),
        TEST_ORPHAN_GRACE,
        u64::MAX,
        true,
    );
    assert!(report.deleted.is_empty());
    assert_eq!(report.skipped, 0);
    assert!(!pool.exists(), "the sweep must not create the pool");
}

#[test]
fn test_additional_dir_edit_backs_up_verbatim() {
    // Contract 232: an edit in an ADDITIONAL working directory stores its
    // path VERBATIM (absolute) — the 193 relativization anchor is the
    // session cwd only, so additional-root files round-trip through the
    // absolute branch with zero file-history changes.
    let fixture = Fixture::new();
    let additional = tempfile::tempdir().expect("additional tree");
    let outside = additional.path().join("note.txt");
    assert_eq!(
        fixture.engine.storage_path(&outside),
        outside.to_string_lossy(),
        "cwd-external paths store verbatim"
    );
    assert_eq!(
        fixture
            .engine
            .resolve_path(&fixture.engine.storage_path(&outside)),
        outside,
        "the round trip resolves back"
    );
    // The in-cwd branch is unchanged for contrast.
    let inside = fixture.dir.path().join("inside.txt");
    assert_eq!(fixture.engine.storage_path(&inside), "inside.txt");
}

#[test]
fn test_storage_path_preserves_unix_backslash_filename() {
    // FH-2 (2026-10-05 批3c修订): a backslash is a legal unix FILENAME
    // byte — the workspace-relative arm must not rewrite it. (Windows
    // keeps the separator normalization; this fixture runs on the unix
    // shape.)
    let fixture = Fixture::new();
    let weird = fixture.write("weird\\name.md", "content\n");
    let stored = fixture.engine.storage_path(&weird);
    assert_eq!(
        stored, "weird\\name.md",
        "the unix backslash filename survives verbatim"
    );
    assert_eq!(
        fixture.engine.resolve_path(&stored),
        weird,
        "storage and resolve round-trip"
    );
    // A nested normal path still stores cwd-relative.
    let nested = fixture.write("sub/dir/file.md", "content\n");
    assert_eq!(
        fixture.engine.storage_path(&nested),
        "sub/dir/file.md",
        "normal relative storage unchanged"
    );
}

#[test]
fn test_unchanged_backup_verifies_blob_present() {
    // FH-3 (2026-10-05 批3c修订): a same-content rewrite whose blob was
    // evicted (soft-cap sweep) rewrites the blob in place instead of
    // short-circuiting — restore never meets a tracked hash with no blob.
    let fixture = Fixture::new();
    let path = fixture.write("doc.md", "same bytes\n");
    fixture
        .engine
        .backup_before_write(&path)
        .expect("first backup");
    // Evict the blob behind the tracker's back (the soft-cap sweep shape).
    let hash = {
        let snapshot = fixture.engine.snapshot_files();
        snapshot[0].hash.clone().expect("hash recorded")
    };
    std::fs::remove_file(fixture.blobs.path().join(&hash)).expect("blob evicted");
    assert!(
        !fixture.fs.blob_exists(fixture.blobs.path(), &hash),
        "the blob is gone from the pool"
    );
    fixture
        .engine
        .backup_before_write(&path)
        .expect("second backup");
    assert!(
        fixture.fs.blob_exists(fixture.blobs.path(), &hash),
        "the unchanged arm rewrote the missing blob"
    );
}

#[test]
fn test_snapshot_blob_write_failure_keeps_previous() {
    // FH-4 (2026-10-05 批3c修订): a failed snapshot blob write falls back
    // to the previous entry — the picker never sees a hash whose blob is
    // not on disk (the doc's restore contract stays true).
    let fixture = Fixture::new();
    let path = fixture.write("doc.md", "version one\n");
    fixture
        .engine
        .backup_before_write(&path)
        .expect("first backup");
    let previous_hash = fixture.engine.snapshot_files()[0]
        .hash
        .clone()
        .expect("previous hash");
    fixture.write("doc.md", "version two\n");
    fixture.fs.set_failing(true);
    let entries = fixture.engine.snapshot_files();
    fixture.fs.set_failing(false);
    let entry = entries
        .iter()
        .find(|entry| entry.path == "doc.md")
        .expect("the path stays tracked");
    assert_eq!(
        entry.hash.as_deref(),
        Some(previous_hash.as_str()),
        "the failed snapshot keeps the previous entry verbatim"
    );
}

#[test]
#[cfg(unix)]
fn test_restore_absent_skips_non_regular() {
    // FH-8 (2026-10-05 批3c修订): the absent-delete arm re-probes the file
    // type like the present arm — a path that turned into a symlink after
    // its witnessed birth is SKIPPED as non-regular, never unlinked
    // through the alias.
    let fixture = Fixture::new();
    let path = fixture.write("src/new.rs", "born mid-session");
    assert_eq!(
        fixture.engine.backup_before_write(&path).expect("backup"),
        BackupOutcome::Recorded
    );
    let birth = fixture.engine.snapshot_files();

    let target = checkpoint_event(
        4,
        vec![FileCheckpointEntry {
            path: "src/new.rs".to_owned(),
            hash: None,
            mode: None,
        }],
    );
    let later = checkpoint_event(9, birth);
    let (target_entries, witnessed) = FileHistory::rewind_plan(&[target, later], 4);

    // The path turns into a symlink after the witnessed birth.
    std::fs::remove_file(&path).expect("remove regular file");
    std::os::unix::fs::symlink(fixture.path("elsewhere.txt"), &path).expect("symlink");
    fixture.write("elsewhere.txt", "alias target");

    let report = fixture.engine.restore(&target_entries, &witnessed);
    assert!(report.deleted.is_empty(), "nothing deleted: {report:?}");
    assert_eq!(
        report.skipped[0].reason,
        super::skip_labels::NON_REGULAR,
        "the skip names the non-regular rule: {:?}",
        report.skipped
    );
    assert!(
        std::fs::symlink_metadata(&path)
            .expect("stat")
            .file_type()
            .is_symlink(),
        "the symlink itself is untouched"
    );
}
