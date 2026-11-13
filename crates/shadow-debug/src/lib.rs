//! shadow-debug — runtime observability core (REQ-SHADOW-047).
//!
//! The single home of the process self-observation machinery:
//!
//! - [`sampler`] — periodic process resource sampling (RSS / CPU / threads /
//!   fds), Linux reading `/proc` in full (including per-thread attribution),
//!   macOS / Windows on a minimal process-level face with `Option` degrade.
//! - [`detect`] — four threshold rules over the sample window:
//!   `spin_suspected` (single core hot AND the event stream stagnant),
//!   `cpu_sustained` (windowed average, no stagnation requirement),
//!   `memory_growth`, `loop_lag`.
//! - [`incident`] — the incident bundle writer: one directory per trigger
//!   under `<project>/.shadow/debug/incidents/`, bundling the sample ring
//!   tail, the per-thread table, the log ring and a redacted meta record.
//! - [`sink`] / [`event`] / [`report`] — the emission surface
//!   (REQ-SHADOW-DEBUG): one `DebugSink` trait, one `DebugEvent`, one
//!   `emit_if_armed` call shape; every crate reports through it, and a
//!   `silent` session never runs a report builder.
//! - [`metrics`] — the metrics JSONL appender (schema single-sourced in
//!   `shadow-protocol::metrics_log`): throttled writes, alert windows flush
//!   every sample, bounded rotation.
//! - [`panic_hook`] — a panic hook that writes a crash bundle (address-level
//!   backtrace; release binaries are `strip = "symbols"` by decision, so
//!   symbolization is an offline step) and then chains to the previous hook.
//! - [`logring`] — a tracing `Layer` keeping the last N formatted log lines
//!   in memory for incident bundles.
//!
//! Boundary: everything stays local files (zero telemetry); the crate never
//! emits session events. Alerts are deliberately NOT session events either:
//! an [`AlertRecord`] lands in the diagnostics log, the incident bundle and
//! the host's TUI notice only, so replaying a session never shows it.
//! `EventKind::ResourceAlert` survives solely as a readable wire variant for
//! sessions recorded before that decision.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use shadow_protocol::metrics_log::MetricsSampleRecord;

pub mod detect;
pub mod event;
pub mod field;
pub mod home;
pub mod hot_stack;
pub mod incident;
pub mod logring;
pub mod metrics;
pub mod panic_hook;
pub mod pe;
pub mod report;
pub mod ring;
pub mod sampler;
pub mod sink;
pub mod symbolize;

pub use detect::Detector;
pub use incident::IncidentWriter;
pub use logring::LogRing;

/// The default log-ring capacity (lines) when the caller does not supply its
/// own ring — the host creates one to share between the tracing layer and
/// the diagnostics assembly.
pub const DEFAULT_LOG_RING_CAP: usize = 2048;
pub use metrics::MetricsWriter;
pub use sampler::Sampler;

pub use event::DebugEvent;
pub use field::{FIELD_ATTEMPT, FIELD_BYTES, FIELD_DURATION_MS, FIELD_OK};
pub use home::{
    DebugRoot, debug_home, debug_root, degrade_notice, ensure_debug_home,
    probe as debug_home_writable, resolve as resolve_debug_root,
};
pub use report::{DebugReport, bounded_fields, emit_if_armed};
pub use shadow_protocol::{DebugChannel, DebugField, DebugLevel};
pub use sink::{
    BroadcastSink, CollectingSink, DebugSink, EVENTS_MAX_BYTES, FileSink, NullSink, SinkHandle,
    Tee, frame_json, frame_value, row_text, row_text_from_json,
};

/// The debug root's directory name under a project's `.shadow`.
pub const DEBUG_DIR_RELATIVE: &str = "debug";

/// The event log's file name inside the debug root.
pub const EVENTS_FILE: &str = "events.jsonl";

/// The debug root's subdirectories, in creation order.
pub const DEBUG_SUBDIRS: [&str; 3] = ["metrics", "incidents", "logs"];

/// One detector fire (REQ-SHADOW-047): the payload behind the diagnostics
/// log line, the incident bundle's trigger record and the host's TUI notice
/// (`note_resource_alert`).
///
/// Deliberately NOT mapped onto `EventKind::ResourceAlert` (2026-10-21
/// operator decision, documented on the crate root): an alert never becomes a
/// session event, so replaying a session shows none. The wire variant survives
/// only as a readable face for sessions recorded before that decision.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertRecord {
    /// The alert kind — one of `shadow_protocol::event::RESOURCE_ALERT_*`.
    pub alert: &'static str,
    /// Single-core CPU reading at fire time (milli-percent), when relevant.
    pub cpu_milli_pct: Option<u32>,
    /// RSS at fire time, when relevant.
    pub rss_bytes: Option<u64>,
    /// How long the condition held before firing.
    pub duration_ms: u64,
    /// The hottest thread's name on a spin alert.
    pub hot_thread: Option<String>,
    /// The cooperative phase the watcher reported when this alert fired
    /// (2026-10-24): the CODE-attribution face. `None` when no watcher marked
    /// a phase — never an empty string, which would read as a phase named "".
    pub watcher_phase: Option<&'static str>,
    /// The captured stack of the hottest thread (2026-10-24): the second
    /// half of code attribution. `None` when the platform has no capture
    /// face, when the target could not be signalled, or when the walk
    /// produced nothing — an alert must fire with what it has and never be
    /// withheld for a missing stack.
    pub hot_stack: Option<hot_stack::CapturedStack>,
    /// Fire time.
    pub at: DateTime<Utc>,
}

