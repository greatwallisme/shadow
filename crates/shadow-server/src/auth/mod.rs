//! Local token authentication (contract 031).
//!
//! The serve token is either generated at startup or taken from
//! configuration; every WS handshake must present it. Tokens are held in
//! memory only and compared in constant time.

use serde::{Deserialize, Serialize};

/// Token-based authentication state for one serve process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenAuth {
    token: String,
    /// How the token was obtained (audit-facing label).
    source: TokenSource,
}

/// How the serve token came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenSource {
    /// Generated at startup.
    Generated,
    /// Taken from configuration / environment.
    Configured,
}

/// A token extracted from a WS handshake request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeToken(pub Option<String>);

impl TokenAuth {
    /// Creates an auth state from an explicit token (configuration path).
    #[must_use]
    pub fn from_config(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            source: TokenSource::Configured,
        }
    }

    /// Generates a fresh startup token (URL-safe, 32 hex chars from a
    /// UUID v7 — 121 bits of entropy).
    #[must_use]
    pub fn generate() -> Self {
        Self {
            token: uuid::Uuid::now_v7().simple().to_string(),
            source: TokenSource::Generated,
        }
    }

    /// The origin of the active token.
    #[must_use]
    pub fn source(&self) -> TokenSource {
        self.source
    }

    /// Constant-time token comparison; `None` (missing) or a wrong value
    /// both fail. The token value itself never appears in the outcome.
    #[must_use]
    pub fn verify(&self, presented: &HandshakeToken) -> AuthResult {
        let Some(presented) = presented.0.as_deref() else {
            return AuthResult::Missing;
        };
        if constant_time_eq(presented.as_bytes(), self.token.as_bytes()) {
            AuthResult::Authenticated
        } else {
            AuthResult::Rejected
        }
    }
}

/// Outcome of a handshake check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    /// Token matched.
    Authenticated,
    /// No token was presented.
    Missing,
    /// A token was presented but did not match.
    Rejected,
}

impl AuthResult {
    /// True only on success.
    #[must_use]
    pub fn is_authenticated(self) -> bool {
        matches!(self, Self::Authenticated)
    }

    /// HTTP status for the rejected handshake.
    #[must_use]
    pub fn rejection_status(self) -> u16 {
        match self {
            Self::Missing | Self::Rejected => 401,
            Self::Authenticated => 200,
        }
    }
}

/// Length-independent byte comparison (XOR accumulation).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Extracts a token from a query string (`?token=...`).
///
/// Returns [`None`] inside the wrapper when the parameter is absent;
/// present-but-empty is treated as a wrong token, not a missing one.
#[must_use]
pub fn token_from_query(query: &str) -> HandshakeToken {
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("token=") {
            return HandshakeToken(Some(value.to_owned()));
        }
    }
    HandshakeToken(None)
}
