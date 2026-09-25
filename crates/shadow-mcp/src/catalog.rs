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
    let bytes = std::fs::read(entry_path(&dir, &fingerprint)).ok()?;
    let entry: CatalogEntry = serde_json::from_slice(&bytes).ok()?;
    (entry.fingerprint == fingerprint && !entry.tools.is_empty()).then_some(entry)
}

/// Reads a cached catalog by SERVER NAME (the `shadow mcp list` face):
/// the directory is scanned and every entry whose recorded server matches
/// the name is returned. The name is diagnostic metadata (the entries are
/// fingerprint-addressed, so a renamed server's old entry lingers under
/// the old name until `remove`/`refresh` collects it).
#[must_use]
pub fn load_by_name(server_name: &str) -> Option<CatalogEntry> {
    entries()
        .into_iter()
        .find(|entry| entry.server == server_name)
}

/// Persists a server's advertised catalog after a successful handshake.
///
/// The entry file is addressed by the DECLARATION FINGERPRINT (not the
/// name): two distinct names whose characters sanitize to the same file
/// (`a/b` vs `a_b`) must never overwrite each other, and a name edit is
/// itself a fingerprint change, so the fingerprint is the only collision
/// free address. The write is atomic (tmp + rename): a crash mid-write
/// leaves the previous entry intact, never a torn JSON. An EMPTY tool
/// list removes any existing entry instead of short-circuiting: a server
/// that legitimately upgraded to zero tools must converge the derived
/// cache (the stale tools must not resurrect through the next session's
/// T0 face). Best-effort overall: a write failure degrades to no-cache.
pub fn store(server: &crate::McpWiringServer, tools: &[McpToolInfo]) {
    let Some(dir) = catalog_dir() else {
        return;
    };
    let fingerprint = declaration_fingerprint(server);
    let path = entry_path(&dir, &fingerprint);
    if tools.is_empty() {
        // The convergence face: an empty advertised surface is a valid
        // state, and the previous entry must not survive it.
        let _ = std::fs::remove_file(&path);
        return;
    }
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let entry = CatalogEntry {
        server: server.name.clone(),
        fingerprint: fingerprint.clone(),
        tools: tools.to_vec(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&entry) else {
        return;
    };
    // The shared atomic-write face (temp sibling + fsync + rename +
    // failure cleanup): best-effort by design — a failed catalog write
    // costs one refresh on the next start, never an error surface.
    let _ = shadow_rollout::atomic::write_file(&path, &bytes);
}

/// Removes one server's catalog entries — every fingerprint-addressed
/// entry whose recorded server name matches (the `refresh` failure path
/// and the user-facing reset). Missing files are fine; a stale entry
/// captured under an older fingerprint of the same server is collected
/// too (a name-keyed reset must not leave orphans behind).
pub fn remove(server_name: &str) {
    let Some(dir) = catalog_dir() else {
        return;
    };
    for path in entry_files(&dir) {
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(entry) = serde_json::from_slice::<CatalogEntry>(&bytes)
            && entry.server == server_name
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Lists the persisted catalog summaries (the `shadow mcp list` face):
/// one per entry file, parsed so the report carries the recorded server
/// name and tool count rather than a filename stem guess.
#[must_use]
pub fn list() -> Vec<CatalogSummary> {
    let mut summaries: Vec<CatalogSummary> = entries()
        .into_iter()
        .map(|entry| CatalogSummary {
            server: entry.server,
            tools: entry.tools.len(),
        })
        .collect();
    summaries.sort_by(|a, b| a.server.cmp(&b.server));
    summaries.dedup_by(|a, b| a.server == b.server);
    summaries
}

/// One listed catalog entry (the `shadow mcp list` projection).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSummary {
    /// The server name recorded at capture time.
    pub server: String,
    /// The number of tools the entry holds.
    pub tools: usize,
}

/// Reads every parsable catalog entry in the directory.
fn entries() -> Vec<CatalogEntry> {
    let Some(dir) = catalog_dir() else {
        return Vec::new();
    };
    entry_files(&dir)
        .into_iter()
        .filter_map(|path| {
            let bytes = std::fs::read(path).ok()?;
            serde_json::from_slice(&bytes).ok()
        })
        .collect()
}

/// Every catalog entry file (fingerprint-addressed `<fingerprint>.json`),
/// sorted for a deterministic scan order.
fn entry_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && path
                    .file_stem()
                    .is_some_and(|stem| stem.to_string_lossy().len() == 16)
        })
        .collect();
    files.sort();
    files
}

/// The per-entry path: fingerprint-addressed (`<fingerprint>.json`). The
/// fingerprint is hex (16 lowercase chars), so the address needs no
/// sanitization and two distinct declarations can never collide on one
/// file.
fn entry_path(dir: &std::path::Path, fingerprint: &str) -> PathBuf {
    dir.join(format!("{fingerprint}.json"))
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
