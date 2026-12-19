//! The AskUserQuestion dialog view state (contract 189).
//!
//! Pure view state + navigation — NO business decisions: the view never
//! talks to a gate or the agent, and the CC `submitAnswers` assembly lives in
//! `shadow-core` (2026-09-11 review fix: this view only projects its state
//! into [`RawQuestionAnswer`] entries; the interactive loop feeds it key
//! events and reads back a [`QuestionAction`]). The CC QuestionView /
//! PreviewQuestionView / SubmitQuestionsView key semantics are reproduced
//! (up/down across options + Other + footer, Enter select, Space multi
//! toggle, Tab/Shift+Tab + arrows across question pages, Esc declines,
//! single-question single-select submits on selection, multi-question runs
//! end in a review screen) plus shadow's additive digit-key direct select.

use shadow_protocol::{QuestionAnswer, QuestionPayload, QuestionSpec, RawQuestionAnswer};

/// The number-key base: rows display 1-based numbers (options first, then
/// Other, then the footer clarify item).
const NUMBER_BASE: usize = 1;

/// The typed character for a digit key landing in the Other input.
fn digit_char(digit: usize) -> char {
    char::from_u32(u32::try_from(digit).unwrap_or(0) + u32::from(b'0')).unwrap_or('0')
}

/// One classified key for the open question dialog (contract 189): the
/// interactive loop maps terminal events to these; the VIEW applies them
/// (the single-source key handler, 2026-09-11 review fix — the idle and
/// mid-turn routing sites share it, so dialog behavior is identical in
/// both).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionKey {
    /// Up / Down — cursor navigation.
    Navigate(bool),
    /// Enter — activate the row at the cursor.
    Enter,
    /// Space — multi-select toggle (on the Other row: a typed space).
    Space,
    /// Esc — decline the whole dialog.
    Escape,
    /// Tab / Right — next question page (review past the last).
    NextPage,
    /// Shift+Tab / Left — previous question page.
    PrevPage,
    /// Left on the Other row — the text caret one char left (community
    /// bug #3: the Other input used to be append-only, so a mid-string
    /// typo meant retyping the whole answer). Off the Other row, Left
    /// stays PrevPage.
    CaretLeft,
    /// Right on the Other row — the text caret one char right. Off the
    /// Other row, Right stays NextPage.
    CaretRight,
    /// A character for the Other input.
    Char(char),
    /// Backspace in the Other input.
    Backspace,
    /// A digit key 1-9 (direct select / footer activation; on the Other
    /// row: a typed digit).
    Digit(usize),
    /// Ctrl-C — retire only the dialog (decline); the turn keeps running.
    CancelRequest,
}

/// What a key press concluded, if anything: the loop resolves the parked
/// question accordingly. `Clarify` carries no text on purpose — the CC
/// feedback template is business text owned by shadow-core, assembled by the
/// loop from [`QuestionView::answered_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionAction {
    /// Nothing concluded; the view state moved.
    None,
    /// The user finished answering — resolve with the built outcome.
    Submit,
    /// The user declined (Esc / review cancel).
    Decline,
    /// The user picked the footer "Chat about this" item.
    Clarify,
}

/// One navigable row of a question page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionRow {
    /// The option at this index.
    Option(usize),
    /// The always-appended free-text "Other" row.
    Other,
    /// The multiSelect advance button (Next / Submit — single-select pages
    /// advance on selection instead, CC shape).
    Advance,
    /// The footer "Chat about this" item.
    Chat,
}

/// One question's answer-in-progress.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuestionPageState {
    /// Cursor over the page's flattened rows.
    pub cursor: usize,
    /// Single-select committed answer (a label or the Other text); `None`
    /// until Enter/digit commits one.
    pub committed: Option<String>,
    /// Whether `committed` came from the Other input (the residual-text
    /// notes rule keys off this).
    pub used_other: bool,
    /// Multi-select live toggles, one per option.
    pub selected: Vec<bool>,
    /// Whether the multi-select Other row is toggled on.
    pub other_selected: bool,
    /// The Other free-text input content.
    pub other_text: String,
    /// The Other input's text caret (byte offset onto a char boundary,
    /// community bug #3): the edit verbs maintain the boundary invariant,
    /// so insertions land AT the caret instead of always at the tail.
    pub other_caret: usize,
}

/// The full-screen question dialog state (contract 189): pages per question
/// plus a terminal review page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionView {
    /// The validated payload (the parked ask's questions).
    pub payload: QuestionPayload,
    /// 0..n-1 = question pages; n = the review screen.
    pub page: usize,
    /// Per-question state, payload order.
    pub pages: Vec<QuestionPageState>,
    /// Review-screen cursor: 0 = Submit, 1 = Cancel.
    pub review_selected: usize,
}

