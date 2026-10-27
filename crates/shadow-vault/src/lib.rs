//! Passphrase-protected encrypted credential vault (REQ-SHADOW-040).
//!
//! One file per scope holds every entry inside a single AES-256-GCM
//! ciphertext domain — entry names never appear in cleartext. The key
//! encryption key is Argon2id-derived from the passphrase (parameters live
//! in the frame header) and exists only in process memory: a holder of the
//! vault file plus the entire shadow source recovers nothing without the
//! passphrase. The scope label rides the AEAD associated data, so moving a
//! file across scopes fails authentication instead of decrypting.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

use rand::RngCore;
use rand::rngs::OsRng;
use zeroize::{Zeroize, Zeroizing};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use crate::format::{Header, TAG_LEN};

mod crypto;
mod error;
mod flock;
mod format;

pub use error::VaultError;

/// Entry-name length cap: names live inside the ciphertext, so this is a
/// table-hygiene bound for the management faces, not a wire-format need.
const NAME_MAX_LEN: usize = 128;

/// Which vault file an operation addresses; doubles as the AEAD label.
/// The `Ord` order (User < Project) is the stable listing order for faces
/// that show both stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// The per-user vault next to the global configuration.
    User,
    /// The per-project vault under the project `.shadow` directory.
    Project,
}

impl Scope {
    /// The stable lowercase label used in AEAD binding and diagnostics.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }

    /// The scope for a lowercase label, or `None` for anything else.
    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "user" => Some(Self::User),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

/// A parsed `vault://<scope>/<name>` reference — the shadow.toml value shape
/// that names one vault entry. Parsing is whole-string and exact: near
/// misses (`vault://x` bare, `vault://user/` empty name, `xxvault://...`)
/// are not references, and a malformed reference-intent string fails at
/// resolution time with the raw text in the error instead of silently
/// degrading to an inline literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultReference {
    scope: Scope,
    name: String,
}

impl VaultReference {
    /// The reference URI scheme prefix.
    pub const SCHEME: &'static str = "vault://";

    /// Parses a whole-string reference into scope and name.
    ///
    /// The name rules match the entry-name rules enforced by
    /// [`VaultFile::set`], so a reference that parses here can only fail at
    /// resolution with not-found.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let raw = value.strip_prefix(Self::SCHEME)?;
        let (scope_label, name) = raw.split_once('/')?;
        let scope = Scope::from_label(scope_label)?;
        validate_name(name).ok()?;
        Some(Self {
            scope,
            name: name.to_owned(),
        })
    }

    /// Whether a config value declares reference intent: the trimmed value
    /// starts with the scheme. Reference intent that fails strict
    /// [`VaultReference::parse`] is a malformed reference, never an inline
    /// credential literal.
    #[must_use]
    pub fn is_reference_text(value: &str) -> bool {
        value.trim_start().starts_with(Self::SCHEME)
    }

    /// The scope the reference names.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The entry name the reference names.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for VaultReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}/{}", Self::SCHEME, self.scope.label(), self.name)
    }
}

/// One vault-reference resolver bridge: the closure shape every consumer
/// face adapts its own resolver trait into.
pub type SecretResolver<'a> = &'a dyn Fn(&VaultReference) -> Result<String, String>;

/// Resolves one configured value through the vault channel — the consumer
/// faces' single classification point (config/hooks/lua/mcp/serve/cli all
/// depend on this crate, so the dance lives here once). A non-reference
/// value passes through byte-identical; reference intent that fails strict
/// parsing is a classified malformed failure carrying the raw text, never a
/// silent inline-literal degradation; a well-formed reference resolves
/// through `resolver`, and a missing resolver is the classified no-source
/// failure. Error text carries the reference (a pointer) only, never a
/// resolved value.
///
/// # Errors
///
/// Classified messages for malformed reference intent, a missing resolver,
/// or the resolver's own refusal.
pub fn resolve_secret_text(
    value: &str,
    resolver: Option<SecretResolver<'_>>,
) -> Result<String, String> {
    if !VaultReference::is_reference_text(value) {
        return Ok(value.to_owned());
    }
    let reference = VaultReference::parse(value.trim())
        .ok_or_else(|| format!("malformed vault reference `{value}`"))?;
    let resolve = resolver.ok_or_else(|| {
        format!("vault reference `{reference}` cannot be resolved: no vault source installed")
    })?;
    resolve(&reference)
}

