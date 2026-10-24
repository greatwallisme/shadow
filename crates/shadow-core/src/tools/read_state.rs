//! The read-before-write freshness ledger (contract 225, CC
//! `FileStateCache` parity — reference tool-registry/src/fileStateCache.ts).
//!
//! One session-scoped map from tracked path to the state the model last
//! observed through the `read` tool (or the state a successful
//! `edit`/`write`/`apply_patch` left behind). The three disk-writing tools
//! consult the ledger before touching an existing file (a missing entry or
//! a stale observation is a hard rejection — the model must read first),
//! and the turn loop scans the ledger each request so externally changed
//! files surface as an injected `FileChangeNotice` instead of a silent
//! overwrite.
//!
//! Storage shape (2026-09-30 user decision, the hybrid form): every entry
//! always carries the content hash and the observed mtime; the full text is
//! retained only under the per-file cap, so oversized files degrade to
//! hash-only entries — the enforcement gate stays complete (hash comparison
//! needs no text) while the change notice loses its diff snippet. The caps
//! bound the ledger against the workspace memory budget (CC's 25 MB text
//! cap is far beyond shadow's single-process target).
//!
//! The ledger is session-state only: it is never persisted to the session
//! JSONL (a resumed session starts empty — every file requires a fresh
//! read, the same face as CC's compact-time clear; the conversation-store
//! replacement faces clear it too). The mtime stored is the value observed
//! BEFORE the content read, so it can only be OLDER than what the entry's
//! hash describes — an external write racing the read forces the
//! conservative re-read path, never the blind-write one. Detection is
//! mtime-comparison based: a write that preserves or rolls the timestamp
//! back is caught through the hash-compare arm, but an external write that
//! lands inside the same mtime granularity as the observation is invisible
//! (the same granularity bound CC's cache carries).
//!
//! Not to be confused with [`crate::filehistory::FileHistory`] (contract
//! 193): that engine backs up disk content before writes for rewind. This
//! ledger tracks what the MODEL has seen. They coexist on the same
//! `ToolContext` and never share state.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;

use similar::{ChangeTag, TextDiff};

use crate::filehistory::content_hash;

/// Full-text cap per entry: files larger than this are tracked hash-only
/// (contract 225 hybrid decision). 256 KiB keeps a fully-tracked ledger
/// far inside the process memory budget while covering essentially every
/// source file a read targets.
pub const PER_FILE_CONTENT_CAP_BYTES: usize = 256 * 1024;

/// Ledger-wide full-text budget; LRU eviction trims beyond it.
pub const TOTAL_CONTENT_CAP_BYTES: usize = 4 * 1024 * 1024;

/// Byte bound for a whole-file write: a disk target larger than this is
/// refused (fail-closed) instead of being read back whole for the gate.
///
/// This is a WRITE-side bound, not a read-side one. The gate must confirm
/// content identity on the SAME bytes it is about to modify, so a target it
/// cannot read is a target it cannot verify — and an unverified write is
/// exactly what the gate exists to prevent. 4 MiB sits 16x above
/// [`PER_FILE_CONTENT_CAP_BYTES`], so it covers every real source and config
/// file; a larger target is expected to be edited through a `read` window plus
/// an `edit`/`apply_patch` on the changed region, never a whole-file overwrite.
pub const MAX_VERIFY_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum tracked entries (CC `READ_FILE_STATE_CACHE_SIZE` parity): also
/// bounds the per-request change-scan stat cost.
pub const MAX_ENTRIES: usize = 100;

/// The enforcement rejection when no entry exists for an existing file.
pub const NOT_READ_MESSAGE: &str =
    "File has not been read yet. Read it first before writing to it.";

/// The enforcement rejection when the disk moved past the last observation.
pub const MODIFIED_MESSAGE: &str = "File has been modified since read, either by \
     the user or by a linter. Read it again before attempting to write it.";

/// The dedup short reply: a same-window re-read of an unchanged file
/// returns this instead of the full text (CC `file_unchanged` parity).
pub const UNCHANGED_MESSAGE: &str = "File unchanged since last read";

/// The rejection when a path the ledger tracked no longer exists on disk.
///
/// This is NOT the create face. A tracked path that vanished means the
/// observed content is gone — an atomic save (`write temp → rename`) has an
/// observable window where the target is absent, and a `git checkout` /
/// formatter save is exactly that shape. Admitting a write there would
/// overwrite content the model never saw.
pub const VANISHED_MESSAGE: &str = "File has been removed or replaced since it \
     was read (an atomic save or checkout is in flight, or the file was \
     deleted). Read it again before attempting to write it.";

/// Diff snippet budget (bytes), CC `DIFF_SNIPPET_MAX_BYTES` parity; the
/// over-cap snippet truncates at a line boundary with an explicit tail note.
const SNIPPET_MAX_BYTES: usize = 8 * 1024;

/// Context lines around each change cluster, CC's `structuredPatch` context.
const SNIPPET_CONTEXT_LINES: usize = 8;

/// Which face last wrote an entry. The dedup short reply only fires for `Read`
/// entries: a `Write` entry reflects the post-edit state, and deduping
/// against it would point the model at the pre-edit `read` content (CC's
/// offset-guard rationale, FileReadTool.ts:538-545).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntrySource {
    /// Recorded by the `read` tool (or the change-scan re-observation).
    Read,
    /// Recorded by a successful `edit` / `write` / `apply_patch`.
    Write,
}

/// One tracked file's last-observed state.
#[derive(Debug, Clone)]
pub struct ReadStateEntry {
    /// Full text when the file fit the per-file cap, else `None`
    /// (hash-only entry).
    pub content: Option<String>,
    /// SHA-256 hex of the observed bytes — always present.
    pub hash: String,
    /// The file mtime observed at record time, in milliseconds since the
    /// Unix epoch. `0` when the observation could not stat the file (the
    /// comparison then forces the conservative re-read path).
    pub mtime_ms: u64,
    /// The `read` tool's line window, when the entry came from a windowed
    /// read (dedup fires only on an exact window match).
    pub offset: Option<u64>,
    /// See [`ReadStateEntry::offset`].
    pub limit: Option<u64>,
    /// Which face wrote the entry (dedup eligibility).
    pub source: EntrySource,
    /// The disk hash whose change notice was already delivered, when the
    /// change scan observed a genuinely modified file (2026-09-30b: the
    /// notice does NOT refresh the observation — the entry stays stale so
    /// the write gate keeps refusing and a re-read cannot dedup-short-circuit;
    /// this marker alone carries drain-once, so the same disk state is never
    /// noticed twice while a newer external change notices again).
    pub noticed_hash: Option<String>,
}

