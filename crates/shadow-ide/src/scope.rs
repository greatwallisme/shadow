//! Selection OWNERSHIP: which editor selection belongs to this session
//! (REQ-SHADOW-049-SCOPE).
//!
//! `~/.shadow/ide/` is machine-wide. Every VSCode window writes a lock file
//! there regardless of which shadow session is running, so "the newest
//! selection across every connected window" is a selection from SOME project,
//! not necessarily from this one. Injecting that into another session's
//! prompt is a silent correctness failure: the model reads the block as "the
//! code I am currently looking at" and answers about a file in a repository
//! the operator never mentioned.
//!
//! Ownership is therefore derived, per read, from the one thing shadow knows
//! about its own session: the working directories. A selection belongs to the
//! session when its `filePath` resolves inside that set.
//!
//! Two properties are load-bearing:
//!
//! 1. **The roots are LIVE.** The session moves (`/cd` re-points the cwd slot,
//!    `/add-dir` appends), and a snapshot taken at construction would keep
//!    judging against the boot directory forever. The caller hands over owned
//!    clones of the shared slots, so each evaluation reads the current value.
//! 2. **The predicate is the workspace lexical single source.** Ownership is
//!    [`shadow_protocol::pathing::path_within`] — component-based, no
//!    filesystem access, no symlink resolution. A `starts_with` on the raw
//!    string would call `/work/ab` inside `/work/a`; the single source does
//!    not.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use shadow_protocol::pathing::path_within;

/// The live set of directories one session works in.
///
/// Constructed from the session's shared slots ([`Self::new`] takes a closure
/// so the caller owns that decision); the cache consults it at every read
/// path rather than once per notification, because the answer legitimately
/// changes when the session moves.
#[derive(Clone)]
pub struct WorkspaceScope {
    roots: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
}

impl WorkspaceScope {
    /// Builds a scope over a LIVE root set.
    ///
    /// The closure is called on every ownership question; the caller is
    /// expected to read shared, currently-authoritative state from it (the
    /// session's `CwdSlot` and `AdditionalDirsSlot`), never to capture a
    /// one-time snapshot.
    pub fn new<F>(roots: F) -> Self
    where
        F: Fn() -> Vec<PathBuf> + Send + Sync + 'static,
    {
        Self {
            roots: Arc::new(roots),
        }
    }

    /// The roots as they stand right now.
    #[must_use]
    pub fn roots(&self) -> Vec<PathBuf> {
        (self.roots)()
    }

    /// True when `path` sits inside one of the roots (the root itself counts).
    ///
    /// The LEXICAL check comes first and is the whole answer in the ordinary
    /// case: it needs no filesystem access, so it works for a path that does
    /// not exist yet and cannot be defeated by a `..` spelling.
    ///
    /// A failure then falls back to a CANONICAL check. The spellings really do
    /// diverge: shadow's cwd comes from `getcwd()`, which is the physical path,
    /// while VSCode reports `uri.fsPath` as the window was opened — an
    /// operator whose project lives behind a symlink (`~/proj` → `/data/proj`)
    /// would otherwise have every selection silently judged foreign. The
    /// fallback only ever ADDS acceptance: both sides are resolved, so a
    /// genuinely foreign file stays foreign.
    ///
    /// An empty path — the "no editor is open" snapshot carries one — owns
    /// nothing and is refused; callers filter that state earlier, so this is
    /// only a guard against a forged or truncated payload.
    #[must_use]
    pub fn contains(&self, path: &Path) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        let roots = self.roots();
        if roots.iter().any(|root| path_within(path, root)) {
            return true;
        }
        // A failed lexical check is only conclusive when no spelling was
        // resolved on the way in: resolve both sides and ask again.
        let Ok(canonical_path) = path.canonicalize() else {
            return false;
        };
        roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .any(|root| path_within(&canonical_path, &root))
    }

    /// True when an editor window reporting `folders` should be CONNECTED.
    ///
    /// This is the connection-side pre-filter, not the ownership verdict: a
    /// window that has none of this session's directories open can only
    /// produce selections that would be refused anyway, so connecting it buys
    /// nothing but noise. The relation is either-direction containment — the
    /// session may sit inside the opened folder (`shadow` started in a
    /// subdirectory) or the folder may sit inside the session's directory.
    ///
    /// An empty folder list means the window has no workspace open at all
    /// (`code some/file.rs`). That is NOT evidence of a foreign project, so
    /// it passes: the read-time path check is what actually guarantees
    /// ownership, and refusing here would silently blind a single-file window.
    ///
    /// A failed check retries over canonicalized spellings, the same fallback
    /// [`Self::contains`] documents — a window opened through a symlink must
    /// still be connected.
    #[must_use]
    pub fn overlaps(&self, folders: &[String]) -> bool {
        if folders.is_empty() {
            return true;
        }
        let roots = self.roots();
        if roots.iter().any(|root| {
            folders.iter().any(|folder| {
                let folder = Path::new(folder);
                path_within(folder, root) || path_within(root, folder)
            })
        }) {
            return true;
        }
        let canonical_roots: Vec<PathBuf> = roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .collect();
        folders.iter().any(|folder| {
            let Ok(canonical_folder) = Path::new(folder).canonicalize() else {
                return false;
            };
            canonical_roots.iter().any(|root| {
                path_within(&canonical_folder, root) || path_within(root, &canonical_folder)
            })
        })
    }
}

impl std::fmt::Debug for WorkspaceScope {
    /// The closure is opaque; naming the CURRENT roots would both lie (they
    /// move) and put workspace paths in every diagnostic line that formats a
    /// cache. The shape is the honest description.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceScope").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;

