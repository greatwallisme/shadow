//! Noise protocol handshake and registration protocol for the shadow daemon.
//!
//! The registration protocol runs inside a Noise-encrypted channel between the
//! shadow daemon client and the relay. All traffic the relay forwards between
//! browsers and shadow daemon clients is Noise-encrypted end-to-end; the relay
//! sees only ciphertext.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::key::DaemonIdentity;

/// Hex-encode bytes.
fn hex_encode_bytes(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 2);
    for byte in data {
        let _ = write!(s, "{byte:02x}");
    }
    s
}

/// Noise protocol parameters: XX pattern, Curve25519 DH, ChaChaPoly AEAD,
/// BLAKE2s hash. No pre-shared keys; both sides generate ephemeral keypairs.
const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

/// Registration request message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    /// Message type, always "register".
    pub r#type: String,
    /// 128-bit daemon ID (32 hex chars).
    pub id: String,
    /// Hex-encoded ed25519 public key (64 chars).
    pub public_key: String,
    /// Hex-encoded ed25519 signature over `id || public_key`.
    pub signature: String,
}

/// Registration response message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterResponse {
    /// Message type: "register_ok" or "register_reject".
    pub r#type: String,
    /// Human-readable detail (empty on success, reason on rejection).
    pub detail: String,
}

/// Client-to-relay control messages (inside the Noise channel).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
    /// Registration request.
    Register(RegisterRequest),
    /// Heartbeat.
    Heartbeat,
    /// Request to open a new browser tunnel.
    OpenTunnel {
        /// Unique tunnel ID.
        tunnel_id: String,
    },
}

/// Relay-to-client control messages (inside the Noise channel).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMessage {
    /// Registration accepted.
    RegisterOk,
    /// Registration rejected with reason.
    RegisterReject {
        /// Human-readable reason.
        reason: String,
    },
}

/// Build a registration request signed with the daemon identity.
#[must_use]
pub fn build_register_request(identity: &DaemonIdentity) -> RegisterRequest {
    let id = identity.id();
    let public_key = identity.public_key_hex();
    // Sign id || public_key (concatenated, no delimiter).
    let mut message = String::with_capacity(96);
    message.push_str(&id);
    message.push_str(&public_key);
    let signature = identity.sign(message.as_bytes());
    RegisterRequest {
        r#type: "register".to_owned(),
        id,
        public_key,
        signature: hex_encode_bytes(&signature),
    }
}

/// Verify a registration request's signature.
#[must_use]
pub fn verify_register_request(request: &RegisterRequest) -> bool {
    let Ok(public_key_bytes) = hex_decode_32(&request.public_key) else {
        return false;
    };
    let Ok(signature_bytes) = hex_decode_64(&request.signature) else {
        return false;
    };
    let mut message = String::with_capacity(96);
    message.push_str(&request.id);
    message.push_str(&request.public_key);
    DaemonIdentity::verify(&public_key_bytes, message.as_bytes(), &signature_bytes)
}

/// Validate registration request format (ID length, public key format) and
/// canonicalize the ID / public key to lowercase hex.
///
/// The relay routes browser lookups by a lowercased path ID and compares
/// the public key against a lowercased allow-list, so the registration must
/// be normalized here — before signature verification and routing — or a
/// mixed-case client becomes unreachable and its key never matches the list.
///
/// # Errors
///
/// Returns `Error::Protocol` when the format is invalid.
pub fn validate_register_request(request: &mut RegisterRequest) -> Result<(), Error> {
    if request.r#type != "register" {
        return Err(Error::Protocol(format!(
            "expected type 'register', got '{}'",
            request.r#type
        )));
    }
    if request.id.len() != 32 || !request.id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Protocol(format!(
            "invalid ID: expected 32 hex chars, got {} chars",
            request.id.len()
        )));
    }
    // Canonicalize the ID and public key to lowercase: the relay routes
    // browser lookups by a lowercased path ID, so a mixed-case registration
    // must not create a routing key the browser can never hit.
    request.id = request.id.to_ascii_lowercase();
    request.public_key = request.public_key.to_ascii_lowercase();
    if request.public_key.len() != 64 || !request.public_key.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err(Error::Protocol(format!(
            "invalid public_key: expected 64 hex chars, got {} chars",
            request.public_key.len()
        )));
    }
    if request.signature.len() != 128 || !request.signature.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Protocol(format!(
            "invalid signature: expected 128 hex chars, got {} chars",
            request.signature.len()
        )));
    }
    Ok(())
}

/// The Noise handshake state for the initiator (shadow daemon client).
pub struct NoiseInitiator {
    state: snow::HandshakeState,
}

impl std::fmt::Debug for NoiseInitiator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NoiseInitiator(..)")
    }
}

