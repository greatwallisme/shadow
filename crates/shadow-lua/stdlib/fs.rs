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
/// with the core tool family's text-read cap (64 MiB). Shared with the
/// `require` module-source load face (the same Rust-side-allocation shape).
pub(crate) const FS_READ_CAP_BYTES: u64 = 64 * 1024 * 1024;

/// How many bytes one deadline-checked read step collects before re-checking
/// the sandbox deadline. Small enough that a FIFO fed by an immortal writer
/// trips the deadline within one poll interval of its firing; large enough
/// that the check cost stays negligible on regular files. Shared with the
/// `require` module-source read face (the same blocking-native-call shape).
pub(crate) const DEADLINE_CHUNK_BYTES: usize = 256 * 1024;

/// The sandbox deadline as seen by one native call: the instruction hook
/// CANNOT fire while Lua is inside a native function (contract 227's gap,
/// third-party review L-1), so every blocking stdlib face carries its own
/// wall-clock check. `timeout == Duration::ZERO` is the unbounded sandbox
/// (`SandboxLimits::timeout` semantics) and never trips.
#[derive(Clone, Copy)]
pub(crate) struct Deadline {
    started: Instant,
    timeout: Duration,
}

impl Deadline {
    pub(crate) fn new(timeout: Duration) -> Self {
        Self {
            started: Instant::now(),
            timeout,
        }
    }