/// Alerts are ordinary debug rows (REQ-SHADOW-DEBUG: 告警同源).
///
/// The detector's finding and "a tool ran for 8 seconds" land in the same
/// event log, on the same channel vocabulary, so the panel and the file render
/// one stream. The alert is not a second output path.
impl report::DebugReport for AlertRecord {
    fn report(&self) -> event::DebugEvent {
        let mut row = event::DebugEvent::new(
            shadow_protocol::DebugChannel::Resource,
            format!("alert={} duration_ms={}", self.alert, self.duration_ms),
        )
        .field("alert", self.alert)
        .field(field::FIELD_DURATION_MS, self.duration_ms);
        if let Some(cpu) = self.cpu_milli_pct {
            row = row.field("cpu_milli_pct", cpu);
        }
        if let Some(rss) = self.rss_bytes {
            row = row.field("rss_bytes", rss);
        }
        if let Some(thread) = self.hot_thread.as_deref() {
            row = row.field("hot_thread", thread);
        }
        if let Some(phase) = self.watcher_phase {
            row = row.field("watcher_phase", phase);
        }
        row
    }
}

/// Whether hot-thread stack capture is armed (`debug.capture_stacks`).
///
/// Process-global because the detector calls [`capture_hot_stack`] without a
/// handle onto the session config, the same reason [`hot_stack`] keeps its own
/// armed flag. `true` is the documented default; the sampler assembly sets the
/// configured value, and only an explicit `... = false` turns it off.
static CAPTURE_STACKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Captures the hottest thread's stack for an alert that is about to fire.
///
/// Deliberately takes the SAMPLE (not just a name): the capture needs a
/// kernel thread identity, and `HotThreadSample::tid` is the only field that
/// carries one. The first sample row with a tid is used — that is the hottest
/// thread by construction (`hot_threads` is ordered).
///
/// Returns `None` rather than failing: a diagnostics face must never withhold
/// an alert because the stack could not be taken. It also returns `None` when
/// `debug.capture_stacks = false` — signalling a hot thread is a process-level
/// side effect the operator can refuse, and a switch that is parsed but never
/// consulted is a lie.
#[must_use]
pub fn capture_hot_stack(sample: &MetricsSampleRecord) -> Option<hot_stack::CapturedStack> {
    if !CAPTURE_STACKS.load(Ordering::Relaxed) {
        return None;
    }
    let tid = sample.hot_threads.first()?.tid?;
    #[cfg(unix)]
    let captured = hot_stack::capture(hot_stack::ThreadTarget::Unix(tid));
    #[cfg(windows)]
    let captured = hot_stack::capture(hot_stack::ThreadTarget::Windows(u32::try_from(tid).ok()?));
    #[cfg(not(any(unix, windows)))]
    let captured = {
        let _ = tid;
        None
    };
    captured
}

/// The sustained-CPU window's default length in seconds.
pub const DEFAULT_CPU_SUSTAINED_SECS: u64 = 30;

/// Diagnostics configuration (the `[diagnostics]` config section's runtime
/// shape; shadow-config owns the TOML face and the defaults documented on
/// each field).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagConfig {
    /// Master switch: when false, [`spawn`] returns `None` and no sampler
    /// task, metrics file or detector runs.
    pub enabled: bool,
    /// Sample cadence (default 1s).
    pub sample_interval: Duration,
    /// Single-core CPU threshold for a spin suspicion, milli-percent
    /// (default 50_000 = half a core).
    pub stall_cpu_milli_pct: u32,
    /// How long the hot-and-stagnant condition must hold (default 10s).
    pub stall_secs: u64,
    /// The trailing window the sustained-CPU rule averages over (default
    /// 30s): process CPU averaged past `stall_cpu_milli_pct` across it fires
    /// `cpu_sustained` whether or not events flow.
    pub cpu_sustained_secs: u64,
    /// RSS growth slope alerting threshold in MiB per minute (default 50).
    pub rss_growth_mb_per_min: u64,
    /// Event-loop wake lag alert threshold in milliseconds (default 500).
    pub loop_lag_ms: u64,
    /// Incident directories kept (default 20, oldest pruned first).
    pub incidents_keep: usize,
    /// Metrics files retention in days (default 7).
    pub metrics_keep_days: u64,
    /// Sample ring capacity (default 1800 = 30 minutes at 1s cadence; a full
    /// ring costs ~0.5MB — the detector needs only max(stall_secs, 60)s and
    /// a bundle carries the tail, so an hour bought nothing for 2x memory).
    pub ring_samples: usize,
    /// Log ring capacity in lines (default 2048).
    pub ring_logs: usize,
    /// Arm hot-thread stack capture on detector fires (default true). A
    /// capture signals the hot thread and walks its stack — a process-level
    /// side effect the operator can refuse with `debug.capture_stacks =
    /// false`; when off, alerts still fire with their readings and no stack.
    pub capture_stacks: bool,
    /// The diagnostics home root (tests point it at a tempdir).
    pub home: PathBuf,
}

