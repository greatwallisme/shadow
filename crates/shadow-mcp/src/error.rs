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

impl McpErrorKind {
    /// The wiring-warning label for this class (`McpWiringWarning.kind`,
    /// contract 161's `transport` / `protocol` / `handshake` strings).
    /// The single source both the warning constructors and the session
    /// event mapping consume — hand-written class strings may not
    /// reappear (review finding MC-4).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::Protocol => "protocol",
            Self::Handshake => "handshake",
        }
    }

    /// The session-error event `kind` for this class (contract 012
    /// 事件流): the `mcp_`-prefixed face of [`Self::label`], derived —
    /// never re-spelled — so a warning and its event can never disagree.
    #[must_use]
    pub fn event_name(self) -> &'static str {
        match self {
            Self::Transport => "mcp_transport",
            Self::Protocol => "mcp_protocol",
            Self::Handshake => "mcp_handshake",
        }
    }

    /// Recovers the class from a warning label (the reverse of
    /// [`Self::label`]): `None` for labels that are not one of the three
    /// error classes (e.g. the registration-skip warnings, which carry
    /// their own diagnostic class and have no transport error behind
    /// them).
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "transport" => Some(Self::Transport),
            "protocol" => Some(Self::Protocol),
            "handshake" => Some(Self::Handshake),
            _ => None,
        }
    }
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
    /// The production emission point is the wiring face
    /// ([`crate::McpWiringWarning::event_kind`], review finding MC-4);
    /// both ride the same [`McpErrorKind::event_name`] single source.
    #[must_use]
    pub fn event_kind(&self) -> shadow_protocol::EventKind {
        shadow_protocol::EventKind::Error {
            kind: self.kind().event_name().to_owned(),
            message: self.to_string(),
        }
    }
}
