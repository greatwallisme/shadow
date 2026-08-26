//! Cross-session structured memory (contract 025).
//!
//! Memory is a plain directory of markdown topic files plus a `MEMORY.md`
//! index — no vectors, no embeddings, no semantic retrieval. Recall is
//! `MEMORY.md` resident in the system prompt plus grep over the topic files.
//! The dream pass (manual `/dream` or idle-at-session-end) consolidates the
//! store through four phases under a `.consolidate-lock`.

use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use thiserror::Error;

/// Index file name.
pub const INDEX_FILE: &str = "MEMORY.md";
/// Index hard caps: at most 200 lines / 25 KiB.
pub const INDEX_MAX_LINES: usize = 200;
pub const INDEX_MAX_BYTES: usize = 25 * 1024;
/// Topic-file scan ceiling for grep recall.
pub const SCAN_MAX_FILES: usize = 200;
/// Topic files returned per recall round.
pub const RECALL_MAX_PICKS: usize = 5;

/// Errors surfaced by the memory store.
#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("memory io error: {0}")]
    Io(#[from] io::Error),
    #[error("memory frontmatter missing field `{0}`")]
    MissingField(String),
    #[error("memory frontmatter malformed line `{0}` (expected `key: value`)")]
    MalformedLine(String),
    #[error("memory type invalid: {0}")]
    InvalidType(String),
    #[error("another dream pass holds the lock")]
    Locked,
    #[error("memory topic name is not a safe path component: {0}")]
    InvalidName(String),
}

/// The four topic-file types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryType {
    User,
    Feedback,
    Project,
    Reference,
}

impl MemoryType {
    /// The wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
        }
    }

    /// Parses a topic-file `type` value.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::InvalidType`] for unknown values.
    pub fn parse(value: &str) -> Result<Self, MemoryError> {
        match value {
            "user" => Ok(Self::User),
            "feedback" => Ok(Self::Feedback),
            "project" => Ok(Self::Project),
            "reference" => Ok(Self::Reference),
            other => Err(MemoryError::InvalidType(other.to_owned())),
        }
    }
}

/// One persisted memory topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub name: String,
    pub description: String,
    pub kind: MemoryType,
    pub body: String,
}

impl MemoryEntry {
    /// Serializes to a topic file: YAML frontmatter + body.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        format!(
            "---\nname: {}\ndescription: {}\ntype: {}\n---\n{}",
            self.name,
            self.description,
            self.kind.as_str(),
            self.body
        )
    }

    /// Parses a topic file (shared splitting rules: `shadow-frontmatter`).
    ///
    /// # Errors
    ///
    /// Returns an error when the frontmatter lacks `name` / `description` /
    /// `type` or the type value is unknown.
    pub fn from_markdown(content: &str) -> Result<Self, MemoryError> {
        let (frontmatter, body) = shadow_frontmatter::split(content)
            .ok_or_else(|| MemoryError::MissingField("frontmatter".to_owned()))?;
        let mut name = None;
        let mut description = None;
        let mut kind = None;
        for line in frontmatter.lines() {
            // Malformed lines (no `key: value` colon) error instead of being
            // skipped: a user's typo must surface, not silently drop the
            // field (matching the agents/skills frontmatter consumers).
            let Some((key, value)) = line.split_once(':') else {
                return Err(MemoryError::MalformedLine(line.to_owned()));
            };
            let value = value.trim();
            match key.trim() {
                "name" => name = Some(value.to_owned()),
                "description" => description = Some(value.to_owned()),
                "type" => kind = Some(MemoryType::parse(value)?),
                _ => {}
            }
        }
        Ok(Self {
            name: name.ok_or_else(|| MemoryError::MissingField("name".to_owned()))?,
            description: description
                .ok_or_else(|| MemoryError::MissingField("description".to_owned()))?,
            kind: kind.ok_or_else(|| MemoryError::MissingField("type".to_owned()))?,
            body: body.to_owned(),
        })
    }
}

