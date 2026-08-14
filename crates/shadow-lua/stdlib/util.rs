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

/// Installs the `shadow.env` module table (read-only environment access).
pub(super) fn install_env(lua: &Lua) -> Result<Table, SandboxError> {
    let env = lua.create_table()?;
    env.set(
        "get",
        lua.create_function(|_lua, name: String| Ok(std::env::var(&name).ok()))?,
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