impl QuestionView {
    /// Builds the view over a validated payload, cursors at the first page.
    #[must_use]
    pub fn new(payload: QuestionPayload) -> Self {
        let pages = payload
            .questions
            .iter()
            .map(|spec| QuestionPageState {
                selected: vec![false; spec.options.len()],
                ..QuestionPageState::default()
            })
            .collect();
        Self {
            payload,
            page: 0,
            pages,
            review_selected: 0,
        }
    }

    /// The current question spec; `None` on the review page.
    #[must_use]
    pub fn current_spec(&self) -> Option<&QuestionSpec> {
        self.payload.questions.get(self.page)
    }

    /// Whether the review screen is showing.
    #[must_use]
    pub fn on_review(&self) -> bool {
        self.page >= self.payload.questions.len()
    }

    /// The flattened navigable rows of a question page.
    #[must_use]
    pub fn rows(spec: &QuestionSpec) -> Vec<QuestionRow> {
        let mut rows: Vec<QuestionRow> = (0..spec.options.len()).map(QuestionRow::Option).collect();
        rows.push(QuestionRow::Other);
        if spec.multi_select {
            rows.push(QuestionRow::Advance);
        }
        rows.push(QuestionRow::Chat);
        rows
    }

    fn rows_current(&self) -> Vec<QuestionRow> {
        self.current_spec().map_or_else(Vec::new, Self::rows)
    }

    /// The displayed 1-based number of a row (options, then Other, then the
    /// footer item; the advance button carries none).
    #[must_use]
    pub fn row_number(row_index: usize, spec: &QuestionSpec) -> Option<usize> {
        let options = spec.options.len();
        if row_index < options {
            Some(NUMBER_BASE + row_index)
        } else if row_index == options {
            Some(NUMBER_BASE + options)
        } else if row_index == Self::rows(spec).len() - 1 {
            Some(NUMBER_BASE + options + 1)
        } else {
            None
        }
    }

    /// Moves the cursor up one row, wrapping to the end. On the review page
    /// this walks the two buttons instead.
    pub fn cursor_up(&mut self) {
        if self.on_review() {
            self.review_selected = 1 - self.review_selected.min(1);
            return;
        }
        let len = self.rows_current().len();
        if len > 0 {
            let state = &mut self.pages[self.page];
            state.cursor = (state.cursor + len - 1) % len;
        }
    }

    /// Moves the cursor down one row, wrapping to the start. On the review
    /// page this walks the two buttons instead.
    pub fn cursor_down(&mut self) {
        if self.on_review() {
            self.review_selected = (self.review_selected + 1).min(1);
            return;
        }
        let len = self.rows_current().len();
        if len > 0 {
            let state = &mut self.pages[self.page];
            state.cursor = (state.cursor + 1) % len;
        }
    }

    /// Moves to the previous question page (clamped at the first page).
    pub fn prev_page(&mut self) {
        self.page = self.page.saturating_sub(1);
    }

    /// Moves to the next page: the next question, or the review screen past
    /// the last one (clamped there).
    pub fn next_page(&mut self) {
        if self.page < self.payload.questions.len() {
            self.page += 1;
        }
    }