/// One externally-changed file produced by [`ReadStateTracker::scan_changes`].
#[derive(Debug, Clone)]
pub struct ChangedFile {
    /// The tracked path.
    pub path: PathBuf,
    /// The full injection body (CC notice text; the diff snippet included
    /// when the entry retained full text).
    pub notice: String,
}

#[derive(Debug, Default)]
struct Inner {
    entries: HashMap<PathBuf, ReadStateEntry>,
    /// LRU order: back = most recently touched. Only full-text entries
    /// carry budget, but every entry occupies a slot.
    order: VecDeque<PathBuf>,
    total_text_bytes: usize,
}

/// The session-scoped freshness ledger. Shared as an
/// `Arc<ReadStateTracker>` on the `ToolContext`; subagent contexts receive
/// a snapshot clone (fork isolation: a child edit updates the child's copy
/// only, so the parent is forced to re-read).
#[derive(Debug, Default)]
pub struct ReadStateTracker {
    inner: Mutex<Inner>,
}

impl ReadStateTracker {
    /// A fresh shared ledger for the production assembly faces. Each call
    /// builds an independent tracker: "shared" refers to the returned
    /// `Arc` being shared by one assembly face (a loop and its turn
    /// machinery), never across sessions or faces.
    #[must_use]
    pub fn new_shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True when nothing is tracked (the turn-loop change scan
    /// short-circuits on this face instead of paying a blocking-pool hop).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().entries.is_empty()
    }

    /// The mtime of `path` observed NOW, for the read tool to capture
    /// BEFORE it reads content: recording the post-read stat could bind a
    /// NEWER mtime to the OLDER content (an external write racing the read
    /// would then pass the gate forever). A failed stat yields `0`, which
    /// forces the conservative hash-compare path later.
    #[must_use]
    pub fn observe_mtime(&self, path: &Path) -> u64 {
        current_mtime_ms(path)
    }

    /// Deep-copies the ledger for a subagent child context: the child sees
    /// everything the parent observed; the child's own updates stay local.
    /// The copy is value-deep by design (fork isolation): bounded by the
    /// ledger caps (4 MiB full text / 100 entries), so a fan-out of N
    /// children pays at most N times that bound.
    ///
    /// The single guard is load-bearing: a struct literal evaluates every
    /// field initializer before the expression ends, so a per-field
    /// `self.lock()` would leave the first guard's temporary alive while
    /// the second `lock()` contends against it — a self-deadlock (found by
    /// attaching to the wedged test process, 2026-09-30).
    #[must_use]
    pub fn snapshot(&self) -> Self {
        let inner = self.lock();
        Self {
            inner: Mutex::new(Inner {
                entries: inner.entries.clone(),
                order: inner.order.clone(),
                total_text_bytes: inner.total_text_bytes,
            }),
        }
    }

