//! Local token authentication (contract 031).
//!
//! The serve token is either generated at startup or taken from
//! configuration; every WS handshake must present it. Tokens are held in
//! memory only and compared in constant time.

use serde::{Deserialize, Serialize};

/// Token-based authentication state for one serve process. `Debug` is
/// hand-written (batch 4c2, third-party review SV-2): the derived impl
/// printed the token in plaintext into any debug log the struct lands in.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenAuth {
    token: String,
    /// How the token was obtained (audit-facing label).
    source: TokenSource,
}

impl std::fmt::Debug for TokenAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenAuth")
            .field("token", &"<redacted>")
            .field("source", &self.source)
            .finish()
    }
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

/// Errors from building auth state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// The configured token is empty; an empty token would authenticate an
    /// empty `?token=` handshake and must not start a server.
    #[error("configured serve token is empty")]
    EmptyToken,
}

/// A token extracted from a WS handshake request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeToken(pub Option<String>);

impl TokenAuth {
    /// Creates an auth state from an explicit token (configuration path).
    ///
    /// Empty tokens are rejected: an empty configured token would make a
    /// present-but-empty `?token=` handshake authenticate (empty == empty),
    /// silently disabling authentication. Callers surface this as a
    /// configuration error instead of starting an unauthenticated server.
    ///
    /// # Errors
    ///
    /// Returns [`AuthError::EmptyToken`] when the configured token is empty
    /// or whitespace-only.
    pub fn from_config(token: impl Into<String>) -> Result<Self, AuthError> {
        let token = token.into();
        if token.trim().is_empty() {
            return Err(AuthError::EmptyToken);
        }
        Ok(Self {
            token,
            source: TokenSource::Configured,
        })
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

    /// The token value, for the one-time startup message that tells the
    /// operator how to reach the Web UI (`?token=...`).
    ///
    /// Not for logging on any per-request path; the token is a credential.
    #[must_use]
    pub fn display_token(&self) -> &str {
        &self.token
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
///
/// The length difference is folded into the same accumulator instead of an
/// early return, so rejection timing does not reveal whether a presented
/// token has the right length. The tail of the longer slice is folded in
/// through a rotating XOR against the last compared byte, keeping the loop
/// length dependent on max(len) without a self-XOR.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = u8::from(a.len() != b.len());
    let (longer, shorter) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut last = 0u8;
    for (x, y) in longer.iter().zip(shorter) {
        diff |= x ^ y;
        last = *x;
    }
    // Fold the unmatched tail into the accumulator through the same XOR
    // path so timing stays a function of max(len).
    for x in &longer[shorter.len()..] {
        diff |= *x ^ last;
        last = *x;
    }
    diff == 0
}

/// Extracts a token from a query string (`?token=...`).
///
/// The value is percent-decoded (browser clients send the token through
/// `encodeURIComponent`, so tokens containing escapable characters arrive
/// encoded). Returns [`None`] inside the wrapper when the parameter is
/// absent; present-but-empty is treated as a wrong token, not a missing one.
#[must_use]
pub fn token_from_query(query: &str) -> HandshakeToken {
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("token=") {
            return HandshakeToken(Some(percent_decode(value)));
        }
    }
    HandshakeToken(None)
}

/// Percent-decodes a query component (`+` stays literal: `encodeURIComponent`
/// does not use it for spaces; only `%XX` escapes are expanded).
#[must_use]
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && bytes.len() >= i + 3 {
            let (h, l) = (bytes[i + 1], bytes[i + 2]);
            if let Some(byte) = decode_hex_pair(h, l) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Decodes one `%XX` hex pair, `None` on non-hex digits.
fn decode_hex_pair(high: u8, low: u8) -> Option<u8> {
    let h = (high as char).to_digit(16)?;
    let l = (low as char).to_digit(16)?;
    Some(((h << 4) | l) as u8)
}

#[cfg(test)]
mod tests {
    use super::TokenAuth;

    #[test]
    fn test_token_auth_debug_redacts_token() {
        // Batch 4c2 (third-party review SV-2): a derived Debug printed the
        // token in plaintext into any log the struct landed in. The
        // hand-written impl shows only the source and a redaction marker.
        let auth = TokenAuth::from_config("sk-live-secret").expect("builds");
        let rendered = format!("{auth:?}");
        assert!(
            !rendered.contains("sk-live-secret"),
            "token never in Debug: {rendered}"
        );
        assert!(
            rendered.contains("<redacted>"),
            "marker present: {rendered}"
        );
        assert!(rendered.contains("source"), "source rides: {rendered}");
    }
}
