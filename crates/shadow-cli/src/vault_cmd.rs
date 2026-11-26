//! The `shadow vault` management face: set/get/list/remove/passwd/run over
//! the user- and project-scoped encrypted credential stores, plus the
//! production [`VaultSource`] install the session assembly wires into the
//! config (REQ-SHADOW-040-CLI).
//!
//! Secrecy discipline: the passphrase and every entry value are read with
//! echo disabled, are never printed by any face here, and never reach a
//! shell argument (the `run` face injects values as child-process
//! environment variables only).

use std::collections::BTreeMap;
use std::io::BufRead;
use std::io::IsTerminal;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

#[cfg(windows)]
use windows_sys::Win32::System::Console::{
    ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};

use shadow_config::{VaultReference, VaultSource};
use shadow_vault::{Scope, VaultFile};

use crate::err_out;

/// The environment variable carrying a pre-entered vault passphrase
/// (automation/daemon channel; discouraged for daily interactive use).
///
/// Re-exported from the protocol's single source: the strip list and this
/// read face must never drift apart, or the strip silently stops matching
/// the variable this CLI actually reads.
pub(crate) const PASSPHRASE_ENV: &str = shadow_protocol::child_env::VAULT_PASSPHRASE_ENV;

/// The `set` value prompt prefix: single-sourced with the non-interactive
/// routing in `vault_prompt` — change both together (the automation face
/// answers entry values from the piped stdin line).
const VALUE_PROMPT_PREFIX: &str = "value for ";

/// The `passwd` rotation prompt prefix: single-sourced with the
/// non-interactive routing in `vault_prompt` — change both together (the
/// automation face answers the new passphrase and its confirmation from
/// piped stdin lines, while the STORE's current passphrase keeps coming
/// from `SHADOW_VAULT_PASSPHRASE`).
const ROTATE_PROMPT_PREFIX: &str = "rotate passphrase, ";

/// The session's installed vault source. The boot assembly installs it once
/// (via [`install_vault_source`]); the reload re-arm reuses THE SAME
/// unlocked instance — a `/reload` must never re-prompt for the passphrase
/// mid-session. The instance is bound to the STARTUP working directory's
/// stores: a later `/cd` into another project does NOT re-install (that
/// would need a fresh unlock face), so `vault://project/…` references keep
/// resolving against the startup project's store until the session
/// restarts in the new project.
static SESSION_SOURCE: std::sync::OnceLock<Arc<FileVaultSource>> = std::sync::OnceLock::new();

/// The session's vault source, when the boot assembly installed one.
#[must_use]
pub(crate) fn session_vault_source() -> Option<Arc<FileVaultSource>> {
    SESSION_SOURCE.get().cloned()
}

/// The user- and project-scoped vault file paths.
#[derive(Debug, Clone)]
pub(crate) struct ScopePaths {
    /// The per-user store; `None` when the platform home is unresolvable.
    pub user: Option<PathBuf>,
    /// The per-project store under `<project>/.shadow`.
    pub project: PathBuf,
}

impl ScopePaths {
    /// Resolves both store paths for a project root.
    #[must_use]
    pub fn resolve(project_root: &Path) -> Self {
        let project = project_root.join(".shadow").join("vault.enc");
        let user = shadow_protocol::platform::home_dir()
            .map(|home| home.join(".shadow").join("vault.enc"));
        Self { user, project }
    }

    /// The store path for one scope.
    #[must_use]
    pub fn scope_path(&self, scope: Scope) -> Option<&Path> {
        match scope {
            Scope::User => self.user.as_deref(),
            Scope::Project => Some(&self.project),
        }
    }
}

/// One scope's store slot inside the installed source.
#[derive(Debug)]
struct Slot {
    path: Option<PathBuf>,
    state: SlotState,
}

#[derive(Debug)]
enum SlotState {
    /// The store file exists but no passphrase has unlocked it yet.
    Locked,
    /// The store is open and decrypted for this process.
    Unlocked(VaultFile),
    /// No store file for this scope (or the path is unresolvable).
    Unavailable(String),
}

/// The production [`VaultSource`]: file-backed, process-memory unlock
/// state, zero plaintext outside [`VaultFile`]'s own zeroized handling.
#[derive(Debug)]
pub(crate) struct FileVaultSource {
    user: Mutex<Slot>,
    project: Mutex<Slot>,
}

impl FileVaultSource {
    /// Probes both store paths (locked where the file exists, unavailable
    /// where it does not).
    #[must_use]
    pub fn new(paths: &ScopePaths) -> Self {
        let slot = |path: Option<&Path>| match path {
            Some(path) if path.exists() => Slot {
                path: Some(path.to_path_buf()),
                state: SlotState::Locked,
            },
            Some(path) => Slot {
                path: Some(path.to_path_buf()),
                state: SlotState::Unavailable(format!("no vault file at `{}`", path.display())),
            },
            None => Slot {
                path: None,
                state: SlotState::Unavailable(
                    "no home directory: the user vault path cannot be resolved".to_owned(),
                ),
            },
        };
        Self {
            user: Mutex::new(slot(paths.user.as_deref())),
            project: Mutex::new(slot(Some(&paths.project))),
        }
    }

    /// Unlocks one scope with `passphrase`. A locked store stays locked on
    /// a wrong passphrase (retryable); an unavailable store never unlocks.
    ///
    /// # Errors
    ///
    /// Names the store when the file cannot be opened/decrypted.
    pub fn unlock(&self, scope: Scope, passphrase: &str) -> Result<(), String> {
        let slot = self.slot_lock(scope);
        let mut guard = poisoned_recover(slot);
        match &guard.state {
            SlotState::Unlocked(_) => Ok(()),
            SlotState::Unavailable(message) => Err(message.clone()),
            SlotState::Locked => {
                let path = guard
                    .path
                    .as_deref()
                    .ok_or_else(|| "no vault file path".to_owned())?;
                let mut file = VaultFile::open(path, scope).map_err(|e| format!("vault: {e}"))?;
                file.unlock(passphrase)
                    .map_err(|e| format!("vault {}: {e}", scope.label()))?;
                guard.state = SlotState::Unlocked(file);
                Ok(())
            }
        }
    }

    /// Whether one scope's store is currently unlocked.
    #[must_use]
    pub fn is_unlocked(&self, scope: Scope) -> bool {
        matches!(
            poisoned_recover(self.slot_lock(scope)).state,
            SlotState::Unlocked(_)
        )
    }

    /// Whether ANY scope's store is currently unlocked.
    #[must_use]
    pub(crate) fn any_unlocked(&self) -> bool {
        self.is_unlocked(Scope::User) || self.is_unlocked(Scope::Project)
    }

    /// The `/vault` panel rows: each UNLOCKED store contributes
    /// `(scope, name, len)` rows (user rows before project rows, names
    /// ascending); locked and absent stores contribute nothing. The second
    /// element reports whether any store is unlocked.
    #[must_use]
    pub(crate) fn panel_rows(&self) -> (Vec<(String, String, usize)>, bool) {
        let mut rows = Vec::new();
        for scope in [Scope::User, Scope::Project] {
            let guard = poisoned_recover(self.slot_lock(scope));
            let entries = match &guard.state {
                SlotState::Unlocked(file) => file.list().ok(),
                _ => None,
            };
            for meta in entries.into_iter().flatten() {
                rows.push((scope.label().to_owned(), meta.name, meta.len));
            }
        }
        let any = self.any_unlocked();
        (rows, any)
    }

