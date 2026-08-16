//! Credential resolution and secret storage (contract 004 / REQ-SHADOW-021).
//!
//! Resolution order is fixed: **env var → auth file → keyring**. The resolver
//! never logs or persists the plaintext key; [`Secret`] redacts on `Debug`/`Display`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

/// Reads an environment variable by name (injectable for hermetic tests).
pub type EnvReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The default env reader backed by the process environment.
#[must_use]
pub fn system_env_reader() -> EnvReader {
    Arc::new(|var| std::env::var(var).ok())
}

/// A credential value that refuses to leak itself through `Debug`/`Display`.
///
/// # Security
///
/// `Debug` renders a fixed marker; the underlying value is only reachable via
/// the explicit [`Self::expose`] accessor, which callers must treat as secret.
#[derive(Clone)]
pub struct Secret(Arc<str>);

impl Secret {
    /// Wraps a raw secret value.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(Arc::from(value))
    }

    /// Returns the raw secret. Callers must not log or persist this value.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(redacted)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(redacted)")
    }
}

/// Errors produced while resolving or storing credentials.
#[derive(Debug, Error)]
pub enum CredentialError {
    /// No credential found in any configured source.
    #[error("no credential for {service}::{account} (env {var:?}, auth file, keyring)")]
    NotFound {
        service: String,
        account: String,
        var: String,
    },
    /// The auth file could not be read or parsed.
    #[error("auth file {path} unreadable: {source}")]
    AuthFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The auth file is present but lacks the expected key.
    #[error("auth file {path} lacks `api_key`")]
    AuthFileMissingKey { path: PathBuf },
    /// A keyring backend reported an error.
    #[error("keyring error: {0}")]
    Keyring(String),
    /// No OS keyring backend is compiled in.
    #[error("keyring backend not compiled in (enable the `keyring` feature)")]
    KeyringUnavailable,
    /// The store is read-only: `set` is not supported (env vars and auth files
    /// are user-managed, never written by shadow). Previously this silently
    /// returned `Ok(())`, hiding a no-op write (contract 045).
    #[error("{store} does not support writing credentials")]
    Unsupported { store: &'static str },
}

/// A place that can store and retrieve secrets (env / file / OS keyring).
pub trait SecretStore: Send + Sync + fmt::Debug {
    /// Retrieves the secret for `account` under this store, if any.
    fn get(&self, account: &str) -> Result<Option<Secret>, CredentialError>;
    /// Stores `secret` for `account`.
    fn set(&self, account: &str, secret: &Secret) -> Result<(), CredentialError>;
}

/// Reads an API key from an environment variable.
pub struct EnvCredential {
    /// Environment variable name, e.g. `DEEPSEEK_API_KEY`.
    pub var: String,
    reader: EnvReader,
}

impl fmt::Debug for EnvCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvCredential")
            .field("var", &self.var)
            .finish_non_exhaustive()
    }
}

impl EnvCredential {
    /// Creates a store reading from the process environment.
    #[must_use]
    pub fn system(var: impl Into<String>) -> Self {
        Self {
            var: var.into(),
            reader: system_env_reader(),
        }
    }

    /// Creates a store backed by an injected reader (hermetic tests).
    #[must_use]
    pub fn with_reader(var: impl Into<String>, reader: EnvReader) -> Self {
        Self {
            var: var.into(),
            reader,
        }
    }
}

impl SecretStore for EnvCredential {
    fn get(&self, _account: &str) -> Result<Option<Secret>, CredentialError> {
        // A whitespace-only value is not a configured key: `DEEPSEEK_API_KEY="  "`
        // must not mask a valid auth-file key behind a 401 (contract 052).
        Ok((self.reader)(&self.var)
            .filter(|v| !v.trim().is_empty())
            .map(Secret::new))
    }

    fn set(&self, _account: &str, _secret: &Secret) -> Result<(), CredentialError> {
        // Environment variables are injected by the caller, never written by
        // shadow: a write is an explicit error, not a silent no-op (contract
        // 045).
        Err(CredentialError::Unsupported { store: "env" })
    }
}

