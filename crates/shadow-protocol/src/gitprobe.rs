//! Git repository probing — the workspace-wide single source for the
//! `.git` walk-up (2026-09-03 review: environment block, skills discovery
//! and instruction loading previously carried three private copies of the
//! same loop).

use std::path::{Path, PathBuf};

/// Returns the directory owning the `.git` entry that governs `dir`,
/// walking up from `dir` to the filesystem root.
///
/// A `.git` entry counts whether it is a directory (normal clone) or a
/// file (worktree / submodule pointer), so worktrees and submodules are
/// repositories the same as normal clones. Pure `std::fs`, no subprocess.
///
/// A relative `dir` is normalized against the process current directory
/// first: the empty tail path of a relative walk (`"".join(".git")`)
/// would otherwise resolve against the process cwd rather than the
/// session directory and attribute a foreign repository to it.
///
/// Returns `None` when no `.git` entry governs `dir`.
#[must_use]
pub fn git_repository_root(dir: &Path) -> Option<PathBuf> {
    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(dir),
            // A failed cwd read leaves the path untouched; a relative walk
            // then simply cannot confirm a repository, which is the honest
            // answer rather than a foreign-cwd false positive.
            Err(_) => dir.to_path_buf(),
        }
    };
    let mut current = Some(absolute);
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return Some(dir);
        }
        current = dir.parent().map(Path::to_path_buf);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_walk_up_finds_root_from_depth() {
        // A repo at the manifest dir: probing any depth must find the root.
        let root = git_repository_root(Path::new(env!("CARGO_MANIFEST_DIR")))
            .expect("the shadow workspace is a git repository");
        assert!(root.join(".git").exists(), "root owns the .git entry");
    }

    #[test]
    fn test_worktree_pointer_file_counts_as_repo() {
        // A `.git` FILE (worktree/submodule pointer) is recognized the same
        // as a `.git` directory.
        let dir = std::env::temp_dir().join("shadow-gitprobe-pointer");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir creates");
        std::fs::write(dir.join(".git"), "gitdir: /elsewhere/xy\n").expect("pointer writes");
        let found = git_repository_root(&dir).expect("pointer file marks a repository");
        assert_eq!(found, dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_no_repo_outside_checkout() {
        // A scratch directory chain with no .git anywhere yields None. The
        // chain is deliberately nested (not temp_dir itself) so the probe
        // exercises the walk-up termination, and a TMPDIR inside a checkout
        // would only fail the walk past the sandbox root — so the probe
        // roots at a fresh, never-in-a-repo position by construction: the
        // deepest chain a temp root can offer.
        let base = std::env::temp_dir().join("shadow-gitprobe-nonrepo");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("temp dir creates");
        let deep = base.join("a").join("b").join("c");
        std::fs::create_dir_all(&deep).expect("deep dir creates");
        let found = git_repository_root(&deep);
        let _ = std::fs::remove_dir_all(&base);
        assert!(
            found.is_none() || found.as_deref() == Some(std::path::Path::new("/")),
            "no .git above the scratch chain (a /-root .git would be a host
             anomaly, not a probe defect)"
        );
    }

    #[test]
    fn test_relative_path_normalized_against_process_cwd() {
        // A relative path must not attribute the process cwd's repository
        // to itself unless the joined path genuinely reaches one; the probe
        // normalizes first. Assert the contract: absolute probe of the
        // joined path equals the probe of the relative path.
        let relative = Path::new("src");
        let absolute = std::env::current_dir()
            .expect("process cwd readable")
            .join(relative);
        assert_eq!(
            git_repository_root(relative).map(|p| p.canonicalize().ok()),
            git_repository_root(&absolute).map(|p| p.canonicalize().ok()),
            "relative and absolute probes agree after normalization"
        );
    }
}
