//! Unified diff parsing for the diff-preview block (contract 010).
//!
//! Parsing is a presentation concern of the render layer: tool results that
//! carry unified-diff text are classified so the TUI can color added, removed
//! and hunk-header lines without interpreting what the edit means.

/// Classification of a single line inside a unified diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    /// A hunk header (`@@ -a,b +c,d @@`).
    HunkHeader,
    /// A removed line (`-`).
    Remove,
    /// An added line (`+`).
    Add,
    /// A context line (leading space).
    Context,
    /// Anything else, such as `---` / `+++` file headers.
    Other,
}

/// One classified line of a unified diff, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Line classification.
    pub kind: DiffLineKind,
    /// Line content without the leading marker (markers become render hints).
    pub text: String,
}

/// Parses `content` as a unified diff.
///
/// Returns `None` when the text does not look like a diff: a diff must contain
/// at least one hunk header and at least one changed line. Plain prose therefore
/// never misparses as a preview.
#[must_use]
pub fn parse_unified_diff(content: &str) -> Option<Vec<DiffLine>> {
    let lines: Vec<DiffLine> = content.lines().map(classify).collect();
    let has_hunk = lines
        .iter()
        .any(|line| line.kind == DiffLineKind::HunkHeader);
    let has_change = lines
        .iter()
        .any(|line| matches!(line.kind, DiffLineKind::Add | DiffLineKind::Remove));
    (has_hunk && has_change).then_some(lines)
}

fn classify(line: &str) -> DiffLine {
    if let Some(rest) = line.strip_prefix("@@") {
        return DiffLine {
            kind: DiffLineKind::HunkHeader,
            text: rest.to_owned(),
        };
    }
    // A file header is the three-marker form followed by a space (`+++ b/file`,
    // `--- a/file`); anything else starting with a single `+` / `-` is an
    // added/removed line whose content may itself begin with `++` / `--`
    // (contract 052) — checked BEFORE the file-header form.
    if line.starts_with("+++ ") || line.starts_with("--- ") {
        return DiffLine {
            kind: DiffLineKind::Other,
            text: line.to_owned(),
        };
    }
    if let Some(rest) = line.strip_prefix('+') {
        return DiffLine {
            kind: DiffLineKind::Add,
            text: rest.to_owned(),
        };
    }
    if let Some(rest) = line.strip_prefix('-') {
        return DiffLine {
            kind: DiffLineKind::Remove,
            text: rest.to_owned(),
        };
    }
    if let Some(rest) = line.strip_prefix(' ') {
        return DiffLine {
            kind: DiffLineKind::Context,
            text: rest.to_owned(),
        };
    }
    DiffLine {
        kind: DiffLineKind::Other,
        text: line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{DiffLineKind, parse_unified_diff};

    #[test]
    fn parses_typical_unified_diff() {
        let diff = "\
--- a/hello.txt
+++ b/hello.txt
@@ -1 +1 @@
-old line
+new line
 same context";
        let lines = parse_unified_diff(diff).expect("recognized as a diff");
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0].kind, DiffLineKind::Other);
        assert_eq!(lines[1].kind, DiffLineKind::Other);
        assert_eq!(lines[2].kind, DiffLineKind::HunkHeader);
        assert_eq!(lines[3].kind, DiffLineKind::Remove);
        assert_eq!(lines[3].text, "old line");
        assert_eq!(lines[4].kind, DiffLineKind::Add);
        assert_eq!(lines[4].text, "new line");
        assert_eq!(lines[5].kind, DiffLineKind::Context);
    }

    #[test]
    fn rejects_plain_prose() {
        assert!(parse_unified_diff("just some text\nwithout markers").is_none());
    }

    #[test]
    fn rejects_change_without_hunk_header() {
        assert!(parse_unified_diff("+a\n-b").is_none());
    }

    #[test]
    fn test_diff_add_line_starting_plusplus_classified_add() {
        // A changed line whose content starts with `++` is an Add — the single
        // `+` marker is checked before the `+++` file-header form (contract
        // 052).
        let lines =
            super::parse_unified_diff("@@ -1 +1 @@\n+++important\n").expect("recognized as a diff");
        let add = lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Add)
            .expect("an add line");
        assert_eq!(add.text, "++important");
    }

    #[test]
    fn test_diff_file_header_still_other() {
        // A real `+++ b/file` header (marker + space) stays Other (contract
        // 052).
        let lines = super::parse_unified_diff("@@ -1 +1 @@\n+++ b/notes.txt\n+new\n")
            .expect("recognized as a diff");
        let header = lines
            .iter()
            .find(|line| line.text.contains("b/notes.txt"))
            .expect("the file header");
        assert_eq!(header.kind, DiffLineKind::Other);
    }
}
