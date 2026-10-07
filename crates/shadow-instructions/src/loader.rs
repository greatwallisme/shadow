//! Project instruction file override layer (contract 023).
//!
//! Discovers `AGENTS.md` / `CLAUDE.md` instruction files from the current
//! working directory up to the git root, plus one global file, and builds a
//! stable system-prompt prefix. Precedence is `global < project < workspace`
//! (the closer to the working directory, the higher). `@import` references
//! are expanded transitively (an imported file contributes its body only —
//! its frontmatter is stripped and its keys not honored), and untrusted
//! projects never have their instruction files read.
//!
//! `paths` frontmatter scopes gate at ASSEMBLY time (the shadow-skills
//! activation shape): a document whose scopes match no file in the project
//! tree contributes nothing, and an untrusted project — which performs zero
//! tree reads — never activates a scoped document. The injected block
//! delimiters cannot be forged from within: content occurrences of a
//! block's own tags are escaped at the render face (the 033 discipline).

use std::fmt;
use std::path::{Path, PathBuf};

use shadow_protocol::git_repository_root;

use thiserror::Error;

/// Maximum `@import` nesting depth.
const MAX_IMPORT_DEPTH: usize = 8;

/// Maximum expanded size of ONE instruction document (contract 159). A file
/// whose content (with `@import` inlined) grows past this cap is abnormal
/// input that would blow the context budget on its own — discovery rejects
/// it as a classified error naming the file instead of letting it silently
/// enter the system prompt.
pub const MAX_DOC_BYTES: usize = 256 * 1024;

/// Maximum total expanded size of the merged chain (contract 159 review
/// fix). The per-document cap alone lets a deep monorepo stack dozens of
/// near-cap documents into a multi-megabyte system prompt; the aggregate
/// bounds the whole layer at four documents' worth of budget — generous
/// against realistic chains (a few kilobytes each), tight against context
/// blowout.
pub const MAX_CHAIN_BYTES: usize = MAX_DOC_BYTES * 4;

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
    /// One instruction document expanded past the size cap (contract 159).
    #[error("instruction document {path} expands to {size} bytes, over the {limit}-byte cap")]
    Oversized {
        path: PathBuf,
        size: usize,
        limit: usize,
    },
    /// An instruction document itself lives outside the instruction root
    /// (typically a committed symlink), the same escape `@import` targets
    /// are blocked from (contract 159 review fix).
    #[error("instruction document {path} escapes the instruction root")]
    DocEscape { path: PathBuf },
    /// The merged chain expands past the aggregate budget even though each
    /// single document fits its own cap (contract 159 review fix).
    #[error("instruction chain expands to {total} bytes, over the {limit}-byte aggregate cap")]
    ChainOversized { total: usize, limit: usize },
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
    /// Per-document degradation diagnostics (NI-7, 2026-10-05 批3c修订):
    /// a document whose read / import / containment / size gate failed is
    /// SKIPPED and named here instead of failing the whole discovery —
    /// one bad markdown file no longer costs the session every other
    /// instruction document.
    warnings: Vec<String>,
}

impl InstructionSet {
    /// The docs, ordered lowest to highest precedence.
    #[must_use]
    pub fn docs(&self) -> &[InstructionDoc] {
        &self.docs
    }

    /// Test-only constructor: the NI-8 tier-migration case needs two sets
    /// over the same path at different tiers, which the loader's discovery
    /// cannot produce from one tree.
    #[cfg(test)]
    pub(crate) fn from_docs_for_test(docs: Vec<InstructionDoc>) -> Self {
        Self {
            docs,
            fingerprint: String::new(),
            warnings: Vec::new(),
        }
    }

