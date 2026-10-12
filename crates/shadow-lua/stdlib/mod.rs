//! Cross-platform `shadow.*` standard library (contract 016).
//!
//! The 15 modules (`fs` / `path` / `process` / `http` / `json` / `regex` /
//! `glob` / `time` / `env` / `terminal` / `hashing` / `strings` / `compression`
//! / `os` / `vault`) are the only system access a sandbox script has. The same script
//! behaves identically on linux / macOS / windows: platform differences are
//! confined to the abstractions in `process` (cmd-vs-sh) and `path`
//! (separators).
//!
//! Trust tiering (contract 015): the safe whitelist modules are available at
//! every tier; the privileged `process` / `http` / `vault` modules only exist
//! in a global-tier sandbox.

pub(super) mod fs;
mod http;
mod process;
mod text;
mod util;
pub(super) mod vault;

use std::sync::Arc;

use mlua::{Lua, Table};

use crate::sandbox::{SandboxError, SandboxLimits, SandboxTier};

/// Installs every tier-appropriate module into the `shadow` table. The roots
/// slice is the ordered fs/glob root sequence (primary first;
/// REQ-SHADOW-037-FSROOTS).
pub(crate) fn install_shadow_modules(
    lua: &Lua,
    tier: SandboxTier,
    roots: &[std::path::PathBuf],
    shadow: &Table,
    limits: &SandboxLimits,
    vault: Option<&Arc<dyn crate::sandbox::VaultResolver>>,
) -> Result<(), SandboxError> {
    let roots = Arc::new(roots.to_vec());
    // Every blocking native face carries the sandbox timeout (third-party
    // review L-1: the instruction hook cannot fire inside a native call, so
    // fs/glob/compression were a deadline gap — the same discipline the
    // privileged process/http modules already follow).
    shadow.set("fs", fs::install(lua, &roots, limits.timeout)?)?;
    shadow.set("path", util::install_path(lua)?)?;
    shadow.set("json", text::install_json(lua)?)?;
    shadow.set("regex", text::install_regex(lua)?)?;
    shadow.set("glob", text::install_glob(lua, &roots, limits.timeout)?)?;
    shadow.set("time", util::install_time(lua)?)?;
    shadow.set("env", util::install_env(lua)?)?;
    shadow.set("terminal", util::install_terminal(lua)?)?;
    shadow.set("hashing", text::install_hashing(lua)?)?;
    shadow.set("strings", text::install_strings(lua)?)?;
    shadow.set(
        "compression",
        text::install_compression(lua, limits.timeout)?,
    )?;
    shadow.set("os", util::install_os(lua)?)?;
    if tier == SandboxTier::Global {
        // The privileged modules are bounded by the sandbox timeout too, so a
        // blocking subprocess or HTTP call cannot outlive the script deadline
        // (the instruction-hook watchdog cannot interrupt a native call).
        shadow.set("process", process::install(lua, limits.timeout)?)?;
        shadow.set("vault", vault::install(lua, vault)?)?;
        shadow.set("http", http::install(lua, limits.timeout)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
