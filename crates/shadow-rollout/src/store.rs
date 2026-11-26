//! The on-disk session store: append-only JSONL, session tree and resume.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

use serde_json::Value;
use shadow_protocol::{
    CURRENT_SESSION_VERSION, Event, EventKind, SESSION_VERSION_RESUME_SURFACE, SessionHeader,
    SubagentLogHeader, TITLE_SOURCE_AUTO, TITLE_SOURCE_USER, TITLE_SOURCES,
};
use thiserror::Error;
use uuid::Uuid;

use crate::flock::FlockGuard;
use crate::subagent_log;

/// Errors produced by the session store.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("I/O error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("session {session_id} not found")]
    NotFound { session_id: String },
    #[error("session file {path} is corrupt: {detail}")]
    Corrupt { path: PathBuf, detail: String },
    #[error("session {session_id} has version {version}, newer than supported {current}")]
    VersionTooNew {
        session_id: String,
        /// The raw header version at full width: the gate reads the file's
        /// `version` as `u64`, and a corrupt or forged number past `u32`'s
        /// range must be REPORTED as itself, never truncated into a small
        /// one by the error face (contract 034/046).
        version: u64,
        current: u32,
    },
    #[error("cannot fork from an unknown parent: {parent_id}")]
    UnknownParent { parent_id: String },
    #[error("session id {session_id} is not valid (allowed: [A-Za-z0-9_-])")]
    SessionIdInvalid { session_id: String },
    #[error("fork of {parent_id} requires a fork point (fork_at)")]
    ForkPointRequired { parent_id: String },
    #[error("session {session_id} fork parent chain exceeds the depth limit")]
    ForkChainTooDeep { session_id: String },
    #[error("session {session_id} fork parent chain contains a cycle")]
    ForkCycle { session_id: String },
    #[error("session file {path} exceeds the {limit} byte size limit")]
    TooLarge { path: PathBuf, limit: u64 },
}

/// A session file larger than this is rejected on load/count instead of being
/// read fully into memory (contract 052): a runaway or corrupt session must
/// not OOM the process.
pub const SESSION_SIZE_LIMIT: u64 = 512 * 1024 * 1024;

/// The session retention window in days (`SESSION_RETENTION_DAYS`,
/// contract 193 cleanup, 2026-10-03): a session file older than this is a
/// sweep candidate, protected only by the active-session exemption and the
/// fork-ancestor closure. A recorded constant, not a config key.
pub const SESSION_RETENTION_DAYS: u64 = 30;

/// The retention window in seconds, derived at the constant's own site (the
/// 2026-10-03 review F-14 altitude fix): the gc face consumes this instead
/// of re-deriving the day→second math in the CLI layer.
pub const SESSION_RETENTION_SECS: u64 = SESSION_RETENTION_DAYS * 24 * 3600;

/// The expired-session sweep outcome (contract 193 cleanup): what went,
/// how many bytes it freed, and which deletions failed. The report face is
/// the CLI's `GcOutcome::report_line` — the single human formatting site
/// (2026-10-03 review F-9: no per-report format copies).
#[derive(Debug, Default)]
pub struct SessionSweepReport {
    /// Ids of the sessions this sweep removed (or would remove, dry-run).
    pub deleted: Vec<String>,
    /// Total bytes reclaimed by `deleted` (session files plus the facts
    /// sidecar and subagent tree each deletion reaps).
    pub bytes: u64,
    /// Sessions that were candidates but whose deletion failed, plus
    /// entries whose stat failed mid-enumeration.
    pub skipped: usize,
    /// Crash-residue staging files (`{name}.tmp.{pid}-{seq}`,
    /// `atomic::write_file`'s sibling) removed this sweep (batch 4c2,
    /// third-party review rollout N-4) — counted apart from `deleted`
    /// because they are not sessions, just orphaned writer debris.
    pub residue_removed: usize,
}

/// A session plus its header, loaded for resume.
/// One checkpoint fact (contract 193): the projection the rewind picker
/// and the rewind resolution consume — the session's `file_checkpoint`
/// lines in append order plus, per checkpoint, the prompt text of the
/// turn that followed it (the conversation rewind's editor refill).
#[derive(Debug, Clone)]
pub struct CheckpointFact {
    /// The checkpoint line's seq — the `fork_at` target.
    pub seq: u64,
    /// When the snapshot ran.
    pub ts: chrono::DateTime<chrono::Utc>,
    /// `"turn"` or `"restore"` (the `FILE_CHECKPOINT_SOURCE_*` values).
    pub source: String,
    /// The snapshot's path entries (empty = a pure conversation point).
    pub files: Vec<shadow_protocol::FileCheckpointEntry>,
    /// The full prompt text of the first `UserPrompt` after this
    /// checkpoint; `None` when none follows (e.g. a restore record).
    pub following_prompt: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LoadedSession {
    pub header: SessionHeader,
    /// Full event stream in append order (parent prefix included for forks).
    pub events: Vec<Event>,
    /// Schema versions applied during migration, oldest first.
    pub migrated: Vec<u32>,
    /// The leaf session's ORIGINAL on-disk header version, before migration
    /// rewrote it (contract 190): `header.version` always reads current after
    /// the in-place migration, so consumers that must gate on the file's real
    /// vintage (the resume-side cache-diagnostics rebuild) read this instead.
    pub raw_version: u32,
}

/// One page of a session's event stream ([`SessionStore::load_window`]).
///
/// The window is addressed by the file's own dense `seq` (the append-side
/// numbering), never by a transport counter: the two are different
/// sequences, and a reader that mixes them silently pages into a window
/// that does not exist.
#[derive(Debug, Clone)]
pub struct EventWindow {
    /// The events inside the window, in append order.
    pub events: Vec<Event>,
    /// First event's `seq`, `None` for an empty window.
    pub first_seq: Option<u64>,
    /// Last event's `seq`, `None` for an empty window.
    pub last_seq: Option<u64>,
    /// Older events exist outside the window (the upward-page signal).
    pub has_more_before: bool,
    /// Newer events exist outside the window (the top-up signal).
    pub has_more_after: bool,
}

/// Which end of a session's stream [`SessionStore::load_window`] reads
/// from. The three shapes are the three real reader intents — first paint,
/// page up, top up — so the invalid "both `before` and `after`" combination
/// is unrepresentable instead of an error a caller must remember to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAnchor {
    /// The newest `limit` events (the history face's first paint).
    Tail,
    /// The newest `limit` events with `seq < before` (paging up).
    Before(u64),
    /// The oldest `limit` events with `seq > after` (topping up).
    After(u64),
}

/// A resolved session title (contract 192): the display text plus the
/// source vocabulary constant that set it (`TITLE_SOURCE_USER` wins over
/// `TITLE_SOURCE_AUTO` regardless of append order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTitle {
    /// The display text (3-7 words by convention for `auto` titles).
    pub title: String,
    /// Who set it: one of the `TITLE_SOURCE_*` constants, matched against
    /// the wire string — never re-derived at the use sites.
    pub source: &'static str,
}

/// Why one session's list row cannot be resumed (contract 194): the row
/// still lists — the silent-skip face this replaces let a runaway session
/// vanish from the picker without a trace — but its jsonl content is never
/// read and every resume action on it is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionDegraded {
    /// The file exceeds [`SESSION_SIZE_LIMIT`]; only its header line is read.
    Oversized,
    /// A mid-file event line failed to parse; the stream cannot be trusted.
    /// The list face also uses this word for an UNPARSEABLE HEADER line
    /// (rollout N-5, 批4c1): same damaged-file operator fact.
    Corrupt,
    /// The file's header version is newer than this binary supports
    /// (review RO-9): the session needs a newer shadow, which is a different
    /// operator fact from "damaged" — the load face reports the very same
    /// file as `VersionTooNew`, so the list face must not fold it into
    /// `Corrupt`.
    TooNew,
}

impl SessionDegraded {
    /// The operator-facing reason word carried by the row's metadata line.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Oversized => "oversized",
            Self::Corrupt => "corrupt",
            Self::TooNew => "too-new",
        }
    }
}

/// One session's list-face metadata (contract 192): the single projection
/// behind the resume picker, `--continue` and the startup unclean-exit
/// check. Every field is display/read-side metadata — nothing here writes
/// back; ordering and skipping rules live in [`SessionStore::session_summaries`].
#[derive(Debug, Clone)]
pub struct SessionSummary {
    /// The session id (the file stem).
    pub session_id: String,
    /// Header `created_at` (the session's birth, not its last activity —
    /// use `modified` for recency ordering).
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Parent session id when the session is a fork child (the tree face
    /// the picker renders inline).
    pub parent_id: Option<String>,
    /// The model the session was created with.
    pub model: String,
    /// The file's mtime — the recency face both CC and codex sort by.
    pub modified: std::time::SystemTime,
    /// File size in bytes.
    pub size: u64,
    /// Number of complete event lines (the torn-tail discipline applies).
    pub event_count: u64,
    /// Resolved title: latest `user` title wins, else latest `auto` title,
    /// else `None` (the list face then falls back to `first_prompt`).
    pub title: Option<SessionTitle>,
    /// First user prompt, whitespace-collapsed and truncated to the
    /// 120-char list cap — a display projection, not the verbatim prompt.
    pub first_prompt: Option<String>,
    /// True when the file carries a `session_closed` record (an orderly
    /// exit happened at least once).
    pub closed: bool,
    /// The file's ORIGINAL on-disk header version (contract 190 face): the
    /// unclean-exit check gates on this, because a pre-v14 file can never
    /// carry the clean-close record (the downgrade discipline omits it).
    pub raw_version: u32,
    /// Why the row cannot be resumed, when the file is oversized or its
    /// stream is corrupt (contract 194): degraded rows carry no content
    /// facts (zero count, no title, not closed) and are skipped by every
    /// resume-resolution face.
    pub degraded: Option<SessionDegraded>,
}

impl SessionSummary {
    /// True when the startup unclean-exit check should report this session
    /// (contract 192): it has resumable content, its header postdates the
    /// clean-close vocabulary (a pre-v14 file can never record an orderly
    /// exit — the omission there is the downgrade discipline, not a crash
    /// signal), it never received a `session_closed` record, and it is not
    /// a degraded row (contract 194 — the unclean face must not point the
    /// operator at a file no resume action can open). The single
    /// source of the rule — the CLI startup face must not re-derive it.
    #[must_use]
    pub fn is_unclean_candidate(&self) -> bool {
        self.degraded.is_none()
            && self.raw_version >= SESSION_VERSION_RESUME_SURFACE
            && !self.closed
            && self.event_count > 0
    }
}

/// Audit export projection format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Jsonl,
    Csv,
}

/// The on-disk session store rooted at `<project>/.shadow`.
///
/// Appends keep a per-session count cache (`own_events`) and fork-point cache
/// so consecutive appends do not rescan the whole JSONL per event (quadratic
/// over long sessions). The caches are advisory: a hit is validated against
/// the file's mtime/size, and a miss falls back to counting the file, so
/// external writers to the same session stay correct.
#[derive(Debug, Clone)]
pub struct SessionStore {
    root: PathBuf,
    counts: std::sync::Arc<std::sync::RwLock<std::collections::HashMap<String, CountEntry>>>,
    fork_points: std::sync::Arc<std::sync::RwLock<std::collections::HashMap<String, Option<u64>>>>,
    /// Serializes the append critical section (count read → seq numbering →
    /// write → count-cache update) across the SAME store instance's writers,
    /// uniformly on every platform (contract 003, the 2026-09-24 review
    /// revision). The memory-task sink and the turn loop append to one
    /// session file concurrently; on unix the `flock` below already orders
    /// them, but the non-unix guard is a no-op, so without this mutex two
    /// writers could read the same cached count and allocate the same
    /// `start_seq`. On unix this is the same-process equivalent of the
    /// `flock`; cross-process ordering stays the `flock`'s job.
    append_lock: std::sync::Arc<std::sync::Mutex<()>>,
    /// The session's debug sink (REQ-SHADOW-DEBUG): one row per append batch,
    /// with the batch's row count and its wall time. Inert until the host
    /// installs one, so an unarmed session pays a virtual call per batch.
    debug: shadow_debug::SinkHandle,
}

impl Default for SessionStore {
    /// The default is the inert debug sink plus empty caches; every other
    /// field is a plain container, so the derive would have worked had the
    /// sink a `Default` (it does not — it is a trait object).
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            counts: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
            fork_points: std::sync::Arc::new(std::sync::RwLock::new(
                std::collections::HashMap::new(),
            )),
            append_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            debug: std::sync::Arc::new(shadow_debug::NullSink),
        }
    }
}

/// The mtime + size of a session file at the time its count was cached, used
/// to detect an external writer between appends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: std::time::SystemTime,
    len: u64,
}

impl Default for FileStamp {
    /// A missing/empty file stamp: epoch mtime and zero length.
    fn default() -> Self {
        Self {
            modified: std::time::UNIX_EPOCH,
            len: 0,
        }
    }
}

/// One count-cache entry: the appended-event count, the file stamp the
/// count was valid for, and the exact child-log dedup cursor — the
/// (ts, source seq) of the last SOURCE event this process wrote (contract
/// 213 revision). `None` for session rows and on any cache miss.
type CountEntry = (u64, FileStamp, Option<(chrono::DateTime<chrono::Utc>, u64)>);

/// Generates a session id in the store's own vocabulary (a uuid v7 — the
/// same source [`SessionStore::create`] draws from). Exists for
/// session-scoped consumers that keep no rollout session of their own but
/// must key a companion store on a valid id (the rpc face, contract 065
/// exemption).
#[must_use]
pub fn generate_session_id() -> String {
    Uuid::now_v7().to_string()
}

/// The `<session_id>.jsonl` session file name — the single naming source
/// (97afaf5 review F17: `shadow-core`'s dream session-count gate kept a
/// hand-written copy of this format and would silently miscount if the
/// store ever changed the shape).
#[must_use]
pub fn session_file_name(session_id: &str) -> String {
    format!("{session_id}.jsonl")
}

/// The `<session_id>.todo.json` companion-store file name — the single
/// naming source for the contract-174 task sidecar (2026-10-09 review F4:
/// the reaper and the write side each kept a hand-written copy; a layout
/// change would have the reaper silently reap nothing again while both
/// faces stayed green). The write side (`shadow-core`'s `TaskStore::path`)
/// and the sweep's dry-run/wet accounting both read THIS face.
#[must_use]
pub fn todo_file_name(session_id: &str) -> String {
    format!("{session_id}.todo.json")
}

impl SessionStore {
    /// Creates a store rooted at `<project>/.shadow`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            counts: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
            fork_points: std::sync::Arc::new(std::sync::RwLock::new(
                std::collections::HashMap::new(),
            )),
            append_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            debug: std::sync::Arc::new(shadow_debug::NullSink),
        }
    }

    /// Installs the session's debug sink (REQ-SHADOW-DEBUG).
    #[must_use]
    pub fn with_debug_sink(mut self, sink: shadow_debug::SinkHandle) -> Self {
        self.debug = sink;
        self
    }

    /// The `<project>/.shadow` store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `<project>/.shadow/sessions` directory.
    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    /// Sweeps expired session files (contract 193 cleanup, 2026-10-03): a
    /// `.jsonl` whose mtime predates `now - retention` is deleted unless it
    /// is `active`, sits on a SURVIVING session's fork-ancestor chain, or is
    /// the chain of the active session itself — `resume` splices parent
    /// files' events, so deleting an ancestor breaks every descendant, and
    /// the exemption must hold when the resumed session is itself stale
    /// (2026-10-03 review F-1: the active session joins the ancestor walk
    /// regardless of its own staleness). Per-file failures count into
    /// `skipped` and never abort the sweep. With `commit` false the same
    /// candidate set is computed and reported while nothing is deleted (the
    /// gc `--dry-run` face).
    ///
    /// Liveness reads mtime, and `resume`/`create` freshen it (review F-4):
    /// the moment a session returns to use it leaves the stale set in EVERY
    /// process, so a concurrent sweep or a manual `shadow gc` cannot delete
    /// a session another instance is driving out from under it.
    #[must_use]
    pub fn sweep_expired_sessions(
        &self,
        retention: Duration,
        now: SystemTime,
        active: Option<&str>,
        commit: bool,
    ) -> SessionSweepReport {
        struct Candidate {
            id: String,
            stale: bool,
            size: u64,
        }
        let Some(cutoff) = now.checked_sub(retention) else {
            return SessionSweepReport::default();
        };
        let mut report = SessionSweepReport::default();
        // The sweep lists RAW `.jsonl`-named entries rather than
        // `session_ids` (the 165 single-list-face) on purpose: a
        // pathological non-file squatting on a session name must land in
        // the sweep's failure accounting, never silently escape cleanup.
        // Each candidate carries its stat out of this ONE pass (review
        // F-13) — staleness, the survivor walk and the byte total reuse it
        // instead of re-statting per loop — and a stat failure is failure
        // accounting too, not a silent escape.
        let mut candidates: Vec<Candidate> = Vec::new();
        for entry in fs::read_dir(self.sessions_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".jsonl").map(ToOwned::to_owned) else {
                // A bare `<session-id>/` directory is a live session's
                // subagent tree — legitimate layout, never counted.
                if entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
                    continue;
                }
                // Crash-residue phase (batch 4c2, third-party review
                // rollout N-4): `atomic::write_file`'s staging sibling
                // orphaned by a killed process sat here forever — invisible
                // to the `.jsonl`-only listing, one file per crash. Older
                // than the SAME retention cutoff it cannot belong to a
                // live writer (a live writer is sub-second): remove it
                // (commit-gated) and count it apart from `deleted`.
                if name.contains(".tmp.") {
                    let stale = entry
                        .metadata()
                        .ok()
                        .and_then(|metadata| metadata.modified().ok())
                        .is_some_and(|mtime| mtime < cutoff);
                    if stale
                        && (!commit || fs::remove_file(self.sessions_dir().join(&name)).is_ok())
                    {
                        // Counted on the dry run (would-remove, the report's
                        // dry-run semantics) and on a successful removal.
                        report.residue_removed += 1;
                    } else if stale {
                        report.skipped += 1;
                    }
                }
                continue;
            };
            // FH-11 (batch 4c2, third-party review): a non-FILE entry
            // squatting on a session `.jsonl` name counted as a would-delete
            // on the dry run and a skip on the wet run — the two faces
            // disagreed. Classifying it here makes BOTH faces count a skip
            // (the same face-consistent accounting the stat-failure arm
            // already uses).
            if !entry.file_type().is_ok_and(|file_type| file_type.is_file()) {
                report.skipped += 1;
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                report.skipped += 1;
                continue;
            };
            let Ok(mtime) = metadata.modified() else {
                report.skipped += 1;
                continue;
            };
            candidates.push(Candidate {
                id,
                stale: mtime < cutoff,
                size: metadata.len(),
            });
        }
        // The protected set: the active session, plus every fork ANCESTOR
        // of a surviving session (resume/checkpoint_facts splice parent
        // files' events, so deleting an ancestor breaks the descendant).
        // The active session joins the walk EVEN when it is itself stale —
        // its exemption without the walk is what deleted its ancestors
        // under a resuming user (review F-1). The walk starts at each
        // survivor's parent and the insert-guard short-circuits shared
        // chains already walked.
        let mut protected: HashSet<String> = HashSet::new();
        if let Some(active) = active {
            protected.insert(active.to_owned());
        }
        let survivor =
            |candidate: &Candidate| !candidate.stale || active == Some(candidate.id.as_str());
        for candidate in candidates.iter().filter(|candidate| survivor(candidate)) {
            let mut cursor = self
                .header(&candidate.id)
                .ok()
                .and_then(|header| header.parent_id);
            while let Some(id) = cursor
                && protected.insert(id.clone())
            {
                cursor = self.header(&id).ok().and_then(|header| header.parent_id);
            }
        }
        for candidate in candidates {
            if protected.contains(&candidate.id) || !candidate.stale {
                continue;
            }
            let path = self.sessions_dir().join(session_file_name(&candidate.id));
            if !commit {
                let artifacts = self.session_artifact_bytes(&candidate.id);
                report.deleted.push(candidate.id);
                report.bytes += candidate.size + artifacts;
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    self.reap_session_artifacts(&candidate.id, &mut report);
                    report.deleted.push(candidate.id);
                    report.bytes += candidate.size;
                }
                Err(_) => report.skipped += 1,
            }
        }
        report
    }

    /// The byte size of one session's companion artifacts (the contract-194
    /// facts sidecar, the contract-174 todo store and the contract-211
    /// subagent tree): the dry-run face counts them into the report so it
    /// states the same reclaim total the wet run delivers (review F-3
    /// parity). The id is validated first — a pathological name must never
    /// widen into a directory walk.
    fn session_artifact_bytes(&self, session_id: &str) -> u64 {
        if self.session_path(session_id).is_err() {
            return 0;
        }
        let sidecar = self.sessions_dir().join(format!("{session_id}.facts.json"));
        let todo = self.sessions_dir().join(todo_file_name(session_id));
        let tree = self.sessions_dir().join(session_id);
        fs::metadata(&sidecar).map_or(0, |metadata| metadata.len())
            + fs::metadata(&todo).map_or(0, |metadata| metadata.len())
            + tree_bytes(&tree)
    }

    /// Discards a session THIS caller created and never adopted.
    ///
    /// The manual compaction round forks its child before the summary request,
    /// so a cancelled or failed round would otherwise leave that child behind:
    /// header-only, invisible to the list face (nothing resumable), and
    /// unreachable by resume — it would sit until the retention sweep. The
    /// removal reuses the sweep's own artifact set instead of re-listing the
    /// shapes (a second cleanup face is how the sweep's own sidecar leak came
    /// back, review F-5).
    ///
    /// Errors surface to the caller, which decides whether they matter: on a
    /// cancelled round the round's own error is what the operator needs to
    /// read, and the retention sweep is the backstop for the residue.
    ///
    /// # Errors
    ///
    /// [`SessionError::SessionIdInvalid`] for a name that cannot be a session
    /// (the id is validated before any path is built) and [`SessionError::Io`]
    /// when the stream file exists but cannot be removed. A session that is
    /// already gone is a success — the postcondition is "no such session".
    pub fn discard_session(&self, session_id: &str) -> Result<(), SessionError> {
        let path = self.session_path(session_id)?;
        let mut report = SessionSweepReport::default();
        self.reap_session_artifacts(session_id, &mut report);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(SessionError::Io {
                path,
                source: error,
            }),
        }
    }

    /// Reaps one deleted session's companion artifacts: the facts sidecar
    /// and the subagent run-log tree. The `.jsonl` enumeration never matched
    /// either shape, so without this the cleanup face leaked exactly the
    /// data it reaps (review F-5). Failures count into `skipped` and never
    /// abort; only successful removals add to the byte total.
    fn reap_session_artifacts(&self, session_id: &str, report: &mut SessionSweepReport) {
        if self.session_path(session_id).is_err() {
            return;
        }
        let sidecar = self.sessions_dir().join(format!("{session_id}.facts.json"));
        // The contract-174 todo store rides the same fate (user-observed
        // residue, 2026-10-09): a shape the `.jsonl` sweep never matched.
        let todo = self.sessions_dir().join(todo_file_name(session_id));
        let tree = self.sessions_dir().join(session_id);
        let sidecar_bytes = fs::metadata(&sidecar).map_or(0, |metadata| metadata.len());
        let todo_bytes = fs::metadata(&todo).map_or(0, |metadata| metadata.len());
        let tree_size = tree_bytes(&tree);
        let mut reclaimed = 0;
        match fs::remove_file(&sidecar) {
            Ok(()) => reclaimed += sidecar_bytes,
            Err(_) if sidecar.exists() => report.skipped += 1,
            Err(_) => {}
        }
        match fs::remove_file(&todo) {
            Ok(()) => reclaimed += todo_bytes,
            Err(_) if todo.exists() => report.skipped += 1,
            Err(_) => {}
        }
        if tree.is_dir() {
            if fs::remove_dir_all(&tree).is_ok() {
                reclaimed += tree_size;
            } else {
                report.skipped += 1;
            }
        }
        report.bytes += reclaimed;
    }

    /// The union of every checkpoint-referenced blob hash across the
    /// surviving sessions (contract 193 cleanup): the mark set the blob
    /// sweep spares. Each session contributes its OWN file's checkpoint
    /// lines — no ancestor chain is required, so a descendant whose parent
    /// file is missing or unreadable still marks its own references (review
    /// F-2; the inherited references arrive through the ancestor's own row
    /// in the union, the same shape the rewind projection splices). Rows in
    /// `skip` are ignored — the gc pass passes the session sweep's deleted
    /// ids so the dry-run face reports the same candidate set the wet run
    /// acts on (review F-3). The scan routes every line through the SAME
    /// migration transform `read_session`/`read_list_facts` use (034
    /// discipline); a line that refuses to parse is skipped, never fatal —
    /// an over-marked blob is merely kept longer, an unmarked one is
    /// destroyed.
    #[must_use]
    pub fn checkpoint_referenced_hashes(
        &self,
        skip: &HashSet<String>,
        after: Option<std::time::SystemTime>,
    ) -> HashSet<String> {
        let mut hashes = HashSet::new();
        for id in self.session_ids() {
            if skip.contains(&id) {
                continue;
            }
            // Direct join, not `session_path`: the id came FROM this
            // directory listing, so the roundtrip must be the exact file
            // the mark covers — a strict validation would silently drop
            // pathological-but-listed names out of the accounting.
            let path = self.sessions_dir().join(session_file_name(&id));
            Self::collect_own_checkpoint_hashes(&id, &path, &mut hashes, after);
        }
        hashes
    }

    /// Collects one session file's own checkpoint hashes. Files within the
    /// size ceiling go through the full transform; an oversized file
    /// (rejected by every loader) still gets a raw streaming pass — the
    /// over-mark is the safe direction, the ceiling is only about not
    /// doubling the file in memory.
    fn collect_own_checkpoint_hashes(
        session_id: &str,
        path: &Path,
        hashes: &mut HashSet<String>,
        after: Option<std::time::SystemTime>,
    ) {
        let Ok(metadata) = fs::metadata(path) else {
            return;
        };
        // FH-6 (2026-10-05 批3c修订): a session file last written BEFORE
        // the oldest blob's mtime cannot reference any on-disk blob — a
        // blob is written before the session append that references it
        // (program order + fsync) and filesystem mtimes floor to the same
        // granularity, so the ordering survives the coarse clock (strict
        // `<` keeps equal-mtime sessions in the scan, the safe side).
        // Skipped files cost a stat instead of a full read+parse.
        if let Some(after) = after
            && let Ok(mtime) = metadata.modified()
            && mtime < after
        {
            return;
        }
        if metadata.len() > SESSION_SIZE_LIMIT {
            let Ok(file) = fs::File::open(path) else {
                return;
            };
            for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
                collect_line_hashes(&line, hashes);
            }
            return;
        }
        let Ok(bytes) = fs::read(path) else {
            return;
        };
        let content = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = content.lines().collect();
        let Some((header_line, event_lines)) = lines.split_first() else {
            return;
        };
        let migrated = gate_version(header_line, session_id)
            .ok()
            .and_then(|_| shadow_contract::migrate_session(&lines).ok());
        match migrated {
            Some(migrated) => {
                for line in migrated.lines.iter().skip(1) {
                    collect_line_hashes(line, hashes);
                }
            }
            // Untransformable (too new, corrupt header): the raw pass keeps
            // whatever still parses in the wire shape.
            None => {
                for line in event_lines.iter().copied() {
                    collect_line_hashes(line, hashes);
                }
            }
        }
    }

    /// The project root this store lives under — the inverse of the layout
    /// fact `<project>/.shadow` (review F-15): the gc face derives the blob
    /// pool from this instead of re-deriving the layout in the CLI.
    #[must_use]
    pub fn project_root(&self) -> &Path {
        self.root.parent().unwrap_or(&self.root)
    }

    /// True when the session file exists on disk — the cheap presence probe
    /// the startup faces reconcile their notices against after the sweep
    /// (review F-8).
    #[must_use]
    pub fn session_exists(&self, session_id: &str) -> bool {
        self.session_path(session_id)
            .is_ok_and(|path| path.is_file())
    }

    /// The wire version of one session's header (2026-10-03 review F-2
    /// probe): persistence faces consult it so a snapshot the FILE cannot
    /// speak (pre-v28 vocabulary — the append projection omits the line
    /// for that file's version) surfaces as a warning instead of a silent
    /// loss. A missing file (fresh session) reads as the current version,
    /// the same default `header_version` uses for the append projection.
    #[must_use]
    pub fn session_wire_version(&self, session_id: &str) -> Option<u32> {
        let path = self.session_path(session_id).ok()?;
        Self::header_version(&path).ok()
    }

    /// The LAST `workspace_dirs_changed` snapshot across one session's
    /// fork chain (2026-10-03 review F-10): the dedup baseline the
    /// persistence faces compare against, without the full `resume` load
    /// (chain splice, per-line migration, message reconstruction, mtime
    /// touch). A raw per-file line scan, DESCENDANT-first — the chain
    /// splice writes ancestor events ahead of the child's, so the nearest
    /// file holding any snapshot wins with its own last line, the same
    /// truth order `restore_workspace_dirs` reads. An unreadable file ends
    /// the walk; a visited guard clamps a pathological self-parent cycle.
    #[must_use]
    pub fn last_workspace_dirs_snapshot(&self, session_id: &str) -> Option<Vec<String>> {
        let mut cursor = Some(session_id.to_owned());
        let mut visited = HashSet::new();
        while let Some(id) = cursor {
            if !visited.insert(id.clone()) {
                break;
            }
            let path = self.sessions_dir().join(session_file_name(&id));
            if let Some(found) = Self::scan_file_for_workspace_dirs(&path) {
                return Some(found);
            }
            cursor = self.header(&id).ok().and_then(|header| header.parent_id);
        }
        None
    }

    /// The last `workspace_dirs_changed` line in ONE session file, parsed
    /// raw (no migration transform — the kind is v28 vocabulary, so any
    /// file containing it already speaks a shape this reader accepts).
    fn scan_file_for_workspace_dirs(path: &Path) -> Option<Vec<String>> {
        // Reverse line walk with a byte prefilter (batch 4c2, third-party
        // review rollout N-2): every /add-dir re-scanned every fork-chain
        // file LINE BY LINE through the full Event deserializer — parse
        // cost on a long session, paid per add. The kind tag is a stable
        // JSON literal, so a `contains` check skips non-candidates at
        // byte-copy speed and only matching lines deserialize; walking from
        // the END returns at the first (most recent) snapshot, so the
        // common case pays a tail scan instead of a whole-file parse. The
        // returned value is unchanged: the LAST snapshot in the file, the
        // same truth order the previous forward walk produced.
        //
        // Review round 2 (R10): the scan reads BACKWARD in bounded windows
        // (64 KiB) instead of materializing the whole file — a decades-long
        // session stays O(window) memory, and a file that is not valid
        // UTF-8 no longer fails the whole scan (windows decode lossily,
        // matching the line-skipping discipline). A line longer than the
        // window bridges carries; a pathological single line past the
        // carry cap falls back to the one-shot whole read.
        const KIND_TAG: &str = "\"workspace_dirs_changed\"";
        const WINDOW: u64 = 64 * 1024;
        const CARRY_CAP: usize = 4 * 1024 * 1024;
        let mut file = fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let mut carry = String::new();
        let mut scanned: u64 = 0;
        let mut window = vec![0_u8; WINDOW as usize];
        loop {
            let block = WINDOW.min(len - scanned);
            let start = len - scanned - block;
            file.seek(SeekFrom::Start(start)).ok()?;
            file.read_exact(&mut window[..block as usize]).ok()?;
            let head = String::from_utf8_lossy(&window[..block as usize]).into_owned();
            let combined = format!("{head}{carry}");
            // The first line of the oldest block may be cut by the window
            // edge — leave it to the NEXT (older) window, except at the
            // file's very start where it is whole.
            let (body, new_carry) = if start == 0 {
                (combined.as_str(), "")
            } else {
                match combined.find('\n') {
                    Some(i) => (&combined[i + 1..], &combined[..=i]),
                    None => ("", combined.as_str()),
                }
            };
            for line in body.lines().rev() {
                let trimmed = line.trim();
                if trimmed.is_empty() || !trimmed.contains(KIND_TAG) {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<Event>(trimmed) else {
                    continue;
                };
                if let EventKind::WorkspaceDirsChanged { dirs } = event.kind {
                    return Some(dirs);
                }
            }
            new_carry.clone_into(&mut carry);
            scanned += block;
            if scanned >= len {
                return None;
            }
            if carry.len() > CARRY_CAP {
                // A single line beyond the window budget: fall back to the
                // one-shot whole read (rare pathological shape).
                let text = fs::read_to_string(path).ok()?;
                for line in text.lines().rev() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || !trimmed.contains(KIND_TAG) {
                        continue;
                    }
                    let Ok(event) = serde_json::from_str::<Event>(trimmed) else {
                        continue;
                    };
                    if let EventKind::WorkspaceDirsChanged { dirs } = event.kind {
                        return Some(dirs);
                    }
                }
                return None;
            }
        }
    }

    /// Freshens a session file's mtime to `now` (review F-4): resume is the
    /// moment a stale session returns to use, and the freshen makes mtime
    /// the cross-process liveness signal the sweep reads — the resumed
    /// session and every chain file leave the stale set in every process,
    /// not just the one holding the exemption. Best-effort: a read-only
    /// store resumes without the touch.
    fn touch_session(&self, session_id: &str) {
        let Ok(path) = self.session_path(session_id) else {
            return;
        };
        // Only a file the sweep would call stale needs the liveness touch:
        // fresh files keep their mtime — and the append count-cache stamp
        // that rides it (a gratuitous touch would demote every subsequent
        // append to a full recount).
        let stale = fs::metadata(&path).ok().is_some_and(|metadata| {
            metadata.modified().ok().is_some_and(|mtime| {
                std::time::SystemTime::now()
                    .duration_since(mtime)
                    .is_ok_and(|age| age >= Duration::from_secs(SESSION_RETENTION_SECS))
            })
        });
        if !stale {
            return;
        }
        let Ok(file) = OpenOptions::new().write(true).open(&path) else {
            return;
        };
        let _ =
            file.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now()));
    }

    /// The session ids present in the store, sorted (contract 165 review
    /// fix: the store owns session enumeration — one list face for every
    /// consumer, instead of per-caller suffix filters that drift). A missing
    /// or unreadable sessions directory yields an empty list.
    #[must_use]
    pub fn session_ids(&self) -> Vec<String> {
        let mut ids = std::fs::read_dir(self.sessions_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                if !entry.file_type().ok().is_some_and(|t| t.is_file()) {
                    return None;
                }
                let os_name = entry.file_name();
                let name = os_name.to_string_lossy().into_owned();
                name.strip_suffix(".jsonl").map(ToOwned::to_owned)
            })
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    /// Creates the sessions directory with private (0700) permissions, so the
    /// user prompts and tool payloads stored there are not world-readable
    /// (contract 046).
    fn ensure_sessions_dir(&self) -> Result<(), SessionError> {
        let dir = self.sessions_dir();
        create_sessions_dir(&dir)?;
        Ok(())
    }

    fn session_path(&self, session_id: &str) -> Result<PathBuf, SessionError> {
        validate_session_id(session_id)?;
        Ok(self.sessions_dir().join(session_file_name(session_id)))
    }

    /// The mtime + size stamp of a session file, or `None` when it does not
    /// exist.
    fn file_stamp(path: &Path) -> Option<FileStamp> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(FileStamp {
            modified: metadata.modified().ok()?,
            len: metadata.len(),
        })
    }

    /// Creates a fresh root session and returns its id.
    ///
    /// # Errors
    ///
    /// Returns an error when the sessions directory cannot be created.
    pub fn create(
        &self,
        model: &str,
        startup_profile: shadow_protocol::StartupProfile,
    ) -> Result<String, SessionError> {
        self.create_session(&SessionHeader::new(
            generate_session_id(),
            model.to_owned(),
            startup_profile,
        ))
    }

    /// Creates a fork of `parent_id`, inheriting the parent prefix up to
    /// `fork_at` (the parent event `seq` to inherit through, inclusive).
    ///
    /// The child INHERITS the parent's startup profile (contract 205): a
    /// fork-at-zero continuation or a rewind branch keeps the session face
    /// it forked from — the store owns the invariant, callers cannot
    /// drift it. The parent header parses through the SAME strict single
    /// parser the resume face uses: a profile word serde cannot classify is
    /// a loud [`SessionError::Corrupt`], never a silently-Full fork of a
    /// session resume itself would refuse.
    ///
    /// # Errors
    ///
    /// Returns an error when the parent session is unknown, `fork_at` is
    /// missing (a fork must bound its inherited prefix or the child's own seqs
    /// would collide with the parent's), the parent header fails the strict
    /// header parse, or the fork file cannot be written.
    pub fn fork(
        &self,
        parent_id: &str,
        model: &str,
        fork_at: Option<u64>,
    ) -> Result<String, SessionError> {
        let parent_path = self.session_path(parent_id)?;
        if !parent_path.exists() {
            return Err(SessionError::UnknownParent {
                parent_id: parent_id.to_owned(),
            });
        }
        let fork_at = fork_at.ok_or_else(|| SessionError::ForkPointRequired {
            parent_id: parent_id.to_owned(),
        })?;
        let parent_header = parse_header(&read_header_line(&parent_path)?).map_err(|detail| {
            SessionError::Corrupt {
                path: parent_path.clone(),
                detail,
            }
        })?;
        let header = SessionHeader::fork_of(
            parent_id.to_owned(),
            Uuid::now_v7().to_string(),
            model.to_owned(),
            parent_header.startup_profile,
        );
        let session_id = header.session_id.clone();
        self.write_header(&header, Some(fork_at))?;
        Ok(session_id)
    }

    fn create_session(&self, header: &SessionHeader) -> Result<String, SessionError> {
        let session_id = header.session_id.clone();
        self.write_header(header, None)?;
        Ok(session_id)
    }

    /// Writes the header line for a session, fsyncing the file AND its parent
    /// directory so a freshly created / forked session survives a crash — a
    /// header sitting only in the page cache can vanish with the new directory
    /// entry (contract 052).
    fn write_header(
        &self,
        header: &SessionHeader,
        fork_at: Option<u64>,
    ) -> Result<(), SessionError> {
        self.ensure_sessions_dir()?;
        let line = header_line(header, fork_at);
        let path = self.session_path(&header.session_id)?;
        write_append_synced(&path, &line).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        if let Some(dir) = path.parent() {
            fsync_dir(dir).map_err(|source| SessionError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        // The sidecar facts are born with the session (contract 194): a
        // fresh root session carries zeros; a fork carries its inherited
        // prefix so the list face never rebuilds the parent chain to count
        // what the fork point already states.
        if let Some(stamp) = Self::file_stamp(&path) {
            self.write_facts(
                &header.session_id,
                &FactsFile {
                    event_count: 0,
                    title: None,
                    first_prompt: None,
                    closed: false,
                    inherited_count: fork_at,
                    raw_version: header.version.0,
                    stamp: stamp.to_facts(),
                },
            );
        }
        Ok(())
    }

    /// Appends one event to the session, assigning the next append `seq`.
    ///
    /// A forked session continues numbering after its inherited parent prefix
    /// (`fork_point`), so the concatenated resume stream stays seq-unique. The
    /// count + write runs under an exclusive file lock so two concurrent
    /// writers (cross-process) cannot both allocate the same seq (contract
    /// 052); the in-process count cache keeps the hot path O(1).
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown or the write fails.
    pub fn append(&self, session_id: &str, event: &Event) -> Result<(), SessionError> {
        let path = self.session_path(session_id)?;
        // An unknown (well-formed) id is refused before any filesystem
        // effect (review RO-2): `FlockGuard::lock_creatable` creates on
        // open, so locking
        // first would leave a 0-byte orphan `.jsonl` behind and then
        // surface the miss downstream as `Corrupt` instead of the
        // documented `NotFound`.
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        // The append critical section is one unit (contract 003, the
        // 2026-09-24 review revision): the count read, the seq allocation,
        // the write and the count-cache bump must not interleave with the
        // same store's other writer (the memory sink vs the turn loop), or
        // both allocate the same start_seq on platforms without flock.
        let _append_lock = shadow_protocol::lock::lock(&self.append_lock);
        let _lock = FlockGuard::lock_creatable(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        ensure_newline_terminated(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let own_events = self.cached_count(&path, session_id)?;
        let inherited = self.fork_point(session_id)?.unwrap_or(0);
        let mut appended = event.clone();
        // Seq continues after the inherited prefix plus the child's own events.
        appended.seq = inherited + own_events + 1;
        let line = serde_json::to_string(&appended).expect("event serializes");
        let pre_stamp = Self::file_stamp(&path);
        write_append_synced(&path, &line).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        self.bump_count(session_id, &path);
        self.refresh_facts_after_append(
            &path,
            session_id,
            std::slice::from_ref(&appended),
            1,
            pre_stamp,
        );
        Ok(())
    }

    /// Reads the cached own-event count for a session, validating the cache
    /// against the file's current stamp so an external writer's appends are
    /// reflected (falling back to a full count on a miss or a stamp change).
    fn cached_count(&self, path: &Path, session_id: &str) -> Result<u64, SessionError> {
        let stamp = Self::file_stamp(path);
        if let Ok(counts) = self.counts.read()
            && let Some((n, cached_stamp, _)) = counts.get(session_id)
            && Some(*cached_stamp) == stamp
        {
            return Ok(*n);
        }
        let n = count_events(path)?;
        if let Ok(mut counts) = self.counts.write() {
            counts.insert(session_id.to_owned(), (n, stamp.unwrap_or_default(), None));
        }
        Ok(n)
    }

    /// Bumps the cached own-event count after a successful append, refreshing
    /// the stamp so the next append's cache check hits (O(1), not a full
    /// re-count) — the previous stamp was taken before this write and would
    /// otherwise always miss (contract 052).
    fn bump_count(&self, session_id: &str, path: &Path) {
        let stamp = Self::file_stamp(path).unwrap_or_default();
        if let Ok(mut counts) = self.counts.write() {
            let entry = counts
                .entry(session_id.to_owned())
                .or_insert((0, stamp, None));
            entry.0 += 1;
            entry.1 = stamp;
        }
    }

    /// Appends a batch of events, assigning sequential seqs in one pass.
    ///
    /// A turn's events are appended together so the session file is not
    /// re-scanned once per event (each single [`Self::append`] re-counts the
    /// file, which is quadratic over a long session).
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown or the write fails.
    pub fn append_batch(&self, session_id: &str, events: &[Event]) -> Result<(), SessionError> {
        let started = std::time::Instant::now();
        let result = self.append_batch_inner(session_id, events);
        if !events.is_empty() {
            // REQ-SHADOW-DEBUG (store channel): one row per batch. The row
            // names the count and the wall time — the two facts that answer
            // "is persistence the thing that is slow".
            let rows = events.len();
            let ok = result.is_ok();
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let session = session_id.to_owned();
            shadow_debug::emit_if_armed(&*self.debug, || {
                shadow_debug::DebugEvent::new(
                    shadow_debug::DebugChannel::Store,
                    format!(
                        "append session={session} rows={rows} ok={ok} duration_ms={elapsed_ms}"
                    ),
                )
                .field("rows", rows)
                .field(shadow_debug::field::FIELD_OK, ok)
                .field(shadow_debug::field::FIELD_DURATION_MS, elapsed_ms)
            });
        }
        result
    }

    /// The append body, unchanged except for its name: the wrapper above is
    /// the only place measuring it.
    fn append_batch_inner(&self, session_id: &str, events: &[Event]) -> Result<(), SessionError> {
        if events.is_empty() {
            return Ok(());
        }
        // Validation before any path-layer work (review fix): the subagent
        // divert joins the session id into child-log paths, so the id must
        // already be vetted by the time the divert runs — an invalid id
        // errors here with zero filesystem side effect instead of creating
        // directories ahead of the parent face's rejection.
        let path = self.session_path(session_id)?;
        // Same unknown-id refusal as `append` (review RO-2), and it must
        // run BEFORE the all-live-only divert below: the divert joins the
        // id into child-log paths, so an unknown parent id must not be
        // able to spawn a child-log directory either.
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        // The persistence projection (contract 155): contiguous delta runs
        // merge into whole-block events here — the single point every
        // persistence path (run / interactive / rpc / serve / subagent
        // child) funnels through, so a session file records one line per
        // reasoning or assistant block. The live broadcast stream is
        // untouched; the single-event `append` path passes through
        // unchanged (prompt / terminal events are never deltas).
        //
        // The summary-persistence predicate (contract 187, 187-F1/F2/F3
        // review fix): the subagent payload stream (origin-bearing deltas,
        // tool calls/results, per-child usage frames) stays live-only, so
        // the exclusion is enforced AT the write boundary instead of at
        // each caller's push site — the four entry modes cannot drift into
        // different disk faces, and the live flusher can push every
        // received event (a filtered push used to strand its cursor on a
        // never-pushed seq, breaking the contiguous prefix for the rest of
        // the turn). `Error` events persist even when child-attributed: a
        // delegation failure is part of the operator-visible transcript.
        let summary: Vec<Event> = events
            .iter()
            .filter(|event| event.kind.persists_mid_turn(event.origin.as_ref()))
            .cloned()
            .collect();
        if summary.is_empty() {
            // An all-live-only batch lands no parent rows. Child run logs
            // are NOT written here (2026-10-21): the producer side is their
            // single writer ([`Self::append_child_rows`]).
            return Ok(());
        }
        //
        // The projection is version-aware (contract 155 review fix): the
        // whole-block kinds are v6 vocabulary, so a batch destined for an
        // older-header file (resume-and-append on a pre-v6 session) is
        // written as one complete-text DELTA line per run instead — the
        // same line-count win inside the old vocabulary. A new binary can
        // therefore never leave a pre-v6 file holding lines that file's
        // schema never defined (which would surface as Corrupt, not
        // VersionTooNew, on an older reader).
        // The append critical section is one unit (contract 003, the
        // 2026-09-24 review revision): everything from the count read to the
        // count-cache update holds the in-process mutex, so the second
        // writer (the memory sink racing the turn loop) cannot recompute the
        // same start_seq on platforms without flock. The all-live-only
        // divert above takes this same mutex for its own child-log section
        // (review RO-6); the two paths never nest, so no ordering hazard.
        let _append_lock = shadow_protocol::lock::lock(&self.append_lock);
        let _lock = FlockGuard::lock_creatable(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let consolidated = shadow_protocol::consolidate_deltas_for_version_owned(
            summary,
            Self::header_version(&path)?,
        );
        ensure_newline_terminated(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let own_events = self.cached_count(&path, session_id)?;
        let inherited = self.fork_point(session_id)?.unwrap_or(0);
        let start_seq = inherited + own_events + 1;
        let mut lines = String::new();
        for (index, event) in consolidated.iter().enumerate() {
            let mut appended = event.clone();
            appended.seq = start_seq + index as u64;
            lines.push_str(&serde_json::to_string(&appended).expect("event serializes"));
            lines.push('\n');
        }
        let pre_stamp = Self::file_stamp(&path);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        // Write + fsync so a crash mid-append cannot leave a torn tail that
        // never reaches the disk; the read side trims any such tail anyway
        // (contract 046).
        //
        // Write boundary (contract 155 review fix): the COUNT advances on a
        // successful write_all — the bytes are on disk from that point, so
        // the next batch must never renumber from the pre-write count (a
        // write-then-sync failure returning Err would otherwise make the
        // caller's retry duplicate the already-written lines under fresh
        // seqs). A sync failure after a successful write is tolerated: the
        // lines reached the page cache, and the torn-tail trimer below
        // already bounds what a power loss can corrupt. sync before write
        // failure still returns Err with no count advance (nothing landed).
        file.write_all(lines.as_bytes())
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        let stamp = Self::file_stamp(&path).unwrap_or(FileStamp {
            modified: std::time::UNIX_EPOCH,
            len: 0,
        });
        if let Ok(mut counts) = self.counts.write() {
            counts.insert(
                session_id.to_owned(),
                (own_events + consolidated.len() as u64, stamp, None),
            );
        }
        if let Err(source) = file.sync_all() {
            // Best-effort durability warning: the lines are on disk for every
            // reader; only a power loss in this window can lose them.
            //
            // Emission goes through the crate's ONE debug surface instead of
            // `eprintln!`. A library writing straight to process stderr is
            // invisible to the sink's level gating and file rotation, lands in
            // the middle of a TUI frame, and cannot be asserted on — this was
            // the only such site in the workspace.
            let session = session_id.to_owned();
            let path_text = path.display().to_string();
            shadow_debug::emit_if_armed(&*self.debug, || {
                shadow_debug::DebugEvent::new(
                    shadow_debug::DebugChannel::Store,
                    format!(
                        "session flush sync failed session={session} path={path_text}: {source}"
                    ),
                )
                .field(shadow_debug::field::FIELD_OK, false)
            });
        }
        self.refresh_facts_after_append(
            &path,
            session_id,
            &consolidated,
            consolidated.len() as u64,
            pre_stamp,
        );
        Ok(())
    }

    /// Appends delegation rows to their per-child run logs (contract 211;
    /// single-writer form 2026-10-21). The subagent runtime is the ONE
    /// writer of every child log — start, the child's records in emission
    /// order (streamed fragments folded into whole blocks), usage, stop — so
    /// the log's (ts, seq) dedup cursor only ever sees a monotone stream.
    /// The parent [`Self::append_batch`] no longer diverts: two writers
    /// interleaving on one child log let a late-landing earlier row fall
    /// below the cursor and vanish.
    ///
    /// # Errors
    ///
    /// [`SessionError::SessionIdInvalid`] for an id the path layer rejects
    /// and [`SessionError::NotFound`] when the parent session does not
    /// exist; per-child write failures stay best-effort and silent.
    pub fn append_child_rows(
        &self,
        session_id: &str,
        events: &[Event],
    ) -> Result<(), SessionError> {
        if events.is_empty() {
            return Ok(());
        }
        let path = self.session_path(session_id)?;
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        let _append_lock = shadow_protocol::lock::lock(&self.append_lock);
        self.persist_subagent_logs(session_id, events);
        Ok(())
    }

    /// Persists one batch's subagent rows into per-child run logs (contract
    /// 211): groups origin-bearing, non-DebugTrace events by
    /// `origin.subagent_id` and appends each group to
    /// `sessions/<session_id>/subagents/<subagent_id>.jsonl` with a
    /// child-file-local dense seq. Parent rows (no origin) never enter, and
    /// the parent file's own projection is byte-for-byte unchanged.
    ///
    /// Call preconditions, both owned by [`Self::append_batch`]: the session
    /// id is already validated (`session_path` ran first), and the parent
    /// face of the batch has landed — a failed parent write diverts nothing,
    /// so a caller that retries the batch cannot strand duplicate child rows.
    ///
    /// Per-child best-effort isolation (the `write_facts` sidecar
    /// precedent): one child's write failure yields silently and never
    /// starves its siblings' logs in the same batch, nor the parent result
    /// this call follows.
    fn persist_subagent_logs(&self, session_id: &str, events: &[Event]) {
        let mut groups: std::collections::BTreeMap<&str, Vec<&Event>> =
            std::collections::BTreeMap::new();
        for event in events {
            let Some(origin) = event.origin.as_ref() else {
                continue;
            };
            // DebugTrace stays live-only for ANY origin (contract 191): the
            // child log is a persistence face, so the same exclusion applies.
            if matches!(event.kind, EventKind::DebugTrace { .. }) {
                continue;
            }
            groups
                .entry(origin.subagent_id.as_str())
                .or_default()
                .push(event);
        }
        for (subagent_id, group) in groups {
            // An origin is data: a crafted child id must never reach the
            // path layer, so unsafe shapes are skipped, not sanitized.
            if !subagent_log::child_id_is_path_safe(subagent_id) {
                continue;
            }
            // Per-group isolation: a failed child yields silently instead of
            // aborting the remaining siblings in this batch.
            let _ = self.append_child_log(session_id, subagent_id, &group);
        }
    }

    /// The ts of the child log's last written line (the DEGRADED dedup
    /// cursor fallback), or `None` when the tail holds no parseable line.
    /// Only reached cross-restart, when the count cache holds no exact
    /// cursor: the line carries the CONSOLIDATED run head's ts, so this
    /// read can under-dedup one boundary run — never used on the
    /// same-process write face. Reads a bounded tail window: the last line
    /// is all the fallback needs, never the whole file.
    fn child_log_last_ts(
        path: &std::path::Path,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>, SessionError> {
        use std::io::Read as _;
        let mut file = fs::File::open(path).map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let len = file
            .metadata()
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .len();
        let window = len.min(8192);
        file.seek(SeekFrom::End(-(i64::try_from(window).unwrap_or(i64::MAX))))
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        // The window may open mid-line: everything before the first newline
        // is a fragment — drop it, then take the last non-empty line.
        let text = String::from_utf8_lossy(&tail);
        let line = text.lines().rfind(|l| !l.trim().is_empty());
        Ok(line
            .and_then(|line| serde_json::from_str::<Event>(line).ok())
            .map(|event| event.ts))
    }

    /// Appends one child's grouped rows to its run-log file, creating the
    /// file — and its directory chain — with the [`SubagentLogHeader`] as
    /// the first line on the child's first batch (contract 211 is lazy: a
    /// session without subagent runs never grows a `subagents/` directory).
    fn append_child_log(
        &self,
        session_id: &str,
        subagent_id: &str,
        group: &[&Event],
    ) -> Result<(), SessionError> {
        let path = subagent_log::log_path(&self.sessions_dir(), session_id, subagent_id);
        // `log_path` always carries a parent directory by construction.
        let Some(dir) = path.parent() else {
            return Ok(());
        };
        fs::create_dir_all(dir).map_err(|source| SessionError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        // The same exclusive lock discipline as the session append (contract
        // 052): a cross-process reader of the child log never sees a torn
        // count, and two writers cannot interleave half a batch.
        let _lock = FlockGuard::lock_creatable(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        // Lock creation leaves an empty file behind, so content length — not
        // existence — decides freshness.
        let fresh = fs::metadata(&path)
            .map(|meta| meta.len() == 0)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        let count = if fresh {
            0
        } else {
            ensure_newline_terminated(&path).map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
            self.cached_count(&path, &Self::child_log_count_key(session_id, subagent_id))?
        };
        // The content-level dedup cursor (contract 213 revision): the same
        // logical event can reach this point twice — a mid-turn flush batch
        // AND the turn-end tail both carry it, and their cursors are
        // independent faces. The EXACT cursor lives in the count cache: the
        // (ts, source seq) of the last SOURCE event this process wrote. The
        // file's own last line cannot serve: the child log records the
        // CONSOLIDATED whole-block projection (contract 155's single
        // consolidation source), whose ts is the run HEAD's — a cursor read
        // back from it sits stale inside every consolidated delta run and
        // re-writes the run's tail on the re-offer. The (ts, seq) pair is
        // lexicographic: ts dominates (the emitter stamps it from one clock
        // and emit order is monotone), and seq breaks same-ts ties within a
        // turn, so a genuinely new event that shares the cursor's ts still
        // lands. The file scan (`child_log_last_ts`) is only the degraded
        // cross-restart fallback: a fresh process reads the consolidated
        // head ts and may under-dedup one boundary run — same-process
        // double-writes, the production face, always take the exact path.
        let key = Self::child_log_count_key(session_id, subagent_id);
        let cached_cursor = if fresh {
            None
        } else {
            let stamp = Self::file_stamp(&path);
            if let Ok(counts) = self.counts.read()
                && let Some((_, cached_stamp, cursor)) = counts.get(&key)
                && Some(*cached_stamp) == stamp
            {
                *cursor
            } else {
                None
            }
        };
        let last_cursor: Option<(chrono::DateTime<chrono::Utc>, Option<u64>)> = match cached_cursor
        {
            Some((ts, seq)) => Some((ts, Some(seq))),
            None if fresh => None,
            None => Self::child_log_last_ts(&path)?.map(|ts| (ts, None)),
        };
        let owned: Vec<Event> = group
            .iter()
            .filter(|event| match last_cursor {
                None => true,
                Some((ts, Some(seq))) => event.ts > ts || (event.ts == ts && event.seq > seq),
                Some((ts, None)) => event.ts > ts,
            })
            .map(|event| (*event).clone())
            .collect();
        if owned.is_empty() {
            return Ok(());
        }
        // The exact dedup cursor rides the count cache below: the (ts,
        // source seq) of the LAST SOURCE event in this batch (emit order is
        // monotone, so owned's last element carries the max pair), not the
        // consolidated head ts the file's last line shows. Read before the
        // projection moves the batch; the cache insert itself still waits
        // for a successful write.
        let cursor = owned
            .last()
            .map(|event| (event.ts, event.seq))
            .expect("owned is non-empty past the early return");
        let consolidated =
            shadow_protocol::consolidate_deltas_for_version_owned(owned, CURRENT_SESSION_VERSION);
        let header = fresh.then(|| {
            let first = group.first().expect("divert groups are non-empty");
            let origin = first
                .origin
                .as_ref()
                .expect("divert group rows carry origin by construction");
            SubagentLogHeader::new(
                session_id.to_owned(),
                subagent_id.to_owned(),
                origin.agent_name.clone(),
                origin.parent_call_id.clone(),
                first.ts,
            )
        });
        subagent_log::write_batch(&path, header.as_ref(), &consolidated, count + 1)?;
        // The count advances only after a successful write (the same
        // write-boundary rule as the session append): a failed child write
        // leaves the cache stale on purpose, so the next append re-counts
        // from the file and the child seq stays dense.
        let stamp = Self::file_stamp(&path).unwrap_or(FileStamp {
            modified: std::time::UNIX_EPOCH,
            len: 0,
        });
        if let Ok(mut counts) = self.counts.write() {
            counts.insert(
                Self::child_log_count_key(session_id, subagent_id),
                (count + consolidated.len() as u64, stamp, Some(cursor)),
            );
        }
        if fresh {
            // fsync every directory whose entries this append may have
            // created: `fsync(file)` does not persist the file's own dirent,
            // and a dirent sitting only in the page cache vanishes with its
            // parent's entry (the contract 052 header-fsync rationale). The
            // chain is `sessions/<id>/subagents/<child>.jsonl`: the file's
            // entry needs the subagents dir synced, the subagents entry needs
            // `sessions/<id>/` synced, and that dir's own entry needs
            // `sessions/` synced. Over-syncing pre-existing levels is cheap
            // and only happens on a child's first batch.
            let _ = fsync_dir(dir);
            if let Some(parent) = dir.parent() {
                let _ = fsync_dir(parent);
                if let Some(grandparent) = parent.parent() {
                    let _ = fsync_dir(grandparent);
                }
            }
        }
        Ok(())
    }

    /// The count-cache key for one child log. It embeds a `/`, which a
    /// validated session id can never contain (the `SessionIdInvalid`
    /// charset), so the key cannot collide with a session row in the same
    /// map.
    fn child_log_count_key(session_id: &str, subagent_id: &str) -> String {
        format!("{session_id}/{subagent_id}")
    }

    /// Loads a session and its full event stream, migrating the schema version
    /// as needed (contract 034: older files migrate forward automatically,
    /// newer files are rejected). Fork children include their parent prefix.
    ///
    /// # Errors
    ///
    /// Returns an error for unknown, corrupt or too-new sessions.
    pub fn load(&self, session_id: &str) -> Result<LoadedSession, SessionError> {
        let (header, events, migrated, raw_version) = self.read_session(session_id)?;
        Ok(LoadedSession {
            header,
            events,
            migrated,
            raw_version,
        })
    }

    /// One page of a session's event stream, addressed by the file's own
    /// dense `seq` (the append-side numbering; see [`WindowAnchor`]).
    ///
    /// Never materializes the file: [`Self::load`] reads all of it, which a
    /// paging face must not do because a session file may be
    /// [`SESSION_SIZE_LIMIT`] while a page is a few hundred events. The two
    /// newest-first anchors walk BACKWARD from the last byte, so a tail page
    /// costs the page plus one 64 KiB chunk instead of the whole stream; the
    /// top-up anchor walks forward and stops as soon as its answer is settled.
    /// Only the page's lines are migrated and parsed.
    ///
    /// Validation reaches the page plus ONE boundary line — the line that
    /// proves whether older content exists. A damaged line further away is not
    /// this read's business (a client that pages to it meets it there), but a
    /// damaged BOUNDARY line is reported: skipping it would make the damage
    /// unreachable, since the next page-up lands on exactly that line
    /// (operator decision 2026-11-04, the price of not reading the prefix).
    ///
    /// The window is a leaf-file window: a fork child pages its OWN lines,
    /// and its dense seqs already start past the inherited prefix, so a
    /// client can page a child exactly like a root session.
    ///
    /// # Errors
    ///
    /// Returns the [`Self::load`] vocabulary: `NotFound` / `TooLarge` /
    /// `Corrupt` / `VersionTooNew` / `SessionIdInvalid`.
    pub fn load_window(
        &self,
        session_id: &str,
        anchor: WindowAnchor,
        limit: usize,
    ) -> Result<EventWindow, SessionError> {
        let path = self.session_path(session_id)?;
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        let len = fs::metadata(&path)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?
            .len();
        if len > SESSION_SIZE_LIMIT {
            return Err(SessionError::TooLarge {
                path: path.clone(),
                limit: SESSION_SIZE_LIMIT,
            });
        }
        // The header is read — and gated — BEFORE any window byte: the
        // version gate must run before migration (contract 046/190), and the
        // backward scan deliberately never walks far enough to meet it. The
        // bounded first-line reader is the same one the fork and version
        // probes use, so a newline-free file cannot stream itself into memory
        // here either.
        let header_line = read_header_line(&path)?;
        if header_line.trim().is_empty() {
            return Err(SessionError::Corrupt {
                path: path.clone(),
                detail: "empty session file: no header line".to_owned(),
            });
        }
        gate_version(&header_line, session_id)?;
        // A zero limit is clamped to one: an empty window cannot express "the
        // newest event", which is the only reason a caller asks for one.
        let limit = limit.max(1);
        let mut file = fs::File::open(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let capture = match anchor {
            WindowAnchor::Tail | WindowAnchor::Before(_) => {
                scan_reverse(&path, &mut file, len, anchor, limit)?
            }
            WindowAnchor::After(after) => {
                // Locate the page start instead of walking the prefix: the
                // anchor names a seq, and seq grows with offset, so the offset
                // is findable by bisection (see `locate_after`).
                match locate_after(&path, &mut file, len, after)? {
                    Ok(Some(offset)) => scan_forward_from(
                        &path,
                        &mut file,
                        anchor,
                        limit,
                        offset,
                        offset > header_end_offset(&path)?,
                    )?,
                    // Nothing is left to top up. Whether content sits BEFORE
                    // the page is a fact about the anchor, not an observation:
                    // any event at or below it means yes.
                    Ok(None) => WindowCapture {
                        lines: Vec::new(),
                        has_more_before: first_event_seq(&path)?.is_some_and(|seq| seq <= after),
                        has_more_after: false,
                    },
                    // The file is not searchable (a damaged or oversized line
                    // breaks the monotone premise). The linear scan owns the
                    // error vocabulary and the page rules, so it decides.
                    Err(()) => scan_forward(&path, &mut file, anchor, limit)?,
                }
            }
        };
        if capture.lines.is_empty() {
            return Ok(EventWindow {
                events: Vec::new(),
                first_seq: None,
                last_seq: None,
                has_more_before: capture.has_more_before,
                has_more_after: capture.has_more_after,
            });
        }
        let mut lines: Vec<&str> = Vec::with_capacity(capture.lines.len() + 1);
        lines.push(header_line.as_str());
        lines.extend(capture.lines.iter().map(|(_, line)| line.as_str()));
        // The migrations apply per line (the header decides which steps are
        // in range; the event transforms carry no cross-line state), so a
        // window migrates exactly like the full stream would.
        let migrated =
            shadow_contract::migrate_session(&lines).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: e.to_string(),
            })?;
        let mut events = Vec::with_capacity(capture.lines.len());
        for line in migrated.lines.iter().skip(1) {
            let event: Event = serde_json::from_str(line).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: format!("invalid event line: {e}"),
            })?;
            events.push(event);
        }
        let first_seq = events.first().map(|event| event.seq);
        let last_seq = events.last().map(|event| event.seq);
        Ok(EventWindow {
            events,
            first_seq,
            last_seq,
            has_more_before: capture.has_more_before,
            has_more_after: capture.has_more_after,
        })
    }

    /// Reads a single session file (no parent walk), running the header AND
    /// the event lines through the contract's single migration transform so
    /// every read path (`load`, `resume`, fork-prefix walks) normalizes old
    /// files identically (contract 034). The header's ORIGINAL on-disk
    /// version rides along as the fourth tuple element (contract 190):
    /// migration rewrites it in place, so it must be captured before
    /// [`shadow_contract::migrate_session`] runs.
    fn read_session(
        &self,
        session_id: &str,
    ) -> Result<(SessionHeader, Vec<Event>, Vec<u32>, u32), SessionError> {
        let path = self.session_path(session_id)?;
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        let len = fs::metadata(&path)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?
            .len();
        if len > SESSION_SIZE_LIMIT {
            return Err(SessionError::TooLarge {
                path: path.clone(),
                limit: SESSION_SIZE_LIMIT,
            });
        }
        // Read as bytes and tolerate invalid UTF-8 in the tail: a torn line
        // that splits a multi-byte character must not brick the whole file
        // with an Io error before the torn-tail trim can run (contract 052).
        // Valid JSONL content is UTF-8, so only the torn tail is lossy.
        let bytes = fs::read(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let content = String::from_utf8_lossy(&bytes).into_owned();
        let ends_with_newline = content.ends_with('\n');
        let mut header_line = String::new();
        let mut event_lines: Vec<&str> = Vec::new();
        for (index, line) in content.lines().enumerate() {
            if index == 0 {
                header_line.push_str(line);
            } else if !line.trim().is_empty() {
                event_lines.push(line);
            }
        }
        // Version gate BEFORE migration: a file newer than the supported
        // schema must be rejected outright with a distinct error, not folded
        // into a generic `Corrupt` (contract 046). `migrate_header` rewrites
        // the version to current, so checking after it would be dead. The
        // gate is the shared `gate_version` (review F-5) — the list face
        // reports the same file with the same vocabulary.
        let raw_version = gate_version(&header_line, session_id)?;
        // A torn trailing line (crash mid-append leaves a partial JSON tail
        // WITHOUT a closing newline) is trimmed instead of corrupting the whole
        // session (contract 046). A final line that is invalid but terminated
        // by a newline is genuine corruption, not a torn tail, and still
        // errors. The trim runs on the RAW lines before migration: event
        // lines ride the migration verbatim, so trimming first sees exactly
        // the bytes a direct read would.
        if !ends_with_newline
            && event_lines
                .last()
                .is_some_and(|line| serde_json::from_str::<Event>(line).is_err())
        {
            event_lines.pop();
        }
        // Migrate before parsing — header AND event lines route through the
        // contract's single transform (contract 034), so `load` and
        // `resume` share one path and an `EventRewrite` migration step
        // applies on load by construction instead of being skipped by a
        // header-only read path.
        let mut lines: Vec<&str> = Vec::with_capacity(event_lines.len() + 1);
        lines.push(header_line.as_str());
        lines.extend(event_lines.iter().copied());
        let migrated =
            shadow_contract::migrate_session(&lines).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: e.to_string(),
            })?;
        // The header line is the one owned (transformed) line; event lines
        // borrow the caller's bytes, so the single transform never copies
        // the file body.
        let migrated_line = migrated
            .lines
            .first()
            .ok_or_else(|| SessionError::Corrupt {
                path: path.clone(),
                detail: "migration produced no header line".to_owned(),
            })?;
        let header = parse_header(migrated_line).map_err(|detail| SessionError::Corrupt {
            path: path.clone(),
            detail,
        })?;

        let mut events = Vec::new();
        for line in migrated.lines.iter().skip(1) {
            let event: Event = serde_json::from_str(line).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: format!("invalid event line: {e}"),
            })?;
            events.push(event);
        }
        Ok((header, events, migrated.applied, raw_version as u32))
    }

    /// The session's checkpoint facts (contract 193): the projection face
    /// the rewind picker consumes, in append order. The projection walks
    /// the SAME fork parent chain [`Self::resume`] walks — a fork-derived
    /// child lists the checkpoints it inherited — and resolves, per
    /// checkpoint, the prompt text of the turn that followed it (one
    /// reverse pass over the spliced stream; the prompt clones once per
    /// checkpoint, never once per scanned event).
    ///
    /// # Errors
    ///
    /// Returns the same session-read errors as [`Self::resume`]: unknown,
    /// corrupt, too-new, cycle-bound or too-deep sessions.
    pub fn checkpoint_facts(&self, session_id: &str) -> Result<Vec<CheckpointFact>, SessionError> {
        let loaded = self.resume(session_id)?;
        let events = &loaded.events;
        let mut facts: Vec<CheckpointFact> = Vec::new();
        // The reverse pass tracks only the INDEX of the nearest following
        // `UserPrompt`; each checkpoint clones its prompt text once, at
        // projection time.
        let mut next_prompt: Option<usize> = None;
        for (index, event) in events.iter().enumerate().rev() {
            match &event.kind {
                shadow_protocol::EventKind::UserPrompt { .. } => next_prompt = Some(index),
                shadow_protocol::EventKind::FileCheckpoint { source, files } => {
                    let following_prompt =
                        next_prompt.and_then(|prompt_index| match &events[prompt_index].kind {
                            shadow_protocol::EventKind::UserPrompt { text, .. } => {
                                Some(text.clone())
                            }
                            _ => None,
                        });
                    facts.push(CheckpointFact {
                        seq: event.seq,
                        ts: event.ts,
                        source: source.clone(),
                        files: files.clone(),
                        following_prompt,
                    });
                }
                _ => {}
            }
        }
        facts.reverse();
        Ok(facts)
    }

    /// Loads a session for resume, walking the fork parent chain to rebuild the
    /// inherited prefix.
    ///
    /// The parent walk is cycle-guarded: a hand-edited header whose
    /// `parent_id` points at itself or forms an A↔B loop would otherwise walk
    /// forever (an unbounded file-read DoS), so a visited set and a depth cap
    /// bound the walk and surface a clear error (contract 046).
    ///
    /// # Errors
    ///
    /// Returns an error for unknown, corrupt, too-new, cycle-bound or
    /// too-deep sessions.
    pub fn resume(&self, session_id: &str) -> Result<LoadedSession, SessionError> {
        let mut events: Vec<Event> = Vec::new();
        let mut header = None;
        let mut migrated = Vec::new();
        // The leaf file's original on-disk version (contract 190): captured
        // from the FIRST `read_session` — later iterations walk ancestors
        // whose versions are irrelevant to the leaf's rebuild gate.
        let mut raw_version = 0;
        let mut current = session_id.to_owned();
        // None means "take all events from the next file"; Some(limit) means the
        // child recorded a fork point this file must inherit up to.
        let mut inherited_upto: Option<u64> = None;
        let mut visited = std::collections::HashSet::new();
        loop {
            if !visited.insert(current.clone()) {
                return Err(SessionError::ForkCycle {
                    session_id: current,
                });
            }
            if visited.len() > MAX_FORK_DEPTH {
                return Err(SessionError::ForkChainTooDeep {
                    session_id: session_id.to_owned(),
                });
            }
            // The liveness touch (review F-4): every file this resume loads
            // is in active use — freshening its mtime moves it out of the
            // sweep's stale set in EVERY process, so a concurrent instance's
            // or a manual gc's sweep cannot delete a chain this process is
            // driving out from under it.
            self.touch_session(&current);
            let (h, evs, applied, raw) = self.read_session(&current)?;
            if header.is_none() {
                header = Some(h.clone());
                migrated = applied;
                raw_version = raw;
            }
            let prefix = match inherited_upto {
                Some(limit) => evs.into_iter().filter(|e| e.seq <= limit).collect(),
                None => evs,
            };
            events.splice(0..0, prefix);
            match h.parent_id {
                Some(parent) => {
                    let fork = self.fork_point(&current)?;
                    inherited_upto = match inherited_upto {
                        // Deeper chains: each ancestor's own fork point bounds
                        // how much of the parent's stream `current` included,
                        // and the running limit bounds how far the leaf
                        // inherited, so the smaller of the two applies. Without
                        // this a grandchild over-includes parent events and
                        // collides seqs with them.
                        Some(limit) => Some(limit.min(fork.unwrap_or(u64::MAX))),
                        None => fork,
                    };
                    current = parent;
                }
                None => break,
            }
        }
        let header = header.ok_or_else(|| SessionError::NotFound {
            session_id: session_id.to_owned(),
        })?;
        Ok(LoadedSession {
            header,
            events,
            migrated,
            raw_version,
        })
    }

    /// Reads ONLY the header of a session file (contract 206 fix): the
    /// resume-time profile fold needs the header before the assembly faces
    /// consume a profile, and a full [`Self::resume`] parse there would both
    /// front-load the whole event stream and seed the agent ahead of the
    /// lazy-dedup arming (contract 205 review F1's ordering). Parsing stays
    /// single-sourced in `parse_header` — the same typed header every other
    /// reader sees, migration vocabulary included.
    pub fn header(&self, session_id: &str) -> Result<SessionHeader, SessionError> {
        let path = self.session_path(session_id)?;
        let line = read_header_line(&path)?;
        parse_header(&line).map_err(|detail| SessionError::Corrupt { path, detail })
    }

    /// Lists resumable sessions newest-first (contracts 192 + 194): the
    /// single metadata face behind the resume picker, `--continue` and the
    /// startup unclean-exit check — no consumer re-derives its own directory
    /// walk (the `session_ids` single-list-face discipline, contract 165).
    ///
    /// Ordering is `modified` descending (the recency face both reference
    /// harnesses sort by), ties broken by session id DESCENDING: the ids
    /// are UUIDv7 (creation-time ordered), so on equal mtime — coarse
    /// timestamp granularity can stamp same-second files identically — the
    /// younger session still sorts first.
    ///
    /// Per-file cost (contract 194): the sidecar `<id>.facts.json` when its
    /// stamp matches the jsonl's current size + mtime, else ONE full scan
    /// whose result is written back (the lazy migration — a legacy session
    /// pays it once). A file over [`SESSION_SIZE_LIMIT`] lists as a
    /// [`SessionDegraded::Oversized`] row from its header line alone; a
    /// file with an unparseable mid-file line lists as
    /// [`SessionDegraded::Corrupt`] without breaking the rest of the walk.
    /// A header-only file with no fork point still holds nothing resumable
    /// and is skipped (every fresh session starts as one, so listing them
    /// would drown the picker in empty rows).
    #[must_use]
    pub fn session_summaries(&self) -> Vec<SessionSummary> {
        let mut out = Vec::new();
        for session_id in self.session_ids() {
            let Ok(path) = self.session_path(&session_id) else {
                continue;
            };
            let Some(stamp) = Self::file_stamp(&path) else {
                continue;
            };
            if let Some(summary) = self.session_summary(&session_id, &path, stamp) {
                out.push(summary);
            }
        }
        out.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| b.session_id.cmp(&a.session_id))
        });
        out
    }

    /// One row of the list face (contract 194): the header line names the
    /// row, the sidecar facts (or one full scan, written back) fill it, and
    /// an oversized or corrupt stream degrades it instead of vanishing.
    /// `None` skips the file entirely — for an unreadable-file IO error
    /// (a session deleted between readdir and read must not leave a phantom
    /// row; review C4, 批4c1) or a header-only root session (nothing
    /// resumable). An unparseable HEADER (a `Corrupt` read) degrades its
    /// row now (rollout N-5, 批4c1 user decision a): the file is at least
    /// as broken as a corrupt stream, and the stem still names the row.
    fn session_summary(
        &self,
        session_id: &str,
        path: &Path,
        stamp: FileStamp,
    ) -> Option<SessionSummary> {
        self.session_summary_inner(session_id, path, stamp, false)
    }

    /// One row for the CURRENT session, even when it is still header-only.
    ///
    /// The list face skips a header-only root session on purpose — every
    /// fresh session starts as one, and listing them would drown the picker
    /// in empty rows. That rule is wrong for exactly one row: the session a
    /// live process is driving RIGHT NOW. A remote client that joins before
    /// the first turn must still see where it is, or the interface shows an
    /// empty history with no explanation of which session it belongs to.
    ///
    /// Reads the SAME construction as the list face (one row shape, no
    /// second projection); the only difference is the header-only arm.
    #[must_use]
    pub fn session_summary_including_empty(&self, session_id: &str) -> Option<SessionSummary> {
        let path = self.session_path(session_id).ok()?;
        let stamp = Self::file_stamp(&path)?;
        self.session_summary_inner(session_id, &path, stamp, true)
    }

    /// The row construction both faces share (the `include_empty` flag is the
    /// ONE difference between the picker face and the live-current-session
    /// face — never a second projection).
    fn session_summary_inner(
        &self,
        session_id: &str,
        path: &Path,
        stamp: FileStamp,
        include_empty: bool,
    ) -> Option<SessionSummary> {
        let raw = match read_header_json(path) {
            Ok(raw) => raw,
            // `Corrupt` (unparseable/bounded-overflow header) degrades per
            // the N-5 decision. Everything else — `Io` (ENOENT mid-listing,
            // EACCES) and any kind added later — keeps the old skip: a file
            // we could not even OPEN is not a damaged session, it is a
            // vanished or locked one (review C4, 批4c1). The degraded row
            // reuses `degraded_summary_raw` with a `Value::Null` header:
            // every lenient fallback (mtime birth slot, empty model,
            // `u32::MAX` version) is exactly that helper's Null-input
            // behavior (review F9, 批4c1).
            Err(SessionError::Corrupt { .. }) => {
                return Some(Self::degraded_summary_raw(
                    session_id,
                    &serde_json::Value::Null,
                    stamp,
                    SessionDegraded::Corrupt,
                ));
            }
            Err(_) => return None,
        };
        // The fork point is probed off the raw value BEFORE the header parse
        // consumes it, so the walk pays no per-row clone (contract 194
        // review fix).
        let fork_point = raw.get("fork_point").and_then(Value::as_u64);
        // The too-new gate rides the RAW header BEFORE the typed parse
        // (review F-5): a version newer than this binary — including one
        // past `SessionVersion`'s u32 width, which would fail the typed
        // parse below and silently DROP the row — degrades as `too-new`,
        // the same vocabulary the load face reports for the same file.
        if let Err(SessionError::VersionTooNew { .. }) = gate_version_value(&raw, session_id) {
            return Some(Self::degraded_summary_raw(
                session_id,
                &raw,
                stamp,
                SessionDegraded::TooNew,
            ));
        }
        // A header that read as JSON but fails the TYPED parse (`model:
        // null`, a wrong-typed field) degrades as `Corrupt` like every other
        // damaged-content face — the `.ok()?` form dropped the whole row
        // from the list, so an unreadable session read as "does not exist"
        // instead of "needs attention". A file we could not even OPEN still
        // skips (the caller's `Err(_) => return None` above); a file we
        // opened and parsed as JSON degrades.
        let Ok(header) = serde_json::from_value::<SessionHeader>(raw) else {
            return Some(Self::degraded_summary_raw(
                session_id,
                &serde_json::Value::Null,
                stamp,
                SessionDegraded::Corrupt,
            ));
        };
        // An oversized file degrades on its stamp alone: the facts faces are
        // never consulted and the stream is never read.
        if stamp.len > SESSION_SIZE_LIMIT {
            return Some(Self::degraded_summary(
                session_id,
                &header,
                stamp,
                SessionDegraded::Oversized,
            ));
        }
        let facts = match self.read_facts_fresh(session_id, stamp) {
            Some(facts) => Some(facts),
            None => match self.scan_facts_writeback(session_id, path, fork_point) {
                Ok(file) => Some(file),
                // A file newer than this binary degrades with its own
                // reason (review RO-9): "needs an upgrade" is not
                // "corrupt", and the load face already reports the same
                // file as `VersionTooNew`.
                Err(SessionError::VersionTooNew { .. }) => {
                    return Some(Self::degraded_summary(
                        session_id,
                        &header,
                        stamp,
                        SessionDegraded::TooNew,
                    ));
                }
                // A corrupt stream degrades its row (the content was
                // never read past the failing line); every other error
                // (I/O) keeps the file hidden — the strict `load` face
                // owns the operator-facing error.
                Err(SessionError::Corrupt { .. }) => None,
                Err(_) => return None,
            },
        };
        let Some(facts) = facts else {
            return Some(Self::degraded_summary(
                session_id,
                &header,
                stamp,
                SessionDegraded::Corrupt,
            ));
        };
        if facts.event_count == 0 {
            // A header-only file holds nothing resumable — EXCEPT a fork
            // child (contract 192): its content lives in the parent prefix,
            // stated by the fork point itself, so the display count reads
            // the inherited prefix without rebuilding the chain (contract
            // 194 retires the resume-walk the old list face paid here).
            match facts.inherited_count {
                Some(inherited) if inherited > 0 => {
                    return Some(Self::facts_summary(
                        session_id, &header, stamp, facts, inherited,
                    ));
                }
                _ if include_empty => {
                    return Some(Self::facts_summary(session_id, &header, stamp, facts, 0));
                }
                _ => return None,
            }
        }
        let display_count = facts.event_count;
        Some(Self::facts_summary(
            session_id,
            &header,
            stamp,
            facts,
            display_count,
        ))
    }

    /// Builds a degraded row (contract 194): identity from the header line,
    /// zero content facts (the file's stream was never trusted), the reason
    /// attached. The unclean-exit gate skips these via
    /// [`SessionSummary::is_unclean_candidate`].
    fn degraded_summary(
        session_id: &str,
        header: &SessionHeader,
        stamp: FileStamp,
        degraded: SessionDegraded,
    ) -> SessionSummary {
        SessionSummary {
            session_id: session_id.to_owned(),
            created_at: header.created_at,
            parent_id: header.parent_id.clone(),
            model: header.model.clone(),
            modified: stamp.modified,
            size: stamp.len,
            event_count: 0,
            title: None,
            first_prompt: None,
            closed: false,
            raw_version: header.version.0,
            degraded: Some(degraded),
        }
    }

    /// The degraded row for a header this binary cannot type-parse (review
    /// F-5): created_at / parent_id / model / raw version are pulled
    /// leniently off the raw value — the row must SURFACE (as `too-new`)
    /// rather than vanish because one field's width refused the typed face.
    /// Unparseable pieces fall back to the stamp's facts (the mtime for the
    /// birth slot, empty defaults elsewhere).
    fn degraded_summary_raw(
        session_id: &str,
        raw: &Value,
        stamp: FileStamp,
        degraded: SessionDegraded,
    ) -> SessionSummary {
        let created_at = raw
            .get("created_at")
            .and_then(|value| {
                serde_json::from_value::<chrono::DateTime<chrono::Utc>>(value.clone()).ok()
            })
            .unwrap_or(stamp.modified.into());
        SessionSummary {
            session_id: session_id.to_owned(),
            created_at,
            parent_id: raw
                .get("parent_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            model: raw
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            modified: stamp.modified,
            size: stamp.len,
            event_count: 0,
            title: None,
            first_prompt: None,
            closed: false,
            raw_version: raw
                .get("version")
                .and_then(Value::as_u64)
                .and_then(|version| u32::try_from(version).ok())
                .unwrap_or(u32::MAX),
            degraded: Some(degraded),
        }
    }

    /// Builds a healthy row out of the facts file (contract 194): the
    /// display count is passed separately so a zero-own fork child shows its
    /// inherited prefix (the rule the scan face used to rebuild a whole
    /// chain to derive).
    fn facts_summary(
        session_id: &str,
        header: &SessionHeader,
        stamp: FileStamp,
        facts: FactsFile,
        display_count: u64,
    ) -> SessionSummary {
        SessionSummary {
            session_id: session_id.to_owned(),
            created_at: header.created_at,
            parent_id: header.parent_id.clone(),
            model: header.model.clone(),
            modified: stamp.modified,
            size: stamp.len,
            event_count: display_count,
            title: facts.title.map(facts_title_from_file),
            first_prompt: facts.first_prompt,
            closed: facts.closed,
            raw_version: facts.raw_version,
            degraded: None,
        }
    }

    /// The resolved title of one session, if any (contract 192): the
    /// auto-title generator consults this before writing, so the
    /// user-wins-over-auto resolution has exactly one implementation.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown, corrupt or oversized.
    pub fn session_title(&self, session_id: &str) -> Result<Option<SessionTitle>, SessionError> {
        let path = self.session_path(session_id)?;
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        if fs::metadata(&path)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?
            .len()
            > SESSION_SIZE_LIMIT
        {
            return Ok(None);
        }
        Ok(self
            .strict_facts(session_id, &path)?
            .title
            .map(facts_title_from_file))
    }

    /// The number of complete events in one session (contract 192): the
    /// clean-close append consults this so a header-only file (a fresh
    /// session quit without a single turn) stays header-only instead of
    /// becoming a one-line picker row with nothing to resume.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown, corrupt or oversized.
    pub fn session_event_count(&self, session_id: &str) -> Result<u64, SessionError> {
        let path = self.session_path(session_id)?;
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        Ok(self.strict_facts(session_id, &path)?.event_count)
    }

    /// The session's LAST event seq — the inherited fork prefix plus its
    /// own events (contract 192): the fork-resume action passes this as
    /// the child's `fork_at`, so the child inherits the parent's FULL
    /// stream and the concatenated resume stays seq-unique.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown, corrupt or oversized.
    pub fn session_last_seq(&self, session_id: &str) -> Result<u64, SessionError> {
        let path = self.session_path(session_id)?;
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        let inherited = self.fork_point(session_id)?.unwrap_or(0);
        Ok(inherited + self.strict_facts(session_id, &path)?.event_count)
    }

    /// The strict single-session facts face (contract 194): the sidecar
    /// cache when its stamp matches the jsonl, else ONE full scan whose
    /// result is written back — the same lazy migration the list face
    /// pays. The strict error vocabulary (`NotFound` / `TooLarge` /
    /// `Corrupt` / `VersionTooNew` — review F-12) stays the callers';
    /// this helper only decides where the facts come from.
    fn strict_facts(&self, session_id: &str, path: &Path) -> Result<FactsFile, SessionError> {
        if let Some(stamp) = Self::file_stamp(path)
            && let Some(facts) = self.read_facts_fresh(session_id, stamp)
        {
            return Ok(facts);
        }
        let fork_point = self.fork_point(session_id).ok().flatten();
        self.scan_facts_writeback(session_id, path, fork_point)
    }

    /// The sidecar facts path for one session id (contract 194). The
    /// `.facts.json` name never matches the `.jsonl` suffix
    /// [`Self::session_ids`] enumerates, so the cache file is invisible to
    /// the session enumeration by construction.
    fn facts_path(&self, session_id: &str) -> Result<PathBuf, SessionError> {
        validate_session_id(session_id)?;
        Ok(self.sessions_dir().join(format!("{session_id}.facts.json")))
    }

    /// Reads the sidecar facts when present AND stamped to the jsonl's
    /// current size + mtime (contract 194): a hit is authoritative for the
    /// list face. A missing, corrupt, unstamped, stale or oversized-jilting
    /// file reads as `None` — the caller falls back to the full scan (and
    /// its writeback).
    fn read_facts_fresh(&self, session_id: &str, stamp: FileStamp) -> Option<FactsFile> {
        // The size gate rides the cache lookup too (contract 194 review
        // fix): the append that crosses the limit stamps the cache at the
        // oversized length, so a stamp match alone would hand the strict
        // faces an `Ok` where the strict vocabulary demands TooLarge.
        if stamp.len > SESSION_SIZE_LIMIT {
            return None;
        }
        let facts = self.load_facts_any(session_id)?;
        (facts.stamp == stamp.to_facts()).then_some(facts)
    }

    /// The ONE full-scan rebuild behind every facts face (contract 194
    /// review fix): scans the jsonl and writes the result back. The stamp
    /// is taken BEFORE the scan (third-party review 2026-10-05, rollout
    /// N-1): the former post-scan stat paired the SCANNED content with a
    /// stamp describing a LATER state of the file — a concurrent append
    /// landing between the two produced a sidecar carrying stale facts and
    /// a matching stamp, which every strict face then accepted as
    /// authoritative. A pre-scan stamp describes what the scan actually
    /// read: an append racing the scan leaves the stamp behind the file, so
    /// the next strict read misses and rescans — one wasted scan instead of
    /// silently serving stale facts. The error vocabulary (`TooLarge` /
    /// `Corrupt` / I/O) stays the callers'.
    fn scan_facts_writeback(
        &self,
        session_id: &str,
        path: &Path,
        fork_point: Option<u64>,
    ) -> Result<FactsFile, SessionError> {
        let stamp = Self::file_stamp(path).unwrap_or_default();
        let scanned = read_list_facts(session_id, path)?;
        let file = facts_file_from_facts(&scanned, fork_point, stamp);
        self.write_facts(session_id, &file);
        Ok(file)
    }

    /// Reads the sidecar facts regardless of stamp (contract 194): the
    /// append path's incremental update starts here and restamps the result.
    fn load_facts_any(&self, session_id: &str) -> Option<FactsFile> {
        let path = self.facts_path(session_id).ok()?;
        let bytes = fs::read_to_string(path).ok()?;
        serde_json::from_str(&bytes).ok()
    }

    /// Writes the sidecar facts atomically — serialize, write a `.tmp`
    /// sibling, fsync, rename — so a crash can never leave a half file that
    /// a later read would misread as facts (contract 194). Best-effort by
    /// design: the jsonl is the source of truth, a failed write only costs
    /// one full-scan rebuild on the next open, and it must never block the
    /// append path nor leak an error into it.
    fn write_facts(&self, session_id: &str, facts: &FactsFile) {
        let Ok(path) = self.facts_path(session_id) else {
            return;
        };
        let Ok(mut serialized) = serde_json::to_string(facts) else {
            return;
        };
        serialized.push('\n');
        // The shared atomic-write face (temp sibling + fsync + rename +
        // failure cleanup): best-effort by design — the jsonl is the source
        // of truth, a failed write only costs one full-scan rebuild on the
        // next open, and it must never leak an error into the append path.
        let _ = crate::atomic::write_file(&path, serialized.as_bytes());
    }

    /// Refreshes the sidecar facts after a successful append (contract
    /// 194): when the pre-append facts match the pre-append stamp the just-
    /// appended events apply incrementally (O(1)); otherwise — a legacy
    /// session whose facts were never written, or a facts file another
    /// writer left stale — one full scan rebuilds them (the D5 lazy
    /// migration, paid once per session). The scan already includes the
    /// appended events, so the two faces converge on identical content.
    fn refresh_facts_after_append(
        &self,
        path: &Path,
        session_id: &str,
        events: &[Event],
        count_delta: u64,
        pre_stamp: Option<FileStamp>,
    ) {
        let Some(stamp) = Self::file_stamp(path) else {
            return;
        };
        let facts = match (self.load_facts_any(session_id), pre_stamp) {
            (Some(mut facts), Some(pre)) if facts.stamp == pre.to_facts() => {
                facts.event_count += count_delta;
                for event in events {
                    facts_file_apply_event(&mut facts, event);
                }
                facts.stamp = stamp.to_facts();
                facts
            }
            _ => {
                let inherited = self.fork_point(session_id).ok().flatten();
                match self.scan_facts_writeback(session_id, path, inherited) {
                    Ok(file) => file,
                    // A failed rebuild leaves the previous facts (or none):
                    // the next read falls back to a scan again — the append
                    // itself already landed and the cache must never make
                    // it look failed.
                    Err(_) => return,
                }
            }
        };
        self.write_facts(session_id, &facts);
    }

    /// Reads the `fork_point` recorded in a session's header line, if any.
    ///
    /// The value is cached per session and, on a miss, read from ONLY the
    /// first line of the file — never the whole session — so appends to a long
    /// session do not re-read the full JSONL each time (O(M²), contract 046).
    fn fork_point(&self, session_id: &str) -> Result<Option<u64>, SessionError> {
        if let Ok(cache) = self.fork_points.read()
            && let Some(value) = cache.get(session_id)
        {
            return Ok(*value);
        }
        let path = self.session_path(session_id)?;
        let value = read_header_json(&path)?;
        let fork = value.get("fork_point").and_then(Value::as_u64);
        if let Ok(mut cache) = self.fork_points.write() {
            cache.insert(session_id.to_owned(), fork);
        }
        Ok(fork)
    }

    /// Reads the session file's header schema version, so the persistence
    /// projection can match the vocabulary the FILE already speaks instead
    /// of blindly writing the current one (contract 155 review fix). A
    /// missing file (fresh session) reads as the current version; a
    /// header without a readable version migrates to current on read
    /// anyway, so defaulting there changes nothing observable.
    fn header_version(path: &Path) -> Result<u32, SessionError> {
        if !path.exists() {
            return Ok(CURRENT_SESSION_VERSION);
        }
        let value = read_header_json(path)?;
        let version = value
            .get("version")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        Ok(u32::try_from(version).unwrap_or(u32::MAX))
    }

    /// Exports the audit projection of a session with sensitive fields redacted
    /// (HLD §2.4). The projection rides a `resume` (chain-scoped) read; the
    /// serialization itself is [`export_projection`], shared with the CLI
    /// export face so the byte SHAPE cannot drift (the read scopes differ by
    /// design and legitimately diverge on a forked session).
    ///
    /// # Errors
    ///
    /// Returns an error when the session cannot be loaded.
    pub fn export(&self, session_id: &str, format: ExportFormat) -> Result<String, SessionError> {
        let loaded = self.resume(session_id)?;
        Ok(export_projection(&loaded.events, format))
    }
}

/// Serializes the audit projection of `events` in `format` (HLD §2.4).
/// Free-standing so every reader emits the SAME byte shape: the store face
/// reads `resume`-scoped while the CLI export face reads `load`-scoped (one
/// session file), and on a forked session the two scopes legitimately differ
/// — only the serialization is single-sourced here. The redaction wash rides
/// the Jsonl arm, where event payloads serialize; the Csv arm emits three
/// system-minted scalars (`seq`, the event-type word, `turn_id` — minted
/// "turn-N" or a UUIDv7, never delimiter-bearing) so it streams the filter
/// without cloning or washing payloads.
#[must_use]
pub fn export_projection(events: &[Event], format: ExportFormat) -> String {
    match format {
        ExportFormat::Jsonl => {
            let projected = events
                .iter()
                .filter(|e| is_audit_event(&e.kind))
                .map(redact_event)
                .collect::<Vec<_>>();
            projected
                .iter()
                .map(|e| serde_json::to_string(e).expect("audit event serializes"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        ExportFormat::Csv => {
            let mut out = String::from("seq,type,turn_id\n");
            for e in events.iter().filter(|e| is_audit_event(&e.kind)) {
                writeln!(out, "{},{},{}", e.seq, e.kind.type_name(), e.turn_id)
                    .expect("string writes");
            }
            out
        }
    }
}

/// Creates the sessions directory recursively.
///
/// On unix the directory is created with mode 0700 so prompts and tool payloads
/// are not world-readable (contract 046). When the directory ALREADY exists
/// (a `git clone`, a backup restore, a hand-made dir) the create-mode is a
/// no-op, so the permissions are tightened in place — a pre-existing
/// world-readable sessions dir must not leave every session file readable
/// through the umask default.
#[cfg(unix)]
fn create_sessions_dir(dir: &Path) -> Result<(), SessionError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    builder
        .recursive(true)
        .create(dir)
        .map_err(|source| SessionError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|source| {
        SessionError::Io {
            path: dir.to_path_buf(),
            source,
        }
    })
}

/// The sessions directory under one project root — the SINGLE path source
/// for `<root>/.shadow/sessions` (contract 174 revision, 2026-09-25
/// cleanup: the task companion stores share this root instead of
/// re-deriving the layout).
#[must_use]
pub fn sessions_dir_under(project_root: &Path) -> PathBuf {
    project_root.join(".shadow").join("sessions")
}

/// Creates one sessions directory (0700 on unix, contract 046) — the
/// single creation face for the shared root, so every consumer's directory
/// inherits the private-permission discipline. Takes the directory itself
/// (pair with [`sessions_dir_under`] for the path).
///
/// # Errors
///
/// Returns the storage error when the directory cannot be created.
pub fn ensure_sessions_dir(sessions_dir: &Path) -> Result<(), SessionError> {
    create_sessions_dir(sessions_dir)
}

/// Creates the sessions directory recursively (non-unix: umask governs).
#[cfg(not(unix))]
fn create_sessions_dir(dir: &Path) -> Result<(), SessionError> {
    std::fs::create_dir_all(dir).map_err(|source| SessionError::Io {
        path: dir.to_path_buf(),
        source,
    })
}

/// Serializes a header line, embedding the fork point when forking.
fn header_line(header: &SessionHeader, fork_at: Option<u64>) -> String {
    let mut line = serde_json::to_string(header).expect("header serializes");
    if let Some(seq) = fork_at {
        // rollout N-6 (批4c1): `strip_suffix` removes exactly ONE closing
        // brace and is EXPLICIT about the surgery's premise — the
        // serializer's final top-level brace. Today that premise is the
        // only one in play (the last `SessionHeader` field is a unit-enum
        // string, so old `trim_end_matches('}')` and this line were
        // byte-identical); pinning the one-brace form keeps the splice
        // correct BY CONSTRUCTION if a header field ever serializes as an
        // object or array, where the old all-braces trim would have
        // spliced `fork_point` inside that nested value.
        let trimmed = line.strip_suffix('}').unwrap_or(line.as_str());
        line = format!("{trimmed},\"fork_point\":{seq}}}");
    }
    debug_assert!(
        serde_json::from_str::<serde_json::Value>(&line).is_ok(),
        "a serialized header line must stay valid JSON: {line}"
    );
    line
}

/// Parses a header JSON line into a [`SessionHeader`].
fn parse_header(line: &str) -> Result<SessionHeader, String> {
    serde_json::from_str(line).map_err(|e| format!("invalid header: {e}"))
}

/// The list-face facts scanned out of one session file (contract 192): the
/// event count, the resolved title, the first user prompt and the
/// clean-close flag — everything [`SessionSummary`] needs beyond the
/// header line, in ONE pass instead of four.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionFacts {
    event_count: u64,
    title: Option<SessionTitle>,
    first_prompt: Option<String>,
    closed: bool,
    raw_version: u32,
}

/// The persisted sidecar facts for one session (contract 194): the list-face
/// projection every [`SessionStore::session_summaries`] consumer reads
/// instead of scanning the event stream. The jsonl stays the single source
/// of truth — this file is a disposable cache, rebuilt from one full scan
/// whenever its stamp stops matching, so every field in here is data the
/// write path already knew at append time.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct FactsFile {
    /// The session's OWN complete event lines (the inherited fork prefix is
    /// NOT included — the display face adds [`FactsFile::inherited_count`]
    /// for zero-own fork children, matching the scan face it replaces).
    event_count: u64,
    /// The resolved title with its source vocabulary string.
    title: Option<FactsTitle>,
    /// First user prompt, already collapsed and truncated at the list cap.
    first_prompt: Option<String>,
    /// The file carries a `session_closed` record.
    closed: bool,
    /// The fork point recorded at fork creation — the zero-own fork child's
    /// display count and [`SessionStore::session_last_seq`]'s base.
    inherited_count: Option<u64>,
    /// The header version at the time the facts were built.
    raw_version: u32,
    /// The jsonl size + mtime these facts were built from: a mismatch means
    /// the cache is stale (or was never written) and must be rebuilt.
    stamp: FactsStamp,
}

/// The title inside [`FactsFile`]: the display text plus the source
/// vocabulary string (the `TITLE_SOURCE_*` constants as owned data — the
/// file outlives the static lifetimes of the in-memory face).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FactsTitle {
    title: String,
    source: String,
}

/// The jsonl size + mtime a [`FactsFile`] was built from, in the
/// fixed-width form serde can round-trip (`SystemTime` itself has no
/// serde representation and u128 nanos exceed serde_json's integer range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FactsStamp {
    jsonl_len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
}

impl FileStamp {
    /// Projects the mtime + size stamp into the serializable facts form.
    /// A pre-epoch mtime (an impossible-but-defensive face) clamps to epoch.
    fn to_facts(self) -> FactsStamp {
        let since_epoch = self
            .modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        FactsStamp {
            jsonl_len: self.len,
            mtime_secs: since_epoch.as_secs(),
            mtime_nanos: since_epoch.subsec_nanos(),
        }
    }
}

/// Builds the persisted form out of a full scan's facts (contract 194): the
/// shared constructor behind the lazy writeback — the list face, the strict
/// single-session queries and the append-path rebuild all land here.
fn facts_file_from_facts(
    facts: &SessionFacts,
    inherited_count: Option<u64>,
    stamp: FileStamp,
) -> FactsFile {
    FactsFile {
        event_count: facts.event_count,
        title: facts.title.as_ref().map(|title| FactsTitle {
            title: title.title.clone(),
            source: title.source.to_owned(),
        }),
        first_prompt: facts.first_prompt.clone(),
        closed: facts.closed,
        inherited_count,
        raw_version: facts.raw_version,
        stamp: stamp.to_facts(),
    }
}

/// Applies one appended event to an INCREMENTALLY updated [`FactsFile`]
/// (contract 194): the exact rules [`facts_from_events`] derives from the
/// stream — the latest `user` title wins over any `auto` title regardless
/// of order, the first prompt sticks, and a close record latches — so the
/// incremental face and the scan face can never drift.
fn facts_file_apply_event(facts: &mut FactsFile, event: &Event) {
    match &event.kind {
        EventKind::UserPrompt { text, .. } if facts.first_prompt.is_none() => {
            facts.first_prompt = Some(collapse_prompt_text(text));
        }
        EventKind::SessionTitleSet { title, source }
            if TITLE_SOURCES.contains(&source.as_str()) =>
        {
            let current_is_user = facts
                .title
                .as_ref()
                .is_some_and(|existing| existing.source == TITLE_SOURCE_USER);
            if source == TITLE_SOURCE_USER || !current_is_user {
                facts.title = Some(FactsTitle {
                    title: title.clone(),
                    source: source.clone(),
                });
            }
        }
        EventKind::SessionClosed { .. } => facts.closed = true,
        _ => {}
    }
}

/// Maps a facts-file title back to the in-memory face: the source string is
/// matched against the `TITLE_SOURCE_*` vocabulary constants (anything that
/// is not `user` reads as `auto`, mirroring [`facts_from_events`]'s
/// user-or-auto resolution).
fn facts_title_from_file(title: FactsTitle) -> SessionTitle {
    let source = if title.source == TITLE_SOURCE_USER {
        TITLE_SOURCE_USER
    } else {
        TITLE_SOURCE_AUTO
    };
    SessionTitle {
        title: title.title,
        source,
    }
}

/// Sums a directory tree's file sizes (the sweep's artifact accounting).
/// Unreadable entries contribute what their siblings report — the number
/// feeds a report, never a decision.
fn tree_bytes(dir: &Path) -> u64 {
    let mut total = 0;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            total += tree_bytes(&entry.path());
        } else {
            total += metadata.len();
        }
    }
    total
}

/// Harvests the checkpoint-referenced blob hashes out of ONE event line.
/// A line that refuses to parse is skipped — the mark scan is the safe
/// over-mark face (2026-10-03 review F-2): an extra hash only keeps a blob
/// longer, a missing one destroys it.
fn collect_line_hashes(line: &str, hashes: &mut HashSet<String>) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(event) = serde_json::from_str::<Event>(trimmed) else {
        return;
    };
    if let EventKind::FileCheckpoint { files, .. } = event.kind {
        for entry in files {
            if let Some(hash) = entry.hash {
                hashes.insert(hash);
            }
        }
    }
}

/// Scans one session file for the [`SessionFacts`] (contract 192).
///
/// The same read-side discipline as `read_session`: the size gate first, a
/// torn trailing line (no closing newline, invalid JSON) is trimmed, and a
/// mid-file invalid line is a genuine [`SessionError::Corrupt`]. Header AND
/// event lines route through the contract's single migration transform
/// ([`shadow_contract::migrate_session`], contract 034), so the list face
/// and the load face can never disagree about an old file's lines. Since
/// contract 194 the list face no longer hides a corrupt FILE — it lists it
/// as a degraded row — but the scan still refuses to derive facts past the
/// failing line, and mapping the error to the degraded row is the caller's.
///
/// # Errors
///
/// Returns [`SessionError::TooLarge`] / [`SessionError::Io`] /
/// [`SessionError::Corrupt`] exactly as `read_session` does.
fn read_list_facts(session_id: &str, path: &Path) -> Result<SessionFacts, SessionError> {
    if fs::metadata(path)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len()
        > SESSION_SIZE_LIMIT
    {
        return Err(SessionError::TooLarge {
            path: path.to_path_buf(),
            limit: SESSION_SIZE_LIMIT,
        });
    }
    let bytes = fs::read(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let ends_with_newline = content.ends_with('\n');
    let raw_lines: Vec<&str> = content.lines().collect();
    let (header_line, event_raw) =
        raw_lines
            .split_first()
            .ok_or_else(|| SessionError::Corrupt {
                path: path.to_path_buf(),
                detail: "empty session file: no header line".to_owned(),
            })?;
    let mut event_lines: Vec<&str> = event_raw
        .iter()
        .copied()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if !ends_with_newline
        && event_lines
            .last()
            .is_some_and(|line| serde_json::from_str::<Event>(line).is_err())
    {
        event_lines.pop();
    }
    // The too-new gate rides the raw header (review RO-9) through the
    // SHARED `gate_version` (review F-5) — the load face reports the same
    // file with the same vocabulary, and the session id comes from the
    // caller: the walk holds the real one, and a file-stem re-derivation
    // could diverge from it. A malformed header reads as version 0 and
    // still fails the migration below.
    let raw_version_u64 = gate_version(header_line, session_id)?;
    // Post-gate the value fits `u32` by construction; the clamp is a belt
    // for the facts struct's `u32` field (the value the unclean check
    // gates on).
    let raw_version = u32::try_from(raw_version_u64).unwrap_or(u32::MAX);
    // Migrate before parsing — the same single transform `read_session`
    // routes through, so an `EventRewrite` migration step applies to the
    // list face by construction too. A file the transform refuses (unknown
    // version, malformed header) is a row that cannot be loaded, so the
    // degraded-row mapping below is the honest display.
    let mut lines: Vec<&str> = Vec::with_capacity(event_lines.len() + 1);
    lines.push(*header_line);
    lines.extend(event_lines.iter().copied());
    let migrated = shadow_contract::migrate_session(&lines).map_err(|e| SessionError::Corrupt {
        path: path.to_path_buf(),
        detail: e.to_string(),
    })?;
    let facts = SessionFacts {
        event_count: 0,
        title: None,
        first_prompt: None,
        closed: false,
        raw_version,
    };
    let mut events = Vec::with_capacity(migrated.lines.len().saturating_sub(1));
    for line in migrated.lines.iter().skip(1) {
        let Ok(event) = serde_json::from_str::<Event>(line) else {
            return Err(SessionError::Corrupt {
                path: path.to_path_buf(),
                detail: "invalid event line".to_owned(),
            });
        };
        events.push(event);
    }
    Ok(facts_from_events(facts, &events))
}

/// Resolves the display facts out of an event STREAM (contract 192): the
/// shared core behind the file scan and the fork-child projection — the
/// title resolution and first-prompt rule have exactly one implementation
/// no matter where the events came from.
fn facts_from_events(mut facts: SessionFacts, events: &[Event]) -> SessionFacts {
    let mut user_title: Option<String> = None;
    let mut auto_title: Option<String> = None;
    facts.event_count = events.len() as u64;
    for event in events {
        match &event.kind {
            EventKind::UserPrompt { text, .. } if facts.first_prompt.is_none() => {
                facts.first_prompt = Some(collapse_prompt_text(text));
            }
            EventKind::SessionTitleSet { title, source }
                if TITLE_SOURCES.contains(&source.as_str()) =>
            {
                if source == TITLE_SOURCE_USER {
                    user_title = Some(title.clone());
                } else if source == TITLE_SOURCE_AUTO {
                    auto_title = Some(title.clone());
                }
            }
            EventKind::SessionClosed { .. } => facts.closed = true,
            _ => {}
        }
    }
    facts.title = user_title
        .map(|title| SessionTitle {
            title,
            source: TITLE_SOURCE_USER,
        })
        .or_else(|| {
            auto_title.map(|title| SessionTitle {
                title,
                source: TITLE_SOURCE_AUTO,
            })
        });
    facts
}

/// Projects a user prompt into the list-face display form (contract 192):
/// all whitespace runs collapse to single spaces (a prompt may be a
/// multi-line paste; the picker renders single-line rows) and the text is
/// truncated at the 120-char cap on a char boundary.
fn collapse_prompt_text(text: &str) -> String {
    const FIRST_PROMPT_CAP_CHARS: usize = 120;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= FIRST_PROMPT_CAP_CHARS {
        collapsed
    } else {
        collapsed.chars().take(FIRST_PROMPT_CAP_CHARS).collect()
    }
}

/// Reads ONLY the first line of a session file (the header), trimmed —
/// the shared first-line read behind the fork-point and header-version
/// probes, so neither walks the whole JSONL (contract 046
/// single-first-line discipline).
fn read_header_line(path: &Path) -> Result<String, SessionError> {
    // The header line is bounded (third-party review 2026-10-05, rollout
    // N-3): `read_line` is unbounded, so a file with no newline at all —
    // one giant line — would stream the WHOLE file into this String before
    // any size gate had a chance to run. The header is a small JSON object;
    // a first line past the bound is a malformed header (or an attack
    // shape), either way unreadable as a header.
    const HEADER_LINE_MAX_BYTES: u64 = 1024 * 1024;
    let file = fs::File::open(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let reader = BufReader::new(file);
    let mut first = String::new();
    let mut bounded = reader.take(HEADER_LINE_MAX_BYTES);
    bounded
        .read_line(&mut first)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if first.len() as u64 >= HEADER_LINE_MAX_BYTES && !first.ends_with('\n') {
        return Err(SessionError::Corrupt {
            path: path.to_path_buf(),
            detail: format!("header line exceeds the {HEADER_LINE_MAX_BYTES}-byte bound"),
        });
    }
    Ok(first.trim_end().to_owned())
}

/// Reads and parses ONLY the first line of a session file (the header),
/// as a raw JSON value. Lenient on purpose: the field probes that consume
/// it read individual keys, not the typed header — the strict typed parse
/// lives in [`parse_header`].
fn read_header_json(path: &Path) -> Result<Value, SessionError> {
    serde_json::from_str(&read_header_line(path)?).map_err(|e| SessionError::Corrupt {
        path: path.to_path_buf(),
        detail: format!("invalid header: {e}"),
    })
}

/// The shared too-new gate behind BOTH session-read faces (review F-5: one
/// version policy, not two — the bff91a2 round grew a second copy whose
/// behaviors drifted). Parses the header's raw `version` at full `u64`
/// width and refuses a file newer than this binary with the
/// [`SessionError::VersionTooNew`] vocabulary both faces report. A header
/// without a parseable version reads as 0 and falls through to the
/// migration refusal, which owns the malformed-header face.
///
/// # Errors
///
/// Returns [`SessionError::VersionTooNew`] for a newer file.
fn gate_version_value(raw: &Value, session_id: &str) -> Result<u64, SessionError> {
    let raw_version = raw.get("version").and_then(Value::as_u64).unwrap_or(0);
    if raw_version > u64::from(CURRENT_SESSION_VERSION) {
        return Err(SessionError::VersionTooNew {
            session_id: session_id.to_owned(),
            version: raw_version,
            current: CURRENT_SESSION_VERSION,
        });
    }
    Ok(raw_version)
}

/// [`gate_version_value`] over a header LINE — the shape the load face
/// gates on before any event line read.
///
/// # Errors
///
/// Returns [`SessionError::VersionTooNew`] for a newer file.
fn gate_version(header_line: &str, session_id: &str) -> Result<u64, SessionError> {
    let raw = serde_json::from_str::<Value>(header_line).unwrap_or(Value::Null);
    gate_version_value(&raw, session_id)
}

/// The `seq` of one raw event line, without materializing the event.
///
/// The window scan must not pay full deserialization for the lines it
/// discards, and it must not hold them either: a session file carries large
/// tool payloads, so only the `seq` field is decoded.
fn event_line_seq(line: &str) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct SeqOnly {
        seq: u64,
    }
    serde_json::from_str::<SeqOnly>(line)
        .ok()
        .map(|only| only.seq)
}

/// One page captured by a body scan: the lines to return (oldest first) plus
/// the two "more out there" signals the caller reports to the client.
struct WindowCapture {
    lines: Vec<(u64, String)>,
    /// Content exists before the page ([`EventWindow::has_more_before`]).
    has_more_before: bool,
    /// Content exists after the page ([`EventWindow::has_more_after`]).
    has_more_after: bool,
}

/// Chunk size of the backward scan: one read per 64 KiB of file body.
const REVERSE_CHUNK_BYTES: u64 = 64 * 1024;

/// The backward body scan behind the two newest-first anchors.
///
/// Both want a page at the END of the stream, so walking forward would read
/// every byte of a file that may be [`SESSION_SIZE_LIMIT`] to find a page a
/// few hundred events long. This reads [`REVERSE_CHUNK_BYTES`] at a time from
/// the last byte, splits complete lines off the right, and stops as soon as
/// the page is full and one more line proves older content exists.
///
/// The file's first line is the HEADER, never an event: the scan stops at byte
/// zero and discards what is left (the header was read and gated separately).
/// A damaged boundary line is an error, not a stop signal — see
/// [`SessionStore::load_window`].
///
/// `has_more_after` for [`WindowAnchor::Before`] relies on the append-side
/// invariant that a file's `seq` grows with position, so every line above the
/// page has already been seen by the time the page is full.
fn scan_reverse(
    path: &Path,
    file: &mut fs::File,
    len: u64,
    anchor: WindowAnchor,
    limit: usize,
) -> Result<WindowCapture, SessionError> {
    let mut page: std::collections::VecDeque<(u64, String)> = std::collections::VecDeque::new();
    let mut older = false;
    let mut newer = false;
    let mut pending: Vec<u8> = Vec::new();
    let mut read_pos = len;
    // The first split lands on the file's final segment: it is unterminated
    // exactly when the file does not end with a newline (otherwise that
    // segment is empty and skipped). Every later split is a line the newline
    // we just removed terminated.
    let mut first_split = true;
    'scan: loop {
        while let Some(pos) = pending.iter().rposition(|byte| *byte == b'\n') {
            let segment = pending.split_off(pos + 1);
            pending.truncate(pos);
            // Only the file's final segment can lack a terminating newline;
            // a trailing newline leaves that segment empty (skipped below).
            let unterminated = first_split && !segment.is_empty();
            first_split = false;
            if segment.is_empty() {
                continue;
            }
            // Lossy on purpose: a torn tail can split a multi-byte character,
            // and that must trim the line rather than fail the page with an
            // `Io` error (contract 052 — the rule `read_session` already
            // obeys; this face obeys it too).
            let text = String::from_utf8_lossy(&segment).into_owned();
            if text.trim().is_empty() {
                continue;
            }
            if unterminated && serde_json::from_str::<Event>(&text).is_err() {
                // The torn tail (contract 052): trimmed, never an error.
                continue;
            }
            let Some(seq) = event_line_seq(&text) else {
                // Damaged here means a newline-terminated line that carries no
                // `seq` — real corruption, never the torn tail (that arm is
                // above). It is reported even when it sits just BELOW a full
                // page: passing over it would make the damage unreachable, and
                // the whole point of stopping at the boundary is that the
                // client's next page-up lands on exactly this line.
                return Err(SessionError::Corrupt {
                    path: path.to_path_buf(),
                    detail: "invalid event line: missing seq".to_owned(),
                });
            };
            if let WindowAnchor::Before(before) = anchor
                && seq >= before
            {
                newer = true;
                continue;
            }
            if page.len() < limit {
                // Walking backward meets the newest event first; the page is
                // kept oldest-first.
                page.push_front((seq, text));
            } else {
                // The page is full and this line is older than all of it.
                older = true;
                break 'scan;
            }
        }
        if read_pos == 0 {
            break;
        }
        let chunk_start = read_pos.saturating_sub(REVERSE_CHUNK_BYTES);
        file.seek(SeekFrom::Start(chunk_start))
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut chunk: Vec<u8> = Vec::new();
        (&mut *file)
            .take(read_pos - chunk_start)
            .read_to_end(&mut chunk)
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        // A short read means the file shrank under us; paging a file that is
        // being rewritten would answer from a stream that no longer exists.
        if u64::try_from(chunk.len()) != Ok(read_pos - chunk_start) {
            return Err(SessionError::Corrupt {
                path: path.to_path_buf(),
                detail: "session file shrank while paging".to_owned(),
            });
        }
        chunk.extend_from_slice(&pending);
        pending = chunk;
        read_pos = chunk_start;
    }
    Ok(WindowCapture {
        lines: page.into_iter().collect(),
        has_more_before: older,
        has_more_after: newer,
    })
}

/// How a probe's line classified against the search target.
#[derive(Debug)]
enum ProbeLine {
    /// A complete event line with its `seq` and the byte offset it starts at.
    Event { start: u64, seq: u64 },
    /// No complete line at or after the offset: the search is already past the
    /// last event (or only a torn tail is left).
    PastEnd,
    /// A newline-terminated line carrying no `seq`. The binary search's
    /// premise (seq grows with offset) does not hold on a damaged file, so the
    /// caller falls back to the linear scan and lets ITS rules decide.
    Damaged,
    /// The line is longer than [`PROBE_LINE_MAX`]: a single huge tool result
    /// would make every probe cost as much as a page.
    Oversized,
}

/// Ceiling on the line a probe is willing to read. Above it the line cannot be
/// classified cheaply, which is the fallback's cue.
const PROBE_LINE_MAX: u64 = 1024 * 1024;

/// Probe budget of one bisection: `log2(SESSION_SIZE_LIMIT)` is 29, so 64
/// covers the biggest possible file with room to spare.
const MAX_PROBES: u32 = 64;

/// Finds the first `seq` the page must start at, without reading the prefix.
///
/// Both the file's event lines and their `seq` grow monotonically with byte
/// offset (the append side writes ascending `seq` and never rewrites), so the
/// answer is a binary search over OFFSETS: each probe lands somewhere inside a
/// line, skips to the next line start, and decodes only that line's `seq`.
/// A 12 MB file costs about 24 probes; a sequential scan costs all 12 MB.
///
/// Returns `Ok(Some(offset))` for a located page start, `Ok(None)` when
/// nothing is left to top up, and `Ok(Err(()))` when the file is not
/// searchable (a damaged or oversized line) — the caller then runs the linear
/// scan, which owns the error vocabulary.
#[allow(
    clippy::type_complexity,
    reason = "the three outcomes ARE the caller's decision points; a struct would add a name without adding information"
)]
fn locate_after(
    path: &Path,
    file: &mut fs::File,
    len: u64,
    after: u64,
) -> Result<Result<Option<u64>, ()>, SessionError> {
    // The header bound is checked here too: a newline-free file must fail as a
    // malformed header, not send the bisection through a 500 MB "line".
    let header_end = header_end_offset(path)?;
    // Bisect on the monotone predicate P(offset) = "the first line starting at
    // or after `offset` has `seq > after`". P is false below the page start and
    // true at or above it, so the search converges on the boundary.
    //
    // Both bounds move by an amount that STRICTLY shrinks the interval
    // (`high = mid` with `mid < high`; `low = mid + 1` with `mid >= low`).
    // Narrowing `high` to the probed line's start instead would fail to shrink
    // whenever that start already equals `high` — an infinite loop, which is
    // exactly how this first shipped.
    // A bounded loop, not `while low < high`: a bound that fails to shrink
    // would hang the whole test binary instead of failing, and a hang is the
    // worse failure. [`MAX_PROBES`] covers the largest session file many times
    // over (log2 of `SESSION_SIZE_LIMIT` is 29), so hitting it means the
    // reasoning above broke — hand the read to the linear scan.
    let mut low = header_end;
    let mut high = len;
    for _ in 0..MAX_PROBES {
        if low >= high {
            break;
        }
        let mid = low + (high - low) / 2;
        match probe_line_at(path, file, mid, len)? {
            // The probed line may start past `mid`; P(mid) is still true, so
            // `high = mid` stays sound (conservative, never wrong).
            ProbeLine::Event { seq, .. } if seq > after => high = mid,
            // P(mid) false: every offset at or below it is false too.
            ProbeLine::Event { .. } => low = mid + 1,
            // No event at or after `mid`: P(mid) is false as well.
            ProbeLine::PastEnd => high = mid,
            ProbeLine::Damaged | ProbeLine::Oversized => return Ok(Err(())),
        }
    }
    if low >= len {
        return Ok(Ok(None));
    }
    // `low` is the first offset whose probe classifies as P-true; the line
    // that actually starts there is the page start.
    match probe_line_at(path, file, low, len)? {
        ProbeLine::Event { start, seq } if seq > after => Ok(Ok(Some(start))),
        ProbeLine::Event { .. } | ProbeLine::PastEnd => Ok(Ok(None)),
        ProbeLine::Damaged | ProbeLine::Oversized => Ok(Err(())),
    }
}

/// The byte offset just past the header line (the file's first line).
///
/// Bounded like [`read_header_line`]: a newline-free file is a malformed
/// session, not a reason to stream the whole thing into memory here.
fn header_end_offset(path: &Path) -> Result<u64, SessionError> {
    const HEADER_LINE_MAX_BYTES: u64 = 1024 * 1024;
    let mut file = fs::File::open(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let reader = BufReader::new(&mut file);
    let mut discarding: Vec<u8> = Vec::new();
    let read = reader
        .take(HEADER_LINE_MAX_BYTES)
        .read_until(b'\n', &mut discarding)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if read as u64 >= HEADER_LINE_MAX_BYTES && discarding.last() != Some(&b'\n') {
        return Err(SessionError::Corrupt {
            path: path.to_path_buf(),
            detail: format!("header line exceeds the {HEADER_LINE_MAX_BYTES}-byte bound"),
        });
    }
    Ok(read as u64)
}

/// The `seq` of the file's first event line, or `None` for a header-only
/// session. One line of work, used only by the "nothing to top up" arm — its
/// sibling (`header_end_offset`) already walked to the same place.
fn first_event_seq(path: &Path) -> Result<Option<u64>, SessionError> {
    let mut file = fs::File::open(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let header_end = header_end_offset(path)?;
    file.seek(SeekFrom::Start(header_end))
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    let mut reader = BufReader::new(&mut file);
    let mut buf: Vec<u8> = Vec::new();
    let read = (&mut reader)
        .take(PROBE_LINE_MAX)
        .read_until(b'\n', &mut buf)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if read == 0 {
        return Ok(None);
    }
    Ok(event_line_seq(&String::from_utf8_lossy(&buf)))
}

/// Classifies the first line that STARTS at or after `offset`.
///
/// "Starts at or after" is the precise predicate the binary search's invariant
/// needs: an offset that already sits on a line start must classify THAT line,
/// not skip it. A probe landing mid-line skips to the next start, which the
/// search tolerates (it only narrows the range).
fn probe_line_at(
    path: &Path,
    file: &mut fs::File,
    offset: u64,
    len: u64,
) -> Result<ProbeLine, SessionError> {
    if offset >= len {
        return Ok(ProbeLine::PastEnd);
    }
    // Is `offset` already a line start? One byte is enough to tell.
    let at_line_start = if offset == 0 {
        true
    } else {
        file.seek(SeekFrom::Start(offset - 1))
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut previous = [0_u8; 1];
        file.read_exact(&mut previous)
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        previous[0] == b'\n'
    };
    file.seek(SeekFrom::Start(offset))
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    let mut reader = BufReader::new(&mut *file);
    let mut buf: Vec<u8> = Vec::new();
    let start = if at_line_start {
        offset
    } else {
        let mut skipped: Vec<u8> = Vec::new();
        let read = (&mut reader)
            .take(PROBE_LINE_MAX)
            .read_until(b'\n', &mut skipped)
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if read == 0 {
            return Ok(ProbeLine::PastEnd);
        }
        if skipped.last() != Some(&b'\n') {
            // Either a torn tail (no event) or a line past the probe bound.
            return Ok(if read as u64 >= PROBE_LINE_MAX {
                ProbeLine::Oversized
            } else {
                ProbeLine::PastEnd
            });
        }
        // `skipped` may have ended mid-file only on a torn tail; a complete
        // newline means the next line starts right after it.
        (offset as usize + read) as u64
    };
    buf.clear();
    let read = (&mut reader)
        .take(PROBE_LINE_MAX)
        .read_until(b'\n', &mut buf)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if read == 0 {
        return Ok(ProbeLine::PastEnd);
    }
    let terminated = buf.last() == Some(&b'\n');
    let text = String::from_utf8_lossy(&buf).into_owned();
    let line = text.trim_end_matches(['\n', '\r']);
    if line.trim().is_empty() {
        // A blank line carries no seq but is not damage either: hand the
        // search the next start and let it keep narrowing.
        return Ok(ProbeLine::Event {
            start: start + read as u64,
            seq: 0,
        });
    }
    if !terminated && serde_json::from_str::<Event>(line).is_err() {
        // The torn tail: not an event, so nothing at or after it.
        return Ok(ProbeLine::PastEnd);
    }
    match event_line_seq(line) {
        Some(seq) => Ok(ProbeLine::Event { start, seq }),
        None if terminated => Ok(ProbeLine::Damaged),
        None => Ok(ProbeLine::PastEnd),
    }
}

/// The forward body scan behind the top-up anchor.
///
/// Keeping the OLDEST `limit` events above the anchor is inherent: a file
/// carries no index, so reaching the anchor costs the prefix. What this scan
/// avoids is paying for the whole stream twice — it stops as soon as its
/// answer cannot change any more (page full, both "more" flags settled).
fn scan_forward(
    path: &Path,
    file: &mut fs::File,
    anchor: WindowAnchor,
    limit: usize,
) -> Result<WindowCapture, SessionError> {
    scan_forward_from(path, file, anchor, limit, 0, false)
}

/// The forward body scan starting at a byte offset.
///
/// `first_line` says whether `offset` sits at a line START (then the line there
/// is an event candidate) or at byte zero (then that line is the HEADER, read
/// and gated separately, and must be skipped). `older` is the caller's
/// pre-answer for [`WindowCapture::has_more_before`] — the located scan knows
/// it from the offset, the whole-file scan has to observe it.
fn scan_forward_from(
    path: &Path,
    file: &mut fs::File,
    anchor: WindowAnchor,
    limit: usize,
    offset: u64,
    older: bool,
) -> Result<WindowCapture, SessionError> {
    let WindowAnchor::After(after) = anchor else {
        // The two newest-first anchors are served by `scan_reverse`; reaching
        // here would mean the dispatcher lost a variant.
        return Err(SessionError::Corrupt {
            path: path.to_path_buf(),
            detail: "forward scan asked for a reverse anchor".to_owned(),
        });
    };
    file.seek(SeekFrom::Start(offset))
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    let mut reader = BufReader::new(&mut *file);
    let mut page: std::collections::VecDeque<(u64, String)> = std::collections::VecDeque::new();
    let mut older = older;
    let mut newer = false;
    let mut skip_header = offset == 0;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        if read == 0 {
            break;
        }
        if skip_header {
            // The header: read and gated separately, never an event.
            skip_header = false;
            continue;
        }
        let terminated = buf.last() == Some(&b'\n');
        // Byte-level and lossy for the same reason as the backward scan: one
        // torn multi-byte tail must not fail the page (contract 052).
        let text = String::from_utf8_lossy(&buf).into_owned();
        let line = text.trim_end_matches(['\n', '\r']);
        if line.trim().is_empty() {
            continue;
        }
        if !terminated && serde_json::from_str::<Event>(line).is_err() {
            // The torn tail (contract 052): trimmed, never an error.
            break;
        }
        match event_line_seq(line) {
            Some(seq) if seq > after => {
                if page.len() < limit {
                    page.push_back((seq, line.to_owned()));
                } else {
                    newer = true;
                }
            }
            Some(_) => older = true,
            None => {
                // Same rule as the backward scan: a terminated line with no
                // `seq` is corruption and is reported, never passed over.
                return Err(SessionError::Corrupt {
                    path: path.to_path_buf(),
                    detail: "invalid event line: missing seq".to_owned(),
                });
            }
        }
        if older && newer {
            break;
        }
    }
    Ok(WindowCapture {
        lines: page.into_iter().collect(),
        has_more_before: older,
        has_more_after: newer,
    })
}

/// Counts the number of already-written event lines in a session file.
///
/// Blank lines are not events (the read side skips them), so they are excluded
/// here too — otherwise `count_events` and `read_session` would drift and the
/// next append seq would collide with an event id (contract 046). A torn
/// trailing line (crash mid-append, invalid JSON, no closing newline) is not
/// an event either: it is excluded exactly like `read_session` trims it, so
/// the next append seq continues after the last COMPLETE event (contract 052).
fn count_events(path: &Path) -> Result<u64, SessionError> {
    if !path.exists() {
        return Err(SessionError::NotFound {
            session_id: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        });
    }
    if fs::metadata(path)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len()
        > SESSION_SIZE_LIMIT
    {
        return Err(SessionError::TooLarge {
            path: path.to_path_buf(),
            limit: SESSION_SIZE_LIMIT,
        });
    }
    let mut file = fs::File::open(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let len = file
        .metadata()
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .len();
    // Whether the file ends with a newline tells us if the last line is a
    // torn tail.
    let ends_with_newline = if len == 0 {
        true
    } else {
        file.seek(SeekFrom::End(-1))
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let mut last = [0u8; 1];
        file.read_exact(&mut last)
            .map_err(|source| SessionError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        last[0] == b'\n'
    };
    file.seek(SeekFrom::Start(0))
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    let reader = BufReader::new(file);
    // Subtract the header line; blank lines are not events.
    let mut count = 0u64;
    let mut last_line = String::new();
    for line in reader.lines() {
        let line = line.map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if !line.trim().is_empty() {
            count += 1;
            last_line = line;
        }
    }
    // A torn tail (invalid JSON, no newline) is not an event: excluding it
    // keeps `count_events` aligned with `read_session` so the next append seq
    // does not jump over a line the read side drops (contract 052).
    if !ends_with_newline && serde_json::from_str::<Event>(last_line.trim()).is_err() {
        count = count.saturating_sub(1);
    }
    Ok(count.saturating_sub(1))
}

/// Appends a line and fsyncs the file, so a crash mid-append cannot leave a
/// half-written line on the disk (contract 046).
///
/// On unix the file is created with mode 0600, never the umask default
/// (0644 under 022): session JSONL carries the full prompt text and tool
/// payloads, so the file itself must be private even when the parent
/// directory's 0700 was pre-created loose (the vault face sets the same
/// mode for the same reason).
fn write_append_synced(path: &Path, line: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    let options = {
        use std::os::unix::fs::OpenOptionsExt;
        let mut o = OpenOptions::new();
        o.create(true).append(true).mode(0o600);
        o
    };
    #[cfg(not(unix))]
    let mut options = OpenOptions::new();
    #[cfg(not(unix))]
    options.create(true).append(true);
    let mut file = options.open(path)?;
    writeln!(file, "{line}")?;
    file.sync_all()
}

/// The tail window scanned to decide whether a session file ends cleanly
/// before the next append.
const TAIL_WINDOW: u64 = 256 * 1024;

/// Scans backwards from `end` for the final newline and returns the offset
/// just after it (0 when the prefix holds no newline at all). Used by the
/// oversized-tail classification in [`ensure_newline_terminated`]: a line
/// longer than the tail window cannot have its start seen from inside the
/// window. The range below `end` is known newline-free upstream, so the scan
/// never re-reads the window.
fn scan_back_line_start(file: &mut std::fs::File, end: u64) -> std::io::Result<u64> {
    const SCAN_CHUNK: u64 = 64 * 1024;
    let mut cursor = end;
    while cursor > 0 {
        let chunk = SCAN_CHUNK.min(cursor) as usize;
        let start = cursor - chunk as u64;
        file.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0u8; chunk];
        file.read_exact(&mut buf)?;
        if let Some(pos) = buf.iter().rposition(|&b| b == b'\n') {
            return Ok(start + pos as u64 + 1);
        }
        cursor = start;
    }
    Ok(0)
}

/// Ensures a session file ends with a newline before a new event is appended,
/// so a crash's torn tail (or an external writer's legal no-newline line) is
/// never concatenated onto the new event (contract 052). The legality
/// predicate is the READ FACES' trim predicate — a final line survives iff
/// it parses as an [`Event`] (review F-3), so what this face keeps is
/// exactly what a load would keep:
///
/// - a legal no-newline tail (a valid `Event`) is terminated with a newline;
/// - a torn tail (an `Event`-invalid line, crash artifact) is truncated
///   away, so the next event becomes the new final line and the read side
///   is not bricked by a newline-terminated bad line.
///
/// The classification holds for a tail LONGER than the window too (review
/// RO-3): the line's true start is located by a backward scan and the whole
/// line is classified — a blind newline append used to turn a torn oversized
/// tail into a newline-terminated invalid line, which the read face never
/// trims, permanently corrupting a recoverable session.
fn ensure_newline_terminated(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::metadata(path)?;
    let len = metadata.len();
    if len == 0 {
        return Ok(());
    }
    let window = TAIL_WINDOW.min(len) as usize;
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    file.seek(SeekFrom::End(-(window as i64)))?;
    let mut buf = vec![0u8; window];
    file.read_exact(&mut buf)?;
    if buf.last() == Some(&b'\n') {
        return Ok(());
    }
    // The last line starts right after the final newline in the window.
    let Some(tail_start) = buf.iter().rposition(|&b| b == b'\n') else {
        // No newline in the whole window: the final line is longer than the
        // tail window, so classify it at its true start (review RO-3).
        let line_start = scan_back_line_start(&mut file, len - window as u64)?;
        let line_len = (len - line_start) as usize;
        if line_len as u64 > SESSION_SIZE_LIMIT {
            // A tail line this size means the file is unreadable by the
            // size-gated read faces anyway; refuse to classify (and to
            // truncate) rather than guess.
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "session tail line is {line_len} bytes, over the {SESSION_SIZE_LIMIT} byte limit; refusing to classify"
                ),
            ));
        }
        if line_start == 0 {
            // The whole file is ONE line, so it sits in the HEADER position:
            // the event-line predicate below does not apply there (the read
            // faces never trim the header line). Terminate it exactly as
            // this face always has — a header-only file interrupted before
            // its newline is a legal recoverable shape, not a torn tail.
            file.seek(SeekFrom::End(0))?;
            return file.write_all(b"\n");
        }
        file.seek(SeekFrom::Start(line_start))?;
        let mut line = vec![0u8; line_len];
        file.read_exact(&mut line)?;
        // The classification predicate is the READ FACES' trim predicate —
        // `Event` parses or it does not (review F-3): a JSON-valid but
        // Event-invalid tail must truncate (exactly what a load would
        // trim), not terminate — a newline-terminated invalid line is a
        // permanent Corrupt. `from_slice` also keeps the cost at one
        // line-sized buffer, bounded by SESSION_SIZE_LIMIT — the same
        // whole-file read the read faces already pay to load this session.
        if serde_json::from_slice::<Event>(line.trim_ascii_end()).is_ok() {
            // A legal oversized line: terminate it.
            file.seek(SeekFrom::End(0))?;
            file.write_all(b"\n")?;
        } else {
            // A torn oversized tail: truncate it at the line start — exactly
            // what the read face would have trimmed on a load before this
            // append, so the session stays recoverable.
            file.set_len(line_start)?;
        }
        return Ok(());
    };
    let tail_start = tail_start + 1;
    let tail = std::str::from_utf8(&buf[tail_start..]).unwrap_or("");
    // Same predicate as the oversized branch and the read faces' trim: an
    // `Event` parse, not bare JSON (review F-3).
    if serde_json::from_str::<Event>(tail.trim_end()).is_ok() {
        // A legal no-newline tail: terminate it.
        file.seek(SeekFrom::End(0))?;
        file.write_all(b"\n")?;
    } else {
        // A torn tail: truncate it away so the next event does not concatenate.
        let full_start = len - window as u64 + tail_start as u64;
        file.set_len(full_start)?;
    }
    Ok(())
}

/// Fsyncs a directory so a newly created entry survives a crash.
#[cfg(unix)]
fn fsync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir)?.sync_all()
}

/// Fsync is a no-op for directories on platforms where it is not supported.
// Signature parity with the unix face; there is no directory fsync here, so
// the Result is always Ok.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the unix face returns io::Result and callers are shared; a different return type here would split them"
)]
fn fsync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The maximum depth of a fork parent chain walked by [`SessionStore::resume`]
/// (contract 046): a hand-edited chain longer than this is an error, not an
/// unbounded walk.
const MAX_FORK_DEPTH: usize = 32;

/// Validates a session id against the allowed character set
/// `[A-Za-z0-9_-]`. Anything else — path separators, `..` traversal, absolute
/// paths, control characters — is rejected so a caller-supplied id can never
/// escape the sessions directory (contract 046).
///
/// Public so the session companion faces (the contract-174 task store)
/// enforce the SAME charset on the ids they turn into path components —
/// one source for the escape rule, not two.
///
/// # Errors
///
/// Returns [`SessionError::SessionIdInvalid`] for an empty id or any byte
/// outside `[A-Za-z0-9_-]`.
pub fn validate_session_id(session_id: &str) -> Result<(), SessionError> {
    if !session_id.is_empty()
        && session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Ok(())
    } else {
        Err(SessionError::SessionIdInvalid {
            session_id: session_id.to_owned(),
        })
    }
}

/// True when the event belongs in the audit projection (HLD §2.4).
///
/// Delegates to [`EventKind::is_audit_event`] — the single source shared with
/// the audit surface (contract 049).
fn is_audit_event(kind: &EventKind) -> bool {
    kind.is_audit_event()
}

/// Redacts sensitive fields in an event's payload (HLD §2.4).
// The length IS the mechanism (review RO-1): every `EventKind` variant is an
// explicit arm — identifier-only families pass through, free-text families
// sanitize — so a variant added without an arm is a compile error, never a
// silent `other` fallback.
#[expect(
    clippy::too_many_lines,
    reason = "exhaustive per-variant redaction table"
)]
fn redact_event(event: &Event) -> Event {
    let mut redacted = event.clone();
    redacted.kind = match &event.kind {
        EventKind::ToolCall {
            call_id,
            tool_name,
            arguments,
        } => EventKind::ToolCall {
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            arguments: redact_tool_arguments(arguments),
        },
        EventKind::UserPrompt {
            text,
            display_text,
            ide_summary,
            images,
        } => EventKind::UserPrompt {
            // A user prompt can embed `api_key = sk-...` shaped text; the same
            // workspace-wide text redaction the audit pipeline applies scrubs
            // it before export (contract 049 — both surfaces sanitize it).
            text: shadow_audit::sanitize_text(text),
            display_text: shadow_audit::sanitize_text(display_text),
            // The IDE digest names a FILE PATH (workspace content, not
            // operator prose) and rides the same scrub: a path is
            // repo-controlled and the export face must not become the one
            // place it slips through unredacted.
            ide_summary: shadow_audit::sanitize_text(ide_summary),
            // The redacted export face (contract 181): the projection IS the
            // export, so image payloads ride it verbatim like the session
            // JSONL face (the audit record face is the one that redacts).
            images: images.clone(),
        },
        EventKind::LazyInstructionInjected { path, content } => {
            EventKind::LazyInstructionInjected {
                // An injected instruction file is disk content entering the
                // conversation: the same text redaction as UserPrompt scrubs
                // credential-shaped lines before export (contract 172/049).
                path: path.clone(),
                content: shadow_audit::sanitize_text(content),
            }
        }
        EventKind::LazyInstructionSkipped { path, reason } => EventKind::LazyInstructionSkipped {
            path: path.clone(),
            reason: shadow_audit::sanitize_text(reason),
        },
        EventKind::TodoReminderInjected { content } => EventKind::TodoReminderInjected {
            // The reminder body embeds the task list — user-shaped disk
            // content entering the conversation: the same text redaction
            // as UserPrompt scrubs credential-shaped lines before export
            // (contract 174/049).
            content: shadow_audit::sanitize_text(content),
        },
        // `TodoUpdated` deliberately has NO arm here: it is a display-only
        // projection (is_audit_event = false, contract 174 revision), so the
        // export filter above already excludes it before redaction runs —
        // model-authored subjects never reach an export through this face.
        // A dead per-variant arm here would silently claim a second
        // protection that the filter alone provides; if the event is ever
        // promoted into the audit projection, its redaction arm must be
        // added in the SAME contract revision that flips the filter.
        EventKind::PermissionDenied {
            permission_kind,
            tool,
            reason,
        } => EventKind::PermissionDenied {
            permission_kind: permission_kind.clone(),
            tool: tool.clone(),
            reason: shadow_audit::sanitize_text(reason),
        },
        EventKind::Error { kind, message } => EventKind::Error {
            kind: kind.clone(),
            // Error messages can embed credential fragments (e.g. provider
            // auth failures echoing a rejected key): the same workspace-wide
            // text redaction the audit pipeline applies (shadow-audit
            // sanitize_text) scrubs key=value shaped secrets here too.
            message: shadow_audit::sanitize_text(message),
        },
        EventKind::Compaction {
            reason,
            strategy,
            tokens_before,
            tokens_after,
            summary,
            mode,
            pivot_seq,
            cleared,
        } => EventKind::Compaction {
            reason: reason.clone(),
            strategy: strategy.clone(),
            tokens_before: *tokens_before,
            tokens_after: *tokens_after,
            // The persisted summary body is conversation-derived disk
            // content: the same text redaction as UserPrompt scrubs
            // credential-shaped lines before export (contract 027 revision
            // / 049 — the export must not leak what the redaction single
            // source defines as sensitive).
            summary: summary
                .as_ref()
                .map(|text| shadow_audit::sanitize_text(text)),
            // The partial-compact pair (contract 199) is metadata, not
            // content: it passes through verbatim.
            mode: mode.clone(),
            pivot_seq: *pivot_seq,
            // The cleared record is pure arithmetic (counts plus a token
            // delta): no conversation content to redact, so it passes
            // through verbatim like the partial pair above.
            cleared: *cleared,
        },
        EventKind::MemoryRecallInjected { topics, content } => {
            EventKind::MemoryRecallInjected {
                topics: topics.clone(),
                // The reminder body embeds recalled memory topic files —
                // disk-derived conversation content: the same text
                // redaction as UserPrompt scrubs credential-shaped lines
                // before export (contract 160 revision / 049).
                content: shadow_audit::sanitize_text(content),
            }
        }
        EventKind::FileChangeNotice { path, content } => EventKind::FileChangeNotice {
            path: path.clone(),
            // The change snippet embeds disk-derived conversation content:
            // the same text redaction the 204 injection family applies
            // scrubs credential-shaped lines before export (contract 225 /
            // 049).
            content: shadow_audit::sanitize_text(content),
        },
        EventKind::LuaRunReport {
            tool,
            call_id,
            ok,
            wall_ms,
            cpu_ms,
            memory_bytes,
            error_kind,
            error,
            terminal_output,
        } => EventKind::LuaRunReport {
            tool: tool.clone(),
            call_id: call_id.clone(),
            ok: *ok,
            wall_ms: *wall_ms,
            cpu_ms: *cpu_ms,
            memory_bytes: *memory_bytes,
            error_kind: error_kind.clone(),
            // The error message and the terminal text are script-authored
            // faces (an error echoes script source; terminal.write is
            // script output): the same text redaction the injection family
            // applies scrubs credential-shaped lines before export
            // (contract 227 / 049).
            error: error.as_ref().map(|text| shadow_audit::sanitize_text(text)),
            terminal_output: terminal_output
                .as_ref()
                .map(|text| shadow_audit::sanitize_text(text)),
        },
        EventKind::LspDiagnosticsInjected {
            server,
            content,
            summary,
            preview,
        } => {
            EventKind::LspDiagnosticsInjected {
                server: server.clone(),
                // The diagnostics block embeds server-produced file findings
                // — disk-derived conversation content: the same text
                // redaction as the 172/174 injection family scrubs
                // credential-shaped lines before export (contract 204 / 049).
                content: shadow_audit::sanitize_text(content),
                // The notice faces quote the same block lines: the redaction
                // edge covers every carrier of conversation content, not
                // just the body (contract 204 revision / 049).
                summary: shadow_audit::sanitize_text(summary),
                preview: preview
                    .iter()
                    .map(|line| shadow_audit::sanitize_text(line))
                    .collect(),
            }
        }
        EventKind::DreamFinished { ok, summary } => EventKind::DreamFinished {
            ok: *ok,
            // The reflection summary quotes transcript / memory content
            // (LLM-generated): the same export-edge redaction as the recall
            // body scrubs credential-shaped lines (contract 180 revision,
            // 2026-09-03 audit-in decision).
            summary: shadow_audit::sanitize_text(summary),
        },
        EventKind::MemoryStaleReminder { topics, content } => {
            EventKind::MemoryStaleReminder {
                topics: topics.clone(),
                // The stale notice rides the injection family's export edge
                // like every sibling carrier (contract 180, 2026-09-24
                // revision): the body is harness-template text plus topic
                // names today, but the edge must not depend on that staying
                // true (97afaf5 review F14 — the arm's absence let the new
                // audit-in kind bypass redaction entirely).
                content: shadow_audit::sanitize_text(content),
            }
        }
        // Free-text audit families (review RO-1): every family
        // `is_audit_event` admits that carries free text is scrubbed here —
        // these four used to fall through the retired `other` fallback and
        // export verbatim, while the audit summary face sanitized (or
        // dropped) the very same fields.
        EventKind::BashExec {
            command,
            exit_code,
            excluded,
            timed_out,
            ..
        } => EventKind::BashExec {
            // The command is the auditable action: credential-shaped
            // strings are scrubbed, the same face as
            // PermissionDenied.reason.
            command: shadow_audit::sanitize_text(command),
            // Captured stdout/stderr is arbitrary machine text the
            // credential-shape wash cannot fully cover: the export drops it
            // outright — the same "the output never [enters the export]"
            // discipline the audit summary face states (contract 141).
            output: String::new(),
            exit_code: *exit_code,
            excluded: *excluded,
            timed_out: *timed_out,
        },
        EventKind::HookContextInjected {
            hook,
            event,
            content,
        } => EventKind::HookContextInjected {
            hook: hook.clone(),
            event: event.clone(),
            // The injected body is conversation content the model actually
            // received (contract 184 F6): scrubbed at this export edge —
            // exactly what the protocol-side comment claims.
            content: shadow_audit::sanitize_text(content),
        },
        EventKind::PermissionRequest {
            permission_kind,
            tool,
            decision,
            text,
        } => EventKind::PermissionRequest {
            permission_kind: permission_kind.clone(),
            tool: tool.clone(),
            decision: decision.clone(),
            // The evaluated command text the operator was shown (contract
            // 153) rides the same export-edge wash as PermissionDenied.
            text: shadow_audit::sanitize_text(text),
        },
        EventKind::HookFailed {
            hook,
            event,
            reason,
        } => EventKind::HookFailed {
            hook: hook.clone(),
            event: event.clone(),
            // The classified failure reason (contract 184 F4) is free text:
            // the same wash the audit summary face applies before export.
            reason: shadow_audit::sanitize_text(reason),
        },
        EventKind::HookRewake {
            hook,
            event,
            outcome,
            blocking,
            output,
        } => EventKind::HookRewake {
            hook: hook.clone(),
            event: event.clone(),
            // The classified completion shape is identifier-like, but the
            // failed/timeout forms embed free text: the same wash as the
            // HookFailed reason (REQ-SHADOW-041).
            outcome: shadow_audit::sanitize_text(outcome),
            blocking: *blocking,
            // Already redacted at the enqueue edge (REQ-SHADOW-041); the
            // export edge re-washes like every free-text family.
            output: output.as_deref().map(shadow_audit::sanitize_text),
        },
        // Pass-through families, listed explicitly because the `other`
        // fallback is RETIRED (review RO-1): the match is exhaustive, so a
        // new variant without an arm is a compile error instead of a silent
        // fallback, and test_export_covers_every_audit_family +
        // test_export_audit_family_redaction_shapes pin that every audit
        // family lands here ON PURPOSE with its designed export shape (the
        // bff91a2 name-scan guard was tautological under the exhaustive
        // match and is retired — review F-2). The first group are the
        // identifier-only audit families (only ids and numbers, no free
        // text); the second are the non-audit families, excluded by the
        // export filter before redaction runs (`is_audit_event` = false —
        // see the `TodoUpdated` note above).
        EventKind::SubagentStart { .. }
        | EventKind::SubagentStop { .. }
        | EventKind::SubagentUsage { .. }
        | EventKind::SubagentCacheGuard { .. }
        | EventKind::DreamStarted { .. }
        | EventKind::MemorySaved { .. }
        | EventKind::AssistantText { .. }
        | EventKind::CacheBreakAlert { .. }
        // REQ-SHADOW-047: a resource alert carries only numeric readings, a
        // vocabulary-constant label and a thread NAME — no free text, so it
        // rides the pass-through family like CacheBreakAlert.
        | EventKind::ResourceAlert { .. }
        | EventKind::DebugTrace { .. }
        | EventKind::FileCheckpoint { .. }
        | EventKind::MemoryUpdated { .. }
        | EventKind::PermissionGranted { .. }
        | EventKind::ReasoningDelta { .. }
        | EventKind::ReasoningText { .. }
        | EventKind::SessionClosed { .. }
        | EventKind::SessionTitleSet { .. }
        | EventKind::SkillActivated { .. }
        | EventKind::Steer { .. }
        | EventKind::StreamRetried { .. }
        | EventKind::TextDelta { .. }
        | EventKind::TodoUpdated { .. }
        | EventKind::ToolCallStarted { .. }
        // Contract 236: identifier-only (call id, tool name, verdict,
        // duration) — no free text, so the same pass-through family.
        | EventKind::ToolCallFinished { .. }
        | EventKind::ToolResult { .. }
        | EventKind::TurnCompleted { .. }
        | EventKind::TurnStarted { .. }
        | EventKind::TurnUsage { .. }
        // Contract 232: operator-configured absolute directory paths —
        // identifier data, the same pass-through family as the file
        // checkpoint's path list (not free text; the export filter already
        // excludes the non-audit family before redaction runs).
        | EventKind::WorkspaceDirsChanged { .. }
        // 2026-10-15 provider adaptation: the param is one of shadow's own
        // optional cache params and the model is a config-supplied model
        // name — identifier data, the same pass-through family.
        | EventKind::ProviderAdapted { .. } => event.kind.clone(),
    };
    redacted
}

/// Walks a JSON value and replaces sensitive keys with a redaction marker.
fn redact_value(value: &Value) -> Value {
    // Single workspace-wide redaction (shadow-audit): session exports and
    // audit records must agree on what counts as a sensitive key.
    shadow_audit::sanitize_value(value)
}

/// Redacts a ToolCall's `arguments`: leaf-name redaction (sensitive keys) is
/// preserved, AND every string value passes through text-level sanitization —
/// a `bash` command string embedding `Authorization: Bearer sk-live-...`
/// inside its value must be scrubbed like UserPrompt / Error / PermissionDenied
/// text, not only its keys (contract 052).
fn redact_tool_arguments(arguments: &Value) -> Value {
    let redacted = redact_value(arguments);
    match redacted {
        Value::String(text) => Value::String(shadow_audit::sanitize_text(&text)),
        Value::Array(items) => Value::Array(items.iter().map(redact_tool_arguments).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, redact_tool_arguments(&value)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_header_line_fork_point_stays_valid_json() {
        // rollout N-6 (批4c1): the fork-point embedding keeps the header
        // valid JSON with the field at the TOP level. Honest scope note
        // (review C1): under the CURRENT schema the old trim-every-brace
        // form was byte-identical (the last header field is a unit-enum
        // string, so every header line ends in exactly one brace) — this
        // test pins the one-brace CONSTRUCTION, not a fixed regression;
        // the construction only diverges from the old form if a header
        // field ever serializes as an object/array. The un-forked line
        // stays byte-identical to plain serialization.
        let header = SessionHeader::new(
            "0198c0de-0000-7000-8000-0000000000f6".to_owned(),
            "deepseek-v4-flash".to_owned(),
            shadow_protocol::StartupProfile::Full,
        );
        let plain = serde_json::to_string(&header).expect("plain header serializes");
        assert_eq!(
            crate::store::header_line(&header, None),
            plain,
            "no fork point means the plain serialization, byte for byte"
        );
        let forked = crate::store::header_line(&header, Some(42));
        let value: serde_json::Value =
            serde_json::from_str(&forked).expect("the forked header line must parse as JSON");
        assert_eq!(value["fork_point"], serde_json::json!(42));
        assert_eq!(value["session_id"], plain_endpoint_id(&header));
    }

    fn plain_endpoint_id(header: &SessionHeader) -> serde_json::Value {
        serde_json::to_value(header).expect("header re-serializes")["session_id"].clone()
    }

    #[test]
    fn test_unparseable_header_degrades_its_row() {
        // rollout N-5 (批4c1, user decision a): a session whose HEADER line is
        // unparseable JSON degrades its row (identity from the stem, `corrupt`
        // reason) instead of silently vanishing — the mid-stream-corruption
        // face already surfaces a Corrupt row, and an unreadable header is at
        // least as broken a file.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-0000000000f5";
        let path = store.session_path(id).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        std::fs::write(
            &path,
            "{not json at all}\n{\"format\":\"shadow-session\"}\n",
        )
        .expect("writes unparseable header");
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "the row surfaces, it does not vanish");
        assert_eq!(summaries[0].session_id, id);
        assert_eq!(summaries[0].degraded, Some(SessionDegraded::Corrupt));
    }

    use std::io::{Seek as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use chrono::Utc;
    use shadow_protocol::{
        Event, EventKind, EventOrigin, SessionHeader, SubagentLogHeader, ToolResultRef,
    };

    use crate::SessionError;
    use crate::export_projection;

    use super::{
        ExportFormat, FactsFile, FactsStamp, OpenOptions, SESSION_SIZE_LIMIT, SessionDegraded,
        SessionStore, TAIL_WINDOW, TITLE_SOURCE_AUTO, TITLE_SOURCE_USER, WindowAnchor,
        count_events, redact_value, session_file_name,
    };

    /// Creates a unique temp root and returns a guard that removes it on drop.
    fn temp_root() -> (PathBuf, TempRootGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-rollout-tests-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempRootGuard { path: dir })
    }

    #[test]
    fn test_child_log_divert_is_content_idempotent() {
        // Contract 213 revision: the same origin events can reach the divert
        // TWICE — a mid-turn flush batch and the turn-end tail both carry
        // them, and their cursors are independent faces. The ts cursor
        // dedups: the re-offer writes nothing new, so the live view's log
        // source never shows a doubled transcript.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: Some("call-1".to_owned()),
        };
        let event = |seq: u64, ts: chrono::DateTime<Utc>| Event {
            seq,
            ts,
            turn_id: "sub-1".to_owned(),
            kind: EventKind::SubagentStart {
                agent_name: "worker".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
            origin: Some(origin.clone()),
        };
        let batch = vec![
            event(1, Utc::now() - chrono::Duration::seconds(2)),
            event(2, Utc::now() - chrono::Duration::seconds(1)),
        ];
        store.append_child_rows(&id, &batch).expect("first land");
        store.append_child_rows(&id, &batch).expect("re-offer");
        let log = crate::read_run_log(&store.sessions_dir(), &id, "sub-1")
            .expect("reads")
            .expect("log exists");
        assert_eq!(log.events.len(), 2, "the re-offer added no duplicates");
        // A genuinely newer event still lands after the dedup cursor.
        let newer = vec![event(3, Utc::now())];
        store.append_child_rows(&id, &newer).expect("newer lands");
        let log = crate::read_run_log(&store.sessions_dir(), &id, "sub-1")
            .expect("reads")
            .expect("log exists");
        assert_eq!(log.events.len(), 3, "new events are not swallowed");
    }

    #[test]
    fn test_append_batch_concurrent_seq_monotonic() {
        // Contract 003 (the 2026-09-24 review revision): two same-store
        // writers (the memory-task sink and the turn loop's shape) appending
        // concurrently serialize on the in-process append mutex — the second
        // writer never recomputes the first one's start_seq, so the file
        // reads as one strictly increasing run with no duplicate seq, and
        // the count cache agrees with the disk rows afterwards.
        let (root, _guard) = temp_root();
        let store = std::sync::Arc::new(SessionStore::new(&root));
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let event = |n: u64| Event {
            seq: 0,
            ts: Utc::now(),
            turn_id: format!("t{n}"),
            kind: EventKind::UserPrompt {
                text: format!("concurrent {n}"),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        };
        std::thread::scope(|scope| {
            for writer in 0u64..2 {
                let store = std::sync::Arc::clone(&store);
                let id = id.clone();
                scope.spawn(move || {
                    for n in 0u64..25 {
                        let batch = vec![event(writer * 25 + n)];
                        store.append_batch(&id, &batch).expect("concurrent append");
                    }
                });
            }
        });
        let path = store.session_path(&id).expect("session path");
        let landed = count_events(&path).expect("counts");
        assert_eq!(landed, 50, "every batch landed exactly one row");
        let text = std::fs::read_to_string(&path).expect("reads");
        let seqs: Vec<u64> = text
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str::<Event>(line).expect("parses").seq)
            .collect();
        assert_eq!(seqs.len(), 50, "one row per landed event");
        assert_eq!(seqs[0], 1, "numbering starts at 1");
        for (index, pair) in seqs.windows(2).enumerate() {
            assert_eq!(
                pair[1],
                pair[0] + 1,
                "seqs must be strictly increasing without gaps at {index}: {seqs:?}"
            );
        }
        let counts = store.counts.read().expect("counts lock");
        let (cached, _, _) = counts.get(&id).expect("cache entry");
        assert_eq!(*cached, 50, "the count cache matches the disk rows");
    }

    #[test]
    fn test_child_log_divert_dedup_survives_consolidated_runs() {
        // The cursor MUST come from the write-side source events, not the
        // file's last line: the log stores the CONSOLIDATED projection whose
        // ts is the run head's, so a line-read cursor sits stale inside the
        // run and the re-offer re-writes every delta after the head. The
        // exact (ts, seq) cursor keeps the whole run deduped.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let origin = EventOrigin {
            subagent_id: "sub-run".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: Some("call-1".to_owned()),
        };
        let delta = |seq: u64, ts: chrono::DateTime<Utc>| Event {
            seq,
            ts,
            turn_id: "sub-run".to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: format!("chunk {seq} "),
            },
            origin: Some(origin.clone()),
        };
        let base = Utc::now() - chrono::Duration::seconds(2);
        let run = vec![
            delta(1, base),
            delta(2, base + chrono::Duration::milliseconds(10)),
            delta(3, base + chrono::Duration::milliseconds(20)),
        ];
        store.append_child_rows(&id, &run).expect("first land");
        store
            .append_child_rows(&id, &run)
            .expect("re-offer of the run");
        let log = crate::read_run_log(&store.sessions_dir(), &id, "sub-run")
            .expect("reads")
            .expect("log exists");
        assert_eq!(
            log.events.len(),
            1,
            "one consolidated line; the re-offer re-wrote no run tail"
        );
    }

    #[test]
    fn test_child_log_divert_keeps_same_ts_newer_seq_event() {
        // A genuinely new event whose ts EQUALS the cursor's ts must land:
        // the cursor is lexicographic (ts, seq), so seq breaks the tie —
        // the strict ts-only filter silently dropped it forever.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let origin = EventOrigin {
            subagent_id: "sub-tie".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: Some("call-1".to_owned()),
        };
        let event = |seq: u64, ts: chrono::DateTime<Utc>| Event {
            seq,
            ts,
            turn_id: "sub-tie".to_owned(),
            kind: EventKind::SubagentStart {
                agent_name: "worker".to_owned(),
                subagent_id: "sub-tie".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
            origin: Some(origin.clone()),
        };
        let at = Utc::now() - chrono::Duration::seconds(1);
        store
            .append_child_rows(&id, &[event(1, at)])
            .expect("first land");
        store
            .append_child_rows(&id, &[event(2, at)])
            .expect("same-ts newer seq lands");
        let log = crate::read_run_log(&store.sessions_dir(), &id, "sub-tie")
            .expect("reads")
            .expect("log exists");
        assert_eq!(log.events.len(), 2, "the tie-broken event is not swallowed");
    }

    /// Removes a temp root on drop.
    struct TempRootGuard {
        path: PathBuf,
    }

    impl Drop for TempRootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn event(seq: u64, text: &str) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
            origin: None,
        }
    }

    /// An origin-bearing event as the subagent live stream produces them
    /// (contract 187): the child id doubles as the turn id.
    fn child_event(
        seq: u64,
        kind: EventKind,
        subagent_id: &str,
        depth: u32,
        parent_call_id: Option<&str>,
    ) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: subagent_id.to_owned(),
            kind,
            origin: Some(EventOrigin {
                subagent_id: subagent_id.to_owned(),
                agent_name: "general-purpose".to_owned(),
                depth,
                parent_call_id: parent_call_id.map(str::to_owned),
            }),
        }
    }

    /// Reads one child run log as raw lines (the header line first).
    fn child_log_lines(store: &SessionStore, session_id: &str, subagent_id: &str) -> Vec<String> {
        let path = crate::subagent_log::log_path(&store.sessions_dir(), session_id, subagent_id);
        std::fs::read_to_string(path)
            .expect("child log reads")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Parses a child log's event rows (everything after the header).
    fn child_log_events(store: &SessionStore, session_id: &str, subagent_id: &str) -> Vec<Event> {
        child_log_lines(store, session_id, subagent_id)[1..]
            .iter()
            .map(|line| serde_json::from_str(line).expect("child row parses"))
            .collect()
    }

    #[test]
    fn test_concurrent_live_only_batches_child_log_dense() {
        // The all-live-only early-exit path diverts under the SAME in-process
        // append mutex as the parent face (review RO-6): two clones pushing
        // live-only batches concurrently cannot interleave one child log's
        // count→write section on any platform — "child locks are only taken
        // under the parent lock" holds for both paths out of append_batch.
        //
        // A shared monotone tick stamps every event with a unique ts: the
        // divert's content-level dedup (contract 213) drops anything at or
        // before the last-written (ts, source seq) cursor, so synthetic
        // same-clock events from two threads would legitimately dedup and
        // mask the property under test.
        static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aece-51b4-77a2-94ff-3bcf854b980e";
        let store_a = store.clone();
        let store_b = store.clone();
        let id_a = id.clone();
        let id_b = id.clone();
        let child_a = child.to_owned();
        let child_b = child.to_owned();
        let push_batches =
            |store: SessionStore, session_id: String, child_id: String, tag: &'static str| {
                for _n in 0..10u64 {
                    let batch: Vec<Event> = (0..20u64)
                        .map(|_| {
                            let tick = TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            Event {
                                seq: tick + 1,
                                // ts derives from the tick alone (a fixed epoch +
                                // tick offset), never from a per-event clock read:
                                // a thread preempted between the tick fetch and a
                                // clock read would stamp a LATER tick EARLIER, and
                                // the contract-213 dedup would legitimately drop
                                // the "stale" clump — a test-design artifact, not
                                // a serialization failure.
                                ts: chrono::DateTime::from_timestamp_millis(
                                    1_700_000_000_000 + i64::try_from(tick).expect("tick fits"),
                                )
                                .expect("fixed epoch timestamp is in range"),
                                turn_id: child_id.clone(),
                                // Origin-bearing tool calls are live-only payload
                                // rows (the divert's feed) and are NOT delta runs,
                                // so consolidation lands each row one-for-one —
                                // the density assertion then witnesses row-level
                                // no-loss, not batch-level.
                                kind: EventKind::ToolCall {
                                    call_id: format!("call-{tag}-{tick}"),
                                    tool_name: "read".to_owned(),
                                    arguments: serde_json::json!({ "path": "a.rs" }),
                                },
                                origin: Some(EventOrigin {
                                    subagent_id: child_id.clone(),
                                    agent_name: "general-purpose".to_owned(),
                                    depth: 1,
                                    parent_call_id: Some("call-1".to_owned()),
                                }),
                            }
                        })
                        .collect();
                    store
                        .append_child_rows(&session_id, &batch)
                        .expect("live-only batch diverts");
                }
            };
        let handle_a = std::thread::spawn(move || {
            push_batches(store_a, id_a, child_a, "a");
        });
        let handle_b = std::thread::spawn(move || {
            push_batches(store_b, id_b, child_b, "b");
        });
        handle_a.join().expect("a joins");
        handle_b.join().expect("b joins");
        let events = child_log_events(&store, &id, child);
        // What the lock guarantees: every LANDed row is unique and the child
        // seq is a dense 1..=n prefix — an interleaved count→write section
        // (the pre-fix non-unix hole) would surface as DUPLICATE seqs. The
        // landed COUNT may sit below the offered 400: the contract-213
        // content-level dedup cursor is per (session, child) in the SHARED
        // cache, so a batch whose (ts, seq) pairs all sit at or before the
        // cursor — an out-of-order offer from the other producer thread — is
        // dropped wholesale by design. Density, not volume, is the witness.
        let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
        let unique: std::collections::HashSet<u64> = seqs.iter().copied().collect();
        assert_eq!(
            unique.len(),
            seqs.len(),
            "no duplicate child seq under concurrency: {seqs:?}"
        );
        let mut sorted = seqs.clone();
        sorted.sort_unstable();
        let expected: Vec<u64> = (1..=sorted.len() as u64).collect();
        assert_eq!(sorted, expected, "landed child seq is a dense prefix");
        assert!(
            sorted.len() >= 20,
            "at least the cursor-free first batch lands: {}",
            sorted.len()
        );
    }

    #[test]
    fn test_subagent_log_self_contained_transcript() {
        // Contract 211, the self-containment promise: one delegation's whole
        // transcript — text block, tool call, tool result — lands in ITS OWN
        // file with dense child-local seqs, replayable without the parent.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aece-51b4-77a2-94ff-3bcf854b980d";
        let batch = vec![
            child_event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "scanning files".to_owned(),
                },
                child,
                1,
                Some("call-1"),
            ),
            child_event(
                2,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": "a.rs" }),
                },
                child,
                1,
                Some("call-1"),
            ),
            child_event(
                3,
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: Some("read".to_owned()),
                    budget_kind: Some("inline".to_owned()),
                    reference: ToolResultRef::Inline("file body".to_owned()),
                },
                child,
                1,
                Some("call-1"),
            ),
        ];
        store.append_child_rows(&id, &batch).expect("appends");
        let events = child_log_events(&store, &id, child);
        assert_eq!(
            events.len(),
            3,
            "delta run consolidates to one block row plus the tool rows"
        );
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event.seq, index as u64 + 1, "dense child-local seqs");
        }
        assert!(
            events.iter().any(|event| matches!(
                &event.kind,
                EventKind::AssistantText { text, .. } if text.contains("scanning files")
            )),
            "the transcript body survives: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(&event.kind, EventKind::ToolCall { tool_name, .. } if tool_name == "read"))
        );
    }

    #[test]
    fn test_parent_session_free_of_child_transcript() {
        // P1 (the user's hard rule): the SAME batch leaves the parent file
        // with ZERO child-transcript rows — the persist_mid_turn projection
        // is untouched by the divert.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aed0-4593-70f0-8a92-26e150cf9c0f";
        let batch = vec![
            child_event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "child only".to_owned(),
                },
                child,
                1,
                None,
            ),
            child_event(
                2,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "grep".to_owned(),
                    arguments: serde_json::json!({ "pattern": "x" }),
                },
                child,
                1,
                None,
            ),
        ];
        store.append_batch(&id, &batch).expect("appends");
        let loaded = store.resume(&id).expect("resumes");
        assert!(
            loaded.events.is_empty(),
            "no child transcript row lands in the parent: {:?}",
            loaded.events
        );
    }

    #[test]
    fn test_subagent_log_header_carries_parent_binding() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000001";
        let mut event = child_event(
            1,
            EventKind::SubagentStop {
                subagent_id: child.to_owned(),
                ok: true,
            },
            child,
            1,
            Some("call-42"),
        );
        if let Some(origin) = event.origin.as_mut() {
            origin.agent_name = "explorer".to_owned();
        }
        store.append_child_rows(&id, &[event]).expect("appends");
        let line = child_log_lines(&store, &id, child).remove(0);
        let header: SubagentLogHeader = serde_json::from_str(&line).expect("header parses");
        assert_eq!(header.format, "shadow-subagent-log");
        assert_eq!(header.parent_session_id, id);
        assert_eq!(header.subagent_id, child);
        assert_eq!(header.agent_name, "explorer");
        assert_eq!(header.parent_call_id.as_deref(), Some("call-42"));
    }

    #[test]
    fn test_v19_origin_without_parent_call_id_logs() {
        // A v19-era origin (no parent_call_id) still logs: the header keeps
        // the field present as an explicit null.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000002";
        store
            .append_child_rows(
                &id,
                &[child_event(
                    1,
                    EventKind::SubagentStop {
                        subagent_id: child.to_owned(),
                        ok: true,
                    },
                    child,
                    1,
                    None,
                )],
            )
            .expect("appends");
        let lines = child_log_lines(&store, &id, child);
        assert!(
            lines[0].contains("\"parent_call_id\":null"),
            "v19 binding stays an explicit wire null: {}",
            lines[0]
        );
        assert_eq!(child_log_events(&store, &id, child).len(), 1);
    }

    #[test]
    fn test_whitelist_rows_also_land_in_child_log() {
        // The start/usage/stop summary rows exist in BOTH faces: the parent
        // keeps its transcript-visible index, the child log stays
        // self-contained — each face with its own single writer.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000003";
        let batch = vec![
            child_event(
                1,
                EventKind::SubagentStart {
                    agent_name: "general-purpose".to_owned(),
                    subagent_id: child.to_owned(),
                    depth: 1,
                    fingerprint: 9,
                },
                child,
                1,
                Some("call-7"),
            ),
            child_event(
                2,
                EventKind::SubagentUsage {
                    prompt_cache_hit_tokens: 1,
                    prompt_cache_miss_tokens: 2,
                    completion_tokens: 3,
                    rounds: 1,
                    duration_ms: 5,
                },
                child,
                1,
                Some("call-7"),
            ),
            child_event(
                3,
                EventKind::SubagentStop {
                    subagent_id: child.to_owned(),
                    ok: true,
                },
                child,
                1,
                Some("call-7"),
            ),
        ];
        // Two writers, one per face (2026-10-21 single-writer form): the
        // parent index through `append_batch`, the self-contained child log
        // through `append_child_rows`.
        store.append_batch(&id, &batch).expect("appends");
        assert!(
            !store.sessions_dir().join(&id).join("subagents").exists(),
            "the parent append never writes a child log"
        );
        store
            .append_child_rows(&id, &batch)
            .expect("child rows append");
        let parent_kinds: Vec<&str> = store
            .resume(&id)
            .expect("resumes")
            .events
            .iter()
            .map(|event| event.kind.type_name())
            .collect();
        assert_eq!(
            parent_kinds,
            vec!["subagent_start", "subagent_usage", "subagent_stop"]
        );
        let child_kinds: Vec<&str> = child_log_events(&store, &id, child)
            .iter()
            .map(|event| event.kind.type_name())
            .collect();
        assert_eq!(child_kinds, parent_kinds, "both faces carry the same rows");
    }

    #[test]
    fn test_parallel_subagents_log_to_distinct_files() {
        // Fan-out (contract 188): two children in one batch file into two
        // distinct logs, each containing only its own rows.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let first = "01a0aeee-0000-0000-0000-00000000000a";
        let second = "01a0aeee-0000-0000-0000-00000000000b";
        store
            .append_child_rows(
                &id,
                &[
                    child_event(
                        1,
                        EventKind::TextDelta {
                            index: 0,
                            text: "first child".to_owned(),
                        },
                        first,
                        1,
                        Some("call-a"),
                    ),
                    child_event(
                        2,
                        EventKind::ToolCall {
                            call_id: "c2".to_owned(),
                            tool_name: "grep".to_owned(),
                            arguments: serde_json::json!({ "pattern": "x" }),
                        },
                        second,
                        1,
                        Some("call-b"),
                    ),
                ],
            )
            .expect("appends");
        for (child, call) in [(first, "call-a"), (second, "call-b")] {
            let events = child_log_events(&store, &id, child);
            assert_eq!(events.len(), 1, "{child} gets exactly its own rows");
            for event in &events {
                let origin = event.origin.as_ref().expect("child rows carry origin");
                assert_eq!(origin.subagent_id, child);
                assert_eq!(origin.parent_call_id.as_deref(), Some(call));
            }
        }
    }

    #[test]
    fn test_grandchild_events_log_to_own_file() {
        // Nesting (contract 187): a depth-2 grandchild's rows file under its
        // OWN id, with its depth preserved — not folded into the parent
        // child's log.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let parent_child = "01a0aeee-0000-0000-0000-00000000000p";
        let grandchild = "01a0aeee-0000-0000-0000-00000000000g";
        store
            .append_child_rows(
                &id,
                &[
                    child_event(
                        1,
                        EventKind::TextDelta {
                            index: 0,
                            text: "depth one".to_owned(),
                        },
                        parent_child,
                        1,
                        Some("call-1"),
                    ),
                    child_event(
                        2,
                        EventKind::TextDelta {
                            index: 0,
                            text: "depth two".to_owned(),
                        },
                        grandchild,
                        2,
                        Some("call-2"),
                    ),
                ],
            )
            .expect("appends");
        let grandchild_events = child_log_events(&store, &id, grandchild);
        assert_eq!(grandchild_events.len(), 1);
        let origin = grandchild_events[0]
            .origin
            .as_ref()
            .expect("child rows carry origin");
        assert_eq!(origin.depth, 2, "the grandchild's own depth survives");
        assert_eq!(grandchild_events[0].turn_id, grandchild);
        assert_eq!(child_log_events(&store, &id, parent_child).len(), 1);
    }

    #[test]
    fn test_subagent_log_appends_dense_across_batches() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000004";
        let first: Vec<Event> = vec![
            child_event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "round one".to_owned(),
                },
                child,
                1,
                Some("call-1"),
            ),
            child_event(
                2,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": "a.rs" }),
                },
                child,
                1,
                Some("call-1"),
            ),
        ];
        store.append_child_rows(&id, &first).expect("first appends");
        store
            .append_child_rows(
                &id,
                &[child_event(
                    3,
                    EventKind::TextDelta {
                        index: 0,
                        text: "round two".to_owned(),
                    },
                    child,
                    1,
                    Some("call-1"),
                )],
            )
            .expect("second appends");
        let seqs: Vec<u64> = child_log_events(&store, &id, child)
            .iter()
            .map(|event| event.seq)
            .collect();
        assert_eq!(seqs, vec![1, 2, 3], "batches continue one dense stream");
    }

    #[test]
    fn test_no_subagent_no_subagents_dir() {
        // Laziness: a session with no origin-bearing rows never grows the
        // `subagents/` directory at all.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[event(1, "plain parent row")])
            .expect("appends");
        assert!(
            !store.sessions_dir().join(&id).join("subagents").exists(),
            "no child runs means no child log directory"
        );
    }

    #[test]
    fn test_session_list_ignores_subagent_dir() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000005";
        store
            .append_batch(
                &id,
                &[child_event(
                    1,
                    EventKind::SubagentStop {
                        subagent_id: child.to_owned(),
                        ok: true,
                    },
                    child,
                    1,
                    None,
                )],
            )
            .expect("appends");
        assert_eq!(store.session_ids(), vec![id.clone()]);
        assert_eq!(store.session_summaries().len(), 1);
        assert_eq!(store.session_summaries()[0].session_id, id);
    }

    #[test]
    fn test_debug_trace_excluded_from_subagent_log() {
        // Contract 191 extends to the child log: a debug row is live-only on
        // ANY origin, and its sibling rows are unaffected.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000006";
        store
            .append_child_rows(
                &id,
                &[
                    child_event(
                        1,
                        EventKind::DebugTrace {
                            category: "provider_request".to_owned(),
                            message: "request model=m".to_owned(),
                        },
                        child,
                        1,
                        None,
                    ),
                    child_event(
                        2,
                        EventKind::TextDelta {
                            index: 0,
                            text: "real payload".to_owned(),
                        },
                        child,
                        1,
                        None,
                    ),
                ],
            )
            .expect("appends");
        let raw = child_log_lines(&store, &id, child).join("\n");
        assert!(!raw.contains("debug_trace"), "debug stays live-only: {raw}");
        assert_eq!(child_log_events(&store, &id, child).len(), 1);
        assert!(store.resume(&id).expect("resumes").events.is_empty());
    }

    #[test]
    fn test_subagent_log_failure_does_not_block_parent() {
        // The best-effort sidecar promise: with the child log's path held by
        // a directory (every open fails), the parent append still succeeds
        // and its whitelist rows still land.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000007";
        let occupied = store
            .sessions_dir()
            .join(&id)
            .join("subagents")
            .join(format!("{child}.jsonl"));
        std::fs::create_dir_all(&occupied).expect("occupying dir creates");
        store
            .append_batch(
                &id,
                &[child_event(
                    1,
                    EventKind::SubagentStop {
                        subagent_id: child.to_owned(),
                        ok: false,
                    },
                    child,
                    1,
                    None,
                )],
            )
            .expect("parent append survives the child-log failure");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 1, "the whitelist row still lands");
        assert_eq!(loaded.events[0].kind.type_name(), "subagent_stop");
        assert!(occupied.is_dir(), "the child log stayed unwritable");
    }

    #[test]
    fn test_resume_unaffected_by_subagent_logs() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000008";
        store
            .append_batch(
                &id,
                &[
                    child_event(
                        1,
                        EventKind::SubagentStart {
                            agent_name: "general-purpose".to_owned(),
                            subagent_id: child.to_owned(),
                            depth: 1,
                            fingerprint: 3,
                        },
                        child,
                        1,
                        None,
                    ),
                    child_event(
                        2,
                        EventKind::TextDelta {
                            index: 0,
                            text: "live only".to_owned(),
                        },
                        child,
                        1,
                        None,
                    ),
                ],
            )
            .expect("appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 1, "only the whitelist row loads back");
        assert_eq!(loaded.events[0].kind.type_name(), "subagent_start");
    }

    #[test]
    fn test_subagent_logging_default_on_without_config() {
        // Default-on, zero knobs: a bare store with no configuration step
        // produces the child log from the first origin-bearing batch.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-000000000009";
        store
            .append_child_rows(
                &id,
                &[child_event(
                    1,
                    EventKind::SubagentStop {
                        subagent_id: child.to_owned(),
                        ok: true,
                    },
                    child,
                    1,
                    None,
                )],
            )
            .expect("appends");
        assert_eq!(child_log_lines(&store, &id, child).len(), 2);
    }

    #[test]
    fn test_child_rows_retry_lands_once_and_parent_never_diverts() {
        // 2026-10-21 single-writer form: `append_batch` writes the parent
        // index only — even a batch of child rows leaves no child log — and
        // a retried `append_child_rows` (the producer writer re-offering a
        // window after a failure) lands each row exactly once.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-0000000000aa";
        let batch = [child_event(
            1,
            EventKind::SubagentStop {
                subagent_id: child.to_owned(),
                ok: true,
            },
            child,
            1,
            Some("call-1"),
        )];
        store.append_batch(&id, &batch).expect("parent appends");
        assert!(
            !store.sessions_dir().join(&id).join("subagents").exists(),
            "the parent face diverts nothing"
        );
        store
            .append_child_rows(&id, &batch)
            .expect("child rows land");
        store
            .append_child_rows(&id, &batch)
            .expect("retry re-offers");
        let lines = child_log_lines(&store, &id, child);
        assert_eq!(lines.len(), 2, "one header plus one event row: {lines:?}");
        let events = child_log_events(&store, &id, child);
        assert_eq!(events.len(), 1, "the retry does not duplicate child rows");
        assert_eq!(events[0].seq, 1);
        // An unknown parent session refuses with no filesystem side effect.
        let err = store
            .append_child_rows("01a0aeee-0000-0000-0000-0000000000ff", &batch)
            .expect_err("unknown session refuses");
        assert!(matches!(err, SessionError::NotFound { .. }));
    }

    #[test]
    fn test_invalid_session_id_no_filesystem_side_effect() {
        // Validation precedes every path-layer write (review fix): a crafted
        // session id errors before the divert joins it into paths, leaving no
        // directory inside or outside the store root.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let child = "01a0aeee-0000-0000-0000-0000000000ab";
        let batch = [child_event(
            1,
            EventKind::SubagentStop {
                subagent_id: child.to_owned(),
                ok: true,
            },
            child,
            1,
            None,
        )];
        let err = store
            .append_batch("../escape", &batch)
            .expect_err("charset-invalid id rejects");
        assert!(matches!(err, SessionError::SessionIdInvalid { .. }));
        assert!(
            !root.join("escape").exists(),
            "no traversal directory outside the store root"
        );
        let err = store
            .append_batch("a/b", &batch)
            .expect_err("slash-bearing id rejects");
        assert!(matches!(err, SessionError::SessionIdInvalid { .. }));
        assert!(
            !store.sessions_dir().join("a").exists(),
            "no junk directory inside the sessions root"
        );
    }

    #[test]
    fn test_sibling_child_log_survives_one_child_failure() {
        // Per-child best-effort isolation (review fix): the first child's
        // unwritable log must not starve its siblings' logs in the same
        // batch.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let bad = "01a0aeee-0000-0000-0000-0000000000ac";
        let good = "01a0aeee-0000-0000-0000-0000000000ad";
        let occupied = store
            .sessions_dir()
            .join(&id)
            .join("subagents")
            .join(format!("{bad}.jsonl"));
        std::fs::create_dir_all(&occupied).expect("occupying dir creates");
        store
            .append_child_rows(
                &id,
                &[
                    child_event(
                        1,
                        EventKind::SubagentStop {
                            subagent_id: bad.to_owned(),
                            ok: true,
                        },
                        bad,
                        1,
                        None,
                    ),
                    child_event(
                        2,
                        EventKind::SubagentStop {
                            subagent_id: good.to_owned(),
                            ok: true,
                        },
                        good,
                        1,
                        None,
                    ),
                ],
            )
            .expect("parent append survives the child-log failure");
        assert!(occupied.is_dir(), "the blocked child stayed unwritable");
        assert_eq!(
            child_log_events(&store, &id, good).len(),
            1,
            "the sibling's rows still land"
        );
    }

    #[test]
    fn test_child_log_dense_across_store_instances() {
        // A new store instance (process restart) holds no count cache: the
        // child log's next append must re-count the file — whose first line
        // is the header, not an event — and stay dense (review fix: this is
        // the only path that exercises `count_events` against a child log).
        let (root, _guard) = temp_root();
        let store_a = SessionStore::new(&root);
        let id = store_a
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let child = "01a0aeee-0000-0000-0000-0000000000ae";
        store_a
            .append_child_rows(
                &id,
                &[
                    child_event(
                        1,
                        EventKind::TextDelta {
                            index: 0,
                            text: "round one".to_owned(),
                        },
                        child,
                        1,
                        Some("call-1"),
                    ),
                    child_event(
                        2,
                        EventKind::ToolCall {
                            call_id: "c1".to_owned(),
                            tool_name: "read".to_owned(),
                            arguments: serde_json::json!({ "path": "a.rs" }),
                        },
                        child,
                        1,
                        Some("call-1"),
                    ),
                ],
            )
            .expect("first instance appends");
        drop(store_a);
        let store_b = SessionStore::new(&root);
        store_b
            .append_child_rows(
                &id,
                &[child_event(
                    3,
                    EventKind::TextDelta {
                        index: 0,
                        text: "round two".to_owned(),
                    },
                    child,
                    1,
                    Some("call-1"),
                )],
            )
            .expect("second instance appends");
        let lines = child_log_lines(&store_b, &id, child);
        assert_eq!(lines.len(), 4, "exactly one header line: {lines:?}");
        let seqs: Vec<u64> = child_log_events(&store_b, &id, child)
            .iter()
            .map(|event| event.seq)
            .collect();
        assert_eq!(seqs, vec![1, 2, 3], "recount across instances stays dense");
    }

    #[test]
    fn test_append_only_write() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "a")).expect("append a");
        store.append(&id, &event(2, "b")).expect("append b");
        store.append(&id, &event(3, "c")).expect("append c");

        let path = store.session_path(&id).expect("session path");
        let content = std::fs::read_to_string(&path).expect("file exists");
        let lines = content.lines().collect::<Vec<_>>();
        // Header + 3 events.
        assert_eq!(lines.len(), 4);
        let events = &lines[1..];
        for line in events {
            let parsed: serde_json::Value = serde_json::from_str(line).expect("JSON line parses");
            assert!(parsed.is_object());
        }
        // Events carry monotonic seq 1..=3 (assigned by the store).
        let ev1: Event = serde_json::from_str(events[0]).expect("parses");
        assert_eq!(ev1.seq, 1);
        // Append-only: the earlier bytes are a prefix of the later bytes.
        assert!(content.starts_with("{\"format\":\"shadow-session\""));
    }

    #[test]
    fn test_resume_restores_context() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for i in 0..3 {
            store
                .append(&id, &event(i as u64 + 1, &format!("m{i}")))
                .expect("appends");
        }
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.header.session_id, id);
        assert_eq!(loaded.events.len(), 3);
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[2].kind, event(3, "m2").kind);
    }

    #[test]
    fn test_fork_inherits_parent_prefix() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        for i in 0..5 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(3))
            .expect("forks");
        let loaded = store.resume(&child).expect("resumes child");
        // Child stream starts with parent events 1..3.
        assert_eq!(loaded.events.len(), 3);
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[2].seq, 3);
        assert_eq!(loaded.header.parent_id.as_deref(), Some(parent.as_str()));
    }

    /// The retention window and the stale-fixture age, in seconds: the day
    /// math lives in plain integer consts so every `Duration` constructor
    /// takes a named path — the readable form the units-choice lint asks
    /// for, with no suppression attribute anywhere.
    const RETENTION_SECS: u64 = 30 * 24 * 60 * 60;
    // Read only by the unix stale-reclaim test.
    #[cfg(unix)]
    const STALE_AGE_SECS: u64 = 40 * 24 * 60 * 60;

    /// Backdates a session file's mtime so sweep tests can age one file
    /// without touching the others (std FileTimes — unix and windows both).
    fn backdate(path: &Path, days: u64) {
        let ago = Duration::from_secs(days * 24 * 60 * 60);
        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .expect("opens the session file for times");
        file.set_times(std::fs::FileTimes::new().set_modified(SystemTime::now() - ago))
            .expect("backdates the mtime");
    }

    #[test]
    fn test_session_sweep_deletes_expired_and_spares_active() {
        // Contract 193 cleanup: a session past the retention window is a
        // sweep candidate; the active session stays even when IT is stale;
        // the dry-run face reports the same set without touching the disk.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let stale = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates stale");
        let active = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates active");
        backdate(&store.session_path(&stale).expect("stale path"), 40);
        backdate(&store.session_path(&active).expect("active path"), 40);
        let retention = Duration::from_secs(RETENTION_SECS);
        let dry = store.sweep_expired_sessions(retention, SystemTime::now(), Some(&active), false);
        assert_eq!(dry.deleted, vec![stale.clone()]);
        assert!(dry.bytes > 0);
        let wet = store.sweep_expired_sessions(retention, SystemTime::now(), Some(&active), true);
        assert_eq!(wet.deleted, vec![stale.clone()]);
        assert!(
            store.resume(&active).is_ok(),
            "the active session survives even stale"
        );
        assert!(store.resume(&stale).is_err(), "the stale session is gone");
    }

    #[test]
    fn test_session_sweep_spares_fork_ancestors() {
        // Contract 193 cleanup: a stale fork ancestor of a surviving child
        // is protected — resume and checkpoint_facts splice the parent
        // file's events, so deleting the ancestor would break the child.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store.append(&parent, &event(1, "p1")).expect("appends");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(1))
            .expect("forks");
        backdate(&store.session_path(&parent).expect("parent path"), 40);
        let retention = Duration::from_secs(RETENTION_SECS);
        let report = store.sweep_expired_sessions(retention, SystemTime::now(), Some(&child), true);
        assert!(
            report.deleted.is_empty(),
            "the fork ancestor is protected: {report:?}"
        );
        let loaded = store.resume(&child).expect("the child still resumes");
        assert_eq!(loaded.events.len(), 1);
        let _unused = store
            .checkpoint_facts(&child)
            .expect("child facts remain readable");
    }

    #[cfg(unix)]
    #[test]
    fn test_session_sweep_counts_per_file_failures() {
        // Contract 193 cleanup: a deletion failure counts into `skipped`
        // and never aborts the sweep (the fail-open symmetry with restore).
        // The injection is a non-empty directory squatting on a stale
        // session's name — remove_file fails (EISDIR) for every user,
        // including root, while the sibling stale file deletes normally.
        // Unix-shaped: backdating a directory's mtime rides O_RDONLY
        // open semantics this platform family guarantees.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let a = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates a");
        let b = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates b");
        backdate(&store.session_path(&a).expect("path a"), 40);
        backdate(&store.session_path(&b).expect("path b"), 40);
        let squat = store.sessions_dir().join(session_file_name(&a));
        std::fs::remove_file(&squat).expect("removes the real file");
        std::fs::create_dir(&squat).expect("squatting directory");
        std::fs::write(squat.join("inner"), b"x").expect("keeps the directory non-empty");
        let (backdated_squat, retention) = (
            Duration::from_secs(STALE_AGE_SECS),
            Duration::from_secs(RETENTION_SECS),
        );
        let dir_file = std::fs::File::open(&squat).expect("opens the directory");
        dir_file
            .set_times(std::fs::FileTimes::new().set_modified(SystemTime::now() - backdated_squat))
            .expect("backdates the squat directory");
        let report = store.sweep_expired_sessions(retention, SystemTime::now(), None, true);
        assert_eq!(report.deleted, vec![b.clone()], "the sibling still deletes");
        assert_eq!(
            report.skipped, 1,
            "the squat counts as one failure: {report:?}"
        );
        assert!(squat.exists(), "the squat itself stays");
    }

    #[test]
    fn test_checkpoint_referenced_hashes_unions_sessions() {
        // Contract 193 cleanup: the blob-sweep mark set unions every
        // session's checkpoint hashes, inherited fork checkpoints included.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store
            .append(&parent, &checkpoint_line(1, "src/a.rs"))
            .expect("checkpoint");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(1))
            .expect("forks");
        let child_facts = store.checkpoint_facts(&child).expect("child facts");
        assert!(
            child_facts.iter().any(|fact| !fact.files.is_empty()),
            "the child inherits the checkpoint through the fork chain"
        );
        let hashes = store.checkpoint_referenced_hashes(&std::collections::HashSet::new(), None);
        assert!(
            hashes.contains("aa"),
            "the inherited checkpoint hash is in the mark: {hashes:?}"
        );
    }

    #[test]
    fn test_checkpoint_referenced_hashes_reads_own_lines_past_broken_chain() {
        // Contract 193 cleanup (2026-10-03 review F-2): the mark reads each
        // session's OWN checkpoint lines and never demands an ancestor
        // chain — a descendant whose parent file is gone still marks its
        // own references, so its blobs are not orphaned by the break.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store
            .append(&parent, &checkpoint_line(1, "src/a.rs"))
            .expect("checkpoint");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(1))
            .expect("forks");
        store
            .append(
                &child,
                &checkpoint_line_with_hash(1, "src/b.rs", &"bb".repeat(32)),
            )
            .expect("child checkpoint");
        std::fs::remove_file(store.session_path(&parent).expect("parent path"))
            .expect("breaks the chain by hand");
        assert!(store.resume(&child).is_err(), "the chain is broken");
        let hashes = store.checkpoint_referenced_hashes(&std::collections::HashSet::new(), None);
        assert!(
            hashes.contains(&"bb".repeat(32)),
            "the surviving descendant's own reference is marked: {hashes:?}"
        );
    }

    #[test]
    fn test_checkpoint_referenced_hashes_skips_excluded_sessions() {
        // Contract 193 cleanup (2026-10-03 review F-3): the gc pass excludes
        // the session sweep's (would-be) deleted ids, so the dry-run mark is
        // the mark the wet run acts on.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let first = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates first");
        store
            .append(&first, &checkpoint_line(1, "src/a.rs"))
            .expect("checkpoint");
        let second = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates second");
        store
            .append(
                &second,
                &checkpoint_line_with_hash(1, "src/b.rs", &"bb".repeat(32)),
            )
            .expect("checkpoint");
        let skip: std::collections::HashSet<String> = [first.clone()].into();
        let hashes = store.checkpoint_referenced_hashes(&skip, None);
        assert!(
            !hashes.contains("aa") && hashes.contains(&"bb".repeat(32)),
            "the excluded session's hashes stay out of the mark: {hashes:?}"
        );
    }

    #[test]
    fn test_session_sweep_spares_stale_active_ancestors() {
        // Contract 193 cleanup (2026-10-03 review F-1): the ACTIVE session
        // joins the fork-ancestor walk even when it is itself stale — a
        // resumed 40-day-old fork child must not have its parent deleted by
        // the very startup that resumes it.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store.append(&parent, &prompt_line(1, "parent")).expect("1");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(1))
            .expect("forks");
        store.append(&child, &prompt_line(1, "child")).expect("2");
        backdate(&store.session_path(&parent).expect("parent path"), 45);
        backdate(&store.session_path(&child).expect("child path"), 40);
        let retention = Duration::from_secs(RETENTION_SECS);
        let report = store.sweep_expired_sessions(retention, SystemTime::now(), Some(&child), true);
        assert!(
            report.deleted.is_empty(),
            "the resumed stale chain survives: {report:?}"
        );
        let loaded = store.resume(&child).expect("the resumed chain still loads");
        assert_eq!(loaded.events.len(), 2, "parent prefix + child event");
    }

    #[test]
    fn test_resume_touch_keeps_resumed_chain_out_of_sweep() {
        // Contract 193 cleanup (2026-10-03 review F-4): resume freshens the
        // mtime of every file it loads, so a session another process is
        // driving leaves the stale set everywhere — a concurrent sweep or a
        // manual gc cannot delete it out from under the holder.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store.append(&parent, &prompt_line(1, "parent")).expect("1");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(1))
            .expect("forks");
        backdate(&store.session_path(&parent).expect("parent path"), 45);
        backdate(&store.session_path(&child).expect("child path"), 40);
        let _loaded = store.resume(&child).expect("resumes");
        let retention = Duration::from_secs(RETENTION_SECS);
        // No active exemption at all: the freshened mtimes are the only
        // protection, exactly the shape a second process sees.
        let report = store.sweep_expired_sessions(retention, SystemTime::now(), None, true);
        assert!(
            report.deleted.is_empty(),
            "the touched chain is not stale: {report:?}"
        );
    }

    #[test]
    fn test_session_sweep_removes_sidecar_and_subagent_tree() {
        // Contract 193 cleanup (2026-10-03 review F-5): a swept session's
        // facts sidecar and subagent run-log tree go WITH it — the `.jsonl`
        // enumeration never matched either shape, and the cleanup face must
        // not leak the debris it exists to reap. Dry-run counts their bytes
        // while keeping them on disk.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &prompt_line(1, "hi")).expect("appends");
        let sidecar = store.sessions_dir().join(format!("{id}.facts.json"));
        std::fs::write(&sidecar, "{\"event_count\":1}").expect("sidecar stub");
        let tree = store.sessions_dir().join(&id).join("subagents");
        std::fs::create_dir_all(&tree).expect("subagent tree");
        std::fs::write(tree.join("child.jsonl"), "{\"x\":1}").expect("run log");
        backdate(&store.session_path(&id).expect("path"), 40);
        let retention = Duration::from_secs(RETENTION_SECS);
        let dry = store.sweep_expired_sessions(retention, SystemTime::now(), None, false);
        assert_eq!(dry.deleted, vec![id.clone()]);
        assert!(
            dry.bytes > 20,
            "artifact bytes ride the dry report: {dry:?}"
        );
        assert!(sidecar.exists() && tree.exists(), "dry run deletes nothing");
        let wet = store.sweep_expired_sessions(retention, SystemTime::now(), None, true);
        assert_eq!(wet.deleted, vec![id.clone()]);
        assert!(wet.bytes >= dry.bytes, "wet reclaims what dry reported");
        assert!(!sidecar.exists(), "the facts sidecar goes with the session");
        assert!(!tree.exists(), "the subagent tree goes with the session");
        assert_eq!(wet.skipped, 0, "no failures: {wet:?}");
    }

    #[test]
    fn test_discard_session_removes_the_stream_and_its_artifacts() {
        // A manual compaction round forks its child BEFORE the summary request,
        // so a cancelled round leaves a header-only fork behind — invisible to
        // the list face and unreachable by resume. `discard_session` is the
        // round's cleanup: the same artifact set the sweep reaps (a second
        // cleanup face is how the sweep's own sidecar leak came back).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store.append(&parent, &prompt_line(1, "parent")).expect("1");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(0))
            .expect("forks");
        let child_path = store.session_path(&child).expect("child path");
        let sidecar = store.sessions_dir().join(format!("{child}.facts.json"));
        std::fs::write(&sidecar, "{\"event_count\":0}").expect("sidecar stub");
        let tree = store.sessions_dir().join(&child).join("subagents");
        std::fs::create_dir_all(&tree).expect("subagent tree");
        assert!(child_path.exists() && sidecar.exists() && tree.exists());

        store.discard_session(&child).expect("discards");
        assert!(!child_path.exists(), "the stream goes");
        assert!(!sidecar.exists(), "the facts sidecar goes with it");
        assert!(!tree.exists(), "the subagent tree goes with it");
        assert!(
            store.session_path(&parent).expect("parent path").exists(),
            "the parent is untouched"
        );
        // Idempotent: discarding an already-gone session is a success (the
        // postcondition is "no such session", not "this call deleted it").
        store
            .discard_session(&child)
            .expect("second discard is a no-op");
    }

    #[test]
    fn test_discard_session_rejects_an_invalid_id() {
        // The id is validated BEFORE any path is built: a pathological name
        // must never widen into a directory operation.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let error = store
            .discard_session("../escape")
            .expect_err("a traversal-shaped id is refused");
        assert!(
            matches!(error, SessionError::SessionIdInvalid { .. }),
            "the error names the invalid id: {error}"
        );
    }

    #[test]
    fn test_session_sweep_removes_todo_sidecar() {
        // Contract 174's `<id>.todo.json` is the third artifact shape: the
        // reaper handled the facts sidecar and the subagent tree, so an
        // expired session's todo store leaked forever (user-observed
        // residue, 2026-10-09). Both faces must account it: the dry run
        // counts its bytes, the wet run removes it.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &prompt_line(1, "hi")).expect("appends");
        let todo = store.sessions_dir().join(format!("{id}.todo.json"));
        std::fs::write(&todo, "{\"tasks\":[],\"completed_since\":null}").expect("todo stub");
        backdate(&store.session_path(&id).expect("path"), 40);
        let retention = Duration::from_secs(RETENTION_SECS);
        let dry = store.sweep_expired_sessions(retention, SystemTime::now(), None, false);
        assert_eq!(dry.deleted, vec![id.clone()]);
        let dry_bytes = dry.bytes;
        assert!(todo.exists(), "dry run deletes nothing");
        let wet = store.sweep_expired_sessions(retention, SystemTime::now(), None, true);
        assert_eq!(wet.deleted, vec![id.clone()]);
        assert!(
            wet.bytes >= dry_bytes,
            "the todo sidecar's bytes ride both reports (dry={dry_bytes}, wet={}): {wet:?}",
            wet.bytes
        );
        assert!(
            wet.bytes > 500,
            "the todo stub's bytes are inside the reclaim total: {wet:?}"
        );
        assert!(!todo.exists(), "the todo sidecar goes with the session");
        assert_eq!(wet.skipped, 0, "no failures: {wet:?}");
    }

    fn checkpoint_line(seq: u64, path: &str) -> Event {
        checkpoint_line_with_hash(seq, path, "aa")
    }

    fn checkpoint_line_with_hash(seq: u64, path: &str, hash: &str) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::FileCheckpoint {
                source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                files: vec![shadow_protocol::FileCheckpointEntry {
                    path: path.to_owned(),
                    hash: Some(hash.to_owned()),
                    mode: Some(0o644),
                }],
            },
            origin: None,
        }
    }

    fn prompt_line(seq: u64, text: &str) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::UserPrompt {
                text: text.to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        }
    }

    #[test]
    fn test_checkpoint_facts_walks_fork_parent_chain() {
        // Contract 193 review fix: the projection walks the same parent
        // chain resume walks — a fork child lists the checkpoints it
        // inherited from the parent prefix, in append order, each with the
        // nearest prompt that follows it in the SPLICED stream.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        store
            .append(&parent, &checkpoint_line(1, "a.rs"))
            .expect("checkpoint appends");
        store
            .append(&parent, &prompt_line(2, "parent work"))
            .expect("prompt appends");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(2))
            .expect("forks");
        store
            .append(&child, &checkpoint_line(3, "b.rs"))
            .expect("checkpoint appends");
        store
            .append(&child, &prompt_line(4, "child work"))
            .expect("prompt appends");

        let facts = store.checkpoint_facts(&child).expect("facts");
        assert_eq!(facts.len(), 2, "the inherited + the own checkpoint");
        assert_eq!(facts[0].seq, 1, "append order: parent checkpoint first");
        assert_eq!(facts[0].files[0].path, "a.rs");
        assert_eq!(
            facts[0].following_prompt.as_deref(),
            Some("parent work"),
            "the nearest later prompt in the spliced stream"
        );
        assert_eq!(facts[1].seq, 3);
        assert_eq!(facts[1].files[0].path, "b.rs");
        assert_eq!(facts[1].following_prompt.as_deref(), Some("child work"));

        // The parent's own projection is unchanged by the child's existence.
        let parent_facts = store.checkpoint_facts(&parent).expect("facts");
        assert_eq!(parent_facts.len(), 1);
        assert_eq!(parent_facts[0].seq, 1);
    }

    #[test]
    fn test_fork_at_zero_empty_prefix_and_seq_from_one() {
        // Contract 178 / 027 revision: fork_at=0 is the `/clear` (and now
        // `/compact`) continuation shape — the child inherits ZERO parent
        // events, its own appends start at seq 1, and the parent remains a
        // fully resumable independent session.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        for i in 0..4 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(0))
            .expect("forks at zero");
        // The header records the fork point.
        assert_eq!(
            store
                .load(&child)
                .expect("loads child")
                .header
                .parent_id
                .as_deref(),
            Some(parent.as_str()),
            "lineage preserved"
        );
        // The child's own appends start at seq 1.
        store
            .append(&child, &event(1, "first after clear"))
            .expect("appends");
        let loaded = store.resume(&child).expect("resumes child");
        assert_eq!(loaded.events.len(), 1, "resume inherits zero parent events");
        assert_eq!(loaded.events[0].seq, 1, "child seq starts at 1");
        // The parent is untouched and independently resumable.
        let parent_loaded = store.resume(&parent).expect("resumes parent");
        assert_eq!(parent_loaded.events.len(), 4, "parent history intact");
        assert_eq!(parent_loaded.events[3].seq, 4);
    }

    #[test]
    fn test_export_redacts_compaction_summary() {
        // The persisted summary body is conversation-derived content: the
        // export projection scrubs credential-shaped lines (contract 027
        // revision / 049 — same face as UserPrompt).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut summary_event = event(1, "ignored");
        summary_event.kind = EventKind::Compaction {
            reason: "manual".to_owned(),
            strategy: "full".to_owned(),
            tokens_before: 100,
            tokens_after: 20,
            summary: Some("decided the key is api_key = sk-live-secret-value".to_owned()),
            mode: None,
            pivot_seq: None,
            cleared: None,
        };
        store.append(&id, &summary_event).expect("appends");
        let exported = store
            .export(&id, crate::ExportFormat::Jsonl)
            .expect("exports");
        assert!(
            !exported.contains("sk-live-secret-value"),
            "raw secret must not survive export"
        );
        assert!(
            exported.contains("compaction"),
            "the event itself still exports"
        );
    }

    #[test]
    fn test_version_auto_migration() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "x")).expect("appends");
        // A v1 file is the current format; loading migrates (identity) and
        // preserves event count.
        let loaded = store.resume(&id).expect("loads");
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.events.len(), 1);
    }

    #[test]
    fn test_v0_file_loads_through_migration() {
        // A REAL v0 file (no `model` field, version 0) must load through the
        // contract migration: model defaults, version bumps, events survive.
        // Guards against the migration being wired only on paper (the load
        // path must reject nothing the contract promises to migrate).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-000000000001";
        let path = store.session_path(id).expect("session path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let v0_header = format!(
            "{{\"format\":\"shadow-session\",\"version\":0,\"session_id\":\"{id}\",\
             \"created_at\":\"2026-08-15T00:00:00Z\",\"parent_id\":null}}"
        );
        let event_line = r#"{"seq":1,"ts":"2026-08-15T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hi"}}"#;
        std::fs::write(&path, format!("{v0_header}\n{event_line}\n")).expect("writes v0 file");

        let loaded = store.load(id).expect("v0 file loads through migration");
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.header.model, "", "v0 model defaults to empty");
        assert!(!loaded.migrated.is_empty(), "migration steps recorded");
        assert_eq!(loaded.events.len(), 1, "events preserved verbatim");
    }

    #[test]
    fn test_read_path_routes_lines_through_contract_migration() {
        // Contract 034 wiring discipline: the read path routes header AND
        // event lines through the contract's single transform — an
        // `EventRewrite` migration step must reach every load by
        // construction, so the store's load output must match
        // `migrate_session`'s output on the same bytes (applied versions
        // and verbatim events alike), not a header-only bypass.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-000000000002";
        let path = store.session_path(id).expect("session path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let v0_header = format!(
            "{{\"format\":\"shadow-session\",\"version\":0,\"session_id\":\"{id}\",\
             \"created_at\":\"2026-08-15T00:00:00Z\",\"parent_id\":null}}"
        );
        let event_line = r#"{"seq":1,"ts":"2026-08-15T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hi"}}"#;
        std::fs::write(&path, format!("{v0_header}\n{event_line}\n")).expect("writes v0 file");

        let loaded = store.load(id).expect("v0 file loads");
        let direct = shadow_contract::migrate_session(&[v0_header.as_str(), event_line])
            .expect("the single transform migrates the same bytes");
        assert_eq!(
            loaded.migrated, direct.applied,
            "the read path applies the same steps as the single transform"
        );
        assert_eq!(
            loaded.events.len(),
            direct.lines.len() - 1,
            "one event line rides the transform"
        );
        for (event, line) in loaded.events.iter().zip(direct.lines.iter().skip(1)) {
            let round: shadow_protocol::Event = serde_json::from_str(line).expect("line parses");
            assert_eq!(
                *event, round,
                "event lines ride the single transform verbatim"
            );
        }
        // Contract 234 shipped the FIRST `EventRewrite` step (v33): the
        // retired `skill_tool_denied` rows become `debug_trace`. The
        // tripwire below used to assert the table carried none; it now pins
        // the re-verification that shipping one demands — ALL THREE line
        // consumers were re-checked when v33 landed:
        //   1. this load path (folds through `migrate_session`),
        //   2. `test_list_face_routes_lines_through_contract_migration`,
        //   3. the checkpoint-hash scan (`collect_own_checkpoint_hashes`),
        //      whose oversize branch hashes RAW lines above the migration
        //      bound. v33 is safe there BY CONSTRUCTION: it only rewrites
        //      rows carrying the `skill_tool_denied` kind, and no
        //      `file_checkpoint` row (the only hash-bearing kind) carries
        //      it. A future transform that touches hash-bearing bytes must
        //      reconcile that branch or the gc sweep diverges by file size.
        let event_steps: Vec<u32> = shadow_contract::migration::session_migrations()
            .iter()
            .filter(|step| step.kind == shadow_contract::StepKind::EventRewrite)
            .map(|step| step.change.version)
            .collect();
        assert_eq!(
            event_steps,
            vec![33],
            "exactly the v33 destructive step rewrites event lines; a new one demands re-verifying the load, list AND checkpoint-hash consumers"
        );
    }

    #[test]
    fn test_list_face_routes_lines_through_contract_migration() {
        // Contract 034 wiring discipline, list face: `read_list_facts`
        // derives its facts from the SAME migrated lines `migrate_session`
        // produces for the same bytes — not from raw on-disk lines — so an
        // `EventRewrite` migration step reaches the picker by construction
        // too and the list face can never disagree with the load face
        // about an old file's events.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-000000000003";
        let path = store.session_path(id).expect("session path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let v0_header = format!(
            "{{\"format\":\"shadow-session\",\"version\":0,\"session_id\":\"{id}\",\
             \"created_at\":\"2026-08-15T00:00:00Z\",\"parent_id\":null}}"
        );
        let event_line = r#"{"seq":1,"ts":"2026-08-15T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hi"}}"#;
        std::fs::write(&path, format!("{v0_header}\n{event_line}\n")).expect("writes v0 file");

        let scanned = super::read_list_facts(id, &path).expect("the list face scans the v0 file");
        let direct = shadow_contract::migrate_session(&[v0_header.as_str(), event_line])
            .expect("the single transform migrates the same bytes");
        let migrated_events: Vec<Event> = direct
            .lines
            .iter()
            .skip(1)
            .map(|line| serde_json::from_str::<Event>(line).expect("line parses"))
            .collect();
        let expected = super::facts_from_events(
            super::SessionFacts {
                event_count: 0,
                title: None,
                first_prompt: None,
                closed: false,
                raw_version: 0,
            },
            &migrated_events,
        );
        assert_eq!(scanned, expected, "list facts come from the migrated lines");
        assert_eq!(
            scanned.event_count, 1,
            "the one event line rides the transform into the list face"
        );
        assert_eq!(
            scanned.first_prompt.as_deref(),
            Some("hi"),
            "the first prompt survives the single transform"
        );
    }

    #[test]
    fn test_list_face_refuses_future_version_file() {
        // A file newer than the supported schema is a `VersionTooNew` on the
        // list face too (review RO-9) — the SAME vocabulary the load face
        // reports, so the row degrades as "needs an upgrade" instead of the
        // misleading `Corrupt`. Facts are still never derived outside the
        // migration discipline (the gate fires before any event line read).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-000000000004";
        let path = store.session_path(id).expect("session path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let future_header = format!(
            "{{\"format\":\"shadow-session\",\"version\":{},\"session_id\":\"{id}\",\
             \"created_at\":\"2026-08-15T00:00:00Z\",\"parent_id\":null}}",
            u64::from(shadow_protocol::CURRENT_SESSION_VERSION) + 1
        );
        std::fs::write(&path, format!("{future_header}\n{{\"seq\":1}}\n"))
            .expect("writes future file");
        let err =
            super::read_list_facts(id, &path).expect_err("a future-version file is not scannable");
        assert!(
            matches!(err, super::SessionError::VersionTooNew { .. }),
            "the list face speaks the load face's version vocabulary: {err:?}"
        );
    }

    #[test]
    fn test_list_face_u32_overflow_version_still_lists_too_new() {
        // Review F-5: a header version past `SessionVersion`'s u32 width
        // fails the TYPED header parse, which used to drop the row silently
        // (`from_value(..).ok()?`) before the too-new gate ever ran — while
        // the load face reported `VersionTooNew` for the same file. The
        // raw-header gate runs BEFORE the typed parse, so the row surfaces
        // as a `too-new` degraded row with a leniently extracted birth.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-00000000000a";
        let path = store.session_path(id).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let header = format!(
            r#"{{"format":"shadow-session","version":6000000000,"session_id":"{id}","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m1"}}"#
        );
        std::fs::write(&path, format!("{header}\n")).expect("writes overflow-version header");
        assert!(
            serde_json::from_str::<shadow_protocol::SessionHeader>(&header).is_err(),
            "the fixture defeats the typed header parse (u32 overflow)"
        );
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "the row surfaces, it does not vanish");
        assert_eq!(summaries[0].degraded, Some(SessionDegraded::TooNew));
        assert_eq!(summaries[0].session_id, id);
        assert_eq!(summaries[0].model, "m1", "lenient extraction fills the row");
    }

    #[test]
    fn test_list_face_too_new_degraded_row_reason() {
        // A file newer than this binary degrades as `too-new`, not `corrupt`
        // (review RO-9): "needs an upgrade" is a different operator fact from
        // "damaged", and the load face already reports `VersionTooNew` for
        // the very same file.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-000000000009";
        let path = store.session_path(id).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let header = format!(
            r#"{{"format":"shadow-session","version":{},"session_id":"{id}","created_at":"2026-01-01T00:00:00Z","parent_id":null}}"#,
            u64::from(shadow_protocol::CURRENT_SESSION_VERSION) + 1
        );
        std::fs::write(&path, format!("{header}\n")).expect("writes future header");
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "the too-new session still lists");
        assert_eq!(summaries[0].degraded, Some(SessionDegraded::TooNew));
        assert_eq!(
            summaries[0].degraded.map(SessionDegraded::reason),
            Some("too-new"),
            "the row's reason word is the new vocabulary"
        );
    }

    #[test]
    fn test_corrupt_file_rejected() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "00000000-0000-0000-0000-000000000000";
        let path = store.session_path(id).expect("session path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let header = SessionHeader::new(
            id.to_owned(),
            "deepseek-v4-flash".to_owned(),
            shadow_protocol::StartupProfile::Full,
        );
        let header_line = serde_json::to_string(&header).expect("header serializes");
        std::fs::write(&path, format!("{header_line}\n{{not valid json}}\n"))
            .expect("writes corrupt file");
        let err = store.resume(id).expect_err("corrupt file rejected");
        assert!(matches!(err, super::SessionError::Corrupt { .. }));
        // The corrupt file is not written back to.
        let content = std::fs::read_to_string(&path).expect("file untouched");
        assert!(content.contains("{not valid json}"));
    }

    #[test]
    fn test_no_db_dependency() {
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .expect("manifest readable");
        for banned in ["sqlite", "rusqlite", "sled"] {
            assert!(
                !manifest.contains(banned),
                "shadow-rollout must not depend on {banned}"
            );
        }
    }

    #[test]
    fn test_session_events_exportable() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::UserPrompt {
                        text: "hi".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                },
            )
            .expect("appends user prompt");
        store
            .append(
                &id,
                &Event {
                    seq: 2,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({ "command": "echo hi", "api_key": "sk-abc" }),
                    },
                    origin: None,
                },
            )
            .expect("appends tool call");
        let jsonl = store
            .export(&id, ExportFormat::Jsonl)
            .expect("exports jsonl");
        assert!(jsonl.contains("user_prompt"));
        assert!(jsonl.contains("tool_call"));
        // Sensitive key redacted.
        assert!(!jsonl.contains("sk-abc"));
        assert!(jsonl.contains("<redacted>"));
        // Stream text is not part of the audit projection.
        let csv = store.export(&id, ExportFormat::Csv).expect("exports csv");
        assert!(csv.starts_with("seq,type,turn_id\n"));
        assert!(csv.contains("tool_call"));
    }

    #[test]
    fn test_export_projection_serializer_shape_and_read_scopes() {
        // The store face serializes a `resume` (chain-scoped) read while the
        // CLI export face feeds a `load` (single-file-scoped) read into the
        // SAME serializer (HLD §2.4). On a FORKED session the two scopes
        // legitimately differ — resume carries the inherited prefix, load
        // does not — so the pin is the serializer's byte shape on each scope
        // (review: asserting byte equality between the two faces is
        // tautological, they are the same function), plus the non-audit
        // exclusion and the wash riding the jsonl arm only.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &parent,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::UserPrompt {
                        text: "parent prompt".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                },
            )
            .expect("appends parent prompt");
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(1))
            .expect("forks");
        store
            .append(&child, &event(2, "streamed chunk"))
            .expect("appends streamed chunk");
        store
            .append(
                &child,
                &Event {
                    seq: 3,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::UserPrompt {
                        text: "api_key = sk-branch-secret".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                },
            )
            .expect("appends child prompt");

        let child_loaded = store.load(&child).expect("loads child");
        let load_scoped_csv = export_projection(&child_loaded.events, ExportFormat::Csv);
        assert_eq!(
            load_scoped_csv, "seq,type,turn_id\n3,user_prompt,t\n",
            "the load scope sees only the child file's audited events: {load_scoped_csv}"
        );
        let resume_scoped_csv = store.export(&child, ExportFormat::Csv).expect("exports");
        assert_eq!(
            resume_scoped_csv, "seq,type,turn_id\n1,user_prompt,t\n3,user_prompt,t\n",
            "the resume scope also carries the inherited parent prefix: {resume_scoped_csv}"
        );
        assert!(
            !load_scoped_csv.contains("streamed chunk"),
            "the non-audit TextDelta never rides the summary"
        );

        let load_scoped_jsonl = export_projection(&child_loaded.events, ExportFormat::Jsonl);
        assert!(
            !load_scoped_jsonl.contains("sk-branch-secret")
                && load_scoped_jsonl.contains("<redacted>"),
            "the wash rides the jsonl arm: {load_scoped_jsonl}"
        );
        let resume_scoped_jsonl = store.export(&child, ExportFormat::Jsonl).expect("exports");
        assert!(
            resume_scoped_jsonl.contains("parent prompt")
                && resume_scoped_jsonl.contains("<redacted>"),
            "the resume scope washes the inherited prefix too: {resume_scoped_jsonl}"
        );
    }

    #[test]
    fn test_count_events_ignores_header() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "a")).expect("appends");
        assert_eq!(
            count_events(&store.session_path(&id).expect("path")).expect("counts"),
            1
        );
    }

    #[test]
    fn test_redact_value_nested() {
        let v = serde_json::json!({
            "args": { "password": "hunter2", "keep": "ok" },
            "list": [{ "token": "abc" }]
        });
        let redacted = redact_value(&v);
        assert_eq!(redacted["args"]["password"], "<redacted>");
        assert_eq!(redacted["args"]["keep"], "ok");
        assert_eq!(redacted["list"][0]["token"], "<redacted>");
    }
    #[test]
    fn test_fork_child_seq_continues() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        for i in 0..3 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(3))
            .expect("forks");
        for i in 0..2 {
            store
                .append(&child, &event(i as u64 + 1, &format!("c{}", i + 1)))
                .expect("child appends");
        }
        let loaded = store.resume(&child).expect("resumes child");
        // Parent prefix seq 1..3 then child seq 4..5: no collisions.
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    }
    #[test]
    fn test_grandchild_fork_seq_no_collision() {
        // A fork of a fork must not over-include parent events beyond the
        // grandchild's own fork point, nor collide seqs with them.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        for i in 0..3 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(3))
            .expect("forks");
        for i in 0..2 {
            store
                .append(&child, &event(i as u64 + 1, &format!("c{}", i + 1)))
                .expect("child appends");
        }
        let grandchild = store
            .fork(&child, "deepseek-v4-flash", Some(2))
            .expect("forks");
        store
            .append(&grandchild, &event(1, "g1"))
            .expect("grandchild appends");
        let loaded = store.resume(&grandchild).expect("resumes grandchild");
        // Inherited parent prefix [1,2] only (fork point 2), then grandchild's
        // own seq 3: parent event 3 is NOT re-included and seqs stay unique.
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }
    #[test]
    fn test_export_redacts_error_message_credentials() {
        // Provider auth failures can echo a rejected key inside the error
        // message; the export projection must scrub it exactly like the
        // audit pipeline would (single redaction source, contract 031).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let error = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::Error {
                kind: "provider".to_owned(),
                message: "auth failed: api_key=sk-live-abcdef token=tok-123".to_owned(),
            },
            origin: None,
        };
        store.append(&id, &error).expect("appends");
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            !exported.contains("sk-live-abcdef"),
            "credential must not survive export: {exported}"
        );
        assert!(
            !exported.contains("tok-123"),
            "token must not survive export: {exported}"
        );
    }

    #[test]
    fn test_append_batch_reports_one_store_row() {
        // REQ-SHADOW-DEBUG (store channel): one row per non-empty batch, on
        // the store channel, carrying the row count — and nothing at all on
        // an empty batch (a no-op must not look like work).
        let (root, _guard) = temp_root();
        let sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
            shadow_debug::DebugLevel::Trace,
        ));
        let store = SessionStore::new(&root)
            .with_debug_sink(std::sync::Arc::clone(&sink) as shadow_debug::SinkHandle);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[])
            .expect("empty batch is a no-op");
        assert!(sink.rows().is_empty(), "an empty batch reports nothing");
        store
            .append_batch(&id, &[event(1, "a"), event(2, "b")])
            .expect("batch appends");
        let rows = sink.rows();
        assert_eq!(rows.len(), 1, "one row per batch: {rows:?}");
        assert_eq!(rows[0].channel(), shadow_debug::DebugChannel::Store);
        assert!(rows[0].message().contains("rows=2"), "{rows:?}");
        assert!(rows[0].message().contains("ok=true"), "{rows:?}");
    }

    #[test]
    fn test_append_batch_sequential_seq() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // Adjacent same-index text deltas merge at the persistence
        // boundary (contract 155), so the seq probe uses kinds the
        // projection passes through: a prompt, a delta, and a usage row.
        let usage = Event {
            seq: 3,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TurnUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 1,
                completion_tokens: 1,
                is_first: false,
                is_post_compact: false,
                prefix: shadow_protocol::TurnPrefixFingerprint::default(),
            },
            origin: None,
        };
        let prompt = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::UserPrompt {
                text: "go".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        };
        let batch: Vec<Event> = vec![prompt, event(2, "b"), usage];
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        // A second batch continues numbering.
        store
            .append_batch(&id, &[event(1, "c")])
            .expect("second batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 4);
        assert_eq!(loaded.events[3].seq, 4);
        // An empty batch is a no-op.
        store.append_batch(&id, &[]).expect("empty batch no-op");
        assert_eq!(store.resume(&id).expect("resumes").events.len(), 4);
    }

    #[test]
    fn test_debug_trace_not_persisted() {
        // Contract 191: debug_trace rows are live-only — the append-batch
        // filter (the one enforcement point) drops them regardless of
        // origin, so the session JSONL never carries the kind; sibling
        // rows in the same batch are unaffected and seq numbering stays
        // dense.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let trace = |seq: u64| Event {
            seq,
            ts: Utc::now(),
            turn_id: "debug".to_owned(),
            kind: EventKind::DebugTrace {
                category: "provider_request".to_owned(),
                message: "request model=m messages=1".to_owned(),
            },
            origin: None,
        };
        let prompt = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::UserPrompt {
                text: "go".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        };
        let batch: Vec<Event> = vec![prompt, trace(2), trace(3)];
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 1, "only the prompt lands");
        assert_eq!(loaded.events[0].kind.type_name(), "user_prompt");
        // The next real row continues after the SURVIVING seq, not after
        // the dropped traces.
        store
            .append_batch(&id, &[event(1, "c")])
            .expect("second batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 2);
        assert_eq!(loaded.events[1].seq, 2);
    }

    #[test]
    fn test_resume_self_parent_cycle_detected() {
        // A hand-edited header whose `parent_id` equals its own id must not
        // walk forever (contract 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "a1b2c3d4e5f6a1b2c3d4e5f6";
        let path = store.session_path(id).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let header = SessionHeader::fork_of(
            id.to_owned(),
            id.to_owned(),
            "m".to_owned(),
            shadow_protocol::StartupProfile::Full,
        );
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::to_string(&header).expect("header serializes")
            ),
        )
        .expect("writes self-referential header");
        let err = store.resume(id).expect_err("self-parent cycle detected");
        assert!(matches!(err, super::SessionError::ForkCycle { .. }));
    }

    #[test]
    fn test_resume_two_way_cycle_detected() {
        // An A↔B parent cycle must surface as a cycle error, not an infinite
        // loop (contract 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let a = "session_a_001";
        let b = "session_b_002";
        let a_path = store.session_path(a).expect("path a");
        let b_path = store.session_path(b).expect("path b");
        std::fs::create_dir_all(a_path.parent().expect("parent")).expect("dir creates");
        let a_header = SessionHeader::fork_of(
            b.to_owned(),
            a.to_owned(),
            "m".to_owned(),
            shadow_protocol::StartupProfile::Full,
        );
        let b_header = SessionHeader::fork_of(
            a.to_owned(),
            b.to_owned(),
            "m".to_owned(),
            shadow_protocol::StartupProfile::Full,
        );
        std::fs::write(
            &a_path,
            serde_json::to_string(&a_header).expect("serializes"),
        )
        .expect("writes a");
        std::fs::write(
            &b_path,
            serde_json::to_string(&b_header).expect("serializes"),
        )
        .expect("writes b");
        let err = store.resume(a).expect_err("a-b cycle detected");
        assert!(matches!(err, super::SessionError::ForkCycle { .. }));
    }

    #[test]
    fn test_session_path_rejects_traversal_id() {
        // A caller-supplied id must never escape the sessions directory
        // (contract 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        for bad in ["../../../victim", "/etc/passwd", "a/b", "..", "a\u{0}b"] {
            let err = store.session_path(bad).expect_err("traversal id rejected");
            assert!(
                matches!(err, super::SessionError::SessionIdInvalid { .. }),
                "{bad:?} rejected as invalid"
            );
        }
    }

    #[test]
    fn test_session_path_accepts_valid_id() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let path = store
            .session_path("a1b2-c3d4_e5")
            .expect("valid id accepted");
        assert_eq!(path, store.sessions_dir().join("a1b2-c3d4_e5.jsonl"));
    }

    #[test]
    fn test_appends_land_on_warm_count_cache() {
        // Consecutive appends land with strictly continuous seqs once the
        // count cache is warm (contract 046/052). This merges the formerly
        // duplicated pair (RO-8): the witnessed fact is seq correctness on
        // the cache-warm hot path — the "no full file re-read" performance
        // property is enforced by the cached_count stamp design, not by a
        // count assertion here.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch: Vec<Event> = (0..500)
            .map(|i| event(i as u64 + 1, &format!("e{i}")))
            .collect();
        store.append_batch(&id, &batch).expect("bulk appends");
        let before = store.resume(&id).expect("resumes").events.len();
        for i in 0..50 {
            store
                .append(&id, &event(1, &format!("s{i}")))
                .expect("appends");
        }
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(
            loaded.events.len(),
            before + 50,
            "all appends land with a correct seq"
        );
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        let expected: Vec<u64> = (1..=seqs.len() as u64).collect();
        assert_eq!(seqs, expected, "seqs are strictly continuous, no gaps");
    }

    /// Serializes the /proc rchar-budget probes: rchar is a PROCESS-wide
    /// counter, so parallel instances of this test family would count each
    /// other's IO and false-fail the tail-window budget. Any test whose own IO
    /// could move the counter by megabytes (the bulk window fixtures) takes
    /// the same lock — the probes measure a global, not their own reads.
    static RCHAR_PROBE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // The wrapper below delegates to a test that reads /proc, so it carries the
    // same gate as its target. Without it the wrapper exists on Windows while
    // the function it calls does not, which fails the Windows build.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_warm_cache_appends_do_not_reread_file_57() {
        // The rchar probe lock is taken inside the original test body —
        // re-locking here would self-deadlock (std Mutex is not reentrant).
        test_warm_cache_appends_do_not_reread_file();
    }

    #[test]
    fn test_appends_land_on_warm_count_cache_57() {
        test_appends_land_on_warm_count_cache();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_warm_cache_appends_do_not_reread_file() {
        let _guard = shadow_protocol::lock::lock(&RCHAR_PROBE_LOCK);
        // Review F-4: the O(1) hot path (contract 046/057) finally has a
        // real witness. /proc/self/io's rchar counts EVERY read() byte —
        // page-cache hits included, so a per-append full recount cannot
        // hide behind the cache — while the warm count-cache path only
        // pays the 256KB torn-tail window per append. 50 full re-reads of
        // the ~2MB fixture would read ~100MB; the budget is the window
        // shape (50 x 256KB) with slack.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch: Vec<Event> = (0..4000u64)
            .map(|i| event(i + 1, &"x".repeat(500)))
            .collect();
        store.append_batch(&id, &batch).expect("bulk appends");
        store.resume(&id).expect("warms the count cache");
        let path = store.session_path(&id).expect("path");
        let file_len = std::fs::metadata(&path).expect("meta").len();
        assert!(
            file_len > TAIL_WINDOW,
            "the fixture must exceed the tail window: {file_len}"
        );
        let before = read_proc_rchar();
        for i in 0..50u64 {
            store
                .append(&id, &event(1, &format!("s{i}")))
                .expect("appends");
        }
        let after = read_proc_rchar();
        let budget = 60 * TAIL_WINDOW;
        assert!(
            after - before <= budget,
            "50 warm appends read {} bytes, over the {budget} tail-window budget (file {file_len} bytes) — a per-append recount would read ~{}",
            after - before,
            50 * file_len
        );
    }

    /// This process's cumulative read() byte count (rchar) from
    /// /proc/self/io — page-cache hits included, so a full-file recount
    /// cannot hide behind the cache (linux only; the witness needs it).
    #[cfg(target_os = "linux")]
    fn read_proc_rchar() -> u64 {
        let io = std::fs::read_to_string("/proc/self/io").expect("procfs reads");
        for line in io.lines() {
            if let Some(rest) = line.strip_prefix("rchar: ") {
                return rest.trim().parse().expect("rchar is a number");
            }
        }
        panic!("rchar line missing from /proc/self/io");
    }

    #[test]
    fn test_external_writer_appended_seq_no_collision() {
        // After an external process appends an event, the local append must
        // re-count (mtime/size check) and continue after it, never duplicating
        // a seq (contract 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "a")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let external = Event {
            seq: 99,
            ts: Utc::now(),
            turn_id: "ext".to_owned(),
            kind: EventKind::UserPrompt {
                text: "external".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        };
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        writeln!(
            file,
            "{}",
            serde_json::to_string(&external).expect("serializes")
        )
        .expect("writes external event");
        drop(file);
        store.append(&id, &event(1, "b")).expect("appends");
        let seqs: Vec<u64> = store
            .resume(&id)
            .expect("resumes")
            .events
            .iter()
            .map(|e| e.seq)
            .collect();
        let unique = seqs.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), seqs.len(), "no duplicate seq: {seqs:?}");
        assert!(
            seqs.contains(&3),
            "local event continues after the external one: {seqs:?}"
        );
    }

    #[test]
    fn test_torn_trailing_line_trimmed_on_read() {
        // A crash mid-append leaves a partial JSON tail WITHOUT a trailing
        // newline; reading trims it instead of corrupting the session (contract
        // 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "ok")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        write!(
            file,
            "{{\"seq\":2,\"ts\":\"2026-01-01T00:00:00Z\",\"turn_id\":\"t\",\"kind\":{{\"type\":\"text_delta\",\"index\":0,\"text\":\"trunc"
        )
        .expect("writes torn tail");
        drop(file);
        let loaded = store.resume(&id).expect("torn tail trimmed, not corrupt");
        assert_eq!(loaded.events.len(), 1, "the torn half-line is dropped");
        assert_eq!(loaded.events[0].seq, 1);
    }

    #[test]
    fn test_append_event_readable_after_write() {
        // The event is readable immediately after the append returns, and the
        // read-back matches what was written (contract 046). The sync itself
        // is a property of the write path (write_append_synced), not
        // observable from here: a page-cache read-back cannot witness an
        // fsync call, so this test names what it actually sees (RO-8).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "durable")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let content = std::fs::read_to_string(&path).expect("readable after write");
        assert!(content.contains("durable"));
    }

    #[test]
    fn test_future_version_error_not_corrupt() {
        // A file with a newer-than-supported version must surface a distinct
        // VersionTooNew error, not a generic Corrupt (contract 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "future_version_001";
        let path = store.session_path(id).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let header = format!(
            r#"{{"format":"shadow-session","version":999,"session_id":"{id}","created_at":"2026-01-01T00:00:00Z","parent_id":null}}"#
        );
        std::fs::write(&path, format!("{header}\n")).expect("writes future header");
        let err = store.resume(id).expect_err("future version rejected");
        assert!(matches!(err, super::SessionError::VersionTooNew { .. }));
    }

    #[test]
    fn test_blank_line_no_seq_drift() {
        // count_events and read_session both skip blank lines, so an inserted
        // blank line cannot drift the next append seq (contract 046).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "a")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        writeln!(file).expect("blank line");
        drop(file);
        store.append(&id, &event(1, "b")).expect("appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 2, "blank line is not an event");
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2], "no seq drift from the blank line");
    }

    #[cfg(unix)]
    #[test]
    fn test_sessions_dir_permissions_0700() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let dir = store.sessions_dir();
        let mode = std::fs::metadata(&dir)
            .expect("dir exists")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "sessions dir is private (0700)");
    }

    #[cfg(unix)]
    #[test]
    fn test_session_file_permissions_0600() {
        // The session file itself is private (0600), never the umask
        // default (0644 under 022): the JSONL carries full prompt text and
        // tool payloads, so the file must not rely on the parent dir's
        // 0700 alone (a pre-existing loose dir is the failure shape the
        // directory-tightening fixes).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "a")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let mode = std::fs::metadata(&path)
            .expect("file exists")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "session file is private (0600)");
    }

    #[cfg(unix)]
    #[test]
    fn test_preexisting_loose_sessions_dir_tightened_to_0700() {
        // A sessions dir that already exists with loose permissions (a git
        // clone, a backup restore, a hand-made dir) is tightened in place —
        // the create-mode only applies at creation time, so without this
        // every session file would be readable through the umask default.
        let (root, _guard) = temp_root();
        // `SessionStore::root` IS the `.shadow` dir: `sessions_dir()` joins
        // "sessions" directly onto it.
        let dir = root.join("sessions");
        std::fs::create_dir_all(&dir).expect("creates loose");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("loosens");
        let store = SessionStore::new(&root);
        store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mode = std::fs::metadata(&dir)
            .expect("dir exists")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "pre-existing dir tightened to 0700");
    }

    #[test]
    fn test_model_null_header_row_degrades_not_disappears() {
        // A `model: null` header reads as JSON but fails the typed parse.
        // The list face must DEGRADE the row (Corrupt) like every other
        // damaged-content face — the `.ok()?` form dropped it, so an
        // unreadable session read as "does not exist" instead of "needs
        // attention".
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.session_path(&id).expect("path");
        let header = r#"{"format":"shadow-session","version":30,"session_id":"S","created_at":"2026-01-01T00:00:00Z","model":null}"#
            .replace('S', &id);
        std::fs::write(&path, format!("{header}\n")).expect("writes null-model header");
        let summaries = store.session_summaries();
        let row = summaries
            .iter()
            .find(|s| s.session_id == id)
            .unwrap_or_else(|| panic!("the null-model session still lists, got {summaries:?}"));
        assert!(
            matches!(row.degraded, Some(super::SessionDegraded::Corrupt)),
            "the row degrades as Corrupt, not disappears: {:?}",
            row.degraded
        );
    }

    #[test]
    fn test_export_redacts_user_prompt_text() {
        // A user prompt embedding a credential in key=value form must be
        // scrubbed on export, the same as the audit surface (contract 049).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::UserPrompt {
                        text: "the api_key=sk-abc123 was rejected".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                },
            )
            .expect("appends user prompt");
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            !exported.contains("sk-abc123"),
            "exported user prompt scrubbed: {exported}"
        );
        assert!(exported.contains("<redacted>"));
    }

    #[test]
    fn test_export_redacts_bash_exec_output() {
        // The one ungated execution face exports its command sanitized and
        // its captured output DROPPED (review RO-1, user decision): arbitrary
        // machine text is not fully coverable by the credential-shape wash,
        // so the export follows the audit summary face's "the output never
        // [enters]" discipline outright.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::BashExec {
                        command: "echo api_key=sk-bash777".to_owned(),
                        output: "captured-output-marker\nsecond line".to_owned(),
                        exit_code: Some(0),
                        excluded: false,
                        timed_out: false,
                    },
                    origin: None,
                },
            )
            .expect("appends bash exec");
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            !exported.contains("sk-bash777"),
            "command credential scrubbed: {exported}"
        );
        assert!(
            !exported.contains("captured-output-marker"),
            "captured output never enters the export: {exported}"
        );
    }

    #[test]
    fn test_export_redacts_hook_and_permission_text_families() {
        // The remaining three free-text audit families (review RO-1) export
        // sanitized: the injected hook body, the evaluated permission text
        // and the classified hook-failure reason used to fall through the
        // retired `other` fallback verbatim.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let events = [
            EventKind::HookContextInjected {
                hook: "hooks.user_prompt_submit".to_owned(),
                event: "user_prompt_submit".to_owned(),
                content: "body api_key=sk-hook111 reminder".to_owned(),
            },
            EventKind::PermissionRequest {
                permission_kind: "bash".to_owned(),
                tool: "bash".to_owned(),
                decision: "ask".to_owned(),
                text: "curl api_key=sk-perm222".to_owned(),
            },
            EventKind::HookFailed {
                hook: "hooks.stop".to_owned(),
                event: "stop".to_owned(),
                reason: "exit 1 api_key=sk-fail333".to_owned(),
            },
        ]
        .map(|kind| Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind,
            origin: None,
        });
        for event in &events {
            store.append(&id, event).expect("appends audit event");
        }
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        for marker in ["sk-hook111", "sk-perm222", "sk-fail333"] {
            assert!(
                !exported.contains(marker),
                "free-text family credential {marker} scrubbed: {exported}"
            );
        }
    }

    /// One representative case per audit family (contract 049): the family
    /// name as `is_audit_event` spells it, a representative event, a
    /// witness string, and whether the witness must be ABSENT from the
    /// export. Free-text families plant a credential-shaped marker the
    /// export must not leak; identifier-only families name a distinctive
    /// value (or their wire tag) that MUST survive — pass-through is their
    /// designed shape, pinned here on purpose.
    #[expect(
        clippy::too_many_lines,
        reason = "one explicit representative case per audit family — the table IS the coverage"
    )]
    fn audit_family_cases() -> Vec<(&'static str, EventKind, &'static str, bool)> {
        vec![
            (
                "ToolCall",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "api_key": "sk-tc111" }),
                },
                "sk-tc111",
                true,
            ),
            (
                "UserPrompt",
                EventKind::UserPrompt {
                    text: "note api_key=sk-up222".to_owned(),
                    // The operator-facing display line carries its own
                    // credential-shaped marker (the 2026-10-31
                    // display_text revision): the export face must
                    // sanitize BOTH text faces, not only the model one.
                    display_text: "op note api_key=sk-up223".to_owned(),
                    ide_summary: String::new(),
                    images: vec![],
                },
                "sk-up222",
                true,
            ),
            (
                "PermissionRequest",
                EventKind::PermissionRequest {
                    permission_kind: "bash".to_owned(),
                    tool: "bash".to_owned(),
                    decision: "ask".to_owned(),
                    text: "curl api_key=sk-pr333".to_owned(),
                },
                "sk-pr333",
                true,
            ),
            (
                "PermissionDenied",
                EventKind::PermissionDenied {
                    permission_kind: "bash".to_owned(),
                    tool: "bash".to_owned(),
                    reason: "deny api_key=sk-pd444".to_owned(),
                },
                "sk-pd444",
                true,
            ),
            (
                "Error",
                EventKind::Error {
                    kind: "provider".to_owned(),
                    message: "auth failed api_key=sk-er555".to_owned(),
                },
                "sk-er555",
                true,
            ),
            (
                "BashExec",
                EventKind::BashExec {
                    command: "echo api_key=sk-be666".to_owned(),
                    output: "captured api_key=sk-be666".to_owned(),
                    exit_code: Some(0),
                    excluded: false,
                    timed_out: false,
                },
                "sk-be666",
                true,
            ),
            (
                "HookContextInjected",
                EventKind::HookContextInjected {
                    hook: "hooks.h".to_owned(),
                    event: "h".to_owned(),
                    content: "body api_key=sk-hc777".to_owned(),
                },
                "sk-hc777",
                true,
            ),
            (
                "HookFailed",
                EventKind::HookFailed {
                    hook: "hooks.stop".to_owned(),
                    event: "stop".to_owned(),
                    reason: "exit 1 api_key=sk-hf888".to_owned(),
                },
                "sk-hf888",
                true,
            ),
            (
                "HookRewake",
                EventKind::HookRewake {
                    hook: "hooks.post_tool_use".to_owned(),
                    event: "post_tool_use".to_owned(),
                    outcome: "failed: exit 2 api_key=sk-hr000".to_owned(),
                    blocking: true,
                    output: Some("child stdout api_key=sk-hr001".to_owned()),
                },
                "sk-hr000",
                true,
            ),
            // 2026-10-15 zero-config endpoint tolerance: identifier-only
            // family — the param is one of shadow's own optional cache
            // params, the model a config-supplied name; both MUST survive
            // the export (pass-through is the designed shape).
            (
                "ProviderAdapted",
                EventKind::ProviderAdapted {
                    param: "prompt_cache_retention".to_owned(),
                    model: "glm-5.3-flash".to_owned(),
                },
                "prompt_cache_retention",
                false,
            ),
            (
                "LazyInstructionInjected",
                EventKind::LazyInstructionInjected {
                    path: "AGENTS.md".to_owned(),
                    content: "body api_key=sk-li999".to_owned(),
                },
                "sk-li999",
                true,
            ),
            (
                "TodoReminderInjected",
                EventKind::TodoReminderInjected {
                    content: "tasks api_key=sk-tr001".to_owned(),
                },
                "sk-tr001",
                true,
            ),
            (
                "MemoryRecallInjected",
                EventKind::MemoryRecallInjected {
                    topics: vec!["topic".to_owned()],
                    content: "recall api_key=sk-mr002".to_owned(),
                },
                "sk-mr002",
                true,
            ),
            (
                "MemoryStaleReminder",
                EventKind::MemoryStaleReminder {
                    topics: vec!["topic".to_owned()],
                    content: "stale api_key=sk-ms003".to_owned(),
                },
                "sk-ms003",
                true,
            ),
            (
                "LspDiagnosticsInjected",
                EventKind::LspDiagnosticsInjected {
                    server: "rust-analyzer".to_owned(),
                    content: "diag api_key=sk-ld004".to_owned(),
                    summary: "sum api_key=sk-ld004".to_owned(),
                    preview: vec!["p api_key=sk-ld004".to_owned()],
                },
                "sk-ld004",
                true,
            ),
            (
                "FileChangeNotice",
                EventKind::FileChangeNotice {
                    path: "/tmp/x/target.txt".to_owned(),
                    content: "diff api_key=sk-fc026".to_owned(),
                },
                "sk-fc026",
                true,
            ),
            (
                "LuaRunReport",
                EventKind::LuaRunReport {
                    tool: "scraper".to_owned(),
                    call_id: Some("c1".to_owned()),
                    ok: false,
                    wall_ms: 33,
                    cpu_ms: Some(9),
                    memory_bytes: 2048,
                    error_kind: Some("script".to_owned()),
                    error: Some("boom api_key=sk-lr027".to_owned()),
                    terminal_output: Some("out api_key=sk-lr027".to_owned()),
                },
                "sk-lr027",
                true,
            ),
            (
                "Compaction",
                EventKind::Compaction {
                    reason: "auto".to_owned(),
                    strategy: "rolling".to_owned(),
                    tokens_before: 1,
                    tokens_after: 1,
                    summary: Some("summary api_key=sk-cp005".to_owned()),
                    mode: None,
                    pivot_seq: None,
                    cleared: None,
                },
                "sk-cp005",
                true,
            ),
            (
                "DreamFinished",
                EventKind::DreamFinished {
                    ok: true,
                    summary: "reflection api_key=sk-df006".to_owned(),
                },
                "sk-df006",
                true,
            ),
            (
                "SubagentStart",
                EventKind::SubagentStart {
                    agent_name: "audit-agent".to_owned(),
                    subagent_id: "sub-start-x".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-start-x",
                false,
            ),
            (
                "SubagentStop",
                EventKind::SubagentStop {
                    subagent_id: "sub-stop-x".to_owned(),
                    ok: true,
                },
                "sub-stop-x",
                false,
            ),
            (
                "SubagentUsage",
                EventKind::SubagentUsage {
                    prompt_cache_hit_tokens: 1,
                    prompt_cache_miss_tokens: 2,
                    completion_tokens: 3,
                    rounds: 1,
                    duration_ms: 4,
                },
                "subagent_usage",
                false,
            ),
            (
                "SubagentCacheGuard",
                EventKind::SubagentCacheGuard {
                    agent_name: "guard-agent".to_owned(),
                    previous: 1,
                    current: 2,
                },
                "guard-agent",
                false,
            ),
            (
                "DreamStarted",
                EventKind::DreamStarted {
                    trigger: "manual".to_owned(),
                },
                "dream_started",
                false,
            ),
            (
                "MemorySaved",
                EventKind::MemorySaved {
                    verb: "saved".to_owned(),
                    topics: vec!["topic-audit".to_owned()],
                },
                "topic-audit",
                false,
            ),
        ]
    }

    #[test]
    fn test_redact_lua_run_report_sanitizes() {
        // Contract 227: the run report's script-authored faces (the error
        // body echoing script source, the terminal text) redact
        // credential-shaped lines before export; the identifier/numeric
        // fields ride untouched.
        let event = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: EventKind::LuaRunReport {
                tool: "scraper".to_owned(),
                call_id: Some("c1".to_owned()),
                ok: false,
                wall_ms: 33,
                cpu_ms: Some(9),
                memory_bytes: 2048,
                error_kind: Some("script".to_owned()),
                error: Some("boom api_key=sk-rr027".to_owned()),
                terminal_output: Some("out api_key=sk-rr027".to_owned()),
            },
            origin: None,
        };
        let redacted = super::redact_event(&event);
        let EventKind::LuaRunReport {
            wall_ms,
            error,
            terminal_output,
            ..
        } = &redacted.kind
        else {
            panic!("the arm is LuaRunReport by construction")
        };
        assert_eq!(wall_ms, &33, "numeric faces ride untouched");
        assert!(
            error
                .as_deref()
                .is_some_and(|text| !text.contains("sk-rr027")),
            "the error body is scrubbed: {error:?}"
        );
        assert!(
            terminal_output
                .as_deref()
                .is_some_and(|text| !text.contains("sk-rr027")),
            "the terminal text is scrubbed: {terminal_output:?}"
        );
    }

    #[test]
    fn test_export_covers_every_audit_family() {
        // Review F-2 — the bff91a2 name-scan guard was TAUTOLOGICAL: with
        // the `other` fallback retired, the compiler already forces an arm
        // per variant and every arm spells `EventKind::`, so comparing
        // variant-name sets could never fail (the cited F14 recurrence — a
        // free-text audit family armed as PASS-THROUGH — kept it green).
        // The scan now only ENUMERATES the audit families off
        // `is_audit_event`'s source; what it pins is that every scanned
        // family has a BEHAVIORAL case in `audit_family_cases`, so a newly
        // admitted family goes red here until its export shape is
        // witnessed on purpose.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let protocol_src =
            std::fs::read_to_string(manifest.join("../shadow-protocol/src/event.rs"))
                .expect("protocol source reads");
        let audit_body = fn_body(&protocol_src, "pub fn is_audit_event");
        let audit_families = variant_names_after(&audit_body, "Self::");
        assert!(
            !audit_families.is_empty(),
            "the audit-family scan must not silently come up empty"
        );
        let covered = audit_family_cases();
        let missing: Vec<&String> = audit_families
            .iter()
            .filter(|family| !covered.iter().any(|(name, ..)| name == *family))
            .collect();
        assert!(
            missing.is_empty(),
            "audit families without an export-behavior case: {missing:?}"
        );
    }

    #[test]
    fn test_export_audit_family_redaction_shapes() {
        // The behavior half of the F-2 guard (see
        // test_export_covers_every_audit_family): every audit family runs
        // the REAL export face once; free-text families must not leak their
        // planted credential, identifier-only families must round-trip
        // verbatim. A pass-through arm on a free-text family, a missing
        // sanitize, or a silently dropped field all go red here.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for (family, kind, _, _) in audit_family_cases() {
            let event = Event {
                seq: 1,
                ts: Utc::now(),
                turn_id: "t".to_owned(),
                kind,
                origin: None,
            };
            store
                .append(&id, &event)
                .unwrap_or_else(|e| panic!("{family} appends: {e}"));
        }
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        for (family, _, witness, must_be_absent) in audit_family_cases() {
            if must_be_absent {
                assert!(
                    !exported.contains(witness),
                    "{family} leaked its planted credential {witness}: {exported}"
                );
            } else {
                assert!(
                    exported.contains(witness),
                    "{family} identifier missing from the export: {witness}"
                );
            }
        }
        // The UserPrompt display_text face carries its own planted marker
        // (sk-up223): the export must sanitize the operator-facing line too,
        // not only the model-facing text — a dropped `sanitize_text` on
        // display_text leaks here.
        assert!(
            !exported.contains("sk-up223"),
            "UserPrompt display_text leaked its planted credential: {exported}"
        );
    }

    /// Extracts the brace-balanced body of `signature` in `source`.
    fn fn_body(source: &str, signature: &str) -> String {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("{signature} must be present"));
        let open = source[start..].find('{').expect("body opens") + start;
        let mut depth = 0usize;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return source[open..=open + offset].to_owned();
                    }
                }
                _ => {}
            }
        }
        panic!("{signature} body never closes");
    }

    /// Collects the identifiers that directly follow each `token` occurrence
    /// in `body` (`Self::ToolCall` yields "ToolCall").
    fn variant_names_after(body: &str, token: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = body;
        while let Some(pos) = rest.find(token) {
            let after = &rest[pos + token.len()..];
            let name: String = after
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .collect();
            if !name.is_empty() {
                names.push(name);
            }
            rest = &rest[pos + token.len()..];
        }
        names
    }

    #[test]
    fn test_append_after_no_newline_tail_no_concat() {
        // A legal event line written WITHOUT a trailing newline is terminated
        // before the next append, so the two events stay on separate lines and
        // both parse — never concatenated into one bad line (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.session_path(&id).expect("path");
        let content = std::fs::read_to_string(&path).expect("reads");
        std::fs::write(&path, content.trim_end_matches('\n')).expect("strips newline");
        store.append(&id, &event(1, "a")).expect("appends");
        let loaded = store.resume(&id).expect("resumes without corruption");
        assert_eq!(loaded.events.len(), 1);
        assert_eq!(loaded.events[0].seq, 1);
    }

    #[test]
    fn test_append_unknown_session_id_no_file_created() {
        // An unknown (well-formed) id is a NotFound on BOTH write entries,
        // with zero filesystem side effect (review RO-2): the file lock used
        // to be taken first, creating a 0-byte orphan `.jsonl` that no list
        // row ever displayed and no cleanup ever removed.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let ghost = "0199dead-0000-7000-8000-00000000000f";
        let err = store
            .append(ghost, &event(1, "nope"))
            .expect_err("unknown id refused");
        assert!(
            matches!(err, SessionError::NotFound { .. }),
            "documented vocabulary is NotFound, got {err:?}"
        );
        let batch_err = store
            .append_batch(ghost, &[event(1, "nope")])
            .expect_err("unknown id refused on the batch face too");
        assert!(
            matches!(batch_err, SessionError::NotFound { .. }),
            "batch face vocabulary is NotFound, got {batch_err:?}"
        );
        assert!(
            !store.session_path(ghost).expect("path").exists(),
            "a refused write must not create the session file"
        );
        assert!(
            store.session_ids().is_empty(),
            "no orphan file enters the id enumeration either"
        );
        // The live-only divert half (review F-8): the NotFound refusal must
        // also run before the all-live-only divert, so an unknown parent id
        // cannot spawn a child-log directory either. The witness is the RAW
        // directory listing — session_ids() only sees `.jsonl` files, so a
        // `sessions/<ghost>/subagents/` tree would be invisible to it.
        let live_only = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: EventKind::ToolCall {
                call_id: "c-ghost".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({ "path": "a.rs" }),
            },
            origin: Some(shadow_protocol::EventOrigin {
                subagent_id: "child-ghost".to_owned(),
                agent_name: "general-purpose".to_owned(),
                depth: 1,
                parent_call_id: None,
            }),
        };
        let err = store
            .append_batch(ghost, &[live_only])
            .expect_err("unknown id refused on the divert path too");
        assert!(
            matches!(err, SessionError::NotFound { .. }),
            "divert path vocabulary is NotFound, got {err:?}"
        );
        let listing: Vec<_> = std::fs::read_dir(store.sessions_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        assert!(
            listing.is_empty(),
            "zero residue in the sessions dir (file or directory): {listing:?}"
        );
    }

    #[test]
    fn test_oversized_torn_tail_truncated_on_append() {
        // A torn tail LONGER than the tail window (review RO-3): the old
        // blind newline append turned it into a newline-terminated invalid
        // line the read face never trims — a recoverable session became
        // permanently Corrupt. The classifier locates the line's true start
        // by scanning back and truncates it, so the append succeeds and the
        // session loads.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "kept")).expect("appends");
        let path = store.session_path(&id).expect("path");
        // A >256KB no-newline torn line: a truncated serialization of an
        // oversized event (invalid JSON by construction).
        let torn: String = {
            let big = event(2, &"x".repeat(300_000));
            let line = serde_json::to_string(&big).expect("serializes");
            line[..line.len() - 10_000].to_owned()
        };
        assert!(torn.len() as u64 > TAIL_WINDOW);
        let mut file = OpenOptions::new().append(true).open(&path).expect("opens");
        write!(file, "{torn}").expect("writes torn oversized tail");
        drop(file);
        // Before the append the session is still recoverable (read-side
        // trim); the append must not destroy that.
        store.append(&id, &event(1, "after")).expect("appends");
        let loaded = store.resume(&id).expect("the session stays recoverable");
        assert_eq!(loaded.events.len(), 2, "torn tail gone, real events kept");
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[1].seq, 2);
    }

    #[test]
    fn test_oversized_legal_line_terminated_on_append() {
        // A LEGAL no-newline line longer than the tail window (review RO-3's
        // other half): the classifier must terminate it, not truncate it.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.session_path(&id).expect("path");
        let big_line = {
            let big = event(1, &"y".repeat(300_000));
            serde_json::to_string(&big).expect("serializes")
        };
        assert!(big_line.len() as u64 > TAIL_WINDOW);
        let header = std::fs::read_to_string(&path).expect("header reads");
        std::fs::write(
            &path,
            format!("{header}{}", big_line.trim_end_matches('\n')),
        )
        .expect("writes header + oversized line without newline");
        store.append(&id, &event(1, "after")).expect("appends");
        let loaded = store.resume(&id).expect("the oversized line survives");
        assert_eq!(loaded.events.len(), 2, "oversized line kept, not truncated");
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[1].seq, 2);
    }

    #[test]
    fn test_oversized_json_but_not_event_tail_truncated_on_append() {
        // Review F-3: the classifier rides the READ faces' trim predicate
        // (`Event`), not bare JSON. A >256KB line that is valid JSON but
        // not a valid Event is exactly what a load would TRIM — the append
        // side must truncate it, not terminate it into a newline-terminated
        // invalid line (which the read face never trims: permanent Corrupt,
        // the outcome RO-3 exists to prevent).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "kept")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let bogus_line = format!(
            r#"{{"seq":9,"ts":"2026-01-01T00:00:00Z","turn_id":"t","kind":"no_such_kind_v99","pad":"{}"}}"#,
            "x".repeat(300_000)
        );
        assert!(bogus_line.len() as u64 > TAIL_WINDOW);
        assert!(
            serde_json::from_str::<shadow_protocol::Event>(&bogus_line).is_err(),
            "the fixture is JSON-valid but Event-invalid"
        );
        let mut file = OpenOptions::new().append(true).open(&path).expect("opens");
        write!(file, "{bogus_line}").expect("writes the bogus oversized tail");
        drop(file);
        store.append(&id, &event(1, "after")).expect("appends");
        let loaded = store.resume(&id).expect("the session stays recoverable");
        assert_eq!(loaded.events.len(), 2, "bogus tail gone, real events kept");
        let content = std::fs::read_to_string(&path).expect("reads");
        assert!(
            !content.contains("no_such_kind_v99"),
            "the invalid tail was truncated, not terminated: {}",
            &content[..content.len().min(400)]
        );
    }

    #[test]
    fn test_append_after_torn_tail_seq_continuous() {
        // A crash's torn tail is trimmed on the next append, and the new
        // event's seq continues after the last complete event — no seq jump
        // over the discarded partial line (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "ok")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        write!(
            file,
            "{{\"seq\":9,\"ts\":\"2026-01-01T00:00:00Z\",\"turn_id\":\"t\",\"kind\":{{\"type\":\"text_delta\",\"index\":0,\"text\":\"torn"
        )
        .expect("writes torn tail");
        drop(file);
        store.append(&id, &event(1, "after")).expect("appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(
            loaded.events.len(),
            2,
            "torn tail trimmed, complete events kept"
        );
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(
            loaded.events[1].seq, 2,
            "next seq continues after the last complete event"
        );
        assert_eq!(loaded.events[1].kind, event(2, "after").kind);
    }

    #[test]
    fn test_torn_multibyte_tail_recoverable() {
        // A torn tail that splits a multi-byte UTF-8 character must not brick
        // the whole file with an Io error: the byte-read path tolerates it and
        // trims the torn line (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "ok")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        // A valid JSON prefix ending with a lone 0xE4 (the first byte of the
        // three-byte character 你).
        file.write_all(
            b"{\"seq\":2,\"ts\":\"2026-01-01T00:00:00Z\",\"turn_id\":\"t\",\"kind\":{\"type\":\"text_delta\",\"index\":0,\"text\":\"",
        )
        .expect("writes prefix");
        file.write_all(&[0xE4])
            .expect("writes split multibyte byte");
        drop(file);
        let loaded = store.resume(&id).expect("multibyte torn tail tolerated");
        assert_eq!(
            loaded.events.len(),
            1,
            "the torn line is trimmed, not bricked"
        );
        assert_eq!(loaded.events[0].seq, 1);
    }

    #[test]
    fn test_concurrent_append_no_duplicate_seq() {
        // Two clones of the SAME store instance appending to one session
        // concurrently must never allocate a duplicate seq (contract 052 +
        // the 003 in-process mutex revision). The clones share the append
        // mutex — exactly the production sink topology (review RO-5: the
        // former two-independent-instances topology asserted a guarantee
        // only unix flock provides, a platform-dependent false failure).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let store_a = store.clone();
        let store_b = store.clone();
        let a_id = id.clone();
        let b_id = id.clone();
        let handle_a = std::thread::spawn(move || {
            for i in 0..25 {
                store_a
                    .append(&a_id, &event(1, &format!("a{i}")))
                    .expect("a appends");
            }
        });
        let handle_b = std::thread::spawn(move || {
            for i in 0..25 {
                store_b
                    .append(&b_id, &event(1, &format!("b{i}")))
                    .expect("b appends");
            }
        });
        handle_a.join().expect("a joins");
        handle_b.join().expect("b joins");
        let loaded = store.resume(&id).expect("resumes");
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        let unique: std::collections::HashSet<u64> = seqs.iter().copied().collect();
        assert_eq!(unique.len(), seqs.len(), "no duplicate seq: {seqs:?}");
    }

    #[cfg(unix)]
    #[test]
    fn test_concurrent_cross_instance_append_no_duplicate_seq() {
        // The cross-instance face (review RO-5): two independent stores on
        // one root hold unrelated in-process mutexes, so their seq uniqueness
        // comes from the file's flock alone — a unix-only guarantee (the
        // non-unix FlockGuard::lock_creatable is a recorded no-op), hence
        // the cfg gate.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let store_a = SessionStore::new(&root);
        let store_b = SessionStore::new(&root);
        let a_id = id.clone();
        let b_id = id.clone();
        let handle_a = std::thread::spawn(move || {
            for i in 0..25 {
                store_a
                    .append(&a_id, &event(1, &format!("a{i}")))
                    .expect("a appends");
            }
        });
        let handle_b = std::thread::spawn(move || {
            for i in 0..25 {
                store_b
                    .append(&b_id, &event(1, &format!("b{i}")))
                    .expect("b appends");
            }
        });
        handle_a.join().expect("a joins");
        handle_b.join().expect("b joins");
        let loaded = store.resume(&id).expect("resumes");
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        let unique: std::collections::HashSet<u64> = seqs.iter().copied().collect();
        assert_eq!(
            unique.len(),
            seqs.len(),
            "flock keeps cross-instance seqs unique: {seqs:?}"
        );
    }

    #[test]
    fn test_count_events_skips_torn_tail() {
        // A torn tail is not counted as an event: count_events aligns with
        // read_session so the next append seq does not jump over the discarded
        // line (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &event(1, "ok")).expect("appends");
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        write!(
            file,
            "{{\"seq\":9,\"ts\":\"2026-01-01T00:00:00Z\",\"turn_id\":\"t\",\"kind\":{{\"type\":\"text_delta\",\"index\":0,\"text\":\"torn"
        )
        .expect("writes torn tail");
        drop(file);
        assert_eq!(
            count_events(&path).expect("counts"),
            1,
            "the torn tail is not an event"
        );
    }

    #[test]
    fn test_create_session_header_present_and_loadable() {
        // Creating a session leaves the header file immediately present and
        // loadable (contract 052). The fsync and parent-directory sync are
        // properties of the create path by construction; a page-cache
        // read-back cannot witness them, so this test names what it sees
        // (RO-8).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.session_path(&id).expect("path");
        assert!(path.exists(), "header file exists");
        let content = std::fs::read_to_string(&path).expect("header readable");
        assert!(
            content.contains("\"session_id\""),
            "header content: {content}"
        );
        assert!(store.sessions_dir().exists(), "sessions dir exists");
        let loaded = store.resume(&id).expect("new session loads");
        assert_eq!(loaded.header.session_id, id);
    }

    #[test]
    fn test_oversized_session_rejected() {
        // A session file over the size limit is rejected instead of being read
        // fully into memory (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.session_path(&id).expect("path");
        // A sparse file with a large logical size (no actual disk usage).
        let file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        file.set_len(super::SESSION_SIZE_LIMIT + 1)
            .expect("sets sparse length");
        drop(file);
        let err = store.resume(&id).expect_err("oversized session rejected");
        assert!(matches!(err, super::SessionError::TooLarge { .. }));
    }

    #[test]
    fn test_export_redacts_token_in_command_string() {
        // A bash command string embedding `Authorization: Bearer <token>` in
        // its VALUE is scrubbed on export — text-level redaction, not only
        // sensitive keys (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({
                            "command": "curl -H 'Authorization: Bearer sk-live-abc123' https://api"
                        }),
                    },
                    origin: None,
                },
            )
            .expect("appends");
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            !exported.contains("sk-live-abc123"),
            "token in command string scrubbed: {exported}"
        );
    }

    #[test]
    fn test_export_redaction_same_source_across_events() {
        // ToolCall.command, UserPrompt.text and PermissionDenied.reason all
        // carry the same `Bearer` credential; export scrubs it identically via
        // the same sanitize_text source (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let bearer = "Authorization: Bearer sk-live-abc123";
        for event in [
            Event {
                seq: 1,
                ts: Utc::now(),
                turn_id: "t".to_owned(),
                kind: EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": format!("curl -H '{bearer}'") }),
                },
                origin: None,
            },
            Event {
                seq: 2,
                ts: Utc::now(),
                turn_id: "t".to_owned(),
                kind: EventKind::UserPrompt {
                    text: bearer.to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
                origin: None,
            },
            Event {
                seq: 3,
                ts: Utc::now(),
                turn_id: "t".to_owned(),
                kind: EventKind::PermissionDenied {
                    permission_kind: "command".to_owned(),
                    tool: "bash".to_owned(),
                    reason: bearer.to_owned(),
                },
                origin: None,
            },
        ] {
            store.append(&id, &event).expect("appends");
        }
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            !exported.contains("sk-live-abc123"),
            "same credential scrubbed across events: {exported}"
        );
    }

    #[test]
    fn test_export_keeps_benign_command() {
        // A benign bash command survives export unchanged — text redaction
        // does not over-scrub (contract 052).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(
                &id,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({ "command": "ls -la" }),
                    },
                    origin: None,
                },
            )
            .expect("appends");
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            exported.contains("ls -la"),
            "benign command preserved: {exported}"
        );
    }
    #[test]
    fn test_append_batch_persists_consolidated_events() {
        // The persistence projection lands at append_batch (contract 155):
        // six deltas (three reasoning + three same-branch text) read back
        // as exactly two whole-block events, and the session file holds
        // exactly two data lines.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let reasoning = |seq: u64, text: &str| Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::ReasoningDelta {
                text: text.to_owned(),
            },
            origin: None,
        };
        let text = |seq: u64, chunk: &str| Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: chunk.to_owned(),
            },
            origin: None,
        };
        let batch = vec![
            reasoning(1, "think "),
            reasoning(2, "more"),
            reasoning(3, "..."),
            text(4, "你好"),
            text(5, "，"),
            text(6, "世界"),
        ];
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 2, "two whole-block events");
        assert_eq!(
            loaded.events[0].kind,
            EventKind::ReasoningText {
                text: "think more...".to_owned()
            }
        );
        assert_eq!(
            loaded.events[1].kind,
            EventKind::AssistantText {
                index: 0,
                text: "你好，世界".to_owned()
            }
        );
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&path).expect("session file reads");
        let data_lines = raw.lines().count() - 1; // header
        assert_eq!(data_lines, 2, "exactly two data lines: {raw}");
    }

    #[test]
    fn test_append_batch_consolidates_production_shaped_indices() {
        // Production shape regression (155 review fix): the live turn driver
        // assigns each TextDelta a strictly increasing fragment index
        // (agent loop: index then += 1), so the projection must merge an
        // ascending run — the "same index only" rule left every fragment
        // on its own line (a real session logged 1252 one-character
        // assistant_text lines).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let fragment = |seq: u64, index: u32, chunk: &str| Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TextDelta {
                index,
                text: chunk.to_owned(),
            },
            origin: None,
        };
        let batch = vec![
            fragment(1, 0, "你"),
            fragment(2, 1, "好"),
            fragment(3, 2, "，"),
            fragment(4, 3, "世"),
            fragment(5, 4, "界"),
        ];
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 1, "one whole-block line");
        assert_eq!(
            loaded.events[0].kind,
            EventKind::AssistantText {
                index: 0,
                text: "你好，世界".to_owned()
            }
        );
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&path).expect("session file reads");
        let data_lines = raw.lines().count() - 1; // header
        assert_eq!(data_lines, 1, "exactly one data line: {raw}");
    }

    #[test]
    fn test_consolidated_events_seq_continuous() {
        // The merged batch still gets contiguous seqs from the store's
        // existing reassignment mechanism (contract 155).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch: Vec<Event> = (0..4)
            .map(|i| Event {
                seq: i + 1,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::ReasoningDelta {
                    text: "w".to_owned(),
                },
                origin: None,
            })
            .collect();
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 1, "one merged line");
        assert_eq!(loaded.events[0].seq, 1, "first line takes the first seq");
        // A follow-up single event continues without a gap.
        store
            .append_batch(&id, &[event(1, "tail")])
            .expect("tail appends");
        let loaded = store.resume(&id).expect("resumes");
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2], "continuous numbering across batches");
    }

    #[test]
    fn test_append_batch_to_old_header_keeps_old_vocabulary() {
        // Version-aware projection (contract 155 review fix): a batch
        // appended to a pre-v6 session file keeps the file's own
        // vocabulary — each merged run lands as ONE complete-text delta
        // line, never a v6-only kind. An older binary reading the extended
        // file therefore sees only kinds its schema defined (VersionTooNew
        // protection stays truthful; no Corrupt-on-unknown-line).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // Downgrade the header to v5 in place: the pre-v6 resume case
        // (the store itself never rewrites the header on append).
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&path).expect("session reads");
        let downgraded = raw.replacen(
            &format!(
                "\"version\":{v}",
                v = shadow_protocol::CURRENT_SESSION_VERSION
            ),
            "\"version\":5",
            1,
        );
        assert_ne!(
            downgraded, raw,
            "header version literal found and downgraded"
        );
        std::fs::write(&path, downgraded).expect("downgraded header writes");
        let batch: Vec<Event> = vec![
            Event {
                seq: 1,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::ReasoningDelta {
                    text: "think ".to_owned(),
                },
                origin: None,
            },
            Event {
                seq: 2,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::ReasoningDelta {
                    text: "more".to_owned(),
                },
                origin: None,
            },
            Event {
                seq: 3,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::TextDelta {
                    index: 0,
                    text: "你好".to_owned(),
                },
                origin: None,
            },
            Event {
                seq: 4,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::TextDelta {
                    index: 0,
                    text: "，世界".to_owned(),
                },
                origin: None,
            },
        ];
        store.append_batch(&id, &batch).expect("batch appends");
        let raw = std::fs::read_to_string(&path).expect("session reads");
        assert!(!raw.contains("reasoning_text"), "no v6 kind in a v5 file");
        assert!(!raw.contains("assistant_text"), "no v6 kind in a v5 file");
        // The line-count win survives the downgrade: one complete-text
        // delta line per run, not one line per fragment.
        let data_lines = raw.lines().count() - 1; // header
        assert_eq!(data_lines, 2, "one merged line per run: {raw}");
        // The read side rebuilds the identical payloads from the delta
        // forms (dual-form equivalence).
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(
            loaded.events[0].kind,
            EventKind::ReasoningDelta {
                text: "think more".to_owned()
            }
        );
        assert_eq!(
            loaded.events[1].kind,
            EventKind::TextDelta {
                index: 0,
                text: "你好，世界".to_owned()
            }
        );
    }

    #[test]
    fn test_header_version_probe_reads_first_line_only_shape() {
        // A fresh header carries the current version (v8 — the tool_result
        // image form, contract 181); the probe defaults a missing file to
        // the current version so a fresh session's first batch is never
        // downgraded.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        assert_eq!(
            SessionStore::header_version(&path).expect("reads"),
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        let missing = store.sessions_dir().join("no-such.jsonl");
        assert_eq!(
            SessionStore::header_version(&missing).expect("reads"),
            shadow_protocol::CURRENT_SESSION_VERSION
        );
    }

    #[test]
    fn test_workspace_dirs_scan_prefilters_and_reverse_walks() {
        // Batch 4c2 (third-party review rollout N-2): the scan skips
        // non-candidate lines at byte speed and stops at the most recent
        // snapshot — a per-add whole-file deserializer walk would be the
        // old O(file) shape back again. Structural: the perf property has
        // no black-box observation (the returned value is unchanged), so
        // the shape itself is the pin.
        let source =
            std::fs::read_to_string(format!("{}/src/store.rs", env!("CARGO_MANIFEST_DIR")))
                .expect("source readable");
        let scan = source
            .split("fn scan_file_for_workspace_dirs")
            .nth(1)
            .and_then(|rest| rest.split("\n    fn ").next())
            .unwrap_or("");
        assert!(
            scan.contains(".rev()"),
            "the walk starts at the tail: {scan}"
        );
        assert!(
            scan.contains("contains(KIND_TAG)"),
            "non-candidates skip the deserializer: {scan}"
        );
    }

    #[test]
    fn test_last_workspace_dirs_snapshot_scans_chain_descendant_first() {
        // 2026-10-03 review F-10: the baseline read is a raw per-file scan,
        // descendant-first — a fork child with no own snapshot answers with
        // its parent's line (the chain splice puts ancestor events first,
        // so the nearest file holding any snapshot wins), and a child with
        // its OWN snapshot outranks the parent's.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates parent");
        let dir_a = root.join("a");
        std::fs::create_dir_all(&dir_a).expect("a");
        store
            .append_batch(
                &parent,
                &[Event {
                    seq: 0,
                    ts: chrono::Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::WorkspaceDirsChanged {
                        dirs: vec![dir_a.to_string_lossy().into_owned()],
                    },
                    origin: None,
                }],
            )
            .expect("snapshot lands");
        let fork_at = store
            .resume(&parent)
            .ok()
            .and_then(|loaded| loaded.events.last().map(|event| event.seq));
        let child = store
            .fork(&parent, "deepseek-v4-flash", fork_at)
            .expect("forks");
        assert_eq!(
            store.last_workspace_dirs_snapshot(&child),
            Some(vec![dir_a.to_string_lossy().into_owned()]),
            "the child answers with the parent's snapshot"
        );
        let dir_b = root.join("b");
        std::fs::create_dir_all(&dir_b).expect("b");
        store
            .append_batch(
                &child,
                &[Event {
                    seq: 0,
                    ts: chrono::Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::WorkspaceDirsChanged {
                        dirs: vec![dir_b.to_string_lossy().into_owned()],
                    },
                    origin: None,
                }],
            )
            .expect("child snapshot lands");
        assert_eq!(
            store.last_workspace_dirs_snapshot(&child),
            Some(vec![dir_b.to_string_lossy().into_owned()]),
            "the child's own snapshot outranks the parent's"
        );
        assert_eq!(
            store.last_workspace_dirs_snapshot(&parent),
            Some(vec![dir_a.to_string_lossy().into_owned()]),
            "the parent still answers with its own line"
        );
    }

    #[test]
    fn test_session_wire_version_reads_the_real_header() {
        // The F-2 probe: a real file answers with its own header version —
        // a downgraded header reads as that vintage, not as current.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        assert_eq!(
            store.session_wire_version(&id),
            Some(shadow_protocol::CURRENT_SESSION_VERSION)
        );
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let body = std::fs::read_to_string(&path).expect("reads");
        let patched = body.replacen(
            &format!("\"version\":{}", shadow_protocol::CURRENT_SESSION_VERSION),
            "\"version\":27",
            1,
        );
        std::fs::write(&path, patched).expect("writes the downgraded header");
        assert_eq!(store.session_wire_version(&id), Some(27));
        // A missing file defaults to CURRENT — the same append-projection
        // default `header_version` documents (a fresh session's first
        // batch is never downgraded).
        assert_eq!(
            store.session_wire_version("no-such-id"),
            Some(shadow_protocol::CURRENT_SESSION_VERSION)
        );
    }

    #[test]
    fn test_store_append_path_consolidates_structural() {
        // Structural guard (contract 155): the append_batch production body
        // calls consolidate_deltas — no persistence path can bypass the
        // projection.
        let src = std::fs::read_to_string("src/store.rs").expect("store source reads");
        let prod = src.split("#[cfg(test)]").next().unwrap_or_default();
        let body = prod.split("pub fn append_batch").nth(1).unwrap_or_default();
        assert!(
            body.contains("consolidate_deltas"),
            "append_batch must run the persistence projection"
        );
        // Structural guard (contract 187 summary persistence, 187-F1/F2/F3
        // review fix): the same body runs the protocol predicate on every
        // event — the exclusion lives at the write boundary, not at each
        // caller's push site, so the entry modes cannot drift.
        assert!(
            body.contains("persists_mid_turn"),
            "append_batch must enforce the summary-persistence predicate"
        );
    }

    #[test]
    // The 205 startup-profile argument nudged this test one line over the
    // 100-line pedantic cap; the body is a single scenario and splitting it
    // would hide the write-boundary sequence it pins.
    #[expect(
        clippy::too_many_lines,
        reason = "one write-boundary scenario: the subagent payload stream and its record set are pinned in one sequence, and a split would scatter the ordering assertions"
    )]
    fn test_append_batch_drops_subagent_payload_keeps_records() {
        // Contract 187 summary persistence at the write boundary (187-F2):
        // a subagent's payload stream (origin-bearing deltas, tool calls
        // and results, its turn usage) never reaches the session file,
        // while its lifecycle / usage / failure records land verbatim —
        // whichever entry mode drove the turn.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let child = |kind: EventKind| Event {
            seq: 0,
            ts: Utc::now(),
            turn_id: "sub-1".to_owned(),
            kind,
            origin: Some(origin.clone()),
        };
        let parent = |kind: EventKind| Event {
            seq: 0,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        };
        let batch = vec![
            parent(EventKind::UserPrompt {
                text: "delegate".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            }),
            child(EventKind::SubagentStart {
                subagent_id: "sub-1".to_owned(),
                agent_name: "worker".to_owned(),
                depth: 1,
                fingerprint: 7,
            }),
            child(EventKind::TextDelta {
                index: 0,
                text: "child answer".to_owned(),
            }),
            child(EventKind::ReasoningDelta {
                text: "child thought".to_owned(),
            }),
            child(EventKind::ToolCall {
                call_id: "c1".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({"path": "a.rs"}),
            }),
            child(EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "c1".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                reference: ToolResultRef::Inline("contents".to_owned()),
                budget_kind: None,
            }),
            child(EventKind::TurnUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 2,
                completion_tokens: 3,
                is_first: false,
                is_post_compact: false,
                prefix: shadow_protocol::TurnPrefixFingerprint::default(),
            }),
            child(EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 2,
                completion_tokens: 3,
                rounds: 1,
                duration_ms: 10,
            }),
            child(EventKind::SubagentStop {
                subagent_id: "sub-1".to_owned(),
                ok: true,
            }),
        ];
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        let kinds: Vec<&str> = loaded
            .events
            .iter()
            .map(|event| event.kind.type_name())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "user_prompt",
                "subagent_start",
                "subagent_usage",
                "subagent_stop"
            ],
            "payload lines never land; records do: {kinds:?}"
        );
        let raw = std::fs::read_to_string(store.sessions_dir().join(format!("{id}.jsonl")))
            .expect("file reads");
        assert!(
            !raw.contains("child answer") && !raw.contains("child thought"),
            "no child payload text on disk: {raw}"
        );
        assert!(
            !raw.contains("a.rs") && !raw.contains("contents"),
            "no child tool traffic on disk: {raw}"
        );
    }

    #[test]
    fn test_append_batch_payload_only_batch_is_noop() {
        // A batch of ONLY live-only child payload events lands nothing —
        // and a following parent batch still renumbers from the file's
        // true count (the early return must not corrupt the count cache).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let payload: Vec<Event> = (0..4)
            .map(|index| Event {
                seq: index + 1,
                ts: Utc::now(),
                turn_id: "sub-1".to_owned(),
                kind: EventKind::TextDelta {
                    index: u32::try_from(index).unwrap_or(0),
                    text: "x".repeat(index as usize + 1),
                },
                origin: Some(origin.clone()),
            })
            .collect();
        store
            .append_batch(&id, &payload)
            .expect("payload-only batch is accepted and lands nothing");
        let raw = std::fs::read_to_string(store.sessions_dir().join(format!("{id}.jsonl")))
            .expect("file reads");
        assert_eq!(
            raw.lines().count(),
            1,
            "only the header line is present: {raw}"
        );
        // The next batch renumbers from the count the early return left.
        store
            .append_batch(
                &id,
                &[Event {
                    seq: 0,
                    ts: Utc::now(),
                    turn_id: "turn-1".to_owned(),
                    kind: EventKind::UserPrompt {
                        text: "next".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                }],
            )
            .expect("parent batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(
            loaded
                .events
                .iter()
                .map(|event| (event.seq, event.kind.type_name()))
                .collect::<Vec<_>>(),
            vec![(1, "user_prompt")],
            "the parent line renumbers to 1 after the no-op"
        );
    }

    #[test]
    fn test_append_batch_child_error_persists() {
        // A child-attributed Error record persists (the delegation failure
        // is part of the operator-visible transcript) even though the rest
        // of the child's payload stream does not (contract 188's aborted-
        // child record set relies on this face).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let batch = vec![
            Event {
                seq: 1,
                ts: Utc::now(),
                turn_id: "sub-1".to_owned(),
                kind: EventKind::SubagentStart {
                    subagent_id: "sub-1".to_owned(),
                    agent_name: "worker".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                origin: Some(EventOrigin {
                    subagent_id: "sub-1".to_owned(),
                    agent_name: "worker".to_owned(),
                    depth: 1,
                    parent_call_id: None,
                }),
            },
            Event {
                seq: 2,
                ts: Utc::now(),
                turn_id: "sub-1".to_owned(),
                kind: EventKind::Error {
                    kind: "cancelled".to_owned(),
                    message: "interrupted".to_owned(),
                },
                origin: Some(EventOrigin {
                    subagent_id: "sub-1".to_owned(),
                    agent_name: "worker".to_owned(),
                    depth: 1,
                    parent_call_id: None,
                }),
            },
        ];
        store.append_batch(&id, &batch).expect("batch appends");
        let kinds: Vec<String> = store
            .resume(&id)
            .expect("resumes")
            .events
            .iter()
            .map(|event| event.kind.type_name().to_owned())
            .collect();
        assert_eq!(
            kinds,
            vec!["subagent_start", "error"],
            "the child error record lands beside the start: {kinds:?}"
        );
    }

    #[test]
    fn test_store_write_boundary_advances_count_before_sync_structural() {
        // Structural guard (contract 155 review fix): the count-cache insert
        // must come AFTER a successful write_all but BEFORE the sync_all
        // tolerance check — a write-then-sync failure must still advance the
        // count, so a caller's retry can never duplicate already-written
        // lines under fresh seqs.
        let src = std::fs::read_to_string("src/store.rs").expect("store source reads");
        let prod = src.split("#[cfg(test)]").next().unwrap_or_default();
        let body = prod.split("pub fn append_batch").nth(1).unwrap_or_default();
        let cut = body.find("fn export").map_or(body.len(), |pos| pos);
        let body = &body[..cut];
        let write_pos = body.find("write_all").expect("write_all present");
        let count_pos = body.find("counts.insert").expect("count insert present");
        let sync_pos = body.find("sync_all").expect("sync_all present");
        assert!(
            write_pos < count_pos && count_pos < sync_pos,
            "the count advances after write_all and before the sync tolerance check — never only after a successful sync"
        );
    }

    #[test]
    fn test_image_events_downgrade_to_old_header() {
        // Contract 181 revision: a batch carrying v8 image vocabulary
        // destined for a pre-v8 header file downgrades — the image tool
        // result lands as its summary Inline line, and the image carrier
        // never enters a file whose schema cannot express it (old readers
        // see only vocabulary they defined, never Corrupt).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let raw = std::fs::read_to_string(&path).expect("session reads");
        let downgraded = raw.replacen(
            &format!(
                "\"version\":{v}",
                v = shadow_protocol::CURRENT_SESSION_VERSION
            ),
            "\"version\":7",
            1,
        );
        assert_ne!(
            downgraded, raw,
            "header version literal found and downgraded"
        );
        std::fs::write(&path, downgraded).expect("downgraded header writes");
        let batch: Vec<Event> = vec![
            Event {
                seq: 1,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "call-i".to_owned(),
                    ok: true,
                    tool_name: Some("read".to_owned()),
                    budget_kind: Some("image".to_owned()),
                    reference: shadow_protocol::ToolResultRef::Image {
                        kind: shadow_protocol::ImageRefKind::Image,
                        media_type: "image/png".to_owned(),
                        data: "aGVsbG8=".to_owned(),
                        text: "[Image: source: logo.png, 8x8]".to_owned(),
                        width: Some(8),
                        height: Some(8),
                    },
                },
                origin: None,
            },
            Event {
                seq: 2,
                ts: Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::UserPrompt {
                    text: "what is this".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: vec![shadow_protocol::UserImagePart {
                        media_type: "image/png".to_owned(),
                        data_base64: "aGVsbG8=".to_owned(),
                    }],
                },
                origin: None,
            },
        ];
        store.append_batch(&id, &batch).expect("batch appends");
        let on_disk = std::fs::read_to_string(&path).expect("file reads");
        assert!(
            !on_disk.contains("aGVsbG8="),
            "no image base64 reaches the pre-v8 file: {on_disk}"
        );
        assert!(
            on_disk.contains("[image image/png"),
            "the image summary line lands instead: {on_disk}"
        );
        assert!(
            !on_disk.contains("data_base64"),
            "the upload carrier never reaches the pre-v8 file"
        );
    }

    fn prompt_event(seq: u64, text: &str) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::UserPrompt {
                text: text.to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        }
    }

    fn title_event(seq: u64, title: &str, source: &'static str) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::SessionTitleSet {
                title: title.to_owned(),
                source: source.to_owned(),
            },
            origin: None,
        }
    }

    fn closed_event(seq: u64) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::SessionClosed {
                reason: "quit".to_owned(),
            },
            origin: None,
        }
    }

    #[test]
    fn test_session_summaries_orders_titles_and_skips_empty() {
        // Contract 192 list face: newest-first ordering, header-only files
        // skipped, user title wins over auto regardless of append order,
        // first_prompt is the whitespace-collapsed truncated prompt.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let older = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates older");
        store
            .append(&older, &prompt_event(1, "fix  the\nlogin bug please"))
            .expect("prompt appends");
        store
            .append_batch(
                &older,
                &[
                    title_event(0, "Auto Name", "auto"),
                    title_event(0, "hand name", "user"),
                ],
            )
            .expect("titles append");
        let header_only = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates header-only");
        let _ = header_only;
        let newer = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates newer");
        store
            .append(&newer, &prompt_event(1, "second session"))
            .expect("prompt appends");
        store
            .append_batch(&newer, &[title_event(0, "Second Probe", "auto")])
            .expect("title appends");
        let summaries = store.session_summaries();
        assert_eq!(
            summaries
                .iter()
                .map(|s| s.session_id.as_str())
                .collect::<Vec<_>>(),
            vec![newer.as_str(), older.as_str()],
            "newest-first, header-only file skipped: {summaries:?}"
        );
        let older_summary = &summaries[1];
        let title = older_summary.title.as_ref().expect("older has a title");
        assert_eq!(title.source, "user", "user wins over auto");
        assert_eq!(title.title, "hand name");
        assert_eq!(
            older_summary.first_prompt.as_deref(),
            Some("fix the login bug please"),
            "whitespace collapses in the list projection"
        );
        assert_eq!(older_summary.model, "m");
        assert!(!older_summary.closed);
        assert_eq!(
            summaries[0].title.as_ref().map(|t| t.source),
            Some("auto"),
            "auto-only session resolves to auto"
        );
        assert!(
            summaries
                .iter()
                .all(|s| s.raw_version >= shadow_protocol::SESSION_VERSION_RESUME_SURFACE),
            "fresh files are current-vintage"
        );
    }

    #[test]
    fn test_startup_detects_unclean_exit() {
        // Contract 192 startup face: content + current vintage + never
        // closed is the unclean shape; each qualifier is load-bearing.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "hello"))
            .expect("prompt appends");
        let open = store.session_summaries();
        assert_eq!(open.len(), 1);
        assert!(
            open[0].is_unclean_candidate(),
            "unclosed content is unclean"
        );
        store
            .append_batch(&id, &[closed_event(0)])
            .expect("close appends");
        let closed = store.session_summaries();
        assert!(
            !closed[0].is_unclean_candidate(),
            "a closed session is never unclean"
        );
        // A header-only file (zero events) never nags the startup face.
        let _empty = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates empty");
        let after_empty = store.session_summaries();
        assert_eq!(after_empty.len(), 1, "header-only files are not listed");
        // A pre-v14 file can never carry the close record (downgrade
        // discipline), so it is exempt from the unclean check entirely.
        let legacy_path = store.sessions_dir().join("legacy000-0000-0000.jsonl");
        std::fs::write(
            &legacy_path,
            format!(
                "{}\n{}\n",
                r#"{"format":"shadow-session","version":13,"session_id":"legacy000-0000-0000","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m"}"#,
                r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"old"}}"#
            ),
        )
        .expect("legacy file writes");
        let with_legacy = store.session_summaries();
        assert_eq!(with_legacy.len(), 2, "legacy content file is listed");
        let legacy = with_legacy
            .iter()
            .find(|s| s.session_id == "legacy000-0000-0000")
            .expect("legacy entry");
        assert_eq!(legacy.raw_version, 13);
        assert!(
            !legacy.is_unclean_candidate(),
            "pre-v14 vintage is exempt from the unclean check"
        );
    }

    #[test]
    fn test_session_title_read_face_and_corrupt_file_skip() {
        // The generator's existence check reads the SAME resolution as the
        // list face; a corrupt file is an Err (the picker skips, the caller
        // decides) rather than a silent false-negative.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        assert!(
            store.session_title(&id).expect("reads").is_none(),
            "a fresh session has no title"
        );
        store
            .append_batch(&id, &[title_event(0, "Named", "user")])
            .expect("title appends");
        let title = store.session_title(&id).expect("reads").expect("named");
        assert_eq!((title.title.as_str(), title.source), ("Named", "user"));
        store
            .append_batch(&id, &[title_event(0, "Later Auto", "auto")])
            .expect("auto title appends");
        let still_user = store.session_title(&id).expect("reads").expect("named");
        assert_eq!(still_user.source, "user", "a later auto never demotes user");
        // session_title errors for an unknown id.
        assert!(
            matches!(
                store.session_title("nope"),
                Err(super::SessionError::NotFound { .. })
            ),
            "an unknown session id is a NotFound, not a silent None"
        );
        // A CORRUPT file is an Err too (review RO-8): the generator's read
        // face refuses it the same way the picker does — the test used to
        // claim this witness while only exercising the unknown-id arm.
        let broken = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&broken, &[title_event(0, "Temp", "user")])
            .expect("appends");
        let broken_path = store.sessions_dir().join(format!("{broken}.jsonl"));
        let content = std::fs::read_to_string(&broken_path).expect("reads");
        let mut poisoned = content;
        poisoned.push_str("{ definitely not json\n");
        poisoned.push_str(
            &serde_json::to_string(&title_event(0, "After", "user")).expect("serializes"),
        );
        poisoned.push('\n');
        std::fs::write(&broken_path, poisoned).expect("splices mid-file corruption");
        assert!(
            matches!(
                store.session_title(&broken),
                Err(super::SessionError::Corrupt { .. })
            ),
            "a corrupt file is a Corrupt Err, not a silent None"
        );
    }

    #[test]
    fn test_resume_torn_tail_line_skipped() {
        // The list face shares the torn-tail discipline: a crash-truncated
        // final line is excluded from the count instead of corrupting the
        // file for the picker.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "kept"))
            .expect("prompt appends");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        write!(file, r#"{{"seq":2,"ts":"2026"#).expect("torn tail writes");
        drop(file);
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "torn-tail file still lists");
        assert_eq!(summaries[0].event_count, 1, "torn tail excluded");
        assert_eq!(
            summaries[0].first_prompt.as_deref(),
            Some("kept"),
            "the complete prompt still reads"
        );
    }

    #[test]
    fn test_user_title_beats_auto_title() {
        // Contract 192 display precedence, asserted at the STORE face: a
        // user title wins over an auto title at ANY append position, and
        // the auto generator's existence check sees it.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[title_event(0, "Auto Name", "auto")])
            .expect("auto first");
        store
            .append_batch(&id, &[title_event(0, "hand name", "user")])
            .expect("user second");
        assert_eq!(
            store
                .session_title(&id)
                .expect("reads")
                .map(|title| (title.title, title.source)),
            Some(("hand name".to_owned(), TITLE_SOURCE_USER))
        );
    }

    #[test]
    fn test_picker_skips_oversized_files() {
        // Contract 192 + the 194 revision: an oversized file's CONTENT is
        // never read — the size gate runs before any content read, so the
        // picker opens without touching 512 MB, and the session lists as a
        // degraded row instead of vanishing (the 194 supersession).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "kept"))
            .expect("prompt appends");
        // Sparse-extend the REAL session past the gate: the size stamp
        // crosses it while the on-disk cost stays at one block, and the
        // header line stays a valid header. Write-mode (NOT append —
        // O_APPEND would ignore the seek) punches the hole.
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let mut file = OpenOptions::new().write(true).open(&path).expect("opens");
        file.seek(std::io::SeekFrom::Start(SESSION_SIZE_LIMIT + 1))
            .expect("seeks");
        file.write_all(b"x").expect("writes the tail byte");
        assert!(
            std::fs::metadata(&path).expect("metadata").len() > SESSION_SIZE_LIMIT,
            "the fixture really is oversized on its stamp"
        );
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "the oversized session still lists");
        assert_eq!(
            summaries[0].degraded,
            Some(SessionDegraded::Oversized),
            "the row degrades instead of vanishing"
        );
        assert!(
            !summaries[0].is_unclean_candidate(),
            "degraded rows never answer the unclean face"
        );
        assert!(
            store.load(&id).is_err(),
            "the strict load face still rejects the oversized file"
        );
    }

    #[test]
    fn test_resume_v13_session_migrates() {
        // Contract 192 robustness face: a pre-v14 file resumes through the
        // migration path — the header rides to CURRENT and `migrated`
        // records the applied steps, so the resume-side consumers gate on
        // raw_version (14 absent) exactly as the 190 discipline requires.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let legacy_path = store.sessions_dir().join("v13legacy-0000-0000.jsonl");
        std::fs::create_dir_all(store.sessions_dir()).expect("dir creates");
        std::fs::write(
            &legacy_path,
            format!(
                "{}\n{}\n",
                r#"{"format":"shadow-session","version":13,"session_id":"v13legacy-0000-0000","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m"}"#,
                r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"old conversation"}}"#
            ),
        )
        .expect("v13 file writes");
        let loaded = store.resume("v13legacy-0000-0000").expect("resumes");
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        // Contract 193 + the v16 (199) + v17 (204) rounds: the identity tail
        // now runs [14, 15, 16, 17] — the resume migration applies every
        // registered step up to the current version; the v15 checkpointing,
        // v16 partial-compaction and v17 lsp-diagnostics steps are all
        // header-identity.
        assert_eq!(
            loaded.migrated,
            vec![
                14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34,
                35, 36
            ],
            "exactly the v14..v36 steps apply (v33 rewrites the retired skill_tool_denied rows, v34..v36 are additive)"
        );
        assert_eq!(loaded.raw_version, 13, "the on-disk vintage is preserved");
        assert_eq!(loaded.events.len(), 1, "nothing dropped");
        // The resume-side consumers (title, unclean rule) exempt the
        // pre-v14 vintage: the close record IS v14 vocabulary.
        assert_eq!(
            shadow_protocol::EventKind::SessionClosed {
                reason: String::new()
            }
            .min_session_version(),
            14
        );
    }

    #[test]
    fn test_lsp_wire_v17_resume_of_v16_session() {
        // Contract 204: a v16 session JSONL (pre-LSP vocabulary — with the
        // injected-family events the era carried) loads through the
        // registered v17 identity step; the in-memory header rides to the
        // current version, the reminder-family events keep their semantics,
        // and the injected bodies replay byte-for-byte.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "a1b2c3d4-0000-4000-8000-000000000002";
        let header = format!(
            "{{\"format\":\"shadow-session\",\"version\":16,\"session_id\":\"{id}\",\"created_at\":\"2026-09-01T00:00:00Z\",\"parent_id\":null,\"model\":\"m\"}}"
        );
        let reminder = r#"{"seq":1,"ts":"2026-09-01T00:00:01Z","turn_id":"t1","kind":{"type":"todo_reminder_injected","content":"<system-reminder>todo: ship it</system-reminder>"}}"#;
        let recall = r#"{"seq":2,"ts":"2026-09-01T00:00:02Z","turn_id":"t1","kind":{"type":"memory_recall_injected","topics":["goals"],"content":"<system-reminder>recalled</system-reminder>"}}"#;
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        std::fs::create_dir_all(store.sessions_dir()).expect("sessions dir");
        std::fs::write(&path, format!("{header}\n{reminder}\n{recall}\n"))
            .expect("writes v16 fixture");

        let loaded = store.resume(id).expect("v16 session resumes");
        assert_eq!(loaded.raw_version, 16, "the on-disk vintage is preserved");
        assert_eq!(
            loaded.migrated,
            vec![
                17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36
            ],
            "exactly the v17 + v18 + v19 + v20 + v21 + v22 + v23 + v24 + v25 + v26 + v27 + v28 + v29 + v30 + v31 + v32 identity steps apply"
        );
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.events.len(), 2, "nothing dropped");
        // The old injection family keeps its semantics: both bodies are
        // reachable through the single accessor, byte-for-byte.
        let bodies: Vec<Option<&str>> = loaded
            .events
            .iter()
            .map(|event| event.kind.injected_reminder_text())
            .collect();
        assert_eq!(
            bodies,
            vec![
                Some("<system-reminder>todo: ship it</system-reminder>"),
                Some("<system-reminder>recalled</system-reminder>"),
            ],
            "the injected family replays byte-for-byte on the v17 reader"
        );
    }

    #[test]
    fn test_lsp_wire_v18_resume_of_v17_session() {
        // Contract 204's 2026-09-17 revision: a v17 session JSONL (the
        // diagnostics kind without the summary/preview pair) loads through
        // the registered v18 identity step; the in-memory header rides to
        // the current version, and the v17-shaped event deserializes with
        // both fields empty while the body replays byte-for-byte.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "a1b2c3d4-0000-4000-8000-000000000003";
        let header = format!(
            "{{\"format\":\"shadow-session\",\"version\":17,\"session_id\":\"{id}\",\"created_at\":\"2026-09-01T00:00:00Z\",\"parent_id\":null,\"model\":\"m\"}}"
        );
        let block = "<new-diagnostics>The following new diagnostic issues were detected:\n\n/src/a.rs:L1:1: [Error] boom (rustc)\n</new-diagnostics>";
        let event = format!(
            r#"{{"seq":1,"ts":"2026-09-01T00:00:01Z","turn_id":"t1","kind":{{"type":"lsp_diagnostics_injected","server":"rust","content":{}}}}}"#,
            serde_json::to_string(block).expect("serializes")
        );
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        std::fs::create_dir_all(store.sessions_dir()).expect("sessions dir");
        std::fs::write(&path, format!("{header}\n{event}\n")).expect("writes v17 fixture");

        let loaded = store.resume(id).expect("v17 session resumes");
        assert_eq!(loaded.raw_version, 17, "the on-disk vintage is preserved");
        assert_eq!(
            loaded.migrated,
            vec![
                18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36
            ],
            "exactly the v18 + v19 + v20 + v21 + v22 + v23 + v24 + v25 + v26 + v27 + v28 + v29 + v30 + v31 + v32 identity steps apply"
        );
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.events.len(), 1, "nothing dropped");
        match &loaded.events[0].kind {
            EventKind::LspDiagnosticsInjected {
                server,
                content,
                summary,
                preview,
            } => {
                assert_eq!(server, "rust");
                assert_eq!(content, block, "the body replays byte-for-byte");
                assert!(summary.is_empty(), "the v17 shape defaults empty");
                assert!(preview.is_empty(), "the v17 shape defaults empty");
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    #[test]
    fn test_lsp_diagnostics_export_redacts_summary_and_preview() {
        // Contract 204 revision / 049: the notice faces quote the same
        // block lines, so the export projection scrubs credential-shaped
        // lines from summary and preview exactly like the body.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let mut diagnostics_event = event(1, "ignored");
        diagnostics_event.kind = EventKind::LspDiagnosticsInjected {
            server: "rust".to_owned(),
            content: "api_key = sk-live-secret-value".to_owned(),
            summary: "see api_key = sk-live-secret-value".to_owned(),
            preview: vec!["/a.rs:L1:1: [Error] api_key = sk-live-secret-value".to_owned()],
        };
        store.append(&id, &diagnostics_event).expect("appends");
        let exported = store
            .export(&id, crate::ExportFormat::Jsonl)
            .expect("exports");
        assert!(
            !exported.contains("sk-live-secret-value"),
            "raw secret must not survive export on any carrier: {exported}"
        );
        assert!(
            exported.contains("lsp_diagnostics_injected"),
            "the event itself still exports"
        );
    }

    #[test]
    fn test_v14_session_migrates_to_v15() {
        // Contract 193: a v14 session file (pre-checkpointing vocabulary —
        // no file_checkpoint lines) loads through the registered identity
        // step; the migrated record contains 15, the in-memory header rides
        // to the current version, and the events are preserved verbatim.
        // Resume-side rewind coverage then rebuilds from the stream alone.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "a1b2c3d4-0000-4000-8000-000000000001";
        let header = format!(
            "{{\"format\":\"shadow-session\",\"version\":14,\"session_id\":\"{id}\",\"created_at\":\"2026-09-01T00:00:00Z\",\"parent_id\":null,\"model\":\"m\"}}"
        );
        let event = r#"{"seq":1,"ts":"2026-09-01T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hello"}}"#;
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        std::fs::create_dir_all(store.sessions_dir()).expect("sessions dir");
        std::fs::write(&path, format!("{header}\n{event}\n")).expect("writes v14 fixture");

        let loaded = store.resume(id).expect("v14 session resumes");
        assert_eq!(loaded.raw_version, 14, "the on-disk vintage is preserved");
        assert_eq!(
            loaded.migrated,
            vec![
                15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35,
                36
            ],
            "exactly the v15..v36 steps apply (v33 rewrites the retired skill_tool_denied rows, v34..v36 are additive)"
        );
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.events.len(), 1, "the event is preserved verbatim");
        assert_eq!(loaded.events[0].seq, 1);

        // Downgrade discipline face (the established protocol law): the
        // ON-DISK header stays 14 forever (append-only), so a v15
        // checkpoint appended to THIS file is omitted by the append gate —
        // a bounded recoverability loss, never a line an old reader would
        // reject. Sessions CREATED by a v15 binary carry the 15 header and
        // persist checkpoints normally.
        let checkpoint: shadow_protocol::Event = serde_json::from_str(
            r#"{"seq":2,"ts":"2026-09-01T00:00:02Z","turn_id":"t2","kind":{"type":"file_checkpoint","source":"turn","files":[]}}"#,
        )
        .expect("checkpoint parses");
        store
            .append_batch(id, std::slice::from_ref(&checkpoint))
            .expect("appends without error");
        let reloaded = store.resume(id).expect("resumes");
        assert!(
            !reloaded.events.iter().any(|event| matches!(
                event.kind,
                shadow_protocol::EventKind::FileCheckpoint { .. }
            )),
            "the pre-v15 file omits the new vocabulary (downgrade discipline)"
        );
    }

    /// Forges a sidecar facts file stamped to the session's CURRENT jsonl,
    /// with a hand-marked count — the probe that proves a reader adopted
    /// the cache instead of scanning the stream (contract 194).
    fn write_marker_facts(store: &SessionStore, session_id: &str, marker: u64) {
        let path = store.sessions_dir().join(format!("{session_id}.jsonl"));
        let stamp = SessionStore::file_stamp(&path).expect("the jsonl exists");
        let facts = FactsFile {
            event_count: marker,
            title: Some(super::FactsTitle {
                title: format!("forged {marker}"),
                source: TITLE_SOURCE_USER.to_owned(),
            }),
            first_prompt: None,
            closed: false,
            inherited_count: None,
            raw_version: 0,
            stamp: stamp.to_facts(),
        };
        std::fs::write(
            store.facts_path(session_id).expect("facts path"),
            serde_json::to_string(&facts).expect("facts serialize"),
        )
        .expect("writes the facts file");
    }

    #[test]
    fn test_session_summaries_adopt_facts_on_stamp_match() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "hello"))
            .expect("prompt appends");
        write_marker_facts(&store, &id, 99);
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "the session lists");
        assert_eq!(
            summaries[0].event_count, 99,
            "the stamped facts are adopted verbatim — no stream scan"
        );
        assert_eq!(
            summaries[0].title.as_ref().expect("forged title").title,
            "forged 99",
            "the title comes from the cache too"
        );
    }

    #[test]
    fn test_facts_writeback_stamp_precedes_scan() {
        // Third-party review 2026-10-05 (rollout N-1): the writeback stamp
        // describes what the scan READ, not the file after the scan — a
        // concurrent append between the two must NOT produce a sidecar
        // whose stamp matches the newer file (that sidecar would be
        // accepted as authoritative with stale contents). Structural
        // ordering: the stat call precedes read_list_facts in the source.
        let source = include_str!("store.rs");
        let flat: String = source.split_whitespace().collect();
        // Anchor INSIDE this one function: a file-wide first-find matched
        // needle-shaped code anywhere (the sabotage red-run proved the
        // guard could stay green while the bug was back).
        let body_start = flat
            .find("fnscan_facts_writeback(")
            .expect("the writeback fn exists");
        let body = &flat[body_start..];
        let stamp = body
            .find("letstamp=Self::file_stamp(path).unwrap_or_default();")
            .expect("the pre-scan stamp");
        let scan = body
            .find("letscanned=read_list_facts(session_id,path)?;")
            .expect("the scan call");
        let write = body
            .find("self.write_facts(session_id,&file)")
            .expect("the writeback");
        assert!(
            stamp < scan && scan < write,
            "stamp precedes scan precedes writeback"
        );
    }

    #[test]
    fn test_header_line_reader_is_bounded_structural() {
        // Batch-review fix (2026-10-05): through `session_summaries` the
        // error class is unobservable (a newline-free giant line hides the
        // row under the OLD unbounded reader too — it failed the header
        // JSON parse the same way), so the behavioral test above cannot
        // discriminate. This pin can: the reader must use `take` with the
        // header bound, INSIDE `read_header_line`.
        let source = include_str!("store.rs");
        let flat: String = source.split_whitespace().collect();
        let fn_start = flat
            .find("fnread_header_line(path:&Path)")
            .expect("the header reader exists");
        let fn_end = flat[fn_start..]
            .find("fnread_header_json")
            .expect("the next fn bounds the body");
        let body = &flat[fn_start..fn_start + fn_end];
        assert!(
            body.contains(".take(HEADER_LINE_MAX_BYTES)"),
            "the header reader is bounded by the take() cap"
        );
        assert!(
            !body.contains("read_to_string"),
            "the header reader never loads unbounded"
        );
    }

    #[test]
    fn test_header_line_bounded_on_newline_free_file() {
        // Third-party review 2026-10-05 (rollout N-3): a file with no
        // newline at all — one giant line — must not stream into the
        // header reader. The bounded reader errors as Corrupt instead of
        // loading the whole file.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // Overwrite the session file with a single line far past the
        // header bound.
        let path = root.join(&id).with_extension("jsonl");
        let giant = "x".repeat(2 * 1024 * 1024);
        std::fs::write(&path, giant).expect("writes the giant line");
        // The list face must not blow up reading it: the row degrades or
        // hides, bounded either way.
        let summaries = store.session_summaries();
        let row = summaries.iter().find(|s| s.session_id == id);
        assert!(
            row.is_none_or(|r| r.degraded.is_some()),
            "the newline-free file never lists as a healthy session: {row:?}"
        );
    }

    #[test]
    fn test_append_updates_facts_count_and_stamp() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "one"))
            .expect("prompt appends");
        store
            .append(&id, &prompt_event(2, "two"))
            .expect("prompt appends");
        let facts: FactsFile = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        )
        .expect("facts parse");
        assert_eq!(facts.event_count, 2, "the count tracks the appends");
        assert_eq!(
            facts.first_prompt.as_deref(),
            Some("one"),
            "the first prompt sticks"
        );
        let stamp = SessionStore::file_stamp(&store.sessions_dir().join(format!("{id}.jsonl")))
            .expect("jsonl stamp");
        assert_eq!(facts.stamp, stamp.to_facts(), "the stamp tracks the jsonl");
    }

    #[test]
    fn test_title_set_updates_facts() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "work"))
            .expect("prompt appends");
        store
            .append(&id, &title_event(2, "auto title", TITLE_SOURCE_AUTO))
            .expect("auto title appends");
        store
            .append(&id, &title_event(3, "user title", TITLE_SOURCE_USER))
            .expect("user title appends");
        let facts: FactsFile = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        )
        .expect("facts parse");
        let title = facts.title.expect("the title resolved");
        assert_eq!(title.title, "user title", "the user title wins");
        assert_eq!(title.source, TITLE_SOURCE_USER);
        assert!(!facts.closed, "a title is not a close");
    }

    #[test]
    fn test_session_closed_updates_facts() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "work"))
            .expect("prompt appends");
        store.append(&id, &closed_event(2)).expect("close appends");
        let facts: FactsFile = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        )
        .expect("facts parse");
        assert!(facts.closed, "the close record latches");
    }

    #[test]
    fn test_fork_writes_facts_with_inherited_count() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(
                &parent,
                &[
                    prompt_event(1, "a"),
                    prompt_event(2, "b"),
                    prompt_event(3, "c"),
                ],
            )
            .expect("appends");
        let child = store.fork(&parent, "m", Some(3)).expect("forks");
        let facts: FactsFile = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&child).expect("child facts path"))
                .expect("facts readable"),
        )
        .expect("facts parse");
        assert_eq!(facts.event_count, 0, "the child owns no events yet");
        assert_eq!(
            facts.inherited_count,
            Some(3),
            "the inherited prefix is stated at birth"
        );
    }

    #[test]
    fn test_fork_child_listed_without_full_chain_rebuild() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let grand = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let events: Vec<Event> = (1..=1000).map(|seq| prompt_event(seq, "filler")).collect();
        store.append_batch(&grand, &events).expect("appends");
        let child = store.fork(&grand, "m", Some(1000)).expect("forks");
        let grandchild = store.fork(&child, "m", Some(1000)).expect("forks");
        let summaries = store.session_summaries();
        let row = summaries
            .iter()
            .find(|summary| summary.session_id == grandchild)
            .expect("the zero-own grandchild lists");
        assert_eq!(
            row.event_count, 1000,
            "the display count reads the fork point — no chain rebuild"
        );
        assert_eq!(row.degraded, None, "the row is healthy");
        let child_row = summaries
            .iter()
            .find(|summary| summary.session_id == child)
            .expect("the child lists");
        assert_eq!(child_row.event_count, 1000);
    }

    #[test]
    fn test_missing_facts_triggers_rebuild_and_writeback() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event(1, "a"), prompt_event(2, "b")])
            .expect("appends");
        std::fs::remove_file(store.facts_path(&id).expect("facts path")).expect("removes");
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].event_count, 2, "the scan face fills the row");
        assert!(
            store.facts_path(&id).expect("facts path").exists(),
            "the facts file is written back (the lazy migration)"
        );
        let stamp = SessionStore::file_stamp(&store.sessions_dir().join(format!("{id}.jsonl")))
            .expect("jsonl stamp");
        let rebuilt: FactsFile = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        )
        .expect("facts parse");
        assert_eq!(
            rebuilt.stamp,
            stamp.to_facts(),
            "the writeback stamp is the POST-scan stat, not the walk-time one"
        );
    }

    #[test]
    fn test_stale_stamp_falls_back_to_full_scan() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append_batch(&id, &[prompt_event(1, "a"), prompt_event(2, "b")])
            .expect("appends");
        // Forge facts with a zero stamp: stale by construction, whatever
        // the jsonl's mtime granularity.
        let stale = FactsFile {
            event_count: 1,
            title: None,
            first_prompt: None,
            closed: false,
            inherited_count: None,
            raw_version: 0,
            stamp: FactsStamp {
                jsonl_len: 0,
                mtime_secs: 0,
                mtime_nanos: 0,
            },
        };
        std::fs::write(
            store.facts_path(&id).expect("facts path"),
            serde_json::to_string(&stale).expect("facts serialize"),
        )
        .expect("writes");
        let summaries = store.session_summaries();
        assert_eq!(
            summaries[0].event_count, 2,
            "the stale cache is ignored, the stream wins"
        );
        let rebuilt: FactsFile = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        )
        .expect("facts parse");
        assert_eq!(rebuilt.event_count, 2, "the cache is rebuilt");
        assert_ne!(
            rebuilt.stamp, stale.stamp,
            "the rebuilt stamp tracks the jsonl"
        );
    }

    #[test]
    fn test_corrupt_facts_falls_back_to_full_scan() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "hello"))
            .expect("prompt appends");
        std::fs::write(store.facts_path(&id).expect("facts path"), "not json")
            .expect("writes garbage");
        let summaries = store.session_summaries();
        assert_eq!(
            summaries.len(),
            1,
            "the corrupt cache never crashes the list"
        );
        assert_eq!(summaries[0].event_count, 1);
        let rebuilt: Result<FactsFile, _> = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        );
        assert!(rebuilt.is_ok(), "the cache is rebuilt as valid JSON");
    }

    #[test]
    fn test_oversized_session_degraded_row() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "kept"))
            .expect("prompt appends");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let mut file = OpenOptions::new().write(true).open(&path).expect("opens");
        file.seek(std::io::SeekFrom::Start(SESSION_SIZE_LIMIT + 1))
            .expect("seeks");
        file.write_all(b"x").expect("writes the tail byte");
        let summaries = store.session_summaries();
        assert_eq!(summaries.len(), 1, "the oversized session still lists");
        let row = &summaries[0];
        assert_eq!(row.degraded, Some(SessionDegraded::Oversized));
        assert_eq!(row.event_count, 0, "no content facts are read");
        assert_eq!(row.title, None);
        assert_eq!(row.first_prompt, None);
        assert!(!row.closed);
        assert!(
            row.size > SESSION_SIZE_LIMIT,
            "the row carries the oversized stamp"
        );
        assert!(
            !row.is_unclean_candidate(),
            "the unclean face skips degraded rows"
        );
        assert!(
            store.session_event_count(&id).is_err(),
            "the strict count face still rejects the oversized file"
        );
    }

    #[test]
    fn test_oversized_file_strict_faces_refuse_even_when_cache_stamped() {
        // Contract 194 review fix: the append that CROSSES the limit leaves
        // the cache stamped at the oversized length — the strict faces must
        // still answer TooLarge, never an `Ok` read off that cache (the
        // size gate rides the cache lookup, not just the scan fallback).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "grew past the gate"))
            .expect("prompt appends");
        let path = store.sessions_dir().join(format!("{id}.jsonl"));
        let mut file = OpenOptions::new().write(true).open(&path).expect("opens");
        file.seek(std::io::SeekFrom::Start(SESSION_SIZE_LIMIT + 1))
            .expect("seeks");
        file.write_all(b"x").expect("writes the tail byte");
        // Stamp the cache to the NOW-oversized jsonl: exactly the state the
        // crossing append leaves behind.
        write_marker_facts(&store, &id, 99);
        assert!(
            store.session_event_count(&id).is_err(),
            "the strict count face refuses the stamped-oversized file"
        );
        assert!(
            store.session_last_seq(&id).is_err(),
            "the strict last-seq face refuses the stamped-oversized file"
        );
        assert!(
            matches!(store.session_title(&id), Ok(None)),
            "the title face is a display face: oversized reads untitled, not an error"
        );
    }

    #[test]
    fn test_corrupt_session_degraded_row() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let broken = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&broken, &prompt_event(1, "good line"))
            .expect("prompt appends");
        let healthy = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&healthy, &prompt_event(1, "other session"))
            .expect("prompt appends");
        // Splice an unparseable line AFTER a valid event (a mid-file
        // corruption, not a torn tail): the scan face must call the file
        // corrupt while the rest of the walk continues.
        let path = store.sessions_dir().join(format!("{broken}.jsonl"));
        let content = std::fs::read_to_string(&path).expect("reads");
        let mut lines: Vec<String> = content.lines().map(str::to_owned).collect();
        lines.insert(2, "not an event line".to_owned());
        std::fs::write(&path, lines.join("\n") + "\n").expect("writes the corrupted file");
        let summaries = store.session_summaries();
        let row = summaries
            .iter()
            .find(|summary| summary.session_id == broken)
            .expect("the corrupt session still lists");
        assert_eq!(row.degraded, Some(SessionDegraded::Corrupt));
        let healthy_row = summaries
            .iter()
            .find(|summary| summary.session_id == healthy)
            .expect("the healthy session lists");
        assert_eq!(healthy_row.degraded, None, "the walk is not interrupted");
        assert_eq!(healthy_row.event_count, 1);
    }

    #[test]
    fn test_append_succeeds_when_facts_unwritable() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "one"))
            .expect("prompt appends");
        // Occupy the facts path with a DIRECTORY: every facts write fails
        // while the jsonl stays writable.
        let facts_path = store.facts_path(&id).expect("facts path");
        std::fs::remove_file(&facts_path).expect("removes the facts file");
        std::fs::create_dir(&facts_path).expect("occupies the path");
        store
            .append(&id, &prompt_event(2, "two"))
            .expect("the append never blocks on the cache");
        assert_eq!(
            store.session_event_count(&id).expect("count"),
            2,
            "the jsonl holds both events"
        );
        let tmp_residue: Vec<_> = std::fs::read_dir(store.sessions_dir())
            .expect("dir")
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(tmp_residue.is_empty(), "no temp file survives");
    }

    #[test]
    fn test_sweep_non_file_session_name_skips_consistently() {
        // Batch 4c2 (third-party review FH-11): a DIRECTORY squatting on a
        // session `.jsonl` name counted as a would-delete on the dry run
        // and a skip on the wet run — the faces disagreed. Both now count a
        // skip. The subagent-tree directory of a live session stays
        // uncounted (legitimate layout).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store.append(&id, &prompt_event(1, "hi")).expect("appends");
        backdate(&store.session_path(&id).expect("path"), 40);
        // A squatter on a session name — freshly created, so the zero
        // retention makes it a stale candidate without needing a directory
        // backdate (a directory cannot be re-stamped through the helper's
        // write-open face).
        let squatter = store
            .sessions_dir()
            .join("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl");
        std::fs::create_dir_all(&squatter).expect("squatting dir");
        let dry = store.sweep_expired_sessions(Duration::ZERO, SystemTime::now(), None, false);
        assert!(
            !dry.deleted
                .contains(&"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_owned()),
            "the dry run does not claim the squatter: {dry:?}"
        );
        assert_eq!(dry.skipped, 1, "the dry run counts a skip: {dry:?}");
        let wet = store.sweep_expired_sessions(Duration::ZERO, SystemTime::now(), None, true);
        assert_eq!(wet.skipped, 1, "the wet run counts the same skip: {wet:?}");
        assert!(squatter.exists(), "the squatter cannot be file-removed");
    }

    #[test]
    fn test_sweep_removes_crash_tmp_residue() {
        // Batch 4c2 (third-party review rollout N-4): `atomic::write_file`'s
        // staging sibling (`{name}.tmp.{pid}-{seq}`) orphaned by a killed
        // process sat outside the `.jsonl`-only listing forever — one file
        // per crash, growing without bound. Past the retention cutoff it
        // cannot belong to a live writer, so the sweep removes it (counted
        // in `residue_removed`, apart from `deleted` — it is not a
        // session); dry-run counts without removing.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "one"))
            .expect("prompt appends");
        let residue = store.sessions_dir().join(format!("{id}.jsonl.tmp.999-0"));
        std::fs::write(&residue, b"partial").expect("seeds residue");
        let now = std::time::SystemTime::now();
        let dry = store.sweep_expired_sessions(Duration::ZERO, now, None, false);
        assert_eq!(dry.residue_removed, 1, "counted on the dry run");
        assert!(residue.exists(), "the dry run removes nothing");
        let report = store.sweep_expired_sessions(Duration::ZERO, now, None, true);
        assert_eq!(report.residue_removed, 1, "counted on the commit run");
        assert!(!residue.exists(), "the staging orphan is swept");
    }

    #[test]
    fn test_facts_write_leaves_no_temp_file() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "hello"))
            .expect("prompt appends");
        std::fs::remove_file(store.facts_path(&id).expect("facts path")).expect("removes");
        let _ = store.session_summaries();
        let tmp_residue: Vec<_> = std::fs::read_dir(store.sessions_dir())
            .expect("dir")
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(tmp_residue.is_empty(), "the atomic swap cleans up");
        let facts: Result<FactsFile, _> = serde_json::from_str(
            &std::fs::read_to_string(store.facts_path(&id).expect("facts path"))
                .expect("facts readable"),
        );
        assert!(facts.is_ok(), "the rebuilt facts are complete JSON");
    }

    #[test]
    fn test_single_session_queries_read_facts() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        store
            .append(&id, &prompt_event(1, "hello"))
            .expect("prompt appends");
        write_marker_facts(&store, &id, 99);
        assert_eq!(
            store.session_event_count(&id).expect("count"),
            99,
            "the count comes from the stamped cache"
        );
        let title = store.session_title(&id).expect("title").expect("titled");
        assert_eq!(title.title, "forged 99", "the title comes from the cache");
        assert_eq!(title.source, TITLE_SOURCE_USER);
    }

    #[test]
    fn test_partial_wire_v16_persists_and_migrates() {
        // Contract 199: mode/from and mode/up_to events persist and read
        // back whole; a v15 line without the fields reads through the
        // serde defaults as the full mode, and the v15→v16 migration step
        // is header-identity.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let from_event = Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "compact-1".to_owned(),
            kind: EventKind::Compaction {
                reason: "manual".to_owned(),
                strategy: "full".to_owned(),
                tokens_before: 500,
                tokens_after: 120,
                summary: Some("kept prefix + tail summary".to_owned()),
                mode: Some("from".to_owned()),
                pivot_seq: Some(37),
                cleared: None,
            },
            origin: None,
        };
        let up_to_event = Event {
            seq: 2,
            ts: chrono::Utc::now(),
            turn_id: "compact-1".to_owned(),
            kind: EventKind::Compaction {
                reason: "manual".to_owned(),
                strategy: "full".to_owned(),
                tokens_before: 500,
                tokens_after: 120,
                summary: Some("head summary + kept tail".to_owned()),
                mode: Some("up_to".to_owned()),
                pivot_seq: Some(41),
                cleared: None,
            },
            origin: None,
        };
        store.append(&id, &from_event).expect("appends from");
        store.append(&id, &up_to_event).expect("appends up_to");
        let loaded = store.load(&id).expect("loads");
        assert_eq!(loaded.events.len(), 2);
        assert_eq!(loaded.events[0].kind.compaction_mode(), "from");
        assert_eq!(loaded.events[0].kind.compaction_pivot_seq(), Some(37));
        assert_eq!(loaded.events[1].kind.compaction_mode(), "up_to");
        assert_eq!(loaded.events[1].kind.compaction_pivot_seq(), Some(41));

        // A v15 file (no mode/pivot keys) migrates and reads as full.
        let legacy_id = "b2c3d4e5-0000-4000-8000-000000000002";
        let header = format!(
            "{{\"format\":\"shadow-session\",\"version\":15,\"session_id\":\"{legacy_id}\",\"created_at\":\"2026-09-01T00:00:00Z\",\"parent_id\":null,\"model\":\"m\"}}"
        );
        let line = r#"{"seq":1,"ts":"2026-09-01T00:00:01Z","turn_id":"compact-1","kind":{"type":"compaction","reason":"manual","strategy":"full","tokens_before":100,"tokens_after":20,"summary":"old"}}"#;
        let path = store.sessions_dir().join(format!("{legacy_id}.jsonl"));
        std::fs::create_dir_all(store.sessions_dir()).expect("sessions dir");
        std::fs::write(&path, format!("{header}\n{line}\n")).expect("writes v15 fixture");
        let legacy = store.resume(legacy_id).expect("v15 resumes");
        assert_eq!(legacy.raw_version, 15);
        assert!(
            legacy.migrated.contains(&16),
            "the v16 identity step applies: {:?}",
            legacy.migrated
        );
        assert_eq!(legacy.events[0].kind.compaction_mode(), "full");
        assert_eq!(legacy.events[0].kind.compaction_pivot_seq(), None);
    }

    // --- Contract 205: the session header carries the startup profile -----

    #[test]
    fn test_minimal_session_header_records_profile() {
        // A Minimal-profile create persists the wire word on the header
        // line, and a resume reads it back unchanged.
        let (dir, _guard) = temp_root();
        let store = SessionStore::new(dir);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("creates");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(
            loaded.header.startup_profile,
            shadow_protocol::StartupProfile::Minimal,
            "the header records the minimal profile"
        );
    }

    #[test]
    fn test_resume_legacy_session_without_profile_field_is_full() {
        // A pre-v19 header has NO startup_profile key: the serde-default
        // direction reads it as Full and the session replays unchanged.
        let (dir, _guard) = temp_root();
        let store = SessionStore::new(dir.clone());
        let legacy = serde_json::json!({
            "format": "shadow-session",
            "version": 18,
            "session_id": "legacy-1",
            "created_at": "2026-01-01T00:00:00Z",
            "parent_id": null,
            "model": "m"
        })
        .to_string();
        let event = r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hi"}}"#;
        let sessions = dir.join("sessions");
        std::fs::create_dir_all(&sessions).expect("sessions dir creates");
        std::fs::write(
            sessions.join("legacy-1.jsonl"),
            format!("{legacy}\n{event}\n"),
        )
        .expect("legacy file writes");
        let loaded = store.resume("legacy-1").expect("legacy session resumes");
        assert_eq!(
            loaded.header.startup_profile,
            shadow_protocol::StartupProfile::Full,
            "a header without the field resumes as Full"
        );
        assert_eq!(loaded.events.len(), 1, "the legacy session replays");
    }

    #[test]
    fn test_fork_at_zero_inherits_profile() {
        // The store owns the inheritance invariant: a fork of a Minimal
        // session (fork-at-zero = the /clear //reset //new face; rewind
        // branches ride the same call) records Minimal on the child.
        let (dir, _guard) = temp_root();
        let store = SessionStore::new(dir);
        let parent = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("creates");
        store
            .append_batch(
                &parent,
                &[shadow_protocol::Event {
                    seq: 1,
                    ts: chrono::Utc::now(),
                    turn_id: "t1".to_owned(),
                    kind: shadow_protocol::EventKind::UserPrompt {
                        text: "hi".to_owned(),
                        display_text: String::new(),
                        ide_summary: String::new(),
                        images: Vec::new(),
                    },
                    origin: None,
                }],
            )
            .expect("appends");
        let child = store.fork(&parent, "m", Some(0)).expect("forks");
        let loaded = store.resume(&child).expect("child resumes");
        assert_eq!(
            loaded.header.startup_profile,
            shadow_protocol::StartupProfile::Minimal,
            "the fork inherits the parent profile"
        );
        assert_eq!(loaded.header.parent_id, Some(parent));
    }

    #[test]
    fn test_fork_refuses_corrupt_parent_profile_loudly() {
        // The fork face parses the parent header through the SAME strict
        // parser resume uses: a profile word serde cannot classify is a
        // loud Corrupt, never a silently-Full child of a parent the resume
        // face itself would refuse.
        let (dir, _guard) = temp_root();
        let store = SessionStore::new(dir);
        let parent = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("creates");
        let path = store.session_path(&parent).expect("path");
        let raw = std::fs::read_to_string(&path).expect("header reads");
        let doctored = raw.replacen(
            "\"startup_profile\":\"minimal\"",
            "\"startup_profile\":\"minmal\"",
            1,
        );
        assert_ne!(raw, doctored, "the doctoring must hit the profile word");
        std::fs::write(&path, doctored).expect("header writes");
        assert!(
            matches!(
                store.fork(&parent, "m", Some(0)),
                Err(SessionError::Corrupt { .. })
            ),
            "a corrupt profile word fails the fork loudly"
        );
    }

    #[test]
    fn test_header_reads_only_the_header_line() {
        // Contract 206 fix: the header-only read serves the run-mode resume
        // profile fold — the SAME typed header resume parses (the fork's
        // inherited profile rides through), a missing id is a loud NotFound,
        // and a corrupt profile word fails Corrupt exactly like the strict
        // resume parse (no lenient second vocabulary).
        let (dir, _guard) = temp_root();
        let store = SessionStore::new(dir);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("creates");
        let header = store.header(&id).expect("header reads");
        assert_eq!(
            header.startup_profile,
            shadow_protocol::StartupProfile::Minimal,
            "the typed header carries the creation profile"
        );
        assert_eq!(header.model, "m");
        assert!(
            matches!(
                store.header("no-such-session"),
                Err(SessionError::Io { .. })
            ),
            "a missing file fails the open, not the resume-face NotFound"
        );
        let path = store.session_path(&id).expect("path");
        let raw = std::fs::read_to_string(&path).expect("header reads");
        let doctored = raw.replacen(
            "\"startup_profile\":\"minimal\"",
            "\"startup_profile\":\"minmal\"",
            1,
        );
        assert_ne!(raw, doctored, "the doctoring must hit the profile word");
        std::fs::write(&path, doctored).expect("header writes");
        assert!(
            matches!(store.header(&id), Err(SessionError::Corrupt { .. })),
            "a corrupt profile word fails the header read loudly"
        );
    }

    #[test]
    fn test_fork_of_legacy_parent_without_profile_key_is_full() {
        // A pre-v19 parent header carries NO startup_profile key: the
        // strict parser's serde default reads it as Full and the child
        // records Full — the same default-fill the resume face applies.
        let (dir, _guard) = temp_root();
        let store = SessionStore::new(dir);
        let parent = store
            .create("m", shadow_protocol::StartupProfile::Minimal)
            .expect("creates");
        store.append(&parent, &event(1, "warm")).expect("appends");
        let path = store.session_path(&parent).expect("path");
        let raw = std::fs::read_to_string(&path).expect("header reads");
        let legacy = raw.replacen(",\"startup_profile\":\"minimal\"", "", 1);
        assert_ne!(raw, legacy, "the strip must hit the profile key");
        std::fs::write(&path, legacy).expect("header writes");
        let child = store.fork(&parent, "m", Some(1)).expect("forks");
        let loaded = store.resume(&child).expect("child resumes");
        assert_eq!(
            loaded.header.startup_profile,
            shadow_protocol::StartupProfile::Full,
            "a keyless parent header forks as Full"
        );
    }
    #[test]
    fn test_referenced_mark_skips_sessions_older_than_oldest_blob() {
        // FH-6 (2026-10-05 批3c修订): a session file whose mtime predates the
        // mark floor cannot reference any on-disk blob (a blob is written
        // before the append that references it, and filesystem mtimes floor to
        // the same granularity) — its scan costs a stat, not a read+parse, and
        // the referenced-set EQUIVALENCE for reachable sessions is unchanged.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let old = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates old");
        store
            .append(&old, &checkpoint_line_with_hash(1, "src/old.rs", "aa"))
            .expect("checkpoint");
        let young = store
            .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
            .expect("creates young");
        store
            .append(&young, &checkpoint_line_with_hash(1, "src/new.rs", "bb"))
            .expect("checkpoint");
        backdate(&store.sessions_dir().join(session_file_name(&old)), 1);
        // The floor sits between the two files' mtimes.
        let floor = SystemTime::now() - Duration::from_hours(12);
        let floored =
            store.checkpoint_referenced_hashes(&std::collections::HashSet::new(), Some(floor));
        assert!(
            !floored.contains("aa") && floored.contains("bb"),
            "the pre-floor session is skipped, the reachable one is marked: {floored:?}"
        );
        let full = store.checkpoint_referenced_hashes(&std::collections::HashSet::new(), None);
        assert!(
            full.contains("aa") && full.contains("bb"),
            "no floor scans everything: {full:?}"
        );
    }

    /// A prompt event (never merged by the contract-155 delta projection, so
    /// one append is exactly one file line — the window tests count lines).
    fn window_prompt(text: &str) -> Event {
        Event {
            seq: 0,
            ts: Utc::now(),
            turn_id: "turn-window".to_owned(),
            kind: EventKind::UserPrompt {
                text: text.to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        }
    }

    /// Appends `count` prompts and returns the store's session id.
    fn window_session(root: &Path, count: usize) -> (SessionStore, String) {
        let store = SessionStore::new(root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        for index in 0..count {
            store
                .append(&id, &window_prompt(&format!("prompt-{index}")))
                .expect("appends");
        }
        (store, id)
    }

    #[test]
    fn test_load_window_tail_returns_the_newest_events() {
        // First paint: the history face wants where the session ENDED, not
        // where it began — the tail window is the only useful default.
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 10);
        let window = store
            .load_window(&id, WindowAnchor::Tail, 3)
            .expect("reads the tail");
        let seqs: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![8, 9, 10]);
        assert_eq!(window.first_seq, Some(8));
        assert_eq!(window.last_seq, Some(10));
        assert!(window.has_more_before, "seven older events are outside");
        assert!(!window.has_more_after, "the tail has nothing newer");
    }

    #[test]
    fn test_load_window_before_pages_up_without_gaps() {
        // Paging up keeps the NEWEST events below the anchor, so two pages
        // tile the stream contiguously — a rolling eviction from the wrong
        // end would drop the events adjacent to the anchor and page around
        // a hole.
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 10);
        let window = store
            .load_window(&id, WindowAnchor::Before(8), 3)
            .expect("pages up");
        let seqs: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![5, 6, 7]);
        assert!(window.has_more_before);
        assert!(window.has_more_after, "8..10 sit above the anchor");
    }

    #[test]
    fn test_load_window_after_tops_up_from_the_anchor() {
        // Topping up must keep the OLDEST events above the anchor: the
        // caller advances its own anchor to the window's last seq, so a
        // newest-window here would re-deliver the same tail forever and
        // never reach the events in between.
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 10);
        let window = store
            .load_window(&id, WindowAnchor::After(2), 3)
            .expect("tops up");
        let seqs: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![3, 4, 5]);
        assert!(window.has_more_before, "1..2 sit below the anchor");
        assert!(window.has_more_after, "6..10 are past this page");
    }

    #[test]
    fn test_load_window_of_a_header_only_session_is_empty() {
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 0);
        let window = store
            .load_window(&id, WindowAnchor::Tail, 10)
            .expect("reads an empty stream");
        assert!(window.events.is_empty());
        assert_eq!(window.first_seq, None);
        assert_eq!(window.last_seq, None);
        assert!(!window.has_more_before);
        assert!(!window.has_more_after);
    }

    #[test]
    fn test_load_window_rejects_unknown_and_invalid_ids() {
        // The path escape rule is the store's, not the transport's: the same
        // `validate_session_id` guards `session_path` here, so a traversal
        // attempt never reaches the filesystem.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let err = store
            .load_window("../../etc/passwd", WindowAnchor::Tail, 10)
            .expect_err("a traversal-shaped id is refused");
        assert!(
            matches!(err, SessionError::SessionIdInvalid { .. }),
            "{err:?}"
        );
        let err = store
            .load_window(
                "0198c0de-0000-7000-8000-0000000000ee",
                WindowAnchor::Tail,
                10,
            )
            .expect_err("an unknown id is refused");
        assert!(matches!(err, SessionError::NotFound { .. }), "{err:?}");
    }

    #[test]
    fn test_load_window_trims_a_torn_tail() {
        // Contract 052: a crash mid-append leaves a partial JSON tail with no
        // closing newline. The window face must trim it exactly like
        // `read_session`, not report the whole session as corrupt.
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 3);
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        file.write_all(
            b"{\"seq\":4,\"ts\":\"2026-01-01T00:00:00Z\",\"turn_id\":\"t\",\"type\":\"user_pro",
        )
        .expect("writes a torn tail");
        drop(file);
        let window = store
            .load_window(&id, WindowAnchor::Tail, 2)
            .expect("the torn tail is trimmed");
        let seqs: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![2, 3]);
    }

    #[test]
    fn test_load_window_rejects_a_too_new_version() {
        // The version gate must run BEFORE the window read produces events:
        // a file this binary cannot understand must surface as its own fact
        // (contract 046/190), never as `Corrupt` or as silently wrong events.
        use shadow_protocol::CURRENT_SESSION_VERSION;
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-0000000000ed";
        let path = store.session_path(id).expect("path");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        std::fs::write(
            &path,
            format!(
                "{{\"version\":{},\"session_id\":\"{id}\"}}\n",
                CURRENT_SESSION_VERSION + 1
            ),
        )
        .expect("writes a too-new header");
        let err = store
            .load_window(id, WindowAnchor::Tail, 10)
            .expect_err("a newer schema is refused");
        assert!(matches!(err, SessionError::VersionTooNew { .. }), "{err:?}");
    }

    /// Appends `count` prompts whose lines vary in length, so a reverse chunk
    /// boundary (64 KiB) lands inside a line rather than between two.
    fn window_bulky_session(root: &Path, count: usize) -> (SessionStore, String) {
        window_sized_session(root, count, 200)
    }

    /// The same fixture with a chosen per-line pad: the size-sensitive
    /// witnesses pick it, the rest use [`window_bulky_session`]'s default.
    fn window_sized_session(root: &Path, count: usize, pad: usize) -> (SessionStore, String) {
        let store = SessionStore::new(root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        // One batch: this fixture is a file SHAPE, and a thousand individual
        // appends would each read the 256 KiB tail window for no extra
        // coverage — that IO is what the sibling rchar budget measures.
        let batch: Vec<Event> = (0..count)
            .map(|index| {
                let text = format!("bulk-{index}-{}", "x".repeat(pad + index % 90));
                let mut event = window_prompt(&text);
                event.seq = u64::try_from(index + 1).expect("small");
                event
            })
            .collect();
        store.append_batch(&id, &batch).expect("bulk appends");
        (store, id)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_load_window_tail_reads_only_the_tail() {
        // The optimization's OWN witness: a tail page must cost the page, not
        // the file. Answering correctly is not the property — a whole-prefix
        // read answers correctly too — so the measured quantity is the bytes
        // read (rchar counts page-cache hits, so the answer cannot hide behind
        // the cache). The lock serializes against the sibling rchar budget
        // probes: rchar is process-wide.
        let _serial = shadow_protocol::lock::lock(&RCHAR_PROBE_LOCK);
        let (root, _guard) = temp_root();
        let (store, id) = window_bulky_session(&root, 1200);
        let path = store.session_path(&id).expect("path");
        let size = std::fs::metadata(&path).expect("metadata").len();
        assert!(
            size > 4 * super::REVERSE_CHUNK_BYTES,
            "the fixture must span several reverse chunks, got {size} bytes"
        );
        let before = read_proc_rchar();
        let window = store
            .load_window(&id, WindowAnchor::Tail, 5)
            .expect("the tail page reads");
        let read = read_proc_rchar() - before;
        let seqs: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![1196, 1197, 1198, 1199, 1200], "{window:?}");
        // Two chunks cover the five 200-300 byte lines plus the one boundary
        // line that proves `has_more_before`; anything near `size` means the
        // scan walked the prefix (the mutation this test exists to catch).
        let budget = 2 * super::REVERSE_CHUNK_BYTES + super::REVERSE_CHUNK_BYTES / 2;
        assert!(
            read <= budget,
            "a tail page read {read} bytes of a {size}-byte file, over the \
             {budget}-byte budget — the scan walked the prefix instead of \
             the tail"
        );
    }

    #[test]
    fn test_load_window_pages_around_damage_it_never_walks() {
        // The consequence of the backward walk: a damaged line far above a
        // tail page is invisible to that page and visible to the page-up that
        // reaches it (operator decision 2026-11-04). Takes the rchar lock: it
        // reads and writes megabytes, and rchar is process-wide.
        let _serial = shadow_protocol::lock::lock(&RCHAR_PROBE_LOCK);
        let (root, _guard) = temp_root();
        let (store, id) = window_bulky_session(&root, 1200);
        let path = store.session_path(&id).expect("path");
        // Splice a damaged line between event 1000 and 1001 by byte offset:
        // the store is not touched afterwards, so the seqs stay dense.
        let bytes = std::fs::read(&path).expect("reads");
        let mut insert_at = 0;
        let mut newlines = 0;
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                newlines += 1;
                if newlines == 600 {
                    insert_at = index + 1;
                    break;
                }
            }
        }
        assert!(insert_at > 0, "the fixture has the line to splice at");
        let mut spliced = Vec::with_capacity(bytes.len() + 20);
        spliced.extend_from_slice(&bytes[..insert_at]);
        spliced.extend_from_slice(b"{\"broken\": true}\n");
        spliced.extend_from_slice(&bytes[insert_at..]);
        std::fs::write(&path, &spliced).expect("writes the damaged line");

        let window = store
            .load_window(&id, WindowAnchor::Tail, 5)
            .expect("the tail page never walks back to the damage");
        let seqs: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![1196, 1197, 1198, 1199, 1200], "{window:?}");
        assert!(window.has_more_before);
        assert!(window.has_more_before);
        assert!(!window.has_more_after);

        // A page far above the damage still reads correctly across chunk
        // boundaries: forward and backward reads must agree on the contents.
        let deep = store
            .load_window(&id, WindowAnchor::Before(1100), 5)
            .expect("a page above the damage reads");
        let deep_seqs: Vec<u64> = deep.events.iter().map(|event| event.seq).collect();
        assert_eq!(deep_seqs, vec![1095, 1096, 1097, 1098, 1099]);
        let last = deep.events.last().expect("the page is not empty");
        let shadow_protocol::EventKind::UserPrompt { text, .. } = &last.kind else {
            panic!("the page hands out the prompt it read: {:?}", last.kind);
        };
        assert!(
            text.starts_with("bulk-1098-"),
            "the backward page reads the line its seq names: {text:?}"
        );

        // Paging up walks into the damage rather than around it: the page that
        // spans it fails, the operator sees which page, and nothing is
        // silently missing from the timeline. Pages of 200 keep the fixture's
        // read volume small enough for the sibling read-budget witnesses.
        let mut cursor = window.first_seq.expect("the page has a head");
        let mut pages = 0_u32;
        let error = loop {
            pages += 1;
            assert!(pages < 50, "paging reaches the damage");
            match store.load_window(&id, WindowAnchor::Before(cursor), 200) {
                Ok(page) => {
                    cursor = page.first_seq.expect("a page above the damage has a head");
                }
                Err(error) => break error,
            }
        };
        assert!(pages > 1, "the damage sits below the first page");
        assert!(
            matches!(error, SessionError::Corrupt { .. }),
            "the page that meets the damaged line reports it: {error:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_load_window_after_reads_only_the_neighbourhood() {
        // Top-up used to walk the prefix because the anchor named a seq and
        // the file carries no index. `seq` grows with offset, so the offset is
        // findable by bisection: about log2(size) probes instead of the whole
        // stream. Measured in bytes read (rchar counts page-cache hits), the
        // same口径 as the tail witness.
        let _serial = shadow_protocol::lock::lock(&RCHAR_PROBE_LOCK);
        let (root, _guard) = temp_root();
        let (store, id) = window_sized_session(&root, 4000, 900);
        let path = store.session_path(&id).expect("path");
        let size = std::fs::metadata(&path).expect("metadata").len();
        assert!(size > 3 * 1024 * 1024, "fixture is large: {size} bytes");
        let before = read_proc_rchar();
        let page = store
            .load_window(&id, WindowAnchor::After(1000), 5)
            .expect("the located page reads");
        let read = read_proc_rchar() - before;
        let seqs: Vec<u64> = page.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![1001, 1002, 1003, 1004, 1005], "{page:?}");
        assert!(page.has_more_before, "events 1..1000 sit below the page");
        assert!(page.has_more_after, "events 1006.. sit above it");
        // ~12 probes x a couple of ~1.2 KB lines; the whole-file scan would
        // read every byte of a 4 MB+ stream.
        let budget = 512 * 1024;
        assert!(
            read <= budget,
            "a top-up page read {read} bytes of a {size}-byte file, over the \
             {budget}-byte budget — the scan walked the prefix instead of \
             bisecting"
        );

        // Small file, anchor near the end: the located path must still answer
        // exactly what the linear definition says.
        let (small_root, _small_guard) = temp_root();
        let (small, small_id) = window_session(&small_root, 10);
        let page = small
            .load_window(&small_id, WindowAnchor::After(3), 5)
            .expect("tops up");
        let seqs: Vec<u64> = page.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![4, 5, 6, 7, 8], "{page:?}");
    }

    #[test]
    fn test_probe_line_classifies_damaged_and_oversized_lines() {
        // The bisection rests on "seq grows with offset". A terminated line
        // with no `seq` breaks that premise, and a line past the probe bound
        // cannot be classified cheaply — both MUST be reported as
        // unclassifiable so the caller hands the read to the linear scan
        // instead of ranking on a hole. This pins that classification
        // directly; the page-level consequence is the sibling test below.
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 3);
        let path = store.session_path(&id).expect("path");
        let mut file = std::fs::File::open(&path).expect("opens");
        let len = std::fs::metadata(&path).expect("meta").len();
        // A healthy byte offset classifies as an event with its seq.
        let header_end = super::header_end_offset(&path).expect("header end");
        match super::probe_line_at(&path, &mut file, header_end, len).expect("probes") {
            super::ProbeLine::Event { seq, .. } => assert_eq!(seq, 1),
            other => panic!("a healthy line must classify as an event: {other:?}"),
        }
        // Damage the middle event line, then probe its exact offset.
        let raw = std::fs::read_to_string(&path).expect("reads");
        let mut lines: Vec<&str> = raw.split_inclusive('\n').collect();
        let second_offset: u64 = lines[0].len() as u64 + lines[1].len() as u64;
        lines[2] = "{\"broken\": true}\n";
        std::fs::write(&path, lines.concat()).expect("writes the damage");
        let len = std::fs::metadata(&path).expect("meta").len();
        match super::probe_line_at(&path, &mut file, second_offset, len).expect("probes") {
            super::ProbeLine::Damaged => {}
            other => panic!("a terminated line without seq must be Damaged: {other:?}"),
        }
    }

    #[test]
    fn test_load_window_after_reports_damage_inside_the_page() {
        // A damaged line INSIDE the top-up page is reported, never skipped: it
        // is content the caller would otherwise render as a hole. (A damaged
        // line outside the page is invisible to this read by the operator's
        // 2026-11-04 decision — the tail rule, applied to this anchor.)
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 10);
        let path = store.session_path(&id).expect("path");
        let raw = std::fs::read_to_string(&path).expect("reads");
        let mut lines: Vec<&str> = raw.split_inclusive('\n').collect();
        // Between seq 5 and 6: inside the After(3)+limit 5 page.
        lines[6] = "{\"broken\": true}\n";
        std::fs::write(&path, lines.concat()).expect("writes the damage");
        let error = store
            .load_window(&id, WindowAnchor::After(3), 5)
            .expect_err("the page reports the damage it contains");
        assert!(
            matches!(error, SessionError::Corrupt { .. }),
            "a damaged line inside the page is reported, not skipped: {error:?}"
        );
    }

    /// The reference window: the definition the two scans must reproduce,
    /// written independently of them (dense seqs 1..=n, no file walking).
    fn reference_window(
        seqs: &[u64],
        anchor: WindowAnchor,
        limit: usize,
    ) -> (Vec<u64>, bool, bool) {
        let limit = limit.max(1);
        match anchor {
            WindowAnchor::Tail => {
                let start = seqs.len().saturating_sub(limit);
                (seqs[start..].to_vec(), start > 0, false)
            }
            WindowAnchor::Before(before) => {
                let below: Vec<u64> = seqs.iter().copied().filter(|seq| *seq < before).collect();
                let start = below.len().saturating_sub(limit);
                (
                    below[start..].to_vec(),
                    start > 0,
                    seqs.iter().any(|seq| *seq >= before),
                )
            }
            WindowAnchor::After(after) => {
                let above: Vec<u64> = seqs.iter().copied().filter(|seq| *seq > after).collect();
                let end = above.len().min(limit);
                (
                    above[..end].to_vec(),
                    seqs.iter().any(|seq| *seq <= after),
                    above.len() > limit,
                )
            }
        }
    }

    #[test]
    fn test_load_window_matches_the_reference_window() {
        // The rchar lock: this test builds and pages several files, and the
        // budget witnesses in this module measure a PROCESS-wide counter.
        let _serial = shadow_protocol::lock::lock(&RCHAR_PROBE_LOCK);
        // Every anchor against every limit, on files short enough that each
        // one also exercises the "fewer events than a page" and "exactly one
        // page" shapes. The reference is the contract; the scans are the
        // implementation.
        for count in 0..7_usize {
            let (root, _guard) = temp_root();
            let (store, id) = window_session(&root, count);
            let seqs: Vec<u64> = (1..=u64::try_from(count).expect("small")).collect();
            let mut anchors = vec![WindowAnchor::Tail];
            for pivot in 0..=u64::try_from(count + 1).expect("small") {
                anchors.push(WindowAnchor::Before(pivot));
                anchors.push(WindowAnchor::After(pivot));
            }
            for anchor in anchors {
                for limit in 1..=4_usize {
                    let window = store
                        .load_window(&id, anchor, limit)
                        .unwrap_or_else(|error| {
                            panic!("{count} events, {anchor:?}, {limit}: {error}")
                        });
                    let got: Vec<u64> = window.events.iter().map(|event| event.seq).collect();
                    let (want, want_before, want_after) = reference_window(&seqs, anchor, limit);
                    assert_eq!(
                        got, want,
                        "{count} events, {anchor:?}, limit {limit}: page mismatch"
                    );
                    assert_eq!(
                        window.has_more_before, want_before,
                        "{count} events, {anchor:?}, limit {limit}: has_more_before"
                    );
                    assert_eq!(
                        window.has_more_after, want_after,
                        "{count} events, {anchor:?}, limit {limit}: has_more_after"
                    );
                    assert_eq!(window.first_seq, got.first().copied());
                    assert_eq!(window.last_seq, got.last().copied());
                }
            }
        }
    }

    #[test]
    fn test_load_window_tolerates_a_torn_multibyte_tail() {
        // Contract 052's utf8 rule is the STORE's, so the window face obeys it
        // too: a crash that splits a multi-byte character mid-append must
        // trim the tail, not fail the page with an `Io` error (which is what
        // a `String`-typed line read would do).
        let (root, _guard) = temp_root();
        let (store, id) = window_session(&root, 3);
        let path = store.session_path(&id).expect("path");
        let mut torn =
            b"{\"seq\":4,\"ts\":\"2026-01-01T00:00:00Z\",\"turn_id\":\"t\",\"type\":\"user_pro"
                .to_vec();
        // The first byte of "你" (E4 BD A0): the line ends inside the
        // character, with no closing newline.
        torn.push(0xE4);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("opens");
        file.write_all(&torn).expect("writes the torn tail");
        drop(file);

        let tail = store
            .load_window(&id, WindowAnchor::Tail, 2)
            .expect("the torn tail is trimmed, not an Io error");
        let seqs: Vec<u64> = tail.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![2, 3]);
        let top_up = store
            .load_window(&id, WindowAnchor::After(0), 10)
            .expect("the forward scan trims it too");
        let seqs: Vec<u64> = top_up.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }

    #[test]
    fn test_session_summary_including_empty_is_the_picker_row_for_the_live_session() {
        // The picker skips a header-only session on purpose (every fresh
        // session starts as one), but the session a live process is driving
        // right now must still have a row — a client joining before the first
        // turn would otherwise see no row for where it is.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        assert!(
            !store
                .session_summaries()
                .iter()
                .any(|row| row.session_id == id),
            "the picker list skips a header-only session"
        );
        let live = store
            .session_summary_including_empty(&id)
            .expect("the live session still has a row");
        assert_eq!(live.session_id, id);
        assert_eq!(live.event_count, 0);

        // Once it has content the two faces are the SAME row: one
        // construction, not a second projection that could drift.
        store.append(&id, &window_prompt("first")).expect("appends");
        let picker = store
            .session_summaries()
            .into_iter()
            .find(|row| row.session_id == id)
            .expect("listed now");
        let live = store
            .session_summary_including_empty(&id)
            .expect("still one row");
        assert_eq!(picker.event_count, live.event_count);
        assert_eq!(picker.size, live.size);
        assert_eq!(picker.model, live.model);
        assert_eq!(picker.closed, live.closed);
        // An id that names no session is still absent: the arm widens the
        // header-only case, never the existence rule.
        assert!(
            store
                .session_summary_including_empty("0198c0de-0000-7000-8000-00000000ffff")
                .is_none()
        );
    }
}