    /// Locks every unlocked store (the `/vault` panel's `l` face).
    pub(crate) fn lock_all(&self) {
        for scope in [Scope::User, Scope::Project] {
            let mut guard = poisoned_recover(self.slot_lock(scope));
            if let SlotState::Unlocked(mut file) =
                std::mem::replace(&mut guard.state, SlotState::Locked)
            {
                file.lock();
            }
        }
    }

    fn slot_lock(&self, scope: Scope) -> &Mutex<Slot> {
        match scope {
            Scope::User => &self.user,
            Scope::Project => &self.project,
        }
    }
}

impl VaultSource for FileVaultSource {
    fn resolve(&self, reference: &VaultReference) -> Result<String, String> {
        let slot = self.slot_lock(reference.scope());
        let guard = poisoned_recover(slot);
        match &guard.state {
            SlotState::Unlocked(file) => file
                .get(reference.name())
                .map(|value| value.as_str().to_owned())
                .map_err(|e| e.to_string()),
            SlotState::Locked => Err(format!(
                "vault {} store is locked — set {PASSPHRASE_ENV} or rerun in a terminal to unlock",
                reference.scope().label()
            )),
            SlotState::Unavailable(message) => Err(message.clone()),
        }
    }
}

/// A poisoned mutex recovers through `into_inner` (the same discipline the
/// hook slot and the subagent spec table use): one panicked holder must
/// never permanently lock the whole vault face.
fn poisoned_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shadow_protocol::lock::lock(mutex)
}

/// Reads one secret line with echo disabled. The prompt goes to stderr.
///
/// # Errors
///
/// Propagates stdin read failures; the terminal mode is restored on every
/// path before returning.
pub(crate) fn read_passphrase(prompt: &str) -> std::io::Result<String> {
    let mut stderr = std::io::stderr().lock();
    write!(stderr, "{prompt}")?;
    stderr.flush()?;
    let _ = writeln!(stderr);
    stderr.flush()?;
    read_passphrase_silent()
}

/// The echo-disabled line reader, platform-split.
#[cfg(unix)]
fn read_passphrase_silent() -> std::io::Result<String> {
    let _guard = EchoGuard::new(libc::STDIN_FILENO)?;
    let line = std::io::stdin().lock().lines().next().transpose()?;
    match line {
        Some(line) => Ok(line.trim_end_matches(['\r']).to_owned()),
        None => Ok(String::new()),
    }
}

#[cfg(unix)]
struct EchoGuard {
    fd: i32,
    saved: libc::termios,
    active: bool,
}

#[cfg(unix)]
impl EchoGuard {
    fn new(fd: i32) -> std::io::Result<Self> {
        // SAFETY: `tcgetattr` writes a plain C struct for the owned stdin
        // fd; no pointers outlive the call.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: as above — plain syscall over the owned fd.
        let rc = unsafe { libc::tcgetattr(fd, std::ptr::addr_of_mut!(saved)) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut raw = saved;
        raw.c_lflag &= !libc::ECHO;
        // SAFETY: plain syscall over the owned fd with a local struct.
        let rc = unsafe { libc::tcsetattr(fd, libc::TCSANOW, std::ptr::addr_of!(raw)) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self {
            fd,
            saved,
            active: true,
        })
    }
}

#[cfg(unix)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: restore is the mirror of the set above; the fd is the
            // owned stdin and `saved` holds its prior state.
            unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, std::ptr::addr_of!(self.saved)) };
        }
    }
}

#[cfg(windows)]
fn read_passphrase_silent() -> std::io::Result<String> {
    // Declared before any statement: clippy's `items_after_statements` rejects
    // a struct/impl sandwiched between statements. The field type is
    // windows-sys's `HANDLE` (`*mut c_void`), not an integer — `isize` compiled
    // only because this module is `cfg(windows)` and was never type-checked on
    // the Linux dev host.
    struct Restore(windows_sys::Win32::Foundation::HANDLE, u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: mirror of the mode set below on the same handle.
            unsafe { SetConsoleMode(self.0, self.1) };
        }
    }

    // SAFETY: `GetStdHandle` returns the process's own console handle;
    // the mode pair below only toggles the echo bit and restores it.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut saved = 0_u32;
    // SAFETY: as above — the mode read/write target the process console.
    let ok = unsafe { GetConsoleMode(handle, std::ptr::from_mut(&mut saved)) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: restores in the guard below.
    let ok = unsafe { SetConsoleMode(handle, saved & !ENABLE_ECHO_INPUT) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let _restore = Restore(handle, saved);
    let line = std::io::stdin().lock().lines().next().transpose()?;
    match line {
        Some(line) => Ok(line.trim_end_matches(['\r']).to_owned()),
        None => Ok(String::new()),
    }
}

/// The passphrase from the environment, when set and non-blank.
#[must_use]
pub(crate) fn passphrase_from_env() -> Option<String> {
    std::env::var(PASSPHRASE_ENV)
        .ok()
        .filter(|pass| !pass.trim().is_empty())
}

/// The interactive passphrase, when stdin is a terminal.
fn prompt_passphrase_if_tty() -> Option<String> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    read_passphrase("shadow vault passphrase (empty to skip): ")
        .ok()
        .filter(|pass| !pass.trim().is_empty())
}

/// The production prompt channel for the `shadow vault` management
/// commands: an interactive terminal prompts with echo disabled; a
/// non-interactive stdin answers entry values from the piped line and
/// passphrases from `SHADOW_VAULT_PASSPHRASE` — a missing passphrase is a
/// classified error, never a raw ioctl failure. The piped line also
/// answers the ROTATION prompts (new + confirm): a rotation needs two
/// DISTINCT secrets, so the env var (which unlocks the store) cannot
/// double as the new passphrase — silently reusing it would report a
/// rotation that changed nothing.
fn vault_prompt(prompt: &str) -> std::io::Result<String> {
    if std::io::stdin().is_terminal() {
        return read_passphrase(prompt);
    }
    if prompt.starts_with(VALUE_PROMPT_PREFIX) || prompt.starts_with(ROTATE_PROMPT_PREFIX) {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\n', '\r']).to_owned());
    }
    match passphrase_from_env() {
        Some(pass) => Ok(pass),
        None => Err(std::io::Error::other(format!(
            "no passphrase available (set {PASSPHRASE_ENV} or rerun in a terminal)"
        ))),
    }
}

/// The scopes any provider reference names.
fn referenced_scopes(config: &shadow_config::Config) -> Vec<Scope> {
    let mut scopes = Vec::new();
    if let Some(providers) = config.get_table("provider") {
        for provider in providers.values() {
            let text = provider
                .as_table()
                .and_then(|table| table.get("api_key"))
                .and_then(toml::Value::as_str);
            let Some(text) = text else {
                continue;
            };
            if let Some(reference) = VaultReference::parse(text.trim())
                && !scopes.contains(&reference.scope())
            {
                scopes.push(reference.scope());
            }
        }
    }
    scopes
}