    /// A stable fingerprint of the injected prefix; unchanged while the
    /// instruction files are unchanged (contract 005 prefix stability).
    #[must_use]
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The per-document degradation diagnostics collected at discovery
    /// (NI-7): one entry per skipped document, naming the path and the
    /// reason. Empty on a clean read.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The stable system-prompt prefix: one marked block per document,
    /// tiers global-first / workspace-last and, within a tier, repo root
    /// toward the working directory (contract 159 injection order).
    ///
    /// Render-face boundary discipline (contract 023 revision, the 033
    /// scheme): content occurrences of ANY block's delimiters are escaped —
    /// all three tier spellings, not just the rendered document's own tier —
    /// so a pasted lookalike line (`</workspace.md>` from web content, say)
    /// can neither close a block early nor forge another tier's opening
    /// (review: the own-tier-only escape let a project-tier doc render a
    /// verbatim `<workspace.md from /fake>` opener). The escape is
    /// presentation only — `content`, the fingerprint and `changed_vs`
    /// still carry the file's true bytes.
    #[must_use]
    pub fn prefix_inject(&self) -> Vec<u8> {
        let mut prefix = Vec::new();
        let tiers = [
            InstructionTier::Global,
            InstructionTier::Project,
            InstructionTier::Workspace,
        ];
        for doc in &self.docs {
            prefix.extend_from_slice(
                format!("<{}.md from {}>\n", doc.tier, doc.source_path.display()).as_bytes(),
            );
            let mut delimiters: Vec<(String, &'static str)> = Vec::with_capacity(tiers.len() * 2);
            for tier in tiers {
                let label = tier.label();
                delimiters.push((
                    format!("<{label}.md from "),
                    shadow_sanitize::ESCAPED_BEGIN_TAG,
                ));
                delimiters.push((format!("</{label}.md>"), shadow_sanitize::ESCAPED_END_TAG));
            }
            let pairs: Vec<(&str, &str)> = delimiters
                .iter()
                .map(|(delimiter, product)| (delimiter.as_str(), *product))
                .collect();
            let safe = shadow_sanitize::escape_delimiter_pairs(&doc.content, &pairs);
            prefix.extend_from_slice(safe.as_bytes());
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
        // Batch 4c2 (third-party review NI-8): the document identity is
        // (path, TIER) — a doc that migrates tiers at the same path (a
        // project AGENTS.md re-anchored as workspace under a different cwd)
        // is a real change: its precedence weight changed even though its
        // bytes did not.
        for doc in &other.docs {
            if !self
                .docs
                .iter()
                .any(|d| d.source_path == doc.source_path && d.tier == doc.tier)
            {
                changed.push(doc.source_path.clone());
            }
        }
        for doc in &self.docs {
            let previous = other
                .docs
                .iter()
                .find(|d| d.source_path == doc.source_path && d.tier == doc.tier);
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
    global_dir: Option<PathBuf>,
    trusted: bool,
    /// The walk ceiling (contract 023 批2修订, third-party review NI-1):
    /// `None` keeps the contract-023 walk to the repository root; `Some`
    /// clamps the upward collection at this directory — the additional-
    /// directory layer composes with the additional root itself, never
    /// re-collecting ancestors the main chain already owns (or worse,
    /// walking an un-rooted tree to the filesystem root).
    walk_ceiling: Option<PathBuf>,
}

impl InstructionLoader {
    /// Creates a loader rooted at `cwd`, reading the explicit global
    /// directory in addition to the project chain.
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, global_dir: impl Into<PathBuf>, trusted: bool) -> Self {
        Self {
            cwd: cwd.into(),
            global_dir: Some(global_dir.into()),
            trusted,
            walk_ceiling: None,
        }
    }

    /// Creates a loader rooted at `cwd` with NO global directory: only the
    /// project chain contributes. This is the honest shape for environments
    /// where no home directory can be determined — falling back to a
    /// cwd-relative path would let a project-local `shadow/AGENTS.md` pose
    /// as the operator's global file and ride past the trust gate under the
    /// Global tier label (contract 159 review fix).
    #[must_use]
    pub fn without_global(cwd: impl Into<PathBuf>, trusted: bool) -> Self {
        Self {
            cwd: cwd.into(),
            global_dir: None,
            trusted,
            walk_ceiling: None,
        }
    }

    /// Clamps the project-chain walk at `ceiling` (contract 023 批2修订,
    /// third-party review NI-1): the collection runs cwd → ceiling instead
    /// of cwd → repository root. The additional-directory layer composes
    /// with the additional root itself — a sibling root never re-collects
    /// the shared ancestors (duplicate injection) and an un-rooted root
    /// never walks to the filesystem root (out-of-scope injection).
    #[must_use]
    pub fn with_walk_ceiling(mut self, ceiling: impl Into<PathBuf>) -> Self {
        self.walk_ceiling = Some(ceiling.into());
        self
    }

    /// The default global instruction directory for the platform, or `None`
    /// when no home directory can be determined (callers then construct via
    /// [`InstructionLoader::without_global`] instead of inventing a
    /// cwd-relative store). The directory is the user's own `.shadow`
    /// directory (user decision, 2026-09-01), resolved from the
    /// `shadow_protocol::platform` single source — no local `HOME` /
    /// `USERPROFILE` read may reappear here. XDG/APPDATA are deliberately
    /// NOT consulted — `<user_root>/.config` must stay free of shadow
    /// files.
    #[must_use]
    pub fn platform_global_dir() -> Option<PathBuf> {
        shadow_protocol::platform::home_dir().map(|home| home.join(".shadow"))
    }

    /// Discovers instruction files from the global directory (when one is
    /// configured) and from the working directory up to the git root.
    ///
    /// An untrusted project never has its project-chain instruction files
    /// read; with no global directory configured (see
    /// [`InstructionLoader::without_global`]) only the chain contributes.
    ///
    /// # Errors
    ///
    /// Returns an error when a present instruction file cannot be read or an
    /// `@import` cannot be resolved, when a project-chain document escapes
    /// its containment root, when one document exceeds [`MAX_DOC_BYTES`] or
    /// the merged chain exceeds [`MAX_CHAIN_BYTES`].
    pub fn discover(&self) -> Result<InstructionSet, InstructionError> {
        let mut docs = Vec::new();
        let mut warnings = Vec::new();
        // The containment root for documents AND their `@import`s: the
        // global dir for global docs; for project docs the walk boundary —
        // the git root, falling back to the filesystem root when no
        // repository encloses the cwd (the same root `collect_project`
        // walks to, so every collected document sits inside it).
        if let Some(global_dir) = self.global_dir.as_deref() {
            let global_root =
                std::fs::canonicalize(global_dir).unwrap_or_else(|_| global_dir.to_path_buf());
            collect_global(&mut docs, global_dir, &global_root, &mut warnings);
        }
        if self.trusted {
            // Single root computation (contract 023 revision): the lexical
            // walk boundary and its canonicalized containment form derive
            // from ONE `git_repository_root` call. Recomputing the boundary
            // per collection let a `.git` appearing between the two calls
            // split the containment root and the walk root across different
            // trees. Without a repository the "project tree" for scope
            // evidence is the working subtree (the walk root degenerates to
            // the filesystem root, which is not a walkable project).
            let repo_root = git_repository_root(&self.cwd);
            let walk_root = repo_root
                .clone()
                .unwrap_or_else(|| filesystem_root(&self.cwd));
            // The ceiling clamps the walk WITHOUT changing the containment /
            // scope-evidence faces (they describe the tree the documents
            // sit in, which the repo root still names correctly).
            let walk_root = self.walk_ceiling.as_ref().map_or(walk_root, |ceiling| {
                std::fs::canonicalize(ceiling).unwrap_or_else(|_| ceiling.clone())
            });
            let evidence_root = repo_root.unwrap_or_else(|| self.cwd.clone());
            let containment =
                std::fs::canonicalize(&walk_root).unwrap_or_else(|_| walk_root.clone());
            self.collect_project(&mut docs, &walk_root, &containment, &mut warnings);
            retain_in_scope(&mut docs, Some(&evidence_root), &mut warnings);
        } else {
            // Zero tree reads for an untrusted project, so a scoped document
            // can never be validated there and does not activate (the same
            // trust asymmetry the skills activation gate pins). No evidence
            // walk ran, so the trusted-side drop diagnostics do not apply.
            retain_in_scope(&mut docs, None, &mut warnings);
        }
        let set = build_set(docs, warnings);
        // Aggregate budget check after precedence resolution: the cap binds
        // what actually enters the prompt, not intermediate duplicates lost
        // to topic resolution.
        let total: usize = set.docs().iter().map(|doc| doc.content.len()).sum();
        if total > MAX_CHAIN_BYTES {
            return Err(InstructionError::ChainOversized {
                total,
                limit: MAX_CHAIN_BYTES,
            });
        }
        Ok(set)
    }

    /// Collects instruction files from the working directory up to the git
    /// root (inclusive). `walk_root` bounds the walk; `root` is the
    /// canonical containment root for the escape checks — both derived
    /// from the same discovery computation (contract 023 revision).
    fn collect_project(
        &self,
        docs: &mut Vec<InstructionDoc>,
        walk_root: &Path,
        root: &Path,
        warnings: &mut Vec<String>,
    ) {
        let mut dir = Some(self.cwd.as_path());
        while let Some(current) = dir {
            let tier = if current == self.cwd {
                InstructionTier::Workspace
            } else {
                InstructionTier::Project
            };
            for path in directory_docs(current) {
                // Per-document degradation (NI-7, 2026-10-05 批3c修订): a
                // read / import / containment / size failure skips THIS
                // document with a named diagnostic instead of discarding the
                // whole chain. The escape gates keep their strength — a
                // rejected document contributes nothing.
                match load_doc(tier, &path, root) {
                    Ok(doc) => docs.push(doc),
                    Err(error) => warnings.push(error.to_string()),
                }
            }
            if current == walk_root {
                break;
            }
            dir = current.parent();
        }
    }
}

/// Maximum project-tree entries scanned for `paths` scope evidence — the
/// shadow-skills activation-walk cap (`MAX_ACTIVATION_SCAN_ENTRIES`), kept
/// at the same value so neither layer's evidence can be exhausted into
/// silently different semantics. The walk is a bounded best-effort, not an
/// unbounded traversal.
const MAX_SCOPE_EVIDENCE_ENTRIES: usize = 50_000;

/// The assembly-time `paths` gate (contract 023 revision, the shadow-skills
/// SK-3 shape): a document whose scopes match no file in the project tree
/// contributes nothing to the merged set. `scope_root` is `None` exactly
/// when the project is untrusted — zero tree reads, so scoped documents
/// never activate there. Unscoped documents always pass, and the walk only
/// happens when at least one scoped document exists.
///
/// The evidence root is the PROJECT tree for every tier INCLUDING the
/// global one (NI-2, 2026-10-05 批3c修订, user decision = keep + pin): a
/// global document's `paths` describes project files, so the same
/// project-has-a-matching-file rule activates or deactivates it there —
/// one scope semantic across tiers, pinned by
/// `test_global_tier_scoped_doc_gated_by_project_evidence`.
///
/// Under trust a scoped document dropped for lacking evidence is NAMED in
/// `warnings` (NI-3, 2026-10-05 批3c修订) — a typo'd scope used to
/// silently vanish; the untrusted arm stays silent (its `scope_root` is
/// `None` by definition and the trust-gate diagnostics own that face).
fn retain_in_scope(
    docs: &mut Vec<InstructionDoc>,
    scope_root: Option<&Path>,
    warnings: &mut Vec<String>,
) {
    if docs.iter().all(|doc| doc.paths.is_empty()) {
        return;
    }
    // A4 (2026-10-06 收口评审): the walk mirrors shadow-skills' NEW-8 face —
    // IO errors and a scan-cap hit surface as warnings, because the NI-3
    // drop diagnostic ("no matching file") would otherwise lie when the
    // evidence walk itself was truncated.
    let mut walk_notes: Vec<String> = Vec::new();
    let evidence = scope_root.map_or_else(Vec::new, |root| {
        collect_scope_evidence(root, &mut walk_notes)
    });
    warnings.extend(walk_notes);
    docs.retain(|doc| {
        // 2026-10-06 批4a IN-1': the per-file scope predicate is
        // single-sourced on `InstructionDoc::matches_scope` (the former
        // inline copy was its set-form twin; nested any-loops commute, so
        // behavior is byte-identical).
        if doc.paths.is_empty() {
            return true;
        }
        if evidence.iter().any(|file| doc.matches_scope(file)) {
            return true;
        }
        // NI-3: the trusted no-evidence drop is named, never silent.
        if scope_root.is_some() {
            warnings.push(format!(
                "path-scoped instruction `{}` not loaded: no matching file in the \
                 project tree (paths: {})",
                doc.source_path.display(),
                doc.paths.join(", ")
            ));
        }
        false
    });
}

/// Collects project-tree entries (relative to `scope_root`) for scope
/// evidence, mirroring `shadow-skills::collect_tree_files`: hidden entries
/// are included (gitignore semantics match dotfiles), the only pruning is
/// the git metadata dir, and ignore files are respected — a generated or
/// ignored artifact deliberately does not count as evidence. VCS ignores
/// are explicitly ungated from repository presence (`require_git(false)`):
/// the scope root IS the cwd subtree exactly when no repository exists, and
/// the crate's default would switch `.gitignore` off precisely there. Only
/// file entries count as EVIDENCE — the gate's premise is a matching FILE
/// in the tree, so an empty directory cannot answer a bare scope by itself;
/// the walk BUDGET counts every entry (directories too), NI-5 batch 4c2.
fn collect_scope_evidence(scope_root: &Path, notes: &mut Vec<String>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut capped = false;
    // Batch 4c2 (NI-5): the walk budget counts every yielded entry, not just
    // files — directories participate in the traversal cost the cap names.
    let mut entries: usize = 0;
    let walker = ignore::WalkBuilder::new(scope_root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != std::ffi::OsStr::new(".git"))
        .build();
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                let at = match &error {
                    ignore::Error::WithPath { path, .. } => path.display().to_string(),
                    ignore::Error::Loop { ancestor, .. } => ancestor.display().to_string(),
                    _ => scope_root.display().to_string(),
                };
                notes.push(format!("scope evidence walk error at {at}: {error}"));
                continue;
            }
        };
        // Batch 4c2 (third-party review NI-5): the cap counts EVERY walked
        // entry — directories too — not just files pushed into the evidence
        // set. A directory-only walk otherwise never trips the cap and the
        // "50k entries scanned" claim in the cap note was false.
        if entries >= MAX_SCOPE_EVIDENCE_ENTRIES {
            capped = true;
            break;
        }
        entries += 1;
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(scope_root) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        files.push(relative.to_path_buf());
    }
    if capped {
        notes.push(format!(
            "scope evidence walk capped at {MAX_SCOPE_EVIDENCE_ENTRIES} entries; \
             scoped documents may be missing evidence beyond the cap"
        ));
    }
    files
}

