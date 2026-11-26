//! Debug wiring for the `shadow` binary (REQ-SHADOW-DEBUG): the tracing
//! subscriber (the ONLY subscriber face in the workspace — library crates keep
//! the facade), the process-level sampler/detector assembly, the SIGUSR2
//! manual-incident face, and the `shadow stats` / `shadow doctor` read faces
//! over the project's `.shadow/debug/` root.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Once, OnceLock};

use shadow_config::DebugSettings;
use shadow_debug::{AlertRecord, DebugRoot, DiagConfig, DiagHandle, DiagShare};
use shadow_protocol::DebugLevel;
use shadow_protocol::metrics_log::{MetricsLogHeader, MetricsSampleRecord};
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// The process-lifetime guard for the non-blocking file writer (dropping it
/// would strand buffered lines; the binary lives as long as the guard).
static LOG_GUARD: OnceLock<tracing_appender::non_blocking::WorkerGuard> = OnceLock::new();

/// The non-blocking log writer's queue bound (lines).
const LOG_QUEUE_LINES: usize = 1024;

/// The tracing filter level derived from the one `[debug] level` vocabulary.
///
/// `silent` keeps the log face at `warn` (the debug event surface is off, but
/// the log ring still captures what incident bundles need); `trace` and
/// `verbose` raise it, since both ask for more detail.
#[must_use]
pub const fn tracing_level(level: DebugLevel) -> &'static str {
    match level {
        DebugLevel::Off => "off",
        DebugLevel::Silent => "warn",
        DebugLevel::Trace => "debug",
        DebugLevel::Verbose => "trace",
    }
}

/// Initializes tracing: a daily-rolled file under the PROJECT's
/// `.shadow/debug/logs/`, plus the in-memory ring incident bundles draw from.
///
/// The terminal is never a tracing sink: interactive mode owns it, and the
/// headless faces carry their own protocol-clean stdout/stderr. The retired
/// `log_to_stderr` / `SHADOW_LOG` faces point here instead.
/// Idempotent: a second call is a no-op (tests drive several assemblies).
pub fn init_tracing(
    settings: &DebugSettings,
    root: &DebugRoot,
    log_ring: Option<shadow_debug::LogRing>,
) {
    let level = tracing_level(settings.level);
    let file_layer = (level != "off").then(|| {
        if !root.writable {
            return None;
        }
        let logs = root.path.join("logs");
        std::fs::create_dir_all(&logs).ok()?;
        let appender = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .max_log_files(7)
            .filename_prefix("shadow")
            .build(logs)
            .ok()?;
        // The default queue preallocates 128_000 slots (tens of MB of idle
        // RSS — measured 35MB -> 63MB, breaking the 60MB budget). 1024 lines
        // absorbs any realistic burst at warn level; `lossy` drops under
        // sustained overload instead of back-pressuring the caller, so the
        // logger can never stall the event loop it observes.
        let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
            .buffered_lines_limit(LOG_QUEUE_LINES)
            .lossy(true)
            .finish(appender);
        let _ = LOG_GUARD.set(guard);
        let filter = tracing_subscriber::filter::EnvFilter::new(level);
        Some(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer)
                .with_filter(filter),
        )
    });
    let ring_layer = log_ring.map(|ring| {
        shadow_debug::logring::RingLayer::new(ring).with_filter(
            tracing_subscriber::filter::EnvFilter::new(if level == "off" { "warn" } else { level }),
        )
    });
    // Some layers are None on purpose (off level, unwritable root);
    // `with(None)` is a documented no-op.
    let _ = tracing_subscriber::registry()
        .with(file_layer.flatten())
        .with(ring_layer)
        .try_init();
}

/// The debug inputs every mode resolves off its prechecked config: the
/// `[debug]` settings, the project-level artifact root, and the redacted
/// effective-config snapshot the incident meta records. Resolving all of them
/// in one place keeps the snapshot from being forgotten by any one mode.
#[derive(Debug, Clone)]
pub struct DiagInputs {
    /// The resolved `[debug]` table.
    pub settings: DebugSettings,
    /// The project-level artifact root (resolved, with its write state).
    pub root: DebugRoot,
    /// The project directory the root was resolved against (`shadow doctor`
    /// prints it; nothing reads the user's home as a fallback).
    pub project_root: PathBuf,
    /// `Config::redacted_json` of the session's effective config, when one
    /// loaded (`set_config_snapshot` redacts once more through the protocol
    /// single source).
    pub snapshot: Option<serde_json::Value>,
    /// The notices the assembly owes the operator (a legacy `[diagnostics]`
    /// migration, an unwritable artifact root), captured HERE and printed
    /// after [`init_tracing`] installs the only subscriber. Emitting them with
    /// `tracing::warn!` in [`Self::resolve`] dropped them on the floor — no
    /// subscriber exists yet at every entry point — and the degrade notice is
    /// once-per-process, so the promise was spent without ever being kept.
    pub notices: Vec<String>,
    /// The live fan-out, built on first use. The TUI panel and the webui
    /// `/ws/debug` channel subscribe to it; nothing else owns a second bus.
    broadcast: OnceLock<std::sync::Arc<shadow_debug::BroadcastSink>>,
    /// The armed sink, built on first use. Caching is not an optimisation:
    /// every call used to construct its own [`shadow_debug::FileSink`] with
    /// its own descriptor and its own rotation state, so `run` opened
    /// `events.jsonl` four times — when one handle detected the 8 MiB cap and
    /// renamed the file, the others kept appending to the moved inode.
    sink: OnceLock<shadow_debug::SinkHandle>,
}

