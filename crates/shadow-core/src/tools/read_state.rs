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
//! read, the same face as CC's compact-time clear). The mtime stored is the
//! value observed AT READ TIME, never the wall clock, so any later external
//! touch is detectable by comparison.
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
    /// A fresh shared ledger for the production assembly faces.
    #[must_use]
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Deep-copies the ledger for a subagent child context: the child sees
    /// everything the parent observed; the child's own updates stay local.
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

    /// Records a `read` observation: `content` is the exact text the tool
    /// returned for the window (`offset`/`limit` as requested — `None`s
    /// mean a full read). Over-cap content degrades the entry to
    /// hash-only (`content: None` — the enforcement gate is unaffected,
    /// the change notice loses its snippet).
    pub fn record_read(&self, path: &Path, content: &str, offset: Option<u64>, limit: Option<u64>) {
        let mtime_ms = current_mtime_ms(path);
        self.insert(
            path,
            ReadStateEntry {
                content: capped_content(content),
                hash: content_hash(content.as_bytes()),
                mtime_ms,
                offset,
                limit,
                source: EntrySource::Read,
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
            },
        );
    }

    /// The enforcement gate for the disk-writing tools. `Ok` when the write
    /// may proceed: the target does not exist (create face — CC's ENOENT
    /// arm), the disk has not moved past the entry's observation, or the
    /// mtime advanced while the content hash is unchanged (the false
    /// positive of sync/antivirus tools, CC FileEditTool.ts:290-310).
    ///
    /// # Errors
    ///
    /// Returns the rejection text for the two refusal faces: no entry for
    /// an existing file ([`NOT_READ_MESSAGE`]) or a stale observation whose
    /// disk content differs ([`MODIFIED_MESSAGE`]). A stat or read failure
    /// on an existing target surfaces the cause (fail-closed: an
    /// unverifiable target must not be written blind).
    pub fn check_write(&self, path: &Path) -> Result<(), String> {
        let mtime_ms = match std::fs::metadata(path) {
            // The create-file arm: a brand-new path needs no prior read.
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
            Ok(meta) => mtime_of(&meta),
        };
        let entry = {
            let mut inner = self.lock();
            let entry = inner.entries.get(path).cloned();
            if entry.is_some() {
                touch(&mut inner, path);
            }
            entry
        };
        let Some(entry) = entry else {
            return Err(NOT_READ_MESSAGE.to_owned());
        };
        if mtime_ms <= entry.mtime_ms {
            return Ok(());
        }
        // The mtime moved: compare content before refusing (the mtime
        // false-positive arm). Hash-only entries compare equally well.
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        if content_hash(&bytes) == entry.hash {
            // Same content under a newer mtime: refresh the observation so
            // the check does not re-read the file on every edit.
            if let Ok(mut inner) = self.inner.lock()
                && let Some(entry) = inner.entries.get_mut(path)
            {
                entry.mtime_ms = mtime_ms;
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
        let mtime_ms = match std::fs::metadata(path) {
            Err(_) => return false,
            Ok(meta) => mtime_of(&meta),
        };
        let mut inner = self.lock();
        let Some(entry) = inner.entries.get(path) else {
            return false;
        };
        let hit = entry.source == EntrySource::Read
            && entry.offset == offset
            && entry.limit == limit
            && mtime_ms == entry.mtime_ms;
        if hit {
            touch(&mut inner, path);
        }
        hit
    }

    /// The turn-loop change scan: every FULL observation is stat'd (a
    /// windowed read is skipped — CC skips offset/limit-bearing entries);
    /// this includes post-edit entries, so a file the model wrote and the
    /// operator then touched still surfaces (CC's Edit leaves
    /// `offset=undefined` and stays in the changed-files scan). A moved
    /// mtime triggers a re-read and hash comparison. Unchanged content
    /// only refreshes the entry (the touched-but-not-modified arm — no
    /// notice, no rescan next request); genuinely changed files produce a
    /// [`ChangedFile`] and refresh the entry to the new disk state
    /// (drain-once). Only a deleted file is evicted — a transient stat or
    /// read failure leaves the entry alone, or an atomic-save race would
    /// strand the next edit behind [`NOT_READ_MESSAGE`] (CC PR #18525).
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
            let mtime_ms = match std::fs::metadata(&path) {
                // Deleted for real: evict (the only eviction face).
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.evict(&path);
                    continue;
                }
                // Transient stat failure: keep the entry, skip this round.
                Err(_) => continue,
                Ok(meta) => mtime_of(&meta),
            };
            if mtime_ms <= entry.mtime_ms {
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
                if let Ok(mut inner) = self.inner.lock()
                    && let Some(entry) = inner.entries.get_mut(&path)
                {
                    entry.mtime_ms = mtime_ms;
                }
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
                None => format!(
                    "Note: {} was modified, either by the user or by a linter. \
                     This change was intentional, so make sure to take it into \
                     account as you proceed (ie. don't revert it unless the user \
                     asks you to). Don't tell the user this, since they are \
                     already aware. The file is too large for a change snippet; \
                     read it again to see its current contents.",
                    path.display()
                ),
            };
            // Drain-once: the entry refreshes to the new disk state, so the
            // next scan is silent until another external change lands. The
            // source is PRESERVED (a post-edit entry stays Write — its
            // dedup eligibility must not change); an over-cap refresh
            // degrades the entry to hash-only, same as a fresh record.
            self.insert(
                &path,
                ReadStateEntry {
                    content: capped_content(&new_text),
                    hash,
                    mtime_ms,
                    offset: None,
                    limit: None,
                    source: entry.source,
                },
            );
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
        let mut inner = self.lock();
        if let Some(removed) = inner.entries.remove(path) {
            inner.total_text_bytes -= text_cost(&removed);
        }
        inner.order.retain(|candidate| candidate != path);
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
        // Line-boundary truncation with the remaining-line count (CC shape).
        let cutoff = out[..SNIPPET_MAX_BYTES]
            .rfind('\n')
            .unwrap_or(SNIPPET_MAX_BYTES);
        let kept_lines = out[..cutoff].lines().count();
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
        if let Ok(mut inner) = self.inner.lock()
            && let Some(entry) = inner.entries.get_mut(path)
        {
            entry.mtime_ms = entry.mtime_ms.saturating_sub(by_ms);
        }
    }

    /// Test seam: clones one entry out for assertions.
    pub(crate) fn test_entry(&self, path: &Path) -> Option<ReadStateEntry> {
        self.lock().entries.get(path).cloned()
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
        // The tool's post-write bookkeeping.
        tracker.record_write(&path, "v2");
        tracker.check_write(&path).expect("post-write entry passes");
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
        assert!(
            tracker.scan_changes().is_empty(),
            "drain-once: no second notice"
        );
        // The refreshed entry admits the follow-up write without a re-read.
        tracker.check_write(&path).expect("post-scan entry passes");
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