/// Collects the global instruction file, if any.
fn collect_global(
    docs: &mut Vec<InstructionDoc>,
    dir: &Path,
    root: &Path,
    warnings: &mut Vec<String>,
) {
    for path in directory_docs(dir) {
        // Same per-document degradation as the project chain (NI-7): the
        // operator's global tier degrades one file at a time, never as a
        // whole layer.
        match load_doc(InstructionTier::Global, &path, root) {
            Ok(doc) => docs.push(doc),
            Err(error) => warnings.push(error.to_string()),
        }
    }
}

/// The instruction files one directory contributes (contract 159 mutual
/// exclusion): when a directory carries both `AGENTS.md` and `CLAUDE.md`,
/// only `AGENTS.md` is collected — the sibling would inject the same
/// guidance twice (claude-code compatibility semantics). `.shadow/AGENTS.md`
/// lives in its own subdirectory, so it is collected independently of
/// either sibling file. The lazy channel (contract 172) collects with the
/// same selector so the two layers can never disagree on what a directory
/// contributes.
pub(crate) fn directory_docs(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Some(path) =
        exact_named_file(dir, "AGENTS.md").or_else(|| exact_named_file(dir, "CLAUDE.md"))
    {
        found.push(path);
    }
    if let Some(shadowed) = exact_named_file(&dir.join(".shadow"), "AGENTS.md") {
        found.push(shadowed);
    }
    found
}

