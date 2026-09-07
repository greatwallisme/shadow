//! The on-disk tool catalog cache (contract 186 revision, 2026-09-07): the
//! KV-cache-preservation face of the concurrent-startup contract.
//!
//! A wired server's advertised tools (name + description + schema) are
//! persisted after the first successful handshake, keyed by a fingerprint
//! of the server's DECLARATION (command + args + env + url + trusted).
//! At the next startup the same declaration reads its catalog from disk
//! BEFORE any handshake completes, so the session prompt and the wire tool
//! table carry the full advertised surface from the first request — the
//! wire prefix never changes mid-session and the prompt-cache hit rate
//! holds ≥99% from turn one. When the handshake later completes, the real
//! client fills the reserved tool slot in place: no registry mutation, no
//! prefix change, no miss.
//!
//! The catalog is a DERIVED cache: a stale or missing entry degrades to
//! exactly the pre-revision behavior (tools land late through the wiring
//! arm, one early-session cache miss), and `shadow mcp refresh` rebuilds
//! any entry. Storage is ONE global directory (`~/.shadow/mcp-catalog/`):
//! the entries are fingerprint-addressed, so a project declaration and a
//! global declaration with the same content share the entry legitimately,
//! and a per-project directory under an untrusted repo would be a
//! repo-writable injection surface into the wire tool table (the same
//! trust shape as the memory trust gate) — the global directory is the
//! operator's own domain.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use crate::protocol::McpToolInfo;

/// The global catalog directory (contract 186 revision): under the
/// platform global shadow home (the `~/.shadow` domain the 082b5d2 path
/// overhaul pinned), never `~/.config` and never a project directory.
#[must_use]
pub fn catalog_dir() -> Option<PathBuf> {
    home_dir().map(|home| home.join(".shadow").join("mcp-catalog"))
}

/// The platform home directory (unix `$HOME`, windows `%USERPROFILE%`).
#[must_use]
fn home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| !home.as_os_str().is_empty())
    }
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|home| !home.as_os_str().is_empty())
    }
}

/// The catalog fingerprint of one server declaration: a hash over every
/// field that can change the advertised surface. A config edit invalidates
/// the entry automatically; the server's own upgrade (same declaration,
/// different tools) is detected by the post-handshake verification.
#[must_use]
pub fn declaration_fingerprint(server: &crate::McpWiringServer) -> String {
    let mut hasher = DefaultHasher::new();
    server.name.hash(&mut hasher);
    server.argv.hash(&mut hasher);
    server.env.hash(&mut hasher);
    server.url.hash(&mut hasher);
    server.trusted.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// One cached server's tool catalog (JSON on disk).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CatalogEntry {
    /// The server name at capture time (diagnostic face).
    pub server: String,
    /// The declaration fingerprint this entry was captured under.
    pub fingerprint: String,
    /// The advertised tools, advertisement order.
    pub tools: Vec<McpToolInfo>,
}

/// Reads a server's cached catalog, `None` on any miss (missing file,
/// fingerprint mismatch, unparsable content — all degrade to the
/// late-landing path identically).
#[must_use]
pub fn load(server: &crate::McpWiringServer) -> Option<CatalogEntry> {
    let dir = catalog_dir()?;
    let fingerprint = declaration_fingerprint(server);
    let bytes = std::fs::read(entry_path(&dir, &server.name)).ok()?;
    let entry: CatalogEntry = serde_json::from_slice(&bytes).ok()?;
    (entry.fingerprint == fingerprint && !entry.tools.is_empty()).then_some(entry)
}

/// Reads a cached catalog by NAME (the `shadow mcp list` face): the
/// entry's fingerprint is checked by the caller when it matters; here the
/// name-keyed lookup is the point.
#[must_use]
pub fn load_by_name(server_name: &str) -> Option<CatalogEntry> {
    let dir = catalog_dir()?;
    let bytes = std::fs::read(entry_path(&dir, server_name)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Persists a server's advertised catalog after a successful handshake.
/// Best-effort: a write failure degrades to no-cache (the next session
/// re-reads through the handshake) and is invisible to the session.
pub fn store(server: &crate::McpWiringServer, tools: &[McpToolInfo]) {
    let Some(dir) = catalog_dir() else {
        return;
    };
    if tools.is_empty() {
        return;
    }
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let entry = CatalogEntry {
        server: server.name.clone(),
        fingerprint: declaration_fingerprint(server),
        tools: tools.to_vec(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&entry) else {
        return;
    };
    let _ = std::fs::write(entry_path(&dir, &server.name), bytes);
}

/// Removes a server's catalog entry (the `refresh` failure path and the
/// user-facing reset). Missing file is fine.
pub fn remove(server_name: &str) {
    if let Some(dir) = catalog_dir() {
        let _ = std::fs::remove_file(entry_path(&dir, server_name));
    }
}

/// Lists every cached server name (the `shadow mcp list` face).
#[must_use]
pub fn list() -> Vec<String> {
    let Some(dir) = catalog_dir() else {
        return Vec::new();
    };
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

/// The per-server entry path: the sanitized server name (`<name>.json`).
/// A name containing path separators is rejected by the same ASCII-safe
/// sanitization the session store uses for ids.
fn entry_path(dir: &std::path::Path, server_name: &str) -> PathBuf {
    let safe: String = server_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("{safe}.json"))
}

/// Reorders advertised tools into a stable key order for schema rendering
/// (BTreeMap face used by the CLI report; the wire order stays the
/// advertisement order).
#[must_use]
pub fn tool_names(tools: &[McpToolInfo]) -> BTreeMap<String, String> {
    tools
        .iter()
        .map(|info| (info.name.clone(), info.description.clone()))
        .collect()
}
