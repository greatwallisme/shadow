//! The incident bundle writer: one directory per trigger under
//! `<home>/incidents/<timestamp>-<reason>-<pid>/` carrying everything needed
//! to reproduce and localize a runtime fault — the meta record (redacted),
//! the sample ring tail, the per-thread attribution table, the log ring and,
//! for panics, the crash record.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::json;
use shadow_protocol::metrics_log::MetricsSampleRecord;

use crate::{AlertRecord, Shared};

/// The bundle-writer meta context: the session/process facts the meta record
/// carries beyond the trigger itself.
#[derive(Debug, Default, Clone)]
pub struct BundleContext {
    /// The session this process serves, when bound.
    pub session_id: Option<String>,
    /// When the diagnostics assembly started (wall clock).
    pub started_wall: Option<DateTime<Utc>>,
    /// The diagnostics assembly's uptime at trigger time.
    pub uptime_secs: u64,
}

/// Everything a bundle carries beyond the reason: the sample ring tail, the
/// per-thread table, the log ring lines, an optional redacted config
/// snapshot, an optional crash record, and the session/process context.
#[derive(Debug, Default)]
pub struct BundlePayload<'a> {
    /// The sample ring tail (newest last).
    pub samples: &'a [MetricsSampleRecord],
    /// The rendered per-thread attribution table.
    pub thread_table: &'a str,
    /// The log ring lines.
    pub traces: &'a [String],
    /// The pre-redacted config snapshot (redaction happened at the caller).
    pub config_snapshot: Option<String>,
    /// The crash record (panic bundles).
    pub crash: Option<&'a str>,
    /// Session/process context for the meta record.
    pub context: BundleContext,
}

/// The bundle writer: owns the incidents root and the retention cap.
#[derive(Debug)]
pub struct IncidentWriter {
    root: PathBuf,
    keep: usize,
}

impl IncidentWriter {
    /// Creates a writer under `root`, keeping at most `keep` bundles.
    #[must_use]
    pub fn new(root: PathBuf, keep: usize) -> Self {
        Self {
            root,
            keep: keep.max(1),
        }
    }