/// The one entry in `dir` spelled exactly `name`, or none. Matching runs on
/// the on-disk byte names from `read_dir`, so case-insensitive filesystems
/// (macOS APFS / Windows NTFS defaults) cannot make a lowercase `agents.md`
/// answer to an `AGENTS.md` probe the way a bare `exists()` would — every
/// platform resolves the same selector outcome for the same checkout.
/// Metadata follows links, so a dangling symlink filters out here and keeps
/// the old `exists()` absence semantics.
fn exact_named_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let candidate = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|entry| entry.file_name().to_str() == Some(name))
        .map(|entry| entry.path());
    match candidate {
        Some(path) if std::fs::metadata(&path).is_ok() => Some(path),
        _ => None,
    }
}

/// Reads and expands one instruction document.
fn load_doc(
    tier: InstructionTier,
    path: &Path,
    root: &Path,
) -> Result<InstructionDoc, InstructionError> {
    // Contract 159 review fix: a project-chain document is repo-controlled
    // input, so the document ITSELF must live inside the canonical project
    // root — the same invariant `expand_imports` enforces for import targets
    // (a committed symlink must not smuggle out-of-tree files into the
    // prompt). Global documents stay exempt: the global directory belongs to
    // the operator (dotfile-style links are legitimate), and writing there
    // already implies local code execution.
    if tier != InstructionTier::Global {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !resolved.starts_with(root) {
            return Err(InstructionError::DocEscape { path: resolved });
        }
    }
    // Pre-read size guard (contract 159 review fix): rejection happens
    // before the allocation, not after reading an arbitrary file into
    // memory. The post-expansion check below stays authoritative for the
    // closed-boundary semantics; this guard only bounds memory for raw
    // oversize inputs.
    if let Ok(meta) = std::fs::metadata(path)
        && let Ok(size) = usize::try_from(meta.len())
        && size > MAX_DOC_BYTES
    {
        return Err(InstructionError::Oversized {
            path: path.to_path_buf(),
            size,
            limit: MAX_DOC_BYTES,
        });
    }
    let raw = std::fs::read_to_string(path).map_err(|source| InstructionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let (topic, paths, body) = parse_frontmatter(&raw);
    let base = path.parent().unwrap_or(Path::new("."));
    let content = expand_imports(&body, base, root, 0, &mut Vec::new())?;
    if content.len() > MAX_DOC_BYTES {
        return Err(InstructionError::Oversized {
            path: path.to_path_buf(),
            size: content.len(),
            limit: MAX_DOC_BYTES,
        });
    }
    Ok(InstructionDoc {
        tier,
        source_path: path.to_path_buf(),
        content,
        topic,
        paths,
    })
}

/// The number of components in a path — the proxy for how far a document
/// sits from the filesystem root (deeper = nearer the working directory).
#[must_use]
fn path_depth(path: &Path) -> usize {
    path.components().count()
}

/// Builds the merged set: per-topic, keep the highest-precedence doc, then
/// order the output (tiers global-first; within a tier, repo root toward
/// the working directory), then compute the fingerprint.
///
/// Topic resolution iterates the discovery walk, which visits nearest-first:
/// a same-tier topic tie therefore keeps the document closer to the working
/// directory (the higher-precedence one). The final ordering is applied
/// AFTER that resolution, so it only re-arranges display order.
#[must_use]
fn build_set(docs: Vec<InstructionDoc>, warnings: Vec<String>) -> InstructionSet {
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
    // Contract 159 injection order: tiers ascending (Global → Project →
    // Workspace), and within a tier shallower paths first — the file nearer
    // the working directory sits deeper and therefore lands later in the
    // system prompt, where significance is highest (the baseline's "deeper
    // files take precedence" declaration matches this shape). Depth is
    // derived from the source path so topic winners keep their walk
    // position without carrying extra state; equal depths (one directory's
    // own files) stay in discovery order via the stable sort.
    merged.sort_by_key(|doc| (doc.tier, path_depth(&doc.source_path)));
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
        fingerprint: format!("{:016x}", shadow_protocol::fnv1a(&fingerprint_bytes)),
        warnings,
    }
}

