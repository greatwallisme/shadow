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
/// escapes: absolute paths, parent traversal, drive prefixes, and — by
/// symlink-resolving each component — any path that leaves the root through a
/// link (e.g. `<root>/leak -> /etc/passwd`).
///
/// The check walks from the canonical root through each component; a symlink
/// component is canonicalized and must stay under the root, and a component
/// that does not exist (a not-yet-created `write_file` target) stops the walk
/// once its existing prefix has been verified. This closes the obvious escape;
/// an attacker with write access to the sandbox root could still swap a link
/// between the check and the read (TOCTOU), which is out of scope for the
/// in-process v1 sandbox.
fn resolve(root: &Path, input: &str) -> Result<PathBuf, mlua::Error> {
    let escapes = Path::new(input).components().any(|component| {
        matches!(
            component,
            Component::RootDir | Component::ParentDir | Component::Prefix(_)
        )
    });
    if escapes {
        return Err(escape_error(input));
    }
    let real_root = std::fs::canonicalize(root)
        .map_err(|e| mlua::Error::RuntimeError(format!("sandbox root is not readable: {e}")))?;
    if !canonical_within(&real_root, Path::new(input)) {
        return Err(escape_error(input));
    }
    Ok(root.join(input))
}

/// True when `input` (a validated relative path) resolves to a real path that
/// stays inside `real_root`. Each component is walked from the canonical root;
/// symlinks are canonicalized and must remain in-bounds, and the first missing
/// component stops the walk with its existing prefix already verified.
fn canonical_within(real_root: &Path, input: &Path) -> bool {
    let mut cursor = real_root.to_path_buf();
    for component in input.components() {
        let candidate = cursor.join(component.as_os_str());
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                // Resolve the link and continue the walk from its real target,
                // so a link that itself resolves in-bounds cannot hide an
                // out-of-bounds entry beneath it (e.g. root/vendor/a -> real,
                // with real/leak -> /etc). A dangling symlink (which a later
                // write would follow) is rejected, not skipped.
                let Ok(real) = std::fs::canonicalize(&candidate) else {
                    return false;
                };
                if !real.starts_with(real_root) {
                    return false;
                }
                cursor = real;
            }
            Ok(_) => cursor = candidate,
            Err(_) => {
                // The component does not exist; nothing beneath it can be a
                // filesystem entry, so the verified in-bounds prefix stands.
                return true;
            }
        }
    }
    cursor.starts_with(real_root)
}

fn escape_error(input: &str) -> mlua::Error {
    mlua::Error::RuntimeError(format!("path `{input}` escapes the sandbox root"))
}
