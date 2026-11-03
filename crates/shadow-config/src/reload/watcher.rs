//! Debounced file watcher over the `notify` crate (contract 019).
//!
//! Watches a directory tree and coalesces raw filesystem events into a single
//! change per file per quiet window, so a burst of editor writes is reported
//! once instead of many times.
//!
//! # Why the watch set is narrow (2026-10-23)
//!
//! This watcher used to recurse over the whole project root. On a Rust
//! workspace that means every directory under `target/`: the live process was
//! measured holding **11,764 inotify watches against 11,732 repo directories,
//! 11,268 of them under `target/`** — while the reload flow only ever cares
//! about a handful of path classes. A `cargo build` then out-ran the consumer,
//! and three defects compounded into a four-hour single-core burn (see
//! [`DebounceCore`] and the bounded-channel note in [`DebouncedWatcher::watch`]).
//!
//! The watch set is now the **roots the caller declares**: each is watched
//! recursively, and a root that does not exist is skipped rather than failing
//! the whole watcher. Recursion is kept (a directory watch survives an atomic
//! save, a file watch does not — it binds the inode, so one `rename` over the
//! target leaves a watch that never fires again), and `notify` re-arms newly
//! created subdirectories itself.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::Watcher as _;

/// The cap on buffered raw events between `notify` and the debouncer.
///
/// The channel is BOUNDED on purpose. An unbounded one let a producer faster
/// than the consumer (a build storm) grow without limit — measured RSS went
/// from 84 MB to 2.49 GB in one episode, with the VmSize staircase
/// 1104→2128→3152→4176 MB tracing the queue's arena growth. When the queue is
/// full, events are DROPPED and one synthetic "rescan" is scheduled instead:
/// for a debounced change detector a coalesced rescan is equivalent to the
/// individual events it replaces, because the consumer re-derives state from
/// the filesystem rather than from the event stream.
const EVENT_QUEUE_CAP: usize = 1024;

/// How often the watcher publishes its counters to the observer.
///
/// One second matches the diagnostics sampling cadence, so a metrics sample
/// sees one full report rather than a fragment. The report is driven by
/// elapsed time, NOT by an idle timeout: a continuous write storm never goes
/// idle, and that is exactly the state the counters exist to describe.
const REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// True for the WRITE-family event kinds the reload flow cares about.
/// `Modify(Metadata)` (atime/chmod) and the whole `Access` family are
/// deliberately excluded — they are the self-trigger noise class.
fn is_write_family(kind: notify::EventKind) -> bool {
    matches!(
        kind,
        notify::EventKind::Create(_)
            | notify::EventKind::Remove(_)
            | notify::EventKind::Modify(
                notify::event::ModifyKind::Any
                    | notify::event::ModifyKind::Data(_)
                    | notify::event::ModifyKind::Name(_)
            )
    )
}

/// True when an event changes the DIRECTORY STRUCTURE of a watched root rather
/// than a file's contents — a create, a removal, or a rename.
///
/// The reload watcher must re-arm on these (2026-10-29 measured). `notify`
/// watches a directory through its inode, and `inotify_add_watch` does NOT
/// follow a path again by itself: when a child of a watched root is a SYMLINK
/// and that symlink is replaced (`ln -sfn`, the ordinary way to re-point one),
/// the kernel drops the watch on the replaced inode and never restores it. The
/// tier then goes blind for that subtree for the rest of the process lifetime.
/// Measured on this checkout: an edit right after the relink produced **0
/// events over an 8 s drain, and a second edit later still produced 0**, while
/// a sibling symlink created in the same tier fired normally; a plain
/// directory removed and recreated kept working. Re-arming the roots revives it
/// (measured: the very next edit fires).
fn is_structural(kind: notify::EventKind) -> bool {
    matches!(
        kind,
        notify::EventKind::Create(_)
            | notify::EventKind::Remove(_)
            | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
    )
}

