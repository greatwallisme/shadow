//! The metrics JSONL appender: schema single-sourced in
//! `shadow_protocol::metrics_log`. One file per session (or per process when
//! session-less) under `<home>/metrics/`, throttled to every 5th sample in
//! the steady state and every sample inside an alert window; bounded by size
//! rotation plus age garbage collection.

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};

use shadow_protocol::metrics_log::{MetricsLogHeader, MetricsSampleRecord};

/// One metrics file's size cap before rotation (8 MiB).
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Rotated generations kept per session (`<name>.jsonl`, `.1`, `.2`).
const MAX_GENERATIONS: u32 = 3;
/// Steady-state flush cadence: every Nth sample lands on disk.
const STEADY_FLUSH_EVERY: u32 = 5;

/// The appender. Writes are small appends on the sampler task — sync IO at
/// this cadence stays far inside the budget.
#[derive(Debug)]
pub struct MetricsWriter {
    path: PathBuf,
    /// The session the file is named after (re-stamped on rotated headers).
    session_id: Option<String>,
    file: std::fs::File,
    written: u64,
    seen: u32,
    /// Set when a rotation could not open its fresh file (2026-10-22 review
    /// fix): further rotations are suspended so the rename cascade cannot
    /// unlink the inode this writer is still appending through.
    rotation_blocked: bool,
}

impl MetricsWriter {
    /// Opens (creating) the metrics file for `session_id` (or the process
    /// pid when session-less), writes the header line, and GCs aged files.
    /// Returns `Err` only when the directory is unusable.
    pub fn open(dir: &Path, session_id: Option<&str>, keep_days: u64) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        gc_aged(dir, keep_days);
        let name = session_id.map_or_else(
            || format!("process-{}.jsonl", std::process::id()),
            |id| format!("{id}.jsonl"),
        );
        let path = dir.join(name);
        let session_id = session_id.map(str::to_owned);
        let file = open_with_header(&path, session_id.as_deref())?;
        let written = file.metadata().map_or(0, |meta| meta.len());
        Ok(Self {
            path,
            session_id,
            file,
            written,
            seen: 0,
            rotation_blocked: false,
        })
    }

    /// Appends one sample under the cadence discipline: every sample in an
    /// alert window, every `STEADY_FLUSH_EVERY`th otherwise.
    pub fn maybe_append(&mut self, sample: &MetricsSampleRecord, alert_window: bool) {
        self.seen = self.seen.wrapping_add(1);
        if !alert_window && !self.seen.is_multiple_of(STEADY_FLUSH_EVERY) {
            return;
        }
        if self.written >= MAX_FILE_BYTES && !self.rotation_blocked {
            self.rotate();
        }
        let Ok(mut line) = serde_json::to_string(sample) else {
            return;
        };
        line.push('\n');
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.written = self
                .written
                .saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
        }
    }

    /// Rotates generations: `.2` dropped, `.1` → `.2`, current → `.1`, and a
    /// fresh file (with a new header) opened.
    ///
    /// A failure to open the fresh file is terminal for rotation (2026-10-22
    /// review fix). The former code renamed the base away and returned with
    /// `self.file` still on the RENAMED inode and `written` still past the
    /// cap, so every later `maybe_append` re-ran the cascade: `.1` became
    /// `.2`, and the next pass `remove_file`d `.2` — unlinking the very file
    /// the writer was appending through. The history and every later sample
    /// vanished. Now the writer keeps its current inode and stops rotating
    /// until a later open lands, so the worst case is one oversized file
    /// instead of silent data loss.
    fn rotate(&mut self) {
        let base = self.path.clone();
        let previous = self.path.clone();
        for generation in (1..MAX_GENERATIONS).rev() {
            let from = rotated(&base, generation);
            let to = rotated(&base, generation + 1);
            if from.exists() {
                if generation + 1 >= MAX_GENERATIONS {
                    let _ = std::fs::remove_file(&from);
                } else {
                    let _ = std::fs::rename(&from, &to);
                }
            }
        }
        let _ = std::fs::rename(&base, rotated(&base, 1));
        let Ok(file) = open_with_header(&base, self.session_id.as_deref()) else {
            // The base file is gone (renamed to `.1`) and no new one could be
            // opened. Keep appending through the CURRENT handle — it is the
            // live inode — and block further rotations so the cascade cannot
            // unlink it. `written` is left above the cap on purpose: it is
            // what makes the block below hold.
            self.rotation_blocked = true;
            tracing::warn!(
                path = %previous.display(),
                "diagnostics could not open a rotated metrics file; \
                 keeping the current one and suspending rotation"
            );
            return;
        };
        self.written = file.metadata().map_or(0, |meta| meta.len());
        self.file = file;
        self.rotation_blocked = false;
    }
}

