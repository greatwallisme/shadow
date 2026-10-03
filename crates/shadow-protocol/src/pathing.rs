//! Pure lexical path predicates — the single source for "is this path
//! inside that root" comparisons (2026-10-03 review F-14): the containment
//! question has three hand-rolled shapes across shadow-cli (`/add-dir`
//! string prefix) and shadow-sandbox (boot-mount and additional-root
//! admission), and any boundary fix landing in one copy but not the others
//! splits the verdicts ("the command layer admits, the sandbox denies").
//! Component-based and filesystem-free: the target may not exist yet, so
//! `canonicalize` is unavailable, and a raw `starts_with` comparison can be
//! bypassed with a `sub/../../etc/shadow` escape (contract 043).

use std::path::{Component, Path, PathBuf};

/// Lexically normalizes a path by removing `.` and collapsing `..` segments
/// without touching the filesystem. A `..` that would pop past the root is
/// dropped.
#[must_use]
pub fn lexically_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // Never pop past the filesystem root or an empty path.
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// True when `target` is `root` itself or lives underneath it, both sides
/// lexically normalized first (an escaped spelling like
/// `root/../root/child` still counts as inside; a `root-sibling` prefix
/// collision does not).
#[must_use]
pub fn path_within(target: &Path, root: &Path) -> bool {
    let normalized_root = lexically_normalize(root);
    let normalized_target = lexically_normalize(target);
    normalized_target == normalized_root || normalized_target.starts_with(normalized_root.as_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexically_normalize_collapses_dots_and_clamps_parent_escape() {
        let root = Path::new("/workspace");
        // A parent traversal that still "starts with" the root on raw
        // components must not read as an escape after normalization.
        let escape = lexically_normalize(&root.join("../../etc/shadow"));
        assert_eq!(escape, PathBuf::from("/etc/shadow"));
        assert!(!path_within(&escape, root));
        assert_eq!(
            lexically_normalize(Path::new("/a/./b/../c")),
            PathBuf::from("/a/c")
        );
        assert_eq!(
            lexically_normalize(Path::new("../../../top")),
            PathBuf::from("top"),
            "a parent escape past an empty path is clamped, not popped"
        );
    }

    #[test]
    fn path_within_covers_root_itself_and_rejects_prefix_collisions() {
        let root = Path::new("/workspace");
        assert!(path_within(Path::new("/workspace"), root));
        assert!(path_within(Path::new("/workspace/child/grand"), root));
        assert!(path_within(
            Path::new("/workspace/../workspace/child"),
            root
        ));
        assert!(
            !path_within(Path::new("/workspace-twin/child"), root),
            "a shared text prefix is not containment"
        );
        assert!(!path_within(Path::new("/etc/passwd"), root));
        // Trailing separators on either side normalize to the same shape.
        assert!(path_within(
            Path::new("/workspace/child/"),
            Path::new("/workspace/")
        ));
    }
}
