//! Skill discovery from project / global directories (contract 017).

use std::path::{Path, PathBuf};

use shadow_protocol::git_repository_root;

use crate::skill::{Skill, parse_skill};

/// Upper bound on project-tree entries examined per assembly for `paths`
/// activation (contract 017 revision 2026-09-21, named like the listing cap
/// on the 171 renderer): a tree past the cap stops widening the evidence
/// set, so a pathological untracked tree cannot stall startup. The bounded
/// budget mirrors the fixed-cap philosophy of the listing itself.
const MAX_ACTIVATION_SCAN_ENTRIES: usize = 50_000;

/// Discovers skills from `.shadow/skills/<name>/SKILL.md` in the working
/// directory tree up to the git root, plus the global skills directory.
///
/// The returned list is RESOLVED — the properties every consumer (the
/// model-facing listing, the slash menu) relies on, enforced here once
/// instead of per consumer:
///
/// - **Conditional activation, THEN same-name resolution.** When any
///   discovered skill declares `paths`, the project tree is walked ONCE
///   (hidden entries included, gitignore-respecting, capped at
///   [`MAX_ACTIVATION_SCAN_ENTRIES`]) and a scoped skill stays in the pool
///   only if some tree entry matches. The name dedup runs AFTER that
///   filter, so the winner is resolved among ACTIVE skills: a project twin
///   that is inactive under its `paths` scope never suppresses the global
///   unconditional twin — the name survives with the global entry instead
///   of vanishing entirely. Once both twins are active, collection order
///   decides: the project tree from `cwd` upward (deepest — most specific
///   — scope first), then the global tier; the FIRST skill with a given
///   name wins and every later same-name twin is dropped. A project skill
///   therefore shadows a global one wholesale — including its gates: a
///   project `disable-model-invocation: true` locks the name for the
///   global twin too (the twin never reaches any consumer, so it cannot be
///   invoked behind the project's back — the review SK-1 defect shape,
///   where the resolution lived only in a type no production code called).
/// - **The scan runs only for trusted projects**: the evidence is the
///   project tree itself, which the trust gate owns. An untrusted project
///   never contributes activation evidence, so path-conditional skills
///   stay inactive there — and every such inactivity is NAMED in the
///   diagnostics, never silent (contract 086 observability family).
///   Evaluated once per assembly, the result is part of the startup
///   snapshot — no mid-session drift (contract 171 snapshot discipline).
#[derive(Debug, Clone)]
pub struct SkillLoader {
    cwd: PathBuf,
    global_dir: Option<PathBuf>,
    trusted: bool,
}

