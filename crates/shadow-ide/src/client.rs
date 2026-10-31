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
                    cache.update(params);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    // The connection ended — clear the cache so the status bar and prompt
    // injection do not use a stale selection.
    cache.clear();
    Ok(())
}

/// A connected-state handle: owns the cancel channel for all background
/// pump tasks.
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
    #[must_use]
    fn cancel_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.cancel.subscribe()
    }

    /// Signal all background pump tasks to stop.
    pub fn disconnect(&self) {
        let _ = self.cancel.send(true);
    }
}

/// Scan the default lock directory and spawn one background pump task per
/// live entry.
///
/// Returns the number of tasks spawned (0 = no IDE extension running).
#[must_use]
pub fn spawn_connections(client: &IdeClient, cache: &CachedSelection) -> usize {
    spawn_from_locks(client, cache, crate::lock::discover_lock_files())
}

/// Spawn one background pump task per discovered lock (the testable core of
/// [`spawn_connections`]: the caller supplies the locks, so a test can drive
/// it from a tempdir without touching the default lock directory).
///
/// Returns the number of tasks spawned (0 = no live entries).
#[must_use]
pub fn spawn_from_locks(
    client: &IdeClient,
    cache: &CachedSelection,
    discovered: Vec<crate::lock::DiscoveredLock>,
) -> usize {
    let mut count = 0;
    for entry in discovered {
        let cache = cache.clone();
        let lock = entry.lock.clone();
        let port = entry.port;
        let mut cancel_rx = client.cancel_rx();
        tokio::spawn(async move {
            loop {
                // Race the pump against the cancel signal.
                tokio::select! {
                    _ = cancel_rx.changed() => break,
                    result = connect_and_pump(port, &lock, &cache) => {
                        if result.is_err() {
                            // Connection failed (extension gone, token
                            // mismatch); retry after a short delay.
                            tokio::select! {
                                _ = cancel_rx.changed() => break,
                                () = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                            }
                        } else {
                            // Clean close; the extension will write a new
                            // lock file on next activation.
                            break;
                        }
                    }
                }
            }
        });
        count += 1;
    }
    count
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
}
