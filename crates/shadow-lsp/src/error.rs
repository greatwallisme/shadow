//! LSP client errors (contract 202).

use thiserror::Error;

/// Coarse error classification, used for session error events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspErrorKind {
    /// The server could not be reached (spawn / disconnect / timeout).
    Transport,
    /// The server rejected the request or returned a JSON-RPC error.
    Protocol,
    /// The server did not complete the LSP handshake.
    Handshake,
    /// A client-side violation of the local preconditions (an operation on a
    /// document that was never opened, a routing miss, an oversized file) —
    /// never a server verdict.
    Usage,
}

/// Errors produced by the LSP client.
#[derive(Debug, Error)]
pub enum LspError {
    /// A transport-level failure (spawn / disconnect / timeout / closed).
    #[error("lsp transport error for `{server}`: {message}")]
    Transport { server: String, message: String },
    /// A JSON-RPC protocol error from the server.
    #[error("lsp protocol error from `{server}` (code {code}): {message}")]
    Protocol {
        server: String,
        code: i64,
        message: String,
    },
    /// The server did not complete the LSP handshake.
    #[error("lsp handshake failed for `{server}`: {message}")]
    Handshake { server: String, message: String },
    /// A client-side precondition violation (local misuse of the protocol
    /// face) — never a server verdict, so it never inflates server
    /// protocol-error counts (review round B6: `Protocol { code: 0 }` was a
    /// non-existent JSON-RPC code standing in for a local failure).
    #[error("lsp usage error for `{server}`: {message}")]
    Usage { server: String, message: String },
}

impl LspError {
    /// The coarse classification.
    #[must_use]
    pub fn kind(&self) -> LspErrorKind {
        match self {
            Self::Transport { .. } => LspErrorKind::Transport,
            Self::Protocol { .. } => LspErrorKind::Protocol,
            Self::Handshake { .. } => LspErrorKind::Handshake,
            Self::Usage { .. } => LspErrorKind::Usage,
        }
    }

    /// The server name this error refers to.
    #[must_use]
    pub fn server(&self) -> &str {
        match self {
            Self::Transport { server, .. }
            | Self::Protocol { server, .. }
            | Self::Handshake { server, .. }
            | Self::Usage { server, .. } => server,
        }
    }

    /// Maps the error to a session `error` event kind (contract 202 错误三分类
    /// + the usage class).
    #[must_use]
    pub fn event_kind(&self) -> shadow_protocol::EventKind {
        shadow_protocol::EventKind::Error {
            kind: match self.kind() {
                LspErrorKind::Transport => "lsp_transport".to_owned(),
                LspErrorKind::Protocol => "lsp_protocol".to_owned(),
                LspErrorKind::Handshake => "lsp_handshake".to_owned(),
                LspErrorKind::Usage => "lsp_usage".to_owned(),
            },
            message: self.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LspError, LspErrorKind};

    #[test]
    fn test_lsp_error_kinds_map_to_session_events() {
        let transport = LspError::Transport {
            server: "demo".to_owned(),
            message: "spawn failed".to_owned(),
        };
        let protocol = LspError::Protocol {
            server: "demo".to_owned(),
            code: -32801,
            message: "content modified".to_owned(),
        };
        let handshake = LspError::Handshake {
            server: "demo".to_owned(),
            message: "initialize timed out".to_owned(),
        };
        let usage = LspError::Usage {
            server: "demo".to_owned(),
            message: "document was never opened".to_owned(),
        };
        let kinds = [
            (transport.event_kind(), "lsp_transport"),
            (protocol.event_kind(), "lsp_protocol"),
            (handshake.event_kind(), "lsp_handshake"),
            (usage.event_kind(), "lsp_usage"),
        ];
        for (event, expected) in kinds {
            let shadow_protocol::EventKind::Error { kind, .. } = event else {
                panic!("expected an Error event");
            };
            assert_eq!(kind, expected);
        }
        assert_eq!(transport.kind(), LspErrorKind::Transport);
        assert_eq!(protocol.kind(), LspErrorKind::Protocol);
        assert_eq!(handshake.kind(), LspErrorKind::Handshake);
        assert_eq!(usage.kind(), LspErrorKind::Usage);
        assert_eq!(usage.server(), "demo");
    }
}