    /// A scope over `roots`, plus the cell so a test can move the session.
    fn movable_scope(roots: Vec<PathBuf>) -> (WorkspaceScope, Arc<RwLock<Vec<PathBuf>>>) {
        let cell = Arc::new(RwLock::new(roots));
        let reader = Arc::clone(&cell);
        let scope = WorkspaceScope::new(move || shadow_protocol::lock::read(&reader).clone());
        (scope, cell)
    }

    fn one_root(path: &str) -> WorkspaceScope {
        WorkspaceScope::new({
            let path = PathBuf::from(path);
            move || vec![path.clone()]
        })
    }

    // REQ-SHADOW-049-SCOPE: a file in another project is not this session's.
    #[test]
    fn test_scope_rejects_file_outside_workspace() {
        let scope = one_root("/work/a");
        assert!(
            !scope.contains(Path::new("/work/b/src/lib.rs")),
            "another repository's file owns nothing here"
        );
        assert!(scope.contains(Path::new("/work/a/src/main.rs")));
    }

    // REQ-SHADOW-049-SCOPE: a shared text prefix is not containment — the
    // failure mode a raw `starts_with` would introduce.
    #[test]
    fn test_scope_rejects_sibling_prefix_collision() {
        let scope = one_root("/work/a");
        assert!(
            !scope.contains(Path::new("/work/ab/src/lib.rs")),
            "`/work/ab` merely shares a prefix with `/work/a`"
        );
        // A `..` escape that spells the path as if it were inside the root:
        // `Path::starts_with` compares raw components and would call this
        // contained, so this is the half the lexical single source earns.
        assert!(
            !scope.contains(Path::new("/work/a/../b/src/lib.rs")),
            "a `..` segment inside the root must not launder a foreign path"
        );
    }

    // REQ-SHADOW-049-SCOPE: the two spellings diverge in production —
    // shadow's cwd is `getcwd()` (physical) while VSCode reports
    // `uri.fsPath` as opened. A project living behind a symlink must not
    // have every selection judged foreign.
    #[cfg(unix)]
    #[test]
    fn test_scope_accepts_the_symlinked_spelling_of_a_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("src")).expect("tree creates");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink creates");
        std::fs::write(real.join("src/main.rs"), "").expect("file creates");

        // Session rooted at the REAL path, editor reporting through the LINK.
        let scope = WorkspaceScope::new({
            let real = real.clone();
            move || vec![real.clone()]
        });
        assert!(
            scope.contains(&link.join("src/main.rs")),
            "the symlinked spelling of an owned file must still be owned"
        );
        assert!(
            scope.overlaps(&[link.to_string_lossy().into_owned()]),
            "a window opened through the symlink must still be connected"
        );
        // The fallback only ADDS acceptance: a real foreign path stays out.
        assert!(!scope.contains(&dir.path().join("elsewhere/lib.rs")));
    }

    // REQ-SHADOW-049-SCOPE: the rule must not misfire on ordinary paths.
    #[test]
    fn test_scope_keeps_file_inside_workspace() {
        let scope = one_root("/work/a");
        assert!(scope.contains(Path::new("/work/a/src/main.rs")));
        assert!(scope.contains(Path::new("/work/a/src/deep/nested/mod.rs")));
        assert!(scope.contains(Path::new("/work/a/./src/../src/main.rs")));
    }

    // REQ-SHADOW-049-SCOPE: the root itself is inside itself, matching
    // `path_within`'s own boundary rule.
    #[test]
    fn test_scope_accepts_workspace_root_itself() {
        let scope = one_root("/work/a");
        assert!(scope.contains(Path::new("/work/a")));
        assert!(scope.contains(Path::new("/work/a/")));
    }

    // REQ-SHADOW-049-SCOPE: ownership is evaluated at READ time, so a `/cd`
    // revives a previously refused snapshot without a new notification.
    #[test]
    fn test_scope_reevaluates_after_workspace_change() {
        let (scope, cell) = movable_scope(vec![PathBuf::from("/work/a")]);
        let file = Path::new("/work/b/src/lib.rs");
        assert!(
            !scope.contains(file),
            "refused while the session is in /work/a"
        );
        *shadow_protocol::lock::write(&cell) = vec![PathBuf::from("/work/b")];
        assert!(
            scope.contains(file),
            "the same cached selection is owned again after /cd"
        );
    }

    // REQ-SHADOW-049-SCOPE: `/add-dir` is a second declared working root.
    #[test]
    fn test_scope_accepts_added_dir() {
        let (scope, cell) = movable_scope(vec![PathBuf::from("/work/a")]);
        let file = Path::new("/work/b/src/lib.rs");
        assert!(!scope.contains(file));
        shadow_protocol::lock::write(&cell).push(PathBuf::from("/work/b"));
        assert!(
            scope.contains(file),
            "an /add-dir root admits its own files"
        );
    }

    // REQ-SHADOW-049-SCOPE: the connection pre-filter keeps the session's own
    // window and drops the other project's.
    #[test]
    fn test_scope_prefilter_keeps_own_window_and_drops_foreign() {
        let scope = one_root("/work/a");
        assert!(scope.overlaps(&["/work/a".to_owned()]));
        assert!(!scope.overlaps(&["/work/b".to_owned()]));
        assert!(
            scope.overlaps(&[]),
            "a window with no folder open is not evidence of a foreign project"
        );
    }

    // REQ-SHADOW-049-SCOPE: either-direction containment, so a session
    // started in a subdirectory still connects to the window opened above it.
    #[test]
    fn test_scope_prefilter_covers_subdirectory_relations() {
        let scope = one_root("/work/a/sub");
        assert!(scope.overlaps(&["/work/a".to_owned()]));
        let scope = one_root("/work/a");
        assert!(scope.overlaps(&["/work/a/sub".to_owned()]));
    }
}
