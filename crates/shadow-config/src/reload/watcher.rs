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
            // When a change batch opened. A batch is flushed once it has been
            // open for the full debounce window — even if writes are still
            // arriving — so a continuously-written file still reloads and the
            // pending list cannot grow unbounded.
            let mut batch_start: Option<Instant> = None;
            // Poll in small steps so a full batch flushes within `debounce` of
            // its first event even while the filesystem keeps emitting. The
            // floor keeps a `ZERO` debounce from busy-spinning: recv_timeout(0)
            // returns immediately, which would peg a core with no event.
            let tick = debounce
                .min(Duration::from_millis(50))
                .max(Duration::from_millis(1));
            loop {
                match event_rx.recv_timeout(tick) {
                    Ok(Ok(event)) => {
                        if batch_start.is_none() {
                            batch_start = Some(Instant::now());
                        }
                        for path in event.paths {
                            if !pending.contains(&path) {
                                pending.push(path);
                            }
                        }
                        if batch_start.is_some_and(|start| start.elapsed() >= debounce)
                            && !flush_batch(&mut pending, &mut batch_start, &out_tx)
                        {
                            return;
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if batch_start.is_some_and(|start| start.elapsed() >= debounce)
                            && !flush_batch(&mut pending, &mut batch_start, &out_tx)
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

/// Emits a coalesced batch and closes the batch window. Returns `false` when
/// the receiver went away (the caller should stop watching).
fn flush_batch(
    pending: &mut Vec<PathBuf>,
    batch_start: &mut Option<Instant>,
    out_tx: &mpsc::Sender<PathBuf>,
) -> bool {
    for path in std::mem::take(pending) {
        if out_tx.send(path).is_err() {
            return false;
        }
    }
    *batch_start = None;
    true
}
