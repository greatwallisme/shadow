//! Tunnel routing table for the shadow daemon relay.
//!
//! The routing table maps daemon IDs to tunnel handles. Each tunnel is a
//! persistent TCP connection from a shadow daemon client. The relay uses
//! `DashMap` for lock-free reads on the hot path (every browser request).

use std::sync::Arc;

use dashmap::DashMap;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::Error;

/// Maximum number of concurrent tunnels (registrations).
pub const MAX_TUNNELS: usize = 100;

/// Maximum number of concurrent browser connections per tunnel.
pub const MAX_BROWSERS_PER_TUNNEL: usize = 10;

/// A handle to a registered tunnel.
#[derive(Clone)]
pub struct TunnelHandle {
    // Debug is manual: the mpsc::Sender does not implement Debug.
    // (Fields are documented below.)
    /// The daemon ID (32 hex chars).
    pub id: String,
    /// Channel to send browser connections to the tunnel owner.
    ///
    /// The payload carries a [`crate::relay::BrowserLease`] rather than a
    /// bare id: the lease owns the counter decrement, so the slot is released
    /// exactly once whichever side of the handoff ends the connection.
    pub browser_tx: mpsc::Sender<(TcpStream, crate::relay::BrowserLease)>,
    /// Remote address of the shadow daemon client (for debugging only).
    pub client_addr: std::net::SocketAddr,
}

impl std::fmt::Debug for TunnelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelHandle")
            .field("id", &self.id)
            .field("client_addr", &self.client_addr)
            .finish_non_exhaustive()
    }
}

/// The relay's routing table: daemon ID → tunnel handle.
#[derive(Clone, Default)]
pub struct RoutingTable {
    // Debug is manual: DashMap does not implement Debug.
    inner: Arc<DashMap<String, TunnelHandle>>,
}

impl std::fmt::Debug for RoutingTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoutingTable")
            .field("len", &self.len())
            .finish()
    }
}

impl RoutingTable {
    /// Create a new empty routing table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new tunnel.
    ///
    /// # Errors
    ///
    /// Returns `Error::Network` when the ID is already registered or the
    /// maximum tunnel count is reached.
    pub fn register(&self, id: String, handle: TunnelHandle) -> Result<(), Error> {
        if self.inner.len() >= MAX_TUNNELS {
            return Err(Error::Network(format!(
                "maximum tunnel count ({MAX_TUNNELS}) reached"
            )));
        }
        if self.inner.contains_key(&id) {
            return Err(Error::Network(format!("duplicate tunnel ID: {id}")));
        }
        self.inner.insert(id, handle);
        Ok(())
    }

    /// Look up a tunnel by ID.
    #[must_use]
    pub fn lookup(&self, id: &str) -> Option<TunnelHandle> {
        self.inner.get(id).map(|r| r.clone())
    }

    /// Unregister a tunnel by ID.
    pub fn unregister(&self, id: &str) {
        self.inner.remove(id);
    }

    /// Number of registered tunnels.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

#[cfg(test)]
#[path = "tests/tunnel_tests.rs"]
mod tests;
