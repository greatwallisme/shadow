//! `shadow.json` / `shadow.regex` / `shadow.glob` / `shadow.hashing` /
//! `shadow.strings` / `shadow.compression` — pure-data helpers (contract 016).

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;

use mlua::{Lua, LuaSerdeExt, Table};

use crate::sandbox::SandboxError;

/// Installs the `shadow.json` module table.
///
/// Known limit (contract 227, pinned by `test_json_roundtrip_integer_key_shape`):
/// encode/decode ride the serde pipeline, so table keys ARE JSON keys — a Lua
/// integer key is rejected by name (`invalid type: integer N, expected a string
/// key`), and a JSON `"10"` key decodes back as a STRING Lua key. Scripts
/// needing type-faithful keys must carry them as values, not table keys.
pub(super) fn install_json(lua: &Lua) -> Result<Table, SandboxError> {
    let json = lua.create_table()?;
    json.set(
        "encode",
        lua.create_function(move |lua, value: mlua::Value| {
            let rust: serde_json::Value = lua.from_value(value).map_err(mlua::Error::external)?;
            serde_json::to_string(&rust).map_err(mlua::Error::external)
        })?,
    )?;
    json.set(
        "decode",
        lua.create_function(move |lua, text: String| {
            let rust: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&rust).map_err(mlua::Error::external)
        })?,
    )?;
    Ok(json)
}

/// Installs the `shadow.regex` module table.
pub(super) fn install_regex(lua: &Lua) -> Result<Table, SandboxError> {
    let regex = lua.create_table()?;
    regex.set(
        "is_match",
        lua.create_function(|_lua, (pattern, text): (String, String)| {
            let re = regex::Regex::new(&pattern).map_err(mlua::Error::external)?;
            Ok(re.is_match(&text))
        })?,
    )?;
    regex.set(
        "find",
        lua.create_function(|_lua, (pattern, text): (String, String)| {
            let re = regex::Regex::new(&pattern).map_err(mlua::Error::external)?;
            Ok(re.find(&text).map(|m| m.as_str().to_owned()))
        })?,
    )?;
    Ok(regex)
}

/// Installs the `shadow.glob` module table (patterns resolved under each
/// root of the ordered sequence; REQ-SHADOW-037-FSROOTS).
pub(super) fn install_glob(
    lua: &Lua,
    roots: &Arc<Vec<PathBuf>>,
    sandbox_timeout: std::time::Duration,
) -> Result<Table, SandboxError> {
    let glob = lua.create_table()?;
    let roots = Arc::clone(roots);
    glob.set(
        "expand",
        lua.create_function(move |_lua, pattern: String| {
            // Reject absolute / parent-traversal patterns up front, matching
            // `shadow.fs`, so the traversal itself never leaves the roots.
            let escapes = std::path::Path::new(&pattern)
                .components()
                .any(|component| {
                    matches!(
                        component,
                        std::path::Component::RootDir
                            | std::path::Component::ParentDir
                            | std::path::Component::Prefix(_)
                    )
                });
            if escapes {
                return Err(mlua::Error::RuntimeError(format!(
                    "path `{pattern}` escapes the sandbox root"
                )));
            }
            let deadline = crate::stdlib::fs::Deadline::new(sandbox_timeout);
            deadline.check()?;
            let mut matches = Vec::new();
            let mut searched = 0usize;
            let mut last_error = None;
            for root in roots.iter() {
                match std::fs::canonicalize(root) {
                    Ok(real_root) => {
                        searched += 1;
                        let full = root.join(&pattern);
                        for entry in
                            glob::glob(&full.to_string_lossy()).map_err(mlua::Error::external)?
                        {
                            deadline.check()?;
                            let Ok(path) = entry else { continue };
                            let Ok(relative) = path.strip_prefix(root) else {
                                continue;
                            };
                            // The glob walker follows symlinks while listing
                            // literal components, so a link inside the root
                            // can point outside it. Only keep a match whose
                            // real path stays under that root, so the
                            // boundary holds through links.
                            if let Ok(real) = std::fs::canonicalize(&path)
                                && real.starts_with(&real_root)
                            {
                                matches.push(relative.to_string_lossy().into_owned());
                            }
                        }
                    }
                    Err(error) => last_error = Some(error),
                }
            }
            // A root that vanished is never a silent empty result: with no
            // readable root the expansion is a named error, not "no matches"
            // (the read face's root-unreadable discipline).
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
            // Results are root-relative; the same relative path matching
            // under two roots merges into one entry (sort + dedup).
            matches.sort();
            matches.dedup();
            Ok(matches)
        })?,
    )?;
    Ok(glob)
}

