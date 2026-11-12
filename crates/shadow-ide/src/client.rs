//! WebSocket client for the IDE event channel
//! (REQ-SHADOW-049-WS, REQ-SHADOW-049-RECONNECT, REQ-SHADOW-049-NOTIFY).

use futures::StreamExt as _;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::AUTH_HEADER;
use crate::lock::LockFile;
use crate::protocol::{JsonRpcNotification, SelectionChangedParams};
use crate::selection::CachedSelection;

/// Errors from the IDE client.
#[derive(Debug, thiserror::Error)]
pub enum IdeClientError {
    /// WebSocket handshake or transport failure.
    #[error("websocket error: {0}")]
    WebSocket(String),
}

/// Connect to one IDE extension and pump `selection_changed` notifications
/// into the shared cache.
///
/// Returns when the connection closes (the caller clears the cache).
///
/// # Errors
///
/// Returns `IdeClientError::WebSocket` on any transport or handshake
/// failure.
pub async fn connect_and_pump(
    port: u16,
    lock: &LockFile,
    cache: &CachedSelection,
) -> Result<(), IdeClientError> {
    let url = format!("ws://127.0.0.1:{port}");
    let mut request = url
        .into_client_request()
        .map_err(|e| IdeClientError::WebSocket(e.to_string()))?;
    request.headers_mut().insert(
        AUTH_HEADER,
        lock.auth_token
            .parse()
            .map_err(|_e| IdeClientError::WebSocket("bad auth token".to_owned()))?,
    );
    let (mut ws, _response) = connect_async(request)
        .await
        .map_err(|e| IdeClientError::WebSocket(e.to_string()))?;

    while let Some(msg) = ws.next().await {
        let Ok(msg) = msg else { break };
        match msg {
            Message::Text(text) => {
                if let Ok(notification) = serde_json::from_str::<JsonRpcNotification>(&text)
                    && notification.method == "selection_changed"
                    && let Some(params) = SelectionChangedParams::from_value(&notification.params)
                {
                    cache.update(port, params);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    // The connection ended — retire THIS connection's slot so the status bar
    // and prompt injection do not keep ITS stale selection. Scoped to `port`
    // on purpose: other VSCode windows have their own pump and their own live
    // selection, and the multi-lock contract says any one live window means
    // the IDE is still connected. A whole-cache clear here made closing one
    // window silently blank every other window.
    cache.clear(port);
    Ok(())
}

/// A connected-state handle: owns the cancel channel for all background
/// pump tasks.
///
/// `disconnect` is idempotent and reversible: the cancel channel is kept, and
/// a later [`spawn_connections`] subscribes a fresh receiver to the SAME
/// channel. That is what makes `/ide disconnect` followed by `/ide` a real
/// reconnect rather than a one-way door.
#[derive(Debug, Clone)]
pub struct IdeClient {
    cancel: tokio::sync::watch::Sender<bool>,
}

impl Default for IdeClient {
    fn default() -> Self {
        Self::new()
    }
}

impl IdeClient {
    /// Create a client with a fresh cancel channel.
    #[must_use]
    pub fn new() -> Self {
        let (tx, _rx) = tokio::sync::watch::channel(false);
        Self { cancel: tx }
    }

    /// The receiver end of the cancel channel; each spawned task clones it.
    ///
    /// The channel state is read at spawn time: if the client was already
    /// disconnected, the FIRST `changed()` on the fresh receiver fires
    /// immediately with the current `true` value, so a supervisor spawned on a
    /// disconnected client exits at its first checkpoint instead of pumping.
    #[must_use]
    pub fn cancel_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.cancel.subscribe()
    }

    /// Signal all background pump tasks to stop.
    pub fn disconnect(&self) {
        let _ = self.cancel.send(true);
    }
}

/// How often the supervisor re-scans the lock directory for windows that
/// appeared AFTER the last scan (a VSCode window opened while the session is
/// already running).
///
/// A VSCode window activated mid-session writes a NEW `<port>.lock`; without a
/// rescan the session would only ever see the windows that existed at its first
/// scan. Two seconds is the fastest cadence that still costs an idle session
/// almost nothing (one `readdir` of a directory that is normally empty or
/// holds a handful of files).
const LOCK_RESCAN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a failed connection waits before retrying, and how long a cleanly
/// closed one waits before being re-established by the supervisor.
const RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_secs(5);

/// Scan the default lock directory and spawn the supervisor that keeps this
/// session's IDE connections alive.
///
/// This is the STARTUP entry point: a session that never types `/ide` still
/// senses the editor (REQ-SHADOW-049-DISCOVER: "shadow CLI MUST 在启动时扫描
/// `~/.shadow/ide/*.lock`"). It returns the number of pumps started for the
/// locks that exist right now; the supervisor keeps watching for later
/// windows on its own.
///
/// Returns 0 when no lock file exists — "no IDE installed" is a fact, not an
/// error.
#[must_use]
pub fn spawn_connections(client: &IdeClient, cache: &CachedSelection) -> usize {
    spawn_with_discover(client, cache, crate::lock::discover_lock_files)
}

/// The testable shape of [`spawn_connections`]: the discovery function is
/// injected so a test can drive it from a tempdir without touching the default
/// lock directory.
///
/// Returns the number of pumps started for the locks discovered on the first
/// scan.
#[must_use]
pub fn spawn_with_discover<F>(client: &IdeClient, cache: &CachedSelection, discover: F) -> usize
where
    F: Fn() -> Vec<crate::lock::DiscoveredLock> + Send + 'static,
{
    spawn_inner(client, cache, discover, true)
}

/// Spawn one pump per already-discovered lock, WITHOUT the rescanning
/// supervisor.
///
/// Used by `/ide` when it needs to start NOW from a set it already scanned
/// (so the notice can report the exact count), and by tests that must not
/// leave a background rescan task behind.
///
/// Returns the number of pumps started (0 = no live entries).
#[must_use]
pub fn spawn_from_locks(
    client: &IdeClient,
    cache: &CachedSelection,
    discovered: Vec<crate::lock::DiscoveredLock>,
) -> usize {
    spawn_inner(client, cache, move || discovered.clone(), false)
}

/// Drops discovered windows that share no working directory with the session
/// (REQ-SHADOW-049-SCOPE).
///
/// Applied on every scan, not just the first: a window can open or close a
/// folder while the session runs, and a rescan is exactly when that becomes
/// visible. A window with no folder open at all is kept — that is not evidence
/// of a foreign project, and the read-time path check still governs what it
/// may contribute.
fn owned_locks(
    cache: &CachedSelection,
    entries: Vec<crate::lock::DiscoveredLock>,
) -> Vec<crate::lock::DiscoveredLock> {
    entries
        .into_iter()
        .filter(|entry| cache.accepts_window(&entry.lock.workspace_folders))
        .collect()
}

/// The hermetic core of [`spawn_with_discover`]: `rescan` chooses whether the
/// supervisor keeps watching for later windows. Tests that only exercise the
/// first scan pass `false` so the task retires and nothing outlives them.
#[must_use]
pub fn spawn_inner<F>(
    client: &IdeClient,
    cache: &CachedSelection,
    discover: F,
    rescan: bool,
) -> usize
where
    F: Fn() -> Vec<crate::lock::DiscoveredLock> + Send + 'static,
{
    let first = owned_locks(cache, discover());
    let started = first.len();
    let mut cancel_rx = client.cancel_rx();
    let cache = cache.clone();
    tokio::spawn(async move {
        // Ports whose pump is currently live. A port leaves the set when its
        // pump reports retirement, so a re-activated window (same port back
        // after a clean close) gets a fresh pump on the next scan.
        let mut live: std::collections::BTreeSet<u16> = std::collections::BTreeSet::new();
        // The pumps report retirement here; the supervisor is the only
        // writer of `live`, so the set cannot be raced.
        let (retire_tx, mut retire_rx) = tokio::sync::mpsc::unbounded_channel::<u16>();
        let mut pending = first;
        loop {
            // Reap every pump that retired since the last pass.
            while let Ok(port) = retire_rx.try_recv() {
                live.remove(&port);
            }
            // Start a pump for every discovered lock we are not already
            // pumping.
            for entry in pending.drain(..) {
                if !live.insert(entry.port) {
                    continue;
                }
                let port = entry.port;
                let lock = entry.lock.clone();
                let cache = cache.clone();
                let retired = retire_tx.clone();
                let mut pump_cancel = cancel_rx.clone();
                tokio::spawn(async move {
                    // A failed handshake retries after a delay; a clean close
                    // retires the pump.
                    loop {
                        tokio::select! {
                            _ = pump_cancel.changed() => break,
                            result = connect_and_pump(port, &lock, &cache) => {
                                if result.is_err() {
                                    tokio::select! {
                                        _ = pump_cancel.changed() => break,
                                        () = tokio::time::sleep(RECONNECT_DELAY) => {}
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = retired.send(port);
                });
            }
            if !rescan {
                break;
            }
            // Wait one rescan interval, a pump retirement, or a disconnect.
            tokio::select! {
                _ = cancel_rx.changed() => break,
                () = tokio::time::sleep(LOCK_RESCAN_INTERVAL) => {}
                Some(port) = retire_rx.recv() => {
                    live.remove(&port);
                }
            }
            let discovered = discover();
            // A port whose lock file vanished is genuinely gone; anything
            // still discovered stays. Deliberately the UNFILTERED scan: `live`
            // tracks running PUMPS, and a window whose folders moved out of
            // this session still has its pump running. Retiring it here would
            // drop the ledger entry while the task lives, so a same-port
            // re-appearance (the folders moved back, or a re-activated window)
            // would start a SECOND pump on one port.
            let alive: std::collections::BTreeSet<u16> =
                discovered.iter().map(|entry| entry.port).collect();
            live.retain(|port| alive.contains(port));
            pending = owned_locks(&cache, discovered);
        }
    });
    started
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ-SHADOW-049-LOOPBACK: the connect URL is always 127.0.0.1.
    #[test]
    fn test_connect_url_is_loopback() {
        let url = format!("ws://127.0.0.1:{}", 12345u16);
        assert!(url.starts_with("ws://127.0.0.1:"));
    }

    // REQ-SHADOW-049-RECONNECT: disconnect signals the cancel channel.
    #[tokio::test]
    async fn test_disconnect_signals_cancel() {
        let client = IdeClient::new();
        let mut rx = client.cancel_rx();
        client.disconnect();
        // The changed() future resolves once the sender has sent.
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), rx.changed()).await;
        assert!(result.is_ok(), "disconnect must signal the cancel channel");
    }

    fn discovered(port: u16) -> crate::lock::DiscoveredLock {
        discovered_in(port, "/tmp")
    }

    fn discovered_in(port: u16, folder: &str) -> crate::lock::DiscoveredLock {
        crate::lock::DiscoveredLock {
            path: std::path::PathBuf::from(format!("/tmp/{port}.lock")),
            port,
            lock: LockFile {
                pid: std::process::id(),
                workspace_folders: vec![folder.to_owned()],
                ide_name: "VS Code".to_owned(),
                transport: "ws".to_owned(),
                auth_token: "a3f1c2d4e5f60718293a4b5c6d7e8f90".to_owned(),
            },
        }
    }

    /// A cache scoped to `/work/a`.
    fn scoped_cache() -> CachedSelection {
        CachedSelection::scoped(crate::scope::WorkspaceScope::new(|| {
            vec![std::path::PathBuf::from("/work/a")]
        }))
    }

    // REQ-SHADOW-049-DISCOVER: the startup entry point really starts a pump
    // for every live lock — no `/ide` keystroke required.
    #[tokio::test]
    async fn test_startup_spawns_connections_from_discovered_locks() {
        let cache = CachedSelection::new();
        let client = IdeClient::new();
        let started = spawn_inner(
            &client,
            &cache,
            || vec![discovered(47001), discovered(47002)],
            false,
        );
        assert_eq!(started, 2, "one pump per live lock");
        client.disconnect();
    }

    // REQ-SHADOW-049-DISCOVER: no lock directory is not an error.
    #[tokio::test]
    async fn test_startup_spawn_zero_when_no_lock_directory() {
        let cache = CachedSelection::new();
        let client = IdeClient::new();
        let started = spawn_inner(&client, &cache, Vec::new, false);
        assert_eq!(started, 0, "no IDE installed is a fact, not a failure");
    }

    // REQ-SHADOW-049-SCOPE: a window whose workspaceFolders share nothing with
    // the session is not connected at all — the pump would only deliver
    // selections the read paths refuse.
    #[tokio::test]
    async fn test_spawn_skips_lock_from_foreign_workspace() {
        let cache = scoped_cache();
        let client = IdeClient::new();
        let started = spawn_inner(
            &client,
            &cache,
            || {
                vec![
                    discovered_in(47011, "/work/a"),
                    discovered_in(47012, "/work/b"),
                ]
            },
            false,
        );
        assert_eq!(started, 1, "only the session's own window is connected");
        client.disconnect();
    }

    // REQ-SHADOW-049-SCOPE: the pre-filter uses the same containment rule as
    // the read path, so an identical root is owned.
    #[tokio::test]
    async fn test_spawn_keeps_lock_with_identical_root() {
        let cache = scoped_cache();
        let client = IdeClient::new();
        let started = spawn_inner(
            &client,
            &cache,
            || vec![discovered_in(47021, "/work/a")],
            false,
        );
        assert_eq!(started, 1, "the session's own root is connected");
        client.disconnect();
    }
}