/// Reads an API key from an auth file.
///
/// The file is TOML and must contain a top-level `api_key` string.
#[derive(Debug, Clone)]
pub struct AuthFileStore {
    pub path: PathBuf,
}

impl AuthFileStore {
    /// Creates a store rooted at `path`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl SecretStore for AuthFileStore {
    fn get(&self, _account: &str) -> Result<Option<Secret>, CredentialError> {
        if !self.path.exists() {
            return Ok(None);
        }
        let text =
            std::fs::read_to_string(&self.path).map_err(|source| CredentialError::AuthFile {
                path: self.path.clone(),
                source,
            })?;
        let table: toml::Table = text.parse().map_err(|source| CredentialError::AuthFile {
            path: self.path.clone(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, source),
        })?;
        // A present auth file that lacks the expected key is a configuration
        // error, not an absence: it must surface at startup instead of being
        // silently masked by an env fallback (contract 036). An empty / blank
        // `api_key` is treated as absent so resolution falls through to the
        // next source instead of sending an empty Bearer token (contract 052).
        match table.get("api_key") {
            Some(toml::Value::String(key)) if !key.trim().is_empty() => {
                Ok(Some(Secret::new(key.clone())))
            }
            Some(toml::Value::String(_)) => Ok(None),
            Some(_) => Err(CredentialError::AuthFile {
                path: self.path.clone(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "`api_key` must be a string",
                ),
            }),
            None => Err(CredentialError::AuthFileMissingKey {
                path: self.path.clone(),
            }),
        }
    }

    fn set(&self, _account: &str, _secret: &Secret) -> Result<(), CredentialError> {
        // Auth files are user-managed; shadow only reads them. A write is an
        // explicit error, not a silent no-op (contract 045).
        Err(CredentialError::Unsupported { store: "auth_file" })
    }
}

/// OS keyring-backed secret storage (feature `keyring`).
///
/// Not compiled into the default build; enable with `--features keyring` on
/// production binaries.
#[cfg(feature = "keyring")]
#[derive(Debug, Clone)]
pub struct KeyringStore {
    service: String,
}

#[cfg(feature = "keyring")]
impl KeyringStore {
    /// Creates a store bound to the given keyring `service` name.
    #[must_use]
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }
}

#[cfg(feature = "keyring")]
impl SecretStore for KeyringStore {
    fn get(&self, account: &str) -> Result<Option<Secret>, CredentialError> {
        let entry = keyring::Entry::new(&self.service, account)
            .map_err(|e| CredentialError::Keyring(e.to_string()))?;
        match entry.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(CredentialError::Keyring(e.to_string())),
        }
    }

    fn set(&self, account: &str, secret: &Secret) -> Result<(), CredentialError> {
        let entry = keyring::Entry::new(&self.service, account)
            .map_err(|e| CredentialError::Keyring(e.to_string()))?;
        entry
            .set_password(secret.expose())
            .map_err(|e| CredentialError::Keyring(e.to_string()))
    }
}

/// Resolves provider credentials through the fixed precedence chain.
#[derive(Clone)]
pub struct CredentialResolver {
    /// Primary environment variable name, e.g. `DEEPSEEK_API_KEY`.
    pub env_var: String,
    /// Optional auth file consulted after the environment.
    pub auth_file: Option<PathBuf>,
    /// Keyring service and account names (used when a keyring store is set).
    pub keyring_service: String,
    /// Keyring account, e.g. `deepseek-api-key`.
    pub keyring_account: String,
    env_reader: EnvReader,
    keyring_store: Option<Arc<dyn SecretStore>>,
}

impl fmt::Debug for CredentialResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialResolver")
            .field("env_var", &self.env_var)
            .field("auth_file", &self.auth_file)
            .field("keyring_service", &self.keyring_service)
            .field("keyring_account", &self.keyring_account)
            .finish_non_exhaustive()
    }
}

impl CredentialResolver {
    /// Builds a resolver from an env var name and optional auth file.
    #[must_use]
    pub fn new(env_var: impl Into<String>, auth_file: Option<PathBuf>) -> Self {
        Self {
            env_var: env_var.into(),
            auth_file,
            keyring_service: "shadow".to_owned(),
            keyring_account: "api-key".to_owned(),
            env_reader: system_env_reader(),
            keyring_store: None,
        }
    }

