//! Project-level ed25519 keypair management for the shadow daemon client.
//!
//! Each project has an independent key at `<project>/.shadow/daemon/key.pem`
//! (0600). The key is generated on first run, reused on restart, and deleted
//! when the project directory is deleted. The public key is printed to the
//! terminal for the operator to add to the relay's allow-list.

use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

use ed25519_dalek::Signature;
use ed25519_dalek::Signer as _;
use ed25519_dalek::SigningKey;
use ed25519_dalek::VerifyingKey;
use rand::RngCore as _;
use sha2::Digest as _;

use crate::Error;

/// File name for the daemon key within the `.shadow/daemon/` directory.
const KEY_FILENAME: &str = "key.pem";

/// A project-level daemon identity: the ed25519 keypair and derived ID.
/// Debug is manual to avoid printing the secret key.
pub struct DaemonIdentity {
    /// 32-byte ed25519 secret key.
    secret_key: [u8; 32],
    /// 32-byte ed25519 public key.
    public_key: [u8; 32],
}

impl std::fmt::Debug for DaemonIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonIdentity")
            .field("public_key", &self.public_key_hex())
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}

impl DaemonIdentity {
    /// Load or generate a daemon identity for the given project directory.
    ///
    /// If `<project>/.shadow/daemon/key.pem` exists, load and validate it.
    /// If not, generate a new ed25519 keypair and persist it with 0600
    /// permissions.
    ///
    /// # Errors
    ///
    /// Returns `Error::Key` when the key file exists but is malformed, has
    /// wrong permissions, or cannot be read/written.
    pub fn load_or_generate(project_dir: &Path) -> Result<Self, Error> {
        let key_path = key_path_for(project_dir);
        if key_path.exists() {
            Self::load(&key_path)
        } else {
            Self::generate_and_save(&key_path)
        }
    }

    /// Load an identity from an existing key file.
    ///
    /// # Errors
    ///
    /// Returns `Error::Key` when the file is malformed, has wrong permissions,
    /// or cannot be read.
    pub fn load(key_path: &Path) -> Result<Self, Error> {
        check_key_permissions(key_path)?;
        let pem_data = std::fs::read(key_path)
            .map_err(|e| Error::Key(format!("cannot read key file {}: {e}", key_path.display())))?;
        Self::from_pem_bytes(&pem_data)
            .map_err(|e| Error::Key(format!("malformed key file {}: {e}", key_path.display())))
    }

    /// Generate a new identity and save it to the given path.
    ///
    /// # Errors
    ///
    /// Returns `Error::Key` when the file cannot be written or permissions
    /// cannot be set.
    pub fn generate_and_save(key_path: &Path) -> Result<Self, Error> {
        let secret_key = generate_secret_key()?;
        let public_key = derive_public_key(&secret_key);
        let identity = Self {
            secret_key,
            public_key,
        };
        let pem = identity.to_pem_bytes();
        save_key_file(key_path, &pem)?;
        Ok(identity)
    }

    /// The 128-bit daemon ID derived from the public key (hex-encoded, 32 chars).
    #[must_use]
    pub fn id(&self) -> String {
        let hash = sha256_hex(&self.public_key);
        hash[..32].to_string()
    }

    /// The ed25519 public key as a hex-encoded string (64 chars).
    #[must_use]
    pub fn public_key_hex(&self) -> String {
        hex_encode(&self.public_key)
    }

    /// The fingerprint of the public key (colon-separated pairs, for display).
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let hex = self.public_key_hex();
        let mut pairs = Vec::new();
        for chunk in hex.as_bytes().chunks(2) {
            pairs.push(std::str::from_utf8(chunk).unwrap_or("??"));
        }
        pairs.join(":")
    }

    /// Sign a message with the secret key, returning the 64-byte signature.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        sign_ed25519(&self.secret_key, &self.public_key, message)
    }

    /// Verify a signature against a public key and message.
    #[must_use]
    pub fn verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
        verify_ed25519(public_key, message, signature)
    }

    /// The secret key bytes (for Noise handshake).
    #[must_use]
    pub fn secret_key_bytes(&self) -> &[u8; 32] {
        &self.secret_key
    }

    /// The public key bytes.
    #[must_use]
    pub fn public_key_bytes(&self) -> &[u8; 32] {
        &self.public_key
    }

    fn to_pem_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(96);
        bytes.extend_from_slice(b"shadow-daemon-key-v1\n");
        bytes.extend_from_slice(&self.secret_key);
        bytes.extend_from_slice(&self.public_key);
        bytes
    }

    fn from_pem_bytes(data: &[u8]) -> Result<Self, Error> {
        let header = b"shadow-daemon-key-v1\n";
        if data.len() != header.len() + 64 {
            return Err(Error::Key(format!(
                "expected {} bytes, got {}",
                header.len() + 64,
                data.len()
            )));
        }
        if &data[..header.len()] != header {
            return Err(Error::Key("unrecognized key file header".to_owned()));
        }
        let mut secret_key = [0u8; 32];
        let mut public_key = [0u8; 32];
        secret_key.copy_from_slice(&data[header.len()..header.len() + 32]);
        public_key.copy_from_slice(&data[header.len() + 32..]);
        // Verify the public key matches the secret key.
        let derived = derive_public_key(&secret_key);
        if derived != public_key {
            return Err(Error::Key(
                "public key does not match secret key".to_owned(),
            ));
        }
        Ok(Self {
            secret_key,
            public_key,
        })
    }
}

/// Return the key file path for a given project directory.
#[must_use]
pub fn key_path_for(project_dir: &Path) -> PathBuf {
    project_dir
        .join(".shadow")
        .join("daemon")
        .join(KEY_FILENAME)
}

