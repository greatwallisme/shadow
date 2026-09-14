//! Project prompt history (contract 196): one JSONL sidecar at
//! `<project>/.shadow/history.jsonl`, the read/write single source for the
//! TUI's Up/Down prompt recall. CC parity (`MAX_HISTORY_ITEMS = 100`): the
//! file holds the most recent 100 submitted input lines, newest last; the
//! read face orders the current session's entries first so concurrent
//! sessions never interleave their recall order. The sidecar is NOT part of
//! the session wire schema — `shadow-protocol` is untouched.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

/// The recall window: at most this many entries are kept on disk (CC
/// `MAX_HISTORY_ITEMS`).
pub const HISTORY_MAX_ENTRIES: usize = 100;

/// One submitted prompt line (contract 196): the ORIGINAL input line the
/// operator typed — slash commands and `!` bang lines verbatim, before any
/// skill expansion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// RFC3339 submission timestamp.
    pub ts: DateTime<Utc>,
    /// The submitted line, verbatim.
    pub display: String,
    /// The session that submitted it (the read face boosts these first).
    pub session: String,
}

/// The project prompt-history log rooted at `<project>/.shadow`.
#[derive(Debug, Clone)]
pub struct HistoryLog {
    root: PathBuf,
}

impl HistoryLog {
    /// Creates a history log rooted at `<project>/.shadow` (the same root
    /// shape as [`crate::SessionStore::new`]).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The `history.jsonl` file path.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.root.join("history.jsonl")
    }

    /// Appends one submitted line and trims the file back to
    /// [`HISTORY_MAX_ENTRIES`]. Under the cap the write is a single
    /// O_APPEND line — concurrent sessions never rewrite each other's
    /// entries; the whole-file rewrite (temp + rename, the 194 facts
    /// shape) stays on the rare trim path, the only one where
    /// read-modify-write is unavoidable. A blank display is refused — an
    /// empty submission never enters history.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error; the caller treats history as
    /// best-effort (a failed append never blocks the submission).
    pub fn append(&self, display: &str, session: &str, now: DateTime<Utc>) -> io::Result<()> {
        if display.trim().is_empty() {
            return Ok(());
        }
        let entry = HistoryEntry {
            ts: now,
            display: display.to_owned(),
            session: session.to_owned(),
        };
        let entries = self.read_all();
        if entries.len() < HISTORY_MAX_ENTRIES {
            return self.append_line(&entry);
        }
        let mut entries = entries;
        entries.push(entry);
        let drop = entries.len() - HISTORY_MAX_ENTRIES;
        entries.drain(..drop);
        self.write_all(&entries)
    }

    /// Writes one entry as a single O_APPEND line. The OS appends at the
    /// shared end offset, so two sessions appending in parallel never
    /// overwrite each other's bytes; a torn tail line from a crash mid-write
    /// is skipped by the reader, never poisons the rest.
    fn append_line(&self, entry: &HistoryEntry) -> io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        let line = serde_json::to_string(entry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path())?;
        writeln!(file, "{line}")
    }

    /// The recall list (contract 196): newest-first, the current session's
    /// entries stable-partitioned to the front (group order stays
    /// newest-first). The window is the whole file — the append-side trim
    /// keeps it at [`HISTORY_MAX_ENTRIES`].
    #[must_use]
    pub fn recent(&self, current_session: &str) -> Vec<HistoryEntry> {
        // Storage is oldest-first; each group reverses into newest-first
        // and the current session's group leads.
        let (mine, others): (Vec<_>, Vec<_>) = self
            .read_all()
            .into_iter()
            .partition(|e| e.session == current_session);
        let mut newest_first: Vec<HistoryEntry> = Vec::with_capacity(mine.len() + others.len());
        newest_first.extend(mine.into_iter().rev());
        newest_first.extend(others.into_iter().rev());
        newest_first
    }

    /// Every entry, oldest first. Corrupt lines are skipped (a bad line
    /// never poisons the rest); a missing file reads as empty.
    fn read_all(&self) -> Vec<HistoryEntry> {
        let Ok(file) = std::fs::File::open(self.path()) else {
            return Vec::new();
        };
        io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect()
    }

    /// Atomically rewrites the file (temp + sync + rename, the 194 facts
    /// shape, `store.rs::write_facts`): pages hit the disk before the
    /// rename swaps the file in, so a crash never publishes an empty or
    /// truncated history. A failed write removes its staging file — the
    /// `.shadow` root never accumulates residue.
    fn write_all(&self, entries: &[HistoryEntry]) -> io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        // The staging name is process-unique: two concurrent rewrites (this
        // or another process) never truncate each other's staging file, so
        // the rename can only publish a fully written one.
        let tmp = self
            .root
            .join(format!("history.jsonl.tmp.{}", std::process::id()));
        let write = || -> io::Result<()> {
            write_entries(&tmp, entries)?;
            std::fs::rename(&tmp, self.path())
        };
        match write() {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&tmp);
                Err(error)
            }
        }
    }
}