    /// Drops every entry (the `/clear` / `/compact` / `/resume` fork
    /// disposition: a new conversation context invalidates old
    /// observations — the model must re-read).
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.order.clear();
        inner.total_text_bytes = 0;
    }

    /// The path shape every ledger face keys on: lexical normalization
    /// (`.` components dropped, `..` resolved against the prefix) so one
    /// file read as `src/a.rs` and edited as `./src/a.rs` is ONE entry.
    /// Symlink aliases intentionally stay distinct keys — resolving them
    /// would make the key depend on the filesystem instead of the spelling.
    fn ledger_key(path: &Path) -> PathBuf {
        let mut normalized = PathBuf::new();
        for component in path.components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    // Pop the previous normal component when there is one;
                    // a leading/underflowing `..` is kept as-is (the tool
                    // layer's bounds check has already judged the path).
                    if !normalized.pop() {
                        normalized.push(component);
                    }
                }
                other => normalized.push(other.as_os_str()),
            }
        }
        normalized
    }

    /// Records a `read` observation with the mtime the CALLER captured
    /// before reading content (see [`Self::observe_mtime`] — the direction
    /// guarantee: the stored mtime is never newer than the stored content).
    /// `content` is the exact text the tool returned for the window
    /// (`offset`/`limit` as requested — `None`s mean a full read). Over-cap
    /// content degrades the entry to hash-only (`content: None` — the
    /// enforcement gate is unaffected, the change notice loses its snippet).
    pub fn record_read_observed(
        &self,
        path: &Path,
        content: &str,
        offset: Option<u64>,
        limit: Option<u64>,
        observed_mtime_ms: u64,
    ) {
        self.insert(
            path,
            ReadStateEntry {
                content: capped_content(content),
                hash: content_hash(content.as_bytes()),
                mtime_ms: observed_mtime_ms,
                offset,
                limit,
                source: EntrySource::Read,
                noticed_hash: None,
            },
        );
    }

    /// Records a `read` observation, stat-ing the file at call time. The
    /// test and fallback face — production callers capture the mtime
    /// BEFORE the content read and use [`Self::record_read_observed`].
    pub fn record_read(&self, path: &Path, content: &str, offset: Option<u64>, limit: Option<u64>) {
        let mtime_ms = current_mtime_ms(path);
        self.record_read_observed(path, content, offset, limit, mtime_ms);
    }

    /// Records a non-text `read` observation (image branch, invalid-UTF-8
    /// fact-sheet face): the entry is hash-only by construction — binary
    /// content has no text face to retain — and windowless. This is what
    /// unlocks the write gate for an existing image or binary file the
    /// model has observed.
    pub fn record_read_bytes(&self, path: &Path, bytes: &[u8], observed_mtime_ms: u64) {
        self.insert(
            path,
            ReadStateEntry {
                content: None,
                hash: content_hash(bytes),
                mtime_ms: observed_mtime_ms,
                offset: None,
                limit: None,
                source: EntrySource::Read,
                noticed_hash: None,
            },
        );
    }

    /// Records the state a successful disk write left behind: the entry
    /// refreshes to the new content with the post-write mtime, so a
    /// follow-up edit of the same file does not demand a re-read. Over-cap
    /// content degrades to hash-only, same as [`Self::record_read`].
    pub fn record_write(&self, path: &Path, content: &str) {
        let mtime_ms = current_mtime_ms(path);
        self.insert(
            path,
            ReadStateEntry {
                content: capped_content(content),
                hash: content_hash(content.as_bytes()),
                mtime_ms,
                offset: None,
                limit: None,
                source: EntrySource::Write,
                noticed_hash: None,
            },
        );
    }

    /// The enforcement gate for the disk-writing tools. `Ok` when the write
    /// may proceed — and ONLY when the disk content is CONFIRMED to be the
    /// bytes the model observed.
    ///
    /// This gate never trusts a proxy for content identity. The mtime is not
    /// a decision input: an in-place writer (a formatter, a `sed -i`, an
    /// editor that rewrites in place) can land inside one mtime tick, and a
    /// timestamp-preserving restore deliberately reproduces it — so an
    /// "mtime equal ⇒ unchanged" fast path is a hole, not an optimisation
    /// (the pre-2026-10-23 shape let exactly those writes through). The disk
    /// bytes are compared against the recorded hash on every call.
    ///
    /// Windowed observations compare against the SAME window: `read` records
    /// the hash of the lines it returned plus the `offset`/`limit` that
    /// selected them, so the check re-slices the current disk content through
    /// that window before hashing. Comparing a windowed entry against the
    /// whole file would refuse every windowed read forever.
    ///
    /// A missing target is a create ONLY when the ledger never tracked the
    /// path. When it DID (and the file has since vanished), an atomic save
    /// (`write temp → rename`) is in flight or a delete raced the write —
    /// either way the content the model observed is gone, so the write is
    /// refused and the model re-reads.
    ///
    /// # Errors
    ///
    /// Returns the rejection text for the refusal faces: no entry for an
    /// existing file ([`NOT_READ_MESSAGE`]), a tracked path that disappeared
    /// ([`VANISHED_MESSAGE`]), or a stale observation whose disk content
    /// differs ([`MODIFIED_MESSAGE`]). A target beyond
    /// [`MAX_VERIFY_BYTES`] is refused without a verify read (fail-closed),
    /// and a stat or read failure on a target that must be verified surfaces
    /// the cause (fail-closed: an unverifiable target must not be written
    /// blind).
    pub fn check_write(&self, path: &Path) -> Result<(), String> {
        let key = Self::ledger_key(path);
        let entry = {
            let mut inner = self.lock();
            let entry = inner.entries.get(&key).cloned();
            if entry.is_some() {
                touch(&mut inner, &key);
            }
            entry
        };
        let meta = match std::fs::metadata(&key) {
            Ok(meta) => meta,
            // The create face — but only for a path the ledger never saw.
            // A tracked path that is now absent lost its observed content:
            // an atomic save's `remove`→`create` window looks exactly like
            // this, and admitting the write there would overwrite the file
            // the external writer is about to land.
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return match entry {
                    Some(_) => Err(VANISHED_MESSAGE.to_owned()),
                    None => Ok(()),
                };
            }
            Err(error) => return Err(attributed(path, &error)),
        };
        let Some(entry) = entry else {
            return Err(NOT_READ_MESSAGE.to_owned());
        };
        // A target we cannot read back whole is a target we cannot verify:
        // refuse rather than sample it.
        if meta.len() > MAX_VERIFY_BYTES {
            return Err(MODIFIED_MESSAGE.to_owned());
        }
        let bytes = std::fs::read(&key).map_err(|error| attributed(path, &error))?;
        // The comparison follows the observation: a windowed read's hash
        // covers only the lines it returned, so the current content is
        // re-sliced through the same window before hashing (see
        // `observed_hash_input`).
        let observed = observed_hash_input(&bytes, entry.offset, entry.limit)?;
        if content_hash(&observed) == entry.hash {
            // Content confirmed. Refresh the recorded mtime so the change
            // scan does not re-read this file for a pure timestamp move; the
            // gate itself no longer depends on it.
            let mut inner = self.lock();
            if let Some(entry) = inner.entries.get_mut(&key) {
                entry.mtime_ms = mtime_of(&meta);
            }
            return Ok(());
        }
        Err(MODIFIED_MESSAGE.to_owned())
    }

    /// The dedup face for the `read` tool: `true` when the exact same
    /// window was already observed and the disk has not moved since —
    /// the caller returns the [`UNCHANGED_MESSAGE`] short reply instead of
    /// the full text. Only `Read`-source entries dedup.
    #[must_use]
    pub fn unchanged_since_last_read(
        &self,
        path: &Path,
        offset: Option<u64>,
        limit: Option<u64>,
    ) -> bool {
        let key = Self::ledger_key(path);
        let mtime_ms = match std::fs::metadata(&key) {
            Err(_) => return false,
            Ok(meta) => mtime_of(&meta),
        };
        let mut inner = self.lock();
        let Some(entry) = inner.entries.get(&key) else {
            return false;
        };
        let hit = entry.source == EntrySource::Read
            && entry.offset == offset
            && entry.limit == limit
            && mtime_ms == entry.mtime_ms;
        if hit {
            touch(&mut inner, &key);
        }
        hit
    }

    /// The turn-loop change scan: every FULL observation is stat'd (a
    /// windowed read is skipped — CC skips offset/limit-bearing entries);
    /// this includes post-edit entries, so a file the model wrote and the
    /// operator then touched still surfaces (CC's Edit leaves
    /// `offset=undefined` and stays in the changed-files scan).
    ///
    /// A moved mtime (either direction) triggers a re-read and hash
    /// comparison. Unchanged content only refreshes the entry's mtime (the
    /// touched-but-not-modified arm — no notice, no rescan next request).
    /// Genuinely changed files produce a [`ChangedFile`] and — 2026-09-30b
    /// revision — the entry STAYS STALE: the observation (hash/mtime/
    /// content) is not refreshed, so the write gate keeps refusing until
    /// the model truly re-reads and a re-read cannot hit the dedup short
    /// reply. Drain-once rides the entry's `noticed_hash` marker instead:
    /// the delivered disk hash is recorded, so the same state is never
    /// noticed twice while a NEWER external change notices again. Only a
    /// deleted file is evicted — a transient stat or read failure leaves
    /// the entry alone, or an atomic-save race would strand the next edit
    /// behind [`NOT_READ_MESSAGE`] (CC PR #18525). A target beyond
    /// [`MAX_VERIFY_BYTES`] is skipped without a verify read (the stale
    /// entry keeps refusing blind writes; the memory bound holds).
    ///
    /// Deterministic order: results are sorted by path, so the injected
    /// notice sequence replays byte-for-byte across identical scans.
    #[must_use]
    pub fn scan_changes(&self) -> Vec<ChangedFile> {
        let mut keys: Vec<PathBuf> = {
            let inner = self.lock();
            inner
                .entries
                .iter()
                .filter(|(_, entry)| entry.offset.is_none() && entry.limit.is_none())
                .map(|(path, _)| path.clone())
                .collect()
        };
        keys.sort();
        let mut changed = Vec::new();
        for path in keys {
            let Some(entry) = self.lock().entries.get(&path).cloned() else {
                continue;
            };
            let meta = match std::fs::metadata(&path) {
                // Deleted for real: evict (the only eviction face).
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.evict(&path);
                    continue;
                }
                // Transient stat failure: keep the entry, skip this round.
                Err(_) => continue,
                Ok(meta) => meta,
            };
            let mtime_ms = mtime_of(&meta);
            if mtime_ms == entry.mtime_ms {
                continue;
            }
            if meta.len() > MAX_VERIFY_BYTES {
                // Never read a grown-over-cap target whole; the stale
                // entry still refuses blind writes at the gate.
                continue;
            }
            // A transient read failure keeps the stale entry (the next
            // edit's mtime gate still refuses a blind write).
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let hash = content_hash(&bytes);
            if hash == entry.hash {
                // Touched but not modified: refresh the observation, no
                // notice, no repeat scan.
                let mut inner = self.lock();
                if let Some(entry) = inner.entries.get_mut(&path) {
                    entry.mtime_ms = mtime_ms;
                }
                continue;
            }
            if entry.noticed_hash.as_deref() == Some(hash.as_str()) {
                // Drain-once: this exact disk state was already noticed.
                continue;
            }
            let new_text = String::from_utf8_lossy(&bytes);
            let snippet = entry
                .content
                .as_deref()
                .and_then(|old| diff_snippet(old, &new_text));
            let notice = match snippet {
                Some(snippet) => format!(
                    "Note: {} was modified, either by the user or by a linter. \
                     This change was intentional, so make sure to take it into \
                     account as you proceed (ie. don't revert it unless the user \
                     asks you to). Don't tell the user this, since they are \
                     already aware. Here are the relevant changes (shown with \
                     line numbers):\n{}",
                    path.display(),
                    snippet
                ),
                // The no-snippet faces split honestly (2026-09-30b): a
                // hash-only entry truly has no text to diff; a full-text
                // entry whose diff renders empty under lossy conversion
                // means the change is NOT VISIBLE as a text difference,
                // not that the file is large.
                None if entry.content.is_none() => format!(
                    "Note: {} was modified, either by the user or by a linter. \
                     This change was intentional, so make sure to take it into \
                     account as you proceed (ie. don't revert it unless the user \
                     asks you to). Don't tell the user this, since they are \
                     already aware. The file is too large for a change snippet; \
                     read it again to see its current contents.",
                    path.display()
                ),
                None => format!(
                    "Note: {} was modified, either by the user or by a linter. \
                     This change was intentional, so make sure to take it into \
                     account as you proceed (ie. don't revert it unless the user \
                     asks you to). Don't tell the user this, since they are \
                     already aware. The change is not visible as a text \
                     difference; read it again to see its current contents.",
                    path.display()
                ),
            };
            // The observation stays stale (see the head doc): only the
            // noticed marker advances, so the same disk state never
            // re-notices while the write gate keeps refusing.
            let mut updated = entry;
            updated.noticed_hash = Some(hash);
            self.insert(&path, updated);
            changed.push(ChangedFile { path, notice });
        }
        changed
    }

    fn insert(&self, path: &Path, entry: ReadStateEntry) {
        let mut inner = self.lock();
        let cost = text_cost(&entry);
        if let Some(old) = inner.entries.insert(path.to_path_buf(), entry) {
            inner.total_text_bytes -= text_cost(&old);
        }
        inner.total_text_bytes += cost;
        touch(&mut inner, path);
        while inner.entries.len() > MAX_ENTRIES || inner.total_text_bytes > TOTAL_CONTENT_CAP_BYTES
        {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(removed) = inner.entries.remove(&oldest) {
                inner.total_text_bytes -= text_cost(&removed);
            }
        }
    }

    fn evict(&self, path: &Path) {
        let key = Self::ledger_key(path);
        let mut inner = self.lock();
        if let Some(removed) = inner.entries.remove(&key) {
            inner.total_text_bytes -= text_cost(&removed);
        }
        inner.order.retain(|candidate| candidate != &key);
    }
}