impl NoiseInitiator {
    /// Create a new Noise initiator.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the Noise parameters are invalid.
    pub fn new() -> Result<Self, Error> {
        let builder: snow::Builder<'_> = snow::Builder::new(
            NOISE_PARAMS
                .parse()
                .map_err(|e: snow::Error| Error::Protocol(format!("invalid Noise params: {e}")))?,
        );
        let keypair = builder
            .generate_keypair()
            .map_err(|e| Error::Protocol(format!("Noise ephemeral keypair failed: {e}")))?;
        let state = builder
            .local_private_key(&keypair.private)
            .map_err(|e| Error::Protocol(format!("Noise local key set failed: {e}")))?
            .build_initiator()
            .map_err(|e| Error::Protocol(format!("Noise initiator init failed: {e}")))?;
        Ok(Self { state })
    }

    /// Write the first handshake message (`-> e`).
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the write fails.
    pub fn write_message(&mut self, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        self.state
            .write_message(payload, out)
            .map_err(|e| Error::Protocol(format!("Noise write failed: {e}")))
    }

    /// Read a handshake message from the responder.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the read fails.
    pub fn read_message(&mut self, data: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        self.state
            .read_message(data, out)
            .map_err(|e| Error::Protocol(format!("Noise read failed: {e}")))
    }

    /// Whether the handshake is complete.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// Transition into the transport mode after handshake completion.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the handshake is not complete.
    pub fn into_transport(self) -> Result<NoiseTransport, Error> {
        if !self.state.is_handshake_finished() {
            return Err(Error::Protocol(
                "handshake not complete, cannot enter transport mode".to_owned(),
            ));
        }
        let transport = self
            .state
            .into_transport_mode()
            .map_err(|e| Error::Protocol(format!("Noise transport transition failed: {e}")))?;
        Ok(NoiseTransport { state: transport })
    }
}

/// The Noise handshake state for the responder (relay).
pub struct NoiseResponder {
    state: snow::HandshakeState,
}

impl std::fmt::Debug for NoiseResponder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NoiseResponder(..)")
    }
}

impl NoiseResponder {
    /// Create a new Noise responder.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the Noise parameters are invalid.
    pub fn new() -> Result<Self, Error> {
        let builder: snow::Builder<'_> = snow::Builder::new(
            NOISE_PARAMS
                .parse()
                .map_err(|e: snow::Error| Error::Protocol(format!("invalid Noise params: {e}")))?,
        );
        let keypair = builder
            .generate_keypair()
            .map_err(|e| Error::Protocol(format!("Noise ephemeral keypair failed: {e}")))?;
        let state = builder
            .local_private_key(&keypair.private)
            .map_err(|e| Error::Protocol(format!("Noise local key set failed: {e}")))?
            .build_responder()
            .map_err(|e| Error::Protocol(format!("Noise responder init failed: {e}")))?;
        Ok(Self { state })
    }

    /// Read a handshake message from the initiator.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the read fails.
    pub fn read_message(&mut self, data: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        self.state
            .read_message(data, out)
            .map_err(|e| Error::Protocol(format!("Noise read failed: {e}")))
    }

    /// Write a handshake message to the initiator.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the write fails.
    pub fn write_message(&mut self, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        self.state
            .write_message(payload, out)
            .map_err(|e| Error::Protocol(format!("Noise write failed: {e}")))
    }

    /// Whether the handshake is complete.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// Transition into the transport mode after handshake completion.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when the handshake is not complete.
    pub fn into_transport(self) -> Result<NoiseTransport, Error> {
        if !self.state.is_handshake_finished() {
            return Err(Error::Protocol(
                "handshake not complete, cannot enter transport mode".to_owned(),
            ));
        }
        let transport = self
            .state
            .into_transport_mode()
            .map_err(|e| Error::Protocol(format!("Noise transport transition failed: {e}")))?;
        Ok(NoiseTransport { state: transport })
    }
}

/// A Noise transport channel (post-handshake).
///
/// Wraps `snow::TransportState`; both the encrypt and decrypt paths take
/// `&mut self`, so sharing across tasks requires an external mutex
/// (e.g. `Arc<tokio::sync::Mutex<NoiseTransport>>`).
pub struct NoiseTransport {
    state: snow::TransportState,
}

impl std::fmt::Debug for NoiseTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NoiseTransport(..)")
    }
}

impl NoiseTransport {
    /// Encrypt a message.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when encryption fails.
    pub fn write_message(&mut self, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        self.state
            .write_message(payload, out)
            .map_err(|e| Error::Protocol(format!("Noise transport write failed: {e}")))
    }

    /// Decrypt a message.
    ///
    /// # Errors
    ///
    /// Returns `Error::Protocol` when decryption fails.
    pub fn read_message(&mut self, data: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        self.state
            .read_message(data, out)
            .map_err(|e| Error::Protocol(format!("Noise transport read failed: {e}")))
    }
}

/// Hex-encode bytes.
fn hex_decode_32(hex: &str) -> Result<[u8; 32], Error> {
    let bytes = hex_decode_vec(hex)?;
    if bytes.len() != 32 {
        return Err(Error::Protocol(format!(
            "expected 32 bytes from hex, got {}",
            bytes.len()
        )));
    }
    let mut result = [0u8; 32];
    result.copy_from_slice(&bytes);
    Ok(result)
}

/// Hex-decode a string into exactly 64 bytes.
fn hex_decode_64(hex: &str) -> Result<[u8; 64], Error> {
    let bytes = hex_decode_vec(hex)?;
    if bytes.len() != 64 {
        return Err(Error::Protocol(format!(
            "expected 64 bytes from hex, got {}",
            bytes.len()
        )));
    }
    let mut result = [0u8; 64];
    result.copy_from_slice(&bytes);
    Ok(result)
}

/// Hex-decode a string into a byte vector.
fn hex_decode_vec(hex: &str) -> Result<Vec<u8>, Error> {
    if !hex.len().is_multiple_of(2) {
        return Err(Error::Protocol("odd-length hex string".to_owned()));
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let s =
            std::str::from_utf8(chunk).map_err(|_e| Error::Protocol("invalid hex".to_owned()))?;
        let byte =
            u8::from_str_radix(s, 16).map_err(|_e| Error::Protocol("invalid hex".to_owned()))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "tests/protocol_tests.rs"]
mod tests;