/// Installs the `shadow.hashing` module table (FNV-1a and SHA-256 hex digests).
pub(super) fn install_hashing(lua: &Lua) -> Result<Table, SandboxError> {
    let hashing = lua.create_table()?;
    hashing.set(
        "fnv1a",
        lua.create_function(|_lua, text: String| {
            Ok(format!("{:016x}", shadow_protocol::fnv1a(text.as_bytes())))
        })?,
    )?;
    // SHA-256 (2026-10-24): the planning plugin needs it for two faces — plan
    // attestation (a human-approved digest the hooks compare against) and
    // cache-stable frame nonces. FNV-1a was the only digest before this, so a
    // faithful port of CC's `frame_file` / `attest-plan.sh` was impossible.
    hashing.set(
        "sha256",
        lua.create_function(|_lua, text: String| {
            use sha2::Digest as _;
            let digest = sha2::Sha256::digest(text.as_bytes());
            // The digest hex is an attestation the hooks compare against the
            // planning plugin's own, so the encoding is the workspace single
            // source — a divergent copy silently breaks the comparison.
            Ok(shadow_protocol::hashing::hex_lower(&digest))
        })?,
    )?;
    Ok(hashing)
}

/// Installs the `shadow.strings` module table.
pub(super) fn install_strings(lua: &Lua) -> Result<Table, SandboxError> {
    let strings = lua.create_table()?;
    strings.set(
        "upper",
        lua.create_function(|_lua, text: String| Ok(text.to_uppercase()))?,
    )?;
    strings.set(
        "lower",
        lua.create_function(|_lua, text: String| Ok(text.to_lowercase()))?,
    )?;
    strings.set(
        "trim",
        lua.create_function(|_lua, text: String| Ok(text.trim().to_owned()))?,
    )?;
    strings.set(
        "split",
        lua.create_function(|_lua, (text, sep): (String, String)| {
            Ok(text.split(&sep).map(str::to_owned).collect::<Vec<_>>())
        })?,
    )?;
    strings.set(
        "join",
        lua.create_function(|_lua, (parts, sep): (Vec<String>, String)| Ok(parts.join(&sep)))?,
    )?;
    Ok(strings)
}

/// Installs the `shadow.compression` module table (gzip).
///
/// BOTH faces are TEXT-ONLY (review L-6, batch 4b — the old "binary content
/// round-trips" claim was wrong on both ends): `gzip_compress` takes a Lua
/// string rendered as UTF-8, so arbitrary binary cannot enter, and
/// `gzip_decompress` validates its output with `String::from_utf8`, so a
/// non-UTF-8 payload errors instead of returning bytes. The COMPRESSED form
/// itself rides Lua's byte strings (raw gzip bytes are not valid UTF-8) —
/// what round-trips unmodified is text content.
///
/// Both faces carry the sandbox deadline (third-party review L-1: the
/// instruction hook cannot fire inside a native call) and the decompress face
/// carries the shared read cap (LU-4 — a decompression bomb's Rust-side
/// allocation sits outside the Lua memory ceiling).
pub(super) fn install_compression(
    lua: &Lua,
    sandbox_timeout: std::time::Duration,
) -> Result<Table, SandboxError> {
    let compression = lua.create_table()?;
    compression.set(
        "gzip_compress",
        lua.create_function(move |_lua, text: String| {
            let deadline = crate::stdlib::fs::Deadline::new(sandbox_timeout);
            deadline.check()?;
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder
                .write_all(text.as_bytes())
                .map_err(mlua::Error::external)?;
            deadline.check()?;
            encoder.finish().map_err(mlua::Error::external)
        })?,
    )?;
    compression.set(
        "gzip_decompress",
        lua.create_function(move |_lua, bytes: Vec<u8>| {
            let deadline = crate::stdlib::fs::Deadline::new(sandbox_timeout);
            deadline.check()?;
            let mut decoder = flate2::read::GzDecoder::new(bytes.as_slice());
            let mut out = Vec::new();
            // Heap, not stack (clippy large-stack-arrays).
            let mut chunk = vec![0_u8; 256 * 1024];
            loop {
                deadline.check()?;
                let read = decoder
                    .read(&mut chunk)
                    .map_err(|e| mlua::Error::RuntimeError(format!("invalid gzip data: {e}")))?;
                if read == 0 {
                    break;
                }
                if out.len() + read > super::fs::FS_READ_CAP_BYTES as usize {
                    return Err(mlua::Error::RuntimeError(format!(
                        "gzip output exceeded the {}-byte cap",
                        super::fs::FS_READ_CAP_BYTES
                    )));
                }
                out.extend_from_slice(&chunk[..read]);
            }
            String::from_utf8(out)
                .map_err(|e| mlua::Error::RuntimeError(format!("invalid gzip data: {e}")))
        })?,
    )?;
    Ok(compression)
}