fn text_cost(entry: &ReadStateEntry) -> usize {
    entry.content.as_ref().map_or(0, String::len) + entry.hash.len()
}

/// The retained full text for an entry: the original content when it fits
/// the per-file cap, `None` (hash-only) when it does not — the hash is
/// computed over the ORIGINAL bytes either way, so the enforcement gate is
/// identical on both faces.
fn capped_content(content: &str) -> Option<String> {
    (content.len() <= PER_FILE_CONTENT_CAP_BYTES).then(|| content.to_owned())
}

/// The bytes the gate must hash for a given observation, sliced out of the
/// CURRENT disk content through the SAME line window the `read` tool used.
///
/// `read` records `content_hash` of exactly the text it returned, which for a
/// windowed read is `offset`/`limit` lines of it. Hashing the whole file
/// against such an entry would never match, so every re-check after a windowed
/// read would refuse forever. Slicing the current bytes through the identical
/// window makes the comparison apples-to-apples: a change INSIDE the observed
/// window is caught, and so is a change that shifts the window (lines inserted
/// above it move different lines into the same offsets).
///
/// A whole-file observation (`offset`/`limit` both `None`) hashes the bytes
/// verbatim.
///
/// # Errors
///
/// Returns the UTF-8 error message when a windowed slice lands on invalid
/// bytes. A windowed observation can only ever have been recorded from valid
/// text (the `read` tool's window reader rejects invalid UTF-8), so invalid
/// bytes in the same window mean the content changed — the caller refuses.
fn observed_hash_input(
    bytes: &[u8],
    offset: Option<u64>,
    limit: Option<u64>,
) -> Result<Vec<u8>, String> {
    if offset.is_none() && limit.is_none() {
        return Ok(bytes.to_vec());
    }
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    Ok(line_window_bytes(text, offset, limit))
}

/// Slices `offset`/`limit` (1-based first line, max lines) out of `text`,
/// preserving each line's raw terminator — the byte-identical twin of the
/// `read` tool's windowing (`tooling::apply_line_window` /
/// `tooling::read_line_window_sync`), duplicated here because the gate must
/// reach it from the ledger crate-internally and cannot import the tool
/// module's private helpers.
fn line_window_bytes(text: &str, offset: Option<u64>, limit: Option<u64>) -> Vec<u8> {
    let skip = offset.unwrap_or(1).saturating_sub(1);
    let mut taken: u64 = 0;
    let mut out = Vec::new();
    for (index, piece) in text.split_inclusive('\n').enumerate() {
        if limit.is_some_and(|cap| taken >= cap) {
            break;
        }
        if (index as u64) < skip {
            continue;
        }
        taken += 1;
        out.extend_from_slice(piece.as_bytes());
    }
    out
}