    /// Errors when the sandbox deadline has passed. The message matches the
    /// instruction-hook timeout family so a native-call kill classifies as
    /// the same limit face.
    pub(crate) fn check(&self) -> Result<(), mlua::Error> {
        if !self.timeout.is_zero() && self.started.elapsed() >= self.timeout {
            return Err(mlua::Error::RuntimeError(
                "sandbox timeout exceeded (native call)".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Installs the `shadow.fs` module table over the ordered root sequence
/// (primary first; REQ-SHADOW-037-FSROOTS).
pub(super) fn install(
    lua: &Lua,
    roots: &Arc<Vec<PathBuf>>,
    sandbox_timeout: Duration,
) -> Result<Table, SandboxError> {
    let fs = lua.create_table()?;
    let read_roots = Arc::clone(roots);
    fs.set(
        "read_file",
        lua.create_function(move |_lua, path: String| {
            let target = resolve_read(&read_roots, &path)?;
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
    let write_roots = Arc::clone(roots);
    fs.set(
        "write_file",
        lua.create_function(move |_lua, (path, content): (String, String)| {
            let target = resolve_write(&write_roots, &path)?;
            let deadline = Deadline::new(sandbox_timeout);
            deadline.check()?;
            std::fs::write(&target, content.as_bytes())
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            Ok(())
        })?,
    )?;
    let list_roots = Arc::clone(roots);
    fs.set(
        "list_dir",
        lua.create_function(move |_lua, path: String| {
            let target = resolve_read(&list_roots, &path)?;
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
    // Metadata probe (2026-10-24, the planning plugin's mtime need).
    let stat_roots = Arc::clone(roots);
    fs.set(
        "stat",
        lua.create_function(move |lua, path: String| {
            stat_entry(lua, &stat_roots, &path, sandbox_timeout)
        })?,
    )?;
    Ok(fs)
}

/// The `shadow.fs.stat` body: one metadata probe under the read-root order.
///
/// A target outside every root is the same not-found error the read face
/// produces — never an existence oracle. `mtime` is epoch SECONDS (fractional),
/// the unit every caller compares against; `mtime_ns` carries the nanosecond
/// part so two writes inside one second can still be ordered.
fn stat_entry(
    lua: &Lua,
    roots: &[PathBuf],
    path: &str,
    sandbox_timeout: Duration,
) -> Result<Table, mlua::Error> {
    let target = resolve_read(roots, path)?;
    let deadline = Deadline::new(sandbox_timeout);
    deadline.check()?;
    let meta = std::fs::symlink_metadata(&target)
        .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
    let file_type = meta.file_type();
    let kind = if file_type.is_dir() {
        "dir"
    } else if file_type.is_symlink() {
        "symlink"
    } else if file_type.is_file() {
        "file"
    } else {
        "other"
    };
    let epoch = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let table = lua.create_table()?;
    table.set("kind", kind)?;
    table.set("size", meta.len())?;
    table.set(
        "mtime",
        epoch.as_ref().map_or(0.0, std::time::Duration::as_secs_f64),
    )?;
    table.set(
        "mtime_ns",
        epoch.as_ref().map_or(0, std::time::Duration::subsec_nanos),
    )?;
    Ok(table)
}

/// Resolves a script-supplied path against the ordered root sequence,
/// rejecting escapes: absolute paths, parent traversal, drive prefixes, and —
/// by symlink-resolving each component — any path that leaves a root through
/// a link (e.g. `<root>/leak -> /etc/passwd`).
///
/// The shape check runs once up front; the per-root walk verifies from the
/// canonical root through each component — a symlink component is
/// canonicalized and must stay under that root, and a component that does not
/// exist (a not-yet-created `write_file` target) stops the walk once its
/// existing prefix has been verified. This closes the obvious escape; an
/// attacker with write access to a root could still swap a link between the
/// check and the read (TOCTOU), which is out of scope for the in-process v1
/// sandbox.
fn checked_shape(input: &str) -> Result<(), mlua::Error> {
    let escapes = Path::new(input).components().any(|component| {
        matches!(
            component,
            Component::RootDir | Component::ParentDir | Component::Prefix(_)
        )
    });
    if escapes {
        return Err(escape_error(input));
    }
    Ok(())
}

/// Read-face resolution: the first root (in order) holding an EXISTING
/// in-bounds target wins; when no root has one, the not-found error names
/// how many roots were actually searched — and when NO root is readable the
/// error says so (the write face's "sandbox root is not readable" discipline,
/// so a removed root is never misdiagnosed as a missing path).
fn resolve_read(roots: &[PathBuf], input: &str) -> Result<PathBuf, mlua::Error> {
    checked_shape(input)?;
    let mut searched = 0usize;
    let mut last_error = None;
    for root in roots {
        match std::fs::canonicalize(root) {
            Ok(real_root) => {
                searched += 1;
                if canonical_within(&real_root, Path::new(input))
                    && root.join(input).symlink_metadata().is_ok()
                {
                    return Ok(root.join(input));
                }
            }
            Err(error) => last_error = Some(error),
        }
    }
    if searched == 0 {
        return Err(mlua::Error::RuntimeError(format!(
            "none of the {} sandbox roots is readable: {}",
            roots.len(),
            last_error.map_or_else(
                || "no roots configured".to_owned(),
                |error| error.to_string(),
            )
        )));
    }
    Err(mlua::Error::RuntimeError(format!(
        "path `{input}` not found under any of the {searched} sandbox roots"
    )))
}

/// Write-face resolution: an existing in-bounds target is rewritten in place
/// (same order as the read face); a brand-new path lands in the PRIMARY
/// root — but only when it stays in-bounds there, so a dangling in-root
/// symlink is still rejected instead of being written through.
fn resolve_write(roots: &[PathBuf], input: &str) -> Result<PathBuf, mlua::Error> {
    checked_shape(input)?;
    for root in roots {
        let Ok(real_root) = std::fs::canonicalize(root) else {
            continue;
        };
        if canonical_within(&real_root, Path::new(input))
            && root.join(input).symlink_metadata().is_ok()
        {
            return Ok(root.join(input));
        }
    }
    let primary = &roots[0];
    let real_root = std::fs::canonicalize(primary)
        .map_err(|e| mlua::Error::RuntimeError(format!("sandbox root is not readable: {e}")))?;
    if canonical_within(&real_root, Path::new(input)) {
        Ok(primary.join(input))
    } else {
        Err(escape_error(input))
    }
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
