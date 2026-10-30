//! `shadow-daemon` — daemon mode: intranet shadow relayed to external browsers
//! via a public relay server (contract 235).
//!
//! Two roles, one binary:
//! - `shadow daemon client`: runs on the intranet machine, connects out to the
//!   relay, registers with a project-level ed25519 key, forwards tunnel traffic
//!   to the local shadow-server port.
//! - `shadow daemon relay`: runs on the public server, binds two ports
//!   (registration/tunnel + WebUI), maintains an in-memory routing table
//!   (ID → tunnel), forwards browser traffic as ciphertext without parsing,
//!   logging, or retaining any information.
//!
//! End-to-end encryption: all traffic between the shadow daemon client and the
//! browser is Noise-encrypted; the relay sees only ciphertext.

pub mod allow;
pub mod client;
pub mod frame;
pub mod key;
pub mod protocol;
pub mod relay;
pub mod tunnel;

/// Daemon configuration.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Relay server address (host:port).
    pub relay_addr: String,
    /// Local shadow-server port to forward tunnel traffic to.
    pub local_port: u16,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            relay_addr: String::new(),
            local_port: 8081,
        }
    }
}

/// Daemon role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonRole {
    /// Intranet shadow daemon client.
    Client,
    /// Public relay server.
    Relay,
}

/// Daemon errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Key file operation failed.
    #[error("key error: {0}")]
    Key(String),
    /// Allow-list operation failed.
    #[error("allow-list error: {0}")]
    AllowList(String),
    /// Network operation failed.
    #[error("network error: {0}")]
    Network(String),
    /// Protocol operation failed.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// Configuration error.
    #[error("config error: {0}")]
    Config(String),
}

#[cfg(test)]
#[path = "tests/contract_coverage_tests.rs"]
mod contract_coverage_tests;