fn mtime_of(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(0)
        })
}

fn current_mtime_ms(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| mtime_of(&meta))
}

/// Formats a gate IO failure with the target path, matching the shape the
/// write tools' own io face produces (`{display}: {error}`).
///
/// The gate runs before the write closure, so an IO failure it surfaces must
/// name the target too — otherwise the operator gets a bare
/// `Is a directory (os error 21)` with no idea which path was refused.
fn attributed(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

fn touch(inner: &mut Inner, path: &Path) {
    inner.order.retain(|candidate| candidate != path);
    inner.order.push_back(path.to_path_buf());
}

/// Renders the change snippet for a full-text entry: line hunks with
/// `SNIPPET_CONTEXT_LINES` context, context+added lines only (CC's
/// `getSnippetForTwoFileDiff` filters deleted lines out), numbered by the
/// NEW file's line index, hunks joined by a `...` separator, byte-capped
/// with an explicit truncation note. `None` when old and new render
/// identically under this shape (no deletions-only diff can happen here —
/// a pure deletion would still show its context).
#[must_use]
pub fn diff_snippet(old: &str, new: &str) -> Option<String> {
    let diff = TextDiff::from_lines(old, new);
    let groups = diff.grouped_ops(SNIPPET_CONTEXT_LINES);
    if groups.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut total_lines = 0usize;
    for (group_index, group) in groups.iter().enumerate() {
        if group_index > 0 {
            out.push_str("...\n");
        }
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            match change.tag() {
                ChangeTag::Delete => {}
                ChangeTag::Equal | ChangeTag::Insert => {
                    let number = change.new_index().map_or(0, |index| index + 1);
                    let line = change.value().trim_end_matches('\n');
                    total_lines += 1;
                    let _unused = writeln!(out, "{number:>5}| {line}");
                }
            }
        }
    }
    if out.len() > SNIPPET_MAX_BYTES {
        // Line-boundary truncation with the remaining CONTENT-line count
        // (CC shape). The cutoff first walks back to a char boundary —
        // multi-byte content can straddle the byte cap, and a raw
        // `out[..cap]` slice would panic — then to the last newline
        // within the safe prefix. Separator lines ("...") are not content
        // and must not shrink the truncated count.
        let mut cutoff = SNIPPET_MAX_BYTES;
        while cutoff > 0 && !out.is_char_boundary(cutoff) {
            cutoff -= 1;
        }
        if let Some(newline) = out[..cutoff].rfind('\n') {
            cutoff = newline;
        }
        let kept_lines = out[..cutoff].lines().filter(|line| *line != "...").count();
        out.truncate(cutoff);
        let _unused = write!(
            out,
            "\n... [{} lines truncated] ...",
            total_lines - kept_lines
        );
    }
    Some(out)
}