impl DiagInputs {
    /// Resolves the inputs; an unknown or mis-typed `[debug]` key is the loud
    /// startup failure (the 042 catalogue discipline). A legacy
    /// `[diagnostics]` table is migrated once, with one hint.
    pub fn resolve(config: Option<&shadow_config::Config>) -> Result<Self, String> {
        let settings = shadow_config::debug_from_config(config)?;
        let mut notices = Vec::new();
        if let Some(notice) = shadow_config::debug_migration_notice(config) {
            notices.push(notice);
        }
        let project_root = project_root(config);
        let root = shadow_debug::resolve_debug_root(&project_root, &settings.dir);
        publish_root(&root.path);
        if let Some(notice) = shadow_debug::degrade_notice(&root) {
            notices.push(notice);
        }
        Ok(Self {
            settings,
            root,
            project_root,
            snapshot: config.map(shadow_config::Config::redacted_json),
            notices,
            broadcast: OnceLock::new(),
            sink: OnceLock::new(),
        })
    }

    /// Prints the deferred notices through the tracing face.
    ///
    /// Call AFTER [`init_tracing`]: the file layer (and, for a headless face,
    /// the operator's stderr line) is the only place the notice can land.
    /// Returns the lines so a headless caller can also put them on stderr.
    pub fn flush_notices(&self) -> Vec<String> {
        for notice in &self.notices {
            tracing::warn!("{notice}");
        }
        self.notices.clone()
    }

    /// The level this session actually runs at: a process-level `--debug` can
    /// only RAISE it, never lower a configured `trace`/`verbose`.
    #[must_use]
    pub fn effective_level(&self, debug_flag: bool) -> DebugLevel {
        if debug_flag && !self.settings.level.emits_traces() {
            DebugLevel::Trace
        } else {
            self.settings.level
        }
    }

    /// Whether the self-observation machinery (sampler, metrics, incidents)
    /// runs this session.
    ///
    /// Two spellings disable it: the `enabled` master switch, and `level =
    /// "off"` — the level vocabulary's own words are "Nothing at all: no
    /// sink, no files, no panels", so an off session must not write metrics or
    /// incident bundles behind the operator's back. `--debug` raises `off` to
    /// `trace`, which re-arms both.
    #[must_use]
    pub fn machinery_enabled(&self, debug_flag: bool) -> bool {
        self.settings.enabled && self.effective_level(debug_flag) != DebugLevel::Off
    }

    /// The sink this session emits through.
    ///
    /// A `silent`/`off` level or an unwritable root yields the inert sink, so
    /// an emitting site never grows an `Option` branch and a report builder
    /// never runs. An armed session writes the file AND feeds the live
    /// subscribers through one [`shadow_debug::Tee`] — constructed once and
    /// shared by every consumer.
    #[must_use]
    pub fn sink(&self, debug_flag: bool) -> shadow_debug::SinkHandle {
        let level = self.effective_level(debug_flag);
        if !level.emits_traces() {
            return std::sync::Arc::new(shadow_debug::NullSink);
        }
        std::sync::Arc::clone(self.sink.get_or_init(|| {
            let live: shadow_debug::SinkHandle = self.broadcast_handle(level);
            let Some(path) = self.root.events_path() else {
                return live;
            };
            let file: shadow_debug::SinkHandle =
                std::sync::Arc::new(shadow_debug::FileSink::open(path, level));
            std::sync::Arc::new(shadow_debug::Tee::new(level, file, live))
        }))
    }

    /// The live fan-out for a subscriber (the `/ws/debug` channel and the rpc
    /// `agent.debug` notification). `None` when the session emits nothing.
    #[must_use]
    pub fn broadcast(
        &self,
        debug_flag: bool,
    ) -> Option<std::sync::Arc<shadow_debug::BroadcastSink>> {
        self.effective_level(debug_flag)
            .emits_traces()
            .then(|| self.broadcast_handle(self.effective_level(debug_flag)))
    }

    fn broadcast_handle(&self, level: DebugLevel) -> std::sync::Arc<shadow_debug::BroadcastSink> {
        std::sync::Arc::clone(
            self.broadcast
                .get_or_init(|| std::sync::Arc::new(shadow_debug::BroadcastSink::new(level, 256))),
        )
    }
}

/// The debug root the in-session read faces (`/debug` panel) use.
///
/// Set once at [`DiagInputs::resolve`]: the panels are reachable from the
/// event loop, which has no config handle, and a second resolution there would
/// re-read the config mid-session.
static DEBUG_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Records the resolved root for the read faces (idempotent).
fn publish_root(root: &Path) {
    let _ = DEBUG_ROOT.set(root.to_path_buf());
}

/// The newest `limit` debug rows as single display lines, oldest first.
///
/// Reads the project's `events.jsonl` (and its rotated tail), so the `/debug`
/// panel shows exactly what the file holds — the same projection the headless
/// pointer line names.
#[must_use]
pub fn debug_rows(limit: usize) -> Vec<String> {
    let Some(root) = DEBUG_ROOT.get() else {
        return Vec::new();
    };
    let events = root.join(shadow_debug::EVENTS_FILE);
    shadow_debug::FileSink::tail_at(&events, limit)
        .iter()
        .map(|line| shadow_debug::row_text_from_json(line))
        .collect()
}

/// The `/debug` panel's event-log section: the newest rows, oldest first, with
/// the hidden count named (an empty section would read as "nothing happened").
#[must_use]
pub fn debug_events_section(rows: &[String], limit: usize) -> String {
    if rows.is_empty() {
        return "\nevents: none yet (the log starts at level trace)\n".to_owned();
    }
    let mut out = format!("\nevents: {} most recent", rows.len().min(limit));
    for row in rows.iter().take(limit) {
        out.push_str("\n  ");
        out.push_str(row);
    }
    out.push('\n');
    out
}