/// Installs the file-backed [`VaultSource`] on the assembled config when
/// any store file exists: unlocks with the env passphrase, else one
/// interactive prompt (skippable with an empty entry). A config that
/// references stores which stay locked fails startup with the reference
/// names — never a silent downgrade to "no credential".
///
/// # Errors
///
/// When a referenced store cannot be unlocked (no passphrase channel or a
/// wrong passphrase): the message names the store.
pub(crate) fn install_vault_source(
    config: shadow_config::Config,
    project_root: &Path,
) -> Result<shadow_config::Config, String> {
    let paths = ScopePaths::resolve(project_root);
    if let Some(warning) = unignored_project_vault_warning(&paths) {
        err_out(format!("shadow: {warning}"));
    }
    let any_store = paths.project.exists() || paths.user.as_deref().is_some_and(Path::exists);
    if !any_store {
        return Ok(config);
    }
    let source = Arc::new(FileVaultSource::new(&paths));
    // First install wins: later assemblies (reload) reuse this instance.
    let _ = SESSION_SOURCE.set(Arc::clone(&source));
    let passphrase = passphrase_from_env().or_else(prompt_passphrase_if_tty);
    if let Some(pass) = passphrase {
        for scope in [Scope::User, Scope::Project] {
            // Unavailable stores skip quietly (no file); a wrong passphrase
            // warns and leaves the store locked (retryable next run).
            if source.unlock(scope, &pass).is_err() && source.slot_exists(scope) {
                err_out(format!(
                    "shadow vault: {} store unlock failed (wrong passphrase?) — store stays locked",
                    scope.label()
                ));
            }
        }
    }
    let required = referenced_scopes(&config);
    for scope in required {
        if !source.is_unlocked(scope) {
            return Err(format!(
                "vault: the config references vault://{}/… but that store is locked — \
                 set {PASSPHRASE_ENV} or rerun in a terminal to unlock",
                scope.label()
            ));
        }
    }
    Ok(config.with_vault_source(source))
}

impl Slot {
    fn exists(&self) -> bool {
        matches!(self.state, SlotState::Locked | SlotState::Unlocked(_))
    }
}

impl FileVaultSource {
    /// Whether one scope's store file exists (locked or unlocked).
    #[must_use]
    pub(crate) fn slot_exists(&self, scope: Scope) -> bool {
        poisoned_recover(self.slot_lock(scope)).exists()
    }
}

/// The secret-line reader injected for hermetic tests.
pub(crate) type PassReader<'a> = &'a dyn Fn(&str) -> std::io::Result<String>;

/// Opens (or creates) the store at `path` unlocked, prompting through
/// `read`.
///
/// # Errors
///
/// Names the store on open/unlock/creation failures, including an empty
/// passphrase and a confirmation mismatch.
pub(crate) fn open_store(
    path: &Path,
    scope: Scope,
    read: PassReader<'_>,
) -> Result<VaultFile, String> {
    if path.exists() {
        let mut file = VaultFile::open(path, scope).map_err(|e| e.to_string())?;
        let pass = read(&format!("shadow vault ({}) passphrase: ", scope.label()))
            .map_err(|e| e.to_string())?;
        if pass.trim().is_empty() {
            return Err("unlock skipped (empty passphrase)".to_owned());
        }
        file.unlock(&pass)
            .map_err(|e| format!("unlock failed: {e}"))?;
        Ok(file)
    } else {
        create_store(path, scope, read)
    }
}

fn create_store(path: &Path, scope: Scope, read: PassReader<'_>) -> Result<VaultFile, String> {
    let pass = read("new vault passphrase: ").map_err(|e| e.to_string())?;
    if pass.trim().is_empty() {
        return Err("empty passphrase".to_owned());
    }
    let confirm = read("confirm passphrase: ").map_err(|e| e.to_string())?;
    if pass != confirm {
        return Err("passphrases do not match".to_owned());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    VaultFile::create(path, scope, &pass).map_err(|e| e.to_string())
}

fn scope_from_flag(global: bool) -> Scope {
    if global { Scope::User } else { Scope::Project }
}

/// `shadow vault set`: writes one entry, the value read with echo off.
///
/// # Errors
///
/// Store open/creation and entry-name failures.
pub(crate) fn cmd_set(
    paths: &ScopePaths,
    global: bool,
    name: &str,
    read: PassReader<'_>,
) -> Result<String, String> {
    let scope = scope_from_flag(global);
    let path = paths
        .scope_path(scope)
        .ok_or_else(|| "no home directory: the user vault path cannot be resolved".to_owned())?;
    let mut file = open_store(path, scope, read)?;
    let value = read(&format!("{VALUE_PROMPT_PREFIX}{name}: ")).map_err(|e| e.to_string())?;
    if value.trim().is_empty() {
        return Err("empty value".to_owned());
    }
    file.set(name, &value).map_err(|e| e.to_string())?;
    // Project stores carry the git hygiene guard: the file must never ride
    // a commit.
    if scope == Scope::Project {
        ensure_project_gitignore_guard(paths);
    }
    Ok(format!("set {name} ({})", scope.label()))
}

/// The `.gitignore` line the project guard guarantees.
const GITIGNORE_GUARD_LINE: &str = ".shadow/vault.enc";

/// Whether one root-level `.gitignore` line already keeps the project
/// vault out of git: the exact path, its directory (with or without the
/// trailing slash), or an `*.enc` glob. A pragmatic subset — negation and
/// deeper nesting are out of scope for a hygiene guard that also warns on
/// startup.
fn root_ignore_line_covers(line: &str) -> bool {
    matches!(
        line.trim(),
        GITIGNORE_GUARD_LINE | ".shadow" | ".shadow/" | "*.enc"
    )
}

/// Whether one `.shadow/.gitignore` line (a nested git ignore file)
/// covers the vault file.
fn nested_ignore_line_covers(line: &str) -> bool {
    matches!(line.trim(), "vault.enc" | "*.enc")
}

/// Keeps the project vault out of git after a `set`: makes sure the
/// project `.gitignore` carries the vault path, creating or appending as
/// needed and never clobbering existing lines. Idempotent. Write failures
/// degrade silently — the guard is hygiene, and the startup warning still
/// names the exposure.
fn ensure_project_gitignore_guard(paths: &ScopePaths) {
    let Some(project_dir) = paths.project.parent().and_then(Path::parent) else {
        return;
    };
    let gitignore = project_dir.join(".gitignore");
    let existing = std::fs::read_to_string(&gitignore).unwrap_or_default();
    if existing.lines().any(root_ignore_line_covers) {
        return;
    }
    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(GITIGNORE_GUARD_LINE);
    next.push('\n');
    let _ = std::fs::write(gitignore, next);
}

/// The startup exposure warning: a project vault file inside a git work
/// tree that neither the root `.gitignore` nor a `.shadow/.gitignore`
/// covers. `None` when covered, when the project is not a git work tree,
/// or when the store is absent.
#[must_use]
fn unignored_project_vault_warning(paths: &ScopePaths) -> Option<String> {
    if !paths.project.exists() {
        return None;
    }
    let project_dir = paths.project.parent()?.parent()?;
    if !project_dir.join(".git").exists() {
        return None;
    }
    let root_ok = std::fs::read_to_string(project_dir.join(".gitignore"))
        .is_ok_and(|text| text.lines().any(root_ignore_line_covers));
    let nested_ok = std::fs::read_to_string(project_dir.join(".shadow").join(".gitignore"))
        .is_ok_and(|text| text.lines().any(nested_ignore_line_covers));
    if root_ok || nested_ok {
        return None;
    }
    Some(format!(
        "project vault {GITIGNORE_GUARD_LINE} is not covered by .gitignore and could \
         be committed — add the line (a `.shadow/` or `*.enc` entry works too)"
    ))
}

/// `shadow vault get`: metadata only — name, scope, value length. The
/// value NEVER reaches the output face.
///
/// # Errors
///
/// Store open and unknown-entry failures.
pub(crate) fn cmd_get(
    paths: &ScopePaths,
    global: bool,
    name: &str,
    read: PassReader<'_>,
) -> Result<String, String> {
    let scope = scope_from_flag(global);
    let path = paths
        .scope_path(scope)
        .ok_or_else(|| "no home directory: the user vault path cannot be resolved".to_owned())?;
    // A read face never CREATES a store: an absent file is the classified
    // no-vault-file failure (only `set` opens the creation path).
    if !path.exists() {
        return Err(format!("no vault file at `{}`", path.display()));
    }
    let file = open_store(path, scope, read)?;
    let length = file
        .list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|meta| meta.name == name)
        .ok_or_else(|| format!("vault entry not found: {name}"))?
        .len;
    Ok(format!(
        "name: {name}\nscope: {}\nlength: {length}",
        scope.label()
    ))
}