    /// The multiSelect advance button label: Submit on the last question,
    /// Next otherwise (CC wording).
    #[must_use]
    pub fn advance_label(&self) -> &'static str {
        if self.page + 1 == self.payload.questions.len() {
            "Submit"
        } else {
            "Next"
        }
    }

    /// The help line, switching on question count (CC wording): single
    /// question = up/down hint, multiple = Tab/Arrow hint.
    #[must_use]
    pub fn help_line(&self) -> &'static str {
        if self.payload.questions.len() == 1 {
            "Enter to select · ↑/↓ to navigate · Esc to cancel"
        } else {
            "Enter to select · Tab/Arrow keys to navigate · Esc to cancel"
        }
    }

    /// Whether the preview side-by-side layout applies to a spec: any option
    /// carries a preview AND the question is single-select (CC gates
    /// previews to single-select; a multiSelect question's previews are
    /// ignored).
    #[must_use]
    pub fn preview_enabled(spec: &QuestionSpec) -> bool {
        !spec.multi_select && spec.options.iter().any(|option| option.preview.is_some())
    }

    /// Toggles the row at the cursor (Space, multiSelect pages): an option
    /// toggles its selection, Other toggles its flag. Zero-clone (2026-09-11
    /// review fix): the row shape comes from the owned `rows_current`
    /// projection and direct field paths — never a full `QuestionSpec` clone
    /// per keystroke.
    pub fn toggle_at_cursor(&mut self) {
        if !self.multi_select_current() {
            return;
        }
        let rows = self.rows_current();
        let state = &mut self.pages[self.page];
        match rows.get(state.cursor) {
            Some(QuestionRow::Option(index)) => {
                if let Some(flag) = state.selected.get_mut(*index) {
                    *flag = !*flag;
                }
            }
            Some(QuestionRow::Other) => state.other_selected = !state.other_selected,
            _ => {}
        }
    }

    fn multi_select_current(&self) -> bool {
        self.payload
            .questions
            .get(self.page)
            .is_some_and(|spec| spec.multi_select)
    }

    fn cursor_on_other(&self) -> bool {
        !self.on_review()
            && matches!(
                self.rows_current().get(self.pages[self.page].cursor),
                Some(QuestionRow::Other)
            )
    }

    /// Whether the dialog's keyboard cursor sits on the Other row — the
    /// gates' ←/→ split reads this (community bug #3): on the row the
    /// arrows move the TEXT caret, off it they flip question pages.
    #[must_use]
    pub fn other_row_focused(&self) -> bool {
        self.cursor_on_other()
    }

    /// The Other input's caret, clamped onto the current text (a stale
    /// offset after any external mutation degrades to the tail instead of
    /// a mid-codepoint panic).
    fn clamped_other_caret(page: &QuestionPageState) -> usize {
        let mut caret = page.other_caret.min(page.other_text.len());
        while caret > 0 && !page.other_text.is_char_boundary(caret) {
            caret -= 1;
        }
        caret
    }

    /// Inserts a typed character AT the Other caret when the cursor sits
    /// on the Other row (any select mode — single-select typing implicitly
    /// targets the Other box too, CC's inline input).
    pub fn type_char(&mut self, ch: char) {
        if !self.cursor_on_other() {
            return;
        }
        let page = &mut self.pages[self.page];
        let caret = Self::clamped_other_caret(page);
        page.other_text
            .insert_str(caret, ch.encode_utf8(&mut [0; 4]));
        page.other_caret = caret + ch.len_utf8();
    }

    /// Backspaces the character BEFORE the Other caret under the same
    /// targeting rule (a no-op at the text start).
    pub fn backspace(&mut self) {
        if !self.cursor_on_other() {
            return;
        }
        let page = &mut self.pages[self.page];
        let caret = Self::clamped_other_caret(page);
        let Some(prev) = page.other_text[..caret]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
        else {
            return;
        };
        page.other_text.replace_range(prev..caret, "");
        page.other_caret = prev;
    }

    /// Moves the Other text caret one char left (community bug #3); a
    /// no-op at the text start or off the Other row.
    pub fn caret_left(&mut self) {
        if !self.cursor_on_other() {
            return;
        }
        let page = &mut self.pages[self.page];
        let caret = Self::clamped_other_caret(page);
        if let Some(prev) = page.other_text[..caret]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
        {
            page.other_caret = prev;
        }
    }

    /// Moves the Other text caret one char right (community bug #3); a
    /// no-op at the text end or off the Other row.
    pub fn caret_right(&mut self) {
        if !self.cursor_on_other() {
            return;
        }
        let page = &mut self.pages[self.page];
        let caret = Self::clamped_other_caret(page);
        let after = &page.other_text[caret..];
        if let Some(ch) = after.chars().next() {
            page.other_caret = caret + ch.len_utf8();
        }
    }

    /// Appends a pasted / IME-committed text chunk to the Other input under
    /// the same targeting rule as typed characters. With bracketed paste on,
    /// a clipboard paste and a whole-phrase IME commit both arrive as ONE
    /// `Paste` event (the main input's contract 181 path), so Other typing
    /// must accept the bulk form too or IME input silently never lands
    /// (2026-09-23 fix). The answer box is single-line: newlines fold to
    /// spaces (they are whitespace at commit-trim time only at the edges;
    /// interior breaks would render as control noise inside one span).
    pub fn paste_text(&mut self, text: &str) {
        if !self.cursor_on_other() {
            return;
        }
        let folded: String = text
            .chars()
            .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
            .collect();
        let page = &mut self.pages[self.page];
        let caret = Self::clamped_other_caret(page);
        page.other_text.insert_str(caret, &folded);
        page.other_caret = caret + folded.len();
    }

    /// Digit-key direct select (shadow's additive key): 1..=options picks
    /// that option, the Other row's number focuses it, and the footer
    /// item's number activates it. With the cursor ON the Other row the
    /// digit is a typed character instead (CC's inline input captures
    /// typing, 2026-09-11 review fix — version numbers stay typable).
    /// Returns the concluded action.
    pub fn number_key(&mut self, digit: usize) -> QuestionAction {
        if self.cursor_on_other() {
            self.type_char(digit_char(digit));
            return QuestionAction::None;
        }
        let Some(spec) = self.payload.questions.get(self.page) else {
            return QuestionAction::None;
        };
        let rows = Self::rows(spec);
        let number = NUMBER_BASE + digit - 1;
        let mut target = None;
        for (index, row) in rows.iter().enumerate() {
            if Self::row_number(index, spec) == Some(number) {
                target = Some((index, *row));
                break;
            }
        }
        let Some((index, row)) = target else {
            return QuestionAction::None;
        };
        self.pages[self.page].cursor = index;
        match row {
            QuestionRow::Option(_) | QuestionRow::Other => self.activate_cursor(),
            QuestionRow::Chat => QuestionAction::Clarify,
            QuestionRow::Advance => QuestionAction::None,
        }
    }

    /// Space: on the Other row a typed space (CC's inline input); anywhere
    /// else the multiSelect toggle.
    pub fn space_key(&mut self) {
        if self.cursor_on_other() {
            self.type_char(' ');
        } else {
            self.toggle_at_cursor();
        }
    }

    /// Applies one classified key — the single-source handler every routing
    /// site feeds (idle and mid-turn behave identically, 2026-09-11 review
    /// fix). Pure state: no gate, no resolution — the loop acts on the
    /// returned [`QuestionAction`].
    pub fn apply_key(&mut self, key: QuestionKey) -> QuestionAction {
        match key {
            QuestionKey::Navigate(down) => {
                if down {
                    self.cursor_down();
                } else {
                    self.cursor_up();
                }
                QuestionAction::None
            }
            QuestionKey::Enter => self.enter(),
            QuestionKey::Space => {
                self.space_key();
                QuestionAction::None
            }
            QuestionKey::Escape | QuestionKey::CancelRequest => self.escape(),
            QuestionKey::NextPage => {
                self.next_page();
                QuestionAction::None
            }
            QuestionKey::PrevPage => {
                self.prev_page();
                QuestionAction::None
            }
            QuestionKey::CaretLeft => {
                self.caret_left();
                QuestionAction::None
            }
            QuestionKey::CaretRight => {
                self.caret_right();
                QuestionAction::None
            }
            QuestionKey::Char(c) => {
                self.type_char(c);
                QuestionAction::None
            }
            QuestionKey::Backspace => {
                self.backspace();
                QuestionAction::None
            }
            QuestionKey::Digit(d) => self.number_key(d),
        }
    }

    /// Enter: activates the row at the cursor. Single-select options commit
    /// and advance (or submit immediately on a single-question ask);
    /// multiSelect options toggle, the advance button commits and advances,
    /// Other commits its text (single) or toggles (multi), the footer item
    /// clarifies, and the review page's buttons submit/cancel.
    pub fn enter(&mut self) -> QuestionAction {
        if self.on_review() {
            return if self.review_selected == 0 {
                QuestionAction::Submit
            } else {
                QuestionAction::Decline
            };
        }
        self.activate_cursor()
    }

    fn activate_cursor(&mut self) -> QuestionAction {
        let rows = self.rows_current();
        let cursor = self.pages[self.page].cursor;
        let row = rows.get(cursor).copied();
        // Field-disjoint borrows: labels come from `payload`, mutations land
        // on `pages` — no full-spec clone per activation (2026-09-11 review
        // fix).
        match row {
            Some(QuestionRow::Option(index)) => {
                if self.multi_select_current() {
                    self.toggle_at_cursor();
                    QuestionAction::None
                } else {
                    let label = self.payload.questions[self.page].options[index]
                        .label
                        .clone();
                    self.commit_single(label, false)
                }
            }
            Some(QuestionRow::Other) => {
                if self.multi_select_current() {
                    self.toggle_at_cursor();
                    QuestionAction::None
                } else {
                    let text = self.pages[self.page].other_text.trim().to_owned();
                    if text.is_empty() {
                        // Enter on an empty Other box does nothing: the row
                        // needs text before it can answer.
                        QuestionAction::None
                    } else {
                        self.commit_single(text, true)
                    }
                }
            }
            Some(QuestionRow::Advance) => self.commit_multi(),
            Some(QuestionRow::Chat) => QuestionAction::Clarify,
            None => QuestionAction::None,
        }
    }

    /// Commits a single-select answer and advances: a single-question ask
    /// submits immediately (CC `hideSubmitTab`), otherwise the next page (or
    /// the review screen past the last question) opens.
    fn commit_single(&mut self, answer: String, used_other: bool) -> QuestionAction {
        let state = &mut self.pages[self.page];
        state.committed = Some(answer);
        state.used_other = used_other;
        if self.payload.questions.len() == 1 {
            QuestionAction::Submit
        } else {
            self.page += 1;
            QuestionAction::None
        }
    }

    /// Commits the multiSelect answer (the toggle state IS the answer — it
    /// commits on the advance button, CC `onChange` liveness) and advances
    /// exactly like a single-select commit.
    fn commit_multi(&mut self) -> QuestionAction {
        if self.payload.questions.len() == 1 {
            QuestionAction::Submit
        } else {
            self.page += 1;
            QuestionAction::None
        }
    }

    /// The current page's answer string, if any: single = the committed
    /// value; multi = the selected labels in navigation order plus the Other
    /// text when toggled on, joined by `", "` (CC join).
    #[must_use]
    pub fn page_answer(&self, index: usize) -> Option<String> {
        let spec = self.payload.questions.get(index)?;
        let state = &self.pages[index];
        if spec.multi_select {
            let mut parts: Vec<String> = spec
                .options
                .iter()
                .enumerate()
                .filter(|(option_index, _)| {
                    state.selected.get(*option_index).copied().unwrap_or(false)
                })
                .map(|(_, option)| option.label.clone())
                .collect();
            let other = state.other_text.trim();
            if state.other_selected && !other.is_empty() {
                parts.push(other.to_owned());
            }
            (!parts.is_empty()).then(|| parts.join(", "))
        } else {
            state.committed.clone()
        }
    }

    /// The answered entries so far, payload order, unanswered skipped — the
    /// list the answered result text and the clarify feedback both consume.
    #[must_use]
    pub fn answered_entries(&self) -> Vec<QuestionAnswer> {
        (0..self.payload.questions.len())
            .filter_map(|index| {
                self.page_answer(index).map(|answer| QuestionAnswer {
                    question: self.payload.questions[index].question.clone(),
                    answer,
                })
            })
            .collect()
    }

    /// The view state projected into raw per-question inputs — the ONLY
    /// handoff into the outcome assembly, which lives in `shadow-core`
    /// (`build_outcome`, 2026-09-11 review fix: the CC `submitAnswers`
    /// contract is single-sourced there; this view carries no business
    /// semantics). Single-select `committed` becomes the selected label or
    /// the Other flag + text; multi-select rides its toggles.
    #[must_use]
    pub fn raw_answers(&self) -> Vec<RawQuestionAnswer> {
        (0..self.payload.questions.len())
            .map(|index| {
                let spec = &self.payload.questions[index];
                let state = &self.pages[index];
                let selected: Vec<String> = if spec.multi_select {
                    spec.options
                        .iter()
                        .enumerate()
                        .filter(|(option_index, _)| {
                            state.selected.get(*option_index).copied().unwrap_or(false)
                        })
                        .map(|(_, option)| option.label.clone())
                        .collect()
                } else {
                    state
                        .committed
                        .as_ref()
                        .filter(|_| !state.used_other)
                        .map(|label| vec![label.clone()])
                        .unwrap_or_default()
                };
                RawQuestionAnswer {
                    question: spec.question.clone(),
                    selected,
                    other_selected: if spec.multi_select {
                        state.other_selected
                    } else {
                        state.used_other
                    },
                    other_text: (!state.other_text.trim().is_empty())
                        .then(|| state.other_text.trim().to_owned()),
                }
            })
            .collect()
    }

    /// How many questions are unanswered (the review screen's warning).
    #[must_use]
    pub fn unanswered_count(&self) -> usize {
        (0..self.payload.questions.len())
            .filter(|index| self.page_answer(*index).is_none())
            .count()
    }

    /// Esc: declines the whole dialog from any page.
    pub fn escape(&mut self) -> QuestionAction {
        QuestionAction::Decline
    }
}