/// The project directory artifacts belong to: the directory containing the
/// loaded `shadow.toml` when there is one, the process cwd otherwise.
fn project_root(config: Option<&shadow_config::Config>) -> PathBuf {
    config
        .and_then(shadow_config::Config::main_config_dir)
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Maps the config face into the debug runtime shape and spawns the
/// sampler/detector task, the panic hook (once per process) and the SIGUSR2
/// manual-incident face. Returns `None` when the machinery is disabled or the
/// root is unusable — in that case the crash-capture hook is still installed
/// (unless `level = "off"` promised no files at all), because a panic bundle
/// needs no sampler and was previously written even with diagnostics off.
pub fn assemble_diag(
    inputs: &DiagInputs,
    session: shadow_debug::SessionCell,
    log_ring: shadow_debug::LogRing,
    debug_flag: bool,
    on_alert: impl Fn(&AlertRecord) + Send + Sync + 'static,
) -> Option<DiagHandle> {
    let settings = &inputs.settings;
    let incidents_keep = usize::try_from(settings.incidents_keep).unwrap_or(20);
    let config = DiagConfig::new(
        inputs.machinery_enabled(debug_flag),
        settings.sample_interval_ms,
        u32::try_from(settings.stall_cpu_milli_pct).unwrap_or(50_000),
        settings.stall_secs,
        settings.rss_growth_mb_per_min,
        settings.loop_lag_ms,
        incidents_keep,
        settings.metrics_keep_days,
        inputs.root.path.clone(),
    )
    .with_cpu_sustained_secs(settings.cpu_sustained_secs)
    .with_ring_samples(settings.ring_samples)
    .with_ring_logs(settings.ring_logs)
    .with_capture_stacks(settings.capture_stacks);
    let sink = inputs.sink(debug_flag);
    let Some(handle) =
        shadow_debug::spawn_with_sink(config, session, Some(log_ring), sink, on_alert)
    else {
        // The machinery asked to run but could not (no writable dirs, thread
        // spawn refused) — or the operator turned it off. Either way the crash
        // face survives unless the level promises no files; the alternative
        // (returning here silently) lost panic bundles entirely.
        if inputs.effective_level(debug_flag) != DebugLevel::Off {
            install_panic_hook_file_only_once(&inputs.root, incidents_keep);
        }
        if inputs.machinery_enabled(debug_flag) {
            tracing::warn!(
                root = %inputs.root.path.display(),
                "debug sampler did not start (artifact root unusable or thread spawn refused); \
                 metrics and incident bundles are disabled for this session"
            );
        }
        return None;
    };
    install_panic_hook_once(handle.share());
    if let Some(snapshot) = inputs.snapshot.as_ref() {
        handle.set_config_snapshot(snapshot);
    }
    spawn_signal_face(handle.share());
    Some(handle)
}

/// The headless-mode assembly (run / rpc / serve, REQ-SHADOW-047-CLI): the
/// turn future owns `&mut AgentLoop` there, so alerts do not ride the live
/// bus. An alert is harness self-observation, not conversation: it is
/// written to the diagnostics log (with the incident bundle the detector
/// already wrote) and never to the session JSONL (2026-10-21 user decision).
/// `echo_stderr` adds a `shadow: warning:` line for the run face, whose
/// stderr IS the operator channel; rpc/serve keep stdout/stderr
/// protocol-clean.
#[must_use]
pub fn assemble_headless(
    inputs: &DiagInputs,
    session_id: Option<String>,
    echo_stderr: bool,
    debug_flag: bool,
) -> Option<DiagHandle> {
    let log_ring = shadow_debug::LogRing::new(
        usize::try_from(inputs.settings.ring_logs).unwrap_or(shadow_debug::DEFAULT_LOG_RING_CAP),
    );
    init_tracing(&inputs.settings, &inputs.root, Some(log_ring.clone()));
    // The notices resolve() captured (legacy-table migration, unwritable
    // root) are printed NOW: before `init_tracing` there was no subscriber,
    // so the warn was dropped and the once-per-process degrade flag was spent
    // without the operator ever seeing it.
    for notice in inputs.flush_notices() {
        if echo_stderr {
            crate::err_out(format!("shadow: warning: {notice}"));
        }
    }
    // One pointer line, never the rows: a headless face says where the file
    // is and at which level, so an operator does not have to guess. The rows
    // themselves stay in the file (`--debug` no longer dumps bodies to stderr,
    // which put an 80 KB request dump in the operator channel).
    if debug_flag || inputs.settings.level.emits_traces() {
        crate::err_out(inputs.root.pointer_line(inputs.effective_level(debug_flag)));
    }
    let session = std::sync::Arc::new(std::sync::RwLock::new(session_id));
    assemble_diag(inputs, session, log_ring, debug_flag, move |alert| {
        log_alert(alert);
        if echo_stderr {
            crate::err_out(format!("shadow: warning: {}", alert_summary(alert)));
        }
    })
}

/// The serve assembly (REQ-SHADOW-047-CLI/SERVE): process diagnostics bound
/// to the serving session plus the `/metrics` source over the same handle.
/// The handle is the guard — the caller keeps it for the process lifetime.
#[must_use]
pub fn assemble_serve(
    inputs: &DiagInputs,
    session_id: &str,
) -> (Option<DiagHandle>, Option<shadow_server::MetricsSource>) {
    let handle = assemble_headless(inputs, Some(session_id.to_owned()), false, false);
    let metrics = handle.as_ref().map(|handle| {
        let share = handle.share();
        shadow_server::MetricsSource(std::sync::Arc::new(move || metrics_json(&share)))
    });
    (handle, metrics)
}

/// The `/metrics` JSON body (REQ-SHADOW-047-SERVE): the latest sample's
/// fields, uptime, detector alert count and ring depth — numbers and enum
/// words only.
#[must_use]
pub fn metrics_json(share: &DiagShare) -> serde_json::Value {
    let sample = share.snapshot();
    serde_json::json!({
        "enabled": true,
        "uptime_secs": share.uptime().as_secs(),
        "alert_count": share.alert_count(),
        "ring_depth": share.ring_depth(),
        "latest_alert": share.alerts().last().map(|alert| alert.alert),
        "sample": sample,
    })
}

/// The process-wide install guard: exactly one panic hook is installed,
/// whichever variant wins the race.
static PANIC_HOOK_INSTALLED: Once = Once::new();

/// The panic hook installs once per process, bound to the live diagnostics
/// share so the crash bundle carries the sample ring, thread table, log ring
/// and session id (the three sidecars that were 0 bytes in every historical
/// panic bundle).
fn install_panic_hook_once(share: DiagShare) {
    PANIC_HOOK_INSTALLED.call_once(|| {
        shadow_debug::panic_hook::install_panic_hook_with_share(share);
    });
}

/// The crash-capture hook for a session with NO live diagnostics share: the
/// machinery is off (`debug.enabled = false`) or its root is unusable.
///
/// A panic bundle needs no sampler — it writes the crash record alone — and
/// the pre-REQ-SHADOW-DEBUG assembly installed this hook regardless of whether
/// the sampler started. Losing it made "diagnostics disabled" silently also
/// mean "crashes leave nothing behind".
fn install_panic_hook_file_only_once(root: &shadow_debug::DebugRoot, keep: usize) {
    let incidents = root.path.join("incidents");
    PANIC_HOOK_INSTALLED.call_once(|| {
        shadow_debug::panic_hook::install_panic_hook(incidents, keep);
    });
}

/// Writes one alert fire to the diagnostics log with every reading — the
/// durable record of an alert (the incident bundle carries the forensics).
pub fn log_alert(alert: &AlertRecord) {
    tracing::warn!(
        alert = alert.alert,
        duration_ms = alert.duration_ms,
        cpu_milli_pct = ?alert.cpu_milli_pct,
        rss_bytes = ?alert.rss_bytes,
        hot_thread = ?alert.hot_thread,
        "diagnostics resource alert"
    );
}

/// One line naming an alert and its readings — the stderr face and the
/// `--debug` trace body share it.
#[must_use]
pub fn alert_summary(alert: &AlertRecord) -> String {
    let mut line = format!("resource alert {} ({}ms)", alert.alert, alert.duration_ms);
    if let Some(cpu) = alert.cpu_milli_pct {
        let _ = write!(line, ", cpu {:.1}%", f64::from(cpu) / 1_000.0);
    }
    if let Some(rss) = alert.rss_bytes {
        let _ = write!(line, ", rss {}MiB", rss / (1024 * 1024));
    }
    if let Some(thread) = alert.hot_thread.as_deref() {
        let _ = write!(line, ", hot thread {thread}");
    }
    line
}

/// The debug root a read face uses.
///
/// With `--dir`, that path (absolute verbatim, relative against the process
/// cwd). Without it the root is resolved exactly the way the WRITER resolves
/// it — the project root that carries `shadow.toml` plus `[debug] dir` — so
/// `shadow stats`/`doctor` find what the session actually wrote instead of
/// guessing `<cwd>/.shadow/debug` (which is wrong whenever the config sets
/// `dir` or was discovered in a parent directory). Pure resolution: a read
/// face must not create directories it is only inspecting.
#[must_use]
fn read_root(dir: Option<&Path>) -> PathBuf {
    let project = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(dir) = dir {
        return shadow_debug::debug_home(&project, dir);
    }
    let config = match crate::run::load_config() {
        Ok(config) => config,
        Err(error) => {
            // A config that will not load means the reader cannot know the
            // configured root. Say so and fall back to the default instead of
            // guessing silently.
            crate::err_out(format!(
                "shadow: warning: {error}; reading the default debug root"
            ));
            return shadow_debug::debug_home(&project, Path::new(".shadow/debug"));
        }
    };
    let project = project_root(Some(&config));
    match shadow_config::debug_from_config(Some(&config)) {
        Ok(settings) => shadow_debug::debug_home(&project, &settings.dir),
        Err(error) => {
            // A broken [debug] table must not silently send the reader to a
            // default directory: name the problem and use the default so the
            // command still answers.
            crate::err_out(format!(
                "shadow: warning: {error}; reading the default debug root"
            ));
            shadow_debug::debug_home(&project, Path::new(".shadow/debug"))
        }
    }
}

/// `shadow doctor symbols`: resolve a bundle's stack offsets to names.
///
/// Reads `crash.txt` from the bundle (the file the alert face writes the
/// captured stack into) and hands the block to `shadow_debug::symbolize`. With
/// no `--bundle`, the most recent incident bundle under the project's debug
/// root is used — the common case right after an alert.
#[must_use]
pub fn symbols_cmd(
    bundle: Option<&std::path::Path>,
    binary: Option<&std::path::Path>,
    dir: Option<&Path>,
) -> ExitCode {
    let bundle_dir = if let Some(dir) = bundle {
        dir.to_path_buf()
    } else {
        let root = read_root(dir);
        let Some((name, _)) = list_incidents(&root).into_iter().next() else {
            crate::err_out(format!(
                "shadow doctor symbols: no incident bundles under {}",
                root.join("incidents").display()
            ));
            return ExitCode::FAILURE;
        };
        root.join("incidents").join(name)
    };
    let crash = bundle_dir.join("crash.txt");
    let text = match std::fs::read_to_string(&crash) {
        Ok(text) => text,
        Err(error) => {
            crate::err_out(format!(
                "shadow doctor symbols: cannot read {}: {error}",
                crash.display()
            ));
            return ExitCode::FAILURE;
        }
    };
    print!(
        "{}",
        shadow_debug::symbolize::render_symbolized(&text, binary)
    );
    ExitCode::SUCCESS
}

/// The SIGUSR2 face (unix): each signal writes a `manual` incident bundle;
/// with the `profiling` feature and `SHADOW_PPROF=1` it additionally captures
/// a ~10s CPU flamegraph next to the bundle. Non-unix: a documented no-op
/// (REQ-SHADOW-047-CLI degrade).
#[cfg(unix)]
fn spawn_signal_face(share: DiagShare) {
    tokio::spawn(async move {
        let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2())
        else {
            return;
        };
        loop {
            signal.recv().await;
            maybe_pprof_capture(&share);
            match share.manual_incident("manual") {
                Ok(Some(dir)) => {
                    tracing::warn!(bundle = %dir.display(), "SIGUSR2: incident bundle written");
                }
                Ok(None) => tracing::warn!("SIGUSR2: no samples yet, incident skipped"),
                Err(error) => tracing::warn!(%error, "SIGUSR2: incident write failed"),
            }
        }
    });
}