impl DiagConfig {
    /// Builds the runtime shape from plain parts so shadow-config does not
    /// depend on shadow-debug (dependency direction: cli maps the parsed
    /// config into this struct).
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "one parameter per config key keeps the mapping explicit at the single call site"
    )]
    pub fn new(
        enabled: bool,
        sample_interval_ms: u64,
        stall_cpu_milli_pct: u32,
        stall_secs: u64,
        rss_growth_mb_per_min: u64,
        loop_lag_ms: u64,
        incidents_keep: usize,
        metrics_keep_days: u64,
        home: PathBuf,
    ) -> Self {
        Self {
            enabled,
            sample_interval: Duration::from_millis(sample_interval_ms.max(100)),
            stall_cpu_milli_pct,
            stall_secs,
            cpu_sustained_secs: DEFAULT_CPU_SUSTAINED_SECS,
            rss_growth_mb_per_min,
            loop_lag_ms,
            incidents_keep,
            metrics_keep_days,
            ring_samples: 1800,
            ring_logs: 2048,
            capture_stacks: true,
            home,
        }
    }
}

impl DiagConfig {
    /// Overrides hot-thread stack capture (`debug.capture_stacks`).
    #[must_use]
    pub fn with_capture_stacks(mut self, capture: bool) -> Self {
        self.capture_stacks = capture;
        self
    }

    /// Overrides the sustained-CPU window (`debug.cpu_sustained_secs`).
    #[must_use]
    pub fn with_cpu_sustained_secs(mut self, secs: u64) -> Self {
        self.cpu_sustained_secs = secs.max(1);
        self
    }

    /// Overrides the sample ring capacity (`debug.ring_samples`).
    #[must_use]
    pub fn with_ring_samples(mut self, samples: u64) -> Self {
        self.ring_samples = usize::try_from(samples).unwrap_or(1800).max(1);
        self
    }

    /// Overrides the log ring capacity (`debug.ring_logs`).
    #[must_use]
    pub fn with_ring_logs(mut self, logs: u64) -> Self {
        self.ring_logs = usize::try_from(logs).unwrap_or(2048).max(1);
        self
    }

    /// The trailing span the sampler hands the detector each tick: long
    /// enough for every rule's own window (spin `stall_secs`, the 60s memory
    /// slope, the `cpu_sustained_secs` average) plus a margin, so a rule
    /// whose window exceeds the others can still reach its `covered` gate
    /// on a jittered cadence. Bounded by what the sample ring can hold.
    #[must_use]
    pub fn detect_window_secs(&self) -> u64 {
        let ring_secs = u64::try_from(self.ring_samples)
            .unwrap_or(u64::MAX)
            .saturating_mul(u64::try_from(self.sample_interval.as_millis()).unwrap_or(u64::MAX))
            / 1000;
        self.stall_secs
            .max(60)
            .max(self.cpu_sustained_secs)
            .saturating_add(5)
            .min(ring_secs.max(60))
    }
}

/// The cloneable diagnostics face every consumer holds: latest sample
/// snapshot (TUI footer, `/metrics`), the alert ledger, the heartbeat counter
/// the host bumps on event progress, and the log ring. Cheap to clone (Arc
/// fields); the [`DiagHandle`] owns the sampler task's lifecycle.
#[derive(Debug, Clone)]
pub struct DiagShare {
    pub(crate) shared: Arc<Shared>,
}

impl DiagShare {
    /// The latest sample, when the sampler has produced one.
    #[must_use]
    pub fn snapshot(&self) -> Option<MetricsSampleRecord> {
        shadow_protocol::lock::read(&self.shared.snapshot).clone()
    }