    /// The incidents root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Enforces the retention cap: oldest bundle directories (name-sorted —
    /// the timestamp prefix makes lexicographic order chronological) are
    /// removed until at most `keep - 1` remain, leaving room for the next.
    pub fn enforce_keep(&self) {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return;
        };
        let mut bundles: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        bundles.sort();
        while bundles.len() >= self.keep {
            let Some(oldest) = bundles.first() else {
                break;
            };
            let _ = std::fs::remove_dir_all(oldest);
            bundles.remove(0);
        }
    }

    /// Writes one bundle and returns its directory.
    pub fn write(&self, reason: &str, payload: BundlePayload<'_>) -> std::io::Result<PathBuf> {
        self.enforce_keep();
        let stamp = Utc::now().format("%Y%m%dT%H%M%S");
        let dir = self.root.join(format!(
            "{stamp}-{}-{}",
            sanitize(reason),
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;

        let BundlePayload {
            samples,
            thread_table,
            traces,
            config_snapshot,
            crash,
            context:
                BundleContext {
                    session_id,
                    started_wall,
                    uptime_secs,
                },
        } = payload;
        let meta = json!({
            "reason": reason,
            "pid": std::process::id(),
            "shadow_version": env!("CARGO_PKG_VERSION"),
            "platform": platform_word(),
            "created_at": Utc::now().to_rfc3339(),
            "session_id": session_id,
            "started_wall": started_wall.map(|at| at.to_rfc3339()),
            "uptime_secs": uptime_secs,
            "config_snapshot": config_snapshot,
            "latest_sample": samples.last(),
        });
        std::fs::write(dir.join("meta.json"), serde_json::to_string_pretty(&meta)?)?;

        let mut body = String::new();
        for sample in samples {
            body.push_str(&serde_json::to_string(sample)?);
            body.push('\n');
        }
        std::fs::write(dir.join("samples.jsonl"), body)?;
        std::fs::write(dir.join("threads.txt"), thread_table)?;
        std::fs::write(dir.join("traces.log"), traces.join("\n"))?;
        if let Some(crash) = crash {
            std::fs::write(dir.join("crash.txt"), crash)?;
        }
        Ok(dir)
    }
}

/// The full-bundle path used by both the alert face and the manual/SIGUSR2
/// face: assembles the payload out of the shared diagnostics state.
pub(crate) fn write_bundle(
    shared: &Arc<Shared>,
    reason: &str,
    trigger: Option<&AlertRecord>,
    crash_override: Option<&str>,
) -> std::io::Result<Option<PathBuf>> {
    let samples = shared
        .ring
        .lock()
        .map(|ring| ring.samples())
        .unwrap_or_default();
    if samples.is_empty() && trigger.is_none() && crash_override.is_none() {
        return Ok(None);
    }
    let thread_table = render_thread_table(samples.last());
    let traces = shared.log_ring.lines();
    let config_snapshot = shadow_protocol::lock::read(&shared.config_snapshot).clone();
    let context = BundleContext {
        session_id: shared.current_session(),
        started_wall: Some(shared.started_wall),
        uptime_secs: shared.started.elapsed().as_secs(),
    };
    let mut crash: Option<String> = crash_override.map(str::to_owned);
    if let Some(alert) = trigger {
        // The code attribution comes in two halves (2026-10-24): the phase the
        // cooperative mark reported, and the hot thread's captured stack. The
        // stack renders into the same crash record; symbolization happens here
        // (never in the signal handler) because the target has resumed by now.
        let stack_section = alert.hot_stack.as_ref().map_or_else(String::new, |stack| {
            let mut section = String::from("\n");
            section.push_str(&stack.render("hot thread stack (innermost first):"));
            section
        });
        let alert_record = format!(
            "alert: {}\ncpu_milli_pct: {:?}\nrss_bytes: {:?}\nduration_ms: {}\n\
             hot_thread: {:?}\nwatcher_phase: {:?}\n{stack_section}",
            alert.alert,
            alert.cpu_milli_pct,
            alert.rss_bytes,
            alert.duration_ms,
            alert.hot_thread,
            alert.watcher_phase
        );
        crash = Some(match crash {
            Some(previous) => format!("{previous}\n{alert_record}"),
            None => alert_record,
        });
    }
    let dir = shared.incidents.write(
        reason,
        BundlePayload {
            samples: &samples,
            thread_table: &thread_table,
            traces: &traces,
            config_snapshot,
            crash: crash.as_deref(),
            context,
        },
    )?;
    tracing::warn!(
        bundle = %dir.display(),
        reason,
        "diagnostics incident bundle written"
    );
    Ok(Some(dir))
}

/// The per-thread attribution table for `threads.txt`: tid, name,
/// per-interval CPU reading and (Linux) the kernel wait channel, hottest
/// first.
///
/// The tid is what makes the table usable: `comm` is inherited from the
/// process for an unnamed thread, so the 2026-10-23 bundle listed three rows
/// called `shadow` and the reader could not tell the main loop from a helper.
/// The wait channel answers the next question — a thread at 100% CPU with
/// `wchan` showing `0` (running) is spinning, while one parked on
/// `futex_wait_queue` is blocked and its CPU came from somewhere else.
fn render_thread_table(latest: Option<&MetricsSampleRecord>) -> String {
    let mut out = String::from(concat!(
        "# tid name cpu_milli_pct wchan state\n",
        "# wchan: the kernel wait channel (Linux). `-` means the thread is ",
        "running or the platform cannot say; a symbol means it is blocked.\n",
    ));
    if let Some(sample) = latest {
        for thread in &sample.hot_threads {
            let tid = thread
                .tid
                .map_or_else(|| "-".to_owned(), |tid| tid.to_string());
            let (wchan, state) = thread
                .tid
                .and_then(thread_kernel_state)
                .unwrap_or_else(|| ("-".to_owned(), "-".to_owned()));
            let _ = writeln!(
                out,
                "{tid} {} {} {wchan} {state}",
                thread.name, thread.cpu_milli_pct
            );
        }
    }
    out
}

/// Reads `/proc/self/task/<tid>/{wchan,stat}` for one thread: its wait
/// channel and single-letter state.
///
/// `None` off Linux (no such files) — the table then shows `-`, which reads
/// as "unknown", never as "running".
#[cfg(target_os = "linux")]
fn thread_kernel_state(tid: u64) -> Option<(String, String)> {
    let base = format!("/proc/self/task/{tid}");
    let wchan = std::fs::read_to_string(format!("{base}/wchan")).ok()?;
    let wchan = wchan.trim();
    let stat = std::fs::read_to_string(format!("{base}/stat")).ok()?;
    // The state is the first token after the parenthesized comm.
    let state = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .next()?
        .to_owned();
    Some((
        if wchan.is_empty() {
            "running".to_owned()
        } else {
            wchan.to_owned()
        },
        state,
    ))
}

#[cfg(not(target_os = "linux"))]
fn thread_kernel_state(_tid: u64) -> Option<(String, String)> {
    None
}

/// The platform word for meta records (`linux-x86_64` shape).
#[must_use]
pub fn platform_word() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Bundle-directory reason components stay filename-safe.
fn sanitize(reason: &str) -> String {
    reason
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LogRing;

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
            hot_threads: vec![shadow_protocol::metrics_log::HotThreadSample {
                name: "hot-worker".to_owned(),
                tid: Some(7),
                cpu_milli_pct: 2_500,
            }],
            thread_roles: None,
            memory: None,
            watcher: None,
        }
    }

    #[test]
    fn test_incident_bundle_layout() {
        let temp =
            std::env::temp_dir().join(format!("shadow-debug-test-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let writer = IncidentWriter::new(temp.clone(), 5);
        let dir = writer
            .write(
                "spin_suspected",
                BundlePayload {
                    samples: &[sample(0), sample(1)],
                    thread_table: "hot-worker 2500\n",
                    traces: &["WARN test: probe".to_owned()],
                    config_snapshot: Some("{\"redacted\":true}".to_owned()),
                    crash: None,
                    context: BundleContext {
                        session_id: Some("session-9".to_owned()),
                        started_wall: None,
                        uptime_secs: 61,
                    },
                },
            )
            .expect("bundle writes");
        let name = dir.file_name().expect("named").to_string_lossy();
        assert!(name.contains("spin_suspected"), "reason in name: {name}");
        for file in ["meta.json", "samples.jsonl", "threads.txt", "traces.log"] {
            assert!(dir.join(file).exists(), "{file} present");
        }
        let meta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("meta.json")).expect("meta reads"),
        )
        .expect("meta parses");
        assert_eq!(meta["reason"], "spin_suspected");
        assert_eq!(meta["config_snapshot"], "{\"redacted\":true}");
        assert_eq!(meta["session_id"], "session-9");
        assert_eq!(meta["uptime_secs"], 61);
        let samples = std::fs::read_to_string(dir.join("samples.jsonl")).expect("samples read");
        assert_eq!(samples.lines().count(), 2);
        assert!(
            std::fs::read_to_string(dir.join("threads.txt"))
                .expect("threads read")
                .contains("hot-worker")
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_diagnostics_follow_the_host_session_switch() {
        // 2026-10-21 field report: after `/resume` the metrics file and the
        // incident bundles kept naming the session the process STARTED
        // with, while the work went to the resumed one. Re-pointing the
        // host's session cell moves both on the next tick.
        let home =
            std::env::temp_dir().join(format!("shadow-debug-test-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let config = crate::DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 5, 1, home.clone());
        let session = std::sync::Arc::new(std::sync::RwLock::new(Some("first".to_owned())));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let dir = runtime.block_on(async {
            let handle = crate::spawn(config, std::sync::Arc::clone(&session), None, |_alert| {})
                .expect("spawn");
            *session.write().expect("cell") = Some("resumed".to_owned());
            let shared = &handle.as_share().shared;
            shared.follow_session();
            shared.ring.lock().expect("ring lock").push(sample(0));
            handle
                .manual_incident("manual")
                .expect("bundle io")
                .expect("bundle written")
        });
        assert!(
            home.join("metrics").join("resumed.jsonl").exists(),
            "the metrics file re-opens under the resumed session"
        );
        let meta = std::fs::read_to_string(dir.join("meta.json")).expect("meta reads");
        assert!(meta.contains("\"session_id\": \"resumed\""), "{meta}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_failed_session_follow_is_retried() {
        // review_tmp #5: a re-open that fails must not mark the new session
        // bound, or every later tick short-circuits and the samples stay in
        // the old session's file for the rest of the process.
        let home = std::env::temp_dir().join(format!(
            "shadow-debug-test-follow-retry-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let config = crate::DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 5, 1, home.clone());
        let session = std::sync::Arc::new(std::sync::RwLock::new(Some("first".to_owned())));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let handle = crate::spawn(config, std::sync::Arc::clone(&session), None, |_alert| {})
                .expect("spawn");
            let shared = &handle.as_share().shared;
            // A directory squatting on the target file name makes the
            // append-open fail exactly like an unwritable metrics path.
            let blocker = home.join("metrics").join("resumed.jsonl");
            std::fs::create_dir_all(&blocker).expect("blocker dir");
            *session.write().expect("cell") = Some("resumed".to_owned());
            shared.follow_session();
            assert_eq!(
                shared.bound_session.lock().expect("bound").as_deref(),
                Some("first"),
                "a failed re-open leaves the binding on the old session"
            );
            std::fs::remove_dir(&blocker).expect("blocker removed");
            shared.follow_session();
            assert_eq!(
                shared.bound_session.lock().expect("bound").as_deref(),
                Some("resumed"),
                "the next tick retries and binds"
            );
        });
        assert!(home.join("metrics").join("resumed.jsonl").is_file());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_failed_initial_metrics_open_is_retried() {
        // 2026-10-22 review fix: `spawn` used to seed `bound_session` with the
        // startup session even when the initial `MetricsWriter::open` failed,
        // so `follow_session` short-circuited on `*bound == current` forever
        // and metrics stayed off for the whole process. The binding must
        // describe what is ACTUALLY open.
        let home = std::env::temp_dir().join(format!(
            "shadow-debug-test-initial-open-retry-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let blocker = home.join("metrics").join("first.jsonl");
        std::fs::create_dir_all(&blocker).expect("blocker dir");
        let config = crate::DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 5, 1, home.clone());
        let session = std::sync::Arc::new(std::sync::RwLock::new(Some("first".to_owned())));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let handle = crate::spawn(config, std::sync::Arc::clone(&session), None, |_alert| {})
                .expect("spawn");
            let shared = &handle.as_share().shared;
            assert_eq!(
                shared.bound_session.lock().expect("bound").as_deref(),
                None,
                "a failed initial open must leave the binding empty, not claim the session"
            );
            std::fs::remove_dir(&blocker).expect("blocker removed");
            shared.follow_session();
            assert_eq!(
                shared.bound_session.lock().expect("bound").as_deref(),
                Some("first"),
                "the next tick retries and binds"
            );
        });
        assert!(home.join("metrics").join("first.jsonl").is_file());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_repeated_session_switch_failure_is_counted() {
        // The failure counter behind the throttled warn: a switch that keeps
        // failing must be visible as a growing count, not silently retried.
        let home = std::env::temp_dir().join(format!(
            "shadow-debug-test-switch-failures-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        let blocker = home.join("metrics").join("resumed.jsonl");
        std::fs::create_dir_all(&blocker).expect("blocker dir");
        let config = crate::DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 5, 1, home.clone());
        let session = std::sync::Arc::new(std::sync::RwLock::new(Some("first".to_owned())));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let handle = crate::spawn(config, std::sync::Arc::clone(&session), None, |_alert| {})
                .expect("spawn");
            let shared = &handle.as_share().shared;
            *session.write().expect("cell") = Some("resumed".to_owned());
            for _ in 0..3 {
                shared.follow_session();
            }
            assert_eq!(
                shared
                    .session_switch_failures
                    .load(std::sync::atomic::Ordering::Relaxed),
                3,
                "every failed switch is counted (the warn is throttled, the count is not)"
            );
            assert_eq!(
                shared.bound_session.lock().expect("bound").as_deref(),
                Some("first"),
                "the binding still names the session actually being written"
            );
        });
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_incident_meta_redacted() {
        // This spawn publishes `CAPTURE_STACKS` (process-global) like every
        // other spawn: take the shared lock so it cannot flip the value the
        // capture-switch witness is asserting.
        let _serial =
            shadow_protocol::lock::lock(&crate::capture_switch_tests::CAPTURE_SWITCH_LOCK);
        // The full path: a snapshot carrying credential leaves is bound
        // through the diag face, a bundle is written, and meta.json carries
        // the redaction marker — never the secret.
        let home =
            std::env::temp_dir().join(format!("shadow-debug-test-redact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let config = crate::DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 5, 1, home.clone());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let dir = runtime.block_on(async {
            let handle = crate::spawn(
                config,
                std::sync::Arc::new(std::sync::RwLock::new(Some("s".to_owned()))),
                None,
                |_alert| {},
            )
            .expect("spawn");
            handle.set_config_snapshot(&serde_json::json!({
                "provider": { "deepseek": { "api_key": "sk-live-SECRET", "model": "m" } },
                "token": "tok-SECRET",
            }));
            handle
                .as_share()
                .shared
                .ring
                .lock()
                .expect("ring lock")
                .push(sample(0));
            handle
                .manual_incident("manual")
                .expect("bundle io")
                .expect("bundle written")
        });
        let meta = std::fs::read_to_string(dir.join("meta.json")).expect("meta reads");
        assert!(
            !meta.contains("sk-live-SECRET"),
            "api key never lands: {meta}"
        );
        assert!(!meta.contains("tok-SECRET"), "token never lands: {meta}");
        assert!(
            meta.contains("redacted"),
            "the marker replaces the value: {meta}"
        );
        assert!(
            meta.contains("\\\"model\\\":\\\"m\\\""),
            "non-secret leaves survive: {meta}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_incident_keep_cap() {
        let temp =
            std::env::temp_dir().join(format!("shadow-debug-test-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let writer = IncidentWriter::new(temp.clone(), 3);
        for index in 0..6 {
            std::fs::create_dir_all(temp.join(format!("2026010{index}T000000-manual-1")))
                .expect("seed bundle");
        }
        writer
            .write("manual", BundlePayload::default())
            .expect("bundle writes");
        let remaining = std::fs::read_dir(&temp)
            .expect("root reads")
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .count();
        assert_eq!(remaining, 3, "retention keeps the newest 3");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_reason_sanitized() {
        assert_eq!(sanitize("spin_suspected"), "spin_suspected");
        assert_eq!(sanitize("a/b c.d"), "a_b_c_d");
    }

    #[test]
    fn test_log_ring_feeds_bundle() {
        // The traces.log line flow: a ring carrying WARN rows lands verbatim.
        let ring = LogRing::new(8);
        ring.push("WARN shadow_debug::test: synthetic".to_owned());
        assert_eq!(ring.lines(), vec!["WARN shadow_debug::test: synthetic"]);
    }
}