/// The non-unix no-op face (REQ-SHADOW-047-CLI: the mechanism degrades, the
/// build never does).
#[cfg(not(unix))]
fn spawn_signal_face(_share: DiagShare) {}

// The no-op twin, needed whenever the real one is compiled out. It is
// reached only from `spawn_signal_face`, which is `cfg(unix)`; on Windows
// nothing calls it, so the binding is unix-only to avoid dead code there.
#[cfg(all(
    unix,
    not(all(feature = "profiling", target_os = "linux", target_env = "gnu"))
))]
fn maybe_pprof_capture(_share: &DiagShare) {}

#[cfg(all(feature = "profiling", target_os = "linux", target_env = "gnu"))]
fn maybe_pprof_capture(share: &DiagShare) {
    if std::env::var("SHADOW_PPROF").ok().as_deref() != Some("1") {
        return;
    }
    let incidents = share.home().join("incidents");
    // The capture blocks for the profile window: a dedicated thread keeps it
    // off the async runtime.
    std::thread::spawn(move || {
        let Ok(guard) = pprof::ProfilerGuard::new(100) else {
            return;
        };
        std::thread::sleep(std::time::Duration::from_secs(10));
        let Ok(report) = guard.report().build() else {
            return;
        };
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
        let path = incidents.join(format!("profile-{stamp}-{}.svg", std::process::id()));
        if let Ok(file) = std::fs::File::create(&path)
            && report.flamegraph(file).is_ok()
        {
            tracing::warn!(profile = %path.display(), "SIGUSR2: pprof flamegraph written");
        }
    });
}

