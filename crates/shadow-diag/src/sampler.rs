//! The resource sampler: a platform-layered backend (Linux reads `/proc` in
//! full, macOS / Windows a minimal process-level face), the delta math
//! turning cumulative counters into per-interval readings, and the tokio
//! task driving the cadence, the loop-lag probe and the detector.

use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use shadow_protocol::metrics_log::{
    HotThreadSample, MemoryBreakdown, MetricsSampleRecord, ThreadRoles, WatcherQueueSample,
};

use crate::{AlertRecord, Shared, detect::Detector, fire_alert, heartbeat_value};

/// One raw read of cumulative process counters. Every field is optional:
/// platform backends fill what they cheaply can and the record face degrades
/// to `None` / omission.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawSample {
    /// Resident set size in bytes.
    pub rss_bytes: Option<u64>,
    /// Virtual memory size in bytes.
    pub vms_bytes: Option<u64>,
    /// Cumulative CPU (user + system) in nanoseconds.
    pub cpu_time_ns: Option<u128>,
    /// Live thread count.
    pub threads: Option<u32>,
    /// Open file descriptor count.
    pub fds: Option<u32>,
    /// Per-thread cumulative CPU reads (Linux only).
    pub per_thread: Option<Vec<RawThread>>,
    /// The memory split (`VmData`/`VmStk`/`VmExe`), when the platform
    /// backend reads it in the same pass.
    pub memory: Option<MemoryBreakdown>,
}

/// One thread's cumulative CPU read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawThread {
    /// Kernel thread id.
    pub tid: u64,
    /// The thread name (`comm` on Linux).
    pub name: String,
    /// Cumulative CPU (user + system) in nanoseconds.
    pub cpu_time_ns: u128,
}

/// The sampler: owns the previous raw read so each sample computes deltas.
/// Construct once per process; [`Sampler::sample_once`] drives it.
#[derive(Debug, Default)]
pub struct Sampler {
    previous: Option<(RawSample, Instant)>,
}

impl Sampler {
    /// Creates a sampler with no baseline yet (the first sample reports zero
    /// CPU — a delta needs two reads).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads and computes one sample. `loop_lag_ms` carries the task's own
    /// wake-lag probe read.
    pub fn sample_once(&mut self, loop_lag_ms: Option<u64>) -> MetricsSampleRecord {
        let now = Instant::now();
        let raw = read_raw();
        self.compute(raw, now, loop_lag_ms)
    }

    /// The delta math, separated from the IO so tests feed synthetic reads.
    fn compute(
        &mut self,
        raw: RawSample,
        now: Instant,
        loop_lag_ms: Option<u64>,
    ) -> MetricsSampleRecord {
        let (cpu_milli_pct, hot_threads) = match self.previous.take() {
            Some((previous, at)) => {
                let wall_ns = now.saturating_duration_since(at).as_nanos();
                (
                    cpu_milli_pct(previous.cpu_time_ns, raw.cpu_time_ns, wall_ns),
                    hot_threads(&previous, &raw, wall_ns),
                )
            }
            None => (0, Vec::new()),
        };
        let thread_roles = self.previous.as_ref().and_then(|(previous, at)| {
            let wall_ns = now.saturating_duration_since(*at).as_nanos();
            thread_roles(previous, &raw, wall_ns)
        });
        let record = MetricsSampleRecord {
            ts: Utc::now(),
            rss_bytes: raw.rss_bytes.unwrap_or(0),
            vms_bytes: raw.vms_bytes.unwrap_or(0),
            cpu_milli_pct,
            threads: raw.threads.unwrap_or(0),
            fds: raw.fds,
            loop_lag_ms,
            hot_threads,
            thread_roles,
            memory: raw.memory,
            watcher: watcher_snapshot(),
        };
        self.previous = Some((raw, now));
        record
    }
}

