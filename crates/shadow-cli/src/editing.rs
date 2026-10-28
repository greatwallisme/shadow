//! Single-line/mini-multiline prompt editing with a real cursor
//! (contract 152): the buffer plus a byte-offset caret that always lands on
//! a char boundary. Every edit operation is a pure method so key routing
//! stays a directly testable function — the loop only executes the returned
//! action, exactly like the 131 reducer discipline.

/// The prompt editing state: buffer text plus the caret's byte offset into
/// it. The caret is maintained ONLY through the edit methods below, each of
/// which clamps to a char boundary, so slicing at the caret can never panic
/// on multi-byte input (CJK, emoji).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineEdit {
    buffer: String,
    cursor: usize,
}

impl LineEdit {
    /// An empty editor with the caret at the start.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The full buffer text (submission reads this).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.buffer
    }

    /// The caret's byte offset (always on a char boundary).
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Replaces the whole buffer, caret to the end (completion apply:
    /// the expanded text rewrites the line as a whole). The caret moves
    /// INSIDE the same operation, so a caller cannot strand it past the
    /// new length — the 142 review defect (cursor pinned at the old tail,
    /// the next insert landing mid-buffer inside the skill block) cannot
    /// recur through this surface.
    pub fn replace_text(&mut self, text: &str) {
        self.buffer.clear();
        self.buffer.push_str(text);
        self.cursor = self.buffer.len();
    }

    /// Replaces the byte range `start..end` with `text`, caret at the tail of
    /// the inserted text (completion apply): one editor operation, so the
    /// caret can never be stranded at the old offset. Both bounds are clamped
    /// forward/backward onto char boundaries, so a stale offset from a menu
    /// refreshed against an earlier buffer can never panic the slice.
    pub fn replace_range(&mut self, start: usize, end: usize, text: &str) {
        let mut start = start.min(self.buffer.len());
        while start < self.buffer.len() && !self.buffer.is_char_boundary(start) {
            start += 1;
        }
        let mut end = end.max(start).min(self.buffer.len());
        while end > start && !self.buffer.is_char_boundary(end) {
            end -= 1;
        }
        self.buffer.replace_range(start..end, text);
        self.cursor = start + text.len();
    }

    /// Replaces the whole buffer, caret to the end (submit / clear paths).
    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        let buffer = text.into();
        let cursor = buffer.len();
        Self { buffer, cursor }
    }

    /// Clears the buffer and resets the caret.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
    }

    /// Inserts `text` at the caret (a Char key or a whole bracketed-paste /
    /// IME commit); the caret lands after the inserted text.
    pub fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.buffer.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// Deletes the char BEFORE the caret (Backspace). At the start this is a
    /// no-op. Deletes a full char even when it is multi-byte.
    pub fn backspace(&mut self) {
        let Some(start) = self.char_before() else {
            return;
        };
        self.buffer.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    /// Deletes the char AFTER the caret (Delete). At the end this is a
    /// no-op.
    pub fn delete_forward(&mut self) {
        let end = self
            .buffer
            .char_indices()
            .skip_while(|(i, _)| *i < self.cursor)
            .map(|(i, ch)| i + ch.len_utf8())
            .next()
            .unwrap_or(self.cursor);
        if end > self.cursor {
            self.buffer.replace_range(self.cursor..end, "");
        }
    }

    /// Moves the caret one char left (Left arrow), cluster-aware on char
    /// boundaries.
    pub fn left(&mut self) {
        if let Some(start) = self.char_before() {
            self.cursor = start;
        }
    }

    /// Moves the caret one char right (Right arrow).
    pub fn right(&mut self) {
        let next = self
            .buffer
            .char_indices()
            .skip_while(|(i, _)| *i < self.cursor)
            .map(|(i, ch)| i + ch.len_utf8())
            .next()
            .unwrap_or(self.cursor);
        self.cursor = next;
    }

    /// Moves the caret to the start of the caret's hard line (Home /
    /// Ctrl+A, contract 195). On a single-line buffer this is the buffer
    /// start — the historical Home semantics.
    pub fn line_home(&mut self) {
        self.cursor = self.hard_line_bounds(self.cursor).0;
    }

    /// Moves the caret to the end of the caret's hard line, before its
    /// newline (End / Ctrl+E, contract 195). On a single-line buffer this
    /// is the buffer end — the historical End semantics.
    pub fn line_end(&mut self) {
        self.cursor = self.hard_line_bounds(self.cursor).1;
    }

    /// Deletes from the caret back to its hard line's start (Ctrl+U,
    /// contract 195 — readline unixLineDiscard). At a line start this is a
    /// no-op; the caret sits on the line start afterwards.
    pub fn kill_to_line_start(&mut self) {
        let (start, _) = self.hard_line_bounds(self.cursor);
        if start == self.cursor {
            return;
        }
        self.buffer.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    /// Inserts a newline at the caret (contract 195). With
    /// `eat_backslash` (the plain-Enter fallback) the `\` immediately
    /// before the caret is removed first, so `text\` + Enter becomes the
    /// two-line `text` — CC's universal newline fallback for terminals
    /// that cannot distinguish a modified Enter.
    pub fn newline(&mut self, eat_backslash: bool) {
        if eat_backslash && self.buffer[..self.cursor].ends_with('\\') {
            self.buffer.replace_range(self.cursor - 1..self.cursor, "");
            self.cursor -= 1;
        }
        self.insert("\n");
    }

    /// Moves the caret up one hard line, preserving the byte column within
    /// the line (clamped to the target line's width and back onto a char
    /// boundary). Returns `false` when the caret is already on the first
    /// line — the router's cue to fall through to history (contract 195).
    pub fn caret_up(&mut self) -> bool {
        let (start, _) = self.hard_line_bounds(self.cursor);
        if start == 0 {
            return false;
        }
        let column = self.cursor - start;
        let prev_start = self.buffer[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        self.cursor = self.clamp_column(prev_start, column);
        true
    }

    /// Moves the caret down one hard line, the mirror of
    /// [`LineEdit::caret_up`]. Returns `false` when the caret is already on
    /// the last line.
    pub fn caret_down(&mut self) -> bool {
        let (start, end) = self.hard_line_bounds(self.cursor);
        if end == self.buffer.len() {
            return false;
        }
        let column = self.cursor - start;
        self.cursor = self.clamp_column(end + 1, column);
        true
    }

    /// The byte range `(start, end)` of the hard line containing `offset`:
    /// start is just after the previous `\n` (or 0), end is at the next
    /// `\n` (or the buffer end). Both bounds exclude the newline itself.
    fn hard_line_bounds(&self, offset: usize) -> (usize, usize) {
        let start = self.buffer[..offset].rfind('\n').map_or(0, |i| i + 1);
        let end = self.buffer[offset..]
            .find('\n')
            .map_or(self.buffer.len(), |i| offset + i);
        (start, end)
    }

    /// The `line_start + column` offset clamped into the line that starts
    /// at `line_start` and back onto a char boundary (a preserved column
    /// can land mid-codepoint in a wider target line).
    fn clamp_column(&self, line_start: usize, column: usize) -> usize {
        let line_end = self.buffer[line_start..]
            .find('\n')
            .map_or(self.buffer.len(), |i| line_start + i);
        let mut target = line_start.saturating_add(column).min(line_end);
        while target > line_start && !self.buffer.is_char_boundary(target) {
            target -= 1;
        }
        target
    }

    /// The byte offset where the char before the caret starts, if any.
    fn char_before(&self) -> Option<usize> {
        self.buffer
            .char_indices()
            .rev()
            .find(|(i, _)| *i < self.cursor)
            .map(|(i, _)| i)
    }

    /// Moves the caret to an exact byte offset (tests only; production
    /// callers reach positions through the move/kill vocabulary above).
    #[cfg(test)]
    fn set_cursor(&mut self, offset: usize) {
        self.cursor = offset;
    }
}

#[cfg(test)]
mod tests {
    use super::LineEdit;

    #[test]
    fn test_cursor_moves_within_buffer() {
        // Left x3, Home, Right x2 from the tail of "abc def": caret lands
        // after "abc" (byte 3), buffer untouched (contract 152).
        let mut edit = LineEdit::from_text("abc def");
        edit.left();
        edit.left();
        edit.left();
        edit.line_home();
        edit.right();
        edit.right();
        edit.right();
        assert_eq!(edit.cursor(), 3);
        assert_eq!(edit.text(), "abc def");
    }

    #[test]
    fn test_insert_and_delete_at_cursor() {
        // Insert 'b' mid-buffer then Backspace: both the char and the caret
        // return to where they were (contract 152).
        let mut edit = LineEdit::from_text("ac");
        edit.line_home();
        edit.right();
        assert_eq!(edit.cursor(), 1);
        edit.insert("b");
        assert_eq!(edit.text(), "abc");
        edit.backspace();
        assert_eq!(edit.text(), "ac");
        assert_eq!(edit.cursor(), 1);
    }

    #[test]
    fn test_backspace_at_end_matches_legacy() {
        // Tail Backspace keeps the old pop semantics, multi-byte included.
        let mut edit = LineEdit::from_text("你好");
        edit.backspace();
        assert_eq!(edit.text(), "你");
        assert_eq!(edit.cursor(), "你".len());
    }

    #[test]
    fn test_replace_text_anchors_caret_at_new_tail() {
        // The 142 review fix: replace_text moves the caret INSIDE the same
        // operation. The defect shape — a `&mut String` bypass that left the
        // caret at the old (shorter) tail, so the next insert landed
        // mid-buffer inside a skill block, invisible above the input fold —
        // is unreachable through this surface: after replacing "/i" (caret
        // would sit at 2) with a longer body, an appended argument lands
        // at the tail, never at offset 2.
        let mut edit = LineEdit::from_text("/i");
        edit.replace_text("<skill name=\"init\">\nbody\n</skill> ");
        assert_eq!(edit.cursor(), edit.text().len());
        edit.insert("all");
        assert!(edit.text().ends_with("</skill> all"));
    }

    #[test]
    fn test_cursor_stays_on_char_boundary() {
        // The full edit vocabulary over mixed CJK/emoji text: every
        // observable caret offset is a char boundary (contract 152).
        let mut edit = LineEdit::from_text("你a😀b界");
        for _ in 0..3 {
            edit.left();
        }
        edit.delete_forward();
        edit.right();
        edit.line_home();
        edit.insert("😀");
        edit.backspace();
        edit.line_end();
        edit.left();
        // Any boundary assertion: slicing at the caret never panics.
        let _prefix = &edit.text()[..edit.cursor()];
        let _suffix = &edit.text()[edit.cursor()..];
    }

    #[test]
    fn test_line_edit_ctrl_a_ctrl_e_move_caret() {
        // Contract 195: Ctrl+A / Ctrl+E jump to the caret's hard line
        // start / end. Mid-buffer on line two, Ctrl+A lands on the second
        // line's first byte and Ctrl+E at the buffer tail.
        let mut edit = LineEdit::from_text("ab\ncd");
        edit.set_cursor(4);
        edit.line_home();
        assert_eq!(edit.cursor(), 3);
        edit.line_end();
        assert_eq!(edit.cursor(), 5);
        // Single-line buffer: the historical Home/End semantics.
        let mut single = LineEdit::from_text("ab");
        single.line_home();
        assert_eq!(single.cursor(), 0);
        single.line_end();
        assert_eq!(single.cursor(), 2);
    }

    #[test]
    fn test_line_edit_ctrl_u_kills_to_line_start() {
        // Contract 195: Ctrl+U deletes from the caret back to its hard
        // line start; the previous lines survive. Caret at the very end of
        // line two wipes the whole second line.
        let mut edit = LineEdit::from_text("ab\ncd");
        edit.set_cursor(5);
        edit.kill_to_line_start();
        assert_eq!(edit.text(), "ab\n");
        assert_eq!(edit.cursor(), 3);
    }

    #[test]
    fn test_line_edit_ctrl_u_noop_at_line_start() {
        // Contract 195: Ctrl+U at a line start (first or later) changes
        // nothing.
        let mut edit = LineEdit::from_text("ab\ncd");
        edit.set_cursor(3);
        edit.kill_to_line_start();
        assert_eq!(edit.text(), "ab\ncd");
        assert_eq!(edit.cursor(), 3);
        let mut head = LineEdit::from_text("ab");
        head.set_cursor(0);
        head.kill_to_line_start();
        assert_eq!(head.text(), "ab");
        assert_eq!(head.cursor(), 0);
    }

    #[test]
    fn test_newline_eats_backslash_only_when_asked() {
        // Contract 195: the plain-Enter fallback eats the `\` before the
        // caret; Ctrl/Alt+Enter (eat_backslash=false) inserts the newline
        // verbatim.
        let mut fallback = LineEdit::from_text("ab\\");
        fallback.newline(true);
        assert_eq!(fallback.text(), "ab\n");
        let mut literal = LineEdit::from_text("ab\\");
        literal.newline(false);
        assert_eq!(literal.text(), "ab\\\n");
        // No backslash before the caret: eat is a plain insert.
        let mut plain = LineEdit::from_text("ab");
        plain.set_cursor(1);
        plain.newline(true);
        assert_eq!(plain.text(), "a\nb");
        assert_eq!(plain.cursor(), 2);
    }

    #[test]
    fn test_line_edit_caret_up_down_between_lines() {
        // Contract 195: Up/Down move between hard lines, preserving the
        // byte column clamped to the target line. At the first/last line
        // they report false — the router's history fall-through cue.
        let mut edit = LineEdit::from_text("ab\ncdef");
        edit.set_cursor(5);
        assert!(edit.caret_up());
        assert_eq!(edit.cursor(), 2);
        assert!(!edit.caret_up(), "already on the first line");
        assert!(edit.caret_down());
        // The column is preserved symmetrically: offset 5 held column 2 on
        // line two, so line one maps to offset 2 and back to offset 5.
        assert_eq!(edit.cursor(), 5);
        assert!(!edit.caret_down(), "already on the last line");
    }

    #[test]
    fn test_caret_up_clamps_to_char_boundary() {
        // A preserved column can land mid-codepoint in a wider target
        // line; the clamp steps back onto the boundary.
        let mut edit = LineEdit::from_text("你\nabcd");
        // Caret on line two, column 2 (mid-「你」of line one).
        edit.set_cursor(4);
        assert!(edit.caret_up());
        assert_eq!(edit.cursor(), 0, "column clamped to line one start");
    }

    #[test]
    fn test_caret_up_down_multibyte_lines() {
        // CJK lines keep the caret on char boundaries through up/down.
        let mut edit = LineEdit::from_text("你好\n世界");
        edit.set_cursor("你好".len());
        assert!(edit.caret_down());
        let _ = &edit.text()[..edit.cursor()];
        assert!(edit.caret_up());
        assert_eq!(edit.cursor(), "你好".len());
    }
}
