//! User-facing count-phrase formatting (single source): the `1 error` /
//! `N errors` convention shared by every notice/tool surface (the LSP
//! diagnostics headline, the `lsp` tool result summary, the TUI diff
//! digest). Hand-rolled per-surface copies drift into divergent plural
//! conventions — this is the one place the wording is decided.

/// Formats a count with its noun: singular for exactly one
/// (`1 error`), plural otherwise (`0 errors`, `2 errors`).
#[must_use]
pub fn count_phrase(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

#[cfg(test)]
mod tests {
    use super::count_phrase;

    #[test]
    fn test_count_phrase_singular_plural_forms() {
        assert_eq!(count_phrase(0, "error", "errors"), "0 errors");
        assert_eq!(count_phrase(1, "error", "errors"), "1 error");
        assert_eq!(count_phrase(2, "error", "errors"), "2 errors");
        // The generic-noun plural form (a different word, not a suffix).
        assert_eq!(count_phrase(1, "definition", "results"), "1 definition");
        assert_eq!(count_phrase(5, "definition", "results"), "5 results");
    }
}
