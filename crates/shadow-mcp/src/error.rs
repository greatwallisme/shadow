//! MCP client errors (contract 012).

use thiserror::Error;

/// Coarse error classification, used for session error events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpErrorKind {
    /// The server could not be reached (spawn / connect / timeout).
    Transport,
    /// The server rejected the request or returned a JSON-RPC error.
    Protocol,
    /// The server is not MCP-compatible.
    Handshake,
}

/// Errors produced by the MCP client.
#[derive(Debug, Error)]
pub enum McpError {
    /// A transport-level failure (disconnect / timeout / spawn).
    #[error("mcp transport error for `{server}`: {message}")]
    Transport { server: String, message: String },
    /// A JSON-RPC protocol error from the server.
    #[error("mcp protocol error from `{server}` (code {code}): {message}")]
    Protocol {
        server: String,
        code: i64,
        message: String,
    },
    /// The server did not complete the MCP handshake.
    #[error("mcp handshake failed for `{server}`: {message}")]
    Handshake { server: String, message: String },
}

impl McpError {
    /// The coarse classification.
    #[must_use]
    pub fn kind(&self) -> McpErrorKind {
        match self {
            Self::Transport { .. } => McpErrorKind::Transport,
            Self::Protocol { .. } => McpErrorKind::Protocol,
            Self::Handshake { .. } => McpErrorKind::Handshake,
        }
    }

    /// The server name this error refers to.
    #[must_use]
    pub fn server(&self) -> &str {
        match self {
            Self::Transport { server, .. }
            | Self::Protocol { server, .. }
            | Self::Handshake { server, .. } => server,
        }
    }

    /// Maps the error to a session `error` event kind (contract 012 事件流).
    #[must_use]
    pub fn event_kind(&self) -> shadow_protocol::EventKind {
        shadow_protocol::EventKind::Error {
            kind: match self.kind() {
                McpErrorKind::Transport => "mcp_transport".to_owned(),
                McpErrorKind::Protocol => "mcp_protocol".to_owned(),
                McpErrorKind::Handshake => "mcp_handshake".to_owned(),
            },
            message: self.to_string(),
        }
    }
}
