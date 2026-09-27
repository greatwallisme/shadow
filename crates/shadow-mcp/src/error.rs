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
    /// The single (wiring-warning label, session-event kind) pair per
    /// class. `label` and `event_name` read their face from this one
    /// exhaustive arm, and `from_label` reverse-looks-up the SAME table —
    /// a new variant extends all three faces in one arm, so none of them
    /// can drift or silently rot (review finding MC-4, review fix: the
    /// third table was non-exhaustive and a missed arm would have mapped
    /// the new class's warnings to `None` with no compile error).
    fn faces(self) -> (&'static str, &'static str) {
        match self {
            Self::Transport => ("transport", "mcp_transport"),
            Self::Protocol => ("protocol", "mcp_protocol"),
            Self::Handshake => ("handshake", "mcp_handshake"),
        }
    }

    /// The wiring-warning label for this class (`McpWiringWarning.kind`,
    /// contract 161's `transport` / `protocol` / `handshake` strings).
    /// The single source both the warning constructors and the session
    /// event mapping consume — hand-written class strings may not
    /// reappear (review finding MC-4).
    #[must_use]
    pub fn label(self) -> &'static str {
        self.faces().0
    }

    /// The session-error event `kind` for this class (contract 012
    /// 事件流): the `mcp_`-prefixed face of [`Self::label`], derived —
    /// never re-spelled — so a warning and its event can never disagree.
    #[must_use]
    pub fn event_name(self) -> &'static str {
        self.faces().1
    }

    /// Recovers the class from a warning label (the reverse of
    /// [`Self::label`], looked up on the same [`Self::faces`] table):
    /// `None` for labels that are not one of the three error classes —
    /// e.g. [`crate::wiring::REGISTRATION_WARNING_LABEL`], whose warnings
    /// are registration diagnostics (contract-077 skips, contract-164
    /// takeovers) with no transport error behind them, never session
    /// error events.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        [Self::Transport, Self::Protocol, Self::Handshake]
            .into_iter()
            .find(|kind| kind.faces().0 == label)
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