#[cfg(test)]
mod tests {
    use super::{QuestionAction, QuestionView};
    use shadow_protocol::{QuestionOption, QuestionPayload, QuestionSpec};

    fn option(label: &str, preview: Option<&str>) -> QuestionOption {
        QuestionOption {
            label: label.to_owned(),
            description: format!("{label} described"),
            preview: preview.map(str::to_owned),
        }
    }

    fn spec(question: &str, header: &str, labels: &[&str], multi: bool) -> QuestionSpec {
        QuestionSpec {
            question: question.to_owned(),
            header: header.to_owned(),
            options: labels.iter().map(|label| option(label, None)).collect(),
            multi_select: multi,
        }
    }

    fn single_payload() -> QuestionPayload {
        QuestionPayload {
            questions: vec![spec(
                "Which database?",
                "db",
                &["sqlite", "postgres", "mysql", "mongo"],
                false,
            )],
        }
    }

    #[test]
    fn test_question_number_key_selects_and_submits() {
        // Digit 3 on a four-option single-question dialog: the third option
        // commits and the dialog submits immediately (select-and-submit).
        let mut view = QuestionView::new(single_payload());
        let action = view.number_key(3);
        assert_eq!(action, QuestionAction::Submit);
        let raw = view.raw_answers();
        assert_eq!(raw.len(), 1);
        assert_eq!(
            raw[0].selected,
            ["mysql"],
            "the third option by number rides the raw projection"
        );
        assert!(!raw[0].other_selected);
        assert_eq!(raw[0].question, "Which database?");
    }

