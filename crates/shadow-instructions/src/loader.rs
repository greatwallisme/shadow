//! Project instruction file override layer (contract 023).
//!
//! Discovers `AGENTS.md` / `CLAUDE.md` instruction files from the current
//! working directory up to the git root, plus one global file, and builds a
//! stable system-prompt prefix. Precedence is `global < project < workspace`
//! (the closer to the working directory, the higher). `@import` references are
//! expanded transitively, and untrusted projects never have their instruction
//! files read.

use std::fmt;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Maximum `@import` nesting depth.
const MAX_IMPORT_DEPTH: usize = 8;

/// Errors produced while discovering or expanding instruction files.
#[derive(Debug, Error)]
pub enum InstructionError {
    /// The instruction file could not be read.
    #[error("failed to read instruction file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// An `@import` referenced a file that does not exist.
    #[error("instruction `@import` target {path} does not exist")]
    MissingImport { path: PathBuf },
    /// An `@import` formed a cycle.
    #[error("instruction `@import` cycle at {path}")]
    ImportCycle { path: PathBuf },
    /// `@import` nesting exceeded the depth limit.
    #[error("instruction `@import` depth exceeded while loading {path}")]
    ImportDepth { path: PathBuf },
    /// An `@import` escaped the instruction root via `..` or a symlink.
    #[error("instruction `@import` target {path} escapes the instruction root")]
    ImportEscape { path: PathBuf },
}

/// Where an instruction document came from; determines its precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InstructionTier {
    /// The user's global configuration directory.
    Global,
    /// Any project-level directory between the git root and the working dir.
    Project,
    /// The working directory itself.
    Workspace,
}

impl InstructionTier {
    /// The tier label used in the injected prefix.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Workspace => "workspace",
        }
    }
}

impl fmt::Display for InstructionTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One discovered instruction document, with its imports expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionDoc {
    /// The precedence tier.
    pub tier: InstructionTier,
    /// The on-disk source path.
    pub source_path: PathBuf,
    /// The expanded content (imports inlined).
    pub content: String,
    /// The optional override topic from frontmatter; two docs with the same
    /// topic keep only the higher-precedence one.
    pub topic: Option<String>,
    /// Optional path scope limiting the instruction to matching tool calls.
    pub paths: Vec<String>,
}

impl InstructionDoc {
    /// True when `candidate` is inside the doc's declared path scope (an empty
    /// scope matches everything). Scope semantics match `shadow-skills`:
    /// gitignore-style globs (`src/**`), a bare prefix matching the entry and
    /// its subtree at any depth.
    #[must_use]
    pub fn matches_scope(&self, candidate: &Path) -> bool {
        self.paths.is_empty()
            || self
                .paths
                .iter()
                .any(|scope| path_matches(scope, candidate))
    }
}

/// True when `candidate` matches one scope pattern (gitignore-style).
fn path_matches(scope: &str, candidate: &Path) -> bool {
    let scope = scope.trim_end_matches('/');
    if scope.is_empty() {
        return false;
    }
    if !scope.contains(['*', '?', '[', ']', '{', '}']) {
        let prefix = Path::new(scope);
        if candidate == prefix || candidate.starts_with(prefix) {
            return true;
        }
        return candidate
            .components()
            .any(|component| component.as_os_str() == prefix);
    }
    glob::Pattern::new(scope).is_ok_and(|pattern| pattern.matches_path(candidate))
}

/// The merged, precedence-resolved instruction set for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionSet {
    docs: Vec<InstructionDoc>,
    fingerprint: String,
}

impl InstructionSet {
    /// The docs, ordered lowest to highest precedence.
    #[must_use]
    pub fn docs(&self) -> &[InstructionDoc] {
        &self.docs
    }

