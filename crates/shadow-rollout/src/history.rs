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

use crate::flock::FlockGuard;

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

/// The best-effort exclusive history lock on the ROOT DIRECTORY — not on
/// `history.jsonl` itself: the rewrite publishes by rename, which swaps the
/// file's inode, so a lock held on the old inode stops guarding anything
/// (two writers could sit in the critical section on successive inodes).
/// The directory inode is stable for the root's lifetime, so one flock
/// serializes every submission through it, with no sidecar lock file to
/// clean.
///
/// Flock REFUSAL degrades to `None` (review F-10): on a filesystem whose
/// flock is unsupported, the pre-lock code recorded every submission and
/// the lock must never turn that into a silent stop at the cap — the
/// unlocked path re-accepts the narrow lost-entry window. A failure
/// OPENING the root stays an error: that is a genuine I/O problem, not a
/// missing locking feature. Without flock at all (Windows) this is `None`,
/// the same recorded limitation as the session face's `FlockGuard`.
#[cfg(unix)]
fn lock_history_best_effort(root: &Path) -> io::Result<Option<FlockGuard>> {
    std::fs::create_dir_all(root)?;
    Ok(FlockGuard::lock_existing(root).ok())
}

/// No-op lock on platforms without flock (Windows): same recorded
/// limitation as the session face's `FlockGuard`. Every submission still
/// publishes atomically (O_APPEND line or temp + rename); only concurrent
/// cross-process submissions can lose a racing entry there.
// Signature parity with the unix face (shared caller); no flock here means the
// answer is always None, so the Result is never Err.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the unix face returns io::Result and the caller is shared; changing this signature would split it"
)]
fn lock_history_best_effort(_root: &Path) -> io::Result<Option<FlockGuard>> {
    Ok(None)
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
    /// [`HISTORY_MAX_ENTRIES`]. EVERY submission holds the best-effort
    /// history lock across the whole read→write decision (review F-1: the
    /// under-cap O_APPEND path used to run unlocked, so an entry could land
    /// on the old inode while a concurrent at-cap rewrite sat between its
    /// re-read and its rename). Under the cap the write is still a single
    /// O_APPEND line; at the cap the count never drops back below the cap,
    /// so every submission there is a locked read→rename rewrite (review
    /// RO-4). Without a working lock (no-flock platforms and filesystems,
    /// review F-10's recorded degrade) cross-process submission ordering
    /// stays undefined — recorded, not overstated. A blank display is
    /// refused — an empty submission never enters history.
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
        let _lock = lock_history_best_effort(&self.root)?;
        let mut entries = self.read_all();
        if entries.len() < HISTORY_MAX_ENTRIES {
            return self.append_line(&entry);
        }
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

    /// Atomically rewrites the file through the shared atomic-write face
    /// (temp sibling + fsync + rename + failure cleanup): pages hit the
    /// disk before the rename swaps the file in, so a crash never publishes
    /// an empty or truncated history, and the `.shadow` root never
    /// accumulates staging residue.
    fn write_all(&self, entries: &[HistoryEntry]) -> io::Result<()> {
        std::fs::create_dir_all(&self.root)?;
        // The shared atomic-write face: a process-unique staging sibling +
        // fsync + rename (two concurrent rewrites never truncate each
        // other's staging file, and a crash can only land a fully durable
        // history); a failed write clears its staging file.
        let mut bytes = Vec::new();
        for entry in entries {
            writeln!(bytes, "{}", serde_json::to_string(entry)?)?;
        }
        crate::atomic::write_file(&self.path(), &bytes)
    }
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
        // trimmed and the newest sits at the tail. The trim is witnessed on
        // the PARSED entries (review RO-8: the old `!raw.contains("p0\n")`
        // was trivially true — a serialized display is followed by `"`, not
        // a newline — so dropping the newest entry instead also passed).
        let (dir, _guard) = temp_root();
        let log = HistoryLog::new(&dir);
        for i in 0..HISTORY_MAX_ENTRIES {
            log.append(&format!("p{i}"), "s1", ts(u64::try_from(i).expect("fits")))
                .expect("append succeeds");
        }
        log.append("p-new", "s1", ts(1000))
            .expect("append succeeds");
        let entries = log.recent("s1");
        assert_eq!(entries.len(), HISTORY_MAX_ENTRIES);
        assert_eq!(
            entries.iter().map(|e| e.display.as_str()).max(),
            Some("p99"),
            "the newest pre-trim entry survives"
        );
        assert!(
            !entries.iter().any(|e| e.display == "p0"),
            "the oldest entry is gone"
        );
        assert_eq!(entries.first().map(|e| e.display.as_str()), Some("p-new"));
    }

    #[cfg(unix)]
    #[test]
    fn test_concurrent_full_history_appends_never_lose_entries() {
        // At the cap every submission rewrites the file, so the rewrite holds
        // the exclusive history lock across read→rename (review RO-4): two
        // handles submitting concurrently at the cap keep every entry. Unix
        // only — without flock this guarantee does not exist (same recorded
        // limitation as the session face's FlockGuard).
        let (dir, _guard) = temp_root();
        let a = HistoryLog::new(&dir);
        let b = HistoryLog::new(&dir);
        for i in 0..HISTORY_MAX_ENTRIES as u64 {
            a.append(&format!("seed{i}"), "s0", ts(i))
                .expect("seed appends");
        }
        let handle_a = std::thread::spawn(move || {
            for i in 0..25u64 {
                a.append(&format!("full-a{i}"), "sa", ts(1000 + i * 2))
                    .expect("full-a appends");
            }
        });
        let b_writer = b.clone();
        let handle_b = std::thread::spawn(move || {
            for i in 0..25u64 {
                b_writer
                    .append(&format!("full-b{i}"), "sb", ts(1000 + i * 2 + 1))
                    .expect("full-b appends");
            }
        });
        handle_a.join().expect("a joins");
        handle_b.join().expect("b joins");
        let entries = b.recent("sb");
        assert_eq!(entries.len(), HISTORY_MAX_ENTRIES, "the cap holds");
        let displays: std::collections::HashSet<&str> =
            entries.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(
            displays.len(),
            HISTORY_MAX_ENTRIES,
            "no entry was duplicated or dropped by a racing rewrite"
        );
        for i in 0..25u64 {
            assert!(
                displays.contains(&format!("full-a{i}").as_str()),
                "a{i} survived the concurrent rewrites"
            );
            assert!(
                displays.contains(&format!("full-b{i}").as_str()),
                "b{i} survived the concurrent rewrites"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_concurrent_mixed_history_appends_no_loss() {
        // The lock covers EVERY submission, not just the both-at-cap
        // topology (review F-1): the old shape let a below-cap O_APPEND
        // entry land on the old inode while a concurrent at-cap rewrite sat
        // between its re-read and its rename. The witness is the two
        // threads' FINAL submissions — the two most recent arrivals, which
        // a swallowed window would drop (the trim only ever removes the
        // oldest disk positions, never the newest arrivals).
        let (dir, _guard) = temp_root();
        let a = HistoryLog::new(&dir);
        let b = HistoryLog::new(&dir);
        for i in 0..(HISTORY_MAX_ENTRIES as u64 - 1) {
            a.append(&format!("seed{i}"), "s0", ts(i))
                .expect("seed appends");
        }
        let handle_a = std::thread::spawn(move || {
            let mut last = String::new();
            for i in 0..30u64 {
                last = format!("mix-a{i}");
                a.append(&last, "sa", ts(1000 + i)).expect("a appends");
            }
            last
        });
        let path = b.path();
        let handle_b = std::thread::spawn(move || {
            let mut last = String::new();
            for i in 0..30u64 {
                last = format!("mix-b{i}");
                b.append(&last, "sb", ts(2000 + i)).expect("b appends");
            }
            last
        });
        let last_a = handle_a.join().expect("a joins");
        let last_b = handle_b.join().expect("b joins");
        // Disk order is oldest-first; parse the raw file so the newest
        // arrivals are witnessed at the TAIL positions the trim protects.
        let raw = std::fs::read_to_string(&path).expect("history file");
        let entries: Vec<HistoryEntry> = raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(entries.len(), HISTORY_MAX_ENTRIES, "the cap holds");
        let displays: std::collections::HashSet<&str> =
            entries.iter().map(|e| e.display.as_str()).collect();
        assert_eq!(
            displays.len(),
            HISTORY_MAX_ENTRIES,
            "no duplicated or dropped entry in the mixed race"
        );
        // Arrival order: the 99 seeds land first (serially, before the
        // threads start), then the 60 mix entries interleave. The cap trim
        // drops the 59 OLDEST arrivals — all seeds — so every mix entry
        // surviving is deterministic; a swallowed rewrite window would
        // drop a mix entry while LATER arrivals survive.
        for i in 0..30u64 {
            assert!(
                displays.contains(&format!("mix-a{i}").as_str()),
                "a{i} survived the mixed race"
            );
            assert!(
                displays.contains(&format!("mix-b{i}").as_str()),
                "b{i} survived the mixed race"
            );
        }
        assert!(
            displays.contains(last_a.as_str()) && displays.contains(last_b.as_str()),
            "both final submissions survive: (a={last_a}, b={last_b})"
        );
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
