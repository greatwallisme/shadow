//! `shadow.fs` — file reads/writes confined to the sandbox root (contract 016).

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

/// The byte cap on one `shadow.fs.read_file` call (LU-4, third-party review
/// 2026-10-05): the Rust-side allocation a native read performs is outside
/// the Lua memory ceiling, so the read face needs its own bound. Aligned
/// with the core tool family's text-read cap (64 MiB).
pub(super) const FS_READ_CAP_BYTES: u64 = 64 * 1024 * 1024;

/// How many bytes one deadline-checked read step collects before re-checking
/// the sandbox deadline. Small enough that a FIFO fed by an immortal writer
/// trips the deadline within one poll interval of its firing; large enough
/// that the check cost stays negligible on regular files.
const DEADLINE_CHUNK_BYTES: usize = 256 * 1024;

/// The sandbox deadline as seen by one native call: the instruction hook
/// CANNOT fire while Lua is inside a native function (contract 227's gap,
/// third-party review L-1), so every blocking stdlib face carries its own
/// wall-clock check. `timeout == Duration::ZERO` is the unbounded sandbox
/// (`SandboxLimits::timeout` semantics) and never trips.
#[derive(Clone, Copy)]
pub(super) struct Deadline {
    started: Instant,
    timeout: Duration,
}

impl Deadline {
    pub(super) fn new(timeout: Duration) -> Self {
        Self {
            started: Instant::now(),
            timeout,
        }
    }

    /// Errors when the sandbox deadline has passed. The message matches the
    /// instruction-hook timeout family so a native-call kill classifies as
    /// the same limit face.
    pub(super) fn check(&self) -> Result<(), mlua::Error> {
        if !self.timeout.is_zero() && self.started.elapsed() >= self.timeout {
            return Err(mlua::Error::RuntimeError(
                "sandbox timeout exceeded (native call)".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Installs the `shadow.fs` module table.
pub(super) fn install(
    lua: &Lua,
    root: &Arc<PathBuf>,
    sandbox_timeout: Duration,
) -> Result<Table, SandboxError> {
    let fs = lua.create_table()?;
    let read_root = Arc::clone(root);
    fs.set(
        "read_file",
        lua.create_function(move |_lua, path: String| {
            let target = resolve(&read_root, &path)?;
            let deadline = Deadline::new(sandbox_timeout);
            deadline.check()?;
            // Size preflight for regular files: an over-cap file is refused
            // from its METADATA before any allocation. Non-regular targets
            // (a FIFO the script created) skip the preflight and rely on the
            // chunked deadline-checked loop below.
            if let Ok(meta) = std::fs::metadata(&target)
                && meta.is_file()
                && meta.len() > FS_READ_CAP_BYTES
            {
                return Err(mlua::Error::RuntimeError(format!(
                    "{}: file is {} bytes, above the {FS_READ_CAP_BYTES}-byte read cap",
                    target.display(),
                    meta.len()
                )));
            }
            let mut file = std::fs::File::open(&target)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            let mut out = Vec::new();
            // Heap, not stack (clippy large-stack-arrays): 256 KiB is far
            // past the 16 KiB local-array lint bound.
            let mut chunk = vec![0_u8; DEADLINE_CHUNK_BYTES];
            loop {
                deadline.check()?;
                let read = file
                    .read(&mut chunk)
                    .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
                if read == 0 {
                    break;
                }
                if out.len() + read > FS_READ_CAP_BYTES as usize {
                    return Err(mlua::Error::RuntimeError(format!(
                        "{}: read exceeded the {FS_READ_CAP_BYTES}-byte cap",
                        target.display()
                    )));
                }
                out.extend_from_slice(&chunk[..read]);
            }
            String::from_utf8(out)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))
        })?,
    )?;
    let write_root = Arc::clone(root);
    fs.set(
        "write_file",
        lua.create_function(move |_lua, (path, content): (String, String)| {
            let target = resolve(&write_root, &path)?;
            let deadline = Deadline::new(sandbox_timeout);
            deadline.check()?;
            std::fs::write(&target, content.as_bytes())
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            Ok(())
        })?,
    )?;
    let list_root = Arc::clone(root);
    fs.set(
        "list_dir",
        lua.create_function(move |_lua, path: String| {
            let target = resolve(&list_root, &path)?;
            let deadline = Deadline::new(sandbox_timeout);
            deadline.check()?;
            let entries = std::fs::read_dir(&target)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            let mut names = Vec::new();
            for entry in entries {
                deadline.check()?;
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
