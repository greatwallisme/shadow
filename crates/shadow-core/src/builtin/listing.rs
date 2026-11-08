//! One directory level, listed the same way everywhere.
//!
//! Two faces list directory entries:
//!
//! * the interactive completion menu, bounded so a per-keystroke refresh stays
//!   cheap without a debounce;
//! * the `@` mention fold, bounded so what enters the model context stays
//!   small.
//!
//! They must agree. A menu that offers an entry the folded listing omits makes
//! the drill-down lie, and two independent implementations drift the first time
//! either one changes — so this module is the one implementation, and each face
//! supplies only its own limits.
//!
//! Two properties are load-bearing for both faces:
//!
//! * **Sorted before the cap.** `read_dir` order drifts with the filesystem, so
//!   "the first N entries" would be a different set on a different machine. The
//!   menu would flicker between sessions and the folded listing would change
//!   bytes between a live turn and its replay (the cache-prefix discipline).
//! * **Noise dropped before the cap.** Hidden entries and the build/dependency
//!   directories would otherwise eat the whole budget and leave the interesting
//!   names unreachable.

use std::path::Path;

/// How many entries one listing returns, and how many raw entries are examined
/// looking for them.
///
/// The two numbers are separate on purpose: the visible cap is applied AFTER the
/// noise filter, so dotfiles and `target/` must not be able to starve the
/// listing, and the raw bound is what keeps a directory holding a hundred
/// thousand entries from being materialized on every keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingLimits {
    /// Visible entries returned at most.
    pub entries: usize,
    /// Raw entries examined at most.
    pub raw: usize,
}

/// One level of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Visible names, sorted, directories carrying a trailing slash.
    pub names: Vec<String>,
    /// Visible entries that did not fit in the visible cap.
    ///
    /// Entries beyond [`ListingLimits::raw`] were never examined, so they are
    /// not counted here — the number answers "how many do I know I left out",
    /// which is what a truncation notice can honestly claim.
    pub omitted: usize,
}

/// Entries no listing shows: hidden entries plus the common build and
/// dependency directories.
///
/// One predicate for the menu and the mention fold, so "the menu showed me this
/// name" and "this name is in the message" are the same fact.
#[must_use]
pub fn is_noise(name: &str) -> bool {
    name.starts_with('.') || name == "target" || name == "node_modules"
}

/// Lists one level of `root`: sorted names, directories with a trailing slash,
/// noise skipped, capped.
///
/// # Errors
///
/// Returns the I/O failure from opening `root`, so a caller can REPORT an
/// unreadable directory instead of rendering it as an empty one. A single
/// unreadable ENTRY is skipped rather than failing the whole listing: a racing
/// removal is not a reason to withhold the twelve entries that are still there.
pub fn list_entries(root: &Path, limits: ListingLimits) -> std::io::Result<Listing> {
    let dir_entries = std::fs::read_dir(root)?;
    let mut names: Vec<(std::ffi::OsString, bool)> = Vec::new();
    for entry in dir_entries {
        if names.len() >= limits.raw {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        if is_noise(&name.to_string_lossy()) {
            continue;
        }
        names.push((name, entry.file_type().is_ok_and(|kind| kind.is_dir())));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let omitted = names.len().saturating_sub(limits.entries);
    names.truncate(limits.entries);
    let names = names
        .into_iter()
        .map(|(name, is_dir)| {
            let rel = name.to_string_lossy().into_owned();
            if is_dir { format!("{rel}/") } else { rel }
        })
        .collect();
    Ok(Listing { names, omitted })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> (std::path::PathBuf, tempfile::TempDir) {
        let guard = tempfile::tempdir().expect("tempdir");
        let path = guard.path().to_path_buf();
        (path, guard)
    }

    fn write(dir: &Path, rel: &str) {
        let full = dir.join(rel);
        std::fs::create_dir_all(full.parent().expect("parent")).expect("creates dirs");
        std::fs::write(full, b"x").expect("writes file");
    }

    const LIMITS: ListingLimits = ListingLimits {
        entries: 100,
        raw: 10_000,
    };

    #[test]
    fn test_listing_is_one_level_sorted_and_marks_directories() {
        // A directory inside a directory is listed as a NAME, never descended
        // into: depth is the drill-down's job, and a recursive listing would
        // let one subtree eat the whole budget.
        let (dir, _guard) = temp_dir();
        write(&dir, "b/x.txt");
        write(&dir, "a.txt");
        let listing = list_entries(&dir, LIMITS).expect("lists");
        assert_eq!(
            listing,
            Listing {
                names: vec!["a.txt".to_owned(), "b/".to_owned()],
                omitted: 0,
            }
        );
    }

    #[test]
    fn test_listing_drops_noise_and_keeps_its_budget() {
        // Noise is dropped BEFORE the cap: a directory full of hidden entries
        // must not push the visible ones out.
        let (dir, _guard) = temp_dir();
        for index in 0..50 {
            write(&dir, &format!(".hidden{index:03}"));
        }
        write(&dir, "target/debug/x");
        write(&dir, "node_modules/pkg/i.js");
        write(&dir, "visible.txt");
        let listing = list_entries(&dir, LIMITS).expect("lists");
        assert_eq!(listing.names, vec!["visible.txt".to_owned()]);
    }

    #[test]
    fn test_listing_caps_after_sorting_and_reports_omitted() {
        // The survivor set must not depend on readdir order, and the caller has
        // to learn that something was left out.
        let (dir, _guard) = temp_dir();
        for index in 0..(LIMITS.entries + 7) {
            write(&dir, &format!("f{index:04}.txt"));
        }
        let listing = list_entries(&dir, LIMITS).expect("lists");
        assert_eq!(listing.names.len(), LIMITS.entries);
        assert_eq!(
            listing.names.first().map(String::as_str),
            Some("f0000.txt"),
            "the alphabetically first entries survive"
        );
        assert_eq!(listing.omitted, 7);
    }

    #[test]
    fn test_listing_of_a_missing_root_is_an_error() {
        // An unreadable root must be distinguishable from an empty one,
        // otherwise a typo renders as "this directory is empty".
        let (dir, _guard) = temp_dir();
        list_entries(&dir.join("nope"), LIMITS).expect_err("a missing root errors");
    }

    #[test]
    fn test_noise_predicate_covers_hidden_and_build_dirs() {
        assert!(is_noise(".git"));
        assert!(is_noise(".shadow"));
        assert!(is_noise("target"));
        assert!(is_noise("node_modules"));
        assert!(!is_noise("src"));
        assert!(!is_noise("target2"));
    }
}