    /// Installs an injected env reader (hermetic tests).
    #[must_use]
    pub fn with_env_reader(mut self, reader: EnvReader) -> Self {
        self.env_reader = reader;
        self
    }

    /// Installs an OS-keyring-backed store (used by the CLI when the `keyring`
    /// feature is enabled).
    #[must_use]
    pub fn with_keyring(mut self, store: Arc<dyn SecretStore>) -> Self {
        self.keyring_store = Some(store);
        self
    }

    /// Resolves the API key: env → auth file → keyring.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError::NotFound`] when no source holds the key.
    pub fn resolve(&self) -> Result<Secret, CredentialError> {
        if let Some(secret) = self.resolve_env()? {
            return Ok(secret);
        }
        if let Some(secret) = self.resolve_auth_file()? {
            return Ok(secret);
        }
        if let Some(secret) = self.resolve_keyring()? {
            return Ok(secret);
        }
        Err(CredentialError::NotFound {
            service: self.keyring_service.clone(),
            account: self.keyring_account.clone(),
            var: self.env_var.clone(),
        })
    }

    /// Resolves from the environment variable.
    pub fn resolve_env(&self) -> Result<Option<Secret>, CredentialError> {
        EnvCredential {
            var: self.env_var.clone(),
            reader: Arc::clone(&self.env_reader),
        }
        .get(&self.keyring_account)
    }

    /// Resolves from the auth file.
    pub fn resolve_auth_file(&self) -> Result<Option<Secret>, CredentialError> {
        match &self.auth_file {
            Some(path) => AuthFileStore::new(path).get(&self.keyring_account),
            None => Ok(None),
        }
    }

    /// Resolves from the keyring store, if installed.
    pub fn resolve_keyring(&self) -> Result<Option<Secret>, CredentialError> {
        match &self.keyring_store {
            Some(store) => store.get(&self.keyring_account),
            None => Ok(None),
        }
    }

    /// True when a keyring-backed store is installed.
    #[must_use]
    pub fn has_keyring(&self) -> bool {
        self.keyring_store.is_some()
    }