/// The per-role CPU split over one interval.
///
/// Roles are matched on the thread name the harness assigns. The `unnamed`
/// bucket is whatever is left after the known prefixes — and, critically, it
/// is where threads whose `comm` equals the process name land. That bucket is
/// what the 2026-10-23 incident needed and did not have: a helper thread
/// spawned without a name inherits the process `comm`, so it appeared in
/// `hot_threads` as `shadow` and read as the main loop.
fn thread_roles(previous: &RawSample, current: &RawSample, wall_ns: u128) -> Option<ThreadRoles> {
    let before = previous.per_thread.as_ref()?;
    let after = current.per_thread.as_ref()?;
    if wall_ns == 0 {
        return None;
    }
    let mut roles = ThreadRoles::default();
    for thread in after {
        let Some(prior) = before.iter().find(|candidate| candidate.tid == thread.tid) else {
            continue;
        };
        let milli = cpu_milli_pct(Some(prior.cpu_time_ns), Some(thread.cpu_time_ns), wall_ns);
        if milli == 0 {
            continue;
        }
        let bucket = if thread.name.starts_with("tokio-rt") {
            &mut roles.runtime_milli_pct
        } else if thread.name == "shadow-diag" {
            &mut roles.diagnostics_milli_pct
        } else if thread.name.starts_with("shadow-watch") || thread.name.starts_with("notify-rs") {
            &mut roles.watcher_milli_pct
        } else if thread.name == "shadow-runlog" {
            &mut roles.runlog_milli_pct
        } else {
            // The comm-name collision lands here: an unnamed
            // `std::thread::spawn` thread wears the process name, so the
            // `unnamed` bucket is exactly where it must be counted instead of
            // being read as the main loop.
            &mut roles.unnamed_milli_pct
        };
        *bucket = bucket.saturating_add(milli);
    }
    Some(roles)
}

/// The armed watcher's queue counters, when this process carries one.
///
/// `None` (rather than zeros) when no watcher is registered: zeroes would read
/// as "a watcher exists and is idle", which hides the difference between a
/// quiet queue and an absent face.
fn watcher_snapshot() -> Option<WatcherQueueSample> {
    crate::watcher_stats()
}

/// Converts cumulative CPU counter deltas into milli-percent of one core
/// (100_000 = one fully busy core; multi-core bursts exceed it).
#[must_use]
pub fn cpu_milli_pct(previous_ns: Option<u128>, current_ns: Option<u128>, wall_ns: u128) -> u32 {
    let (Some(previous), Some(current)) = (previous_ns, current_ns) else {
        return 0;
    };
    if wall_ns == 0 || current < previous {
        return 0;
    }
    let milli = (current - previous).saturating_mul(100_000) / wall_ns;
    u32::try_from(milli).unwrap_or(u32::MAX)
}

/// The top-3 threads by CPU delta over the interval, hottest first.
#[must_use]
pub fn hot_threads(
    previous: &RawSample,
    current: &RawSample,
    wall_ns: u128,
) -> Vec<HotThreadSample> {
    let (Some(before), Some(after)) = (&previous.per_thread, &current.per_thread) else {
        return Vec::new();
    };
    let mut rows: Vec<HotThreadSample> = after
        .iter()
        .filter_map(|thread| {
            let prior = before
                .iter()
                .find(|candidate| candidate.tid == thread.tid)?;
            let delta = thread.cpu_time_ns.checked_sub(prior.cpu_time_ns)?;
            let cpu_milli_pct =
                cpu_milli_pct(Some(prior.cpu_time_ns), Some(thread.cpu_time_ns), wall_ns);
            (delta > 0).then(|| HotThreadSample {
                name: thread.name.clone(),
                tid: Some(thread.tid),
                cpu_milli_pct,
            })
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.cpu_milli_pct));
    rows.truncate(3);
    rows
}

/// The event-loop wake lag: how late the tick fired versus its expected
/// instant, in milliseconds. An early wake (actual before expected) clamps
/// to zero — lag is never negative.
#[must_use]
pub fn loop_lag_ms(expected: Instant, actual: Instant) -> u64 {
    u64::try_from(actual.saturating_duration_since(expected).as_millis()).unwrap_or(u64::MAX)
}