/// Sanitizes a project root into a single path component.
#[must_use]
pub fn sanitize_root(root: &Path) -> String {
    let raw = root.to_string_lossy();
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "default".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Validates a memory topic name as a safe single path component, returning it
/// unchanged when safe (contract 103). A topic name is joined into the store
/// path as `<name>.md`, so it must never carry a path separator, a `.`/`..`
/// segment, a leading dot (hidden file), a control character, or be empty /
/// whitespace-only — any of those is a path-traversal / wrong-landing
/// surface. `None` means the caller must REJECT the write (never silently
/// rewrite the name to a different file).
///
/// The allowed set is ASCII alphanumeric plus `-` and `_` only: anything else
/// makes the name unsafe as a path component. Both write paths
/// (`MemoryStore::append` and `DreamPass::run_phases`) go through this single
/// source so the guard cannot drift between them.
/// Builds a topic index line from a VALIDATED name and description (contract
/// 109): the single format source shared by `append` and the dream pass, so
/// the line format and the dedup key (`({name}.md)`) can never drift apart.
fn index_line(name: &str, description: &str) -> String {
    format!("- [{name}]({name}.md) — {description}")
}

#[must_use]
pub fn safe_topic_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Reject path separators, dot segments, control chars, and anything
    // outside the safe set — a rejected name is never rewritten, only refused.
    let safe = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    safe.then(|| trimmed.to_owned())
}

/// The structured memory store (contract 025).
#[derive(Debug, Clone)]
pub struct MemoryStore {
    dir: PathBuf,
}

impl MemoryStore {
    /// Opens (creating) the store for a sanitized project root under
    /// `<base>/projects/<sanitized-root>/memory/`.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory cannot be created.
    pub fn open(base: &Path, project_root: &Path) -> Result<Self, MemoryError> {
        let dir = base
            .join("projects")
            .join(sanitize_root(project_root))
            .join("memory");
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// The store directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The index path.
    #[must_use]
    pub fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX_FILE)
    }

    /// The consolidate-lock path.
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.dir.join(".consolidate-lock")
    }

    /// Appends a topic file and its index line, pruning the index when the
    /// append would cross the caps.
    ///
    /// # Errors
    ///
    /// Returns an error when the file IO fails, or [`MemoryError::InvalidName`]
    /// when the topic name is not a safe path component (contract 103: the
    /// name is validated BEFORE the path is joined, so a `../`-style name can
    /// never escape the store directory).
    pub fn append(&self, entry: &MemoryEntry) -> Result<(), MemoryError> {
        let name = safe_topic_name(&entry.name)
            .ok_or_else(|| MemoryError::InvalidName(entry.name.clone()))?;
        let topic = self.dir.join(format!("{name}.md"));
        std::fs::write(topic, entry.to_markdown())?;
        // The index line and the dedup key share the sanitized name AND the
        // same format string (`index_line` single source) — the file path,
        // the line format and the search key are one coordinate system
        // (contract 109).
        let line = index_line(&name, &entry.description);
        let mut index = self.read_index();
        match index
            .iter()
            .position(|l| l.contains(&format!("({name}.md)")))
        {
            Some(pos) => index[pos] = line,
            None => index.push(line),
        }
        self.write_index_capped(&index)?;
        Ok(())
    }

    /// Reads the index lines (empty when absent).
    #[must_use]
    pub fn read_index(&self) -> Vec<String> {
        std::fs::read_to_string(self.index_path())
            .map(|content| {
                content
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Writes the index, pruning when it would exceed the caps.
    ///
    /// # Errors
    ///
    /// Returns an error when the write fails.
    pub fn write_index_capped(&self, lines: &[String]) -> Result<(), MemoryError> {
        let mut lines = lines.to_vec();
        let mut bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
        while lines.len() > INDEX_MAX_LINES || bytes > INDEX_MAX_BYTES {
            // Prune the oldest (first) line; its topic file stays on disk.
            if let Some(removed) = lines.first() {
                bytes = bytes.saturating_sub(removed.len() + 1);
            }
            lines.remove(0);
        }
        let mut content = lines.join("\n");
        if !content.is_empty() {
            content.push('\n');
        }
        std::fs::write(self.index_path(), content)?;
        Ok(())
    }

    /// Lists topic files up to the scan ceiling.
    #[must_use]
    pub fn topic_files(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.ends_with(".md") && name != INDEX_FILE && !name.starts_with('.')
                })
            })
            .collect();
        files.sort();
        files.truncate(SCAN_MAX_FILES);
        files
    }

    /// Greps the topic files for `query` (case-insensitive substring), then
    /// caps the result to the per-round recall budget.
    #[must_use]
    pub fn grep_recall(&self, query: &str) -> Vec<MemoryEntry> {
        let needle = query.to_ascii_lowercase();
        let mut hits = Vec::new();
        for path in self.topic_files() {
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            if content.to_ascii_lowercase().contains(&needle)
                && let Ok(entry) = MemoryEntry::from_markdown(&content)
            {
                hits.push(entry);
            }
            if hits.len() >= RECALL_MAX_PICKS {
                break;
            }
        }
        hits
    }
}

