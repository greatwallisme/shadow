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
//! prefix change, no miss. The reserved landing VERIFIES the catalog
//! against the fresh `tools/list` (the wiring face compares the landing
//! set: the tools that clear the T0 gates, by name AND definition
//! bytes): a server that upgraded under an unchanged declaration —
//! added, removed or redefined tools alike — is dropped from the
//! reserved face and re-registered from the fresh advertisement — the
//! stale-cache caveat is a real mechanism, not a paper promise (review
//! finding MC-2).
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
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::protocol::McpToolInfo;

/// The global catalog directory (contract 186 revision): under the
/// platform global shadow home (the `~/.shadow` domain the 082b5d2 path
/// overhaul pinned), never `~/.config` and never a project directory.
/// Home resolution consumes the `shadow_protocol::platform` single source
/// (review finding MC-8) — no local env read may reappear here.
#[must_use]
pub fn catalog_dir() -> Option<PathBuf> {
    shadow_protocol::platform::home_dir().map(|home| home.join(".shadow").join("mcp-catalog"))
}

/// The catalog fingerprint of one server declaration: a hash over every
/// field that can change the advertised surface. A config edit invalidates
/// the entry automatically. The hash is SHA-256 (review finding MC-9) —
/// `DefaultHasher`'s algorithm is unspecified across toolchain releases, so
/// a toolchain bump would have silently invalidated every fingerprint on
/// disk; the golden guard `test_catalog_fingerprint_golden_stable` pins the
/// digest of a fixed declaration, and changing the scheme must consciously
/// break it. The server's own upgrade (same declaration, different tools)
/// is orthogonal to the fingerprint — the reserved landing's post-handshake
/// verification catches it (see the module doc).
#[must_use]
pub fn declaration_fingerprint(server: &crate::McpWiringServer) -> String {
    let digest = Sha256::digest(canonical_declaration(server).as_bytes());
    // The first 8 bytes, big-endian, zero-padded to 16 hex — the same
    // one-line shape the workspace's other fingerprint faces use; the
    // golden guard `test_catalog_fingerprint_golden_stable` pins the
    // exact digest. `copy_from_slice` instead of `try_into().expect`:
    // the digest length is fixed at 32 by the hasher, so the slice copy
    // is infallible and production keeps its zero-`expect` discipline
    // (mcp MF-8, 批4c1).
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&digest[..8]);
    format!("{:016x}", u64::from_be_bytes(prefix))
}

/// The canonical byte form one declaration hashes to: fields in a fixed
/// order, elements joined by the unit separator so concatenations cannot
/// collide (`a=1` + `b=23` vs `a=12` + `b=3`). A pathological declaration
/// containing the separator itself can only produce a wrong fingerprint,
/// which degrades to the late-landing path — never to a wrong table.
fn canonical_declaration(server: &crate::McpWiringServer) -> String {
    const SEP: char = '\u{1f}';
    let mut canonical = String::new();
    canonical.push_str("name=");
    canonical.push_str(&server.name);
    canonical.push(SEP);
    if let Some(argv) = &server.argv {
        canonical.push_str("argv=");
        for arg in argv {
            canonical.push_str(arg);
            canonical.push(SEP);
        }
    }
    canonical.push_str("env=");
    for (key, value) in &server.env {
        canonical.push_str(key);
        canonical.push('=');
        canonical.push_str(value);
        canonical.push(SEP);
    }
    if let Some(url) = &server.url {
        canonical.push_str("url=");
        canonical.push_str(url);
        canonical.push(SEP);
    }
    canonical.push_str(if server.trusted {
        "trusted"
    } else {
        "untrusted"
    });
    canonical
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
/// T0 face). Either way the write is followed by the same-name orphan
/// sweep (review finding MC-10): an older-fingerprint entry of THIS
/// server is collected, so a declaration edit no longer leaves its file
/// behind forever. Best-effort overall: a write failure degrades to
/// no-cache.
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
        collect_orphans(&dir, &server.name, None);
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
    // The identical-bytes fast face (review fix): the all-hit happy path
    // re-stores the same advertisement on every start. When the on-disk
    // entry is already byte-identical, neither the atomic write nor the
    // same-name orphan sweep can change anything observable — the sweep
    // matters exactly when the declaration moved, which is when the
    // bytes differ.
    if std::fs::read(&path).is_ok_and(|existing| existing == bytes) {
        return;
    }
    // The shared atomic-write face (temp sibling + fsync + rename +
    // failure cleanup): best-effort by design — a failed catalog write
    // costs one refresh on the next start, never an error surface.
    let _ = shadow_rollout::atomic::write_file(&path, &bytes);
    collect_orphans(&dir, &server.name, Some(&fingerprint));
}

/// Removes every entry whose recorded server matches `server_name` except
/// the one addressed by `keep` (`None` keeps nothing): the orphan sweep a
/// successful `store` runs after its own write, so an edited declaration
/// cannot accumulate same-name files under retired fingerprints.
fn collect_orphans(dir: &std::path::Path, server_name: &str, keep: Option<&str>) {
    for path in entry_files(dir) {
        if keep.is_some_and(|kept| path == entry_path(dir, kept)) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(entry) = serde_json::from_slice::<CatalogEntry>(&bytes)
            && entry.server == server_name
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Removes one server's catalog entries — every fingerprint-addressed
/// entry whose recorded server name matches (the `refresh` failure path
/// and the user-facing reset). Missing files are fine; a stale entry
/// captured under an older fingerprint of the same server is collected
/// too (a name-keyed reset must not leave orphans behind). The loop is
/// the orphan sweep's own (review fix): one same-name-entry predicate in
/// this file, two callers.
pub fn remove(server_name: &str) {
    let Some(dir) = catalog_dir() else {
        return;
    };
    collect_orphans(&dir, server_name, None);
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