/// Metadata for one entry: name and serialized value length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMeta {
    /// The entry name.
    pub name: String,
    /// The value length in bytes.
    pub len: usize,
}

/// A vault file handle. `open` parses the frame header only; the store
/// stays locked until `unlock` succeeds. The KEK and the decrypted entry
/// table live in process memory only and are zeroized on `lock` and `Drop`.
pub struct VaultFile {
    path: PathBuf,
    scope: Scope,
    header: Header,
    ciphertext: Vec<u8>,
    kek: Option<Zeroizing<[u8; 32]>>,
    entries: Option<BTreeMap<String, String>>,
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "header/kek/entries are secret-bearing; the debug face shows shape, never material"
)]
impl fmt::Debug for VaultFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Hand-written on purpose: a derived impl would render the KEK buffer.
        f.debug_struct("VaultFile")
            .field("path", &self.path)
            .field("scope", &self.scope.label())
            .field("locked", &self.kek.is_none())
            .field("ciphertext_len", &self.ciphertext.len())
            .finish()
    }
}

impl Drop for VaultFile {
    fn drop(&mut self) {
        self.lock();
    }
}

impl VaultFile {
    /// Opens an existing vault file and parses its frame header. The store
    /// stays locked until `unlock` succeeds.
    ///
    /// # Errors
    ///
    /// [`VaultError::Io`] on read failure; [`VaultError::Corrupt`] for a
    /// frame that is not a readable vault header.
    pub fn open(path: impl Into<PathBuf>, scope: Scope) -> Result<Self, VaultError> {
        let path = path.into();
        let bytes = fs::read(&path)?;
        if bytes.len() < format::HEADER_LEN + TAG_LEN {
            return Err(VaultError::Corrupt("truncated"));
        }
        let header = Header::decode(&bytes)?;
        let ciphertext = bytes[format::HEADER_LEN..].to_vec();
        Ok(Self {
            path,
            scope,
            header,
            ciphertext,
            kek: None,
            entries: None,
        })
    }