    /// A stable fingerprint of the injected prefix; unchanged while the
    /// instruction files are unchanged (contract 005 prefix stability).
    #[must_use]
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The stable system-prompt prefix: one marked block per document, in
    /// precedence order (global first, workspace last).
    #[must_use]
    pub fn prefix_inject(&self) -> Vec<u8> {
        let mut prefix = Vec::new();
        for doc in &self.docs {
            prefix.extend_from_slice(
                format!("<{}.md from {}>\n", doc.tier, doc.source_path.display()).as_bytes(),
            );
            prefix.extend_from_slice(doc.content.as_bytes());
            if !doc.content.ends_with('\n') {
                prefix.push(b'\n');
            }
            prefix.extend_from_slice(format!("</{}.md>\n", doc.tier).as_bytes());
        }
        prefix
    }

    /// The source paths whose content differs from `other` (change attribution
    /// for cache-prefix rebuild diagnostics).
    #[must_use]
    pub fn changed_vs(&self, other: &InstructionSet) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        for doc in &other.docs {
            if !self.docs.iter().any(|d| d.source_path == doc.source_path) {
                changed.push(doc.source_path.clone());
            }
        }
        for doc in &self.docs {
            let previous = other.docs.iter().find(|d| d.source_path == doc.source_path);
            match previous {
                Some(prev) if prev.content != doc.content => changed.push(doc.source_path.clone()),
                None => changed.push(doc.source_path.clone()),
                _ => {}
            }
        }
        changed.sort();
        changed.dedup();
        changed
    }
}

/// Discovers and loads instruction files (contract 023).
#[derive(Debug, Clone)]
pub struct InstructionLoader {
    cwd: PathBuf,
    global_dir: PathBuf,
    trusted: bool,
}

impl InstructionLoader {
    /// Creates a loader rooted at `cwd` with an explicit global directory.
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, global_dir: impl Into<PathBuf>, trusted: bool) -> Self {
        Self {
            cwd: cwd.into(),
            global_dir: global_dir.into(),
            trusted,
        }
    }

    /// The default global instruction directory for the platform.
    #[must_use]
    pub fn platform_global_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            let base = std::env::var("APPDATA")
                .map(PathBuf::from)
                .or_else(|_| {
                    std::env::var("USERPROFILE")
                        .map(|profile| PathBuf::from(profile).join("AppData").join("Roaming"))
                })
                .unwrap_or_else(|_| PathBuf::from("."));
            base.join("shadow")
        }
        #[cfg(not(target_os = "windows"))]
        {
            let base = std::env::var("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|_| std::env::var("HOME").map(|home| PathBuf::from(home).join(".config")))
                .unwrap_or_else(|_| PathBuf::from("."));
            base.join("shadow")
        }
    }

    /// Discovers instruction files from the global directory and from the
    /// working directory up to the git root.
    ///
    /// An untrusted project never has its instruction files read.
    ///
    /// # Errors
    ///
    /// Returns an error when a present instruction file cannot be read or an
    /// `@import` cannot be resolved.
    pub fn discover(&self) -> Result<InstructionSet, InstructionError> {
        let mut docs = Vec::new();
        // The containment root for `@import`: the global dir for global docs,
        // the git root (falling back to the cwd) for project docs. Imports
        // resolving outside their root are rejected.
        let global_root =
            std::fs::canonicalize(&self.global_dir).unwrap_or(self.global_dir.clone());
        self.collect_global(&mut docs, &global_root)?;
        if self.trusted {
            let project_root = git_root(&self.cwd).map_or_else(|| self.cwd.clone(), PathBuf::from);
            let project_root = std::fs::canonicalize(&project_root).unwrap_or(project_root);
            self.collect_project(&mut docs, &project_root)?;
        }
        Ok(build_set(docs))
    }

    /// Collects the global instruction file, if any.
    fn collect_global(
        &self,
        docs: &mut Vec<InstructionDoc>,
        root: &Path,
    ) -> Result<(), InstructionError> {
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let path = self.global_dir.join(name);
            if path.exists() {
                docs.push(load_doc(InstructionTier::Global, &path, root)?);
            }
        }
        Ok(())
    }

    /// Collects instruction files from the working directory up to the git
    /// root (inclusive).
    fn collect_project(
        &self,
        docs: &mut Vec<InstructionDoc>,
        root: &Path,
    ) -> Result<(), InstructionError> {
        let walk_root = git_root(&self.cwd).unwrap_or_else(|| filesystem_root(&self.cwd));
        let mut dir = Some(self.cwd.as_path());
        while let Some(current) = dir {
            let tier = if current == self.cwd {
                InstructionTier::Workspace
            } else {
                InstructionTier::Project
            };
            for name in ["AGENTS.md", "CLAUDE.md", ".shadow/AGENTS.md"] {
                let path = current.join(name);
                if path.exists() {
                    docs.push(load_doc(tier, &path, root)?);
                }
            }
            if current == walk_root {
                break;
            }
            dir = current.parent();
        }
        Ok(())
    }
}