    /// The auth file path, if any.
    #[must_use]
    pub fn auth_file_path(&self) -> Option<&Path> {
        self.auth_file.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::{AuthFileStore, CredentialResolver, EnvCredential, Secret, SecretStore};

    /// In-memory secret store used to model a keyring slot in hermetic tests.
    #[derive(Debug, Default)]
    pub struct MemoryStore {
        inner: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
    }

    impl SecretStore for MemoryStore {
        fn get(&self, account: &str) -> Result<Option<Secret>, super::CredentialError> {
            let guard = self
                .inner
                .lock()
                .map_err(|e| super::CredentialError::Keyring(e.to_string()))?;
            Ok(guard.get(account).cloned().map(Secret::new))
        }

        fn set(&self, account: &str, secret: &Secret) -> Result<(), super::CredentialError> {
            let mut guard = self
                .inner
                .lock()
                .map_err(|e| super::CredentialError::Keyring(e.to_string()))?;
            guard.insert(account.to_owned(), secret.expose().to_owned());
            Ok(())
        }
    }

    /// An env reader backed by a static map.
    fn reader_for(entries: &[(&str, &str)]) -> super::EnvReader {
        let map = entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<std::collections::HashMap<_, _>>();
        Arc::new(move |var| map.get(var).cloned())
    }

    /// Writes a unique temp auth file and returns a guard that removes it.
    fn temp_auth(content: &str) -> (PathBuf, TempFileGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("shadow-cred-tests-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir creates");
        let path = dir.join(format!("auth-{n}.toml"));
        std::fs::write(&path, content).expect("auth file writes");
        (path.clone(), TempFileGuard { path })
    }

    /// Removes a temp file on drop.
    struct TempFileGuard {
        path: PathBuf,
    }

    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn test_secret_redacts_debug() {
        let secret = Secret::new("sk-super-secret".to_owned());
        assert!(!format!("{secret:?}").contains("super-secret"));
        assert_eq!(secret.expose(), "sk-super-secret");
    }

    #[test]
    fn test_env_source_reads_var() {
        let store = EnvCredential::with_reader(
            "SHADOW_TEST_ENV_SECRET",
            reader_for(&[("SHADOW_TEST_ENV_SECRET", "env-key")]),
        );
        let got = store.get("any").expect("env read succeeds");
        assert_eq!(got.expect("key present").expose(), "env-key");
    }

    #[test]
    fn test_auth_file_source() {
        let (path, _guard) = temp_auth("api_key = \"file-key\"\n");
        let store = AuthFileStore::new(&path);
        let got = store.get("any").expect("auth file reads");
        assert_eq!(got.expect("key present").expose(), "file-key");
    }

    #[test]
    fn test_auth_file_missing_key_errors() {
        let (path, _guard) = temp_auth("foo = 1\n");
        let store = AuthFileStore::new(&path);
        let err = store.get("any").expect_err("missing api_key errors");
        assert!(matches!(
            err,
            super::CredentialError::AuthFileMissingKey { .. }
        ));
    }

    #[test]
    fn test_auth_file_wrong_type_errors() {
        let (path, _guard) = temp_auth("api_key = 123\n");
        let store = AuthFileStore::new(&path);
        let err = store.get("any").expect_err("non-string api_key errors");
        assert!(matches!(err, super::CredentialError::AuthFile { .. }));
    }

    #[test]
    fn test_auth_file_absent_falls_back_env() {
        // A nonexistent auth file is an absence, not an error: resolution
        // falls back to the environment (contract 036).
        let missing = std::env::temp_dir().join("shadow-cred-missing-absent.toml");
        let resolver = CredentialResolver::new("SHADOW_TEST_ABSENT", Some(missing))
            .with_env_reader(reader_for(&[("SHADOW_TEST_ABSENT", "from-env")]));
        let key = resolver.resolve().expect("resolves");
        assert_eq!(key.expose(), "from-env");
    }

    #[test]
    fn test_resolution_env_wins_over_file() {
        let (path, _guard) = temp_auth("api_key = \"from-file\"\n");
        let resolver = CredentialResolver::new("SHADOW_TEST_RESOLVE_ORDER", Some(path))
            .with_env_reader(reader_for(&[("SHADOW_TEST_RESOLVE_ORDER", "from-env")]));
        let key = resolver.resolve().expect("resolves");
        assert_eq!(key.expose(), "from-env");
    }

    #[test]
    fn test_resolution_file_when_env_absent() {
        let (path, _guard) = temp_auth("api_key = \"from-file\"\n");
        let resolver = CredentialResolver::new("SHADOW_TEST_FILE_ONLY", Some(path))
            .with_env_reader(reader_for(&[]));
        let key = resolver.resolve().expect("resolves");
        assert_eq!(key.expose(), "from-file");
    }

    #[test]
    fn test_resolution_keyring_last() {
        let store = Arc::new(MemoryStore::default());
        store
            .set("api-key", &Secret::new("from-keyring".to_owned()))
            .expect("memory store sets");
        let resolver = CredentialResolver::new("SHADOW_TEST_KEYRING_LAST", None)
            .with_env_reader(reader_for(&[]))
            .with_keyring(store);
        assert!(resolver.has_keyring());
        let key = resolver.resolve().expect("resolves");
        assert_eq!(key.expose(), "from-keyring");
    }

    #[test]
    fn test_not_found_error() {
        let resolver =
            CredentialResolver::new("SHADOW_TEST_MISSING", None).with_env_reader(reader_for(&[]));
        let err = resolver.resolve().expect_err("missing key errors");
        assert!(format!("{err}").contains("SHADOW_TEST_MISSING"));
    }
    #[test]
    fn test_credential_resolution_order() {
        // All three sources present: env wins, then file, then keyring.
        let (path, _guard) = temp_auth("api_key = \"from-file\"\n");
        let store = Arc::new(MemoryStore::default());
        store
            .set("api-key", &Secret::new("from-keyring".to_owned()))
            .expect("memory store sets");
        let resolver = CredentialResolver::new("SHADOW_TEST_ORDER", Some(path.clone()))
            .with_env_reader(reader_for(&[("SHADOW_TEST_ORDER", "from-env")]))
            .with_keyring(Arc::clone(&store) as Arc<dyn SecretStore>);
        assert_eq!(resolver.resolve().expect("resolves").expose(), "from-env");

        let resolver_no_env = CredentialResolver::new("SHADOW_TEST_ORDER", Some(path.clone()))
            .with_env_reader(reader_for(&[]))
            .with_keyring(Arc::clone(&store) as Arc<dyn SecretStore>);
        assert_eq!(
            resolver_no_env.resolve().expect("resolves").expose(),
            "from-file"
        );

        let resolver_file_only = CredentialResolver::new("SHADOW_TEST_ORDER", None)
            .with_env_reader(reader_for(&[]))
            .with_keyring(Arc::clone(&store) as Arc<dyn SecretStore>);
        assert_eq!(
            resolver_file_only.resolve().expect("resolves").expose(),
            "from-keyring"
        );
    }

    #[test]
    fn test_credential_not_in_logs() {
        // A resolved key never appears in Debug output of the resolver or the secret.
        let resolver = CredentialResolver::new("SHADOW_TEST_NOT_LOGGED", None)
            .with_env_reader(reader_for(&[("SHADOW_TEST_NOT_LOGGED", "sk-top-secret")]));
        let secret = resolver.resolve().expect("resolves");
        let rendered = format!("{secret:?}|{secret}|{resolver:?}");
        assert!(!rendered.contains("sk-top-secret"));
        assert!(rendered.contains("Secret(redacted)"));
    }

    #[test]
    fn test_env_file_store_set_returns_explicit_error() {
        // Env and auth-file stores are read-only: `set` must return an
        // explicit unsupported error, never a silent `Ok(())` that hides a
        // no-op write (contract 045).
        let env = super::EnvCredential::with_reader("SHADOW_TEST_SET_ENV", reader_for(&[]));
        let err = env
            .set("acct", &super::Secret::new("k".to_owned()))
            .expect_err("env set is unsupported");
        assert!(matches!(
            err,
            super::CredentialError::Unsupported { store: "env" }
        ));

        let file = super::AuthFileStore::new("/tmp/shadow-set-never-written.toml");
        let err = file
            .set("acct", &super::Secret::new("k".to_owned()))
            .expect_err("auth-file set is unsupported");
        assert!(matches!(
            err,
            super::CredentialError::Unsupported { store: "auth_file" }
        ));
    }

    #[test]
    fn test_env_whitespace_key_falls_through() {
        // A whitespace-only env value is not a configured key: it must not
        // mask a valid auth-file key (contract 052).
        let (path, _guard) = temp_auth("api_key = \"from-file\"\n");
        let resolver = CredentialResolver::new("SHADOW_TEST_WHITESPACE", Some(path.clone()))
            .with_env_reader(reader_for(&[("SHADOW_TEST_WHITESPACE", "   ")]));
        let key = resolver.resolve().expect("resolves");
        assert_eq!(
            key.expose(),
            "from-file",
            "the blank env value falls through to the auth file"
        );
        // A truly absent env var behaves the same.
        let resolver = CredentialResolver::new("SHADOW_TEST_ABSENT_BLANK", Some(path))
            .with_env_reader(reader_for(&[]));
        assert_eq!(resolver.resolve().expect("resolves").expose(), "from-file");
    }

    #[test]
    fn test_auth_file_blank_key_treated_absent() {
        // An empty/blank `api_key` in an auth file is treated as unconfigured
        // (falls through to the next source) instead of sending an empty
        // Bearer token (contract 052).
        let (path, _guard) = temp_auth("api_key = \"  \"\n");
        let store = AuthFileStore::new(&path);
        assert!(
            store
                .get("any")
                .expect("blank key reads as absent")
                .is_none(),
            "a blank api_key is absent, not a usable credential"
        );
        let (empty_path, _guard2) = temp_auth("api_key = \"\"\n");
        let store = AuthFileStore::new(&empty_path);
        assert!(
            store
                .get("any")
                .expect("empty key reads as absent")
                .is_none(),
            "an empty api_key is absent"
        );
    }
}