/// Opens `path` for append, writing the `MetricsLogHeader` only when the
/// file has no COMPLETE header yet: the format is one header line per file,
/// so a session revisited in one process (A -> B -> A) keeps appending under
/// its original header, and every rotated-in generation starts with one.
///
/// "No complete header" is not `len() == 0` (2026-10-22 review fix): a crash
/// or a full disk during the header's `write_all` leaves a non-empty file
/// whose first line is a fragment, and the next run would append samples onto
/// it — permanently breaking the first-line-is-a-header format with no way
/// to recover. The check below parses the first line instead, and terminally
/// truncates a fragment so exactly one real header lands.
fn open_with_header(path: &Path, session_id: Option<&str>) -> std::io::Result<std::fs::File> {
    let has_header = first_line_is_header(path)?;
    let mut file = if has_header {
        std::fs::OpenOptions::new().append(true).open(path)?
    } else {
        // `create + write` truncates any fragment the previous run left, so
        // the header is written exactly once into an empty file. Truncating
        // is safe here: a file without a complete header holds no valid
        // sample either (the first line must be the header).
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?
    };
    if !has_header {
        let header = MetricsLogHeader::new(
            session_id.map(str::to_owned),
            std::process::id(),
            chrono::Utc::now(),
            env!("CARGO_PKG_VERSION").to_owned(),
            crate::incident::platform_word(),
        );
        let mut line = serde_json::to_string(&header)?;
        line.push('\n');
        file.write_all(line.as_bytes())?;
    }
    Ok(file)
}

/// Whether `path`'s FIRST line parses as a [`MetricsLogHeader`] (2026-10-22
/// review fix). A missing or empty file, or a first line that is a partial
/// write, all report `false` — the caller then creates a fresh header.
fn first_line_is_header(path: &Path) -> std::io::Result<bool> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut first = String::new();
    std::io::BufReader::new(file).read_line(&mut first)?;
    if first.is_empty() {
        return Ok(false);
    }
    // A partial write has no newline: it cannot be a complete record.
    if !first.ends_with('\n') {
        return Ok(false);
    }
    Ok(serde_json::from_str::<MetricsLogHeader>(first.trim_end()).is_ok())
}

/// The rotated generation path (`<name>.jsonl.1`).
fn rotated(base: &Path, generation: u32) -> PathBuf {
    let mut name = base.as_os_str().to_owned();
    name.push(format!(".{generation}"));
    PathBuf::from(name)
}