/// `shadow vault list`: metadata lines `scope name length`. Without
/// `--global` both stores are listed; a locked or absent store reports
/// its own line instead of failing the whole listing.
#[must_use]
pub(crate) fn cmd_list(paths: &ScopePaths, global_only: bool, read: PassReader<'_>) -> String {
    let scopes: Vec<Scope> = if global_only {
        vec![Scope::User]
    } else {
        vec![Scope::User, Scope::Project]
    };
    let mut lines = Vec::new();
    for scope in scopes {
        let Some(path) = paths.scope_path(scope) else {
            lines.push(format!("{}: (no home directory)", scope.label()));
            continue;
        };
        if !path.exists() {
            lines.push(format!("{}: (no vault file)", scope.label()));
            continue;
        }
        match open_store(path, scope, read) {
            Ok(file) => match file.list() {
                Ok(entries) => {
                    if entries.is_empty() {
                        lines.push(format!("{}: (empty)", scope.label()));
                    }
                    for meta in entries {
                        lines.push(format!("{} {} {}", scope.label(), meta.name, meta.len));
                    }
                }
                Err(e) => lines.push(format!("{}: {e}", scope.label())),
            },
            Err(e) => lines.push(format!("{}: {e}", scope.label())),
        }
    }
    lines.join("\n")
}

/// `shadow vault remove`.
///
/// # Errors
///
/// Store open and unknown-entry failures.
pub(crate) fn cmd_remove(
    paths: &ScopePaths,
    global: bool,
    name: &str,
    read: PassReader<'_>,
) -> Result<String, String> {
    let scope = scope_from_flag(global);
    let path = paths
        .scope_path(scope)
        .ok_or_else(|| "no home directory: the user vault path cannot be resolved".to_owned())?;
    // Same read-face guard as `get`: an absent store fails classified,
    // it never gets created as a side effect.
    if !path.exists() {
        return Err(format!("no vault file at `{}`", path.display()));
    }
    let mut file = open_store(path, scope, read)?;
    file.remove(name).map_err(|e| e.to_string())?;
    Ok(format!("removed {name} ({})", scope.label()))
}

/// `shadow vault passwd`: re-derives the store under a confirmed new
/// passphrase.
///
/// # Errors
///
/// Store open, empty passphrase, and confirmation-mismatch failures.
pub(crate) fn cmd_passwd(
    paths: &ScopePaths,
    global: bool,
    read: PassReader<'_>,
) -> Result<String, String> {
    let scope = scope_from_flag(global);
    let path = paths
        .scope_path(scope)
        .ok_or_else(|| "no home directory: the user vault path cannot be resolved".to_owned())?;
    if !path.exists() {
        return Err(format!("no vault file at `{}`", path.display()));
    }
    let mut file = open_store(path, scope, read)?;
    // The rotation prompts carry the ROTATE prefix: in a terminal they
    // read with echo off like any secret; non-interactively they answer
    // from piped stdin lines (the env var stays the store's CURRENT
    // passphrase — reusing it as the new one would silently rotate to the
    // same passphrase and report success).
    let pass = read(&format!("{ROTATE_PROMPT_PREFIX}new: ")).map_err(|e| e.to_string())?;
    if pass.trim().is_empty() {
        return Err("empty passphrase".to_owned());
    }
    let confirm = read(&format!("{ROTATE_PROMPT_PREFIX}confirm: ")).map_err(|e| e.to_string())?;
    if pass != confirm {
        return Err("passphrases do not match".to_owned());
    }
    file.passwd(&pass).map_err(|e| e.to_string())?;
    Ok(format!("passphrase rotated ({})", scope.label()))
}

/// Resolves the `run` face's `--env` specifications against the stores:
/// each spec is `NAME` (an entry in the selected scope) or
/// `VAR=vault://scope/name` (an aliased explicit-scope reference). Each
/// needed store opens exactly once, so one passphrase serves the batch.
///
/// # Errors
///
/// Store open and unknown-entry failures naming the offending spec.
pub(crate) fn resolve_run_envs(
    paths: &ScopePaths,
    global: bool,
    specs: &[String],
    read: PassReader<'_>,
) -> Result<Vec<(String, String)>, String> {
    let mut stores: BTreeMap<Scope, VaultFile> = BTreeMap::new();
    let open = |scope: Scope, stores: &mut BTreeMap<Scope, VaultFile>| -> Result<(), String> {
        if let std::collections::btree_map::Entry::Vacant(slot) = stores.entry(scope) {
            let path = paths.scope_path(scope).ok_or_else(|| {
                "no home directory: the user vault path cannot be resolved".to_owned()
            })?;
            // Same read-face guard as `get`/`remove`: `run` resolves, it
            // never creates a store as a side effect.
            if !path.exists() {
                return Err(format!("no vault file at `{}`", path.display()));
            }
            let file = open_store(path, scope, read)?;
            slot.insert(file);
        }
        Ok(())
    };
    let mut pairs = Vec::with_capacity(specs.len());
    for spec in specs {
        let (var, entry) = match spec.split_once('=') {
            Some((var, entry)) => (var, entry),
            None => (spec.as_str(), spec.as_str()),
        };
        // Spec shape gates: an empty variable name panics inside
        // `Command::env` at spawn, so it is refused here instead; a BARE
        // `vault://…` spec would inject a variable literally named like the
        // URI (unusable from any shell), so the aliased form is required.
        if var.is_empty() {
            return Err(format!(
                "run: malformed --env spec `{spec}` (empty variable name)"
            ));
        }
        // A session secret must not be re-injected under the strip's nose:
        // `cmd_run` removes the vault passphrase from the child env, and
        // writing it back through `--env` would undo that with the operator's
        // own hand. Refused by name, before any spawn.
        if shadow_protocol::child_env::is_session_secret(var) {
            return Err(format!(
                "run: `--env {var}` would re-inject a session secret into the child environment \
                 (the strip removed it on purpose)"
            ));
        }
        if VaultReference::is_reference_text(entry) && var == entry {
            return Err(format!(
                "run: bare vault reference `{entry}` needs the aliased form `VAR={entry}`"
            ));
        }
        let value = if VaultReference::is_reference_text(entry) {
            let reference = VaultReference::parse(entry)
                .ok_or_else(|| format!("run: malformed vault reference `{entry}`"))?;
            open(reference.scope(), &mut stores)?;
            stores
                .get(&reference.scope())
                .and_then(|file| file.get(reference.name()).ok())
                .ok_or_else(|| format!("vault entry not found: {reference}"))?
                .as_str()
                .to_owned()
        } else {
            let scope = scope_from_flag(global);
            open(scope, &mut stores)?;
            stores
                .get(&scope)
                .and_then(|file| file.get(entry).ok())
                .ok_or_else(|| format!("vault entry not found: {entry}"))?
                .as_str()
                .to_owned()
        };
        pairs.push((var.to_owned(), value));
    }
    Ok(pairs)
}