/// The `/status` panel's hook-execution section (C3).
///
/// Before this, the only hook facts on disk were FAILURES
/// (`EventKind::HookFailed`): a successful hook's label, exit code and
/// wall-clock duration lived solely in the bounded in-memory trail
/// (`AgentLoop::hook_diagnostics`, capped at 128 lines), which no production
/// face read. So "which hooks ran, and how long did they take" was
/// unanswerable after the fact.
///
/// Deliberately a PANEL section, not a new persisted event kind: an event per
/// hook execution would put one JSONL row on the wire for every hook run of
/// every turn, which is a wire-schema change (version bump + downgrade rule)
/// bought for data that is diagnostic, not conversational. The trail already
/// holds the rendered lines — showing them costs no schema, and an operator
/// who needs the same facts post-mortem still has the failure face plus
/// `--debug` traces.
///
/// The section is TAIL-BOUNDED ([`HOOK_PANEL_ROWS`]): the panel's overflow
/// window is tail-anchored (it pins `esc close`, so the HEAD clips), and the
/// trail caps at 128 lines on a chatty session. Appending every line would
/// therefore push the cache hit rate and the resource line — the two things
/// `/status` exists for — off the top of the card. Newest runs survive and the
/// drop is counted out loud, the same bounded-display discipline the footer
/// uses.
#[must_use]
pub fn hook_status_section(trail: &[String]) -> String {
    if trail.is_empty() {
        return "\nhooks: none ran this session\n".to_owned();
    }
    let shown = trail.len().min(HOOK_PANEL_ROWS);
    let hidden = trail.len() - shown;
    let mut out = if hidden > 0 {
        format!("\nhooks: {shown} most recent ({hidden} older not shown)")
    } else {
        format!("\nhooks: {shown} most recent")
    };
    for line in &trail[hidden..] {
        out.push_str("\n  ");
        out.push_str(line);
    }
    out.push('\n');
    out
}

/// How many hook-execution rows the `/status` panel shows. The trail retains
/// 128; the panel is a glance surface, and each row it adds shrinks the
/// overflow headroom for the cache and resource sections above it.
pub const HOOK_PANEL_ROWS: usize = 5;

/// How many skill rows the `/status` panel shows per side (activated /
/// available). The same budget reasoning as [`HOOK_PANEL_ROWS`]: the panel's
/// overflow window clips the HEAD, so an unbounded list would push the cache
/// section off the card.
pub const SKILL_PANEL_ROWS: usize = 6;

/// The `/status` panel's skill section (contract 234).
///
/// Activation is observation-only — nothing is gated on it — but the operator
/// still needs to answer "which skills is this session running under". Both
/// sides are shown: `activated` alone would make an empty list read as "this
/// session has no skills", when it usually means "none has been read yet".
#[must_use]
pub fn skill_status_section(summary: &shadow_core::toolkit::SkillActivationSummary) -> String {
    if summary.available.is_empty() && summary.activated.is_empty() {
        return "\nskills: none discovered\n".to_owned();
    }
    let mut out = format!(
        "\nskills: {} active · {} available",
        summary.activated.len(),
        summary.available.len()
    );
    if summary.activated.is_empty() {
        // Say it explicitly: an empty active list next to a populated
        // available list is the normal steady state, not a broken panel.
        out.push_str("\n  (none activated yet — read a SKILL.md or use its /command)");
    }
    let shown = summary.activated.len().min(SKILL_PANEL_ROWS);
    for name in &summary.activated[..shown] {
        out.push_str("\n  * ");
        out.push_str(name);
    }
    if summary.activated.len() > shown {
        let overflow = summary.activated.len() - shown;
        let line = format!("\n  … {overflow} more active");
        out.push_str(&line);
    }
    out.push('\n');
    out
}