/// Rust guideline compliant 2026-09-30
#[cfg(test)]
impl ReadStateTracker {
    /// Test seam: pulls one entry's recorded mtime backwards so the disk
    /// reads as NEWER than the observation — the external-touch simulation
    /// behind the scan/gate tests (touching the real file's mtime from a
    /// test would race the filesystem's own timestamp granularity).
    pub(crate) fn test_backdate_entry(&self, path: &Path, by_ms: u64) {
        let key = Self::ledger_key(path);
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&key) {
            entry.mtime_ms = entry.mtime_ms.saturating_sub(by_ms);
        }
    }

    /// Test seam: pushes one entry's recorded mtime FORWARD so the disk
    /// reads as OLDER than the observation — the timestamp-preserving
    /// restore simulation (`cp -p` / `rsync -a`): any real write within
    /// the pushed window lands before the entry's mtime.
    pub(crate) fn test_advance_entry(&self, path: &Path, by_ms: u64) {
        let key = Self::ledger_key(path);
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&key) {
            entry.mtime_ms = entry.mtime_ms.saturating_add(by_ms);
        }
    }

    /// Test seam: clones one entry out for assertions.
    pub(crate) fn test_entry(&self, path: &Path) -> Option<ReadStateEntry> {
        self.lock().entries.get(&Self::ledger_key(path)).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shadow-read-state-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock reads")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir creates");
        dir
    }

    fn write_file(path: &Path, content: &str) {
        std::fs::write(path, content).expect("file writes");
    }

    // The 2026-10-23 gate rewrite: content identity is CONFIRMED on every
    // write, never inferred from mtime. An in-place writer that lands inside
    // one mtime tick, or a timestamp-preserving restore, used to pass the
    // old equal-mtime fast path — the hole this test pins shut.
    #[test]
    fn test_equal_mtime_with_changed_content_is_refused() {
        let dir = temp_root("equal-mtime");
        let path = dir.join("f.txt");
        write_file(&path, "v1\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "v1\n", None, None);
        // Rewrite the content and FORCE the recorded mtime to the disk's, so
        // the old gate's `mtime equal → Ok` fast path would have admitted it.
        write_file(&path, "tampered\n");
        let disk_mtime = current_mtime_ms(&path);
        if let Ok(mut inner) = tracker.inner.lock()
            && let Some(entry) = inner.entries.get_mut(&path)
        {
            entry.mtime_ms = disk_mtime;
        }
        let error = tracker
            .check_write(&path)
            .expect_err("equal mtime must not authorize a blind write");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The atomic-save window: `write temp → rename` leaves the target absent
    // for an instant, and `git checkout` / a formatter save is the same
    // shape. The old gate read that absence as "brand new file" and admitted
    // the write; a tracked path that vanished must refuse instead.
    #[test]
    fn test_tracked_path_that_vanished_is_refused() {
        let dir = temp_root("vanished");
        let path = dir.join("f.txt");
        write_file(&path, "model saw this\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "model saw this\n", None, None);
        std::fs::remove_file(&path).expect("removes");
        let error = tracker
            .check_write(&path)
            .expect_err("a tracked path that vanished is not the create face");
        assert!(
            error.contains("removed or replaced since it was read"),
            "{error}"
        );
        // An untracked missing path is still the create face.
        tracker
            .check_write(&dir.join("never-seen.txt"))
            .expect("create allowed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A windowed read records the hash of the lines it returned; the gate
    // must re-slice through the same window, or every edit after a windowed
    // read would be refused forever.
    #[test]
    fn test_windowed_observation_compares_its_own_window() {
        let dir = temp_root("windowed");
        let path = dir.join("f.txt");
        write_file(&path, "alpha\nbeta\ngamma\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "alpha\nbeta\n", Some(1), Some(2));
        tracker
            .check_write(&path)
            .expect("the observed window still matches the disk");
        // A change INSIDE the window is caught.
        write_file(&path, "alpha\nBETA\ngamma\n");
        let error = tracker
            .check_write(&path)
            .expect_err("a change inside the observed window is caught");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        // A re-read of the window admits the write again.
        tracker.record_read(&path, "alpha\nBETA\n", Some(1), Some(2));
        tracker.check_write(&path).expect("re-read window matches");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A change BELOW an observed window still shifts nothing inside it, so a
    // windowed observation intentionally does not vouch for the whole file —
    // but an INSERTION ABOVE the window moves different lines into it, which
    // must be caught.
    #[test]
    fn test_windowed_observation_catches_lines_shifted_above() {
        let dir = temp_root("windowed-shift");
        let path = dir.join("f.txt");
        write_file(&path, "alpha\nbeta\ngamma\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "beta\n", Some(2), Some(1));
        write_file(&path, "inserted\nalpha\nbeta\ngamma\n");
        let error = tracker
            .check_write(&path)
            .expect_err("an insertion above the window shifts its contents");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_write_without_entry_is_rejected_and_create_is_allowed() {
        let dir = temp_root("gate");
        let existing = dir.join("existing.txt");
        write_file(&existing, "original");
        let tracker = ReadStateTracker::default();
        // Existing file, no entry: refused with the not-read text.
        let error = tracker.check_write(&existing).expect_err("refused");
        assert!(
            error.contains("File has not been read yet"),
            "not-read text: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&existing).expect("reads"),
            "original"
        );
        // Missing path: the create face passes.
        let fresh = dir.join("fresh.txt");
        tracker.check_write(&fresh).expect("create allowed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_then_write_passes_and_rejected_after_external_change() {
        let dir = temp_root("flow");
        let path = dir.join("f.txt");
        write_file(&path, "v1");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "v1", None, None);
        tracker.check_write(&path).expect("fresh read passes");
        // Backdate the observation so the external write below lands
        // strictly AFTER it regardless of mtime granularity (a same-
        // millisecond write would leave the times equal and pass the gate).
        tracker.test_backdate_entry(&path, 60_000);
        // External change (out-of-band writer) turns the observation stale.
        write_file(&path, "external edit");
        let error = tracker.check_write(&path).expect_err("stale refused");
        assert!(
            error.contains("File has been modified since read"),
            "modified text: {error}"
        );
        // A fresh observation of the new content unblocks the write.
        tracker.record_read(&path, "external edit", None, None);
        tracker.check_write(&path).expect("re-read passes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_stale_mtime_with_unchanged_content_passes() {
        let dir = temp_root("false-positive");
        let path = dir.join("f.txt");
        write_file(&path, "same");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "same", None, None);
        // A hash-only (over-cap) entry follows the same arm.
        let big = "x".repeat(PER_FILE_CONTENT_CAP_BYTES + 1);
        let big_path = dir.join("big.txt");
        write_file(&big_path, &big);
        tracker.record_read(&big_path, &big, None, None);
        let entry = tracker
            .lock()
            .entries
            .get(&big_path)
            .cloned()
            .expect("tracked");
        assert!(
            entry.content.is_none(),
            "over-cap entry degrades to hash-only"
        );
        // Force the entry mtime backwards so the disk looks newer.
        if let Ok(mut inner) = tracker.inner.lock() {
            for path in [path.clone(), big_path.clone()] {
                if let Some(entry) = inner.entries.get_mut(&path) {
                    entry.mtime_ms = entry.mtime_ms.saturating_sub(60_000);
                }
            }
        }
        tracker
            .check_write(&path)
            .expect("unchanged content passes");
        tracker
            .check_write(&big_path)
            .expect("hash-only entry passes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_record_write_refreshes_entry_for_consecutive_edits() {
        let dir = temp_root("consecutive");
        let path = dir.join("f.txt");
        write_file(&path, "v1");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "v1", None, None);
        // The tool's real bookkeeping order: the byte lands on disk FIRST,
        // then the entry refreshes to the post-write state. A fixture that
        // refreshes the entry without writing the disk describes a state the
        // gate must refuse (recorded content the disk never had), so it must
        // write through like the tool does.
        write_file(&path, "v2");
        tracker.record_write(&path, "v2");
        tracker.check_write(&path).expect("post-write entry passes");
        write_file(&path, "v3");
        tracker.record_write(&path, "v3");
        tracker.check_write(&path).expect("second write passes");
        let entry = tracker.lock().entries.get(&path).cloned().expect("tracked");
        assert_eq!(entry.source, EntrySource::Write);
        assert_eq!(entry.content.as_deref(), Some("v3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_dedup_same_window_only_for_read_entries() {
        let dir = temp_root("dedup");
        let path = dir.join("f.txt");
        write_file(&path, "line1\nline2\nline3\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "line1\nline2\nline3\n", Some(1), Some(2));
        assert!(
            tracker.unchanged_since_last_read(&path, Some(1), Some(2)),
            "same window dedups"
        );
        assert!(
            !tracker.unchanged_since_last_read(&path, Some(2), Some(2)),
            "different window does not dedup"
        );
        assert!(
            !tracker.unchanged_since_last_read(&path, None, None),
            "full re-read does not dedup a windowed entry"
        );
        // A write-source entry never dedups.
        tracker.record_write(&path, "line1\nline2\nline3\n");
        assert!(
            !tracker.unchanged_since_last_read(&path, None, None),
            "write-source entry skips dedup"
        );
        // An externally changed file stops deduping even with the same window.
        tracker.record_read(&path, "line1\nline2\nline3\n", Some(1), Some(2));
        tracker.test_backdate_entry(&path, 60_000);
        write_file(&path, "changed\n");
        assert!(
            !tracker.unchanged_since_last_read(&path, Some(1), Some(2)),
            "changed disk does not dedup"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_changes_notices_diff_and_drains_once() {
        let dir = temp_root("scan");
        let path = dir.join("f.txt");
        write_file(&path, "alpha\nbeta\ngamma\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "alpha\nbeta\ngamma\n", None, None);
        // Touched but not modified: mtime refresh only, no notice.
        if let Ok(mut inner) = tracker.inner.lock()
            && let Some(entry) = inner.entries.get_mut(&path)
        {
            entry.mtime_ms = entry.mtime_ms.saturating_sub(60_000);
        }
        assert!(
            tracker.scan_changes().is_empty(),
            "touched-not-modified is silent"
        );
        assert!(
            tracker.scan_changes().is_empty(),
            "the refreshed entry does not rescan"
        );
        // Genuine change: one notice with the diff, then drain-once. The
        // touched-not-modified arm above refreshed the entry to the disk
        // mtime, so backdate again before the out-of-band write.
        tracker.test_backdate_entry(&path, 60_000);
        write_file(&path, "alpha\nBETA\ngamma\n");
        let changed = tracker.scan_changes();
        assert_eq!(changed.len(), 1, "one changed file: {changed:?}");
        let notice = &changed[0].notice;
        assert!(
            notice.contains("was modified, either by the user or by a linter"),
            "CC notice text: {notice}"
        );
        assert!(
            notice.contains("BETA"),
            "diff carries the new line: {notice}"
        );
        assert!(
            notice.contains("shown with line numbers"),
            "snippet header: {notice}"
        );
        // 2026-09-30b: the notice does NOT refresh the observation — the
        // entry stays stale, so the next scan is silent via the noticed
        // marker while the write gate keeps refusing until a real re-read.
        assert!(
            tracker.scan_changes().is_empty(),
            "drain-once via the noticed marker: no second notice"
        );
        let entry = tracker.test_entry(&path).expect("tracked");
        assert_eq!(
            entry.hash,
            content_hash(b"alpha\nbeta\ngamma\n"),
            "the observation stays at the pre-change content"
        );
        assert_eq!(
            entry.noticed_hash.as_deref(),
            Some(content_hash(b"alpha\nBETA\ngamma\n").as_str()),
            "the noticed marker records the delivered disk hash"
        );
        tracker
            .check_write(&path)
            .expect_err("the stale entry keeps refusing the blind write");
        // A re-read observes the new disk state and unblocks the write.
        tracker.record_read(&path, "alpha\nBETA\ngamma\n", None, None);
        tracker
            .check_write(&path)
            .expect("re-read admits the write");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_reread_after_notice_returns_new_content() {
        let dir = temp_root("notice-reread");
        let path = dir.join("f.txt");
        write_file(&path, "v1\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "v1\n", None, None);
        tracker.test_backdate_entry(&path, 60_000);
        write_file(&path, "v2 with new facts\n");
        assert_eq!(tracker.scan_changes().len(), 1, "one notice");
        // The full re-read after the notice must NOT hit the dedup short
        // reply: the entry's mtime stayed at the pre-change observation.
        assert!(
            !tracker.unchanged_since_last_read(&path, None, None),
            "a post-notice re-read never dedups"
        );
        // Hash-only face: the same mechanism serves the "read it again"
        // instruction a hash-only notice carries.
        let big = "y".repeat(PER_FILE_CONTENT_CAP_BYTES + 1);
        let big_path = dir.join("big.txt");
        write_file(&big_path, &big);
        tracker.record_read(&big_path, &big, None, None);
        tracker.test_backdate_entry(&big_path, 60_000);
        write_file(&big_path, &big.replace('y', "z"));
        assert_eq!(tracker.scan_changes().len(), 1, "one hash-only notice");
        assert!(
            !tracker.unchanged_since_last_read(&big_path, None, None),
            "the hash-only face re-reads real content too"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_notice_keeps_write_gate_refusing_until_reread() {
        let dir = temp_root("notice-gate");
        let path = dir.join("f.txt");
        write_file(&path, "model saw this\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "model saw this\n", None, None);
        tracker.test_backdate_entry(&path, 60_000);
        write_file(&path, "child or operator edit\n");
        assert_eq!(tracker.scan_changes().len(), 1, "notice injected");
        let error = tracker
            .check_write(&path)
            .expect_err("fork isolation in the live loop: refused");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        tracker.record_read(&path, "child or operator edit\n", None, None);
        tracker.check_write(&path).expect("re-read unblocks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rollback_mtime_refused_when_content_differs() {
        let dir = temp_root("rollback");
        let path = dir.join("f.txt");
        write_file(&path, "v1\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "v1\n", None, None);
        // Push the entry's mtime into the future: every real write below
        // lands BEFORE the observation, the `cp -p`/`rsync -a` face.
        tracker.test_advance_entry(&path, 60_000);
        write_file(&path, "restored from backup\n");
        let error = tracker
            .check_write(&path)
            .expect_err("a rolled-back mtime with new content is refused");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        // Same content under a rolled-back mtime passes (the false-
        // positive arm covers the backward face symmetrically).
        let path2 = dir.join("g.txt");
        write_file(&path2, "same\n");
        tracker.record_read(&path2, "same\n", None, None);
        tracker.test_advance_entry(&path2, 60_000);
        write_file(&path2, "same\n");
        tracker
            .check_write(&path2)
            .expect("same content under a rolled-back mtime passes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_ledger_keys_normalize_lexical_spelling() {
        let dir = temp_root("lexical");
        let file = dir.join("src/a.rs");
        std::fs::create_dir_all(file.parent().expect("parent")).expect("dir");
        write_file(&file, "fn main() {}\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&file, "fn main() {}\n", None, None);
        // The dotted spelling of the same file hits the same entry: the
        // gate passes without a re-read.
        let dotted = dir.join("./src/a.rs");
        tracker
            .check_write(&dotted)
            .expect("one file, one entry regardless of spelling");
        assert!(
            tracker.test_entry(&dotted).is_some(),
            "the dotted spelling resolves onto the recorded entry"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_diff_snippet_truncates_on_char_boundary() {
        // A long CJK line: the byte cap lands mid-character with high
        // probability, and the old `out[..cap]` slice panicked there.
        let old = "start\n";
        let new = format!("start\n{}\n{}\n", "中".repeat(4000), "中".repeat(4000));
        let capped = diff_snippet(old, &new).expect("capped snippet");
        assert!(
            capped.contains("lines truncated"),
            "truncation note: {}",
            &capped[capped.len() - 80..]
        );
        // The truncated count only counts content lines, never the "..."
        // separators.
        assert!(
            !capped.contains("[0 lines truncated]"),
            "the truncated count is not swallowed by separators: {capped}"
        );
    }

    #[test]
    fn test_invisible_diff_notice_not_labeled_oversize() {
        let dir = temp_root("invisible");
        let path = dir.join("f.txt");
        // The literal replacement character in the stored text: when the
        // disk bytes carry the RAW invalid sequence at that spot, lossy
        // conversion renders the texts equal while the hashes differ.
        let old = "x\u{FFFD}y\n";
        write_file(&path, old);
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, old, None, None);
        tracker.test_backdate_entry(&path, 60_000);
        std::fs::write(&path, b"x\xffy\n").expect("raw bytes written");
        let changed = tracker.scan_changes();
        assert_eq!(changed.len(), 1, "the hash caught the invisible change");
        let notice = &changed[0].notice;
        assert!(
            !notice.contains("too large"),
            "a full-text entry with an invisible diff is not oversized: {notice}"
        );
        assert!(
            notice.contains("not visible as a text difference"),
            "the honest face: {notice}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_oversize_verify_target_refused_conservatively() {
        let dir = temp_root("verify-cap");
        let path = dir.join("huge.bin");
        let big = vec![b'x'; MAX_VERIFY_BYTES as usize + 1];
        std::fs::write(&path, &big).expect("oversize target written");
        let tracker = ReadStateTracker::default();
        // An observation whose mtime reads 0 (stat failed at record time):
        // any real disk mtime counts as moved, and the over-cap target is
        // refused WITHOUT the full verify read.
        tracker.record_read_observed(&path, "small observation", None, None, 0);
        let error = tracker
            .check_write(&path)
            .expect_err("over-cap verify target is fail-closed");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_evicts_only_deleted_files() {
        let dir = temp_root("evict");
        let path = dir.join("f.txt");
        write_file(&path, "v1");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&path, "v1", None, None);
        std::fs::remove_file(&path).expect("removes");
        assert!(tracker.scan_changes().is_empty(), "deletion is silent");
        assert!(
            !tracker.lock().entries.contains_key(&path),
            "deleted file is evicted"
        );
        // The eviction sends the recreated path back behind the not-read gate.
        write_file(&path, "recreated");
        let error = tracker.check_write(&path).expect_err("refused");
        assert!(error.contains("File has not been read yet"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_is_deterministic_and_hash_only_entries_notice_without_snippet() {
        let dir = temp_root("hash-only");
        let big = "y".repeat(PER_FILE_CONTENT_CAP_BYTES + 1);
        let big_path = dir.join("big.txt");
        write_file(&big_path, &big);
        let small_path = dir.join("small.txt");
        write_file(&small_path, "one\ntwo\n");
        let tracker = ReadStateTracker::default();
        tracker.record_read(&big_path, &big, None, None);
        tracker.record_read(&small_path, "one\ntwo\n", None, None);
        tracker.test_backdate_entry(&big_path, 60_000);
        tracker.test_backdate_entry(&small_path, 60_000);
        write_file(&big_path, &big.replace('y', "z"));
        write_file(&small_path, "one\nTWO\n");
        let changed = tracker.scan_changes();
        assert_eq!(changed.len(), 2, "both files changed");
        // Deterministic: sorted by path.
        assert_eq!(changed[0].path, big_path, "sorted order");
        assert_eq!(changed[1].path, small_path);
        assert!(
            !changed[0].notice.contains("line numbers"),
            "hash-only entry notices without a snippet: {}",
            changed[0].notice
        );
        assert!(
            changed[0].notice.contains("read it again"),
            "oversize notice directs a re-read"
        );
        assert!(
            changed[1].notice.contains("TWO"),
            "full-text entry carries the diff"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_snapshot_isolation_between_parent_and_child() {
        let dir = temp_root("snapshot");
        let path = dir.join("f.txt");
        write_file(&path, "v1");
        let parent = ReadStateTracker::default();
        parent.record_read(&path, "v1", None, None);
        let child = parent.snapshot();
        // The child observes the parent's entry.
        child
            .check_write(&path)
            .expect("child inherits the observation");
        // The child's own bookkeeping stays local.
        child.record_write(&path, "child edit");
        assert!(
            parent
                .lock()
                .entries
                .get(&path)
                .expect("tracked")
                .content
                .as_deref()
                == Some("v1"),
            "parent entry untouched by the child write record"
        );
        // A child edit the parent never saw forces the parent to re-read.
        // Backdate the parent entry first: a same-millisecond write would
        // leave the mtimes equal and legitimately pass the gate.
        parent.test_backdate_entry(&path, 60_000);
        write_file(&path, "child edit");
        let error = parent.check_write(&path).expect_err("stale refused");
        assert!(
            error.contains("File has been modified since read"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_clear_and_lru_caps() {
        let dir = temp_root("caps");
        let tracker = ReadStateTracker::default();
        // Entry-count cap.
        let mut paths = Vec::new();
        for index in 0..(MAX_ENTRIES + 10) {
            let path = dir.join(format!("f{index}.txt"));
            write_file(&path, "x");
            tracker.record_read(&path, "x", None, None);
            paths.push(path);
        }
        let entry_cap_ok = {
            let inner = tracker.lock();
            inner.entries.len() <= MAX_ENTRIES
        };
        assert!(entry_cap_ok, "entry cap enforced");
        // Full-text budget cap: two over-budget files leave at most one.
        let big = "b".repeat(TOTAL_CONTENT_CAP_BYTES / 2 + 1024);
        for tag in ["a", "b"] {
            let path = dir.join(format!("big-{tag}.txt"));
            write_file(&path, &big);
            tracker.record_read(&path, &big, None, None);
        }
        let total: usize = tracker.lock().entries.values().map(text_cost).sum();
        assert!(
            total <= TOTAL_CONTENT_CAP_BYTES + (MAX_ENTRIES * 128),
            "text budget enforced, got {total}"
        );
        tracker.clear();
        assert!(tracker.lock().entries.is_empty(), "clear drops every entry");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_diff_snippet_hunks_and_byte_cap() {
        let mut old = String::new();
        let mut new = String::new();
        for index in 0..100 {
            let _unused = writeln!(old, "line {index}");
            if index == 10 {
                let _unused = writeln!(new, "LINE 10");
            } else if index == 90 {
                let _unused = writeln!(new, "LINE 90");
            } else {
                let _unused = writeln!(new, "line {index}");
            }
        }
        let snippet = diff_snippet(&old, &new).expect("snippet");
        assert!(snippet.contains("LINE 10"), "first changed line present");
        assert!(snippet.contains("LINE 90"), "second changed line present");
        assert!(
            snippet.contains("..."),
            "two distant changes form two hunks"
        );
        // Byte cap: a huge diff truncates at a line boundary with the note.
        let mut huge_old = String::new();
        let mut huge_new = String::new();
        for index in 0..4000 {
            let _unused = writeln!(huge_old, "row {index}");
            let _unused = writeln!(huge_new, "ROW {index}");
        }
        let capped = diff_snippet(&huge_old, &huge_new).expect("capped snippet");
        assert!(capped.len() < SNIPPET_MAX_BYTES + 128, "cap honored");
        assert!(
            capped.contains("lines truncated"),
            "truncation note: {}",
            &capped[capped.len() - 80..]
        );
    }
}