/// The dream pass (contract 025): four phases over the store.
#[derive(Debug)]
pub struct DreamPass;

impl DreamPass {
    /// Runs the four phases — Orient / Gather / Consolidate / Prune — under
    /// the `.consolidate-lock`.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Locked`] when another dream pass holds the
    /// lock, or the IO error otherwise.
    pub fn run(store: &MemoryStore, now: DateTime<Utc>) -> Result<DreamReport, MemoryError> {
        // Lock: exclusive creation (O_EXCL on POSIX, CREATE_NEW on Windows —
        // atomic on both) so two concurrent passes cannot both acquire. The
        // file content is the acquisition timestamp; a lock older than 1h is
        // stale and broken (a crashed pass must not wedge the store forever).
        // An unparseable lock is treated as stale.
        Self::acquire_lock(store, now)?;
        let result = Self::run_phases(store, now);
        // Release even when the phases failed: a held lock would block every
        // later pass for the full stale window.
        let _ = std::fs::remove_file(store.lock_path());
        result
    }

    /// Atomically acquires the consolidate lock. Returns `Ok(())` on
    /// acquisition; a fresh-lock write race is impossible because creation is
    /// exclusive, and a stale lock is removed and retried once.
    pub(crate) fn acquire_lock(store: &MemoryStore, now: DateTime<Utc>) -> Result<(), MemoryError> {
        let path = store.lock_path();
        let create_exclusive = || {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut file| file.write_all(now.to_rfc3339().as_bytes()))
        };
        match create_exclusive() {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Existing lock: honor it unless stale, then retry once —
                // the remove/create pair races only against other staleness
                // breakers, and exclusive creation still guarantees a single
                // winner.
                let fresh = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|content| DateTime::parse_from_rfc3339(&content).ok())
                    .is_some_and(|acquired| now.timestamp() - acquired.timestamp() < 3600);
                if fresh {
                    return Err(MemoryError::Locked);
                }
                std::fs::remove_file(&path)?;
                // The retry can only fail with AlreadyExists (another
                // staleness breaker won the recreate race); any other IO
                // error propagates.
                create_exclusive().map_err(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        MemoryError::Locked
                    } else {
                        MemoryError::Io(e)
                    }
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The four phases without the lock (internal).
    fn run_phases(store: &MemoryStore, now: DateTime<Utc>) -> Result<DreamReport, MemoryError> {
        // Orient: read the store state.
        let index_before = store.read_index();
        let files = store.topic_files();
        // Gather: load every entry.
        let mut entries = Vec::new();
        for path in &files {
            if let Ok(content) = std::fs::read_to_string(path)
                && let Ok(entry) = MemoryEntry::from_markdown(&content)
            {
                entries.push(entry);
            }
        }
        // Consolidate: absolutize relative dates and merge duplicates.
        let mut consolidated: Vec<MemoryEntry> = Vec::new();
        for mut entry in entries {
            entry.body = absolutize_dates(&entry.body, now);
            match consolidated.iter_mut().find(|e| e.name == entry.name) {
                Some(existing) => {
                    existing.body.push('\n');
                    existing.body.push_str(&entry.body);
                }
                None => consolidated.push(entry),
            }
        }
        // Validate EVERY consolidated entry name BEFORE writing anything: a
        // single invalid name must not leave earlier topic files written
        // without their index lines (contract 118 validate-before-write). The
        // write pass re-derives the sanitized name through the same
        // coordinate system as `append` (contracts 103/109) — the first pass
        // guarantees it cannot fail.
        for entry in &consolidated {
            safe_topic_name(&entry.name)
                .ok_or_else(|| MemoryError::InvalidName(entry.name.clone()))?;
        }
        let mut lines = Vec::new();
        for entry in &consolidated {
            let name = safe_topic_name(&entry.name)
                .ok_or_else(|| MemoryError::InvalidName(entry.name.clone()))?;
            let topic = store.dir.join(format!("{name}.md"));
            std::fs::write(topic, entry.to_markdown())?;
            lines.push(index_line(&name, &entry.description));
        }
        // Prune: rebuild the index from the surviving entries, capped.
        store.write_index_capped(&lines)?;
        Ok(DreamReport {
            index_lines_before: index_before.len(),
            index_lines_after: store.read_index().len(),
            topics: consolidated.len(),
        })
    }
}

