//! The metrics JSONL appender: schema single-sourced in
//! `shadow_protocol::metrics_log`. One file per session (or per process when
//! session-less) under `<home>/metrics/`, throttled to every 5th sample in
//! the steady state and every sample inside an alert window; bounded by size
//! rotation plus age garbage collection.

use std::io::Write as _;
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
        })
    }

    /// Appends one sample under the cadence discipline: every sample in an
    /// alert window, every `STEADY_FLUSH_EVERY`th otherwise.
    pub fn maybe_append(&mut self, sample: &MetricsSampleRecord, alert_window: bool) {
        self.seen = self.seen.wrapping_add(1);
        if !alert_window && !self.seen.is_multiple_of(STEADY_FLUSH_EVERY) {
            return;
        }
        if self.written >= MAX_FILE_BYTES {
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
    fn rotate(&mut self) {
        let base = self.path.clone();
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
            return;
        };
        self.written = file.metadata().map_or(0, |meta| meta.len());
        self.file = file;
    }
}

/// Opens `path` for append, writing the `MetricsLogHeader` only when the
/// file is new or empty: the format is one header line per file, so a
/// session revisited in one process (A -> B -> A) keeps appending under its
/// original header, and every rotated-in generation starts with one.
fn open_with_header(path: &Path, session_id: Option<&str>) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    if file.metadata()?.len() == 0 {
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
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("shadow-diag-test-{tag}-{}", std::process::id()));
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
}