    /// Creates a fresh empty vault file at `path` (existing content is
    /// replaced), creating parent directories as needed, and returns it
    /// unlocked under `passphrase`.
    ///
    /// # Errors
    ///
    /// [`VaultError::Kdf`] on derivation failure; [`VaultError::Io`] on
    /// directory creation or persist failure.
    pub fn create(
        path: impl Into<PathBuf>,
        scope: Scope,
        passphrase: &str,
    ) -> Result<Self, VaultError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let header = Header::generate();
        let kek = crypto::derive_kek(passphrase, &header)?;
        let mut vault = Self {
            path,
            scope,
            header,
            ciphertext: Vec::new(),
            kek: Some(kek),
            entries: Some(BTreeMap::new()),
        };
        vault.persist()?;
        Ok(vault)
    }

    /// Derives the KEK from `passphrase` and decrypts the entry table.
    /// Idempotent on an already-unlocked store.
    ///
    /// # Errors
    ///
    /// [`VaultError::Decrypt`] on a wrong passphrase or a tampered file.
    pub fn unlock(&mut self, passphrase: &str) -> Result<(), VaultError> {
        if self.kek.is_some() {
            return Ok(());
        }
        let kek = crypto::derive_kek(passphrase, &self.header)?;
        let mut plaintext = crypto::decrypt(
            &kek,
            &self.header.nonce,
            &crypto::aad(self.scope),
            &self.ciphertext,
        )?;
        let parsed = serde_json::from_slice::<BTreeMap<String, String>>(&plaintext)
            .map_err(|e| VaultError::Codec(e.to_string()));
        plaintext.zeroize();
        let entries = parsed?;
        self.kek = Some(kek);
        self.entries = Some(entries);
        Ok(())
    }

    /// Drops the KEK and the decrypted entry table, zeroizing both.
    pub fn lock(&mut self) {
        if let Some(mut entries) = self.entries.take() {
            for value in entries.values_mut() {
                value.zeroize();
            }
        }
        self.kek = None; // The Zeroizing drop zeroes the key material.
    }

    /// Whether the store is currently unlocked.
    #[must_use]
    pub fn is_unlocked(&self) -> bool {
        self.kek.is_some()
    }

    /// The scope this handle was opened with.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The vault file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns a private copy of one entry value.
    ///
    /// # Errors
    ///
    /// [`VaultError::Locked`] when locked; [`VaultError::NotFound`] when no
    /// entry carries `name`.
    pub fn get(&self, name: &str) -> Result<Zeroizing<String>, VaultError> {
        validate_name(name)?;
        let entries = self.entries.as_ref().ok_or(VaultError::Locked)?;
        let value = entries
            .get(name)
            .ok_or_else(|| VaultError::NotFound(name.to_owned()))?;
        Ok(Zeroizing::new(value.clone()))
    }

    /// Inserts or overwrites one entry and persists the frame.
    ///
    /// # Errors
    ///
    /// [`VaultError::Locked`] when locked; [`VaultError::InvalidName`] for a
    /// rule-violating name; [`VaultError::Io`] on persist failure.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), VaultError> {
        validate_name(name)?;
        match self.entries.as_mut() {
            None => Err(VaultError::Locked),
            Some(entries) => {
                entries.insert(name.to_owned(), value.to_owned());
                self.persist()
            }
        }
    }

    /// Removes one entry and persists the frame.
    ///
    /// # Errors
    ///
    /// [`VaultError::Locked`] when locked; [`VaultError::NotFound`] when no
    /// entry carries `name`; [`VaultError::Io`] on persist failure.
    pub fn remove(&mut self, name: &str) -> Result<(), VaultError> {
        validate_name(name)?;
        match self.entries.as_mut() {
            None => Err(VaultError::Locked),
            Some(entries) => {
                if entries.remove(name).is_none() {
                    return Err(VaultError::NotFound(name.to_owned()));
                }
                self.persist()
            }
        }
    }

    /// Metadata for every entry, sorted by name.
    ///
    /// # Errors
    ///
    /// [`VaultError::Locked`] when locked.
    pub fn list(&self) -> Result<Vec<EntryMeta>, VaultError> {
        let entries = self.entries.as_ref().ok_or(VaultError::Locked)?;
        Ok(entries
            .iter()
            .map(|(name, value)| EntryMeta {
                name: name.clone(),
                len: value.len(),
            })
            .collect())
    }

    /// Re-derives under `new_passphrase` with a fresh salt and re-encrypts
    /// the whole store; the old passphrase stops working on success.
    ///
    /// # Errors
    ///
    /// [`VaultError::Locked`] when locked; [`VaultError::Kdf`] on derivation
    /// failure; [`VaultError::Io`] on persist failure.
    pub fn passwd(&mut self, new_passphrase: &str) -> Result<(), VaultError> {
        if self.kek.is_none() {
            return Err(VaultError::Locked);
        }
        let header = Header::generate();
        let kek = crypto::derive_kek(new_passphrase, &header)?;
        self.header = header;
        self.kek = Some(kek);
        self.persist()
    }

    /// One-writer frame rewrite: fresh nonce (the key persists across
    /// set/remove, so nonce reuse is the one unforgivable GCM hazard),
    /// directory flock, 0600 temp file, fsync, atomic rename.
    fn persist(&mut self) -> Result<(), VaultError> {
        let kek = self.kek.as_ref().ok_or(VaultError::Locked)?;
        let entries = self.entries.as_ref().ok_or(VaultError::Locked)?;
        let mut header = self.header;
        OsRng.fill_bytes(&mut header.nonce);
        let plaintext =
            serde_json::to_vec(entries).map_err(|e| VaultError::Codec(e.to_string()))?;
        let ciphertext = crypto::encrypt(kek, &header.nonce, &crypto::aad(self.scope), &plaintext)?;
        self.header = header;
        // Keep the in-memory frame in sync with the written one: a
        // same-handle lock→unlock cycle decrypts THIS buffer, not a fresh read.
        self.ciphertext = ciphertext;
        let frame = format::encode_frame(&self.header, &self.ciphertext);
        write_atomically(&self.path, &frame)?;
        Ok(())
    }
}