/// Check that a key file has exactly 0600 permissions.
///
/// # Errors
///
/// Returns `Error::Key` when permissions are not 0600.
pub fn check_key_permissions(key_path: &Path) -> Result<(), Error> {
    // Both bindings feed the unix mode check below and nothing else. On
    // Windows this function has no permission face to inspect, so they are
    // gated with their consumer rather than left unused.
    #[cfg(unix)]
    let metadata = std::fs::metadata(key_path)
        .map_err(|e| Error::Key(format!("cannot stat key file {}: {e}", key_path.display())))?;
    #[cfg(unix)]
    let permissions = metadata.permissions();
    #[cfg(unix)]
    {
        let mode = permissions.mode() & 0o777;
        if mode != 0o600 {
            return Err(Error::Key(format!(
                "key file {} has permissions {mode:o}, expected 600",
                key_path.display()
            )));
        }
    }
    // Windows has no POSIX mode bits, so there is nothing to verify. The
    // parameter is still named for the signature, but `_` keeps it from
    // reading as an unused binding.
    #[cfg(not(unix))]
    let _ = key_path;
    Ok(())
}

/// Save a key file with 0600 permissions, creating parent directories.
///
/// # Errors
///
/// Returns `Error::Key` when the file cannot be written or permissions cannot
/// be set.
fn save_key_file(key_path: &Path, data: &[u8]) -> Result<(), Error> {
    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            Error::Key(format!(
                "cannot create key directory {}: {e}",
                parent.display()
            ))
        })?;
    }
    std::fs::write(key_path, data)
        .map_err(|e| Error::Key(format!("cannot write key file {}: {e}", key_path.display())))?;
    set_key_permissions(key_path)?;
    Ok(())
}

/// Set 0600 permissions on a key file.
///
/// # Errors
///
/// Returns `Error::Key` when permissions cannot be set.
#[cfg(unix)]
fn set_key_permissions(key_path: &Path) -> Result<(), Error> {
    let permissions = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(key_path, permissions).map_err(|e| {
        Error::Key(format!(
            "cannot set key file permissions {}: {e}",
            key_path.display()
        ))
    })?;
    Ok(())
}

// Signature parity with the unix face (shared callers); Windows has no mode
// bits to set, so the body is a no-op and the Result is always Ok.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the unix face returns Result and callers are shared; a different return type here would split the call site"
)]
fn set_key_permissions(_key_path: &Path) -> Result<(), Error> {
    Ok(())
}

/// Generate a cryptographically secure random 32-byte secret key.
///
/// # Errors
///
/// Returns `Error::Key` when the random number generator fails.
fn generate_secret_key() -> Result<[u8; 32], Error> {
    let mut key = [0u8; 32];
    rand::thread_rng()
        .try_fill_bytes(&mut key)
        .map_err(|e| Error::Key(format!("RNG failure: {e}")))?;
    Ok(key)
}

/// Derive the ed25519 public key from a secret key.
fn derive_public_key(secret_key: &[u8; 32]) -> [u8; 32] {
    // ed25519 public key derivation: scalar multiplication of the base point.
    // Using curve25519-dalek via ed25519-dalek would be cleaner, but for a
    // first implementation we use the well-known formula via the ed25519
    // crate's SigningKey.
    let signing_key = SigningKey::from_bytes(secret_key);
    let verifying_key = signing_key.verifying_key();
    verifying_key.to_bytes()
}

/// Sign a message with ed25519.
fn sign_ed25519(secret_key: &[u8; 32], _public_key: &[u8; 32], message: &[u8]) -> [u8; 64] {
    let signing_key = SigningKey::from_bytes(secret_key);
    let signature = signing_key.sign(message);
    signature.to_bytes()
}

/// Verify an ed25519 signature.
fn verify_ed25519(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let Ok(verifying_key) = VerifyingKey::from_bytes(public_key) else {
        return false;
    };
    let sig = Signature::from_bytes(signature);
    verifying_key.verify_strict(message, &sig).is_ok()
}

/// Compute SHA-256 of input bytes, returning hex string.
fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = sha2::Sha256::new();
    hasher.update(data);
    let result = hasher.finalize();
    hex_encode(&result)
}

/// Hex-decode a string (for parsing external key representations).
#[cfg(test)]
fn hex_decode(hex: &str) -> Result<Vec<u8>, Error> {
    if !hex.len().is_multiple_of(2) {
        return Err(Error::Key("odd-length hex string".to_owned()));
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let s = std::str::from_utf8(chunk).map_err(|_e| Error::Key("invalid hex".to_owned()))?;
        let byte = u8::from_str_radix(s, 16).map_err(|_e| Error::Key("invalid hex".to_owned()))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

/// Hex-encode bytes (workspace single source: the daemon id and public key
/// ARE this string, so the shape must not be re-derived here).
fn hex_encode(data: &[u8]) -> String {
    shadow_protocol::hashing::hex_lower(data)
}

#[cfg(test)]
mod hex_tests {
    use super::hex_decode;

    #[test]
    fn test_hex_decode() {
        let bytes = hex_decode("deadbeef").expect("valid hex");
        assert_eq!(bytes, vec![0xde, 0xad, 0xbe, 0xef]);
    }

    #[test]
    fn test_hex_decode_odd_length() {
        hex_decode("abc").unwrap_err();
    }

    #[test]
    fn test_hex_decode_invalid_chars() {
        hex_decode("zz").unwrap_err();
    }
}

// The key-permission tests assert POSIX mode bits (`0o600` on a generated
// key, rejection of a world-readable one). Windows has no mode bits, and the
// behaviour they pin (unix permission enforcement) does not exist there, so
// the module is gated rather than rewritten.
#[cfg(all(test, unix))]
#[path = "tests/key_tests.rs"]
mod tests;
