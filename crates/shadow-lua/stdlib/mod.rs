//! Cross-platform `shadow.*` standard library (contract 016).
//!
//! The 14 modules (`fs` / `path` / `process` / `http` / `json` / `regex` /
//! `glob` / `time` / `env` / `terminal` / `hashing` / `strings` / `compression`
//! / `os`) are the only system access a sandbox script has. The same script
//! behaves identically on linux / macOS / windows: platform differences are
//! confined to the abstractions in `process` (cmd-vs-sh) and `path`
//! (separators).
//!
//! Trust tiering (contract 015): the safe whitelist modules are available at
//! every tier; the privileged `process` and `http` modules only exist in a
//! global-tier sandbox.

mod fs;
mod http;
mod process;
mod text;
mod util;

use std::path::Path;
use std::sync::Arc;

use mlua::{Lua, Table};

use crate::sandbox::{SandboxError, SandboxTier};

/// Installs every tier-appropriate module into the `shadow` table.
pub(crate) fn install_shadow_modules(
    lua: &Lua,
    tier: SandboxTier,
    root: &Path,
    shadow: &Table,
) -> Result<(), SandboxError> {
    let root = Arc::new(root.to_path_buf());
    shadow.set("fs", fs::install(lua, &root)?)?;
    shadow.set("path", util::install_path(lua)?)?;
    shadow.set("json", text::install_json(lua)?)?;
    shadow.set("regex", text::install_regex(lua)?)?;
    shadow.set("glob", text::install_glob(lua, &root)?)?;
    shadow.set("time", util::install_time(lua)?)?;
    shadow.set("env", util::install_env(lua)?)?;
    shadow.set("terminal", util::install_terminal(lua)?)?;
    shadow.set("hashing", text::install_hashing(lua)?)?;
    shadow.set("strings", text::install_strings(lua)?)?;
    shadow.set("compression", text::install_compression(lua)?)?;
    shadow.set("os", util::install_os(lua)?)?;
    if tier == SandboxTier::Global {
        shadow.set("process", process::install(lua)?)?;
        shadow.set("http", http::install(lua)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
