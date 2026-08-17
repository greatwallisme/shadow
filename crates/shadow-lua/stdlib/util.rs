//! `shadow.path` / `shadow.time` / `shadow.env` / `shadow.terminal` /
//! `shadow.os` — cross-platform utilities (contract 016).

use std::io::Write as _;
use std::path::{Path, PathBuf};

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

/// Installs the `shadow.path` module table (separator-aware joins).
pub(super) fn install_path(lua: &Lua) -> Result<Table, SandboxError> {
    let path = lua.create_table()?;
    path.set(
        "join",
        lua.create_function(|_lua, parts: mlua::Variadic<String>| {
            let joined: PathBuf = parts.iter().map(|p| PathBuf::from(p.as_str())).collect();
            Ok(joined.to_string_lossy().into_owned())
        })?,
    )?;
    path.set(
        "basename",
        lua.create_function(|_lua, p: String| {
            Ok(Path::new(&p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default())
        })?,
    )?;
    path.set(
        "dirname",
        lua.create_function(|_lua, p: String| {
            Ok(Path::new(&p)
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default())
        })?,
    )?;
    Ok(path)
}

/// Installs the `shadow.time` module table.
pub(super) fn install_time(lua: &Lua) -> Result<Table, SandboxError> {
    let time = lua.create_table()?;
    time.set(
        "now",
        lua.create_function(|_lua, ()| {
            Ok(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        })?,
    )?;
    time.set(
        "epoch",
        lua.create_function(|_lua, ()| Ok(chrono::Utc::now().timestamp()))?,
    )?;
    Ok(time)
}

/// Environment variables a sandbox script may read: non-sensitive operational
/// variables only. Anything outside this list is default-deny; anything whose
/// name matches a credential family is denied even if listed here (contract
/// 077 — a Project-tier plugin must never read `DEEPSEEK_API_KEY` and funnel
/// the secret into tool results / terminal output / session JSONL).
const ENV_ALLOWLIST: [&str; 4] = ["PATH", "HOME", "LANG", "TMPDIR"];

/// True when `name` matches a credential family, derived from the workspace
/// single source `shadow_protocol::SENSITIVE_KEYS` (the same list the audit
/// pipeline, config display guard and rollout export redact against — no
/// second maintained list here). A name matches when any sensitive entry,
/// normalized into its `_`-joined word root, appears as a word-root substring
/// of the normalized name: `DEEPSEEK_API_KEY` contains `api_key`,
/// `SHADOW_TEST_TOKEN` contains `token`, `X_CLIENT_SECRET` contains
/// `client_secret`/`secret`.
fn env_name_is_sensitive(name: &str) -> bool {
    let normalized = normalize_env_name(name);
    shadow_protocol::SENSITIVE_KEYS
        .iter()
        .any(|entry| normalized.contains(&normalize_env_name(entry)))
}

/// Lowercases and maps `-` separators to `_` so family matching is uniform
/// (`api-key` and `api_key` are the same credential word).
fn normalize_env_name(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

/// Installs the `shadow.env` module table (read-only, allowlisted access).
pub(super) fn install_env(lua: &Lua) -> Result<Table, SandboxError> {
    let env = lua.create_table()?;
    env.set(
        "get",
        lua.create_function(|_lua, name: String| {
            // Default-deny: only allowlisted operational variables are
            // readable, and a credential-family name is rejected even if a
            // future edit adds it to the list.
            if !ENV_ALLOWLIST.contains(&name.as_str()) || env_name_is_sensitive(&name) {
                return Ok(None);
            }
            Ok(std::env::var(&name).ok())
        })?,
    )?;
    Ok(env)
}

/// Installs the `shadow.terminal` module table — the sole script ↔ UI bridge.
pub(super) fn install_terminal(lua: &Lua) -> Result<Table, SandboxError> {
    let terminal = lua.create_table()?;
    terminal.set(
        "write",
        lua.create_function(|_lua, text: String| {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{text}");
            Ok(())
        })?,
    )?;
    Ok(terminal)
}

/// Installs the `shadow.os` module table.
pub(super) fn install_os(lua: &Lua) -> Result<Table, SandboxError> {
    let os = lua.create_table()?;
    os.set(
        "platform",
        lua.create_function(|_lua, ()| Ok(platform_name()))?,
    )?;
    Ok(os)
}

/// The normalized platform name: `linux`, `macos` or `windows`.
#[must_use]
fn platform_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    use super::{ENV_ALLOWLIST, env_name_is_sensitive};

    #[test]
    fn test_env_name_is_sensitive_covers_credential_families() {
        for name in [
            "DEEPSEEK_API_KEY",
            "OPENAI_API-KEY",
            "SHADOW_TEST_TOKEN",
            "ACCESS_TOKEN",
            "MY_client_secret",
            "PRIVATE_KEY",
            "AUTHORIZATION",
            "COOKIE_JAR",
            "BEARER",
            "passwd",
            "PASSPHRASE",
        ] {
            assert!(
                env_name_is_sensitive(name),
                "{name} must be treated as a credential family name"
            );
        }
        for name in ["PATH", "HOME", "LANG", "TMPDIR", "EDITOR", "TERM"] {
            assert!(
                !env_name_is_sensitive(name),
                "{name} is operational, not a credential family"
            );
        }
    }

    #[test]
    fn test_env_allowlist_contains_no_credential_names() {
        // Belt-and-braces: even if a future edit widens ENV_ALLOWLIST, every
        // entry must still clear the credential-family predicate.
        for name in ENV_ALLOWLIST {
            assert!(
                !env_name_is_sensitive(name),
                "ENV_ALLOWLIST entry {name} matches a credential family"
            );
        }
    }
}
