//! The host-controlled `require` module face (REQ-SHADOW-037-MODULES).
//!
//! The sandbox has no C `package` system — arbitrary code loading (`load`,
//! `dofile`, `loadfile`) stays removed at the hide list. `require` is the ONE
//! code-loading face a script gets: a dotted module name maps into the script
//! root's subdirectories (`a.b` → `<root>/a/b.lua`, then `<root>/a/b/init.lua`;
//! a single segment only takes the `<root>/a/init.lua` form), so a top-level
//! entry file is structurally unreachable from `require` — top-level `*.lua`
//! files are the startup-loading entries and nothing else.
//!
//! Modules execute in the SAME VM, so the deadline hook, the memory ceiling
//! and the coroutine guards apply to module code by construction (no second
//! execution path is introduced). Return values cache per VM in a named
//! registry table with the Lua 5.4 `package.loaded` discipline: a `true`
//! stand-in is stored before the chunk runs (cyclic requires resolve to
//! the stand-in) and is replaced by the chunk's return value unless that
//! is nil.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mlua::{Lua, Value};

use crate::sandbox::SandboxError;

/// The named-registry slot holding the per-VM module cache.
const MODULE_CACHE_KEY: &str = "__shadow_module_cache";

/// Installs the `require` global over the module root (the script directory).
///
/// # Errors
///
/// Returns an error when the cache table or the global cannot be installed.
pub(crate) fn install_require(lua: &Lua, module_root: &Path) -> Result<(), SandboxError> {
    let cache = lua.create_table()?;
    lua.set_named_registry_value(MODULE_CACHE_KEY, cache)?;
    let root = Arc::new(module_root.to_path_buf());
    let require = lua.create_function(move |lua, name: String| {
        let segments = parse_module_name(&name)?;
        let cache: mlua::Table = lua.named_registry_value(MODULE_CACHE_KEY)?;
        match cache.get(name.as_str()) {
            Ok(hit) if !matches!(hit, Value::Nil) => return Ok(hit),
            _ => {}
        }
        let path = resolve_module_path(&root, &segments)
            .ok_or_else(|| mlua::Error::RuntimeError(module_not_found(&name, &root)))?;
        let source = read_module_source(&path)?;
        // Lua 5.4 package.loaded discipline: the stand-in goes in BEFORE
        // the chunk runs, so a cyclic require sees `true` instead of looping.
        cache.set(name.as_str(), true)?;
        let value = lua
            .load(&source)
            .set_name(format!("@{}", path.display()))
            .eval::<Value>()?;
        let stored = if matches!(value, Value::Nil) {
            Value::Boolean(true)
        } else {
            value.clone()
        };
        cache.set(name.as_str(), stored)?;
        Ok(value)
    })?;
    lua.globals().set("require", require)?;
    Ok(())
}

/// Splits and shape-validates a dotted module name: every segment must be
/// non-empty and consist of `[A-Za-z0-9_-]` only — which structurally
/// excludes path separators, `..` components, absolute prefixes and drive
/// letters, so a validated name can never traverse out of the module root.
fn parse_module_name(name: &str) -> Result<Vec<&str>, mlua::Error> {
    let invalid = || {
        mlua::Error::RuntimeError(format!(
            "require: invalid module name `{name}` (non-empty dotted segments of \
             [A-Za-z0-9_-] only)"
        ))
    };
    if name.is_empty() {
        return Err(invalid());
    }
    let segments: Vec<&str> = name.split('.').collect();
    for segment in &segments {
        if segment.is_empty()
            || !segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(invalid());
        }
    }
    Ok(segments)
}

/// Maps validated segments to the first existing candidate under `root`:
/// one segment takes ONLY the `<root>/<seg>/init.lua` form (the top-level
/// `<root>/<seg>.lua` entry file is not requireable); more segments try
/// `<root>/<a/b...>.lua` then `<root>/<a/b...>/init.lua`.
fn resolve_module_path(root: &Path, segments: &[&str]) -> Option<PathBuf> {
    let mut joined = PathBuf::new();
    for segment in segments {
        joined.push(segment);
    }
    let candidates: Vec<PathBuf> = if segments.len() == 1 {
        vec![joined.join("init.lua")]
    } else {
        let mut with_extension = joined.clone();
        with_extension.set_extension("lua");
        vec![with_extension, joined.join("init.lua")]
    };
    candidates
        .into_iter()
        .map(|candidate| root.join(candidate))
        .find(|path| path.is_file())
}

/// Reads a module source with the shared read cap (LU-4): the Rust-side
/// allocation sits outside the Lua memory ceiling, so the load face needs its
/// own bound before reading.
fn read_module_source(path: &Path) -> Result<String, mlua::Error> {
    let cap = crate::stdlib::fs::FS_READ_CAP_BYTES;
    let length = std::fs::metadata(path)
        .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", path.display())))?
        .len();
    if length > cap {
        return Err(mlua::Error::RuntimeError(format!(
            "{}: module source is {length} bytes, above the {cap}-byte read cap",
            path.display()
        )));
    }
    std::fs::read_to_string(path)
        .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", path.display())))
}

/// The named miss error: module name plus the searched root, so a missing
/// module tells the script author where modules must live.
fn module_not_found(name: &str, root: &Path) -> String {
    format!(
        "module '{name}' not found under the script module root {}",
        root.display()
    )
}