    #[test]
    fn test_question_other_text_answer() {
        // Selecting Other and typing free text: the answer IS the text, not
        // the literal row label.
        let mut view = QuestionView::new(single_payload());
        // Move to the Other row (options + 1) and type.
        let other_index = view.payload.questions[0].options.len();
        view.pages[0].cursor = other_index;
        for ch in "anything but the labels".chars() {
            view.type_char(ch);
        }
        let action = view.enter();
        assert_eq!(action, QuestionAction::Submit);
        let answers = view.answered_entries();
        assert_eq!(answers[0].answer, "anything but the labels");
    }

    #[test]
    fn test_question_multiselect_space_toggle() {
        // Space toggles two options; Enter on the Submit button commits with
        // the labels joined by comma-space in navigation order.
        let payload = QuestionPayload {
            questions: vec![spec(
                "Which features?",
                "feat",
                &["fast", "simple", "cheap"],
                true,
            )],
        };
        let mut view = QuestionView::new(payload);
        // Cursor starts at option 0; space toggles it.
        view.toggle_at_cursor();
        view.cursor_down();
        view.cursor_down();
        view.toggle_at_cursor();
        // Advance button sits after the options and Other: index 4 of
        // [opt0, opt1, opt2, Other, Advance, Chat].
        view.cursor_down();
        view.cursor_down();
        assert_eq!(
            view.pages[0].cursor, 4,
            "cursor rests on the advance button"
        );
        let action = view.enter();
        assert_eq!(action, QuestionAction::Submit, "single question submits");
        let answers = view.answered_entries();
        assert_eq!(answers[0].answer, "fast, cheap");
    }