impl SkillLoader {
    /// Creates a loader rooted at `cwd`. `global_dir` is `None` when no home
    /// directory is determinable (empty env values count as unset) — the
    /// global tier is then skipped entirely, never replaced by a CWD-relative
    /// stand-in: a relative path would let a repository-supplied directory
    /// impersonate the operator's globals, which load OUTSIDE the trust gate
    /// (the 159 defect shape; review 2026-09-01 on commit 082b5d2).
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, global_dir: Option<PathBuf>, trusted: bool) -> Self {
        Self {
            cwd: cwd.into(),
            global_dir,
            trusted,
        }
    }

    /// Discovers skills, returning the resolved list plus any diagnostics
    /// (invalid frontmatter and unreadable manifests/directories are
    /// reported, not silently dropped).
    #[must_use]
    pub fn discover(&self) -> (Vec<Skill>, Vec<String>) {
        let mut skills = Vec::new();
        let mut errors = Vec::new();
        if self.trusted {
            for skills_dir in project_skill_dirs(&self.cwd) {
                collect_dir(&skills_dir, &mut skills, &mut errors);
            }
        }
        if let Some(global_dir) = &self.global_dir {
            collect_dir(global_dir, &mut skills, &mut errors);
        }
        self.apply_path_activation(&mut skills, &mut errors);
        dedup_by_name(&mut skills);
        // REQ-SHADOW-042-SKILLS: body and allowed-tools render through the
        // protocol single source at discovery. Discovery has no session, so
        // the session-id / effort forms ride verbatim by contract; the two
        // directory forms render here. Same-path re-reads are idempotent
        // (the render is stable on already-rendered text unless the operator
        // literally writes a directory-shaped path — accepted).
        for skill in &mut skills {
            let skill_dir = skill.source_path.parent().map(std::path::Path::to_path_buf);
            let render = |text: &str| {
                let variables = shadow_protocol::template_render::TemplateVariables {
                    skill_dir: skill_dir.as_deref(),
                    project_dir: &self.cwd,
                    session_id: None,
                    effort: None,
                    arguments: None,
                };
                shadow_protocol::template_render::render_template_variables(text, &variables)
            };
            skill.body = render(&skill.body);
            skill.allowed_tools = skill.allowed_tools.iter().map(|t| render(t)).collect();
        }
        (skills, errors)
    }

    /// The single-sourced skip hint for the operator: names the project-tier
    /// skills that exist on disk but were NOT collected because the project
    /// is untrusted, plus the trust escape hatch. `None` when nothing was
    /// skipped (trusted projects always; also untrusted projects with no
    /// project skills on disk). The session prompt never consumes this —
    /// every CLI assembly point surfaces it so a trust-gated skip cannot
    /// masquerade as "no skills exist" (contract 086 observability family;
    /// the untrusted face previously gave the operator zero skill-specific
    /// signal).
    #[must_use]
    pub fn untrusted_skip_diagnostic(&self) -> Option<String> {
        let names = self.untrusted_project_skill_names();
        if names.is_empty() {
            return None;
        }
        Some(format!(
            "{} project skill(s) skipped (untrusted project; set SHADOW_TRUST_PROJECT=1): {}",
            names.len(),
            names.join(", ")
        ))
    }

    /// Names of project-tier skills on disk under the trust gate. Empty for
    /// a trusted project (nothing is skipped). Manifest detection matches
    /// `collect_dir` (`exists()`, not `is_file()`) so the reported list is
    /// exactly what collection WOULD have read.
    fn untrusted_project_skill_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.trusted {
            return names;
        }
        for skills_dir in project_skill_dirs(&self.cwd) {
            let Ok(entries) = std::fs::read_dir(&skills_dir) else {
                continue;
            };
            let mut paths: Vec<_> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect();
            paths.sort();
            for skill_dir in paths {
                if skill_dir.join("SKILL.md").exists() {
                    names.push(
                        skill_dir
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        names
    }

    /// Filters `skills` down to path-unconditional skills plus path-scoped
    /// skills whose scope matches at least one project-tree entry. A no-op
    /// until some skill declares `paths` (no scan, no cost). Under trust the
    /// tree walk supplies the evidence; without trust no evidence is read,
    /// so a scoped skill can never activate and is dropped rather than
    /// treated as vacuously active — every dropped skill is NAMED in the
    /// diagnostics (contract 086: a trust-driven inactivity must not
    /// masquerade as an absent skill).
    ///
    /// Under trust a scoped skill's own directory subtree is excluded from
    /// its evidence (2026-10-05 批3c修订, skills NEW-2): otherwise a skill
    /// declaring `paths: [<own-dir-name>]` is always activated by its own
    /// SKILL.md — the scope gate would certify itself. A trusted scoped
    /// skill dropped for lacking evidence is likewise NAMED (skills NEW-3,
    /// the same observability the untrusted arm already had).
    fn apply_path_activation(&self, skills: &mut Vec<Skill>, errors: &mut Vec<String>) {
        if !skills.iter().any(|skill| !skill.paths.is_empty()) {
            return;
        }
        if !self.trusted {
            for skill in skills.iter().filter(|skill| !skill.paths.is_empty()) {
                errors.push(format!(
                    "path-scoped skill `{}` not activated: untrusted project supplies \
                     no activation evidence (set SHADOW_TRUST_PROJECT=1)",
                    skill.name
                ));
            }
            skills.retain(|skill| skill.paths.is_empty());
            return;
        }
        let tree = collect_tree_files(&self.cwd, errors);
        let mut kept = Vec::with_capacity(skills.len());
        for skill in skills.drain(..) {
            if skill.paths.is_empty() {
                kept.push(skill);
                continue;
            }
            // The per-skill test runs inline over the shared tree — no
            // per-skill materialized copy (A11, 2026-10-06 收口评审).
            let active = skill.paths.is_empty()
                || tree
                    .iter()
                    .any(|entry| self.is_valid_evidence(entry, &skill) && skill.active_for(entry));
            if active {
                kept.push(skill);
            } else {
                errors.push(format!(
                    "path-scoped skill `{}` not activated: no matching file in the \
                     project tree (paths: {})",
                    skill.name,
                    skill.paths.join(", ")
                ));
            }
        }
        *skills = kept;
    }

    /// True when `entry` may serve as THIS skill's activation evidence: the
    /// skill's own directory subtree is excluded (skills NEW-2), everything
    /// else counts. A skill outside the walk root (global tier) excludes
    /// nothing.
    fn is_valid_evidence(&self, entry: &PathBuf, skill: &Skill) -> bool {
        match skill.source_path.parent() {
            Some(own_dir) => !self.cwd.join(entry).starts_with(own_dir),
            None => true,
        }
    }
}

/// The `.shadow/skills` directories of the project tier, from `cwd` upward
/// to the git root (or the filesystem root when no repository is found) —
/// the single walk shared by collection and the untrusted skip report, so
/// the two can never disagree about what the project tier contains.
fn project_skill_dirs(cwd: &Path) -> Vec<PathBuf> {
    let root = git_repository_root(cwd).unwrap_or_else(|| filesystem_root(cwd));
    let mut dirs = Vec::new();
    let mut dir = Some(cwd);
    while let Some(current) = dir {
        dirs.push(current.join(".shadow").join("skills"));
        if current == root {
            break;
        }
        dir = current.parent();
    }
    dirs
}

/// Drops every skill whose name was already seen, keeping the first
/// occurrence (deepest project scope first, then global — see
/// [`SkillLoader::discover`]). Runs AFTER activation: the winner is
/// resolved among ACTIVE skills, so an inactive conditional twin never
/// suppresses a same-name skill that would otherwise be listed.
fn dedup_by_name(skills: &mut Vec<Skill>) {
    let mut seen = std::collections::BTreeSet::new();
    skills.retain(|skill| seen.insert(skill.name.clone()));
}

/// Collects project-tree entries (relative to `cwd`) for `paths` activation,
/// capped at [`MAX_ACTIVATION_SCAN_ENTRIES`]. Hidden entries are INCLUDED
/// (unlike ripgrep's default): gitignore semantics match dotfiles, so a
/// scope such as `.github/workflows` must find evidence there — the only
/// pruning beyond that is the git metadata dir itself, repository
/// bookkeeping rather than project content. Gitignore/`.ignore` files are
/// still respected: an ignored file (a generated artifact, `target/`)
/// deliberately does not count as activation evidence. VCS ignores are
/// explicitly ungated from repository presence (`require_git(false)`) — the
/// crate default switches `.gitignore` off precisely when no `.git` exists,
/// which is when the walk root is a bare non-repo checkout's subtree. Only
/// file entries count as evidence: the activation premise is a matching
/// FILE in the tree, so an empty directory cannot answer a bare scope.
///
/// Walk IO errors and a cap hit surface through `errors` (skills NEW-8,
/// 2026-10-05 批3c修订): undercounted evidence must not stay silent — a
/// dropped entry could have been the one file a scoped skill needed.
fn collect_tree_files(cwd: &Path, errors: &mut Vec<String>) -> Vec<PathBuf> {
    collect_tree_files_capped(cwd, MAX_ACTIVATION_SCAN_ENTRIES, errors)
}

/// The cap-parameterized walk body (the production cap is the named
/// constant; tests exercise the truncation note with a small cap).
pub(crate) fn collect_tree_files_capped(
    cwd: &Path,
    cap: usize,
    errors: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut capped = false;
    let walker = ignore::WalkBuilder::new(cwd)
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
                    _ => cwd.display().to_string(),
                };
                errors.push(format!("activation tree walk error at {at}: {error}"));
                continue;
            }
        };
        if files.len() >= cap {
            capped = true;
            break;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(cwd) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        files.push(relative.to_path_buf());
    }
    if capped {
        errors.push(format!(
            "activation tree evidence capped at {cap} entries; path-scoped skills \
             may be missing evidence beyond the cap"
        ));
    }
    files
}

