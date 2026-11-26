//! /proc sampling (contract 233): pure field parsers over injected text plus
//! the linux-only live reader. Parsing and math run on every platform so the
//! mechanism units stay in the normal suite; only the `/proc` read edge is
//! `cfg`-gated (the measurement face is linux-only by decision).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Linux USER_HZ: the kernel fixes this at 100 for userspace tick accounting
/// (`sysconf(_SC_CLK_TCK)`); the test target deliberately avoids a libc
/// dependency just to re-read a constant every Linux kernel pins.
const CLK_TCK: f64 = 100.0;

/// One sampling window's role: `turn` while a scripted turn is in flight,
/// `idle` inside a quiet window. Steady-state gates judge idle samples only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Turn,
    Idle,
}

impl Phase {
    /// The atomic encoding the concurrent sampler stores.
    #[must_use]
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Turn => 1,
            Self::Idle => 2,
        }
    }

    /// The inverse of [`Phase::to_u8`]; unknown values degrade to `Idle`
    /// (steady-state gates then see a quiet window, never a fake busy one).
    #[must_use]
    pub fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Turn,
            _ => Self::Idle,
        }
    }
}

/// One `/proc` snapshot. Every field is optional: the parsers tolerate a
/// missing or malformed source so a kernel without `io` accounting (or a
/// half-read during process exit) degrades to `None` instead of a panic.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcFields {
    pub rss_kb: Option<u64>,
    pub utime: Option<u64>,
    pub stime: Option<u64>,
    pub rchar: Option<u64>,
    pub wchar: Option<u64>,
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
    pub threads: Option<u64>,
    pub fds: Option<u64>,
}

/// One tagged sample: monotonic milliseconds since the run started, the
/// phase it was taken under, and the `/proc` fields observed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub ts_ms: u64,
    pub phase: Phase,
    pub fields: ProcFields,
}

/// The live reader's platform verdict: linux reads `/proc`, every other
/// target reports [`SamplingError::Unsupported`] and the soak faces refuse
/// to run there.
#[derive(Debug)]
pub enum SamplingError {
    Unsupported,
}

impl std::fmt::Display for SamplingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => write!(f, "resource sampling is linux-only (contract 233)"),
        }
    }
}

/// Parses `/proc/<pid>/status`: `VmRSS:` (already kB) and `Threads:`.
#[must_use]
pub fn parse_status(text: &str) -> (Option<u64>, Option<u64>) {
    let mut rss_kb = None;
    let mut threads = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kb = first_number(rest);
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = first_number(rest);
        }
    }
    (rss_kb, threads)
}

/// Parses `/proc/<pid>/stat` `(utime, stime)`: fields 14/15 after the
/// parenthesized comm (which may contain spaces — split after the LAST `)`).
#[must_use]
pub fn parse_stat(text: &str) -> (Option<u64>, Option<u64>) {
    let Some((_, after_comm)) = text.rsplit_once(')') else {
        return (None, None);
    };
    let tokens: Vec<&str> = after_comm.split_whitespace().collect();
    // After `comm` the state is token 0, so utime/stime sit at 11/12
    // (overall fields 14/15 of proc(5) man page layout).
    let utime = tokens.get(11).and_then(|token| token.parse().ok());
    let stime = tokens.get(12).and_then(|token| token.parse().ok());
    (utime, stime)
}

/// Parses `/proc/<pid>/io`'s four counters.
#[must_use]
pub fn parse_io(text: &str) -> (Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
    let mut rchar = None;
    let mut wchar = None;
    let mut read_bytes = None;
    let mut write_bytes = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("rchar:") {
            rchar = first_number(rest);
        } else if let Some(rest) = line.strip_prefix("wchar:") {
            wchar = first_number(rest);
        } else if let Some(rest) = line.strip_prefix("read_bytes:") {
            read_bytes = first_number(rest);
        } else if let Some(rest) = line.strip_prefix("write_bytes:") {
            write_bytes = first_number(rest);
        }
    }
    (rchar, wchar, read_bytes, write_bytes)
}

/// Converts a tick delta into a single-core percentage over `seconds`.
#[must_use]
pub fn cpu_percent(utime_ticks: u64, stime_ticks: u64, seconds: f64) -> f64 {
    if seconds <= 0.0 {
        return 0.0;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "tick counters stay far below f64 exact-integer range"
    )]
    let ticks = (utime_ticks + stime_ticks) as f64;
    ticks / CLK_TCK / seconds * 100.0
}

/// Reads one live sample for `pid`. Missing source files degrade to `None`
/// fields; only a non-linux target is an error.
// `allow`, not `expect`: each target compiles only one half of the cfg split,
// so the lint fires on one and not the other, and a strict expectation
// reports itself unfulfilled on the leg where it does not fire.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the non-linux twin returns Err(SamplingError::Unsupported); one signature for both targets"
)]
pub fn read_proc_sample(pid: u32) -> Result<ProcFields, SamplingError> {
    #[cfg(target_os = "linux")]
    {
        let root = format!("/proc/{pid}");
        let mut fields = ProcFields::default();
        if let Ok(text) = std::fs::read_to_string(format!("{root}/status")) {
            let (rss_kb, threads) = parse_status(&text);
            fields.rss_kb = rss_kb;
            fields.threads = threads;
        }
        if let Ok(text) = std::fs::read_to_string(format!("{root}/stat")) {
            let (utime, stime) = parse_stat(&text);
            fields.utime = utime;
            fields.stime = stime;
        }
        if let Ok(text) = std::fs::read_to_string(format!("{root}/io")) {
            let (rchar, wchar, read_bytes, write_bytes) = parse_io(&text);
            fields.rchar = rchar;
            fields.wchar = wchar;
            fields.read_bytes = read_bytes;
            fields.write_bytes = write_bytes;
        }
        fields.fds = count_fds(&format!("{root}/fd"));
        Ok(fields)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        Err(SamplingError::Unsupported)
    }
}