/// `shadow vault run`: resolves the env specs, spawns `command` with the
/// values injected as child-process environment variables, and waits.
/// shadow's own output carries none of the values.
///
/// # Errors
///
/// Resolution failures and child spawn failures.
pub(crate) fn cmd_run(
    paths: &ScopePaths,
    global: bool,
    specs: &[String],
    command: &[String],
    read: PassReader<'_>,
) -> Result<i32, String> {
    if command.is_empty() {
        return Err("run: no command after `--`".to_owned());
    }
    let pairs = resolve_run_envs(paths, global, specs, read)?;
    let mut child = std::process::Command::new(&command[0]);
    child.args(&command[1..]);
    // The child inherits the operator environment (a user command needs its
    // toolchain), but not the vault passphrase: that is the store's ROOT
    // secret, one read away from every entry, and the command runs whatever
    // the operator pointed at. The name list is the protocol single source.
    shadow_protocol::child_env::strip_session_secrets(&mut child);
    for (var, value) in pairs {
        child.env(var, value);
    }
    let status = child
        .status()
        .map_err(|e| format!("spawn `{}`: {e}", command[0]))?;
    Ok(status.code().unwrap_or_else(|| signal_exit_code(status)))
}

/// The shell-convention `128 + signal` exit for a signal-killed child
/// (unix); elsewhere a plain failure. Without it a SIGKILL/SIGTERM death
/// would surface as exit 1, indistinguishable from an ordinary failure.
#[cfg(unix)]
fn signal_exit_code(status: std::process::ExitStatus) -> i32 {
    128 + status.signal().unwrap_or(1)
}

/// The non-unix fallback (no signal concept on the status).
#[cfg(not(unix))]
fn signal_exit_code(_status: std::process::ExitStatus) -> i32 {
    1
}

/// Resolves one reference outside a session assembly (the serve token
/// face): the env passphrase first, then one interactive prompt. A locked
/// or absent store fails with the reference named.
///
/// # Errors
///
/// No passphrase channel, unlock failure, or an unknown entry — the
/// message always carries the reference text.
pub(crate) fn resolve_reference_standalone(reference: &VaultReference) -> Result<String, String> {
    let project_root = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let source = FileVaultSource::new(&ScopePaths::resolve(&project_root));
    let scope = reference.scope();
    if !source.is_unlocked(scope) {
        let passphrase = passphrase_from_env()
            .or_else(prompt_passphrase_if_tty)
            .ok_or_else(|| {
                format!(
                    "vault reference `{reference}` cannot be resolved: no passphrase \
                     available (set {PASSPHRASE_ENV} or rerun in a terminal)"
                )
            })?;
        source.unlock(scope, &passphrase)?;
    }
    VaultSource::resolve(&source, reference)
}

/// The `shadow vault` dispatch entry: one store-open (and one passphrase)
/// per invocation, reports on stdout, classified failures on stderr with
/// exit 1 — except `run`, whose exit code is the child's own.
pub(crate) fn run(action: crate::VaultAction) -> ExitCode {
    let read: PassReader<'_> = &vault_prompt;
    let project_root = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let paths = ScopePaths::resolve(&project_root);
    match action {
        crate::VaultAction::Set { name, global } => finish(cmd_set(&paths, global, &name, read)),
        crate::VaultAction::Get { name, global } => finish(cmd_get(&paths, global, &name, read)),
        crate::VaultAction::List { global } => finish(Ok(cmd_list(&paths, global, read))),
        crate::VaultAction::Remove { name, global } => {
            finish(cmd_remove(&paths, global, &name, read))
        }
        crate::VaultAction::Passwd { global } => finish(cmd_passwd(&paths, global, read)),
        crate::VaultAction::Run {
            env_specs,
            command,
            global,
        } => match cmd_run(&paths, global, &env_specs, &command, read) {
            Ok(code) => ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1)),
            Err(e) => {
                err_out(format!("shadow: {e}"));
                ExitCode::from(1)
            }
        },
    }
}

