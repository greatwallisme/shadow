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

/// Quadratic-cell cap for the minimal-diff LCS table. Memory-bounded like
/// shadow-core's `line_diff_counts` (the model-facing `+N -M` count source
/// this block must agree with), tightened for a presentation face: the
/// table is a transient per-card allocation. Beyond the cap the block
/// degrades to the prefix/suffix trim, which may overstate a rotation but
/// never shows a line that did not change.
const MINIMAL_DIFF_LCS_CELL_CAP: usize = 4_194_304;

/// The minimal line diff between two blocks (the edit/write preview's
/// initializer): common prefix/suffix lines are context (dropped) and the
/// middle is an LCS script, emitted as remove-runs followed by add-runs
/// per hunk. LCS alignment keeps the block consistent with the LCS count
/// face (a whole-line rotation renders one removed + one added line, not a
/// four-line wall) and splits disjoint changes into separate hunks.
pub(crate) fn minimal_line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut start = 0;
    while start < old_lines.len() && start < new_lines.len() && old_lines[start] == new_lines[start]
    {
        start += 1;
    }
    let (mut end_old, mut end_new) = (old_lines.len(), new_lines.len());
    while end_old > start && end_new > start && old_lines[end_old - 1] == new_lines[end_new - 1] {
        end_old -= 1;
        end_new -= 1;
    }
    let mid_old = &old_lines[start..end_old];
    let mid_new = &new_lines[start..end_new];
    let width = mid_new.len() + 1;
    let cells = mid_old.len().saturating_add(1).saturating_mul(width);
    let mut events: Vec<(DiffLineKind, &str)> = Vec::new();
    if cells <= MINIMAL_DIFF_LCS_CELL_CAP {
        // Backward LCS walk: `table[(i, j)]` is the LCS length of the
        // first i old and j new middle lines (the count source's
        // recurrence); the walk emits inserts before deletes per run, so
        // the reverse holds the forward script order.
        let mut table = vec![0u32; cells];
        for (row, old_line) in mid_old.iter().enumerate() {
            for (col, new_line) in mid_new.iter().enumerate() {
                table[(row + 1) * width + col + 1] = if old_line == new_line {
                    table[row * width + col] + 1
                } else {
                    table[row * width + col + 1].max(table[(row + 1) * width + col])
                };
            }
        }
        let (mut i, mut j) = (mid_old.len(), mid_new.len());
        while i > 0 || j > 0 {
            if i > 0 && j > 0 && mid_old[i - 1] == mid_new[j - 1] {
                i -= 1;
                j -= 1;
            } else if j > 0 && (i == 0 || table[i * width + j] == table[i * width + j - 1]) {
                events.push((DiffLineKind::Add, mid_new[j - 1]));
                j -= 1;
            } else {
                events.push((DiffLineKind::Remove, mid_old[i - 1]));
                i -= 1;
            }
        }
        events.reverse();
    } else {
        events.extend(
            mid_old
                .iter()
                .rev()
                .map(|line| (DiffLineKind::Remove, *line)),
        );
        events.extend(mid_new.iter().rev().map(|line| (DiffLineKind::Add, *line)));
        events.reverse();
    }
    // Each contiguous run renders its removes before its adds (the
    // unified-diff hunk convention the trim block already followed).
    let mut diff: Vec<DiffLine> = Vec::new();
    let mut removes: Vec<&str> = Vec::new();
    for (kind, text) in events {
        match kind {
            DiffLineKind::Remove => removes.push(text),
            DiffLineKind::Add => {
                diff.extend(removes.drain(..).map(|text| DiffLine {
                    kind: DiffLineKind::Remove,
                    text: text.to_owned(),
                }));
                diff.push(DiffLine {
                    kind: DiffLineKind::Add,
                    text: text.to_owned(),
                });
            }
            _ => {}
        }
    }
    diff.extend(removes.drain(..).map(|text| DiffLine {
        kind: DiffLineKind::Remove,
        text: text.to_owned(),
    }));
    diff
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

    #[test]
    fn minimal_diff_rotation_agrees_with_lcs_count() {
        // A whole-line rotation is ONE removed + ONE added line under the
        // LCS arithmetic the `+N -M` count face uses — the preview block
        // must agree with the count row directly above it, not render the
        // rotation as a four-line wall.
        let diff = super::minimal_line_diff("A\nB", "B\nA");
        let faces: Vec<(super::DiffLineKind, &str)> = diff
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            faces,
            vec![
                (super::DiffLineKind::Remove, "A"),
                (super::DiffLineKind::Add, "A")
            ]
        );
    }

    #[test]
    fn minimal_diff_splits_disjoint_hunks() {
        // Disjoint changes around a shared middle line render as two hunks —
        // the shared line never appears as a -/+ pair (the greedy trim block
        // rewrote it as deleted and re-created).
        let diff = super::minimal_line_diff("int x;\ncommon;\nint y;", "int x2;\ncommon;\nint y2;");
        let faces: Vec<(super::DiffLineKind, &str)> = diff
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            faces,
            vec![
                (super::DiffLineKind::Remove, "int x;"),
                (super::DiffLineKind::Add, "int x2;"),
                (super::DiffLineKind::Remove, "int y;"),
                (super::DiffLineKind::Add, "int y2;"),
            ]
        );
    }
}
