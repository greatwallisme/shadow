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

    /// Moves the caret to the buffer start (Home).
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Moves the caret to the buffer end (End).
    pub fn end(&mut self) {
        self.cursor = self.buffer.len();
    }

    /// The byte offset where the char before the caret starts, if any.
    fn char_before(&self) -> Option<usize> {
        self.buffer
            .char_indices()
            .rev()
            .find(|(i, _)| *i < self.cursor)
            .map(|(i, _)| i)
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
        edit.home();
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
        edit.home();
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
        edit.home();
        edit.insert("😀");
        edit.backspace();
        edit.end();
        edit.left();
        // Any boundary assertion: slicing at the caret never panics.
        let _prefix = &edit.text()[..edit.cursor()];
        let _suffix = &edit.text()[edit.cursor()..];
    }
}