fn finish(outcome: Result<String, String>) -> ExitCode {
    match outcome {
        Ok(report) => {
            crate::out(report);
            ExitCode::SUCCESS
        }
        Err(e) => {
            err_out(format!("shadow: {e}"));
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Serializes the tests that mutate THIS process's environment: the std
    /// `set_var` contract excludes concurrent env access, and a child spawned
    /// during another test's window would see a half-applied state. One owner
    /// per binary.
    static ENV_MUTATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A RAII cleanup guard for a test fixture directory: removed on drop, so a
    /// test run leaves nothing under the system temp dir.
    struct TempDirGuard(std::path::PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(tag: &str) -> (PathBuf, TempDirGuard) {
        let dir =
            std::env::temp_dir().join(format!("shadow-vault-cmd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir creation");
        let guard = TempDirGuard(dir.clone());
        (dir, guard)
    }

    fn paths_in(dir: &Path) -> ScopePaths {
        ScopePaths {
            user: Some(dir.join("user").join("vault.enc")),
            project: dir.join("proj").join(".shadow").join("vault.enc"),
        }
    }

    fn static_reader(pass: &'static str) -> impl Fn(&str) -> std::io::Result<String> {
        move |_prompt| Ok(pass.to_owned())
    }

    fn user_path(paths: &ScopePaths) -> PathBuf {
        paths.user.as_deref().expect("user path").to_path_buf()
    }

    #[test]
    fn test_vault_cli_get_prints_metadata_only() {
        let (dir, _dir_guard) = temp_dir("get-meta");
        let paths = paths_in(&dir);
        let user = user_path(&paths);
        let mut store = VaultFile::create(&user, Scope::User, "pass-alpha").expect("create");
        store.set("db-password", "s3cret-value").expect("set");
        drop(store);

        let read = static_reader("pass-alpha");
        let report = cmd_get(&paths, true, "db-password", &read).expect("get succeeds");
        assert!(report.contains("name: db-password"), "{report}");
        assert!(report.contains("scope: user"), "{report}");
        assert!(report.contains("length: 12"), "{report}");
        assert!(
            !report.contains("s3cret-value"),
            "the value must never reach the output face: {report}"
        );
    }

    #[test]
    fn test_vault_run_strips_passphrase_from_child_env() {
        // The passphrase is the store's ROOT secret: a `vault run` child that
        // inherited it could read every entry, which is strictly worse than
        // the one value it was given. The probe proves both halves of the
        // targeted strip: the secret is gone AND the operator environment
        // survives (these faces must not become an empty-shell environment).
        let (dir, _dir_guard) = temp_dir("run-strip-pass");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "s3cret-value").expect("set");
        drop(store);
        let read = static_reader("pass-alpha");

        let _env_guard = ENV_MUTATION_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: test process, serialized by `ENV_MUTATION_LOCK` — set
        // immediately before the spawn, removed immediately after, and no
        // other test in this binary reads or writes either name. (Concurrent
        // `getenv` during the window is a formal race the std contract
        // excludes; the lock is what keeps that contract true here.)
        unsafe { std::env::set_var("SHADOW_VAULT_PASSPHRASE", "root-secret") };
        // SAFETY: as above, same window.
        unsafe { std::env::set_var("OPERATOR_VAR", "kept") }
        #[cfg(unix)]
        let report = {
            let probe = dir.join("probe-strip.sh");
            std::fs::write(
                &probe,
                "#!/bin/sh\n\
                 [ -z \"${SHADOW_VAULT_PASSPHRASE-}\" ] && [ \"${OPERATOR_VAR-}\" = kept ] && exit 0\n\
                 exit 3\n",
            )
            .expect("write probe");
            std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755))
                .expect("chmod probe");
            cmd_run(
                &paths,
                false,
                &["RUN_PROBE=k".to_owned()],
                &[probe.to_string_lossy().into_owned()],
                &read,
            )
            .expect("run succeeds")
        };
        // SAFETY: mirror of the set above; the child has exited by now.
        unsafe { std::env::remove_var("SHADOW_VAULT_PASSPHRASE") };
        // SAFETY: as above.
        unsafe { std::env::remove_var("OPERATOR_VAR") }
        #[cfg(unix)]
        assert_eq!(
            report, 0,
            "the child must see the passphrase stripped and the operator env kept"
        );
        #[cfg(not(unix))]
        let _ = (&dir, &read);
    }

    #[test]
    fn test_vault_run_refuses_session_secret_env_specs() {
        // Writing the passphrase back through `--env` would undo the strip
        // with the operator's own hand, so the spec is refused BEFORE any
        // spawn and the error names the variable.
        let (dir, _dir_guard) = temp_dir("run-refuse-secret");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);
        let read = static_reader("pass-alpha");

        let error = resolve_run_envs(
            &paths,
            false,
            &["SHADOW_VAULT_PASSPHRASE=k".to_owned()],
            &read,
        )
        .expect_err("re-injecting a session secret is refused");
        assert!(
            error.contains("SHADOW_VAULT_PASSPHRASE") && error.contains("session secret"),
            "the error names the variable and the reason: {error}"
        );
    }

    #[test]
    fn test_vault_run_injects_env_without_echo() {
        let (dir, _dir_guard) = temp_dir("run-inject");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "s3cret-value").expect("set");
        drop(store);

        let read = static_reader("pass-alpha");
        let resolved = resolve_run_envs(&paths, false, &["k".to_owned()], &read).expect("resolves");
        assert_eq!(resolved, vec![("k".to_owned(), "s3cret-value".to_owned())]);

        // End-to-end: the child sees the value, shadow's own face does not.
        #[cfg(unix)]
        {
            let probe = dir.join("probe.sh");
            std::fs::write(&probe, "#!/bin/sh\nprintf '%s' \"$RUN_PROBE\"\n").expect("write probe");
            std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755))
                .expect("chmod probe");
            let report = cmd_run(
                &paths,
                false,
                &["RUN_PROBE=k".to_owned()],
                &[probe.to_string_lossy().into_owned()],
                &read,
            )
            .expect("run succeeds");
            assert_eq!(report, 0);
        }
        #[cfg(not(unix))]
        {
            let _ = dir;
        }
    }

    #[test]
    fn test_vault_run_unknown_name_fails() {
        let (dir, _dir_guard) = temp_dir("run-missing");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);

        let read = static_reader("pass-alpha");
        let err = resolve_run_envs(&paths, false, &["missing".to_owned()], &read)
            .expect_err("unknown entry");
        assert!(err.contains("missing"), "error names the entry: {err}");
    }

    #[test]
    fn test_vault_read_faces_absent_store_fail_without_creating() {
        // get / remove / run are READ faces: an absent store is the
        // classified no-vault-file failure — none of them may CREATE an
        // empty store as a side effect (only `set` opens the creation
        // path).
        let (dir, _dir_guard) = temp_dir("absent-store");
        let paths = paths_in(&dir);
        let read = static_reader("pass-alpha");
        for name in ["get", "remove"] {
            let outcome = match name {
                "get" => cmd_get(&paths, false, "k", &read),
                _ => cmd_remove(&paths, false, "k", &read),
            };
            let error = outcome.expect_err("{name} on an absent store fails");
            assert!(error.contains("no vault file"), "{name}: {error}");
            assert!(
                !paths.project.exists(),
                "{name} must not create the store as a side effect"
            );
        }
        let error = resolve_run_envs(&paths, false, &["k".to_owned()], &read)
            .expect_err("run on an absent store fails");
        assert!(error.contains("no vault file"), "run: {error}");
        assert!(
            !paths.project.exists(),
            "run must not create the store as a side effect"
        );
    }

    #[test]
    fn test_vault_run_env_spec_shape_gates() {
        let (dir, _dir_guard) = temp_dir("spec-gates");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);
        let read = static_reader("pass-alpha");

        // An empty variable name would panic inside `Command::env`.
        let error = resolve_run_envs(&paths, false, &["=vault://project/k".to_owned()], &read)
            .expect_err("empty variable name refused");
        assert!(error.contains("empty variable name"), "{error}");

        // A bare reference needs the aliased form (otherwise the child
        // would get a variable literally named like the URI).
        let error = resolve_run_envs(&paths, false, &["vault://project/k".to_owned()], &read)
            .expect_err("bare reference refused");
        assert!(error.contains("aliased form"), "{error}");

        // Malformed reference intent is classified, not a not-found.
        let error = resolve_run_envs(&paths, false, &["T=vault://bad".to_owned()], &read)
            .expect_err("malformed reference refused");
        assert!(error.contains("malformed vault reference"), "{error}");

        // The aliased happy path still resolves.
        let resolved = resolve_run_envs(
            &paths,
            false,
            &["TOKEN=vault://project/k".to_owned()],
            &read,
        )
        .expect("aliased reference resolves");
        assert_eq!(resolved, vec![("TOKEN".to_owned(), "v".to_owned())]);
    }

    #[test]
    fn test_vault_passwd_rotates_with_distinct_new_passphrase() {
        // The rotation answers its OWN prompts (rotate prefix) for the new
        // secret — the store's current passphrase only unlocks. After the
        // rotation the old passphrase is dead and the new one opens.
        let (dir, _dir_guard) = temp_dir("passwd-rotate");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-old").expect("create");
        store.set("k", "v").expect("set");
        drop(store);

        let answers: BTreeMap<&str, &str> = BTreeMap::from([
            ("shadow vault (project) passphrase: ", "pass-old"),
            ("rotate passphrase, new: ", "pass-new"),
            ("rotate passphrase, confirm: ", "pass-new"),
        ]);
        let read = |prompt: &str| -> std::io::Result<String> {
            Ok(answers
                .iter()
                .find(|(prefix, _)| prompt.starts_with(*prefix))
                .map(|(_, answer)| (*answer).to_owned())
                .unwrap_or_default())
        };
        cmd_passwd(&paths, false, &read).expect("rotation succeeds");

        let mut reopened = VaultFile::open(&project, Scope::Project).expect("open");
        assert!(
            reopened.unlock("pass-old").is_err(),
            "the old passphrase is dead"
        );
        let mut reopened = VaultFile::open(&project, Scope::Project).expect("open");
        reopened
            .unlock("pass-new")
            .expect("the new passphrase opens");
        assert_eq!(reopened.get("k").expect("get").as_str(), "v");
    }

    #[test]
    fn test_vault_cli_global_scope_selection() {
        let (dir, _dir_guard) = temp_dir("global-scope");
        let paths = paths_in(&dir);
        let read = static_reader("pass-alpha");
        cmd_set(&paths, true, "k", &read)
            .and_then(|_| cmd_set(&paths, false, "k", &read))
            .expect("both stores set");
        // Each cmd_set created one store under the reader's passphrase, so
        // both files exist now.
        assert!(user_path(&paths).exists(), "user store written");
        assert!(paths.project.exists(), "project store written");

        let listing = cmd_list(&paths, false, &read);
        assert!(listing.contains("user k "), "{listing}");
        assert!(listing.contains("project k "), "{listing}");
        let user_only = cmd_list(&paths, true, &read);
        assert!(user_only.contains("user k "), "{user_only}");
        assert!(!user_only.contains("project k "), "{user_only}");
    }

    #[test]
    fn test_cli_contract_includes_vault_command() {
        let snapshot = shadow_contract::cli_surface();
        let vault = snapshot
            .commands
            .iter()
            .find(|command| command.name == "vault")
            .expect("vault frozen in the contract snapshot");
        // The nested action surface is NOT frozen (the `mcp` precedent):
        // the top-level entry carries no flags of its own.
        assert!(vault.flags.is_empty(), "{:?}", vault.flags);
    }

    #[test]
    fn test_serve_token_vault_reference_resolved_at_assembly() {
        // No token env: startup-generated token, unchanged.
        assert!(
            crate::serve::build_serve_auth(None, None)
                .expect("generated token builds")
                .source()
                == shadow_server::auth::TokenSource::Generated
        );
        // A non-reference configured token rides from_config untouched.
        assert!(
            crate::serve::build_serve_auth(Some("plain-token".to_owned()), None)
                .expect("literal token builds")
                .source()
                == shadow_server::auth::TokenSource::Configured,
            "a literal token needs no resolver"
        );
        // A reference with no resolver: classified failure naming it.
        let err = crate::serve::build_serve_auth(Some("vault://user/serve".to_owned()), None)
            .expect_err("no resolver");
        assert!(err.contains("vault://user/serve"), "{err}");
        // A reference with a resolver: TokenAuth carries the resolved value.
        let auth = crate::serve::build_serve_auth(
            Some("vault://user/serve".to_owned()),
            Some(&|_reference| Ok("resolved-serve-token".to_owned())),
        )
        .expect("resolves");
        assert_eq!(auth.source(), shadow_server::auth::TokenSource::Configured);
    }

    #[test]
    fn test_vault_startup_prompt_skippable() {
        let (dir, _dir_guard) = temp_dir("startup-skip");
        let paths = paths_in(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);

        // The skip path: an empty prompt answer leaves the store locked,
        // blocks nothing, and surfaces zero entry data.
        let source = FileVaultSource::new(&paths);
        let skipped: Option<String> = None;
        if let Some(pass) = skipped {
            let _ = source.unlock(Scope::Project, &pass);
        }
        assert!(!source.is_unlocked(Scope::Project));
        let resolve_err = shadow_config::VaultSource::resolve(
            &source,
            &VaultReference::parse("vault://project/k").expect("parses"),
        )
        .expect_err("locked store refuses resolution");
        assert!(
            resolve_err.contains("locked"),
            "the refusal names the lock state: {resolve_err}"
        );

        // The wrong-passphrase path is retryable, not sticky.
        let wrong = source
            .unlock(Scope::Project, "wrong")
            .expect_err("wrong passphrase");
        assert!(
            wrong.contains("wrong passphrase") || wrong.contains("Decrypt"),
            "the refusal is the classified decrypt failure: {wrong}"
        );
        source
            .unlock(Scope::Project, "pass-alpha")
            .expect("correct passphrase unlocks");
        assert!(source.is_unlocked(Scope::Project));
    }
    #[test]
    fn test_vault_set_project_gitignore_guard() {
        // A project `set` guarantees the `.gitignore` line: appended after
        // existing content, idempotent across sets, never written for the
        // user store.
        let (dir, _dir_guard) = temp_dir("gitignore-guard");
        let paths = paths_in(&dir);
        std::fs::create_dir_all(dir.join("proj")).expect("proj dir");
        std::fs::write(dir.join("proj/.gitignore"), "target/\n").expect("pre-existing");
        cmd_set(&paths, false, "k", &static_reader("p")).expect("project set");

        let gitignore = dir.join("proj/.gitignore");
        let text = std::fs::read_to_string(&gitignore).expect("guard kept the file");
        assert!(
            text.contains("target/\n"),
            "pre-existing lines survive: {text}"
        );
        let guard_lines = text
            .lines()
            .filter(|line| line.trim() == GITIGNORE_GUARD_LINE)
            .count();
        assert_eq!(guard_lines, 1, "exactly one guard line: {text}");

        cmd_set(&paths, false, "k2", &static_reader("p")).expect("second set");
        let text = std::fs::read_to_string(&gitignore).expect("reread");
        assert_eq!(
            text.lines()
                .filter(|line| line.trim() == GITIGNORE_GUARD_LINE)
                .count(),
            1,
            "idempotent across sets: {text}"
        );

        cmd_set(&paths, true, "k", &static_reader("p")).expect("user set");
        assert!(
            !dir.join("user/.gitignore").exists(),
            "the user store carries no git guard"
        );

        // A fresh project (no .gitignore yet) gets one created.
        let (dir2, _dir2_guard) = temp_dir("gitignore-guard-fresh");
        let paths2 = paths_in(&dir2);
        cmd_set(&paths2, false, "k", &static_reader("p")).expect("fresh set");
        let created =
            std::fs::read_to_string(dir2.join("proj/.gitignore")).expect("guard created the file");
        assert_eq!(created, format!("{GITIGNORE_GUARD_LINE}\n"));
    }

    #[test]
    fn test_vault_startup_unignored_project_vault_warns() {
        let (dir, _dir_guard) = temp_dir("unignored-warn");
        let paths = paths_in(&dir);
        // No store yet → silent regardless of anything else.
        assert!(unignored_project_vault_warning(&paths).is_none());

        let proj = dir.join("proj");
        std::fs::create_dir_all(proj.join(".shadow")).expect("shadow dir");
        std::fs::write(&paths.project, b"x").expect("store file");
        // Store present but not a git work tree → silent.
        assert!(
            unignored_project_vault_warning(&paths).is_none(),
            "no .git means nothing to commit to"
        );

        std::fs::create_dir_all(proj.join(".git")).expect("git dir");
        let warning = unignored_project_vault_warning(&paths).expect("warns uncovered");
        assert!(
            warning.contains(".gitignore"),
            "names the fix face: {warning}"
        );

        for (line, label) in [
            (".shadow/vault.enc\n", "exact line"),
            (".shadow/\n", "directory form"),
            ("*.enc\n", "glob form"),
        ] {
            std::fs::write(proj.join(".gitignore"), line).expect("write ignore");
            assert!(
                unignored_project_vault_warning(&paths).is_none(),
                "{label} covers the store"
            );
        }

        // A `.shadow/.gitignore` nested file covers on its own.
        std::fs::remove_file(proj.join(".gitignore")).expect("remove root ignore");
        std::fs::write(proj.join(".shadow/.gitignore"), "vault.enc\n").expect("nested");
        assert!(
            unignored_project_vault_warning(&paths).is_none(),
            "the nested ignore file covers the store"
        );
    }
}

