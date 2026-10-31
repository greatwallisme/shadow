//! Allow-list (`relay.allow`) loading, parsing, and hot-reload for the shadow
//! daemon relay.
//!
//! The allow-list is a text file, one ed25519 public key per line. Blank lines
//! and `#` comments are ignored. The relay refuses to start when the file is
//! missing or contains malformed lines.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::Error;

/// A parsed allow-list entry: the hex-encoded ed25519 public key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AllowEntry {
    /// The 64-character hex-encoded ed25519 public key.
    pub public_key_hex: String,
}

/// The relay allow-list: a set of permitted ed25519 public keys.
#[derive(Debug, Clone, Default)]
pub struct AllowList {
    entries: std::collections::HashSet<String>,
    /// Path to the source file (for hot-reload).
    source_path: Option<PathBuf>,
    /// Last modification time of the source file.
    last_modified: Option<SystemTime>,
}

impl AllowList {
    /// Create an empty allow-list (denies all registrations).
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Load an allow-list from a file.
    ///
    /// # Errors
    ///
    /// Returns `Error::AllowList` when the file cannot be read or contains
    /// malformed lines.
    pub fn load(path: &Path) -> Result<Self, Error> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            Error::AllowList(format!("cannot read allow-list {}: {e}", path.display()))
        })?;
        let entries = parse_allow_content(&content)?;
        let last_modified = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        Ok(Self {
            entries,
            source_path: Some(path.to_path_buf()),
            last_modified,
        })
    }

    /// Check whether a hex-encoded public key is in the allow-list.
    ///
    /// The lookup is case-insensitive: entries are stored lowercase, and a
    /// client that presents an uppercase-hex key with a valid signature must
    /// still match its allow-listed lowercase form.
    #[must_use]
    pub fn is_allowed(&self, public_key_hex: &str) -> bool {
        self.entries.contains(&public_key_hex.to_ascii_lowercase())
    }

    /// Number of entries in the allow-list.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the allow-list is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Reload the allow-list from its source file if the file has changed.
    ///
    /// # Errors
    ///
    /// Returns `Error::AllowList` when the file has been modified but cannot
    /// be re-read or contains malformed lines. The existing allow-list is
    /// preserved in this case.
    pub fn reload_if_changed(&mut self) -> Result<bool, Error> {
        let Some(ref path) = self.source_path else {
            return Ok(false);
        };
        let current_modified = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if current_modified == self.last_modified {
            return Ok(false);
        }
        // File has changed; attempt reload.
        let content = std::fs::read_to_string(path).map_err(|e| {
            Error::AllowList(format!("cannot re-read allow-list {}: {e}", path.display()))
        })?;
        let new_entries = parse_allow_content(&content)?;
        self.entries = new_entries;
        self.last_modified = current_modified;
        Ok(true)
    }
}

/// Parse allow-list content into a set of hex-encoded public keys.
///
/// # Errors
///
/// Returns `Error::AllowList` with the 1-indexed line number and reason when
/// a non-comment, non-blank line is not a valid 64-character hex string.
fn parse_allow_content(content: &str) -> Result<std::collections::HashSet<String>, Error> {
    let mut entries = std::collections::HashSet::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.len() != 64 || !line.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::AllowList(format!(
                "line {}: invalid public key (expected 64 hex chars, got {} chars)",
                idx + 1,
                line.len()
            )));
        }
        entries.insert(line.to_ascii_lowercase());
    }
    Ok(entries)
}

/// A shared, mutable allow-list (for hot-reload across tasks).
pub type SharedAllowList = Arc<std::sync::RwLock<AllowList>>;

#[cfg(test)]
#[path = "tests/allow_tests.rs"]
mod tests;