/// The event-loop lag probe: a tokio task that only ticks its interval and
/// stores the measured wake lag into an atomic. It allocates nothing per
/// tick — the observed runtime carries no sampling work, so the probe reads
/// the runtime's own latency without perturbing it.
pub(crate) fn spawn_lag_probe(
    interval: std::time::Duration,
    lag_ms: Arc<std::sync::atomic::AtomicU64>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            let expected = Instant::now() + interval;
            ticker.tick().await;
            lag_ms.store(
                loop_lag_ms(expected, Instant::now()),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    })
}

/// The sampler thread: a dedicated OS thread (named `shadow-diag`, so the
/// per-thread attribution table names the observer itself) that samples,
/// runs the detector and does every file write. Off the async runtime on
/// purpose: the observer's procfs reads and appends must never compete with
/// the event loop it watches, and one fixed thread keeps its allocations in
/// one allocator heap (a task hopping tokio workers touched a heap per
/// worker — measured +2MB idle RSS). `stop` + unpark ends it promptly.
pub(crate) fn spawn_sampler_thread(
    shared: Arc<Shared>,
    lag_ms: Arc<std::sync::atomic::AtomicU64>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    on_alert: impl Fn(&AlertRecord) + Send + Sync + 'static,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("shadow-diag".to_owned())
        .spawn(move || {
            let interval = shared.config.sample_interval;
            let mut sampler = Sampler::new();
            let mut detector = Detector::new(&shared.config);
            let mut last_heartbeat = heartbeat_value(&shared);
            // The first sample needs a full interval of baseline.
            let _ = sampler.sample_once(None);
            let mut next = Instant::now() + interval;
            loop {
                let now = Instant::now();
                if now < next {
                    std::thread::park_timeout(next - now);
                }
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                if Instant::now() < next {
                    continue;
                }
                next += interval;
                let lag = lag_ms.load(std::sync::atomic::Ordering::Relaxed);
                let sample = sampler.sample_once(Some(lag));
                let heartbeat = heartbeat_value(&shared);
                let heartbeat_delta = heartbeat.saturating_sub(last_heartbeat);
                last_heartbeat = heartbeat;
                let window = {
                    let Ok(mut ring) = shared.ring.lock() else {
                        continue;
                    };
                    ring.push(sample.clone());
                    ring.window(chrono::Duration::seconds(
                        i64::try_from(shared.config.detect_window_secs()).unwrap_or(60),
                    ))
                };
                if let Ok(mut snapshot) = shared.snapshot.write() {
                    *snapshot = Some(sample.clone());
                }
                for alert in detector.evaluate(&window, heartbeat_delta, Utc::now()) {
                    fire_alert(&shared, &alert, &on_alert);
                }
                let alert_active = detector.alert_window_active();
                shared.follow_session();
                if let Ok(mut slot) = shared.metrics.lock()
                    && let Some(writer) = slot.as_mut()
                {
                    writer.maybe_append(&sample, alert_active);
                }
            }
        })
}