/// Builds the `/vault` panel snapshot from the SESSION vault source
/// (REQ-SHADOW-040-TUI): unlocked stores list their entry metadata; with
/// nothing unlocked the panel shows the locked face. Pure data — the
/// values never cross into the panel.
#[must_use]
pub(crate) fn vault_panel_snapshot() -> shadow_tui::render::VaultPanel {
    let mut panel = shadow_tui::render::VaultPanel {
        entries: Vec::new(),
        locked: true,
        unlocking: false,
        passphrase: String::new(),
        failure: None,
        partial: None,
    };
    let Some(source) = session_vault_source() else {
        return panel;
    };
    let (rows, any_unlocked) = source.panel_rows();
    if !any_unlocked {
        return panel;
    }
    panel.entries = rows
        .into_iter()
        .map(|(scope, name, len)| shadow_tui::render::VaultPanelEntry { scope, name, len })
        .collect();
    panel.locked = false;
    panel
}

/// Applies one unlock attempt against the SESSION vault source for the
/// `/vault` panel: on success the panel lands the fresh entry rows; on
/// failure the panel carries the retryable classified line (the values
/// never surface).
pub(crate) fn vault_panel_unlock(panel: &mut shadow_tui::render::VaultPanel, passphrase: &str) {
    let Some(source) = session_vault_source() else {
        panel.set_failure("no vault store installed in this session".to_owned());
        return;
    };
    unlock_panel_with(panel, &source, passphrase);
}

