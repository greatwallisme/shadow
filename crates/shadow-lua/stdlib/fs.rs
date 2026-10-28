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
            // The denylist gate. `resolve_write` returns a path under exactly
            // one of `write_roots`; pick THAT root so the component match is
            // measured from the same base the write will land in.
            if let Some(real) = write_roots
                .iter()
                .filter(|root| target.starts_with(root))
                .find_map(|root| std::fs::canonicalize(root).ok())
            {
                deny_sensitive(&real, &target)?;
            }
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
    install_mkdir(lua, &fs, roots, sandbox_timeout)?;
    Ok(fs)
}

/// The `mkdir` face (2026-10-28). Before it existed a Lua plugin had NO way to
/// create a directory: `write_file` cannot make parents and `shadow.process`
/// (the only face that could run `mkdir`) is Global-tier only, so a project
/// plugin could not persist anything into the project.
fn install_mkdir(
    lua: &Lua,
    fs: &Table,
    roots: &Arc<Vec<PathBuf>>,
    sandbox_timeout: Duration,
) -> Result<(), SandboxError> {
    let mkdir_roots = Arc::clone(roots);
    fs.set(
        "mkdir",
        lua.create_function(move |_lua, path: String| {
            let deadline = Deadline::new(sandbox_timeout);
            deadline.check()?;
            mkdir_entry(&mkdir_roots, &path, sandbox_timeout)
        })?,
    )?;
    Ok(())
}