/// Reads and expands one instruction document.
fn load_doc(
    tier: InstructionTier,
    path: &Path,
    root: &Path,
) -> Result<InstructionDoc, InstructionError> {
    let raw = std::fs::read_to_string(path).map_err(|source| InstructionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let (topic, paths, body) = parse_frontmatter(&raw);
    let base = path.parent().unwrap_or(Path::new("."));
    let content = expand_imports(&body, base, root, 0, &mut Vec::new())?;
    Ok(InstructionDoc {
        tier,
        source_path: path.to_path_buf(),
        content,
        topic,
        paths,
    })
}

/// Builds the merged set: per-topic, keep the highest-precedence doc, then
/// order by tier (global first, workspace last), then compute the fingerprint.
#[must_use]
fn build_set(docs: Vec<InstructionDoc>) -> InstructionSet {
    let mut by_topic: std::collections::BTreeMap<String, InstructionDoc> =
        std::collections::BTreeMap::new();
    let mut untopicked = Vec::new();
    for doc in docs {
        if let Some(topic) = doc.topic.clone() {
            let winner = by_topic.entry(topic).or_insert_with(|| doc.clone());
            if doc.tier > winner.tier {
                *winner = doc;
            }
        } else {
            untopicked.push(doc);
        }
    }
    let mut merged = untopicked;
    merged.extend(by_topic.into_values());
    merged.sort_by_key(|doc| (doc.tier, doc.source_path.clone()));
    let mut fingerprint_bytes = Vec::new();
    for doc in &merged {
        fingerprint_bytes.extend_from_slice(doc.tier.label().as_bytes());
        // Hash the portable file name, not the full path: absolute prefixes
        // and platform separators would make the same logical checkout hash
        // differently across machines (contract 005 prefix stability).
        let name = doc.source_path.file_name().map_or_else(
            || doc.source_path.as_os_str().to_owned(),
            std::ffi::OsStr::to_owned,
        );
        fingerprint_bytes.extend_from_slice(name.to_string_lossy().as_bytes());
        fingerprint_bytes.extend_from_slice(doc.content.as_bytes());
    }
    InstructionSet {
        docs: merged,
        fingerprint: format!("{:016x}", fnv1a(&fingerprint_bytes)),
    }
}

/// Parses an optional `---` frontmatter block for `topic` and `paths`. The
/// delimiters tolerate CRLF line endings so a Windows checkout parses
/// identically to a Unix one.
#[must_use]
fn parse_frontmatter(content: &str) -> (Option<String>, Vec<String>, String) {
    let Some(open_len) = frontmatter_open_len(content) else {
        return (None, Vec::new(), content.to_owned());
    };
    let rest = &content[open_len..];
    let Some((end, sep_len)) = find_frontmatter_close(rest) else {
        return (None, Vec::new(), content.to_owned());
    };
    let frontmatter = &rest[..end];
    let body = &rest[end + sep_len..];
    let mut topic = None;
    let mut paths = Vec::new();
    for line in frontmatter.lines() {
        if let Some(value) = line.strip_prefix("topic:") {
            topic = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("paths:") {
            paths = value
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_matches('"').trim_matches('\'').to_owned())
                .collect();
        }
    }
    (topic, paths, body.to_owned())
}

/// The byte length of a leading `---` frontmatter line plus its terminator,
/// tolerating CRLF line endings.
fn frontmatter_open_len(content: &str) -> Option<usize> {
    let after = content.strip_prefix("---")?;
    if after.starts_with('\n') {
        Some(3 + 1)
    } else if after.starts_with("\r\n") {
        Some(3 + 2)
    } else {
        None
    }
}

/// Finds a closing `---` line in the frontmatter body, returning its start
/// offset and terminator length (`\n` or `\r\n`). A closing `---` on the
/// final line without a trailing newline still closes the block (same rule
/// as `shadow-skills`, so the same file parses everywhere).
fn find_frontmatter_close(rest: &str) -> Option<(usize, usize)> {
    if let Some(pos) = rest.find("\n---\n") {
        return Some((pos, "\n---\n".len()));
    }
    if let Some(pos) = rest.find("\n---\r\n") {
        return Some((pos, "\n---\r\n".len()));
    }
    // EOF right after the closing `---`: the delimiter is `...<LF>---` (an
    // optional CR may precede the EOF).
    let trimmed = rest.trim_end_matches('\r');
    if trimmed.ends_with("\n---") {
        let start = trimmed.len() - "\n---".len();
        return Some((start, trimmed.len() - start));
    }
    None
}

/// Expands `@import <path>` references transitively. A line is only a real
/// import when it is a column-zero `@import ` directive outside a fenced or
/// indented code block; documentation examples are passed through verbatim.
/// Every import target must stay inside `root` (`..` segments and symlinks
/// resolving outside are rejected).
fn expand_imports(
    content: &str,
    base_dir: &Path,
    root: &Path,
    depth: usize,
    chain: &mut Vec<PathBuf>,
) -> Result<String, InstructionError> {
    if depth > MAX_IMPORT_DEPTH {
        return Err(InstructionError::ImportDepth {
            path: base_dir.to_path_buf(),
        });
    }
    let mut out = String::new();
    let mut in_fence = false;
    for line in content.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if !in_fence && let Some(import) = line.strip_prefix("@import ") {
            let joined = base_dir.join(import.trim());
            // Canonicalize for the cycle check so equivalent spellings of the
            // same file (`./a.md` vs `a.md`, or `..` segments) are recognized
            // as a cycle instead of recursing to the depth cap. It also
            // resolves symlinks, so the containment check below cannot be
            // bypassed by a link pointing outside the root.
            let target = std::fs::canonicalize(&joined).unwrap_or(joined);
            if !target.starts_with(root) {
                return Err(InstructionError::ImportEscape { path: target });
            }
            if chain.contains(&target) {
                return Err(InstructionError::ImportCycle { path: target });
            }
            let text = match std::fs::read_to_string(&target) {
                Ok(text) => text,
                Err(_source) if !target.exists() => {
                    return Err(InstructionError::MissingImport { path: target });
                }
                Err(source) => {
                    return Err(InstructionError::Io {
                        path: target,
                        source,
                    });
                }
            };
            chain.push(target.clone());
            let expanded = expand_imports(
                &text,
                target.parent().unwrap_or(base_dir),
                root,
                depth + 1,
                chain,
            )?;
            chain.pop();
            out.push_str(&expanded);
            if !expanded.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// The nearest ancestor of `start` that contains a `.git` entry.
#[must_use]
fn git_root(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        if current.join(".git").exists() {
            return Some(current.to_path_buf());
        }
        dir = current.parent();
    }
    None
}

/// The filesystem root when no git repository is found.
#[must_use]
fn filesystem_root(start: &Path) -> PathBuf {
    let mut dir = start;
    while let Some(parent) = dir.parent() {
        dir = parent;
    }
    dir.to_path_buf()
}

/// The FNV-1a 64-bit hash used for the prefix fingerprint.
#[must_use]
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