/// Deletes metrics files older than `keep_days` (best effort).
fn gc_aged(dir: &Path, keep_days: u64) {
    let cutoff = std::time::SystemTime::now()
        - std::time::Duration::from_secs(keep_days.saturating_mul(86_400));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let aged = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff);
        if aged {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use shadow_protocol::metrics_log::{METRICS_LOG_FORMAT_ID, METRICS_LOG_VERSION};

    fn sample(offset_secs: i64) -> MetricsSampleRecord {
        MetricsSampleRecord {
            ts: DateTime::from_timestamp(1_700_000_000, 0).expect("epoch")
                + chrono::Duration::seconds(offset_secs),
            rss_bytes: 42_000_000,
            vms_bytes: 100_000_000,
            cpu_milli_pct: 3_000,
            threads: 4,
            fds: Some(30),
            loop_lag_ms: Some(1),
            hot_threads: Vec::new(),
            thread_roles: None,
            memory: None,
            watcher: None,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("shadow-debug-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn test_metrics_log_writer_roundtrip() {
        let dir = temp_dir("roundtrip");
        let mut writer = MetricsWriter::open(&dir, Some("session-x"), 7).expect("opens");
        for index in 0..5 {
            writer.maybe_append(&sample(index), true);
        }
        drop(writer);
        let body = std::fs::read_to_string(dir.join("session-x.jsonl")).expect("reads");
        let mut lines = body.lines();
        let header: MetricsLogHeader =
            serde_json::from_str(lines.next().expect("header line")).expect("header parses");
        assert_eq!(header.format, METRICS_LOG_FORMAT_ID);
        assert_eq!(header.version, METRICS_LOG_VERSION);
        assert_eq!(header.session_id.as_deref(), Some("session-x"));
        let records: Vec<MetricsSampleRecord> = lines
            .map(|line| serde_json::from_str(line).expect("record parses"))
            .collect();
        assert_eq!(records.len(), 5);
        assert_eq!(records[0].rss_bytes, 42_000_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_metrics_log_throttle_flush() {
        let dir = temp_dir("throttle");
        let mut writer = MetricsWriter::open(&dir, Some("session-y"), 7).expect("opens");
        for index in 0..10 {
            writer.maybe_append(&sample(index), false);
        }
        for index in 10..13 {
            writer.maybe_append(&sample(index), true);
        }
        drop(writer);
        let body = std::fs::read_to_string(dir.join("session-y.jsonl")).expect("reads");
        let records = body.lines().count() - 1;
        // Steady: samples 5 and 10 land (every 5th); alert window: 11/12/13
        // all land.
        assert_eq!(
            records, 5,
            "steady throttles, alert window flushes: {records}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_metrics_log_rotation_cap() {
        let dir = temp_dir("rotate");
        let mut writer = MetricsWriter::open(&dir, Some("session-z"), 7).expect("opens");
        writer.written = MAX_FILE_BYTES;
        writer.maybe_append(&sample(0), true);
        writer.written = MAX_FILE_BYTES;
        writer.maybe_append(&sample(1), true);
        writer.written = MAX_FILE_BYTES;
        writer.maybe_append(&sample(2), true);
        writer.written = MAX_FILE_BYTES;
        writer.maybe_append(&sample(3), true);
        drop(writer);
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir reads")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert!(
            files.len() <= usize::try_from(MAX_GENERATIONS).unwrap_or(3),
            "generations stay capped: {files:?}"
        );
        assert!(files.contains(&"session-z.jsonl".to_owned()));
        let body = std::fs::read_to_string(dir.join("session-z.jsonl")).expect("reads");
        let first = body.lines().next().expect("rotated file has a first line");
        assert!(
            serde_json::from_str::<MetricsLogHeader>(first).is_ok(),
            "a rotated-in generation starts with its header: {first}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_metrics_revisited_session_keeps_one_header() {
        // review_tmp #6: A -> B -> A in one process re-opens A's file; the
        // format is one header line per file, every later line a sample.
        let dir = temp_dir("revisit");
        for session in ["session-a", "session-b", "session-a"] {
            let mut writer = MetricsWriter::open(&dir, Some(session), 7).expect("opens");
            writer.maybe_append(&sample(0), true);
        }
        let body = std::fs::read_to_string(dir.join("session-a.jsonl")).expect("reads");
        let headers = body
            .lines()
            .filter(|line| serde_json::from_str::<MetricsLogHeader>(line).is_ok())
            .count();
        assert_eq!(headers, 1, "{body}");
        let samples = body
            .lines()
            .skip(1)
            .filter(|line| serde_json::from_str::<MetricsSampleRecord>(line).is_ok())
            .count();
        assert_eq!(samples, 2, "both visits' samples land under the one header");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_partial_header_fragment_is_repaired_not_appended_to() {
        // 2026-10-22 review fix: the old `len() == 0` test treated a
        // crash-truncated header as already present, so the next run appended
        // samples onto the fragment and the file's first line parsed as
        // neither header nor sample forever.
        let dir = temp_dir("partial-header");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("session-p.jsonl");
        std::fs::write(&path, r#"{"format":"shadow-metrics-lo"#).expect("fragment");
        let mut writer = MetricsWriter::open(&dir, Some("session-p"), 7).expect("opens");
        writer.maybe_append(&sample(0), true);
        let body = std::fs::read_to_string(&path).expect("reads");
        let first = body.lines().next().expect("has first line");
        assert!(
            serde_json::from_str::<MetricsLogHeader>(first).is_ok(),
            "the fragment is replaced by a real header: {first}"
        );
        assert!(
            !body.contains("shadow-metrics-lo\""),
            "the partial fragment is gone: {body}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_blocked_rotation_keeps_the_live_inode() {
        // 2026-10-22 review fix: when the fresh file cannot be opened after
        // the rename, the writer used to keep appending through the RENAMED
        // inode with `written` still past the cap, so every later append
        // re-ran the cascade — `.1` became `.2` and the next pass
        // `remove_file`d `.2`, unlinking the file still being written.
        //
        // The reproduction needs rename to succeed while create fails (the
        // ENOSPC shape), which a test cannot stage portably, so this pins the
        // GUARD the fix introduced: once rotation is blocked, no further
        // cascade runs and every sample keeps landing.
        let dir = temp_dir("blocked-rotation");
        std::fs::create_dir_all(&dir).expect("dir");
        let mut writer = MetricsWriter::open(&dir, Some("session-r"), 7).expect("opens");
        writer.written = MAX_FILE_BYTES;
        // Enter the state a failed fresh-open leaves behind: the live inode
        // has been renamed to `.1` and rotation is suspended.
        std::fs::rename(dir.join("session-r.jsonl"), dir.join("session-r.jsonl.1"))
            .expect("rename");
        writer.rotation_blocked = true;
        for index in 0..4 {
            writer.maybe_append(&sample(index), true);
        }
        assert!(
            !dir.join("session-r.jsonl.2").exists(),
            "a blocked rotation never advances the cascade"
        );
        let live = dir.join("session-r.jsonl.1");
        assert!(live.is_file(), "the live inode survives");
        let body = std::fs::read_to_string(&live).expect("reads");
        let samples = body
            .lines()
            .filter(|line| serde_json::from_str::<MetricsSampleRecord>(line).is_ok())
            .count();
        assert_eq!(
            samples, 4,
            "every later sample kept landing in the live inode: {body}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