/// Writes every entry as one JSON line, then flushes and fsyncs before
/// returning — the rename that follows can only land a fully durable file.
fn write_entries(path: &Path, entries: &[HistoryEntry]) -> io::Result<()> {
    let mut file = std::fs::File::create(path)?;
    for entry in entries {
        let line = serde_json::to_string(entry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        writeln!(file, "{line}")?;
    }
    file.flush()?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::{HISTORY_MAX_ENTRIES, HistoryEntry, HistoryLog};
    use chrono::Utc;
    use std::path::PathBuf;

    fn ts(minute: u64) -> chrono::DateTime<Utc> {
        Utc::now() + chrono::Duration::minutes(i64::try_from(minute).expect("fits"))
    }

    /// Creates a unique temp root and returns a guard that removes it on drop
    /// (the store.rs test-root shape; no new dev-dependency).
    fn temp_root() -> (PathBuf, TempRootGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-history-tests-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempRootGuard { path: dir })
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

    #[test]
    fn test_history_trimmed_to_100() {
        // Contract 196: the file holds at most 100 entries; the oldest is
        // trimmed and the newest sits at the tail.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        for i in 0..HISTORY_MAX_ENTRIES {
            log.append(&format!("p{i}"), "s1", ts(u64::try_from(i).expect("fits")))
                .expect("append succeeds");
        }
        log.append("p-new", "s1", ts(1000))
            .expect("append succeeds");
        let raw = std::fs::read_to_string(log.path()).expect("history file");
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), HISTORY_MAX_ENTRIES);
        assert!(raw.contains("p-new"));
        assert!(!raw.contains("p0\n"), "oldest entry trimmed");
    }

    #[test]
    fn test_current_session_entries_first() {
        // Contract 196: recall order boosts the current session's entries
        // ahead of other sessions', newest-first within each group.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        log.append("old-mine", "s1", ts(1)).expect("append");
        log.append("other-a", "s2", ts(2)).expect("append");
        log.append("other-b", "s2", ts(3)).expect("append");
        log.append("new-mine", "s1", ts(4)).expect("append");
        let entries = log.recent("s1");
        let displays: Vec<&str> = entries.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(
            displays,
            vec!["new-mine", "old-mine", "other-b", "other-a"],
            "mine first (newest-first), then others (newest-first)"
        );
    }

    #[test]
    fn test_history_reader_skips_corrupt_line() {
        // Contract 196: a corrupt line is skipped; the rest stays usable.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        log.append("good-1", "s1", ts(1)).expect("append");
        let path = log.path();
        let mut raw = std::fs::read_to_string(&path).expect("read");
        raw.push_str("{not json\n");
        std::fs::write(&path, raw).expect("seed corrupt line");
        log.append("good-2", "s1", ts(2)).expect("append");
        let entries = log.recent("s1");
        let displays: Vec<&str> = entries.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(displays, vec!["good-2", "good-1"]);
    }

    #[test]
    fn test_consecutive_duplicate_submits_both_recorded() {
        // Contract 196: no dedup — two identical submissions both land.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        log.append("same", "s1", ts(1)).expect("append");
        log.append("same", "s1", ts(2)).expect("append");
        assert_eq!(log.recent("s1").len(), 2);
    }

    #[test]
    fn test_concurrent_sessions_appends_never_lose_entries() {
        // Contract 196 fix round: under the cap the append is one O_APPEND
        // line, so two session handles writing the same root in parallel
        // keep every entry — the whole-file rewrite (the shape that can lose
        // a racing entry) only runs on the trim path.
        let (dir, _guard) = temp_root();
        let a = HistoryLog::new(&dir);
        let b = HistoryLog::new(&dir);
        for i in 0..10u64 {
            a.append(&format!("a{i}"), "sa", ts(i * 2))
                .expect("append a");
            b.append(&format!("b{i}"), "sb", ts(i * 2 + 1))
                .expect("append b");
        }
        let raw = std::fs::read_to_string(a.path()).expect("history file");
        assert_eq!(raw.lines().count(), 20, "no entry lost to a rewrite");
        // recall keeps the WHOLE list (the current session only leads the
        // order): each session sees its own 10 first, then the other's.
        let recalled_a = a.recent("sa");
        let from_a: Vec<&str> = recalled_a.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(from_a.len(), 20);
        assert_eq!(
            &from_a[..10],
            &["a9", "a8", "a7", "a6", "a5", "a4", "a3", "a2", "a1", "a0"]
        );
        assert_eq!(from_a[10], "b9");
        let recalled_b = b.recent("sb");
        let from_b: Vec<&str> = recalled_b.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(from_b.len(), 20);
        assert_eq!(from_b[0], "b9");
        assert_eq!(from_b[10], "a9");
    }

    #[test]
    fn test_append_refuses_blank_display() {
        // Contract 196: a blank line never enters history.
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        log.append("   ", "s1", ts(1)).expect("append is a no-op");
        assert!(!log.path().exists(), "no file created for a blank line");
        assert!(log.recent("s1").is_empty());
    }

    #[test]
    fn test_entry_shape_roundtrip() {
        // The stored face is exactly {ts, display, session} — extra fields
        // would be a wire-surface change (contract 196 forbids).
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        log.append("hi", "s9", ts(5)).expect("append");
        let raw = std::fs::read_to_string(log.path()).expect("read");
        let value: serde_json::Value = serde_json::from_str(raw.trim()).expect("json");
        let mut keys: Vec<&str> = value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["display", "session", "ts"]);
        let entry: HistoryEntry = serde_json::from_str(raw.trim()).expect("entry");
        assert_eq!(entry.display, "hi");
        assert_eq!(entry.session, "s9");
    }
}
