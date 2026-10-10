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
//! the stand-in), it is replaced by the chunk's return value unless that
//! is nil, and it is ROLLED BACK when the chunk errors — a failed load
//! leaves the cache untouched, so a later require retries (stock Lua
//! touches `package.loaded` only after the loader returns).
//!
//! The module source is read through the SAME symlink boundary as
//! `shadow.fs` (a link that resolves outside the module root is refused),
//! and the read carries the shared `Deadline` + chunked read-cap discipline
//! (the instruction hook cannot fire inside a native call, and the Rust-side
//! allocation sits outside the Lua memory ceiling).

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mlua::{Lua, Value};

use crate::sandbox::SandboxError;

/// The named-registry slot holding the per-VM module cache.
const MODULE_CACHE_KEY: &str = "__shadow_module_cache";

/// Installs the `require` global over the module root (the script directory).
///
/// # Errors
///
/// Returns an error when the cache table or the global cannot be installed.
pub(crate) fn install_require(
    lua: &Lua,
    module_root: &Path,
    sandbox_timeout: Duration,
) -> Result<(), SandboxError> {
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
        let source = read_module_source(&path, sandbox_timeout)?;
        // Lua 5.4 package.loaded discipline: the stand-in goes in BEFORE
        // the chunk runs, so a cyclic require sees `true` instead of looping.
        cache.set(name.as_str(), true)?;
        let value = match lua
            .load(&source)
            .set_name(format!("@{}", path.display()))
            .eval::<Value>()
        {
            Ok(value) => value,
            // Roll the stand-in back out: a failed load must stay retryable
            // (the cache keeps NO trace of it, exactly like stock Lua, where
            // a loader error longjmps past the `package.loaded` write).
            Err(error) => {
                cache.set(name.as_str(), Value::Nil)?;
                return Err(error);
            }
        };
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
            "require: invalid module name `{}` (non-empty dotted segments of \
             [A-Za-z0-9_-] only)",
            echoed_name(name)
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

/// The echo of a script-supplied name inside an error message: control
/// characters become `?` and the echo is capped, so a hostile or oversized
/// name cannot ride the (uncapped) tool error face verbatim. 64 chars is
/// far above any real module name and matches the tool-name length bound.
fn echoed_name(name: &str) -> String {
    let mut echoed: String = name
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if echoed.chars().count() > 64 {
        echoed = echoed.chars().take(64).collect();
        echoed.push_str("...(truncated)");
    }
    echoed
}

/// Maps validated segments to the first existing candidate under `root`:
/// one segment takes ONLY the `<root>/<seg>/init.lua` form (the top-level
/// `<root>/<seg>.lua` entry file is not requireable); more segments try
/// `<root>/<a/b...>.lua` then `<root>/<a/b...>/init.lua`. The winner must
/// ALSO canonicalize inside the canonical root — `is_file` alone follows
/// symlinks, and a link escaping the module root is exactly the shape
/// `shadow.fs` refuses for the same path (one boundary, both faces).
fn resolve_module_path(root: &Path, segments: &[&str]) -> Option<PathBuf> {
    let real_root = std::fs::canonicalize(root).ok()?;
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
        .find(|path| {
            path.is_file()
                && std::fs::canonicalize(path).is_ok_and(|real| real.starts_with(&real_root))
        })
}

/// Reads a module source under the shared native-call discipline (LU-4 +
/// review L-1): the Rust-side allocation sits outside the Lua memory
/// ceiling, so the read is size-preflighted from metadata, then performed
/// in deadline-checked chunks with the cap enforced mid-read — the same
/// shape `shadow.fs.read_file` uses (an atomic whole-file read is the
/// banned shape: it can neither be deadline-checked nor bounded mid-read).
fn read_module_source(path: &Path, sandbox_timeout: Duration) -> Result<String, mlua::Error> {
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
    let deadline = crate::stdlib::fs::Deadline::new(sandbox_timeout);
    deadline.check()?;
    let mut file = std::fs::File::open(path)
        .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", path.display())))?;
    let mut out = Vec::new();
    // Heap, not stack (clippy large-stack-arrays): 256 KiB is far past the
    // 16 KiB local-array lint bound.
    let mut chunk = vec![0_u8; crate::stdlib::fs::DEADLINE_CHUNK_BYTES];
    loop {
        deadline.check()?;
        let read = file
            .read(&mut chunk)
            .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", path.display())))?;
        if read == 0 {
            break;
        }
        if out.len() + read > cap as usize {
            return Err(mlua::Error::RuntimeError(format!(
                "{}: read exceeded the {cap}-byte cap",
                path.display()
            )));
        }
        out.extend_from_slice(&chunk[..read]);
    }
    String::from_utf8(out)
        .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", path.display())))
}

/// The named miss error: module name plus the searched root, so a missing
/// module tells the script author where modules must live. The name echo
/// goes through the same cap as the invalid-name face — a validated name
/// carries no control characters, but its LENGTH is still script-supplied.
fn module_not_found(name: &str, root: &Path) -> String {
    format!(
        "module '{}' not found under the script module root {}",
        echoed_name(name),
        root.display()
    )
}