/// The `shadow.fs.mkdir` body: creates `input` (all missing levels) under an
/// anchor root, verifying as it goes (REQ-SHADOW-037-FSROOTS).
///
/// ANCHOR: when no component of the path exists yet, "the nearest root" is
/// meaningless — every root exists, so every root qualifies. Creation
/// therefore anchors on the SESSION PROJECT ROOT (`roots[1]`), falling back to
/// the primary root when the sequence has only one entry. The principle:
/// observable writes follow the read-face root order, but an UNOBSERVABLE
/// creation must declare its anchor — and the project root is the declared
/// anchor for project artifacts. This is structural, not incidental:
/// `extra_roots` always begins with the session cwd (`run.rs`), and the
/// sandbox builds `roots = [module dir] ++ extra_roots`, so `roots[1]` IS the
/// project root.
///
/// The deepest canonically-resolvable ancestor is verified in-bounds
/// first — a symlinked ancestor cannot hide, because it resolves for real. Every
/// component below it does not exist yet, so it cannot be a symlink. Each level
/// is then created with `create_dir` (never `create_dir_all`, which would build
/// through an unverified chain) and re-canonicalized before the next step, so a
/// concurrent swap is caught on the very next level. The residual window between
/// one verify and its `create_dir` is the same TOCTOU class the read face
/// documents as out of scope for the in-process v1 sandbox; it is bounded here
/// by the per-level recheck and undone by the rollback below.
///
/// On any failure the levels this call created are removed again (an already
/// existing directory is never removed — only what we made).
fn mkdir_entry(
    roots: &[PathBuf],
    input: &str,
    sandbox_timeout: Duration,
) -> Result<(), mlua::Error> {
    checked_shape(input)?;
    let relative = Path::new(input);
    if relative.as_os_str().is_empty() {
        return Err(mlua::Error::RuntimeError("mkdir: empty path".to_owned()));
    }

    // Which root owns this creation? A root that ALREADY HOLDS the parent
    // directory wins (that is "create where it lives", the read-face order);
    // otherwise the declared anchor is the project root.
    //
    // The existence test is load-bearing and must not lean on
    // `canonical_within`: that predicate returns `true` for the first missing
    // component (it only claims a verified in-bounds PREFIX), so using it
    // alone would hand every root the parent and always pick the module
    // directory — the exact defect this face exists to fix.
    let anchor_index = {
        let mut chosen = None;
        if let Some(parent) = relative
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            for (index, root) in roots.iter().enumerate() {
                let Ok(real_root) = std::fs::canonicalize(root) else {
                    continue;
                };
                let parent_on_disk = root.join(parent);
                let parent_is_dir = std::fs::symlink_metadata(&parent_on_disk)
                    .is_ok_and(|meta| meta.file_type().is_dir());
                if parent_is_dir && canonical_within(&real_root, parent) {
                    chosen = Some(index);
                    break;
                }
            }
        }
        chosen.unwrap_or(usize::from(roots.len() > 1))
    };
    let root = &roots[anchor_index];
    let real_root = std::fs::canonicalize(root).map_err(|error| {
        mlua::Error::RuntimeError(format!("sandbox root is not readable: {error}"))
    })?;

    // The deepest existing prefix must verify in-bounds; from there the whole
    // remaining chain is verified to stay inside the root.
    let target = root.join(relative);
    let mut probe = target.as_path();
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if probe.symlink_metadata().is_ok() {
            break;
        }
        let (Some(parent), Some(name)) = (probe.parent(), probe.file_name()) else {
            return Err(escape_error(input));
        };
        missing.push(name.to_os_string());
        probe = parent;
    }
    let real_prefix = std::fs::canonicalize(probe)
        .map_err(|error| mlua::Error::RuntimeError(format!("{}: {error}", probe.display())))?;
    if !real_prefix.starts_with(&real_root) {
        return Err(escape_error(input));
    }
    if missing.is_empty() {
        // Already there. Idempotent success only when it is a directory.
        return match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_dir() => Ok(()),
            Ok(_) => Err(mlua::Error::RuntimeError(format!(
                "{}: exists and is not a directory",
                target.display()
            ))),
            Err(error) => Err(mlua::Error::RuntimeError(format!(
                "{}: {error}",
                target.display()
            ))),
        };
    }

    // Build from the deepest existing prefix outward, one level at a time.
    let mut created: Vec<PathBuf> = Vec::new();
    let mut cursor = probe.to_path_buf();
    for name in missing.iter().rev() {
        cursor = cursor.join(name);
        // The denylist gate rides every level: a protected directory must not
        // be CREATED either, not just written into.
        if let Err(error) = deny_sensitive(&real_root, &cursor) {
            rollback_mkdir(&created);
            return Err(error);
        }
        let deadline = Deadline::new(sandbox_timeout);
        deadline.check()?;
        if let Err(error) = std::fs::create_dir(&cursor) {
            rollback_mkdir(&created);
            return Err(mlua::Error::RuntimeError(format!(
                "{}: {error}",
                cursor.display()
            )));
        }
        created.push(cursor.clone());
        // Re-verify the level we just made: a race that slipped a symlink in
        // between the check above and this create is caught RIGHT HERE,
        // before anything is built on top of it.
        let Ok(real) = std::fs::canonicalize(&cursor) else {
            rollback_mkdir(&created);
            return Err(mlua::Error::RuntimeError(format!(
                "{}: created but cannot be verified",
                cursor.display()
            )));
        };
        if !real.starts_with(&real_root) || !real.is_dir() {
            rollback_mkdir(&created);
            return Err(escape_error(input));
        }
    }
    Ok(())
}