    #[test]
    fn test_question_multi_question_review_flow() {
        // Three questions: single-select commits advance per question, the
        // last page's advance button reads Submit, the review screen
        // confirms all answers at once, and Next labels the non-last pages.
        let payload = QuestionPayload {
            questions: vec![
                spec("Q1?", "a", &["a1", "a2"], false),
                spec("Q2?", "b", &["b1", "b2"], true),
                spec("Q3?", "c", &["c1", "c2"], false),
            ],
        };
        let mut view = QuestionView::new(payload);
        assert_eq!(view.advance_label(), "Next");
        view.page = 2;
        assert_eq!(view.advance_label(), "Submit");
        view.page = 0;
        // Tab walks to the last question without answering (navigation must
        // not fabricate answers).
        view.next_page();
        view.next_page();
        assert_eq!(view.page, 2);
        assert!(view.answered_entries().is_empty());
        view.prev_page();
        view.prev_page();
        assert_eq!(view.page, 0, "arrows walk back without losing state");
        // Q1 single-select: digit 2 commits and advances.
        assert_eq!(view.number_key(2), QuestionAction::None);
        assert_eq!(view.page, 1);
        // Q2 multi: toggle both options, press the advance button (Next).
        view.toggle_at_cursor();
        view.cursor_down();
        view.toggle_at_cursor();
        view.cursor_down();
        view.cursor_down();
        assert_eq!(view.pages[1].cursor, 3, "cursor rests on the advance row");
        assert_eq!(view.enter(), QuestionAction::None);
        assert_eq!(view.page, 2, "Next advances to Q3");
        // Q3 single-select: digit 1 commits past the last question onto the
        // review screen.
        assert_eq!(view.number_key(1), QuestionAction::None);
        assert!(view.on_review(), "past the last question is the review");
        assert_eq!(view.review_selected, 0, "Submit highlighted first");
        assert_eq!(view.enter(), QuestionAction::Submit);
        let answers = view.answered_entries();
        assert_eq!(
            answers
                .iter()
                .map(|entry| entry.answer.as_str())
                .collect::<Vec<_>>(),
            vec!["a2", "b1, b2", "c1"],
            "all three answers in question order"
        );
    }