// ---------------------------------------------------------------------------
// Platform backends
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod linux {
    use super::{MemoryBreakdown, RawSample, RawThread};

    /// Linux clock ticks per second (`CLK_TCK`): the fixed 100 on every
    /// supported kernel config shadow targets (USER_HZ is not user-visible).
    pub(crate) const CLK_TCK_NS: u128 = 10_000_000;

    /// Reads `/proc/self` into a raw sample. Unreadable sources degrade to
    /// `None` fields; only a fully missing procfs yields the default.
    pub(super) fn read() -> RawSample {
        let mut raw = RawSample::default();
        if let Ok(text) = std::fs::read_to_string("/proc/self/status") {
            let (rss_kb, vms_kb, threads) = parse_status(&text);
            raw.rss_bytes = rss_kb.map(|kb| kb * 1024);
            raw.vms_bytes = vms_kb.map(|kb| kb * 1024);
            raw.threads = threads;
            raw.memory = parse_memory(&text);
        }
        if let Ok(text) = std::fs::read_to_string("/proc/self/stat") {
            let (utime, stime) = parse_stat(&text);
            if let (Some(utime), Some(stime)) = (utime, stime) {
                raw.cpu_time_ns = Some((u128::from(utime) + u128::from(stime)) * CLK_TCK_NS);
            }
        }
        raw.fds = std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|entries| u32::try_from(entries.count()).unwrap_or(u32::MAX));
        raw.per_thread = read_threads();
        raw
    }

    /// Parses `/proc/self/status`: `VmRSS:` / `VmSize:` (both already kB) and
    /// `Threads:`.
    #[must_use]
    pub(crate) fn parse_status(text: &str) -> (Option<u64>, Option<u64>, Option<u32>) {
        let mut rss_kb = None;
        let mut vms_kb = None;
        let mut threads = None;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss_kb = first_number(rest);
            } else if let Some(rest) = line.strip_prefix("VmSize:") {
                vms_kb = first_number(rest);
            } else if let Some(rest) = line.strip_prefix("Threads:") {
                threads = first_number(rest).and_then(|value| u32::try_from(value).ok());
            }
        }
        (rss_kb, vms_kb, threads)
    }

    /// Parses `/proc/self/stat`'s `(utime, stime)`: fields 14/15 after the
    /// parenthesized comm (which may contain spaces — split after the LAST
    /// `)`).
    #[must_use]
    pub(crate) fn parse_stat(text: &str) -> (Option<u64>, Option<u64>) {
        let Some((_, after_comm)) = text.rsplit_once(')') else {
            return (None, None);
        };
        let tokens: Vec<&str> = after_comm.split_whitespace().collect();
        // After `comm` the state is token 0, so utime/stime sit at 11/12
        // (overall fields 14/15 of the proc(5) layout).
        let utime = tokens.get(11).and_then(|token| token.parse().ok());
        let stime = tokens.get(12).and_then(|token| token.parse().ok());
        (utime, stime)
    }

    /// Parses the memory split out of the SAME `/proc/self/status` text
    /// `parse_status` already walked — `VmData` / `VmStk` / `VmExe`, all in kB
    /// and converted here.
    ///
    /// `None` when none of the three is present (an unusual or restricted
    /// procfs): reporting zeros would read as "these segments are empty",
    /// which is a different claim from "this platform does not say".
    #[must_use]
    pub(crate) fn parse_memory(text: &str) -> Option<MemoryBreakdown> {
        let mut data_kb = None;
        let mut stack_kb = None;
        let mut exe_kb = None;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmData:") {
                data_kb = first_number(rest);
            } else if let Some(rest) = line.strip_prefix("VmStk:") {
                stack_kb = first_number(rest);
            } else if let Some(rest) = line.strip_prefix("VmExe:") {
                exe_kb = first_number(rest);
            }
        }
        (data_kb.is_some() || stack_kb.is_some() || exe_kb.is_some()).then(|| MemoryBreakdown {
            data_bytes: data_kb.unwrap_or(0) * 1024,
            stack_bytes: stack_kb.unwrap_or(0) * 1024,
            exe_bytes: exe_kb.unwrap_or(0) * 1024,
        })
    }

    /// Parses the comm name out of a stat line (between the first `(` and
    /// the last `)`).
    #[must_use]
    pub(crate) fn parse_comm(text: &str) -> Option<String> {
        let start = text.find('(')?;
        let end = text.rfind(')')?;
        (end > start).then(|| text[start + 1..end].to_owned())
    }

    /// Reads every thread's cumulative CPU from `/proc/self/task/*`.
    fn read_threads() -> Option<Vec<RawThread>> {
        let entries = std::fs::read_dir("/proc/self/task").ok()?;
        let mut threads = Vec::new();
        for entry in entries.flatten() {
            let Ok(tid) = entry.file_name().to_string_lossy().parse::<u64>() else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let (utime, stime) = parse_stat(&text);
            let (Some(utime), Some(stime)) = (utime, stime) else {
                continue;
            };
            threads.push(RawThread {
                tid,
                name: parse_comm(&text).unwrap_or_else(|| tid.to_string()),
                cpu_time_ns: (u128::from(utime) + u128::from(stime)) * CLK_TCK_NS,
            });
        }
        Some(threads)
    }

    /// The first unsigned integer in a `key: <value> ...` line's value part.
    fn first_number(text: &str) -> Option<u64> {
        text.split_whitespace()
            .find_map(|token| token.parse::<u64>().ok())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::RawSample;

    /// Minimal macOS face: resident size from `proc_pid_rusage`, cumulative
    /// CPU from `getrusage(RUSAGE_SELF)`. The CPU source is deliberate: the
    /// `rusage_info` `ri_user_time` / `ri_system_time` counters are Mach
    /// absolute-time units, which equal nanoseconds only on Intel — on Apple
    /// Silicon (timebase 125/3) reading them as ns under-reports CPU ~41x.
    /// `getrusage` returns plain microsecond `timeval`s on every Mac.
    /// Threads/fds stay `None` (no cheap stable face; documented degrade,
    /// REQ-SHADOW-047-DIAG).
    pub(super) fn read() -> RawSample {
        let mut raw = RawSample::default();
        // SAFETY: proc_pid_rusage writes one rusage_info_v4 (plain old data,
        // no pointers) through its out-pointer. The C signature takes the
        // STRUCT's address typed `rusage_info_t *` (libc binds it as
        // `*mut *mut c_void`), so the struct address is cast directly — never
        // the address of a local pointer variable, which the kernel would
        // overwrite with the whole struct. getpid targets this process.
        let resident = unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let code = libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                std::ptr::from_mut(&mut info).cast::<libc::rusage_info_t>(),
            );
            (code == 0).then_some(info.ri_resident_size)
        };
        raw.rss_bytes = resident;
        // SAFETY: getrusage fills a caller-owned `rusage` (plain old data);
        // RUSAGE_SELF targets the calling process.
        let usage = unsafe {
            let mut usage: libc::rusage = std::mem::zeroed();
            (libc::getrusage(libc::RUSAGE_SELF, std::ptr::from_mut(&mut usage)) == 0)
                .then_some(usage)
        };
        if let Some(usage) = usage {
            raw.cpu_time_ns = Some(timeval_ns(usage.ru_utime) + timeval_ns(usage.ru_stime));
        }
        raw
    }

    /// A non-negative `timeval` as nanoseconds (negative fields clamp to 0).
    fn timeval_ns(value: libc::timeval) -> u128 {
        let secs = u128::try_from(value.tv_sec).unwrap_or(0);
        let micros = u128::try_from(value.tv_usec).unwrap_or(0);
        secs * 1_000_000_000 + micros * 1_000
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::RawSample;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    /// Minimal Windows face via psapi + kernel32 times: working set as RSS
    /// and cumulative CPU. Threads/fds stay `None` (documented degrade).
    pub(super) fn read() -> RawSample {
        let mut raw = RawSample::default();
        // SAFETY: GetCurrentProcess returns a pseudo-handle that never needs
        // closing; the counters/times structs are caller-owned POD buffers.
        unsafe {
            let process = GetCurrentProcess();
            let size =
                u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>()).unwrap_or(u32::MAX);
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            counters.cb = size;
            if GetProcessMemoryInfo(process, std::ptr::from_mut(&mut counters), size) != 0 {
                raw.rss_bytes = Some(counters.WorkingSetSize as u64);
                raw.vms_bytes = Some(counters.PagefileUsage as u64);
            }
            let mut creation = std::mem::zeroed();
            let mut exit = std::mem::zeroed();
            let mut kernel = std::mem::zeroed();
            let mut user = std::mem::zeroed();
            if GetProcessTimes(
                process,
                std::ptr::from_mut(&mut creation),
                std::ptr::from_mut(&mut exit),
                std::ptr::from_mut(&mut kernel),
                std::ptr::from_mut(&mut user),
            ) != 0
            {
                let kernel_ns = filetime_ns(kernel);
                let user_ns = filetime_ns(user);
                raw.cpu_time_ns = Some(kernel_ns + user_ns);
            }
        }
        raw
    }

    /// A FILETIME is 100-ns ticks since 1601; only deltas are used.
    fn filetime_ns(time: windows_sys::Win32::Foundation::FILETIME) -> u128 {
        let ticks = (u128::from(time.dwHighDateTime) << 32) | u128::from(time.dwLowDateTime);
        ticks * 100
    }
}