/// The outcome of one dream pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamReport {
    pub index_lines_before: usize,
    pub index_lines_after: usize,
    pub topics: usize,
}

/// Converts common relative dates to absolute ISO dates (Consolidate phase).
/// Relative words carry the *user's* calendar day, so the reference date is
/// the local-timezone date of `now`, not the UTC date (a user writing
/// "yesterday" late in the evening in a western timezone would otherwise
/// get the wrong absolute date).
///
/// The timezone is the machine's local zone — correct for the local CLI
/// where dream passes run on the user's host. A remote-serve deployment
/// (M4) must thread the *user's* timezone through explicitly instead of
/// relying on this implicit resolution.
#[must_use]
pub fn absolutize_dates(text: &str, now: DateTime<Utc>) -> String {
    let today = now.with_timezone(&chrono::Local).date_naive();
    let replacements = [
        ("yesterday", today - chrono::Days::new(1)),
        ("today", today),
        ("tomorrow", today + chrono::Days::new(1)),
    ];
    let mut out = text.to_owned();
    for (word, date) in replacements {
        let absolute = date.format("%Y-%m-%d").to_string();
        out = replace_case_insensitive(&out, word, &absolute);
    }
    out
}

/// Case-insensitive substring replacement.
///
/// All positions share one coordinate system per iteration: `rest` (original
/// casing) and `search` (lowercased) always start at the same absolute offset
/// because both advance in lockstep, so a `pos` returned by `search.find` is
/// used as-is to split `rest` — mixing in an absolute offset here was the
/// double-occurrence corruption (panic up close, silent byte loss far apart).
fn replace_case_insensitive(text: &str, word: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // One lowercase pass per word (not per iteration): the lowered copy is
    // reused by slicing the original at the found offsets — ASCII-only
    // lowering preserves byte offsets, so both stay in sync.
    let lowered = text.to_ascii_lowercase();
    let mut search = lowered.as_str();
    while let Some(pos) = search.find(word) {
        let (before, after) = rest.split_at(pos);
        out.push_str(before);
        out.push_str(replacement);
        rest = &after[word.len()..];
        search = &search[pos + word.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests;