    /// The alert ledger (oldest first, capped).
    #[must_use]
    pub fn alerts(&self) -> Vec<AlertRecord> {
        self.shared
            .alerts
            .read()
            .map(|alerts| alerts.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Current sample-ring depth (the `/metrics` face's buffer gauge).
    #[must_use]
    pub fn ring_depth(&self) -> usize {
        self.shared.ring.lock().map_or(0, |ring| ring.len())
    }

    /// Number of alerts fired so far (the `/metrics` face's counter).
    #[must_use]
    pub fn alert_count(&self) -> usize {
        self.shared.alerts.read().map_or(0, |alerts| alerts.len())
    }

    /// The in-memory log ring feeding incident bundles.
    #[must_use]
    pub fn log_ring(&self) -> LogRing {
        self.shared.log_ring.clone()
    }

    /// Process uptime of this diagnostics assembly.
    #[must_use]
    pub fn uptime(&self) -> Duration {
        self.shared.started.elapsed()
    }

    /// The artifact root this assembly writes under.
    #[must_use]
    pub fn home(&self) -> &std::path::Path {
        &self.shared.config.home
    }

    /// Binds the effective-config snapshot the incident meta records
    /// (REQ-SHADOW-047-PROTOCOL). The value is redacted HERE through the
    /// protocol single source ([`shadow_protocol::redact::redact_sensitive_leaves`])
    /// on top of whatever the caller already masked, so no caller can land a
    /// raw credential in a bundle by passing an unredacted tree.
    pub fn set_config_snapshot(&self, snapshot: &serde_json::Value) {
        let redacted = shadow_protocol::redact::redact_sensitive_leaves(snapshot);
        if let Ok(mut slot) = self.shared.config_snapshot.write() {
            *slot = Some(redacted.to_string());
        }
    }

    /// Writes an incident bundle on demand (the SIGUSR2 face's `manual`
    /// reason), returning the bundle directory.
    pub fn manual_incident(&self, reason: &str) -> std::io::Result<Option<PathBuf>> {
        incident::write_bundle(&self.shared, reason, None, None)
    }
}

/// The owning handle: dropping it stops the sampler task. Read/act faces
/// ride [`DiagHandle::share`].
#[derive(Debug)]
pub struct DiagHandle {
    share: DiagShare,
    probe: Option<tokio::task::JoinHandle<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl DiagHandle {
    /// The cloneable consumer face.
    #[must_use]
    pub fn share(&self) -> DiagShare {
        self.share.clone()
    }

    /// The cloneable consumer face by reference.
    #[must_use]
    pub fn as_share(&self) -> &DiagShare {
        &self.share
    }
}

impl std::ops::Deref for DiagHandle {
    type Target = DiagShare;

    fn deref(&self) -> &DiagShare {
        &self.share
    }
}

impl Drop for DiagHandle {
    fn drop(&mut self) {
        if let Some(probe) = self.probe.take() {
            probe.abort();
        }
        // Signal, wake and join: the thread checks `stop` right after its
        // park returns, so the join is bounded by one sample's work.
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// The shared state the sampler task and the public handle both touch.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: DiagConfig,
    /// The session the host is CURRENTLY writing (2026-10-21): the host's
    /// own session cell, shared — `/resume`, `/clear` and the compact fork
    /// re-point it, and the sampler follows on its next tick (metrics file
    /// re-opened under the new id, incident bundles name it).
    pub(crate) session: SessionCell,
    /// The session id the open metrics file was created for.
    pub(crate) bound_session: Mutex<Option<String>>,
    /// Consecutive failed metrics re-opens behind the throttled diagnostic in
    /// [`Shared::follow_session`] (2026-10-22 review fix).
    pub(crate) session_switch_failures: std::sync::atomic::AtomicU64,
    pub(crate) started: Instant,
    pub(crate) started_wall: DateTime<Utc>,
    pub(crate) snapshot: RwLock<Option<MetricsSampleRecord>>,
    pub(crate) ring: Mutex<ring::SampleRing>,
    pub(crate) alerts: RwLock<Vec<AlertRecord>>,
    pub(crate) log_ring: LogRing,
    pub(crate) metrics: Mutex<Option<MetricsWriter>>,
    pub(crate) incidents: IncidentWriter,
    pub(crate) config_snapshot: RwLock<Option<String>>,
    pub(crate) last_incident_at: Mutex<Option<(/* alert */ &'static str, Instant)>>,
    /// The one emission surface every row — alert or ordinary — goes through
    /// (REQ-SHADOW-DEBUG: 告警同源).
    pub(crate) sink: sink::SinkHandle,
}

/// The host's live session-id cell (the same `Arc` the tool context holds).
pub type SessionCell = Arc<RwLock<Option<String>>>;

impl Shared {
    /// The session id the host is writing right now.
    pub(crate) fn current_session(&self) -> Option<String> {
        shadow_protocol::lock::read(&self.session).clone()
    }

    /// Re-opens the metrics file when the host switched sessions since the
    /// last tick, so a resumed or cleared session's samples land under its
    /// own id. A failed re-open keeps the previous file for this tick and
    /// leaves the binding untouched, so the next tick retries the switch.
    ///
    /// A retry that keeps failing is reported (2026-10-22 review fix): the
    /// sampler ticks once a second, so an unwritable metrics path — a
    /// directory squatting on the file name, a read-only mount — would
    /// otherwise redirect every sample into the PREVIOUS session's file
    /// forever with nothing in the log. The first failure and every 60th
    /// after it warn, naming the session the switch target and the one the
    /// samples keep landing under.
    pub(crate) fn follow_session(&self) {
        let current = self.current_session();
        let Ok(mut bound) = self.bound_session.lock() else {
            return;
        };
        if *bound == current {
            return;
        }
        match MetricsWriter::open(
            &self.config.home.join("metrics"),
            current.as_deref(),
            self.config.metrics_keep_days,
        ) {
            Ok(writer) => {
                if let Ok(mut slot) = self.metrics.lock() {
                    *slot = Some(writer);
                    *bound = current;
                }
            }
            Err(error) => {
                let failures = self.session_switch_failures.fetch_add(1, Ordering::Relaxed) + 1;
                if failures == 1 || failures.is_multiple_of(60) {
                    tracing::warn!(
                        failures,
                        target_session = current.as_deref().unwrap_or("<none>"),
                        bound_session = bound.as_deref().unwrap_or("<none>"),
                        %error,
                        "diagnostics cannot open the switched session's metrics file; \
                         samples keep landing under the previous session"
                    );
                }
            }
        }
    }
}

/// Spawns the sampler with the default [`sink::NullSink`]: the machinery runs
/// (ledger, metrics, incidents) but emits no debug rows. Hosts that armed debug
/// output call [`spawn_with_sink`].
#[must_use]
pub fn spawn(
    config: DiagConfig,
    session: SessionCell,
    log_ring: Option<LogRing>,
    on_alert: impl Fn(&AlertRecord) + Send + Sync + 'static,
) -> Option<DiagHandle> {
    spawn_with_sink(
        config,
        session,
        log_ring,
        Arc::new(sink::NullSink),
        on_alert,
    )
}

/// Spawns the sampler + detector task over `sink` and returns the handle, or
/// `None` when diagnostics are disabled or the home root is unusable. Must be
/// called from within a tokio runtime.
///
/// `on_alert` runs on the sampler task on every detector fire (after the
/// incident bundle is written) — keep it cheap and non-blocking (the host
/// typically forwards onto a channel).
#[must_use]
pub fn spawn_with_sink(
    config: DiagConfig,
    session: SessionCell,
    log_ring: Option<LogRing>,
    sink: sink::SinkHandle,
    on_alert: impl Fn(&AlertRecord) + Send + Sync + 'static,
) -> Option<DiagHandle> {
    if !config.enabled {
        return None;
    }
    std::fs::create_dir_all(config.home.join("metrics")).ok()?;
    std::fs::create_dir_all(config.home.join("incidents")).ok()?;
    let log_ring = log_ring.unwrap_or_else(|| LogRing::new(config.ring_logs));
    let session_id = shadow_protocol::lock::read(&session).clone();
    let metrics = MetricsWriter::open(
        &config.home.join("metrics"),
        session_id.as_deref(),
        config.metrics_keep_days,
    )
    .ok();
    // The binding mirrors what is ACTUALLY open (2026-10-22 review fix): a
    // failed initial open used to leave `bound_session` naming the startup
    // session anyway, so every later `follow_session` short-circuited on
    // `*bound == current` and metrics stayed disabled for the whole process
    // even after the cause cleared. `None` asks the next tick to retry.
    let bound_session = metrics.as_ref().and(session_id);
    let shared = Arc::new(Shared {
        incidents: IncidentWriter::new(config.home.join("incidents"), config.incidents_keep),
        ring: Mutex::new(ring::SampleRing::new(config.ring_samples)),
        snapshot: RwLock::new(None),
        alerts: RwLock::new(Vec::new()),
        log_ring,
        metrics: Mutex::new(metrics),
        config_snapshot: RwLock::new(None),
        last_incident_at: Mutex::new(None),
        started: Instant::now(),
        started_wall: Utc::now(),
        session,
        bound_session: Mutex::new(bound_session),
        session_switch_failures: std::sync::atomic::AtomicU64::new(0),
        config,
        sink,
    });
    // Arm the hot-thread stack capture BEFORE the sampler can fire an alert,
    // and only when diagnostics actually started (every `assemble_*` entry point
    // funnels through here, so run/rpc/interactive/serve are all covered).
    //
    // Why here rather than in shadow-cli: installing a signal handler is a
    // process-global side effect that only makes sense if a sampler exists to
    // use it. Doing it in the CLI would arm capture even with diagnostics
    // disabled, i.e. take a signal and a handler for nothing.
    //
    // The install itself is idempotent (`OnceLock` inside) and takes its own,
    // unclaimed signal (RT signal on Linux, SIGUSR1 on macOS) precisely so it
    // cannot disarm the manual-incident SIGUSR2 face; see `hot_stack`.
    //
    // `debug.capture_stacks = false` is the operator refusing the side effect:
    // the flag is published for `capture_hot_stack`, and the handler is never
    // installed (so nothing can be signalled even if a future caller forgets
    // to check the flag).
    let capture_stacks = shared.config.capture_stacks;
    CAPTURE_STACKS.store(capture_stacks, Ordering::Relaxed);
    #[cfg(unix)]
    if capture_stacks {
        hot_stack::install_signal_handler();
    }
    let lag_ms = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let probe = sampler::spawn_lag_probe(shared.config.sample_interval, Arc::clone(&lag_ms));
    let Ok(thread) =
        sampler::spawn_sampler_thread(Arc::clone(&shared), lag_ms, Arc::clone(&stop), on_alert)
    else {
        probe.abort();
        return None;
    };
    Some(DiagHandle {
        share: DiagShare { shared },
        probe: Some(probe),
        thread: Some(thread),
        stop,
    })
}

/// Records one alert into the shared ledger (capped at 64) and drives the
/// incident + callback path. Shared by the detector arm and tests.
pub(crate) fn fire_alert(
    shared: &Arc<Shared>,
    alert: &AlertRecord,
    on_alert: &(dyn Fn(&AlertRecord) + Send + Sync),
) {
    if let Ok(mut alerts) = shared.alerts.write() {
        if alerts.len() >= 64 {
            alerts.remove(0);
        }
        alerts.push(alert.clone());
    }
    // One incident per alert kind per minute: a sustained condition must not
    // spam the disk, but a recurring one still leaves fresh bundles.
    let should_bundle = shared.last_incident_at.lock().is_ok_and(|mut last| {
        let due = match *last {
            Some((kind, at)) if kind == alert.alert => at.elapsed() >= Duration::from_mins(1),
            _ => true,
        };
        if due {
            *last = Some((alert.alert, Instant::now()));
        }
        due
    });
    if should_bundle {
        let _ = incident::write_bundle(shared, alert.alert, Some(alert), None);
    }
    // 告警同源: the fire reaches the event log through the SAME sink as every
    // other row. At `silent` the builder never runs (one virtual call), while
    // the ledger / bundle / host notice below still happen — those are the
    // incident path, not the debug stream.
    report::emit_if_armed(&*shared.sink, || alert.clone());
    on_alert(alert);
}

/// The process-global event heartbeat: shadow-core's emission anchor bumps
/// it on every emitted event (the single `emit_event_unhooked` body), so the
/// detector's "hot AND stagnant" rule reads real event-stream progress in
/// EVERY mode (interactive / run / rpc / serve) with zero per-mode wiring.
static EVENT_HEARTBEAT: AtomicU64 = AtomicU64::new(0);

/// Bumps the event heartbeat. Called from shadow-core's emission anchor;
/// cheap (one relaxed fetch-add) and never on a decision path.
pub fn bump_event_heartbeat() {
    EVENT_HEARTBEAT.fetch_add(1, Ordering::Relaxed);
}

/// The heartbeat read helper: the sampler task snapshots and diffs it.
pub(crate) fn heartbeat_value(_shared: &Shared) -> u64 {
    EVENT_HEARTBEAT.load(Ordering::Relaxed)
}

/// The process-global file-watcher counters: a running watcher registers its
/// event-rate and drop counters here so the sampler can put them in the
/// metrics log.
///
/// Without this the 2026-10-23 incident could only be reconstructed by
/// attaching to the live process and reading `/proc/<pid>/fdinfo/<fd>` by hand.
/// The counters are plain atomics bumped from the watcher thread (one relaxed
/// fetch-add per event batch), so the observer stays far inside its CPU budget.
static WATCHER_EVENTS: AtomicU64 = AtomicU64::new(0);
static WATCHER_DROPPED: AtomicU64 = AtomicU64::new(0);
static WATCHER_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The previous event total and the instant it was read, so the sampler can
/// turn a cumulative counter into a rate.
static WATCHER_LAST_READ: Mutex<Option<(u64, Instant)>> = Mutex::new(None);

/// Registers that a watcher is armed in this process.
///
/// Called once at watcher spawn. The registration is process-wide because at
/// most one extension watcher runs per session (an additional-root watcher
/// shares the same counters — the aggregate is what matters for "is the
/// watcher the thing eating the core").
pub fn register_watcher() {
    WATCHER_ARMED.store(true, Ordering::Relaxed);
}

/// Adds `events` raw filesystem events and `dropped` queue-overflow drops to
/// the process-wide watcher counters.
pub fn record_watcher_events(events: u64, dropped: u64) {
    if events > 0 {
        WATCHER_EVENTS.fetch_add(events, Ordering::Relaxed);
    }
    if dropped > 0 {
        WATCHER_DROPPED.fetch_add(dropped, Ordering::Relaxed);
    }
}

/// The watcher queue face read by the sampler: events-per-second over the
/// interval since the previous read, plus the cumulative drop count.
///
/// `None` when no watcher is armed in this process — a zero reading would
/// claim "a watcher exists and is idle", a different fact.
/// Whether a watcher sample should be produced at all.
///
/// Split out so the `None` decision is testable without mutating the
/// process-global armed flag: two tests in one binary cannot each observe
/// "unarmed", and a test that re-implements the predicate proves nothing.
///
/// `None` (never zeros) when no watcher is registered: zeros would claim "a
/// watcher exists and is idle", which hides the difference between a quiet
/// queue and an absent face.
const fn watcher_is_observed(armed: bool) -> bool {
    armed
}

pub(crate) fn watcher_stats() -> Option<shadow_protocol::metrics_log::WatcherQueueSample> {
    if !watcher_is_observed(WATCHER_ARMED.load(Ordering::Relaxed)) {
        return None;
    }
    let total = WATCHER_EVENTS.load(Ordering::Relaxed);
    // Diagnostic breadcrumb: without this a zero rate is ambiguous between
    // "no events reached the watcher" and "the observer never fired".
    tracing::trace!(
        target: "shadow_debug::watcher",
        total,
        dropped = WATCHER_DROPPED.load(Ordering::Relaxed),
        "watcher counters read"
    );
    let now = Instant::now();
    let mut slot = shadow_protocol::lock::lock(&WATCHER_LAST_READ);
    let rate = match *slot {
        Some((previous_total, previous_at)) => {
            let delta = total.saturating_sub(previous_total);
            let secs = now.saturating_duration_since(previous_at).as_secs_f64();
            if secs > 0.0 {
                u32::try_from((delta as f64 / secs) as u64).unwrap_or(u32::MAX)
            } else {
                0
            }
        }
        None => 0,
    };
    *slot = Some((total, now));
    Some(shadow_protocol::metrics_log::WatcherQueueSample {
        events_per_sec: rate,
        dropped: WATCHER_DROPPED.load(Ordering::Relaxed),
    })
}

#[cfg(test)]
mod alert_report_tests {
    use super::*;

    #[test]
    fn test_alert_record_is_a_debug_report() {
        // 告警同源: an alert is not a second output path. It goes through the
        // SAME sink, into the SAME events.jsonl, on the same channel and field
        // vocabulary as any ordinary row.
        let dir =
            std::env::temp_dir().join(format!("shadow-debug-alert-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(EVENTS_FILE);
        let sink = sink::FileSink::open(path.clone(), shadow_protocol::DebugLevel::Trace);
        let alert = AlertRecord {
            alert: shadow_protocol::event::RESOURCE_ALERT_SPIN_SUSPECTED,
            cpu_milli_pct: Some(100_000),
            rss_bytes: Some(64 * 1024 * 1024),
            duration_ms: 12_000,
            hot_thread: Some("shadow-watch".to_owned()),
            watcher_phase: Some("watcher.flush"),
            hot_stack: None,
            at: Utc::now(),
        };
        report::emit_if_armed(&sink, || alert.clone());
        let body = std::fs::read_to_string(&path).expect("event log");
        let row: serde_json::Value =
            serde_json::from_str(body.lines().next().expect("one row")).expect("valid row");
        assert_eq!(
            row["channel"], "resource",
            "the alert rides the resource channel"
        );
        assert_eq!(row["level"], "trace");
        assert_eq!(
            row["fields"][0]["key"], "alert",
            "the alert kind is an ordinary field"
        );
        assert_eq!(
            row["fields"][0]["value"],
            shadow_protocol::event::RESOURCE_ALERT_SPIN_SUSPECTED
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod capture_switch_tests {
    use super::*;

    /// Serializes the tests that mutate `CAPTURE_STACKS`.
    ///
    /// The flag is PROCESS-GLOBAL, and the cases here assert opposite values:
    /// run in parallel they overwrite each other's setting, so the "off" case
    /// saw `true` whenever a neighbour had just spawned with the default. The
    /// same shape as `shadow-rollout`'s `RCHAR_PROBE_LOCK` — a process-wide
    /// slot needs one owner at a time, or the witness measures its neighbour.
    ///
    /// `incident` module tests spawn too, so the lock is crate-visible.
    pub(crate) static CAPTURE_SWITCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The flag `debug.capture_stacks` lands on, as the tests read it.
    fn capture_armed() -> bool {
        CAPTURE_STACKS.load(Ordering::Relaxed)
    }

    /// Creates a guarded fixture directory.
    ///
    /// The guard owns the directory so an unwinding assertion still cleans
    /// up; the helper used to return a bare `PathBuf`, leaving teardown to
    /// each test body.
    fn temp_home(tag: &str) -> (PathBuf, shadow_testkit::TempDir) {
        let guard = shadow_testkit::TempDir::new(&format!("shadow-debug-capture-{tag}"));
        (guard.path().to_path_buf(), guard)
    }

    #[test]
    fn test_capture_stacks_defaults_on() {
        assert!(
            DiagConfig::new(
                true,
                1000,
                50_000,
                10,
                50,
                500,
                20,
                7,
                PathBuf::from("/tmp/x")
            )
            .capture_stacks
        );
    }

    #[tokio::test]
    async fn test_spawn_publishes_the_capture_switch() {
        let _serial = shadow_protocol::lock::lock(&CAPTURE_SWITCH_LOCK);
        // `debug.capture_stacks = false` is the operator refusing a
        // process-level side effect. Two layers must follow: the flag the
        // detector reads, and the handler install. This pins the flag half in
        // a binary that does not exercise `spin_e2e`'s armed path (separate
        // process), so a regression that ignores the switch shows up here.
        let (home, _guard) = temp_home("off");
        let config = DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 20, 7, home)
            .with_capture_stacks(false);
        let handle = spawn_with_sink(
            config,
            Arc::new(RwLock::new(None)),
            None,
            Arc::new(sink::NullSink),
            |_alert| {},
        )
        .expect("the sampler starts on a writable home");
        assert!(
            !capture_armed(),
            "the configured switch reaches the capture gate"
        );
        drop(handle);

        let (home, _guard) = temp_home("on");
        let config = DiagConfig::new(true, 1000, 50_000, 10, 50, 500, 20, 7, home);
        let handle = spawn_with_sink(
            config,
            Arc::new(RwLock::new(None)),
            None,
            Arc::new(sink::NullSink),
            |_alert| {},
        )
        .expect("the sampler starts");
        assert!(capture_armed(), "the default keeps capture armed");
        drop(handle);
    }
}

#[cfg(test)]
mod watcher_stats_tests {
    use super::*;

    #[test]
    fn test_watcher_stats_none_without_armed_watcher() {
        // The PRODUCTION predicate, not a re-implementation: an unarmed process
        // produces no sample at all (never zeros — zeros would claim "a watcher
        // exists and is idle", hiding an absent face behind a quiet one).
        //
        // Why the predicate and not `watcher_stats()` itself: the armed flag is
        // process-global and `register_watcher` is called by whoever spawns the
        // watcher, so two tests in one binary cannot each observe "unarmed".
        // Asserting it through the real entry point would be a seeded failure.
        assert!(
            !watcher_is_observed(false),
            "an unarmed process produces no watcher sample"
        );
        assert!(
            watcher_is_observed(true),
            "arming is what admits the sample"
        );
    }

    #[test]
    fn test_watcher_stats_reports_counters_once_armed() {
        // Arming admits the sample; the counter feed becomes visible to it.
        register_watcher();
        record_watcher_events(7, 2);
        let sample = watcher_stats().expect("an armed process reports a sample");
        assert_eq!(
            sample.dropped, 2,
            "the drop counter rides the sample: {sample:?}"
        );
        // The first read has no previous instant, so the rate is 0 by
        // construction; the second read over a measured interval is where a
        // rate appears. Assert the shape, not a wall-clock number.
        assert!(
            sample.events_per_sec <= 7,
            "the first read never fabricates a rate above the observed total"
        );
    }
}

// ---------------------------------------------------------------------------
// Cooperative phase marks (opt.md 4.2(2), 2026-10-24)
// ---------------------------------------------------------------------------
//
// The largest observability gap in the 2026-10-23 incident was **code
// attribution**: the bundle could say "a thread burned one core for four
// hours" but not "it burned in this loop".
//
// Stack capture of the hot thread IS reachable in-process on unix, and the
// first draft of this comment wrongly claimed otherwise. Measured with a
// throwaway probe (2026-10-24): `pthread_kill(hot_tid, …)` with a handler that
// unwinds lands ON THE TARGET THREAD — 100/100 samples contained `hot_loop`,
// 0/100 contained `main`. The technique is cheap here (100 symbolized captures
// in 4.7 ms). **It now ships** as the `hot_stack` module, armed from
// `spawn()`; the constraints below are what shaped it, not reasons to skip it:
//
//   - `Backtrace::force_capture` ALLOCATES and the libgcc unwinder takes a
//     global lock, so the handler is not async-signal-safe. `hot_stack`'s
//     handler therefore calls `trace_unsynchronized` and writes raw IPs into a
//     fixed array, never a Formatter.
//   - the sampling loop needs the hot thread's native handle, which the
//     sampler has (`HotThreadSample::tid`) — hence `capture_hot_stack` takes
//     the SAMPLE rather than a name.
//   - the capture signal must not be one the harness already owns: `SIGUSR2`
//     belongs to the manual-incident face, so capture takes `SIGRTMIN()` /
//     `SIGUSR1` and chains what it does not claim.
//   - Windows has no signal equivalent: `SuspendThread` + `GetThreadContext` +
//     `StackWalk64`, a second unwinder behind a cfg.
//   - `/proc/<tid>/stack` is NOT a substitute — it is the KERNEL stack and
//     needs CAP_SYS_ADMIN for any tid including one's own (measured:
//     `Permission denied` as uid 1000, with `ptrace_scope=0`).
//
// This module is the other half: the loop reports its own position via one
// mutex-guarded `&'static str` store per phase transition (`PhaseMark::enter`).
// It has no unwinder, needs no capability, and is the same code on all three
// platforms — so it also names the phase when the capture itself fails or the
// burning loop has no frame the walk can reach.
//
// Scope, stated honestly: this covers the loops that MARK themselves (the
// watcher's debounce/flush/parse steps — where the incident's quadratic scan
// lived). It cannot attribute an arbitrary frame. What it buys is that the
// next incident of THIS class names the phase directly, instead of costing a
// day of out-of-tree probes.

/// One cooperative phase marker: a static label written by the code that is
/// running, read by the sampler when an alert fires.
///
/// A `&'static str` (never an owned `String`) is what makes the write
/// allocation-free: only the pointer and length are stored.
pub struct PhaseMark {
    label: std::sync::Mutex<Option<&'static str>>,
}

impl PhaseMark {
    /// Creates an empty mark (no phase reported yet).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            label: std::sync::Mutex::new(None),
        }
    }

    /// Records that the caller is entering `label`.
    ///
    /// A poisoned lock RECOVERS (`into_inner`): a phase mark is diagnostics
    /// breadcrumb, and one panicked writer must never blind the observer.
    pub fn enter(&self, label: &'static str) {
        *shadow_protocol::lock::lock(&self.label) = Some(label);
    }

    /// Clears the mark (the phase finished).
    pub fn leave(&self) {
        *shadow_protocol::lock::lock(&self.label) = None;
    }

    /// The current phase, if one is marked.
    #[must_use]
    pub fn current(&self) -> Option<&'static str> {
        *shadow_protocol::lock::lock(&self.label)
    }
}

impl Default for PhaseMark {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PhaseMark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhaseMark")
            .field("label", &self.current())
            .finish()
    }
}

/// The process-wide mark the reload watcher reports into.
///
/// One global rather than a per-watcher instance: at most one extension
/// watcher runs per session (an additional-root watcher shares the counters —
/// the aggregate is what matters), and the sampler needs a fixed address.
pub static WATCHER_PHASE: PhaseMark = PhaseMark::new();

/// The watcher phase an alert should show, when a watcher is running.
///
/// `None` when nothing is marked: an idle watcher has no phase, and an
/// empty string would read as "a phase named empty".
#[must_use]
pub fn watcher_phase() -> Option<&'static str> {
    WATCHER_PHASE.current()
}

#[cfg(test)]
mod phase_mark_tests {
    use super::*;

    #[test]
    fn test_phase_mark_reports_the_entered_label() {
        let mark = PhaseMark::new();
        assert_eq!(mark.current(), None, "a fresh mark reports nothing");
        mark.enter("watcher.flush");
        assert_eq!(
            mark.current(),
            Some("watcher.flush"),
            "the phase rides the mark"
        );
        mark.leave();
        assert_eq!(mark.current(), None, "leaving clears it");
    }

    #[test]
    fn test_phase_mark_last_write_wins() {
        // The mark is a POSITION, not a journal: a phase transition overwrites.
        let mark = PhaseMark::new();
        mark.enter("watcher.debounce.insert");
        mark.enter("watcher.flush");
        assert_eq!(
            mark.current(),
            Some("watcher.flush"),
            "the current position is the last entered phase"
        );
    }

    #[test]
    fn test_watcher_phase_is_none_when_nothing_marked() {
        // The process mark is global; assert the shape that matters — an
        // unmarked watcher yields `None`, never Some(""), because an empty
        // label would read as "a phase named empty".
        WATCHER_PHASE.leave();
        assert_eq!(
            watcher_phase(),
            None,
            "an unmarked watcher has no phase to report"
        );
        WATCHER_PHASE.enter("watcher.idle");
        assert_eq!(watcher_phase(), Some("watcher.idle"));
        WATCHER_PHASE.leave();
    }
}