/// Counts the open fds under `/proc/<pid>/fd`; an unreadable dir is `None`.
/// `/proc` is linux-only and the sole caller sits in the linux block above.
#[cfg(target_os = "linux")]
fn count_fds(dir: &str) -> Option<u64> {
    let entries = std::fs::read_dir(dir).ok()?;
    Some(u64::try_from(entries.count()).unwrap_or(u64::MAX))
}

/// Whether the process still exists (the reap arm's footprint-zero check).
/// A non-linux target reports `false` — the caller there never spawned.
#[must_use]
pub fn proc_exists(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        false
    }
}

/// Writes samples as JSONL (one object per line).
///
/// # Errors
///
/// Propagates the filesystem error of create/write.
pub fn write_samples_jsonl(path: &Path, samples: &[Sample]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut body = String::new();
    for sample in samples {
        let line = serde_json::to_string(sample).map_err(std::io::Error::from)?;
        body.push_str(&line);
        body.push('\n');
    }
    std::fs::write(path, body)
}

/// Reads back a JSONL sample file.
///
/// # Errors
///
/// Propagates the filesystem error; malformed lines fail the read (the
/// roundtrip contract is exact, not best-effort).
pub fn read_samples_jsonl(path: &Path) -> std::io::Result<Vec<Sample>> {
    let text = std::fs::read_to_string(path)?;
    text.lines()
        .map(|line| {
            serde_json::from_str(line)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        })
        .collect()
}

/// First integer token in `rest` (the `key:` value forms of proc(5)).
fn first_number(rest: &str) -> Option<u64> {
    rest.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sampler_parses_proc_sample_fields() {
        let (rss_kb, threads) = parse_status("Name:\tshadow\nVmRSS:\t  51234 kB\nThreads:\t9\n");
        assert_eq!(rss_kb, Some(51_234));
        assert_eq!(threads, Some(9));
        let stat = "1234 (shadow) S 1 2 3 0 0 0 0 0 0 0 77 22 0 0 0 0 0 0 0 0 0 0 0 0";
        let (utime, stime) = parse_stat(stat);
        assert_eq!(utime, Some(77));
        assert_eq!(stime, Some(22));
        let (rchar, wchar, read_bytes, write_bytes) =
            parse_io("rchar: 1000\nwchar: 2000\nread_bytes: 3000\nwrite_bytes: 4000\n");
        assert_eq!(
            (rchar, wchar, read_bytes, write_bytes),
            (Some(1000), Some(2000), Some(3000), Some(4000))
        );
    }

    #[test]
    fn test_sampler_tolerates_malformed_proc() {
        assert_eq!(parse_status("VmRSS:\tgarbage\nThreads:\n"), (None, None));
        assert_eq!(parse_stat("no parens here"), (None, None));
        assert_eq!(parse_io("rchar:\nnothing: x\n"), (None, None, None, None));
        // A parenthesized comm containing `)` splits after the LAST paren.
        let (utime, stime) = parse_stat("1 (ba)sh) S 1 2 3 4 5 6 7 8 9 10 11 12");
        assert_eq!((utime, stime), (Some(11), Some(12)));
    }

    #[test]
    fn test_cpu_percent_from_tick_delta() {
        assert!((cpu_percent(100, 0, 2.0) - 50.0).abs() < f64::EPSILON);
        assert!((cpu_percent(0, 0, 2.0)).abs() < f64::EPSILON);
        assert!((cpu_percent(100, 0, 0.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn test_platform_gate_linux_or_unsupported() {
        if cfg!(target_os = "linux") {
            let fields = read_proc_sample(std::process::id())
                .expect("the linux sampler reads the test process");
            assert!(
                fields.rss_kb.is_some() || fields.threads.is_some(),
                "at least the status file resolves: {fields:?}"
            );
        } else {
            assert!(matches!(
                read_proc_sample(std::process::id()),
                Err(SamplingError::Unsupported)
            ));
        }
        // The error face renders on every platform (and keeps the variant live).
        assert!(
            SamplingError::Unsupported
                .to_string()
                .contains("linux-only")
        );
    }

    #[test]
    fn test_samples_jsonl_roundtrip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested/samples.jsonl");
        let samples = vec![
            Sample {
                ts_ms: 10,
                phase: Phase::Turn,
                fields: ProcFields {
                    rss_kb: Some(1),
                    utime: Some(2),
                    stime: Some(3),
                    rchar: Some(4),
                    wchar: Some(5),
                    read_bytes: Some(6),
                    write_bytes: Some(7),
                    threads: Some(8),
                    fds: Some(9),
                },
            },
            Sample {
                ts_ms: 260,
                phase: Phase::Idle,
                fields: ProcFields::default(),
            },
        ];
        write_samples_jsonl(&path, &samples).expect("write");
        assert_eq!(read_samples_jsonl(&path).expect("read"), samples);
        let corrupt = dir.path().join("corrupt.jsonl");
        std::fs::write(&corrupt, "{not json}\n").expect("corrupt fixture");
        assert!(
            read_samples_jsonl(&corrupt).is_err(),
            "malformed lines fail the read"
        );
    }
}
