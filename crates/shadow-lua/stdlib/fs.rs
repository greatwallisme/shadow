//! `shadow.fs` — file reads/writes confined to the sandbox root (contract 016).

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

/// Installs the `shadow.fs` module table.
pub(super) fn install(lua: &Lua, root: &Arc<PathBuf>) -> Result<Table, SandboxError> {
    let fs = lua.create_table()?;
    let read_root = Arc::clone(root);
    fs.set(
        "read_file",
        lua.create_function(move |_lua, path: String| {
            let target = resolve(&read_root, &path)?;
            std::fs::read_to_string(&target)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))
        })?,
    )?;
    let write_root = Arc::clone(root);
    fs.set(
        "write_file",
        lua.create_function(move |_lua, (path, content): (String, String)| {
            let target = resolve(&write_root, &path)?;
            std::fs::write(&target, &content)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            Ok(())
        })?,
    )?;
    let list_root = Arc::clone(root);
    fs.set(
        "list_dir",
        lua.create_function(move |_lua, path: String| {
            let target = resolve(&list_root, &path)?;
            let entries = std::fs::read_dir(&target)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            let mut names = Vec::new();
            for entry in entries {
                names.push(
                    entry
                        .map_err(mlua::Error::external)?
                        .file_name()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            names.sort();
            Ok(names)
        })?,
    )?;
    Ok(fs)
}

/// Resolves a script-supplied path against the sandbox root, rejecting
/// escapes (absolute paths, parent traversal, drive prefixes).
fn resolve(root: &Path, input: &str) -> Result<PathBuf, mlua::Error> {
    let escapes = Path::new(input).components().any(|component| {
        matches!(
            component,
            Component::RootDir | Component::ParentDir | Component::Prefix(_)
        )
    });
    if escapes {
        return Err(mlua::Error::RuntimeError(format!(
            "path `{input}` escapes the sandbox root"
        )));
    }
    Ok(root.join(input))
}