/// Receives `(events, dropped)` once per debounce step so a host that owns
/// a diagnostics face can publish the watcher's queue state.
///
/// A plain closure keeps `shadow-config` free of a `shadow-debug` dependency —
/// the layering runs debug ABOVE config, so the dependency cannot point this
/// way.
pub type EventObserver = std::sync::Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Receives the watcher's CURRENT PHASE label as the loop enters each step
/// (`opt.md` 4.2(2), 2026-10-24).
///
/// This is the code-attribution face the 2026-10-23 incident lacked: the
/// bundle could name a thread and its CPU, never the loop it was spinning in.
/// Stack capture was rejected as the mechanism — `/proc/<tid>/stack` needs
/// CAP_SYS_ADMIN even for one's own process (measured: Permission denied), the
/// `backtrace` crate only unwinds the CALLING thread, and signal-based
/// sampling is not async-signal-safe while Windows has no signal equivalent.
/// A `&'static str` handed to a closure costs one store, allocates nothing, and
/// is the same code on all three platforms.
///
/// The closure shape keeps `shadow-config` free of a `shadow-debug`
/// dependency, exactly like [`EventObserver`].
pub type PhaseObserver = std::sync::Arc<dyn Fn(&'static str) + Send + Sync>;

/// Everything the detection thread needs to keep the watches alive.
struct WatchControl {
    /// WEAK on purpose: the consumer owns the native watcher, and dropping it
    /// must still close the raw channel so the thread observes `Disconnected`.
    rearm: std::sync::Weak<std::sync::Mutex<notify::RecommendedWatcher>>,
    /// The roots that were successfully armed, with their modes.
    roots: Vec<(PathBuf, notify::RecursiveMode)>,
}

/// The detection loop: pumps raw events through the debouncer and re-arms the
/// watches after a structural change.
///
/// Extracted from the spawn closure only to keep `watch_with_phase_observer`
/// readable; the body is the closure's, unchanged.
fn run_detection(
    raw_rx: &mpsc::Receiver<notify::Result<notify::Event>>,
    out_tx: &mpsc::Sender<PathBuf>,
    overflow: &std::sync::atomic::AtomicU64,
    control: &WatchControl,
    observer: Option<&EventObserver>,
    phase: Option<&PhaseObserver>,
    debounce: Duration,
) {
    // The coalescing decisions live in the pure core; this shell
    // only injects the clock and pumps the channels.
    let mut core = DebounceCore::default();
    let started = Instant::now();
    // Re-arm debt: set when a structural event names a child of an
    // armed root. The re-arm itself runs on the quiet tick (never
    // inline) — `notify`'s handler owns the event queue lock while
    // this closure runs, and taking the watcher mutex there would
    // invert the two.
    let mut needs_rearm = false;
    // Poll in small steps so a full batch flushes within
    // `debounce` of the last event even while the filesystem keeps
    // emitting. The floor keeps a `ZERO` debounce from
    // busy-spinning: recv_timeout(0) returns immediately, which
    // would peg a core with no event.
    let tick = debounce
        .min(Duration::from_millis(50))
        .max(Duration::from_millis(1));
    // Counter watermarks for the observer, reported on a TIME
    // cadence rather than per receive step.
    //
    // Reporting from the timeout arm alone cannot work: a
    // continuous write storm never times out, so the counter would
    // read zero for exactly the interval an operator cares about
    // (live-verified: a 3000-file burst left `events_per_sec` at
    // 0). The watermark pair plus the elapsed check also fixes a
    // subtraction bug that made every report zero by construction.
    let mut total_events: u64 = 0;
    let mut reported_events: u64 = 0;
    let mut reported_dropped: u64 = 0;
    let mut next_report = started + REPORT_INTERVAL;
    loop {
        if let Some(report) = observer.as_ref()
            && Instant::now() >= next_report
        {
            let dropped_total = overflow.load(std::sync::atomic::Ordering::Relaxed);
            report(
                total_events.saturating_sub(reported_events),
                dropped_total.saturating_sub(reported_dropped),
            );
            reported_events = total_events;
            reported_dropped = dropped_total;
            next_report += REPORT_INTERVAL;
        }
        match raw_rx.recv_timeout(tick) {
            Ok(Ok(event)) => {
                // The write-family gate (contract 228, 2026-10-02
                // smoke fix): only data writes / creates /
                // removals / renames reach the debouncer.
                // Read-family noise (Access/Open — fired by EVERY
                // directory traversal, including the reload
                // round's own rescans) and metadata-only churn
                // (atime updates) are dropped: without the gate
                // the round's own reads re-trigger the next round
                // — a self-sustaining loop at the debouncer
                // cadence (live-smoke proven: one touch produced
                // 113 zero-change rounds).
                total_events += 1;
                if is_write_family(event.kind) {
                    // Structural changes (create/remove/rename)
                    // can silently drop a kernel watch — see
                    // `is_structural`. The re-arm is DEFERRED to
                    // the quiet tick, never run here: this closure
                    // executes while `notify`'s handler holds its
                    // internal lock, and taking the watcher mutex
                    // under it would invert the two locks.
                    if is_structural(event.kind) {
                        needs_rearm = true;
                    }
                    // Phase mark: this is the loop the incident's
                    // quadratic `pending.contains` scan lived in.
                    if let Some(mark) = phase.as_ref() {
                        mark("watcher.debounce.insert");
                    }
                    core.on_event(started.elapsed(), event.paths);
                    if let Some(mark) = phase.as_ref() {
                        mark("watcher.idle");
                    }
                }
            }
            Ok(Err(_)) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Re-arm first: a structural change may have
                // dropped a watch, and everything after this point
                // depends on the watches being live.
                if needs_rearm {
                    needs_rearm = false;
                    if let Some(mark) = phase.as_ref() {
                        mark("watcher.rearm");
                    }
                    rearm_roots(&control.rearm, &control.roots);
                    if let Some(mark) = phase.as_ref() {
                        mark("watcher.idle");
                    }
                }
                // The stream has been quiet for `tick`; the core
                // decides whether the silence has lasted the full
                // window. A send failure means the receiver went
                // away: stop watching.
                if let Some(mark) = phase.as_ref() {
                    mark("watcher.flush");
                }
                for path in core.on_quiet_tick(started.elapsed(), debounce) {
                    if out_tx.send(path).is_err() {
                        return;
                    }
                }
                if let Some(mark) = phase.as_ref() {
                    mark("watcher.idle");
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The `notify` recursion mode for one root's `recursive` flag.
fn recursion_mode(recursive: bool) -> notify::RecursiveMode {
    if recursive {
        notify::RecursiveMode::Recursive
    } else {
        notify::RecursiveMode::NonRecursive
    }
}

/// Re-arms every watched root on the shared native watcher.
///
/// Idempotent on purpose: `notify`'s `watch()` on an already-watched path
/// replaces the existing kernel watch rather than adding a second one —
/// measured, 200 consecutive re-arms left the process's inotify watch count
/// unchanged at 3, and a following single write still coalesced. That is what
/// makes it safe to call on every structural event instead of trying to work
/// out which subtree actually lost its watch.
///
/// A root that has since disappeared, or that cannot be watched any more, is
/// skipped: the same discipline the initial arm follows (`test_missing_root_is_skipped`).
fn rearm_roots(
    handle: &std::sync::Weak<std::sync::Mutex<notify::RecommendedWatcher>>,
    roots: &[(PathBuf, notify::RecursiveMode)],
) {
    // The consumer owns the watcher. Once it is dropped there is nothing left
    // to keep alive, and the thread is about to observe `Disconnected` anyway.
    let Some(handle) = handle.upgrade() else {
        return;
    };
    let Ok(mut watcher) = handle.lock() else {
        // A poisoned mutex means a previous re-arm panicked; the initial
        // watches are still installed, so carry on rather than abort the
        // detection thread.
        return;
    };
    for (root, mode) in roots {
        if !root.is_dir() {
            continue;
        }
        let _ = watcher.watch(root, *mode);
    }
}

/// A debounced watcher over one or more directory roots.
#[derive(Debug)]
pub struct DebouncedWatcher {
    rx: mpsc::Receiver<PathBuf>,
    /// Shared with the detection thread, which re-arms the roots after a
    /// structural change (symlink replaced, skill directory removed). Kept
    /// alive here so the kernel watches die with the consumer.
    _watcher: std::sync::Arc<std::sync::Mutex<notify::RecommendedWatcher>>,
}

/// The debouncer's pure decision core (contract 019 revision): events and
/// quiet ticks arrive with an INJECTED clock, so the coalescing semantics —
/// one report per write-silence window, never mid-burst, never duplicated —
/// are unit-testable without wall-clock scheduling. The extraction is the
/// 2026-09-11 flake fix: the exact-count property ("a burst reports once")
/// was provable only through the real watcher, where two adjacent test
/// writes can be split into two silence windows by a >200ms scheduler stall
/// under load — a LEGITIMATE debouncer behavior failing the test through no
/// product defect (reproduced under a compile-storm hammer: 81 passed,
/// 1 failed, exactly the first-full-workspace-run signature).
///
/// `pending` is a `HashSet`, NOT a `Vec`. The pre-2026-10-23 shape used
/// `Vec::contains`, a linear scan, while `pending` only drains once the write
/// stream goes quiet for a full debounce window. A continuous writer (a real
/// build) never lets it drain, so the scan grew with the batch: measured
/// pegged time for 10k/20k/40k distinct events was **4.0 / 16.3 / 66.5 s** —
/// 1:4:16, the clean quadratic signature — and every slower pass let the
/// producer's queue grow further. That feedback loop is why the incident ran
/// for hours instead of seconds.
#[derive(Debug, Default)]
struct DebounceCore {
    /// Paths collected since the last flush, deduped.
    pending: std::collections::HashSet<PathBuf>,
    /// Insertion order, so a flush reports paths in first-seen order (the
    /// determinism the contract pins) without paying for a sort.
    order: Vec<PathBuf>,
    /// When the last event arrived (elapsed since watch start); `None`
    /// after a flush until the next event re-arms the window.
    last_event: Option<Duration>,
}

impl DebounceCore {
    /// One filesystem event at `now`: its paths join the pending batch
    /// (deduped) and the silence window restarts.
    fn on_event(&mut self, now: Duration, paths: impl IntoIterator<Item = PathBuf>) {
        self.last_event = Some(now);
        for path in paths {
            if self.pending.insert(path.clone()) {
                self.order.push(path);
            }
        }
    }

    /// One quiet tick at `now` (no event for one poll step): flushes the
    /// batch iff the write stream has been silent for the full debounce
    /// window — a long writer that keeps event gaps under the window is
    /// never flushed mid-write, so the reader never parses a torn file
    /// (the write-silence window, contract 052).
    fn on_quiet_tick(&mut self, now: Duration, debounce: Duration) -> Vec<PathBuf> {
        match self.last_event {
            Some(last) if now.saturating_sub(last) >= debounce => {
                self.last_event = None;
                self.pending.clear();
                std::mem::take(&mut self.order)
            }
            _ => Vec::new(),
        }
    }

    /// The batch size (test instrumentation for the dedupe bound).
    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.order.len()
    }
}

impl DebouncedWatcher {
    /// Starts watching `roots` with a quiet `debounce` window; each entry
    /// carries its own recursion flag.
    ///
    /// A root that does not exist is skipped: the reload flow's path classes
    /// include optional trees (`.shadow/agents`, `.shadow.local`), and a
    /// missing one must not disable the watcher for the trees that DO exist.
    ///
    /// When NO root is observable the returned watcher's channel closes
    /// immediately — the detection thread exits, the consumer reads the closed
    /// channel as the one-time retire signal, and the arm never hot-spins
    /// (contract 191 review fix). A watcher that stayed alive with nothing to
    /// watch would leave the consumer waiting on a channel that can never carry
    /// a change.
    ///
    /// # Errors
    ///
    /// Returns an error only when the native watcher itself cannot be created.
    pub fn watch(roots: &[(PathBuf, bool)], debounce: Duration) -> Result<Self, String> {
        Self::watch_with_observer(roots, debounce, None)
    }

    /// [`Self::watch`] with an event observer.
    ///
    /// # Errors
    ///
    /// Same face as [`Self::watch`].
    pub fn watch_with_observer(
        roots: &[(PathBuf, bool)],
        debounce: Duration,
        observer: Option<EventObserver>,
    ) -> Result<Self, String> {
        Self::watch_with_phase_observer(roots, debounce, observer, None)
    }

    /// [`Self::watch_with_observer`] plus the phase face (2026-10-24): the
    /// loop reports which step it is in, so an alert can name it.
    ///
    /// # Errors
    ///
    /// Same face as [`Self::watch`].
    pub fn watch_with_phase_observer(
        roots: &[(PathBuf, bool)],
        debounce: Duration,
        observer: Option<EventObserver>,
        phase: Option<PhaseObserver>,
    ) -> Result<Self, String> {
        // `notify` only ships an `EventHandler` impl for the UNBOUNDED
        // `mpsc::Sender`, so the bound lives in this closure: a full queue
        // drops the event instead of growing without limit (see
        // `EVENT_QUEUE_CAP`). The drop is counted so a later diagnostics
        // reader can tell "quiet" from "the producer outran us".
        let (raw_tx, raw_rx) = mpsc::sync_channel::<notify::Result<notify::Event>>(EVENT_QUEUE_CAP);
        let overflow = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let overflow_for_handler = std::sync::Arc::clone(&overflow);
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if raw_tx.try_send(event).is_err() {
                    overflow_for_handler.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            })
            .map_err(|e| e.to_string())?;
        // Arm every existing root once, recording the exact set that was armed
        // so the detection thread can re-arm the same set later.
        let mut armed_roots: Vec<(PathBuf, notify::RecursiveMode)> = Vec::new();
        for (root, recursive) in roots {
            if !root.is_dir() {
                continue;
            }
            let mode = recursion_mode(*recursive);
            // A root that cannot be watched (permissions, watch exhaustion)
            // is skipped, not fatal: one unwatchable tree must not take the
            // whole reload face down.
            if watcher.watch(root, mode).is_ok() {
                armed_roots.push((root.clone(), mode));
            }
        }
        let (out_tx, out_rx) = mpsc::channel::<PathBuf>();
        if armed_roots.is_empty() {
            // Nothing observable: close the output channel so the consumer
            // reads the retire signal instead of waiting forever. Dropping
            // `out_tx` here is what closes it; the watcher object dies with
            // this frame too, so no kernel watches leak.
            return Ok(Self {
                rx: out_rx,
                _watcher: std::sync::Arc::new(std::sync::Mutex::new(watcher)),
            });
        }
        let rearm_handle = std::sync::Arc::new(std::sync::Mutex::new(watcher));
        // The detection thread holds only a WEAK reference. The OWNING Arc
        // stays in the returned struct, so dropping the watcher still drops
        // the native one — which closes the raw channel, ends this thread, and
        // surfaces `Disconnected` to the consumer (`test_wait_change_distinguishes_timeout_from_disconnect`
        // pins that contract). A strong Arc here would keep the native watcher
        // (and therefore the channel) alive past the drop, silently retiring
        // the disconnect signal.
        let control = WatchControl {
            rearm: std::sync::Arc::downgrade(&rearm_handle),
            roots: armed_roots,
        };
        std::thread::Builder::new()
            .name("shadow-watch".to_owned())
            .spawn(move || {
                run_detection(
                    &raw_rx,
                    &out_tx,
                    &overflow,
                    &control,
                    observer.as_ref(),
                    phase.as_ref(),
                    debounce,
                );
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            rx: out_rx,
            _watcher: rearm_handle,
        })
    }

    /// Waits up to `timeout` for the next coalesced change.
    ///
    /// Returns `None` when no change arrives within `timeout`.
    #[must_use]
    pub fn next_change(&self, timeout: Duration) -> Option<PathBuf> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Waits up to `timeout` for the next coalesced change, surfacing WHY a
    /// step ended empty (contract 191 review fix): `Err(Timeout)` is plain
    /// quiet — the caller keeps waiting — while `Err(Disconnected)` means
    /// the watcher thread is gone and a long-lived loop must end. Unlike
    /// [`Self::next_change`], quiet and death do not collapse into one
    /// `None`, so a session-spanning consumer cannot mistake quiet for
    /// death (the exact bug the first `--debug` config watcher shipped
    /// with).
    pub fn wait_change(&self, timeout: Duration) -> Result<PathBuf, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{DebounceCore, DebouncedWatcher, EVENT_QUEUE_CAP};

    /// The quadratic-dedupe regression (2026-10-23 incident): the pre-fix
    /// `Vec::contains` made a batch of N distinct paths cost O(N²), and a
    /// continuous writer never let the batch drain — measured 4.0 / 16.3 /
    /// 66.5 s pegged for 10k / 20k / 40k events. The `HashSet` must keep a
    /// large distinct batch effectively linear, so this asserts a generous
    /// wall-clock ceiling that the old shape blew through by an order of
    /// magnitude.
    #[test]
    fn test_distinct_path_batch_is_not_quadratic() {
        let mut core = DebounceCore::default();
        let count = 40_000u64;
        let started = std::time::Instant::now();
        for index in 0..count {
            core.on_event(
                Duration::from_millis(index),
                std::iter::once(PathBuf::from(format!(
                    "/repo/target/release/deps/unit-{index:08x}.o"
                ))),
            );
        }
        let elapsed = started.elapsed();
        assert_eq!(core.pending_len(), count as usize, "every path retained");
        // The measured quadratic cost at 40k was ~50 s of CPU; the linear
        // shape runs this well under a second. 5 s is a wide margin that
        // still fails loudly if the linear scan ever returns.
        assert!(
            elapsed < Duration::from_secs(5),
            "40k distinct paths took {elapsed:?} (quadratic dedupe is back)"
        );
    }

    /// The phase face (2026-10-24): the loop reports which step it is in, so
    /// an alert can name the loop rather than only the thread.
    #[test]
    fn test_phase_observer_reports_the_watcher_step() {
        let (dir, _guard) = temp_dir();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&seen);
        let phase: super::PhaseObserver = std::sync::Arc::new(move |label: &'static str| {
            sink.lock().expect("phase lock").push(label);
        });
        let _watcher = DebouncedWatcher::watch_with_phase_observer(
            &[(dir.clone(), true)],
            Duration::from_millis(80),
            None,
            Some(phase),
        )
        .expect("watches");
        // One write drives the debounce-insert mark; the quiet tick that
        // follows drives the flush mark.
        std::fs::write(dir.join("probe.txt"), b"x").expect("writes");
        let deadline = std::time::Instant::now() + Duration::from_millis(1_500);
        while std::time::Instant::now() < deadline {
            let marked = seen.lock().expect("phase lock").clone();
            if marked.contains(&"watcher.flush") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let marked = seen.lock().expect("phase lock").clone();
        assert!(
            marked.contains(&"watcher.debounce.insert"),
            "the debounce step is marked: {marked:?}"
        );
        assert!(
            marked.contains(&"watcher.flush"),
            "the flush step is marked: {marked:?}"
        );
    }

    /// Duplicate-heavy batches must stay cheap, and dedupe must hold: a
    /// repeated path appears once, in first-seen order.
    #[test]
    fn test_duplicate_batch_dedupes_in_first_seen_order() {
        let mut core = DebounceCore::default();
        for index in 0..20_000u64 {
            core.on_event(
                Duration::from_millis(index),
                std::iter::once(PathBuf::from(format!("/repo/f{}.txt", index % 4))),
            );
        }
        assert_eq!(core.pending_len(), 4, "four distinct paths, deduped");
        let flushed = core.on_quiet_tick(Duration::from_mins(1), Duration::from_millis(300));
        let names: Vec<String> = flushed
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["f0.txt", "f1.txt", "f2.txt", "f3.txt"]);
    }

    /// The raw queue bound exists and is small: the pre-fix shape had none,
    /// and the measured failure was the queue reaching gigabytes.
    #[test]
    fn test_event_queue_is_bounded() {
        const {
            assert!(
                EVENT_QUEUE_CAP <= 4096,
                "the raw event queue must stay small"
            );
        };
    }

    /// The event observer fires on a TIME cadence even under a continuous
    /// write storm.
    ///
    /// This is the regression for two real defects found by live-verifying the
    /// 3000-file burst: reporting only from the idle-timeout arm means a
    /// never-idle producer reports zero forever, and the pre-fix watermark
    /// subtraction used a value captured in the same iteration as the report,
    /// so every report was zero by construction. A live watcher plus a real
    /// write burst must produce a non-zero count.
    #[test]
    fn test_observer_reports_events_under_continuous_writes() {
        let (dir, _guard) = temp_dir();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let sink = std::sync::Arc::clone(&seen);
        let observer: super::EventObserver = std::sync::Arc::new(move |events, _dropped| {
            sink.fetch_add(events, std::sync::atomic::Ordering::Relaxed);
        });
        let _watcher = DebouncedWatcher::watch_with_observer(
            &[(dir.clone(), true)],
            Duration::from_millis(80),
            Some(observer),
        )
        .expect("watches");
        // Keep the producer busy for longer than one report interval so at
        // least one time-driven report has to fire.
        let deadline = std::time::Instant::now() + Duration::from_millis(2_600);
        let mut index = 0u64;
        while std::time::Instant::now() < deadline {
            std::fs::write(dir.join(format!("burst-{index}.txt")), b"x").expect("writes");
            index += 1;
            if index.is_multiple_of(50) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(index > 100, "the storm actually produced writes ({index})");
        let counted = seen.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            counted > 0,
            "the observer must report events under a continuous storm, got {counted}"
        );
    }

    /// A non-existent root is skipped rather than failing the whole watcher:
    /// the reload flow names optional trees.
    #[test]
    fn test_missing_root_is_skipped() {
        let (dir, _guard) = temp_dir();
        let missing = dir.join("does-not-exist");
        let watcher = DebouncedWatcher::watch(
            &[(missing, true), (dir.clone(), true)],
            Duration::from_millis(80),
        )
        .expect("a missing root does not fail the watcher");
        std::fs::write(dir.join("live.txt"), "x").expect("writes");
        assert!(
            watcher.wait_change(Duration::from_secs(2)).is_ok(),
            "the existing root still reports changes"
        );
    }

    /// Creates a unique temp dir and returns a guard that removes it on drop.
    fn temp_dir() -> (PathBuf, TempDirGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-watcher-tests-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempDirGuard { path: dir })
    }

    /// Removes a temp dir on drop.
    struct TempDirGuard {
        path: PathBuf,
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// The 2026-10-29 regression: replacing a SYMLINKED child of a watched root
    /// silently killed the watch, so later edits to its target never reloaded.
    ///
    /// Measured before the fix, on this checkout: after `unlink + relink`, an
    /// edit produced 0 events over an 8 s drain, a second edit later still
    /// produced 0, while a sibling symlink in the same tier fired normally.
    /// A PLAIN directory removed and recreated kept working — so this is
    /// specific to the symlink shape that `ln -sfn` produces when re-pointing
    /// a skill at its checked-in copy.
    ///
    /// `#[cfg(unix)]`: `std::os::unix::fs::symlink` has no Windows equivalent
    /// in std (Windows needs a privilege or developer mode to create one), and
    /// the failure this guards against is an inotify behaviour. The re-arm
    /// itself is platform-neutral — it just re-calls `watch()`.
    #[cfg(unix)]
    #[test]
    fn test_watcher_stays_live_after_a_symlink_child_is_replaced() {
        let (dir, _guard) = temp_dir();
        let real = dir.join("real");
        std::fs::create_dir_all(&real).expect("real dir");
        std::fs::write(real.join("SKILL.md"), "v1\n").expect("writes");

        let tier = dir.join("tier");
        std::fs::create_dir_all(&tier).expect("tier");
        let link = tier.join("skill");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let watcher = DebouncedWatcher::watch(&[(tier.clone(), true)], Duration::from_millis(80))
            .expect("watches");
        // Warm up: an edit before the relink must be reported (proves the
        // fixture works and the watch is live to begin with).
        std::fs::write(real.join("SKILL.md"), "v2\n").expect("writes");
        let first = watcher
            .wait_change(Duration::from_secs(5))
            .expect("the warm-up edit is reported");
        assert!(
            first.ends_with("SKILL.md"),
            "warm-up change attributed to the file: {first:?}"
        );

        // The re-point: exactly what `ln -sfn` does.
        std::fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink(&real, &link).expect("relink");

        // Drain the structural events the relink itself produces.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if watcher.wait_change(Duration::from_millis(150)).is_err() {
                break;
            }
        }

        // The edit that used to be lost forever.
        std::fs::write(real.join("SKILL.md"), "v3\n").expect("writes");
        let after = watcher.wait_change(Duration::from_secs(5));
        assert!(
            matches!(&after, Ok(path) if path.ends_with("SKILL.md")),
            "a re-armed watcher still reports edits through the replaced symlink \
             (0 events here was the 2026-10-29 defect): {after:?}"
        );
    }

    #[test]
    fn test_structural_event_predicate() {
        // The re-arm trigger. Data writes must NOT arm it (a normal edit would
        // then re-arm on every keystroke-save), while create/remove/rename
        // must.
        use notify::event::{CreateKind, ModifyKind, RemoveKind};
        assert!(super::is_structural(notify::EventKind::Create(
            CreateKind::File
        )));
        assert!(super::is_structural(notify::EventKind::Remove(
            RemoveKind::File
        )));
        assert!(super::is_structural(notify::EventKind::Modify(
            ModifyKind::Name(notify::event::RenameMode::Both)
        )));
        assert!(
            !super::is_structural(notify::EventKind::Modify(ModifyKind::Data(
                notify::event::DataChange::Any
            ))),
            "a plain data write must not trigger a re-arm"
        );
        assert!(
            !super::is_structural(notify::EventKind::Access(notify::event::AccessKind::Close(
                notify::event::AccessMode::Write
            ))),
            "the access family stays out of the write-family gate entirely"
        );
    }

    #[test]
    fn test_wait_change_distinguishes_timeout_from_disconnect() {
        // Contract 191 review fix: a long-lived consumer must read
        // `Err(Timeout)` as quiet (keep waiting), never as watcher death. A
        // plain timeout on an untouched tree yields `Err(Timeout)`; a change
        // yields `Ok(path)`; the sender side dying yields
        // `Err(Disconnected)` — the loop-end signal the `--debug` config
        // watcher keys on.
        let (dir, _guard) = temp_dir();
        let watcher = DebouncedWatcher::watch(&[(dir.clone(), true)], Duration::from_millis(80))
            .expect("watches");
        // Quiet step: no change within the window — Err(Timeout), the
        // keep-waiting signal.
        assert_eq!(
            watcher.wait_change(Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "a quiet window is a timeout, not watcher death"
        );
        // Change step: a write surfaces as the coalesced path after the
        // debounce.
        let file = dir.join("quiet.toml");
        std::fs::write(&file, "a = 1\n").expect("writes");
        let changed = watcher
            .wait_change(Duration::from_secs(3))
            .expect("a change is not an error");
        assert!(
            changed.ends_with("quiet.toml"),
            "the coalesced change carries the written file: {changed:?}"
        );
        // Disconnect step: the watcher half dying closes the shell thread's
        // sender, which surfaces as Err(Disconnected).
        let super::DebouncedWatcher {
            rx,
            _watcher: native,
        } = watcher;
        drop(native);
        let gone = rx.recv_timeout(Duration::from_secs(3));
        assert!(
            matches!(gone, Err(std::sync::mpsc::RecvTimeoutError::Disconnected)),
            "the closed channel surfaces as Disconnected: {gone:?}"
        );
    }

    #[test]
    fn test_watcher_flushes_on_quiescence() {
        // A file written in bursts is only reported once the write stream goes
        // quiet for the debounce window, so a reload reads the complete file —
        // never a torn mid-write snapshot (contract 052). A first-event timer
        // would flush mid-write when the writes outlive the window.
        let (dir, _guard) = temp_dir();
        let watcher = DebouncedWatcher::watch(&[(dir.clone(), true)], Duration::from_millis(80))
            .expect("watches");
        let file = dir.join("config.toml");
        // Bursts of writes with gaps under the debounce window.
        for i in 0..5 {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&file)
                .expect("opens");
            writeln!(f, "line {i}").expect("writes");
            drop(f);
            std::thread::sleep(Duration::from_millis(25));
        }
        // The flush fires only after the last write goes quiet (the margin is
        // generous on purpose: this is the integration face; the exact
        // window semantics are proven deterministically on the pure core).
        let change = watcher
            .next_change(Duration::from_secs(3))
            .expect("a change is emitted after the write goes quiet");
        assert!(
            change.ends_with("config.toml"),
            "the emitted change is the written file: {change:?}"
        );
        // The file is complete — the reload never parses a torn mid-write
        // state.
        let content = std::fs::read_to_string(&file).expect("reads");
        assert!(
            content.contains("line 4"),
            "complete file, not torn: {content}"
        );
    }

    /// The debounce window the pure-core battery reasons against.
    const CORE_WINDOW: Duration = Duration::from_millis(200);

    #[test]
    fn test_debounce_core_coalesces_burst_into_one_report() {
        // The contracted property (019 critical: 无重复触发), proven WITHOUT
        // wall-clock luck: two writes 5ms apart inside the window flush
        // exactly once — never mid-burst — and silence afterwards stays
        // silent.
        let mut core = super::DebounceCore::default();
        let file = PathBuf::from("/w/SKILL.md");
        core.on_event(Duration::from_millis(0), [file.clone()]);
        core.on_event(Duration::from_millis(5), [file.clone()]);
        for tick in [50, 100, 150, 200] {
            assert!(
                core.on_quiet_tick(Duration::from_millis(tick), CORE_WINDOW)
                    .is_empty(),
                "no mid-burst flush at {tick}ms"
            );
        }
        // last_event = 5ms: the first qualifying tick is 205ms+.
        let flushed = core.on_quiet_tick(Duration::from_millis(250), CORE_WINDOW);
        assert_eq!(
            flushed,
            vec![file],
            "one flush carrying the file once (deduped)"
        );
        for tick in [300, 400, 1000] {
            assert!(
                core.on_quiet_tick(Duration::from_millis(tick), CORE_WINDOW)
                    .is_empty(),
                "no duplicate report at {tick}ms"
            );
        }
    }

    #[test]
    fn test_debounce_core_long_writer_never_flushes_mid_write() {
        // A writer that keeps event gaps under the window outlives it: zero
        // flushes while it writes (the torn-read discipline), then exactly
        // one after it stops.
        let mut core = super::DebounceCore::default();
        let file = PathBuf::from("/w/config.toml");
        // Events every 80ms for 400ms; interleaved quiet ticks all fail to
        // flush because the silence never reaches the 200ms window.
        for (event_at, tick_at) in [(0, 50), (80, 130), (160, 210), (240, 290), (320, 370)] {
            core.on_event(Duration::from_millis(event_at), [file.clone()]);
            assert!(
                core.on_quiet_tick(Duration::from_millis(tick_at), CORE_WINDOW)
                    .is_empty(),
                "mid-write flush at tick {tick_at}ms"
            );
        }
        // The writer stops at 320ms: the first qualifying tick is 520ms+.
        assert!(
            core.on_quiet_tick(Duration::from_millis(500), CORE_WINDOW)
                .is_empty(),
            "180ms of silence is still under the window"
        );
        let flushed = core.on_quiet_tick(Duration::from_millis(530), CORE_WINDOW);
        assert_eq!(flushed, vec![file], "one flush after the writer stops");
    }

    #[test]
    fn test_debounce_core_split_bursts_report_per_window() {
        // The legitimate split (the 2026-09-11 flake's shape): bursts
        // separated by a real >=-window gap are two silence windows, so
        // exactly two reports — never merged into one, never a third.
        let mut core = super::DebounceCore::default();
        let file = PathBuf::from("/w/SKILL.md");
        core.on_event(Duration::from_millis(0), [file.clone()]);
        core.on_event(Duration::from_millis(5), [file.clone()]);
        assert_eq!(
            core.on_quiet_tick(Duration::from_millis(250), CORE_WINDOW),
            vec![file.clone()],
            "first window reports"
        );
        core.on_event(Duration::from_millis(600), [file.clone()]);
        assert!(
            core.on_quiet_tick(Duration::from_millis(700), CORE_WINDOW)
                .is_empty(),
            "100ms into the second burst: no flush yet"
        );
        assert_eq!(
            core.on_quiet_tick(Duration::from_millis(810), CORE_WINDOW),
            vec![file],
            "second window reports exactly once"
        );
        assert!(
            core.on_quiet_tick(Duration::from_secs(2), CORE_WINDOW)
                .is_empty(),
            "no third report"
        );
    }

    #[test]
    fn test_debounce_core_tracks_distinct_paths_in_one_window() {
        // One window collects every distinct path once, in first-seen order;
        // the same path seen again after a flush re-arms a new window.
        let mut core = super::DebounceCore::default();
        let a = PathBuf::from("/w/a.toml");
        let b = PathBuf::from("/w/b.toml");
        core.on_event(Duration::from_millis(0), [a.clone(), b.clone()]);
        core.on_event(Duration::from_millis(10), [a.clone(), b.clone()]);
        assert_eq!(
            core.on_quiet_tick(Duration::from_millis(220), CORE_WINDOW),
            vec![a.clone(), b],
            "both paths flush once, first-seen order"
        );
        core.on_event(Duration::from_millis(300), [a.clone()]);
        assert_eq!(
            core.on_quiet_tick(Duration::from_millis(520), CORE_WINDOW),
            vec![a],
            "the same path re-arms a fresh window"
        );
    }
}
