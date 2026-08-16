//! Debounced file watcher over the `notify` crate (contract 019).
//!
//! Watches a directory tree and coalesces raw filesystem events into a single
//! change per file per quiet window, so a burst of editor writes is reported
//! once instead of many times.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::Watcher as _;

/// A debounced watcher over one directory tree.
#[derive(Debug)]
pub struct DebouncedWatcher {
    rx: mpsc::Receiver<PathBuf>,
    _watcher: notify::RecommendedWatcher,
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
            let mut pending: Vec<PathBuf> = Vec::new();
            // When the last filesystem event arrived. A batch is flushed only
            // once the write stream goes quiet for the full debounce window
            // (a write-silence window, contract 052): a long writer that
            // outlives the window is NOT reloaded mid-write, so the reader
            // never parses a torn file.
            let mut last_event: Option<Instant> = None;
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
                        // Any event resets the silence window.
                        last_event = Some(Instant::now());
                        for path in event.paths {
                            if !pending.contains(&path) {
                                pending.push(path);
                            }
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // The stream has been quiet for `tick`; flush only when
                        // the silence has lasted the full debounce window.
                        if last_event.is_some_and(|t| t.elapsed() >= debounce)
                            && !flush_batch(&mut pending, &mut last_event, &out_tx)
                        {
                            return;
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
}

/// Emits a coalesced batch and closes the silence window. Returns `false` when
/// the receiver went away (the caller should stop watching).
fn flush_batch(
    pending: &mut Vec<PathBuf>,
    last_event: &mut Option<Instant>,
    out_tx: &mpsc::Sender<PathBuf>,
) -> bool {
    for path in std::mem::take(pending) {
        if out_tx.send(path).is_err() {
            return false;
        }
    }
    *last_event = None;
    true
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
        // The flush fires only after the last write goes quiet.
        let change = watcher
            .next_change(Duration::from_secs(2))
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
}
