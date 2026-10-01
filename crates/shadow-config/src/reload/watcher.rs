//! Debounced file watcher over the `notify` crate (contract 019).
//!
//! Watches a directory tree and coalesces raw filesystem events into a single
//! change per file per quiet window, so a burst of editor writes is reported
//! once instead of many times.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::Watcher as _;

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

/// A debounced watcher over one directory tree.
#[derive(Debug)]
pub struct DebouncedWatcher {
    rx: mpsc::Receiver<PathBuf>,
    _watcher: notify::RecommendedWatcher,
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
#[derive(Debug, Default)]
struct DebounceCore {
    /// Paths collected since the last flush, deduped.
    pending: Vec<PathBuf>,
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
            if !self.pending.contains(&path) {
                self.pending.push(path);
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
                std::mem::take(&mut self.pending)
            }
            _ => Vec::new(),
        }
    }
}

impl DebouncedWatcher {
    /// Starts watching `dir` recursively with a quiet `debounce` window.
    ///
    /// # Errors
    ///
    /// Returns an error when the native watcher cannot be created or started.
    pub fn watch(dir: &Path, debounce: Duration) -> Result<Self, String> {
        let (event_tx, event_rx) = mpsc::channel::<notify::Result<notify::Event>>();
        let mut watcher = notify::recommended_watcher(event_tx).map_err(|e| e.to_string())?;
        watcher
            .watch(dir, notify::RecursiveMode::Recursive)
            .map_err(|e| e.to_string())?;
        let (out_tx, out_rx) = mpsc::channel::<PathBuf>();
        std::thread::spawn(move || {
            // The coalescing decisions live in the pure core; this shell only
            // injects the clock and pumps the channels.
            let mut core = DebounceCore::default();
            let started = Instant::now();
            // Poll in small steps so a full batch flushes within `debounce` of
            // the last event even while the filesystem keeps emitting. The
            // floor keeps a `ZERO` debounce from busy-spinning: recv_timeout(0)
            // returns immediately, which would peg a core with no event.
            let tick = debounce
                .min(Duration::from_millis(50))
                .max(Duration::from_millis(1));
            loop {
                match event_rx.recv_timeout(tick) {
                    Ok(Ok(event)) => {
                        // The write-family gate (contract 228, 2026-10-02
                        // smoke fix): only data writes / creates / removals
                        // / renames reach the debouncer. Read-family noise
                        // (Access/Open — fired by EVERY directory traversal,
                        // including the reload round's own rescans) and
                        // metadata-only churn (atime updates) are dropped:
                        // without the gate the round's own reads re-trigger
                        // the next round — a self-sustaining loop at the
                        // debouncer cadence (live-smoke proven: one touch
                        // produced 113 zero-change rounds).
                        if is_write_family(event.kind) {
                            core.on_event(started.elapsed(), event.paths);
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // The stream has been quiet for `tick`; the core decides
                        // whether the silence has lasted the full window. A send
                        // failure means the receiver went away: stop watching.
                        for path in core.on_quiet_tick(started.elapsed(), debounce) {
                            if out_tx.send(path).is_err() {
                                return;
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Ok(Self {
            rx: out_rx,
            _watcher: watcher,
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

    use super::DebouncedWatcher;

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

    #[test]
    fn test_wait_change_distinguishes_timeout_from_disconnect() {
        // Contract 191 review fix: a long-lived consumer must read
        // `Err(Timeout)` as quiet (keep waiting), never as watcher death. A
        // plain timeout on an untouched tree yields `Err(Timeout)`; a change
        // yields `Ok(path)`; the sender side dying yields
        // `Err(Disconnected)` — the loop-end signal the `--debug` config
        // watcher keys on.
        let (dir, _guard) = temp_dir();
        let watcher = DebouncedWatcher::watch(&dir, Duration::from_millis(80)).expect("watches");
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
        let watcher = DebouncedWatcher::watch(&dir, Duration::from_millis(80)).expect("watches");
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
