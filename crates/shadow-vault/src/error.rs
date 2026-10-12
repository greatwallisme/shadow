//! Failure classes for vault operations.

/// Vault failure classes. Error text never carries resolved secret material;
/// the corrupt-file variants are fixed static labels so a damaged file can
/// never leak entry names through diagnostics (REQ-SHADOW-040-VAULT).
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    /// The store is locked: the operation requires a prior successful
    /// [`unlock`](crate::VaultFile::unlock).
    #[error("vault is locked")]
    Locked,
    /// No entry carries this name. The name is user-supplied input, not
    /// secret-adjacent, so naming it in diagnostics is safe.
    #[error("vault entry not found: {0}")]
    NotFound(String),
    /// The entry name violates the naming rules (empty, control characters,
    /// whitespace edges, or over the length cap).
    #[error("invalid vault entry name: {0}")]
    InvalidName(String),
    /// AES-GCM authentication failed. A wrong passphrase and a tampered
    /// ciphertext domain are indistinguishable by construction and share
    /// this class on purpose.
    #[error("vault decryption failed: wrong passphrase or tampered file")]
    Decrypt,
    /// The file is not a readable vault frame: bad magic, unknown format
    /// version, truncated frame, or unusable KDF parameters. The payload is
    /// a fixed static label, never file content.
    #[error("vault file corrupt: {0}")]
    Corrupt(&'static str),
    /// Argon2id derivation failed after parameters validated (practically
    /// unreachable short of allocator exhaustion).
    #[error("vault key derivation failed: {0}")]
    Kdf(String),
    /// Payload table failed to deserialize after successful decryption
    /// (practically unreachable: GCM already authenticated the bytes).
    #[error("vault payload codec: {0}")]
    Codec(String),
    /// Filesystem failure.
    #[error("vault io: {0}")]
    Io(#[from] std::io::Error),
}
