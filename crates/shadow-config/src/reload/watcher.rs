//! Debounced file watcher over the `notify` crate (contract 019).
//!
//! Watches a directory tree and coalesces raw filesystem events into a single
//! change per file per quiet window, so a burst of editor writes is reported
//! once instead of many times.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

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
            loop {
                match event_rx.recv_timeout(debounce) {
                    Ok(Ok(event)) => {
                        for path in event.paths {
                            if !pending.contains(&path) {
                                pending.push(path);
                            }
                        }
                    }
                    Ok(Err(_)) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // A quiet window passed: emit the coalesced batch.
                        for path in std::mem::take(&mut pending) {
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
}