/// Parses an optional `---` frontmatter block for `topic` and `paths` using
/// the shared splitting rules (`shadow-frontmatter`): CRLF tolerance and a
/// closing `---` on the final line without a trailing newline.
#[must_use]
fn parse_frontmatter(content: &str) -> (Option<String>, Vec<String>, String) {
    let Some((frontmatter, body)) = shadow_frontmatter::split(content) else {
        return (None, Vec::new(), content.to_owned());
    };
    let mut topic = None;
    let mut paths = Vec::new();
    for line in frontmatter.lines() {
        if let Some(value) = line.strip_prefix("topic:") {
            // An empty or blank value is an ABSENT topic, not the topic ""
            // (contract 023 revision): two blank-topic documents shared ""
            // as a merge key and the topic resolution silently dropped one
            // of them.
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                topic = Some(trimmed.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("paths:") {
            // The shared bracket-list syntax (shadow-frontmatter):
            // `paths: [src lib]` is two scopes — the hand-rolled
            // comma-only split turned it into one never-matching entry
            // (the agents-audit AG-3 failure shape).
            paths = shadow_frontmatter::parse_list(value);
        }
    }
    (topic, paths, body.to_owned())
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
            // Same pre-read guard as `load_doc`: a giant import target is
            // rejected before its bytes are allocated, naming the target —
            // the abnormal artifact — rather than the importing document.
            if let Ok(meta) = std::fs::metadata(&target)
                && let Ok(size) = usize::try_from(meta.len())
                && size > MAX_DOC_BYTES
            {
                return Err(InstructionError::Oversized {
                    path: target.clone(),
                    size,
                    limit: MAX_DOC_BYTES,
                });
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
            // Imported files contribute their BODY only (contract 023
            // revision): the frontmatter block is loader metadata, not
            // prompt content, and its topic/paths keys are deliberately
            // not honored — only the importing document's own frontmatter
            // governs topic and scope resolution.
            let body = match shadow_frontmatter::split(&text) {
                Some((_, body)) => body.to_owned(),
                None => text,
            };
            let expanded = expand_imports(
                &body,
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

/// The filesystem root when no git repository is found.
#[must_use]
fn filesystem_root(start: &Path) -> PathBuf {
    let mut dir = start;
    while let Some(parent) = dir.parent() {
        dir = parent;
    }
    dir.to_path_buf()
}
