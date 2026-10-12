//! On-disk frame: fixed-width cleartext header + one AEAD ciphertext domain.

use crate::error::VaultError;
use rand::RngCore;
use rand::rngs::OsRng;

/// Frame magic. A file not starting with these bytes is not a vault file.
pub(crate) const MAGIC: &[u8; 9] = b"SHDWVAULT";
/// Frame format version. A mismatch is a hard corrupt error — no silent
/// migration; format changes ship as a new version with explicit upgrade.
pub(crate) const FORMAT_VERSION: u32 = 1;
/// magic(9) + version(4) + kdf params(3x4) + salt(16) + nonce(12).
pub(crate) const HEADER_LEN: usize = 53;
/// AES-GCM authentication tag length appended to the ciphertext.
pub(crate) const TAG_LEN: usize = 16;
/// Argon2id salt length.
pub(crate) const SALT_LEN: usize = 16;
/// AES-GCM nonce length (96-bit).
pub(crate) const NONCE_LEN: usize = 12;

/// OWASP Argon2id baseline (m=19 MiB, t=2, p=1): one derivation costs tens of
/// milliseconds — acceptable at unlock time, never on a per-request path.
/// These are the CREATE-time parameters; existing files keep the parameters
/// stored in their header so a future retune does not break old vaults.
pub(crate) const KDF_M_COST_KIB: u32 = 19_456;
pub(crate) const KDF_T_COST: u32 = 2;
pub(crate) const KDF_P_COST: u32 = 1;

/// The cleartext frame header: everything needed to attempt a derivation.
/// Salt and nonce are public values; the secrecy lives entirely in the
/// passphrase and the ciphertext domain.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    pub(crate) kdf_m: u32,
    pub(crate) kdf_t: u32,
    pub(crate) kdf_p: u32,
    pub(crate) salt: [u8; SALT_LEN],
    pub(crate) nonce: [u8; NONCE_LEN],
}

impl Header {
    /// A fresh header with baseline KDF parameters and random salt/nonce.
    ///
    /// # Panics
    ///
    /// Never: `fill_bytes` on `OsRng` panics only when the OS entropy source
    /// is broken, which is an unrecoverable system condition.
    pub(crate) fn generate() -> Self {
        let mut salt = [0_u8; SALT_LEN];
        let mut nonce = [0_u8; NONCE_LEN];
        // rand 0.8 `OsRng::fill_bytes` panics on entropy-source failure; that
        // is an unrecoverable OS condition, not a handled error path.
        OsRng.fill_bytes(&mut salt);
        OsRng.fill_bytes(&mut nonce);
        Self {
            kdf_m: KDF_M_COST_KIB,
            kdf_t: KDF_T_COST,
            kdf_p: KDF_P_COST,
            salt,
            nonce,
        }
    }

    /// Appends the encoded header to `out`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.kdf_m.to_le_bytes());
        out.extend_from_slice(&self.kdf_t.to_le_bytes());
        out.extend_from_slice(&self.kdf_p.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
    }

    /// Decodes a frame header from the file head. Lengths are pre-checked,
    /// so the reads below are in-bounds by construction; KDF parameter
    /// domain validation happens once in [`crate::crypto::derive_kek`],
    /// where [`argon2::Params`] owns the authoritative check.
    ///
    /// # Errors
    ///
    /// [`VaultError::Corrupt`] with a fixed label for truncated frames, bad
    /// magic, and unknown format versions.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, VaultError> {
        if bytes.len() < HEADER_LEN {
            return Err(VaultError::Corrupt("truncated"));
        }
        if &bytes[..9] != MAGIC {
            return Err(VaultError::Corrupt("magic"));
        }
        if read_u32(bytes, 9) != FORMAT_VERSION {
            return Err(VaultError::Corrupt("version"));
        }
        let header = Self {
            kdf_m: read_u32(bytes, 13),
            kdf_t: read_u32(bytes, 17),
            kdf_p: read_u32(bytes, 21),
            salt: read_array(bytes, 25),
            nonce: read_array(bytes, 41),
        };
        Ok(header)
    }
}

/// Assembles the full frame (header + ciphertext) for a single atomic write.
pub(crate) fn encode_frame(header: &Header, ciphertext: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    header.encode(&mut out);
    out.extend_from_slice(ciphertext);
    out
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn read_array<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    let mut out = [0_u8; N];
    out.copy_from_slice(&bytes[at..at + N]);
    out
}