/// Temp-file + rename frame swap, directory-locked. The temp file carries
/// 0600 before any byte is written, and the rename carries those
/// permissions onto the final path.
fn write_atomically(path: &Path, frame: &[u8]) -> Result<(), VaultError> {
    let name = path.file_name().ok_or_else(|| {
        VaultError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "vault path has no file name",
        ))
    })?;
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            VaultError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "vault path has no parent directory",
            ))
        })?;
    // Held across the swap section only: the lock's job is torn or
    // interleaved frame writes, not lost-update prevention (whole-file
    // rewrite is last-writer-wins by design).
    let lock = flock::DirLock::acquire(dir)?;
    let tmp = dir.join(format!(
        ".{}{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let outcome = write_tmp_file(&tmp, frame)
        .and_then(|()| fs::rename(&tmp, path))
        // The rename's own durability: without a directory fsync a crash
        // after the reported success can roll back to the previous frame.
        .and_then(|()| lock.sync());
    if outcome.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    outcome.map_err(VaultError::from)
}

fn write_tmp_file(tmp: &Path, frame: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // The 0600 mode rides the creation itself: a post-create chmod would
    // leave a umask-permissions window between create and chmod.
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(tmp)?;
    file.write_all(frame)?;
    file.sync_all()?;
    Ok(())
}

fn validate_name(name: &str) -> Result<(), VaultError> {
    // The scheme prefix is refused outright: an entry literally named
    // `vault://…` would be unreachable through any reference face (the
    // reference parser claims that shape first), so allowing it would only
    // plant a dead entry.
    if name.is_empty()
        || name.len() > NAME_MAX_LEN
        || name.trim() != name
        || name.chars().any(char::is_control)
        || name.starts_with(VaultReference::SCHEME)
    {
        return Err(VaultError::InvalidName(name.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// A RAII cleanup guard for test fixture directories: the directory (vault
    /// file and any sibling) is removed when the guard drops, so a test run
    /// leaves nothing under the system temp dir.
    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_dir(tag: &str) -> (PathBuf, TempDirGuard) {
        let dir = std::env::temp_dir().join(format!("shadow-vault-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("test dir creation");
        let guard = TempDirGuard(dir.clone());
        (dir, guard)
    }

    fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
        if needle.is_empty() {
            return true;
        }
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn test_vault_roundtrip_set_get() {
        let (dir, _guard) = test_dir("roundtrip");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("db-password", "s3cret-value").expect("set");
        drop(vault);

        let mut reopened = VaultFile::open(&path, Scope::User).expect("open");
        assert!(!reopened.is_unlocked());
        reopened.unlock("pass-alpha").expect("unlock");
        assert_eq!(
            reopened.get("db-password").expect("get").as_str(),
            "s3cret-value"
        );
    }

    #[test]
    fn test_vault_ciphertext_hides_names_and_values() {
        let (dir, _guard) = test_dir("ciphertext");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("db-password", "s3cret-value").expect("set");
        drop(vault);

        let raw = fs::read(&path).expect("read raw frame");
        assert!(
            !bytes_contain(&raw, b"db-password"),
            "entry name leaked into the frame"
        );
        assert!(
            !bytes_contain(&raw, b"s3cret-value"),
            "entry value leaked into the frame"
        );
    }

    #[test]
    fn test_vault_wrong_passphrase_rejected() {
        let (dir, _guard) = test_dir("wrongpass");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("k", "v").expect("set");
        drop(vault);

        let mut reopened = VaultFile::open(&path, Scope::User).expect("open");
        assert!(matches!(
            reopened.unlock("pass-beta"),
            Err(VaultError::Decrypt)
        ));
        assert!(!reopened.is_unlocked());
        assert!(matches!(reopened.list(), Err(VaultError::Locked)));
    }

    #[test]
    fn test_vault_corrupt_file_classified_reject() {
        let (dir, _guard) = test_dir("corrupt");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("db-password", "v").expect("set");
        drop(vault);
        let raw = fs::read(&path).expect("read raw frame");

        let mut bad_magic = raw.clone();
        bad_magic[0] ^= 0xFF;
        let truncated = raw[..30].to_vec();
        let mut tampered = raw.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;

        fs::write(dir.join("magic.enc"), &bad_magic).expect("write magic case");
        fs::write(dir.join("truncated.enc"), &truncated).expect("write truncated case");
        fs::write(dir.join("tampered.enc"), &tampered).expect("write tampered case");

        let magic_err = VaultFile::open(dir.join("magic.enc"), Scope::User).expect_err("magic");
        let trunc_err =
            VaultFile::open(dir.join("truncated.enc"), Scope::User).expect_err("truncated");
        let mut tamper_vault = VaultFile::open(dir.join("tampered.enc"), Scope::User)
            .expect("tampered header still opens");
        let tamper_err = tamper_vault
            .unlock("pass-alpha")
            .expect_err("tampered ciphertext");

        assert!(matches!(magic_err, VaultError::Corrupt("magic")));
        assert!(matches!(trunc_err, VaultError::Corrupt("truncated")));
        assert!(matches!(tamper_err, VaultError::Decrypt));
        for err_text in [
            magic_err.to_string(),
            trunc_err.to_string(),
            tamper_err.to_string(),
        ] {
            assert!(
                !err_text.contains("db-password"),
                "corrupt-file diagnostics must never name entries: {err_text}"
            );
        }
    }

    #[test]
    fn test_vault_aad_scope_binding_rejected() {
        let (dir, _guard) = test_dir("aadscope");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("k", "v").expect("set");
        drop(vault);

        let mut cross = VaultFile::open(&path, Scope::Project).expect("open as project scope");
        assert!(matches!(
            cross.unlock("pass-alpha"),
            Err(VaultError::Decrypt)
        ));
    }

    #[test]
    fn test_vault_atomic_write_and_permissions() {
        let (dir, _guard) = test_dir("atomic");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::Project, "pass-alpha").expect("create");
        vault.set("k", "v").expect("set");
        drop(vault);

        let mut names: Vec<String> = fs::read_dir(&dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["vault.enc".to_owned()],
            "temp file must not linger"
        );

        #[cfg(unix)]
        {
            let mode = fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "vault file must be 0600");
        }
    }

    #[test]
    fn test_vault_locked_operations_rejected() {
        let (dir, _guard) = test_dir("locked");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("k", "v").expect("set");
        vault.lock();
        assert!(!vault.is_unlocked());
        assert!(matches!(vault.get("k"), Err(VaultError::Locked)));
        assert!(matches!(vault.set("k2", "v2"), Err(VaultError::Locked)));
        assert!(matches!(vault.remove("k"), Err(VaultError::Locked)));
        assert!(matches!(vault.list(), Err(VaultError::Locked)));
        assert!(matches!(vault.passwd("pass-beta"), Err(VaultError::Locked)));

        // Re-unlock restores full access on the same handle.
        vault.unlock("pass-alpha").expect("re-unlock");
        assert_eq!(vault.get("k").expect("get after re-unlock").as_str(), "v");
    }

    #[test]
    fn test_vault_passwd_rotation_invalidates_old() {
        let (dir, _guard) = test_dir("passwd");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("k", "kept-value").expect("set");
        vault.passwd("pass-beta").expect("passwd");
        drop(vault);

        let mut with_new = VaultFile::open(&path, Scope::User).expect("open");
        with_new.unlock("pass-beta").expect("new passphrase opens");
        assert_eq!(with_new.get("k").expect("get").as_str(), "kept-value");
        drop(with_new);

        let mut with_old = VaultFile::open(&path, Scope::User).expect("open");
        assert!(matches!(
            with_old.unlock("pass-alpha"),
            Err(VaultError::Decrypt)
        ));
    }

    #[test]
    fn test_vault_reference_parse_exact_shapes() {
        let reference = VaultReference::parse("vault://user/db-password").expect("user ref");
        assert_eq!(reference.scope(), Scope::User);
        assert_eq!(reference.name(), "db-password");
        assert_eq!(reference.to_string(), "vault://user/db-password");

        let project = VaultReference::parse("vault://project/k").expect("project ref");
        assert_eq!(project.scope(), Scope::Project);

        // Whole-string exactness: near misses are not references.
        assert!(VaultReference::parse("vault://x").is_none(), "bare name");
        assert!(
            VaultReference::parse("vault://user/").is_none(),
            "empty name"
        );
        assert!(
            VaultReference::parse("xxvault://user/k").is_none(),
            "near prefix"
        );
        assert!(
            VaultReference::parse("vault://other/k").is_none(),
            "unknown scope"
        );
        assert!(
            VaultReference::parse("vault://user/ k").is_none(),
            "whitespace edge"
        );
        assert!(VaultReference::is_reference_text("  vault://user/k"));
        assert!(!VaultReference::is_reference_text("xxvault://user/k"));
    }

    #[test]
    fn test_vault_oversized_kdf_params_classified_not_aborted() {
        // A corrupt or crafted header (kdf_m = u32::MAX) must fail
        // classified at unlock — never a multi-GiB allocation abort.
        let (dir, _guard) = test_dir("kdfcap");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        vault.set("k", "v").expect("set");
        drop(vault);

        let mut raw = fs::read(&path).expect("read raw frame");
        // kdf_m spans bytes 13..17 of the frame header.
        raw[13..17].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(dir.join("huge.enc"), &raw).expect("write huge-params case");
        let mut huge =
            VaultFile::open(dir.join("huge.enc"), Scope::User).expect("header still decodes");
        let error = huge.unlock("pass-alpha").expect_err("insane params refuse");
        assert!(
            matches!(error, VaultError::Corrupt(_)),
            "classified as a corrupt frame, not an abort: {error}"
        );
    }

    #[test]
    fn test_vault_scheme_prefixed_entry_name_refused() {
        // An entry literally named `vault://…` would be unreachable through
        // every reference face, so `set` refuses it at the name gate.
        let (dir, _guard) = test_dir("schemename");
        let path = dir.join("vault.enc");
        let mut vault = VaultFile::create(&path, Scope::User, "pass-alpha").expect("create");
        assert!(matches!(
            vault.set("vault://user/kludge", "v"),
            Err(VaultError::InvalidName(_))
        ));
        assert!(
            VaultReference::parse("vault://user/vault://x").is_none(),
            "a reference cannot smuggle a scheme-prefixed name either"
        );
    }

    #[test]
    fn test_resolve_secret_text_single_classification_point() {
        let resolver = |reference: &VaultReference| -> Result<String, String> {
            match reference.to_string().as_str() {
                "vault://user/tok" => Ok("resolved".to_owned()),
                other => Err(format!("no entry {other}")),
            }
        };
        // A non-reference passes through byte-identical, resolver or not.
        assert_eq!(
            resolve_secret_text("plain-value", None).expect("passthrough"),
            "plain-value"
        );
        // Malformed reference intent names the raw text.
        let malformed = resolve_secret_text("vault://bad", Some(&resolver)).expect_err("malformed");
        assert!(malformed.contains("vault://bad"), "{malformed}");
        // A missing resolver is the classified no-source failure.
        let no_source = resolve_secret_text("vault://user/tok", None).expect_err("no source");
        assert!(
            no_source.contains("no vault source installed")
                && no_source.contains("vault://user/tok"),
            "{no_source}"
        );
        // The resolver's refusal passes through; success resolves.
        let refusal =
            resolve_secret_text("vault://user/missing", Some(&resolver)).expect_err("refusal");
        assert!(
            refusal.contains("no entry vault://user/missing"),
            "{refusal}"
        );
        assert_eq!(
            resolve_secret_text("vault://user/tok", Some(&resolver)).expect("resolves"),
            "resolved"
        );
    }
}