    #[test]
    fn test_review_allows_partial_submission() {
        // Two questions, one answered: the review submission succeeds with
        // the answered one only — the unanswered question never appears in
        // the backfill (and the warning counts it).
        let payload = QuestionPayload {
            questions: vec![
                spec("Q1?", "a", &["a1", "a2"], false),
                spec("Q2?", "b", &["b1", "b2"], false),
            ],
        };
        let mut view = QuestionView::new(payload);
        view.number_key(1);
        assert_eq!(view.page, 1, "Q1 committed, now on Q2");
        // Leave Q2 unanswered and Tab past it: the review still opens.
        view.next_page();
        assert!(view.on_review(), "an unanswered question still reviews");
        assert_eq!(view.unanswered_count(), 1, "the warning counts Q2");
        let action = view.enter();
        assert_eq!(action, QuestionAction::Submit, "partial submission stands");
        let answers = view.answered_entries();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].question, "Q1?");
    }

    #[test]
    fn test_question_escape_declines() {
        // The view reports Decline on Esc; the loop resolves the park with
        // it (the constant itself is core's business text).
        let mut view = QuestionView::new(single_payload());
        let action = view.escape();
        assert_eq!(action, QuestionAction::Decline);
    }

    #[test]
    fn test_question_chat_about_this_clarify() {
        // The footer item (its displayed number or Enter on the row)
        // concludes Clarify, and the answered-so-far list rides along for
        // the feedback template.
        let payload = QuestionPayload {
            questions: vec![
                spec("Q1?", "a", &["a1", "a2"], false),
                spec("Q2?", "b", &["b1", "b2"], false),
            ],
        };
        let mut view = QuestionView::new(payload.clone());
        view.number_key(2);
        assert_eq!(view.page, 1, "Q1 answered, advanced to Q2");
        // Chat row is the last row of Q2's page: options(2) + Other(1).
        view.pages[1].cursor = 3;
        assert_eq!(view.enter(), QuestionAction::Clarify);
        let answered = view.answered_entries();
        assert_eq!(answered.len(), 1, "only the answered question rides");
        assert_eq!(answered[0].answer, "a2");
        // The digit path reaches it too: 2 options + Other = numbers 1..3,
        // the footer item displays 4.
        let mut digit_view = QuestionView::new(payload);
        assert_eq!(digit_view.number_key(4), QuestionAction::Clarify);
    }

    #[test]
    fn test_question_help_line_variants() {
        let single = QuestionView::new(single_payload());
        assert_eq!(
            single.help_line(),
            "Enter to select · ↑/↓ to navigate · Esc to cancel"
        );
        let payload = QuestionPayload {
            questions: vec![
                spec("Q1?", "a", &["a1", "a2"], false),
                spec("Q2?", "b", &["b1", "b2"], false),
            ],
        };
        let multi = QuestionView::new(payload);
        assert_eq!(
            multi.help_line(),
            "Enter to select · Tab/Arrow keys to navigate · Esc to cancel"
        );
    }

    #[test]
    fn test_question_preview_gating() {
        // Preview layout: enabled for a single-select question whose options
        // carry previews; a multiSelect question's previews are ignored.
        let single = QuestionSpec {
            question: "Layout?".to_owned(),
            header: "lay".to_owned(),
            options: vec![option("a", Some("preview a")), option("b", None)],
            multi_select: false,
        };
        assert!(QuestionView::preview_enabled(&single));
        let multi = QuestionSpec {
            question: "Layout?".to_owned(),
            header: "lay".to_owned(),
            options: vec![option("a", Some("preview a")), option("b", None)],
            multi_select: true,
        };
        assert!(
            !QuestionView::preview_enabled(&multi),
            "multiSelect questions never open the preview pane"
        );
        let plain = QuestionSpec {
            question: "Plain?".to_owned(),
            header: "pln".to_owned(),
            options: vec![option("a", None), option("b", None)],
            multi_select: false,
        };
        assert!(!QuestionView::preview_enabled(&plain));
    }

    #[test]
    fn test_question_annotations_rules() {
        // The matched option's preview attaches; the Other residual text
        // attaches as notes ONLY when the answer did not consume it.
        let payload = QuestionPayload {
            questions: vec![QuestionSpec {
                question: "Layout?".to_owned(),
                header: "lay".to_owned(),
                options: vec![option("side", Some("+side preview")), option("top", None)],
                multi_select: false,
            }],
        };
        // The view projects raw inputs only (assembly lives in core,
        // 2026-09-11 review fix): a regular answer with residual Other text
        // carries the label plus the UNCONSUMED text — core turns that into
        // preview + notes annotations.
        let mut view = QuestionView::new(payload.clone());
        view.number_key(1);
        view.pages[0].other_text = "  keep it compact  ".to_owned();
        let raw = view.raw_answers();
        assert_eq!(raw[0].selected, ["side"]);
        assert!(!raw[0].other_selected, "the residual text is unconsumed");
        assert_eq!(raw[0].other_text.as_deref(), Some("keep it compact"));

        // Other-as-answer: the flag is set and the text rides as the answer
        // source — core turns that into the text answer with no notes.
        let mut view = QuestionView::new(payload);
        view.pages[0].cursor = 2;
        for ch in "custom layout".chars() {
            view.type_char(ch);
        }
        view.enter();
        let raw = view.raw_answers();
        assert!(raw[0].selected.is_empty());
        assert!(
            raw[0].other_selected,
            "the Other row was consumed as the answer"
        );
        assert_eq!(raw[0].other_text.as_deref(), Some("custom layout"));
    }

    #[test]
    fn test_question_multi_other_joins_into_answer() {
        // multiSelect with Other toggled on: the Other text joins the answer
        // as an extra comma-separated element (CC submitAnswers).
        let payload = QuestionPayload {
            questions: vec![spec("Which?", "w", &["a", "b"], true)],
        };
        let mut view = QuestionView::new(payload);
        view.toggle_at_cursor();
        view.cursor_down();
        view.cursor_down();
        view.toggle_at_cursor();
        view.type_char('x');
        view.type_char('z');
        view.cursor_down();
        let action = view.enter();
        assert_eq!(action, QuestionAction::Submit);
        assert_eq!(view.answered_entries()[0].answer, "a, xz");
    }

    #[test]
    fn test_other_row_captures_paste_text() {
        // A clipboard paste or a whole-phrase IME commit arrives as ONE
        // Paste event (bracketed paste, contract 181's main-input shape):
        // with the cursor on the Other row the whole chunk lands in the
        // box, interior newlines folded to spaces (single-line answer);
        // with the cursor anywhere else nothing is typed.
        let mut view = QuestionView::new(single_payload());
        view.pages[0].cursor = view.payload.questions[0].options.len();
        view.paste_text("列出目录里的文件\n第二个短语");
        assert_eq!(
            view.pages[0].other_text, "列出目录里的文件 第二个短语",
            "paste lands wholesale with newlines folded"
        );

        let mut elsewhere = QuestionView::new(single_payload());
        elsewhere.paste_text("misdirected");
        assert!(
            elsewhere.pages[0].other_text.is_empty(),
            "paste off the Other row types nothing"
        );
    }

    #[test]
    fn test_other_input_caret_moves_and_edits_mid_string() {
        // Community bug #3: the Other input gains a REAL text caret —
        // typing inserts AT the caret, backspace deletes BEFORE it, and
        // the caret clamps at both ends. The former append-only buffer
        // could only type at the tail, so a mid-string typo meant
        // retyping the whole answer.
        let mut view = QuestionView::new(single_payload());
        view.pages[0].cursor = view.payload.questions[0].options.len();
        for ch in "abcd".chars() {
            view.type_char(ch);
        }
        assert_eq!(view.pages[0].other_text, "abcd");
        // Two ← land the caret between 'b' and 'c'; typing inserts there.
        view.caret_left();
        view.caret_left();
        view.type_char('X');
        assert_eq!(
            view.pages[0].other_text, "abXcd",
            "insertion lands AT the caret, not the tail"
        );
        assert_eq!(
            view.pages[0].other_caret,
            "abX".len(),
            "the caret rides past the inserted char"
        );
        // Backspace deletes BEFORE the caret (the 'X').
        view.backspace();
        assert_eq!(view.pages[0].other_text, "abcd");
        assert_eq!(view.pages[0].other_caret, "ab".len());
        // Both ends clamp without panic.
        for _ in 0..10 {
            view.caret_left();
        }
        assert_eq!(view.pages[0].other_caret, 0, "the start clamps");
        view.backspace();
        assert_eq!(
            view.pages[0].other_text, "abcd",
            "backspace at the start is a no-op"
        );
        for _ in 0..10 {
            view.caret_right();
        }
        assert_eq!(
            view.pages[0].other_caret,
            view.pages[0].other_text.len(),
            "the end clamps"
        );
    }

    #[test]
    fn test_other_row_captures_space_and_digits() {
        // With the cursor on the Other row, spaces and digits are TYPED
        // characters (CC's inline input captures typing — 2026-09-11 review
        // fix): "pg 14" lands verbatim in the box, never toggling a
        // selection or firing a digit direct-select, in both select modes.
        let mut view = QuestionView::new(single_payload());
        view.pages[0].cursor = view.payload.questions[0].options.len();
        view.space_key();
        view.number_key(1);
        view.number_key(4);
        assert_eq!(view.pages[0].other_text, " 14", "space and digits typed");
        assert!(
            view.pages[0].committed.is_none(),
            "no direct-select fired from the Other row"
        );

        let payload = QuestionPayload {
            questions: vec![spec("Which?", "w", &["a", "b"], true)],
        };
        let mut multi = QuestionView::new(payload);
        multi.pages[0].cursor = 2;
        multi.space_key();
        assert_eq!(
            multi.pages[0].other_text, " ",
            "multi Other row types spaces"
        );
        assert!(
            !multi.pages[0].other_selected,
            "space on the Other row toggles nothing"
        );
        assert!(
            !multi.pages[0].selected.iter().any(|flag| *flag),
            "no option toggled from the Other row"
        );
    }
}
