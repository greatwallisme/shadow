//! Path-scope matching: the ONE answer to "is this path inside that declared
//! scope?".
//!
//! Two declarative surfaces take a list of path patterns from a markdown file
//! — a SKILL.md's `paths` and an instruction document's `paths` — and both must
//! mean the same thing by them. They did not: `shadow-skills` matched with
//! `require_literal_separator: true` over a `/`-normalized candidate, while
//! `shadow-instructions` called `Pattern::matches_path` (whose separator
//! requirement defaults to FALSE) on the raw path. The instruction loader's own
//! doc said "Scope semantics match `shadow-skills`", so the comment asserted an
//! equivalence the code did not have.
//!
//! The drift is silent in the worst way: `src/*.rs` matches `src/deep/x.rs`
//! with a non-literal separator, so an instruction file scoped to one directory
//! applied to the whole subtree, and neither surface reports anything.
//!
//! Semantics (the `shadow-skills` reading, which the instruction doc had
//! already promised):
//!
//! - A bare prefix (no glob metacharacters) matches the entry, its subtree, and
//!   a component of the same name at any depth.
//! - Glob patterns are matched inside a `/`-separated candidate space, with
//!   literal separators required — `*` never crosses `/`.
//! - A leading `/` is normalized away (`/docs` and `docs` are the same).
//! - Matching is byte-sensitive on every platform.
//! - `{a,b}` braces are NOT alternation: the `glob` crate treats `{` as a
//!   literal, and so does this function. Refusing them at parse time is a
//!   caller concern.

use std::path::Path;

/// True when `candidate` falls inside the declared `pattern` scope.
///
/// `candidate` is evaluated relative to the scan root the pattern was declared
/// against, so `/docs` and `docs` are the same root-relative scope.
#[must_use]
pub fn path_in_scope(pattern: &str, candidate: &Path) -> bool {
    let pattern = pattern.trim_end_matches('/');
    let pattern = pattern.strip_prefix('/').unwrap_or(pattern);
    if pattern.is_empty() {
        return false;
    }
    // A bare prefix has no glob metacharacters: match the entry, its subtree,
    // and a same-named component at any depth (native Path comparison —
    // separator-agnostic by construction).
    if !pattern.contains(['*', '?', '[', ']']) {
        let scope = Path::new(pattern);
        if candidate == scope || candidate.starts_with(scope) {
            return true;
        }
        return candidate
            .components()
            .any(|component| component.as_os_str() == scope.as_os_str());
    }
    // Glob branch: compare inside a `/`-separated candidate space so the
    // `/`-written pattern meets the same separators on every platform.
    let normalized = candidate
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    // `require_literal_separator: true` is the property that separates this
    // from a bare `matches_path`: without it `src/*.rs` also matches
    // `src/deep/x.rs`, and a one-directory scope silently covers a subtree.
    glob::Pattern::new(pattern).is_ok_and(|compiled| {
        compiled.matches_with(
            &normalized,
            glob::MatchOptions {
                case_sensitive: true,
                require_literal_separator: true,
                require_literal_leading_dot: false,
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::path_in_scope;
    use std::path::Path;

    #[test]
    fn test_bare_prefix_matches_entry_subtree_and_same_named_component() {
        assert!(path_in_scope("docs", Path::new("docs")));
        assert!(path_in_scope("docs", Path::new("docs/deep/x.md")));
        assert!(path_in_scope("docs/", Path::new("docs/x.md")));
        // A same-named component at any depth.
        assert!(path_in_scope("docs", Path::new("a/b/docs/x.md")));
        assert!(!path_in_scope("docs", Path::new("docsx/x.md")));
        assert!(!path_in_scope("", Path::new("anything")));
    }

    #[test]
    fn test_leading_slash_is_normalized_away() {
        assert_eq!(
            path_in_scope("/docs", Path::new("docs/x.md")),
            path_in_scope("docs", Path::new("docs/x.md"))
        );
    }

    #[test]
    fn test_glob_requires_literal_separators() {
        // The drift this module exists to remove: with a non-literal
        // separator `src/*.rs` also matches `src/deep/x.rs`, so a scope that
        // named one directory quietly covered its whole subtree.
        assert!(path_in_scope("src/*.rs", Path::new("src/a.rs")));
        assert!(
            !path_in_scope("src/*.rs", Path::new("src/deep/a.rs")),
            "`*` must not cross `/`"
        );
        assert!(path_in_scope("src/**", Path::new("src/deep/a.rs")));
    }

    #[test]
    fn test_matching_is_case_sensitive() {
        assert!(path_in_scope("Docs", Path::new("Docs/x.md")));
        assert!(!path_in_scope("Docs", Path::new("docs/x.md")));
    }
}
