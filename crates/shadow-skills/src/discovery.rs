//! Skill discovery from project / global directories (contract 017).

use std::path::{Path, PathBuf};

use crate::skill::{Skill, parse_skill};

/// Discovers skills from `.shadow/skills/<name>/SKILL.md` in the working
/// directory tree up to the git root, plus the global skills directory.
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

    /// Discovers skills, returning each parsed skill plus any parse errors
    /// (invalid frontmatter is reported, not silently dropped).
    ///
    /// Collection order makes project skills win over global ones for the same
    /// name: `SkillManager::get` resolves the first same-name match, so the
    /// project tier (the most specific scope) is collected first.
    #[must_use]
    pub fn discover(&self) -> (Vec<Skill>, Vec<String>) {
        let mut skills = Vec::new();
        let mut errors = Vec::new();
        if self.trusted {
            let root = git_root(&self.cwd).unwrap_or_else(|| filesystem_root(&self.cwd));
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
        (skills, errors)
    }
}

/// Collects every `SKILL.md` under `<dir>/<name>/`.
fn collect_dir(dir: &Path, skills: &mut Vec<Skill>, errors: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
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