/// Reads the current process's raw counters through the platform backend.
#[must_use]
pub fn read_raw() -> RawSample {
    #[cfg(target_os = "linux")]
    {
        linux::read()
    }
    #[cfg(target_os = "macos")]
    {
        macos::read()
    }
    #[cfg(all(
        not(target_os = "linux"),
        not(target_os = "macos"),
        not(target_os = "windows")
    ))]
    {
        RawSample::default()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const STATUS_FIXTURE: &str = "Name:\tshadow\n\
        Umask:\t0022\n\
        State:\tS (sleeping)\n\
        VmPeak:\t  120000 kB\n\
        VmSize:\t  100000 kB\n\
        VmRSS:\t   48000 kB\n\
        Threads:\t12\n\
        SigQ:\t0/128000\n";

    const STAT_FIXTURE: &str = "1234 (shadow worker) S 1000 2000 3000 0 -1 4194304 500 0 2 0 140 60 0 0 20 0 12 0 900 104857600 4800 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 1 0 0 0 0 0";

    #[cfg(target_os = "linux")]
    #[test]
    fn test_proc_status_parse_fixture() {
        let (rss_kb, vms_kb, threads) = linux::parse_status(STATUS_FIXTURE);
        assert_eq!(rss_kb, Some(48_000));
        assert_eq!(vms_kb, Some(100_000));
        assert_eq!(threads, Some(12));
        let (rss_kb, vms_kb, threads) = linux::parse_status("garbage without keys");
        assert_eq!((rss_kb, vms_kb, threads), (None, None, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_proc_memory_breakdown_parse() {
        // VmData / VmStk / VmExe are read from the SAME status text; the split
        // is what distinguishes an allocator-held heap from a thread leak from
        // a flat text segment after a burst.
        let fixture = "VmPeak:\t  120000 kB\n\
            VmSize:\t  100000 kB\n\
            VmRSS:\t   48000 kB\n\
            VmData:\t   30000 kB\n\
            VmStk:\t    132 kB\n\
            VmExe:\t    400 kB\n";
        let memory = linux::parse_memory(fixture).expect("the split parses");
        assert_eq!(memory.data_bytes, 30_000 * 1024);
        assert_eq!(memory.stack_bytes, 132 * 1024);
        assert_eq!(memory.exe_bytes, 400 * 1024);
        // A status text without the three keys yields None, never zeros.
        assert!(
            linux::parse_memory("VmRSS:\t 1 kB\n").is_none(),
            "absent keys are unknown, not empty"
        );
    }

    #[test]
    fn test_thread_roles_separate_the_unnamed_bucket() {
        // The comm-name collision: three threads share the process name, and
        // the roles split must put them in `unnamed` while the named harness
        // threads land in their own buckets. Without this the 2026-10-23
        // incident read a helper as the main loop.
        let before = RawSample {
            per_thread: Some(vec![
                RawThread {
                    tid: 1,
                    name: "shadow".to_owned(),
                    cpu_time_ns: 0,
                },
                RawThread {
                    tid: 2,
                    name: "tokio-rt-worker".to_owned(),
                    cpu_time_ns: 0,
                },
                RawThread {
                    tid: 3,
                    name: "shadow-watch".to_owned(),
                    cpu_time_ns: 0,
                },
                RawThread {
                    tid: 4,
                    name: "shadow-diag".to_owned(),
                    cpu_time_ns: 0,
                },
                RawThread {
                    tid: 5,
                    name: "shadow-runlog".to_owned(),
                    cpu_time_ns: 0,
                },
            ]),
            ..RawSample::default()
        };
        let after = RawSample {
            per_thread: Some(vec![
                RawThread {
                    tid: 1,
                    name: "shadow".to_owned(),
                    cpu_time_ns: 900_000_000,
                },
                RawThread {
                    tid: 2,
                    name: "tokio-rt-worker".to_owned(),
                    cpu_time_ns: 100_000_000,
                },
                RawThread {
                    tid: 3,
                    name: "shadow-watch".to_owned(),
                    cpu_time_ns: 200_000_000,
                },
                RawThread {
                    tid: 4,
                    name: "shadow-diag".to_owned(),
                    cpu_time_ns: 10_000_000,
                },
                RawThread {
                    tid: 5,
                    name: "shadow-runlog".to_owned(),
                    cpu_time_ns: 20_000_000,
                },
            ]),
            ..RawSample::default()
        };
        let roles = thread_roles(&before, &after, 1_000_000_000).expect("roles computed");
        assert_eq!(roles.unnamed_milli_pct, 90_000, "the process-named thread");
        assert_eq!(roles.runtime_milli_pct, 10_000);
        assert_eq!(roles.watcher_milli_pct, 20_000);
        assert_eq!(roles.diagnostics_milli_pct, 1_000);
        assert_eq!(roles.runlog_milli_pct, 2_000);
    }

    #[test]
    fn test_hot_threads_carry_tid_identity() {
        // `name` is not an identity (two threads can share a comm); `tid` is.
        let before = RawSample {
            per_thread: Some(vec![
                RawThread {
                    tid: 11,
                    name: "shadow".to_owned(),
                    cpu_time_ns: 0,
                },
                RawThread {
                    tid: 12,
                    name: "shadow".to_owned(),
                    cpu_time_ns: 0,
                },
            ]),
            ..RawSample::default()
        };
        let after = RawSample {
            per_thread: Some(vec![
                RawThread {
                    tid: 11,
                    name: "shadow".to_owned(),
                    cpu_time_ns: 500_000_000,
                },
                RawThread {
                    tid: 12,
                    name: "shadow".to_owned(),
                    cpu_time_ns: 300_000_000,
                },
            ]),
            ..RawSample::default()
        };
        let hot = hot_threads(&before, &after, 1_000_000_000);
        assert_eq!(hot.len(), 2, "both same-named threads are reported");
        assert_eq!(hot[0].tid, Some(11));
        assert_eq!(hot[1].tid, Some(12));
        assert_eq!(
            hot[0].name, hot[1].name,
            "the names collide by construction"
        );
    }

    #[test]
    fn test_loop_lag_probe_math() {
        let expected = Instant::now();
        assert_eq!(loop_lag_ms(expected, expected), 0, "on-time wake");
        assert_eq!(
            loop_lag_ms(expected, expected + Duration::from_millis(750)),
            750,
            "late wake measured in ms"
        );
        assert_eq!(
            loop_lag_ms(expected + Duration::from_millis(40), expected),
            0,
            "an early wake clamps to zero, never negative"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_proc_stat_parse_fixture() {
        // utime=140 stime=60 at fields 14/15, threads=12 at field 20 — and a
        // comm WITH A SPACE stays parsed (the last-`)` split is the trick).
        let (utime, stime) = linux::parse_stat(STAT_FIXTURE);
        assert_eq!((utime, stime), (Some(140), Some(60)));
        assert_eq!(
            linux::parse_comm(STAT_FIXTURE).as_deref(),
            Some("shadow worker")
        );
        assert_eq!(linux::parse_stat("no parens at all"), (None, None));
        assert_eq!(linux::parse_comm("no parens at all"), None);
    }

    #[test]
    fn test_per_thread_cpu_attribution() {
        let previous = RawSample {
            per_thread: Some(vec![
                RawThread {
                    tid: 1,
                    name: "main".to_owned(),
                    cpu_time_ns: 100_000_000,
                },
                RawThread {
                    tid: 2,
                    name: "tokio-runtime-worker".to_owned(),
                    cpu_time_ns: 50_000_000,
                },
            ]),
            ..RawSample::default()
        };
        let current = RawSample {
            per_thread: Some(vec![
                RawThread {
                    tid: 1,
                    name: "main".to_owned(),
                    cpu_time_ns: 110_000_000,
                },
                RawThread {
                    tid: 2,
                    name: "tokio-runtime-worker".to_owned(),
                    cpu_time_ns: 950_000_000,
                },
            ]),
            ..RawSample::default()
        };
        let hot = hot_threads(&previous, &current, 1_000_000_000);
        assert_eq!(hot.len(), 2);
        assert_eq!(hot[0].name, "tokio-runtime-worker");
        assert_eq!(hot[0].cpu_milli_pct, 90_000, "90% of one core");
        assert_eq!(hot[1].cpu_milli_pct, 1_000);

        // No per-thread face (non-Linux degrade): the attribution is empty,
        // not an error.
        let bare = RawSample::default();
        assert!(hot_threads(&bare, &bare, 1_000_000_000).is_empty());
    }

    #[test]
    fn test_cpu_milli_pct_math() {
        // One core fully busy over the interval = 100_000 milli-percent.
        assert_eq!(
            cpu_milli_pct(Some(0), Some(500_000_000), 1_000_000_000),
            50_000
        );
        assert_eq!(
            cpu_milli_pct(Some(0), Some(1_000_000_000), 1_000_000_000),
            100_000
        );
        assert_eq!(cpu_milli_pct(None, Some(1), 1_000), 0, "missing counter");
        assert_eq!(cpu_milli_pct(Some(5), Some(5), 0), 0, "zero wall");
        assert_eq!(cpu_milli_pct(Some(9), Some(4), 1_000), 0, "counter rewind");
    }

    #[test]
    fn test_sampler_partial_fields_degrade() {
        // A backend that only knows RSS (the non-Linux minimal face shape):
        // the record still produces, with absent fields at None/zero.
        let mut sampler = Sampler::new();
        let raw = RawSample {
            rss_bytes: Some(42 * 1024 * 1024),
            ..RawSample::default()
        };
        let record = sampler.compute(raw, Instant::now(), None);
        assert_eq!(record.rss_bytes, 42 * 1024 * 1024);
        assert_eq!(record.cpu_milli_pct, 0, "no baseline yet");
        assert_eq!(record.threads, 0, "unknown face reads as 0");
        assert_eq!(record.fds, None);
        assert!(record.hot_threads.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_sampler_snapshot_populated_linux() {
        let mut sampler = Sampler::new();
        let record = sampler.sample_once(None);
        assert!(record.rss_bytes > 0, "a live process always has RSS");
        assert!(record.threads >= 1);
        assert!(record.vms_bytes >= record.rss_bytes);
        assert!(record.fds.is_some_and(|fds| fds >= 3));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_sampler_self_cost_below_budget() {
        // 1000 full reads (each: status + stat + fd walk + task walk) must
        // stay far inside the cadence budget — at 1s cadence the sampler's
        // own CPU share must be negligible against the 4% single-core line.
        let start = Instant::now();
        for _ in 0..1000 {
            let raw = read_raw();
            std::hint::black_box(raw);
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "1000 reads took {elapsed:?} (budget 2ms/read)"
        );
    }
}