/// Removes the levels one `mkdir` call created, deepest first. Best-effort by
/// necessity — the caller is already returning an error — but a level that
/// cannot be removed is left in place rather than blocking the report.
fn rollback_mkdir(created: &[PathBuf]) {
    for path in created.iter().rev() {
        let _ = std::fs::remove_dir(path);
    }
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

/// Write-face resolution, three ordered branches (REQ-SHADOW-037-FSROOTS):
///
/// 1. An existing in-bounds target is rewritten in place (same root order as
///    the read face).
/// 2. A target whose PARENT directory already exists and is in-bounds is
///    created at that parent — the mkdir-era branch: once a plugin has created
///    `.planning/<slug>/`, its plan files must land THERE, not in the primary
///    root. This is not a widening of trust: the parent chain is fully
///    observable, so it carries the same evidence strength as branch 1.
/// 3. Anything else lands in the PRIMARY root — but only when it stays
///    in-bounds there, so a dangling in-root symlink is still rejected instead
///    of being written through.
///
/// Branch 2 needs its OWN existence test. `canonical_within` returns `true`
/// for the first missing component (a verified in-bounds prefix is all it
/// claims), so relying on it alone would let branch 2 swallow branch 3 and
/// send every flat new path into a parent that is not there.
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
    // Branch 2: the parent exists as a real directory under a root.
    let input_path = Path::new(input);
    if let Some(parent) = input_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        for root in roots {
            let Ok(real_root) = std::fs::canonicalize(root) else {
                continue;
            };
            let parent_on_disk = root.join(parent);
            let parent_is_dir = std::fs::symlink_metadata(&parent_on_disk)
                .is_ok_and(|meta| meta.file_type().is_dir());
            if parent_is_dir && canonical_within(&real_root, parent) {
                return Ok(root.join(input));
            }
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

/// Where a path WOULD land, for a target that need not exist yet: the deepest
/// canonicalizable ancestor resolved for real, with the not-yet-existing
/// remainder rejoined lexically.
///
/// A symlinked ancestor is therefore resolved (`.git` reached through a link
/// is judged AS `.git`), while a component that does not exist is taken at
/// face value — nothing can hide beneath a component that has no directory
/// entry. Without this, the denylist below would be bypassable by
/// `root/link -> .git`.
fn canonical_probe(target: &Path) -> PathBuf {
    let mut cursor = target.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cursor) {
            let mut out = real;
            for name in tail.iter().rev() {
                out.push(name);
            }
            return out;
        }
        let (Some(parent), Some(name)) = (cursor.parent(), cursor.file_name()) else {
            // Reached the filesystem root (or a bare relative name) with no
            // canonicalizable ancestor: fall back to the lexical path. The
            // caller's shape check already rejected everything that could
            // escape through it.
            return target.to_path_buf();
        };
        tail.push(name.to_os_string());
        cursor = parent.to_path_buf();
    }
}

/// The write-face denylist: paths whose CONTENT is an execution surface, a
/// credential, or evidence. Returns the TIER NAME (used in the error) or
/// `None` when the target is ordinary.
///
/// Matching is component-level, never a substring — `my.git` is an ordinary
/// directory name while `.git` is not — and case-insensitive, because NTFS
/// is: `.GIT/config` must be refused on Windows or the rule is Linux-only.
/// It runs on the canonical probe, so an in-bounds symlink pointing into a
/// protected directory cannot launder the path.
///
/// Only the WRITE face consults this. Reading `.git/config` is not
/// privilege escalation, and reading `vault.enc` yields ciphertext.
fn sensitive_path_reason(real_root: &Path, target: &Path) -> Option<&'static str> {
    let probe = canonical_probe(target);
    let relative = probe.strip_prefix(real_root).ok()?;
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();

    // Tier 1 — execution surface. A file under `.git/hooks/` is executed by
    // the next git command, and `.git/config` carries `core.hooksPath`,
    // `core.pager` and `core.sshCommand`, which are execution too.
    if let Some(git) = parts.iter().position(|part| part == ".git") {
        let rest = &parts[git + 1..];
        let hooks = rest.first().is_some_and(|first| first == "hooks");
        let config = rest.len() == 1 && rest[0] == "config";
        if hooks || config {
            return Some("git-execution-surface");
        }
    }

    // Tier 2 — credentials. `vault.enc` is the encrypted credential store at
    // both the project and user tier; `.shadow.local/` holds the trusted
    // local config layer, whose `shadow.toml` carries provider API keys.
    if parts.iter().any(|part| part == "vault.enc") {
        return Some("credential-store");
    }
    if parts.iter().any(|part| part == ".shadow.local") {
        return Some("credential-store");
    }

    // Tier 3 — evidence. The session JSONL chain and the audit log ARE the
    // record of what happened; rewriting them forges history and audit.
    if let Some(shadow) = parts.iter().position(|part| part == ".shadow") {
        let rest = &parts[shadow + 1..];
        if rest
            .first()
            .is_some_and(|first| first == "sessions" || first == "audit")
        {
            return Some("evidence-store");
        }
    }
    None
}

/// [`sensitive_path_reason`] as the refusal every write-side face returns.
fn deny_sensitive(real_root: &Path, target: &Path) -> Result<(), mlua::Error> {
    match sensitive_path_reason(real_root, target) {
        Some(tier) => Err(mlua::Error::RuntimeError(format!(
            "{}: refused — this is a protected {tier}; the sandbox write face \
             never touches it",
            target.display()
        ))),
        None => Ok(()),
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
