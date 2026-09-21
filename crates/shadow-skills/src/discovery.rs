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
/// The returned list is RESOLVED — the two properties every consumer (the
/// model-facing listing, the slash menu) relies on, enforced here once
/// instead of per consumer:
///
/// - **Same-name resolution (project wins).** Collection order walks the
///   project tree from `cwd` upward (deepest — most specific — scope
///   first), then the global tier; the FIRST skill with a given name wins
///   and every later same-name twin is dropped. A project skill therefore
///   shadows a global one wholesale — including its gates: a project
///   `disable-model-invocation: true` locks the name for the global twin
///   too (the twin never reaches any consumer, so it cannot be invoked
///   behind the project's back — the review SK-1 defect shape, where the
///   resolution lived only in a type no production code called).
/// - **Conditional activation.** When any discovered skill declares
///   `paths`, the project tree is walked ONCE (gitignore-respecting,
///   capped at [`MAX_ACTIVATION_SCAN_ENTRIES`] entries) and a scoped skill
///   stays listed only if some tree entry matches. The scan runs only for
///   trusted projects: the evidence is the project tree itself, which the
///   trust gate owns (an untrusted project never contributes activation
///   evidence, so path-conditional skills stay inactive there). Evaluated
///   once per assembly, the result is part of the startup snapshot — no
///   mid-session drift (contract 171 snapshot discipline).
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
            let root = git_repository_root(&self.cwd).unwrap_or_else(|| filesystem_root(&self.cwd));
            let mut dir = Some(self.cwd.as_path());
            while let Some(current) = dir {
                collect_dir(
                    &current.join(".shadow").join("skills"),
                    &mut skills,
                    &mut errors,
                );
                if current == root {
                    break;
                }
                dir = current.parent();
            }
        }
        if let Some(global_dir) = &self.global_dir {
            collect_dir(global_dir, &mut skills, &mut errors);
        }
        dedup_by_name(&mut skills);
        self.apply_path_activation(&mut skills);
        (skills, errors)
    }

    /// Names of project-tree skills that exist on disk but were NOT
    /// collected because the project is untrusted (the trust gate skips the
    /// project tier entirely). Always empty for a trusted project. The
    /// session prompt never consumes this — the CLI surfaces it as a stderr
    /// warning so a silent skip cannot masquerade as "no skills exist"
    /// (contract 086 observability family; the untrusted face previously
    /// gave the operator zero skill-specific signal).
    #[must_use]
    pub fn untrusted_project_skill_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.trusted {
            return names;
        }
        let root = git_repository_root(&self.cwd).unwrap_or_else(|| filesystem_root(&self.cwd));
        let mut dir = Some(self.cwd.as_path());
        while let Some(current) = dir {
            let skills_dir = current.join(".shadow").join("skills");
            if let Ok(entries) = std::fs::read_dir(&skills_dir) {
                let mut paths: Vec<_> = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect();
                paths.sort();
                for skill_dir in paths {
                    if skill_dir.join("SKILL.md").is_file() {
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
            if current == root {
                break;
            }
            dir = current.parent();
        }
        names
    }

    /// Filters `skills` down to path-unconditional skills plus path-scoped
    /// skills whose scope matches at least one project-tree entry. A no-op
    /// until some skill declares `paths` (no scan, no cost). Under trust the
    /// tree walk supplies the evidence; without trust no evidence is read,
    /// so a scoped skill can never activate and is dropped rather than
    /// treated as vacuously active (see the type-level docs).
    fn apply_path_activation(&self, skills: &mut Vec<Skill>) {
        if !skills.iter().any(|skill| !skill.paths.is_empty()) {
            return;
        }
        if !self.trusted {
            skills.retain(|skill| skill.paths.is_empty());
            return;
        }
        let tree = collect_tree_files(&self.cwd);
        skills.retain(|skill| skill.paths.is_empty() || skill.active_for_any(&tree));
    }
}

/// Drops every skill whose name was already seen, keeping the first
/// occurrence (deepest project scope first, then global — see
/// [`SkillLoader::discover`]).
fn dedup_by_name(skills: &mut Vec<Skill>) {
    let mut seen = std::collections::BTreeSet::new();
    skills.retain(|skill| seen.insert(skill.name.clone()));
}

/// Collects project-tree entries (relative to `cwd`) for `paths` activation,
/// gitignore-respecting, capped at [`MAX_ACTIVATION_SCAN_ENTRIES`].
fn collect_tree_files(cwd: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in ignore::WalkBuilder::new(cwd).build().flatten() {
        if files.len() >= MAX_ACTIVATION_SCAN_ENTRIES {
            break;
        }
        let Ok(relative) = entry.path().strip_prefix(cwd) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        files.push(relative.to_path_buf());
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
