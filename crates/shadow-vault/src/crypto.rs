//! KDF and AEAD primitives: single call sites for the whole crate.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

use crate::Scope;
use crate::error::VaultError;
use crate::format::Header;

/// Sanity bounds on header KDF parameters (the create-time baseline is
/// 19 MiB / 2 / 1). The header is cleartext and unauthenticated before
/// derivation, and argon2's own validation caps nothing above (`MAX_M_COST`
/// is `u32::MAX`): a corrupt or crafted header would otherwise command a
/// multi-GiB allocation abort or an effectively unbounded iteration count
/// before the passphrase is even authenticated. These caps leave generous
/// headroom over any plausible retune while keeping the failure a classified
/// [`VaultError::Corrupt`].
const MAX_KDF_M_KIB: u32 = 1_048_576; // 1 GiB
const MAX_KDF_T: u32 = 64;
const MAX_KDF_P: u32 = 64;

/// Derives the 256-bit key encryption key from the passphrase with Argon2id
/// (v0x13) under the header parameters, into a pinned, non-dumpable region.
/// This is also the single point where header KDF parameters meet Argon2's
/// domain validation.
///
/// The key lands directly in the region: deriving into a stack array and
/// copying afterwards would leave a second copy the caller has to remember to
/// clear.
///
/// # Errors
///
/// [`VaultError::Corrupt`] when the header parameters exceed the sanity
/// bounds; [`VaultError::Kdf`] when the parameters are outside Argon2's
/// domain or derivation itself fails; [`VaultError::Io`] when the region
/// cannot be mapped.
pub(crate) fn derive_kek(
    passphrase: &str,
    header: &Header,
) -> Result<crate::mem::SecretRegion, VaultError> {
    if header.kdf_m > MAX_KDF_M_KIB || header.kdf_t > MAX_KDF_T || header.kdf_p > MAX_KDF_P {
        return Err(VaultError::Corrupt("kdf params out of range"));
    }
    let params = Params::new(header.kdf_m, header.kdf_t, header.kdf_p, Some(32))
        .map_err(|err| VaultError::Kdf(format!("invalid header parameters: {err}")))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut kek = crate::mem::SecretRegion::new(32)?;
    argon
        .hash_password_into(passphrase.as_bytes(), &header.salt, kek.as_mut_slice())
        .map_err(|err| VaultError::Kdf(err.to_string()))?;
    Ok(kek)
}

/// The AEAD associated data: scope-bound and format-version-bound, so a
/// frame copied across scopes (or relabeled) fails authentication instead
/// of decrypting.
pub(crate) fn aad(scope: Scope) -> Vec<u8> {
    format!(
        "SHDWVAULT:{}:v{}",
        scope.label(),
        crate::format::FORMAT_VERSION
    )
    .into_bytes()
}

/// Encrypts `plaintext` under `kek` with the frame nonce and scope AAD.
///
/// # Errors
///
/// [`VaultError::Codec`] carrying the AEAD error on the practically
/// unreachable encryption failure (message over the AEAD size bound).
pub(crate) fn encrypt(
    kek: &[u8],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(kek));
    match cipher.encrypt(
        Nonce::from_slice(nonce),
        Payload {
            msg: plaintext,
            aad,
        },
    ) {
        Ok(ciphertext) => Ok(ciphertext),
        Err(err) => Err(VaultError::Codec(format!("aes-gcm encrypt: {err}"))),
    }
}

/// Decrypts the ciphertext domain under `kek`. Authentication failure is
/// deliberately one class: a wrong passphrase and a tampered ciphertext
/// domain are indistinguishable by GCM construction, and `aead::Error`
/// carries no detail to preserve — so the error is unified, not discarded
/// silently.
///
/// The plaintext comes back in a `Zeroizing` buffer: it is the whole entry
/// table, and the caller's only job with it is to parse and drop it.
///
/// # Errors
///
/// [`VaultError::Decrypt`] when the authentication tag does not verify.
pub(crate) fn decrypt(
    kek: &[u8],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(kek));
    match cipher.decrypt(
        Nonce::from_slice(nonce),
        Payload {
            msg: ciphertext,
            aad,
        },
    ) {
        Ok(plaintext) => Ok(Zeroizing::new(plaintext)),
        Err(_) => Err(VaultError::Decrypt),
    }
}