/// The unlock core the production session face and the tests share (the
/// single copy of the attempt loop): every EXISTING store gets the
/// passphrase — both may open, one may open (a PARTIAL success: the panel
/// lands the rows AND names the still-locked store, whose passphrase
/// differs), none may open (the retryable classified failure). Zero
/// existing stores is its own named failure, never a blank line.
fn unlock_panel_with(
    panel: &mut shadow_tui::render::VaultPanel,
    source: &Arc<FileVaultSource>,
    passphrase: &str,
) {
    let mut any_ok = false;
    let mut still_locked = Vec::new();
    let mut last_error = String::new();
    let mut attempted = false;
    for scope in [Scope::User, Scope::Project] {
        if !source.slot_exists(scope) {
            continue;
        }
        attempted = true;
        match source.unlock(scope, passphrase) {
            Ok(()) => any_ok = true,
            Err(error) => {
                still_locked.push(scope.label());
                last_error = error;
            }
        }
    }
    if any_ok {
        let (rows, _) = source.panel_rows();
        panel.apply_unlocked(
            rows.into_iter()
                .map(|(scope, name, len)| shadow_tui::render::VaultPanelEntry { scope, name, len })
                .collect(),
        );
        if !still_locked.is_empty() {
            panel.set_partial(format!(
                "{} store still locked (its passphrase differs)",
                still_locked.join(" + ")
            ));
        }
    } else if attempted {
        panel.set_failure(last_error);
    } else {
        panel.set_failure("no vault store available in this session".to_owned());
    }
}

/// Locks every store behind the `/vault` panel's `l` face and lands the
/// locked state on the panel.
pub(crate) fn vault_panel_lock(panel: &mut shadow_tui::render::VaultPanel) {
    if let Some(source) = session_vault_source() {
        source.lock_all();
    }
    panel.apply_locked();
}

#[cfg(test)]
mod vault_panel_tests {
    use super::*;

    /// A RAII cleanup guard for a test fixture directory: removed on drop, so a
    /// test run leaves nothing under the system temp dir.
    struct TempDirGuard(std::path::PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(tag: &str) -> (PathBuf, TempDirGuard) {
        let dir =
            std::env::temp_dir().join(format!("shadow-vault-tui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir creates");
        let guard = TempDirGuard(dir.clone());
        (dir, guard)
    }

    #[test]
    fn test_vault_unlock_failure_retryable() {
        let (dir, _dir_guard) = temp_dir("unlock-retry");
        let paths = ScopePaths::resolve(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);

        let source = Arc::new(FileVaultSource::new(&paths));
        let mut panel = shadow_tui::render::VaultPanel {
            entries: Vec::new(),
            locked: true,
            unlocking: false,
            passphrase: String::new(),
            failure: None,
            partial: None,
        };
        // Wrong passphrase: classified retryable failure, zero entry data.
        unlock_panel_with(&mut panel, &source, "wrong");
        assert!(panel.unlocking, "the input row reopens for retry");
        let failure = panel.failure.clone().expect("failure line");
        assert!(
            failure.contains("vault project")
                || failure.contains("wrong passphrase")
                || failure.contains("decryption"),
            "the failure names the classified cause: {failure}"
        );
        assert!(panel.entries.is_empty(), "zero entries on failure");

        // The retry with the correct passphrase lands the entries.
        unlock_panel_with(&mut panel, &source, "pass-alpha");
        assert!(!panel.locked);
        assert_eq!(panel.entries.len(), 1);
        assert_eq!(panel.entries[0].name, "k");
        assert_eq!(panel.entries[0].scope, "project");
    }

    #[test]
    fn test_vault_unlock_partial_names_still_locked_store() {
        // Two stores with DIFFERENT passphrases: one opens, the other stays
        // locked — the panel lands the rows AND names the still-locked
        // store (a silent full-success face would send the operator hunting
        // later resolution failures). Both paths stay inside the temp dir —
        // `ScopePaths::resolve` would aim the user slot at the REAL home
        // store, and `create` overwrites.
        let (dir, _dir_guard) = temp_dir("partial-unlock");
        // Both slots inside the temp dir (the same shape `mod tests`'
        // `paths_in` builds; this module has no access to it).
        let paths = ScopePaths {
            user: Some(dir.join("user").join("vault.enc")),
            project: dir.join("proj").join(".shadow").join("vault.enc"),
        };
        std::fs::create_dir_all(dir.join("user")).expect("user dir");
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);
        let user = paths.user.as_deref().expect("user path").to_path_buf();
        let mut user_store = VaultFile::create(&user, Scope::User, "pass-beta").expect("create");
        user_store.set("u", "v").expect("set");
        drop(user_store);

        let source = Arc::new(FileVaultSource::new(&paths));
        let mut panel = shadow_tui::render::VaultPanel::default();
        unlock_panel_with(&mut panel, &source, "pass-alpha");
        assert!(!panel.locked, "the opened store lands the unlocked face");
        assert_eq!(panel.entries.len(), 1);
        let partial = panel.partial.clone().expect("partial notice");
        assert!(
            partial.contains("user") && partial.contains("locked"),
            "the notice names the still-locked store: {partial}"
        );

        // Zero existing stores: a named failure, never a blank line.
        let (empty_dir, _empty_dir_guard) = temp_dir("partial-none");
        let empty_paths = ScopePaths::resolve(&empty_dir);
        let source = Arc::new(FileVaultSource::new(&empty_paths));
        let mut panel = shadow_tui::render::VaultPanel::default();
        unlock_panel_with(&mut panel, &source, "pass-alpha");
        assert!(
            panel
                .failure
                .as_deref()
                .is_some_and(|failure| !failure.is_empty()),
            "zero stores is a named failure, never a blank red line"
        );
    }

    #[test]
    fn test_vault_tui_lock_clears_session_key() {
        let (dir, _dir_guard) = temp_dir("lock-clear");
        let paths = ScopePaths::resolve(&dir);
        let project = paths.project.clone();
        let mut store = VaultFile::create(&project, Scope::Project, "pass-alpha").expect("create");
        store.set("k", "v").expect("set");
        drop(store);

        let source = Arc::new(FileVaultSource::new(&paths));
        source.unlock(Scope::Project, "pass-alpha").expect("unlock");
        assert!(source.is_unlocked(Scope::Project));

        let mut panel = shadow_tui::render::VaultPanel::default();
        source.lock_all();
        panel.apply_locked();
        assert!(panel.locked);
        assert!(panel.entries.is_empty());
        assert!(
            !source.is_unlocked(Scope::Project),
            "the KEK cache is cleared"
        );
    }
}