/// Collects every `SKILL.md` under `<dir>/<name>/`.
fn collect_dir(dir: &Path, skills: &mut Vec<Skill>, errors: &mut Vec<String>) {
    // A missing directory is a normal skip (most tiers have no skills dir);
    // a directory that EXISTS but cannot be read (permissions changed) is an
    // error that must surface — silently treating it as empty hides every
    // skill inside it, the same 086 observability rule the manifest level
    // already follows.
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            errors.push(format!("{}: unreadable directory: {error}", dir.display()));
            return;
        }
    };
    let mut names = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    names.sort();
    for skill_dir in names {
        let manifest = skill_dir.join("SKILL.md");
        // A missing manifest is a normal skip (the directory is not a skill);
        // a manifest that EXISTS but cannot be read (permissions changed,
        // TOCTOU disappearance, a directory named SKILL.md) is an error that
        // must surface — silently dropping it hides a skill the user expects
        // (contract 086 reload IO observability).
        if !manifest.exists() {
            continue;
        }
        let content = match std::fs::read_to_string(&manifest) {
            Ok(content) => content,
            Err(error) => {
                errors.push(format!("{}: unreadable: {error}", manifest.display()));
                continue;
            }
        };
        match parse_skill(&manifest, &content) {
            Ok(skill) => skills.push(skill),
            Err(error) => errors.push(error.to_string()),
        }
    }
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