#[must_use]
pub fn resource_status_section(stats: &shadow_tui::render::UiStats) -> String {
    let (Some(rss), Some(cpu)) = (stats.rss_bytes, stats.cpu_milli_pct) else {
        return "\nresources: sampler starting…\n".to_owned();
    };
    format!(
        "\nresources: rss {:.0}M · cpu {:.1}%\n",
        rss as f64 / 1_048_576.0,
        f64::from(cpu) / 1_000.0,
    )
}

/// `shadow stats`: renders resource summaries from the project's metrics logs.
#[must_use]
pub fn stats_cmd(last: Option<usize>, session: Option<&str>, dir: Option<&Path>) -> ExitCode {
    let home = read_root(dir);
    crate::out(format!("root: {}", home.display()));
    crate::out(render_stats(&home, last, session));
    ExitCode::SUCCESS
}

/// The pure render face (tests drive it against a fixture home).
#[must_use]
pub fn render_stats(home: &std::path::Path, last: Option<usize>, session: Option<&str>) -> String {
    let metrics_dir = home.join("metrics");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&metrics_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension().is_some_and(|ext| ext == "jsonl")
                        && session.is_none_or(|want| {
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .is_some_and(|name| name == format!("{want}.jsonl"))
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    // Newest first by modification time.
    files.sort_by_key(|path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });
    files.reverse();
    files.truncate(last.unwrap_or(5));

    let incidents = list_incidents(home);
    let mut out = String::new();
    if files.is_empty() {
        // Name the directory this face actually read: the old text pointed at
        // the retired user-level `~/.shadow/diagnostics/metrics/` and the
        // retired `[diagnostics] enabled` key, sending the operator hunting
        // for a path and a table that no longer exist.
        let _ = writeln!(
            out,
            "shadow stats: no metrics yet — metrics land in {} while a session runs \
             ([debug] enabled with level silent or higher, or --debug).",
            metrics_dir.display()
        );
    }
    for path in &files {
        out.push_str(&summarize_file(path));
    }
    let _ = writeln!(
        out,
        "incidents: {} ({})",
        incidents.len(),
        home.join("incidents").display()
    );
    for (name, _modified) in incidents.iter().take(3) {
        let _ = writeln!(out, "  latest: {name}");
    }
    out
}

/// Lists incident bundle directory names, newest first.
fn list_incidents(home: &std::path::Path) -> Vec<(String, std::time::SystemTime)> {
    let mut bundles: Vec<(String, std::time::SystemTime)> =
        std::fs::read_dir(home.join("incidents"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .map(|entry| {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let modified = entry
                            .metadata()
                            .and_then(|meta| meta.modified())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        (name, modified)
                    })
                    .collect()
            })
            .unwrap_or_default();
    bundles.sort_by_key(|bundle| std::cmp::Reverse(bundle.1));
    bundles
}

/// The one-file summary block for `shadow stats`.
fn summarize_file(path: &std::path::Path) -> String {
    let Ok(body) = std::fs::read_to_string(path) else {
        return format!("{}: unreadable\n", path.display());
    };
    let mut lines = body.lines();
    let header = lines
        .next()
        .and_then(|line| serde_json::from_str::<MetricsLogHeader>(line).ok());
    let records: Vec<MetricsSampleRecord> = lines
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let name = header.as_ref().map_or_else(
        || {
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("?")
                .to_owned()
        },
        |header| {
            header.session_id.clone().map_or_else(
                || format!("pid {}", header.pid),
                |session| format!("{session} (pid {})", header.pid),
            )
        },
    );
    if records.is_empty() {
        return format!("== {name}: header only\n");
    }
    let count = records.len();
    let rss_max = records.iter().map(|r| r.rss_bytes).max().unwrap_or(0);
    let rss_avg =
        records.iter().map(|r| r.rss_bytes).sum::<u64>() / u64::try_from(count).unwrap_or(1);
    let cpu_max = records.iter().map(|r| r.cpu_milli_pct).max().unwrap_or(0);
    let cpu_avg = records
        .iter()
        .map(|record| u64::from(record.cpu_milli_pct))
        .sum::<u64>()
        / u64::try_from(count).unwrap_or(1);
    let lag_max = records
        .iter()
        .filter_map(|r| r.loop_lag_ms)
        .max()
        .unwrap_or(0);
    let mut hottest = String::from("-");
    let mut hottest_cpu = 0;
    for record in &records {
        for thread in &record.hot_threads {
            if thread.cpu_milli_pct > hottest_cpu {
                hottest_cpu = thread.cpu_milli_pct;
                hottest.clone_from(&thread.name);
            }
        }
    }
    let span = records
        .first()
        .zip(records.last())
        .map_or(0, |(first, last)| (last.ts - first.ts).num_seconds());
    format!(
        "== {name}: {count} samples over {span}s | rss avg {:.0}MiB max {:.0}MiB | cpu avg {:.1}% max {:.1}% | lag max {lag_max}ms | hottest thread {hottest} ({:.1}%)\n",
        rss_avg as f64 / 1_048_576.0,
        rss_max as f64 / 1_048_576.0,
        cpu_avg as f64 / 1_000.0,
        cpu_max as f64 / 1_000.0,
        hottest_cpu as f64 / 1_000.0,
    )
}

/// The `shadow doctor` diagnostics section lines (incidents + metrics home).
#[must_use]
pub fn doctor_diagnostics_lines(dir: Option<&Path>) -> Vec<String> {
    let root = read_root(dir);
    let incidents = list_incidents(&root);
    let mut lines = vec![format!(
        "debug: root: {} · incidents: {} ({})",
        root.display(),
        incidents.len(),
        root.join("incidents").display()
    )];
    for (name, _modified) in incidents.iter().take(3) {
        lines.push(format!("  {name}"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_home(tag: &str) -> PathBuf {
        let home =
            std::env::temp_dir().join(format!("shadow-cli-diag-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("metrics")).expect("metrics dir");
        std::fs::create_dir_all(home.join("incidents")).expect("incidents dir");
        home
    }

    fn write_metrics(home: &std::path::Path, session: &str) {
        let header = MetricsLogHeader::new(
            Some(session.to_owned()),
            4242,
            chrono::Utc::now(),
            "0.1.0".to_owned(),
            "linux-x86_64".to_owned(),
        );
        let mut body = serde_json::to_string(&header).expect("header");
        body.push('\n');
        for index in 0..4 {
            let record = MetricsSampleRecord {
                ts: chrono::DateTime::from_timestamp(1_700_000_000 + index, 0).expect("ts"),
                rss_bytes: 40_000_000 + index as u64 * 1_000_000,
                vms_bytes: 100_000_000,
                cpu_milli_pct: 2_000 * (index as u32 + 1),
                threads: 8,
                fds: Some(40),
                loop_lag_ms: Some(3),
                hot_threads: vec![shadow_protocol::metrics_log::HotThreadSample {
                    name: "tokio-runtime-worker".to_owned(),
                    tid: Some(99),
                    cpu_milli_pct: 1_800,
                }],
                thread_roles: None,
                memory: None,
                watcher: None,
            };
            body.push_str(&serde_json::to_string(&record).expect("record"));
            body.push('\n');
        }
        std::fs::write(home.join("metrics").join(format!("{session}.jsonl")), body)
            .expect("writes fixture");
    }

    #[test]
    fn test_render_stats_summary() {
        let home = fixture_home("summary");
        write_metrics(&home, "s-1");
        std::fs::create_dir_all(
            home.join("incidents")
                .join("20261021T000000-spin_suspected-1"),
        )
        .expect("seed incident");
        let text = render_stats(&home, None, None);
        assert!(text.contains("s-1 (pid 4242)"), "{text}");
        assert!(text.contains("4 samples"), "{text}");
        assert!(
            text.contains("hottest thread tokio-runtime-worker"),
            "{text}"
        );
        assert!(text.contains("incidents: 1"), "{text}");
        assert!(text.contains("spin_suspected"), "{text}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_render_stats_empty_state() {
        let home = fixture_home("empty");
        let text = render_stats(&home, None, None);
        assert!(text.contains("no metrics yet"), "{text}");
        assert!(text.contains("incidents: 0"), "{text}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A `DiagInputs` with no config behind it (tests that only exercise the
    /// pure derivation: sink caching, the machinery gate, notice flushing).
    fn bare_inputs(level: DebugLevel, enabled: bool, root_writable: bool) -> DiagInputs {
        let settings = DebugSettings {
            level,
            enabled,
            ..DebugSettings::default()
        };
        let path =
            std::env::temp_dir().join(format!("shadow-cli-diag-bare-{}", std::process::id()));
        DiagInputs {
            settings,
            root: if root_writable {
                shadow_debug::DebugRoot::writable_at(path)
            } else {
                shadow_debug::DebugRoot::disabled_at(path, "not writable")
            },
            project_root: std::env::temp_dir(),
            snapshot: None,
            notices: Vec::new(),
            broadcast: OnceLock::new(),
            sink: OnceLock::new(),
        }
    }

    #[test]
    fn test_sink_is_built_once_per_process() {
        // The defect this pins: `sink()` built a fresh FileSink on every call
        // (its own descriptor, its own 8 MiB rotation state), and `run` called
        // it four times for one session — so one handle's rotation moved the
        // inode out from under the others.
        let dir = fixture_home("one-sink");
        let mut inputs = bare_inputs(DebugLevel::Trace, true, true);
        inputs.root = shadow_debug::DebugRoot::writable_at(dir.clone());
        let first = inputs.sink(false);
        let second = inputs.sink(false);
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "the session has exactly one armed sink"
        );
        // A silent session still needs no sink at all.
        let silent = bare_inputs(DebugLevel::Silent, true, true);
        assert!(!silent.sink(false).is_armed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_level_off_disables_the_machinery() {
        // The vocabulary's own words for `off` are "no sink, no files, no
        // panels": the sampler must not write metrics or incident bundles, so
        // the machinery gate is `enabled AND level != off`.
        assert!(!bare_inputs(DebugLevel::Off, true, true).machinery_enabled(false));
        assert!(bare_inputs(DebugLevel::Silent, true, true).machinery_enabled(false));
        assert!(!bare_inputs(DebugLevel::Silent, false, true).machinery_enabled(false));
        // `--debug` raises `off` to `trace`, which re-arms the machinery.
        assert!(bare_inputs(DebugLevel::Off, true, true).machinery_enabled(true));
    }

    #[test]
    fn test_notices_are_deferred_until_a_subscriber_exists() {
        // resolve() has no subscriber yet at every entry point, so a
        // tracing::warn! there was dropped and the once-per-process degrade
        // flag was spent. The notices are captured instead and flushed after
        // init_tracing; the flush returns them so a headless face can put them
        // on stderr too.
        let mut inputs = bare_inputs(DebugLevel::Silent, true, false);
        inputs.notices = vec![
            "[diagnostics] is deprecated and was migrated to [debug]".to_owned(),
            "debug: /ro/.shadow/debug is not writable".to_owned(),
        ];
        let flushed = inputs.flush_notices();
        assert_eq!(flushed.len(), 2, "{flushed:?}");
        assert!(flushed[1].contains("not writable"), "{flushed:?}");
    }

    #[test]
    fn test_tracing_never_targets_the_terminal() {
        // The retired `log_to_stderr` / `SHADOW_LOG` faces used to add a
        // stderr layer; the TUI owns the terminal, and a log line would tear
        // the frame. The property is structural (there is no stderr writer in
        // the subscriber at all), so it is pinned by scanning the production
        // body — a runtime assertion cannot observe "no layer was added"
        // without capturing the terminal.
        let source = include_str!("diag.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or(source);
        for forbidden in [
            concat!("std::io::", "stderr"),
            concat!("std::env::var(\"SHADOW_", "LOG\")"),
            concat!("stderr_", "layer"),
        ] {
            assert!(
                !production.contains(forbidden),
                "the tracing subscriber must not write the terminal or honour a retired env override: {forbidden}"
            );
        }
        assert!(
            production.contains("with_writer(writer)"),
            "the only writer is the rolled file's non-blocking appender"
        );
    }

    #[test]
    fn test_tracing_level_follows_the_single_vocabulary() {
        // One four-value vocabulary drives both faces: `silent` keeps the log
        // ring at `warn` (incident bundles still need it) while emitting no
        // debug rows; there is no separate log_level key anymore.
        assert_eq!(tracing_level(DebugLevel::Off), "off");
        assert_eq!(tracing_level(DebugLevel::Silent), "warn");
        assert_eq!(tracing_level(DebugLevel::Trace), "debug");
        assert_eq!(tracing_level(DebugLevel::Verbose), "trace");
    }

    #[test]
    fn test_profiling_feature_default_off() {
        // The default build must not link pprof: the feature is off and the
        // capture face compiles to the no-op twin.
        let manifest = include_str!("../Cargo.toml");
        assert!(manifest.contains("default = []"), "no default features");
        assert!(
            manifest.contains("pprof = { version = \"0.15\", optional = true"),
            "pprof is optional"
        );
    }

    #[test]
    fn test_hook_status_section_reports_the_trail() {
        // C3: the panel section is the ONLY face that shows a SUCCESSFUL
        // hook's duration and exit code — the persisted event vocabulary
        // carries failures only. Both states matter: an empty trail must say
        // so explicitly (an empty section would read as a rendering bug), and
        // a populated one must carry every line verbatim.
        assert!(
            super::hook_status_section(&[]).contains("none ran this session"),
            "an empty trail is named, not rendered as blank"
        );
        let trail = vec![
            "pre_tool_use · command · exit 0 12ms".to_owned(),
            "stop · command · exit 0 3ms".to_owned(),
        ];
        let text = super::hook_status_section(&trail);
        assert!(
            text.contains("2 most recent"),
            "the section counts the runs: {text}"
        );
        for line in &trail {
            assert!(
                text.contains(line.as_str()),
                "each rendered line rides the panel verbatim: {text}"
            );
        }
    }

    #[test]
    fn test_skill_status_section_shows_active_and_available() {
        // The operator asked for the active-skill face: before this, the
        // activation record was write-only in production (its reader was
        // gated behind `#[cfg(test)]`), so "which skills is this session
        // running under" had no answer on any surface.
        use shadow_core::toolkit::SkillActivationSummary;
        // No skills face at all (headless embedder, subagent child).
        assert!(
            super::skill_status_section(&SkillActivationSummary::default())
                .contains("none discovered"),
            "a context without a skills face says so"
        );
        // Discovered but nothing read yet: the steady state. Saying "0
        // active" alone would read as a broken panel.
        let idle = SkillActivationSummary {
            activated: Vec::new(),
            available: vec!["code-review".to_owned()],
        };
        let text = super::skill_status_section(&idle);
        assert!(text.contains("0 active"), "the count is stated: {text}");
        assert!(
            text.contains("1 available"),
            "the other side counts too: {text}"
        );
        assert!(
            text.contains("none activated yet"),
            "an empty active list is explained, not left blank: {text}"
        );
        // Activated skills are named.
        let busy = SkillActivationSummary {
            activated: vec!["planning".to_owned(), "code-review".to_owned()],
            available: vec!["skill-creator".to_owned()],
        };
        let text = super::skill_status_section(&busy);
        assert!(text.contains("2 active"), "{text}");
        assert!(
            text.contains("* planning"),
            "each active skill is named: {text}"
        );
        assert!(text.contains("* code-review"), "{text}");
    }

    #[test]
    fn test_skill_status_section_is_bounded() {
        // Same budget rule as the hook section: the panel's overflow window
        // clips the HEAD, so an unbounded skill list would push the cache
        // rows off the card.
        use shadow_core::toolkit::SkillActivationSummary;
        let summary = SkillActivationSummary {
            activated: (0..20).map(|i| format!("skill-{i}")).collect(),
            available: Vec::new(),
        };
        let text = super::skill_status_section(&summary);
        assert_eq!(
            text.lines().filter(|line| line.starts_with("  * ")).count(),
            super::SKILL_PANEL_ROWS,
            "exactly the panel budget of named rows: {text}"
        );
        assert!(
            text.contains("more active"),
            "the overflow is counted: {text}"
        );
    }

    #[test]
    fn test_hook_status_section_bounds_the_panel_so_cache_stays_visible() {
        // C3: the panel's overflow window is TAIL-anchored (it pins the
        // `esc close` hint, so the HEAD clips), and a chatty session's trail
        // runs to 128 lines. An unbounded hook section pushed the cache hit
        // rate and the resource line off the card entirely — MEASURED on a
        // 80x24 frame before this bound existed: only repeated hook rows and
        // the close hint survived. Newest runs must win, and the drop must be
        // counted.
        let trail: Vec<String> = (0..20)
            .map(|i| format!("post_tool_use · command · exit 0 {}ms", i + 1))
            .collect();
        let text = super::hook_status_section(&trail);
        assert!(
            text.contains(&format!("{} most recent", super::HOOK_PANEL_ROWS)),
            "the section caps at the panel budget: {text}"
        );
        assert!(
            text.contains("older not shown"),
            "the omitted tail is counted, not silent: {text}"
        );
        assert!(
            text.contains("20ms"),
            "the NEWEST run survives the window: {text}"
        );
        assert!(
            !text.contains(" 1ms"),
            "the oldest run is the one dropped: {text}"
        );
        assert_eq!(
            text.lines().filter(|line| line.starts_with("  ")).count(),
            super::HOOK_PANEL_ROWS,
            "the section occupies exactly its budget of rows"
        );
    }
}
