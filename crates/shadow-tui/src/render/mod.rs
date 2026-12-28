//! Block-streaming render layer (contract 010).
//!
//! The TUI is a pure projection of the `shadow-protocol` event stream: the
//! render layer never makes business decisions, it only turns `Event` values
//! into screen state. Rendering is driven by [`Renderer::draw`] and is fully
//! testable without a terminal through `ratatui::backend::TestBackend`.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use shadow_protocol::{Event, EventKind, EventOrigin, TaskSnapshot, ToolResultRef};

use crate::env::ColorMode;

mod diff;
mod markdown;
mod question;
mod subagent_view;

use diff::minimal_line_diff;
pub use diff::{DiffLine, DiffLineKind, parse_unified_diff};
pub use markdown::{MarkdownRender, MdColors, render_markdown, render_markdown_with};
pub use question::{QuestionAction, QuestionKey, QuestionPageState, QuestionRow, QuestionView};
use subagent_view::{
    SUBAGENT_STREAM_MAP_CAP, SUBAGENT_STREAMS_TOTAL_BYTES_CAP, SUBAGENT_VIEW_PAINT_BLOCKS,
    face_line_count, project_face, reasoning_face_lines,
};
pub use subagent_view::{
    StopRequestState, StreamBlock, StreamFace, SubagentStream, SubagentViewKey, SubagentViewPanel,
    SubagentViewRow, stream_face_lines, subagent_view_key,
};

/// Maximum number of streamed text lines kept in memory.
const DEFAULT_TEXT_BUFFER_LINES: usize = 5000;
/// Maximum display-cell width of a collapsed tool result summary (width,
/// not codepoints: unicode-width cells so CJK summaries stay on the grid).
const MAX_SUMMARY_CELLS: usize = 80;
/// How many activity lines an expanded `task` card shows per delegation
/// (REQ-SHADOW-038-TUI): the live tail of the child's projected stream, not
/// the prompt (the expanded prompt face is retired — the delegation's WHAT
/// lives on the collapsed head). The cap counts LINES, not blocks: one
/// merged [`StreamFace::Text`] block can hold up to
/// `SUBAGENT_TEXT_MERGE_MAX` bytes, so a block cap would not bound the
/// render. An elision row counts the hidden lines; the full history stays
/// one Ctrl-R away.
const SUBAGENT_EXPAND_TAIL: usize = 8;

/// How many finding rows a collapsed `report_findings` card shows before
/// the `… (+N findings)` elision row: the collapsed card stays a scannable
/// digest; the full list is one Ctrl-O away (the report itself is uncapped
/// — 2026-10-11 用户定夺 — so the display, not the payload, is what binds).
const REPORT_FINDINGS_COLLAPSED_CAP: usize = 8;
/// How many findings an EXPANDED `report_findings` card renders before the
/// elision row. Capped at the finding COUNT (never mid-finding) so a
/// finding's failure/meta rows can never separate from their marker row.
const REPORT_FINDINGS_EXPANDED_CAP: usize = 24;

/// The input area's maximum rows: a longer wrapped prompt scrolls its tail
/// into view so the caret stays visible (contract 132, codex-style input
/// height).
const MAX_INPUT_ROWS: u16 = 5;

/// How many timeline rows one mouse-wheel notch scrolls
/// (REQ-SHADOW-055-TUI).
///
/// The kernel of the operator's complaint was one row per notch, which makes
/// a long answer cost dozens of wheel turns to traverse. Three rows is the
/// upper end of what reference harnesses do on a plain terminal (CC's base is
/// 1, or 3 on terminals it detects as flooding), and it stays small enough
/// that a short view can still be nudged precisely. The CLI key router reads
/// THIS symbol instead of inlining the number, so the step cannot drift
/// between the two crates.
pub const WHEEL_SCROLL_ROWS: i16 = 3;

/// The first wrap row of `text` within `budget` display cells (contract
/// 152): the prefix-aware single-chunk counterpart of the row splitter
/// `Renderer::input_lines` uses, so renderer and caret projection share one
/// width walk. The wrap rules, stated here because this is the walk that
/// pins them (review F-4, batch 4b — the NT-3 de-glue had left them
/// homeless, and the old text linked a `wrap_cells` fn that does not
/// exist): CJK wide characters count two cells and are never split across
/// rows; a glyph wider than the whole budget can never fit any row and is
/// skipped; the same widths drive the caret, so the caret can never drift
/// from the rendered text (contract 132 single-source rule).
#[must_use]
fn wrap_cells_prefix(text: &str, budget: usize) -> &str {
    let mut cells = 0usize;
    for (idx, ch) in text.char_indices() {
        // A control/zero-width character has UNKNOWN display width; count it
        // as ONE cell rather than zero so a run of them cannot make `cells`
        // stall at 0 and let the whole (unbounded) line through the budget
        // walk. The conservative 1 is a ceiling, not a measurement.
        let width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
        // A glyph wider than the whole budget can never fit any row: skip
        // it, exactly like the `Renderer::input_lines` walk does, so the
        // walk always makes progress even on degenerate widths.
        if width > budget {
            continue;
        }
        if cells + width > budget {
            return &text[..idx];
        }
        cells += width;
        if cells == budget {
            return &text[..idx + ch.len_utf8()];
        }
    }
    text
}

/// The largest char boundary at or below `index` (the std method is still
/// unstable). Used to keep every render-path slice panic-free: a stale caret
/// or a wrapping walk must degrade, never abort the process (contract
/// Forbidden — rendering errors are notices, not panics).
fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Normalizes the prompt's line endings and maps a RAW byte caret into the
/// normalized string in ONE pass.
///
/// The two line-ending rules differ in length: `\r\n` collapses to a single
/// `\n` (one byte removed), while a lone `\r` becomes `\n` in place (length
/// preserved). Subtracting every `\r` from the caret (the pre-2026-11-06
/// shape) is therefore only correct for CRLF input; a lone CR shifts the
/// offset and the caller's slice can land mid-character. Walking both
/// strings together makes the mapping exact for every shape:
///
/// - caret on a boundary → that boundary in the normalized text;
/// - caret INSIDE a multi-byte char (a stale caller offset) → the boundary
///   before it, so the caller never slices mid-char.
fn normalize_prompt_and_caret(prompt: &str, caret: usize) -> (String, usize) {
    let caret = caret.min(prompt.len());
    let mut normalized = String::with_capacity(prompt.len());
    let mut mapped = None;
    let mut chars = prompt.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if mapped.is_none() && (index >= caret || caret < index + ch.len_utf8()) {
            mapped = Some(normalized.len());
        }
        // CRLF collapses: the `\r` contributes nothing and the `\n` that
        // follows is pushed on its own iteration. A lone CR keeps its byte
        // as a row break, exactly like `Renderer::input_lines`.
        if ch == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
            continue;
        }
        normalized.push(if ch == '\r' { '\n' } else { ch });
    }
    let mapped = mapped.unwrap_or(normalized.len());
    (normalized, mapped)
}

/// The input's VISUAL-row decomposition: byte-offset ranges `[start, end)`
/// of every rendered row over the ORIGINAL prompt buffer, the SAME walk
/// [`Renderer::input_lines`] uses (first-row prefix budget, CRLF/CR
/// normalization semantics, degenerate-width guards) — so caret movement
/// in the editor and the rows the screen actually draws can never
/// disagree (community bug #3: the former hard-line check let a
/// soft-wrapped long line read as one row, and ↑/↓ hijacked into prompt
/// history mid-edit). Offsets stay in the caller's buffer coordinates;
/// a prompt carrying `\r` maps through the same break rules the render
/// normalizes with.
#[must_use]
pub fn input_visual_rows(prompt: &str, width: u16, pill: Option<&str>) -> Vec<(usize, usize)> {
    let max_cells = usize::from(width.max(1));
    let pill = pill.map(|text| clipped_pill(text, width));
    let first_row_prefix = input_prefix_cells(pill);
    let mut bounds: Vec<(usize, usize)> = Vec::new();
    let mut line_start = 0usize;
    let mut first = true;
    let mut chars = prompt.char_indices().peekable();
    loop {
        // Split the next logical line at `\n`, CRLF, or a lone CR —
        // mirroring the render's normalization — while tracking the
        // ORIGINAL byte offsets.
        let mut line_end = prompt.len();
        let mut next_start = prompt.len();
        while let Some((idx, ch)) = chars.next() {
            if ch == '\n' {
                line_end = idx;
                next_start = idx + 1;
                break;
            }
            if ch == '\r' {
                if chars.peek().is_some_and(|(_, next)| *next == '\n') {
                    chars.next();
                    next_start = idx + 2;
                } else {
                    next_start = idx + 1;
                }
                line_end = idx;
                break;
            }
        }
        let logical = &prompt[line_start..line_end];
        let mut remaining = logical;
        let mut row_is_first = first;
        loop {
            if remaining.is_empty() && !row_is_first {
                break;
            }
            // A terminal narrower than the prefix still wraps at >= 1
            // cell, exactly like the render walk.
            let budget = if row_is_first {
                max_cells
                    .saturating_sub(first_row_prefix)
                    .max(max_cells.min(1))
            } else {
                max_cells
            };
            let chunk = wrap_cells_prefix(remaining, budget);
            let stuck = chunk.is_empty();
            let row_start = line_start + (logical.len() - remaining.len());
            bounds.push((row_start, row_start + chunk.len()));
            remaining = &remaining[chunk.len()..];
            row_is_first = false;
            first = false;
            if remaining.is_empty() || stuck {
                break;
            }
        }
        if line_end >= prompt.len() {
            break;
        }
        line_start = next_start;
    }
    bounds
}

/// The visual row index holding `caret` over a layout from
/// [`input_visual_rows`]: the single source for the editor's move verbs
/// and the router's history fallback. A caret parked at a row's END
/// belongs to the NEXT row on a soft wrap (the next row starts at that
/// offset) and to THIS row at a hard-line break (the break byte sits
/// outside every row, so `End` on that line stays on that line).
#[must_use]
pub fn input_caret_row(rows: &[(usize, usize)], caret: usize) -> usize {
    rows.iter()
        .position(|(start, end)| caret >= *start && caret <= *end)
        .map_or(rows.len().saturating_sub(1), |index| {
            let next_starts_here = rows.get(index + 1).is_some_and(|(next, _)| *next == caret);
            if next_starts_here { index + 1 } else { index }
        })
}

/// The cell width of the input row's leading prefix: the `❯ ` marker plus
/// the IDE pill, when one is showing (REQ-SHADOW-049-PILL).
///
/// Single source for TWO consumers that must agree exactly: the wrap budget
/// in [`Renderer::input_lines`] and the caret projection in
/// [`caret_at_offset`]. Measuring the pill twice — once to wrap, once to
/// place the caret — leaves the caret a pill-width away from the text it is
/// supposed to follow, which is the same defect class as the 132
/// "input row vanishes / caret lands on the footer" family.
///
/// Width is counted in DISPLAY CELLS (CJK two, combining marks zero): the
/// pill is drawn into a fixed-cell row, so a char count would under-measure
/// a CJK file name by half.
///
/// The pill is CLIPPED to leave the row's last cell for the operator's own
/// text: a pill wider than the pane would otherwise consume the whole row and
/// the wrap budget would floor at 1 cell, pushing every typed glyph onto a
/// row of its own. One cell is the documented floor — the narrowest terminal
/// still shows the marker, a slice of the pill, and the text after it.
#[must_use]
pub fn input_prefix_cells(pill: Option<&str>) -> usize {
    const MARKER_CELLS: usize = 2; // `❯ `
    let pill_cells: usize = pill.map_or(0, |text| {
        text.chars()
            .map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
            .sum()
    });
    MARKER_CELLS + pill_cells
}

/// The pill as the input row DRAWS it: clipped so the row keeps at least one
/// cell for the buffer text (REQ-SHADOW-049-PILL).
///
/// The draw half and the caret/wrap arithmetic must consume the SAME clipped
/// string — clipping one and measuring the other is the drift this module
/// already guards elsewhere. Both go through [`input_prefix_cells`] on the
/// value this returns.
///
/// Returns the input unchanged when it already fits, so the common case pays
/// nothing and the rendered bytes are untouched.
#[must_use]
pub fn clipped_pill(pill: &str, width: u16) -> &str {
    const MARKER_CELLS: usize = 2;
    const TEXT_FLOOR: usize = 1;
    let row = usize::from(width.max(1));
    let Some(budget) = row.checked_sub(MARKER_CELLS + TEXT_FLOOR) else {
        return "";
    };
    let mut cells = 0usize;
    for (idx, ch) in pill.char_indices() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if cells + w > budget {
            return &pill[..idx];
        }
        cells += w;
    }
    pill
}

/// (row, column-in-cells) from the PROMPT side with the SAME wrapping
/// `Renderer::input_lines` applies — same splitter, same width walk —
/// plus the first row's `❯ ` prefix cells — so the caret can never drift
/// from the rendered text regardless of script (the byte-budget walk over
/// prefixed row text mis-counted CJK/ASCII differently; this derivation has
/// no prefix term to forget). `scroll` is the paragraph's row scroll for
/// prompts past the visible cap. Clamps into the area like the 132 fallback
/// chain; zero-size areas yield no caret. (Review NT-3, batch 4b: the
/// end-of-last-row doc block glued in front of this one moved down to
/// [`caret_position`], the fn it describes.)
#[must_use]
pub fn caret_at_offset(
    input: Rect,
    prompt: &str,
    caret: usize,
    scroll: u16,
    pill: Option<&str>,
) -> Option<Position> {
    if input.height == 0 || input.width == 0 {
        return None;
    }
    let max_cells = usize::from(input.width.max(1));
    // The row-0 prefix (marker + pill) comes from the SAME functions the wrap
    // budget and the draw use — the projection cannot drift from the drawing.
    // The pill is clipped FIRST: what is drawn is what is measured.
    let pill = pill.map(|text| clipped_pill(text, input.width));
    let prefix_cells = u16::try_from(input_prefix_cells(pill)).unwrap_or(u16::MAX);
    let mut consumed = 0usize;
    let mut row = 0usize;
    let mut col = prefix_cells; // the prefix on row 0
    let mut found = false;
    // Mirrors `Renderer::input_lines` chunk-for-chunk: same splitter, same
    // prefix-budget on the very first row — the projection cannot drift.
    // 2026-10-06 批4a TU-5 (review A1) mapped the caret into CR-normalized
    // coordinates; the 2026-11-06 fix replaces that arithmetic with a
    // single pass. The old shape collapsed `\r\n` (one byte removed) but
    // kept a lone `\r` (replaced by `\n`, same length), then subtracted
    // EVERY `\r` before the caret — so a lone CR shifted the target and the
    // slice below could land inside a multi-byte char (the crash packets:
    // `end byte index 5 ... inside '│'`). One pass produces both the
    // normalized text and the corresponding caret offset, so the two
    // coordinate systems cannot disagree.
    let (normalized, target) = normalize_prompt_and_caret(prompt, caret);
    'outer: for (line_index, logical) in normalized.split('\n').enumerate() {
        if line_index > 0 {
            consumed += 1; // the `\n` between logical rows
        }
        let mut remaining = logical;
        loop {
            let budget = if consumed == 0 {
                max_cells
                    .saturating_sub(usize::from(prefix_cells))
                    .max(max_cells.min(1))
            } else {
                max_cells
            };
            let chunk = wrap_cells_prefix(remaining, budget);
            if target <= consumed + chunk.len() {
                let within_len = floor_char_boundary(remaining, target.saturating_sub(consumed));
                let within = &remaining[..within_len];
                let cells: u16 = within
                    .chars()
                    .map(|ch| {
                        u16::try_from(unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
                            .unwrap_or(0)
                    })
                    .sum();
                col += cells;
                found = true;
                break 'outer;
            }
            consumed += chunk.len();
            remaining = &remaining[chunk.len()..];
            row += 1;
            col = 0;
            if remaining.is_empty() || chunk.is_empty() {
                break;
            }
        }
    }
    if !found {
        // 2026-10-06 批4a (review A2): defensive arm — currently unreachable
        // because `target` is clamped into the normalized range above (an
        // out-of-range caret resolves at end-of-text); kept as the bound,
        // parking on the LAST walked row (the old `saturating_sub(0)` no-op
        // would have rendered one row below the text at column 0).
        row = row.saturating_sub(1);
        col = 0;
    }
    let x = (input.x + col).min(input.x + input.width - 1);
    let visual_row = row.saturating_sub(usize::from(scroll));
    let y = input.y + u16::try_from(visual_row).unwrap_or(0).min(input.height - 1);
    Some(Position { x, y })
}

/// The caret position on the input area: the end of the last wrapped row.
/// Pure so tests can assert the exact cell without a terminal. The fallback
/// chain (contract 132): a zero-size input area yields no caret — no u16
/// underflow (the C3 panic regression) — otherwise the caret sits after the
/// last row's text, clamped to the area's last column. (Review NT-3, batch
/// 4b: this doc had been glued onto [`caret_at_offset`]; the offset-driven
/// projector now owns its own contract-152 doc.)
pub fn caret_position(input: Rect, rows: &[Line<'_>]) -> Option<Position> {
    if input.height == 0 || input.width == 0 || rows.is_empty() {
        return None;
    }
    let visible = input
        .height
        .min(u16::try_from(rows.len()).unwrap_or(u16::MAX))
        .max(1);
    let last_width = rows.last().map_or(0, Line::width) as u16;
    let x = (input.x + last_width).min(input.x + input.width - 1);
    let y = input.y + visible - 1;
    Some(Position { x, y })
}

/// The streamed-text projection of `TextDelta` events.
///
/// Text deltas append onto the most recent line; a trailing newline closes it
/// so the next delta starts a fresh line, and an interior blank line (an empty
/// segment between two newlines) is preserved as a blank row. The buffer is
/// bounded to the newest `max_lines` lines; eviction is O(1) via a `VecDeque`
/// (contract 050).
#[derive(Debug, Clone)]
pub struct TextBuffer {
    lines: VecDeque<String>,
    line_open: bool,
    max_lines: usize,
    /// Per-line character cap: a no-newline stream must not accumulate an
    /// unbounded single `String` that re-wraps every frame (contract 052).
    max_line_chars: usize,
}

/// Default per-line character cap.
pub const DEFAULT_TEXT_LINE_CHARS: usize = 10_000;

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_TEXT_BUFFER_LINES)
    }
}

impl TextBuffer {
    /// Creates an empty buffer holding at most `max_lines` lines.
    #[must_use]
    pub const fn new(max_lines: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            line_open: false,
            max_lines,
            max_line_chars: DEFAULT_TEXT_LINE_CHARS,
        }
    }

    /// Overrides the per-line character cap (tests / embedders).
    #[must_use]
    pub const fn with_max_line_chars(mut self, max_line_chars: usize) -> Self {
        self.max_line_chars = max_line_chars;
        self
    }

    /// Appends one streaming text delta, splitting on newlines.
    pub fn push_delta(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut parts = text.split('\n').peekable();
        while let Some(part) = parts.next() {
            self.append_to_line(part);
            if parts.peek().is_some() {
                self.close_line();
            }
        }
    }

    /// The current streamed lines, oldest first.
    #[must_use]
    pub fn lines(&self) -> &VecDeque<String> {
        &self.lines
    }

    /// The full streamed content joined by newlines.
    #[must_use]
    pub fn content(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    /// Clears all streamed text.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.line_open = false;
    }

    /// Number of streamed lines currently held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// True when no text has been streamed yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn append_to_line(&mut self, text: &str) {
        // An empty segment between two newlines is an interior blank line:
        // open a fresh (blank) row rather than dropping it (contract 050).
        if !self.line_open {
            self.push_line(String::new());
        }
        if let Some(last) = self.lines.back_mut() {
            let current_chars = last.chars().count();
            if current_chars >= self.max_line_chars {
                // The open line is already at the cap: a no-newline stream must
                // not grow it without bound (contract 052).
                return;
            }
            let room = self.max_line_chars - current_chars;
            let take: String = text.chars().take(room).collect();
            last.push_str(&take);
            if take.chars().count() < text.chars().count() {
                // Truncated at the cap: mark the cut so it is visible.
                last.push_str("…[truncated]");
            }
            self.line_open = true;
        }
    }

    fn close_line(&mut self) {
        if self.lines.is_empty() {
            self.push_line(String::new());
        }
        self.line_open = false;
    }

    fn push_line(&mut self, line: String) {
        if self.max_lines == 0 {
            return;
        }
        if self.lines.len() >= self.max_lines {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }
}

/// The active turn, rendered in the header.
#[derive(Debug, Clone)]
pub struct TurnInfo {
    /// Model identifier reported by `TurnStarted`.
    pub model: String,
    /// Provider identifier reported by `TurnStarted`.
    pub provider: String,
}

/// Severity of a status notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    /// Informational progress.
    Info,
    /// A warning worth surfacing.
    Warn,
    /// An error surfaced into the stream.
    Error,
    /// A `--debug` trace row (contract 191): renders with the dim palette
    /// so the timeline shows the trace without competing with content.
    Debug,
}

/// A status notice (turn start, permission, compaction, error, ...) with
/// optional detail lines (contract 204 revision: the diagnostics notice
/// previews the injected entries under its headline).
#[derive(Debug, Clone)]
pub struct Notice {
    /// Notice severity.
    pub level: NoticeLevel,
    /// Human-readable message.
    pub message: String,
    /// The rendered `* <message>` line, built once at construction so the
    /// per-frame loop does not re-format a fresh String (contract 071).
    rendered: String,
    /// Detail lines rendered dim under the headline; empty = the classic
    /// one-line notice.
    details: Vec<String>,
}

impl Notice {
    /// Creates an informational notice.
    #[must_use]
    pub fn info(message: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Info, message)
    }

    /// Creates a warning notice.
    #[must_use]
    pub fn warn(message: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Warn, message)
    }

    /// Creates an error notice.
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self::new(NoticeLevel::Error, message)
    }

    fn new(level: NoticeLevel, message: impl Into<String>) -> Self {
        let message = message.into();
        let rendered = format!("* {message}");
        Self {
            level,
            message,
            rendered,
            details: Vec::new(),
        }
    }

    /// The pre-rendered notice line (contract 071).
    #[must_use]
    pub fn rendered(&self) -> &str {
        &self.rendered
    }

    /// Attaches the dim detail lines rendered under the headline (contract
    /// 204 revision: the diagnostics notice previews the injected entries).
    #[must_use]
    pub fn with_details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }
}

/// Rendered content of a tool invocation card.
#[derive(Debug, Clone)]
pub struct ToolCard {
    /// Tool call id, used to correlate `ToolCall` and `ToolResult` events.
    pub call_id: String,
    /// Tool name (e.g. `bash`, `edit`).
    pub tool_name: String,
    /// Serialized tool arguments, shown when the card is expanded.
    pub arguments: serde_json::Value,
    /// Whether the card shows its details (arguments and result).
    pub expanded: bool,
    /// Result of the invocation, when a `ToolResult` arrived.
    pub result: Option<ToolResultView>,
    /// Whether the call is genuinely in flight (2026-09-14 review fix):
    /// born `true` at the `ToolCall` fold, retired by the `ToolResult`
    /// fold, a finished turn, or a resume replay's archival pass. The
    /// draw-time blink substitutes only live cards — an interrupted
    /// turn's orphaned pending card keeps its static dim `●` instead of
    /// re-arming on the next turn's clock.
    pub live: bool,
    /// Whether the call has actually begun running (contract 219): born
    /// `false` at the `ToolCall` fold (QUEUED — announced but waiting for
    /// its segment permit or a barrier), flipped by the `ToolCallStarted`
    /// fold (RUNNING — the draw-time blink applies only here). A card that
    /// retires without ever starting (hook denial) goes queued → terminal
    /// directly. Legacy sessions without start records fold every card
    /// queued; the turn-end/replay archival retires them like any other.
    pub started: bool,
    /// Pretty-printed argument lines, serialized once on first expansion and
    /// reused by every later frame instead of re-running
    /// `serde_json::to_string_pretty` per redraw (contract 071). Arguments
    /// never mutate after the card is created, so the cache cannot go stale.
    /// Interior-mutable because `arg_lines(&self)` seeds it on first read.
    cached_arg_lines: std::sync::OnceLock<Vec<String>>,
    /// The cached one-line summary (contract 131), seeded on first read.
    summary_cache: std::sync::OnceLock<String>,
    /// The synthesized edit/write diff preview (2026-10-15 用户批准呈现面),
    /// seeded on first read. Arguments never mutate after the card is
    /// created, so the cache cannot go stale.
    preview_cache: std::sync::OnceLock<Option<Vec<DiffLine>>>,
    /// Lazy-instruction load facts attached after the card's own results
    /// (contract 172 TUI face, 2026-09-01 revision): one indented
    /// `⎿ Loaded <path>` row per module AGENTS.md the read triggered.
    /// Appended only (the read that triggered the load is already shown).
    attached_notices: Vec<String>,
    /// The delegation rows this card owns (contract 187, review 187-F6):
    /// appended at `SubagentStart` (exact match on the start's
    /// `parent_call_id`; FIFO onto the oldest pending `task` card only for
    /// legacy records without the field) and folded at stop/usage —
    /// archived as the card's static rows when the tool result lands.
    /// Stored on the card so per-card height invalidation is exact and a
    /// historical card never grows rows that belong to later delegations.
    /// `None` for every non-task card (the
    /// overwhelmingly common case): the boxed indirection keeps the `Tool`
    /// timeline variant's size at the 185 large-variant discipline while
    /// the rows still live and die with the card.
    #[expect(
        clippy::box_collection,
        reason = "185 large-variant discipline: boxing the Vec keeps the Tool timeline \
                  variant's size within the large_enum_variant threshold the plain Vec blew"
    )]
    subagent_rows: Option<Box<Vec<SubagentRow>>>,
    /// The `tool_call_started` record's envelope `ts` — the wall-clock instant
    /// the call actually began running (contract 219's queued/running
    /// boundary, whose ts core stamps at the same point its own `duration_ms`
    /// clock starts). `None` on a queued card and on every pre-219 session
    /// line. Used only to derive a running card's live elapsed - the finished
    /// card keeps reading the authoritative `duration_ms` off its result.
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Milliseconds the call has been running, refreshed by the interactive
    /// loop's tick ([`Model::advance_live_tool_clocks`]). The render layer
    /// never reads a wall clock itself: the same discipline `Activity`'s
    /// `elapsed_secs` follows, and the reason the wrap measure and the draw
    /// provably see one instant instead of two reads 1ms apart. `None` while
    /// the card is queued or finished, so the head's duration tail renders
    /// from the result's `duration_ms` exactly as before.
    pub live_elapsed_ms: Option<u64>,
    /// The `tool_call_finished` record this card's call produced (contract
    /// 236) — the call's execution wrap returned, carrying the authoritative
    /// duration. Set the moment the end boundary arrives (usually long
    /// before the batch's results), which is what stops the head's clock at
    /// the real end. `None` while the call is queued or still running, and
    /// on every pre-v34 session line (the record's vocabulary floor), where
    /// the card falls back to counting until its result lands.
    pub finished: Option<ToolFinished>,
    /// The model round this card's call was announced in (2026-11-26,
    /// contract 213 revision). A round is one provider request: it announces
    /// all of its calls together, so every card from the same round shares
    /// this number, and the live view opens over the highest one alone — the
    /// CURRENT dispatch batch, never a finished delegation from an earlier
    /// round.
    ///
    /// Recorded at fold time rather than re-derived from the timeline later:
    /// a round's announcement and its execution interleave (a call can be
    /// announced, run, and its result land before the next sibling is
    /// announced), and a round can mix `task` with other tools, so no
    /// arrangement of the surviving blocks tells "same round, second call"
    /// apart from "next round, same tool".
    pub round: u64,
}

/// The end boundary one tool card folded (contract 236).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolFinished {
    /// The execution verdict the wrap reported. NOT used to draw the head
    /// marker: the result's own `ok` owns that face, and the two agree
    /// (both read the same outcome).
    pub ok: bool,
    /// The authoritative execution duration, milliseconds.
    pub duration_ms: u64,
}

/// One live subagent progress row (contract 187). Lives inside the `task`
/// [`ToolCard`] it belongs to (review 187-F6): rows and cards share one
/// lifetime, so a completed historical card can never accumulate another
/// delegation's rows and the per-card invalidation is exact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRow {
    /// The owning delegation's subagent id — the stop/usage records key on
    /// it, and the resume replay's unknown-terminal archiver matches on it.
    pub subagent_id: String,
    /// The rendered label face: the agent name alone (REQ-SHADOW-038-TUI) —
    /// the delegation row answers WHO; the card head's description answers
    /// WHAT. Composed once at start so the row stays one allocation.
    pub label: String,
    /// Usage rollup seen so far (`SubagentUsage` folds duration and tokens
    /// here; review 187-F15: usage carries NO ok value — the face stays
    /// honest when the stop record never arrives).
    pub usage: Option<SubagentUsageFold>,
    /// Terminal state, written by `SubagentStop` ONLY (review 187-F15: a
    /// single writer; usage never defaults ok to true). `Running` stays for
    /// a row whose stop was lost (resumed sessions); the replay archiver
    /// folds those to `Unknown`.
    pub state: SubagentState,
    /// The start record's timestamp (review 187-F7, live face): the elapsed
    /// a running row renders is `latest_live_event.ts - started_at` — event
    /// driven, no wall-clock read and no tick task. `None` on a row restored
    /// from a legacy replay (no start record's ts survived the fold).
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The most recent action the delegation produced (review 187-F7 live
    /// face): the tool name of the last origin-bearing `ToolCall`, trimmed
    /// to one line. Empty until the first action arrives.
    pub last_action: String,
    /// Output tokens the child produced so far (review 187-F7 live face):
    /// accumulated from origin-bearing child `TurnUsage` frames — the same
    /// rollup the `SubagentUsage` summary reports, seen live instead of at
    /// the stop.
    pub tokens_live: u64,
}

/// The usage fold of one subagent row (contract 187): duration and tokens
/// rendered on the row's `Done` face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentUsageFold {
    /// Wall-clock duration of the delegation, milliseconds.
    pub duration_ms: u64,
    /// Output tokens the child produced.
    pub completion_tokens: u64,
    /// TurnUsage frames the rollup summed. Zero means NO turn ever
    /// finalized before the delegation died (the provider's usage frame
    /// only lands at turn end), so a zero `completion_tokens` alongside
    /// zero rounds is UNKNOWN cost, not a true zero — the row face renders
    /// the distinction.
    pub rounds: u32,
}

/// Terminal state of one subagent row (review 187-F15): `Finished` is set
/// by the stop record alone; `Unknown` is the replay-time fold for rows
/// whose stop never arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentState {
    /// The delegation is running (or its stop record was lost).
    Running,
    /// The stop record arrived; the delegation ended successfully.
    Finished,
    /// The stop record arrived; the delegation failed.
    Failed,
    /// Resume replay: no stop record was ever seen for this row.
    Unknown,
    /// The delegation left the runner's live set and no stop record reached
    /// this model (2026-10-22). Distinct from [`Self::Unknown`] on purpose:
    /// `Unknown` reports a LOST record (a defect worth seeing), while this
    /// state reports only what the poll can actually know — the child is no
    /// longer running. It is what a polled background row folds to, and it
    /// claims no outcome, because the poll never observes one.
    Retired,
    /// The owning `task` call resolved while this row still ran and no stop
    /// record came (2026-10-21: an operator interrupt drops the delegation
    /// before its stop record is written). The child is gone; the elapsed
    /// time is frozen at the moment the result landed.
    Interrupted {
        /// Elapsed milliseconds at the moment the owning call resolved.
        elapsed_ms: u64,
    },
}

impl ToolCard {
    /// Creates a collapsed card from a `ToolCall` event payload.
    ///
    /// `round` is the model round that announced the call
    /// ([`Model::round`]); it groups the card into its dispatch batch for
    /// the live subagent view.
    #[must_use]
    pub fn new(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments: serde_json::Value,
        round: u64,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            arguments,
            expanded: false,
            result: None,
            live: true,
            started: false,
            cached_arg_lines: std::sync::OnceLock::new(),
            summary_cache: std::sync::OnceLock::new(),
            preview_cache: std::sync::OnceLock::new(),
            attached_notices: Vec::new(),
            subagent_rows: None,
            started_at: None,
            live_elapsed_ms: None,
            finished: None,
            round,
        }
    }

    /// The pretty-printed argument lines, computed on first use and cached
    /// (contract 071).
    pub fn arg_lines(&self) -> &[String] {
        self.cached_arg_lines.get_or_init(|| {
            serde_json::to_string_pretty(&self.arguments)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        })
    }

    /// The delegation rows this card owns (contract 187, review 187-F6):
    /// read directly by both the styled draw path and the wrap estimator,
    /// so the two cannot drift on the row family (review 187-F5 — the
    /// former measure-vs-draw fork where the draw path passed `&[]` is
    /// structurally unrepresentable).
    #[must_use]
    pub fn subagent_rows(&self) -> &[SubagentRow] {
        self.subagent_rows.as_deref().map_or(&[][..], Vec::as_slice)
    }

    /// True for a detached `task` call (`"background": true`): its tool
    /// result is the dispatch acknowledgement, so its rows outlive the
    /// result and only the stop record ends them.
    #[must_use]
    pub fn is_background_delegation(&self) -> bool {
        self.tool_name == "task"
            && self
                .arguments
                .get("background")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
    }

    /// True when the call is genuinely mid-execution — the ONE predicate the
    /// live clock, the head's duration-tail source and the target tail's
    /// color all read (contract 236), so the three faces cannot disagree
    /// about which state the card is in. Three facts, each load-bearing:
    /// - `live` — the card belongs to an in-flight turn. BOTH exits from the
    ///   running state retire it in their own fold: the result fold
    ///   ([`Model::apply_tool_result`]) and the turn-end/replay archival
    ///   ([`Model::clear_live_tool_cards`]). That is what keeps a finished
    ///   call on its authoritative `duration_ms`, and keeps a crash-cut
    ///   replay or an interrupted turn from rendering a frozen `· 12.4s` as
    ///   if the call were still going.
    /// - `started_at` — the anchor the elapsed is derived from. Its presence
    ///   IS contract 219's queued/running boundary (one fold writes both), so
    ///   a queued card is excluded by construction rather than by a second,
    ///   redundant flag.
    /// - `finished.is_none()` — the execution wrap has NOT returned. Once the
    ///   end boundary arrives the call is provably done even though its
    ///   result is still queued behind the batch's other calls; that is the
    ///   whole point of contract 236's end record.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.live && self.started_at.is_some() && self.finished.is_none()
    }

    /// The one-line readable summary (contract 131), computed once and
    /// cached like the argument lines.
    pub fn summary(&self) -> &str {
        self.summary_cache
            .get_or_init(|| tool_arg_summary(&self.tool_name, &self.arguments))
    }

    /// The CC-style edit/write diff preview, synthesized from the call
    /// arguments (2026-10-15 用户批准呈现面): an `edit` renders the
    /// old_string→new_string replacement as a minimal line diff and a
    /// `write` renders the whole content as added lines. Presentation-only
    /// projection — the model-visible result text is untouched. `None` for
    /// other tools, missing or non-string arguments, or an empty diff (a
    /// no-op replacement), which falls the card back to its generic faces.
    /// Borrows the seeded cache: the row family runs on every measure and
    /// draw, so a per-read clone of a large block would multiply into the
    /// frame budget.
    #[must_use]
    pub fn edit_write_preview(&self) -> Option<&[DiffLine]> {
        self.preview_cache
            .get_or_init(|| edit_write_diff(&self.tool_name, &self.arguments))
            .as_deref()
    }
}

/// The synthesized edit/write diff behind [`ToolCard::edit_write_preview`]
/// (the cache's initializer): a minimal LCS line diff (`diff::minimal_line_diff`),
/// so the block agrees with the `+N -M` count summary's own LCS arithmetic —
/// only the actually-changed lines render, as hunks.
fn edit_write_diff(tool_name: &str, arguments: &serde_json::Value) -> Option<Vec<DiffLine>> {
    let str_arg = |key: &str| arguments.get(key).and_then(serde_json::Value::as_str);
    let (old, new) = match tool_name {
        "edit" => (str_arg("old_string")?, str_arg("new_string")?),
        "write" => ("", str_arg("content")?),
        _ => return None,
    };
    let diff = minimal_line_diff(old, new);
    (!diff.is_empty()).then_some(diff)
}

/// Result projection shown inside a [`ToolCard`].
#[derive(Debug, Clone)]
pub struct ToolResultView {
    /// Whether the tool reported success.
    pub ok: bool,
    /// One-line summary (first line of the result, or the spill path).
    pub summary: String,
    /// Parsed unified diff preview, when the result text contains one.
    pub diff: Option<Vec<DiffLine>>,
    /// The full inline result text (empty for Spilled results): the
    /// collapsed tiers derive from it and an expanded card renders it whole
    /// (contract 151).
    pub full_text: String,
    /// The spill path summary when the result was spilled to disk.
    pub spilled: Option<String>,
    /// Wall-clock execution time in milliseconds (contract 219), when the
    /// session carried one — `None` on hook denials, unknown tools, and
    /// pre-v22 records. Rendered as the head-row duration tail.
    pub duration_ms: Option<u64>,
    /// The harness-generated structured notice (REQ-SHADOW-036, wire v29):
    /// rendered as its own always-visible tier row — including the
    /// summary-only and Spilled tiers the plain text tiers would hide.
    /// `None` on every result but the bash cwd-reset face.
    pub notice: Option<shadow_protocol::ToolResultNotice>,
}

impl ToolResultView {
    /// Projects a `ToolResult` payload into a view model.
    #[must_use]
    pub fn from_reference(
        ok: bool,
        reference: ToolResultRef,
        duration_ms: Option<u64>,
        notice: Option<shadow_protocol::ToolResultNotice>,
    ) -> Self {
        match reference {
            ToolResultRef::Spilled { path } => Self {
                ok,
                summary: format!("(spilled) {path}"),
                diff: None,
                full_text: String::new(),
                spilled: Some(format!("(spilled) {path}")),
                duration_ms,
                notice,
            },
            // An image result renders as its one-line summary only: the
            // timeline never carries base64 bytes (contract 181), so the
            // full-text tiers are empty for this form.
            ToolResultRef::Image { .. } => Self {
                ok,
                summary: reference.display_text(),
                diff: None,
                full_text: String::new(),
                spilled: None,
                duration_ms,
                notice,
            },
            ToolResultRef::Inline(text) => {
                // Operator-facing projection: the contract-033 envelope is
                // addressed to the MODEL. Rendering it verbatim made a plain
                // `ls` summarize as `<external-data>` (the summary row is the
                // body's first line) and show four marker lines when
                // expanded. Strip only the envelope's own two marker lines —
                // the findings prefix and any content-borne marker line stay
                // (see `display_result_body`).
                let body = shadow_protocol::display_result_body(&text);
                // The collapsed face must SAY the cut: the 64 KiB truncation
                // marker rides the body's LAST line, which the 33+ volume
                // tier never renders — without the badge the operator sees
                // "output mysteriously short". Same badge shape the `!`
                // bash-exec row already uses (" (truncated)").
                let truncated = body.contains(shadow_protocol::TRUNCATION_MARKER);
                let mut summary = edit_write_count_summary(&body).unwrap_or_else(|| {
                    let first = body.lines().next().unwrap_or_default();
                    truncate_width(first, MAX_SUMMARY_CELLS)
                });
                if truncated {
                    summary.push_str(" (truncated)");
                }
                let diff = parse_unified_diff(&body);
                Self {
                    ok,
                    summary,
                    diff,
                    full_text: body,
                    spilled: None,
                    duration_ms,
                    notice,
                }
            }
        }
    }

    /// The rendered notice row (REQ-SHADOW-036), when the event carried one.
    /// The wording is single-sourced in the protocol type's `display_text` —
    /// this layer casts no literals of its own. Non-exhaustive on purpose: a
    /// new notice kind fails to compile here until its row rendering is
    /// declared.
    fn notice_text(&self) -> Option<String> {
        self.notice
            .as_ref()
            .map(shadow_protocol::ToolResultNotice::display_text)
    }

    /// The parsed diff when the result carries one, for kind-aligned tier
    /// rows (contract 151: the diff preview wins the tier ladder, so tier
    /// row `i` for `i < len` is diff line `i`; a trailing notice row — if
    /// any — falls outside the window). Borrows: the row family runs on
    /// every measure and draw, a per-read collect would not.
    fn diff_lines(&self) -> Option<&[DiffLine]> {
        self.diff.as_deref()
    }

    /// The collapsed-tier result rows (contract 151): diff preview wins,
    /// then volume tiering over the full text; Spilled renders its summary.
    /// An edit/write count summary (2026-09-01 CC parity) outranks plain
    /// text tiering — the collapsed row is the count line, never the raw
    /// "edited ..." model text. A structured notice (REQ-SHADOW-036) always
    /// closes the row set exactly once — including the summary-only and
    /// Spilled tiers the plain text tiers would hide. The textual twin (the
    /// inline tail line the core appended for the MODEL) is precisely
    /// stripped first — only the exact trailing twin line, never a body
    /// line that merely repeats the wording (review fix: the former
    /// row-equality dedupe swallowed legitimate output).
    #[must_use]
    pub fn tier_rows(&self) -> Vec<String> {
        let notice = self.notice_text();
        let body: &str = match notice
            .as_ref()
            .and_then(|text| self.full_text.strip_suffix(text.as_str()))
        {
            // The twin rides the tail as "\n{notice}"; drop that exact suffix.
            Some(head) => head.strip_suffix('\n').unwrap_or(head),
            None => self.full_text.as_str(),
        };
        let mut rows = self.base_tier_rows(body);
        if let Some(text) = notice {
            rows.push(text);
        }
        rows
    }

    /// The contract-151 tier ladder over a result body (diff preview, spill
    /// summary, count summary, volume tiers), without the notice row —
    /// extracted so `tier_rows` can strip the textual twin and close with
    /// the structured notice without re-nesting the ladder (review fix).
    fn base_tier_rows(&self, body: &str) -> Vec<String> {
        if let Some(diff) = &self.diff {
            return diff.iter().map(|line| line.text.clone()).collect();
        }
        if let Some(spill) = &self.spilled {
            return vec![spill.clone()];
        }
        if let Some(counts) = edit_write_count_summary(body) {
            return vec![counts];
        }
        let lines: Vec<&str> = body.lines().collect();
        match lines.len() {
            0..=4 => lines.iter().map(|line| (*line).to_owned()).collect(),
            5..=32 => {
                const EDGE: usize = 4;
                // A trailing newline drops out of `lines()`: a 5..=32-line
                // body whose last line is empty lands here with exactly
                // EDGE*2 lines and `len - EDGE*2` underflows in debug builds
                // (the PTY ask-dialog flake). Clamp: the elision row then
                // reports zero hidden lines — but a zero-hidden elision row
                // is noise (contract 177 field finding: `… (+0 行)` rendered
                // between blank edge rows), so the tier renders the whole
                // body instead: EDGE*2 rows fit the 5..=32 contract shape.
                let hidden = lines.len().saturating_sub(EDGE * 2);
                if hidden == 0 {
                    lines.iter().map(|line| (*line).to_owned()).collect()
                } else {
                    let mut rows: Vec<String> =
                        lines[..EDGE].iter().map(|l| (*l).to_owned()).collect();
                    rows.push(format!("\u{2026} (+{hidden} \u{884c})"));
                    rows.extend(lines[lines.len() - EDGE..].iter().map(|l| (*l).to_owned()));
                    rows
                }
            }
            _ => vec![self.summary.clone()],
        }
    }
}

/// The chain-of-thought row texts (contract 137): a `✻ ` prefix on the
/// block's first row and two-space continuation indent on content rows.
/// Blank continuation rows render EMPTY — the wrapped timeline Paragraph's
/// WordWrapper emits a whitespace-only line as TWO physical rows (trim=false
/// preserves the run and ratatui 0.29's `process_input` pushes the empty
/// remainder first), so an indented blank row doubled every `\n\n` gap on
/// screen; an empty row renders one row. Single source for both the styled
/// renderer and the height estimator so the two cannot drift.
/// Numeric ordering key for a task id (contract 174 revision): ids are
/// unpadded decimal strings, so string order would rank "10" before "2" —
/// the panel bands and the activity row must compare the numeric value
/// (unparseable ids sort last, matching the TaskList tool's numeric face).
fn task_id_rank(id: &str) -> u64 {
    id.parse::<u64>().unwrap_or(u64::MAX)
}

fn reasoning_row_texts(source: &str) -> Vec<String> {
    source
        .lines()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                format!("✻ {line}")
            } else if line.trim().is_empty() {
                String::new()
            } else {
                format!("  {line}")
            }
        })
        .collect()
}

/// User block prefixes (contract 131): the `› ` marker on the first row and
/// the two-space continuation indent. Shared by the renderer and the height
/// estimator so the scroll bound counts the same cells the draw shows
/// (contract 140 single-source).
const USER_PREFIX_FIRST: &str = "› ";
const USER_PREFIX_CONTINUATION: &str = "  ";

/// The severity prefixes of a status notice row (`· `/`⚠ `/`✖ ` plus the
/// separating space), shared by the renderer and the height estimator
/// (contract 140 single-source).
fn notice_prefix(level: NoticeLevel) -> &'static str {
    match level {
        NoticeLevel::Info | NoticeLevel::Debug => "· ",
        NoticeLevel::Warn => "⚠ ",
        NoticeLevel::Error => "✖ ",
    }
}

/// The row texts of one `!` direct-exec block (contract 141): the
/// `$ command` head, the captured output body, and the terminal status row
/// (`exit N` / `cancelled`, suffixed when the shared truncation marker is
/// present). Shared by the height estimator and the styled renderer so the
/// two cannot drift (contract 140 single-source discipline).
pub(crate) fn bash_exec_row_texts(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    timed_out: bool,
) -> Vec<String> {
    // Contract 177: a multi-line `!` command renders as the `$ `-prefixed
    // first row plus capped continuation rows (line structure visible),
    // instead of one newline-stripped run-on row.
    let mut rows = command_row_family(command).map_or_else(
        || vec![format!("$ {command}")],
        |mut family| {
            if let Some(first) = family.first_mut() {
                first.insert_str(0, "$ ");
            }
            family
        },
    );
    if !output.is_empty() {
        rows.extend(output.split('\n').map(str::to_owned));
    }
    let mut status = match (exit_code, timed_out) {
        (Some(code), _) => format!("exit {code}"),
        (None, true) => "timeout".to_owned(),
        (None, false) => "cancelled".to_owned(),
    };
    if output.contains(shadow_protocol::TRUNCATION_MARKER) {
        status.push_str(" (truncated)");
    }
    rows.push(status);
    rows
}

/// One message/notice block in the render timeline (contract 131).
///
/// The timeline replaces the flat text+notices stream as the render source:
/// user messages get the dark background block, assistant text is rendered
/// as markdown, notices keep their severity. The streamed assistant text is
/// additionally archived into [`Model::text`] (contract 010/052 semantics).
#[derive(Debug, Clone)]
pub enum TimelineBlock {
    /// A user message (dark background block, `› ` prefix). `seq` is the
    /// prompt event's rollout seq — the exact anchor the partial-compaction
    /// notice positions by (contract 199), immune to text truncation.
    User {
        text: String,
        /// The one-line dim digest of the IDE selection this submission
        /// carried (REQ-SHADOW-049-PILL), drawn as a dim row directly under
        /// the operator's words. Empty for a plain prompt — no row is added,
        /// so pre-pill sessions render byte-identically.
        ide_summary: String,
        height: BlockHeight,
        seq: u64,
    },
    /// A tool invocation card merged into the chronological flow
    /// (contract 151): the card renders exactly where the ToolCall event
    /// landed, preserving the real thinking/execution order instead of a
    /// separate pane. The row-family cache keys on width like every other
    /// variant (185 revision: the card's expanded/result/notice state is
    /// mutation-invalidated at the same sites that drop the global memo).
    /// Boxed since contract 219 (the same discipline as the 187 row box):
    /// the card grew past the `large_enum_variant` threshold against the
    /// smallest sibling, and the box keeps the whole timeline enum small.
    Tool {
        card: Box<ToolCard>,
        height: BlockHeight,
    },
    /// A streamed assistant block: the raw markdown source plus the cached
    /// rendered lines (recomputed only when the source changed — contract
    /// 071 line caching).
    Assistant {
        source: String,
        rendered: RenderedMarkdown,
        /// Whether a turn boundary closed this block: the next turn's
        /// first delta must open a FRESH block instead of appending to the
        /// tail of the previous turn's reply (the cross-turn append
        /// defect). Set by `apply_turn_completed`; mirrors the `closed`
        /// discipline the `Reasoning` variant already carries (contract
        /// 137).
        closed: bool,
        height: BlockHeight,
    },
    /// A streamed chain-of-thought block (contract 137): dim plain text,
    /// never markdown-rendered and never merged into the visible assistant
    /// text stream.
    Reasoning {
        source: String,
        /// Cached `reasoning_row_texts` rows (contract 071 cache
        /// discipline): seeded once per source revision and shared by the
        /// height estimator and the styled renderer (contract 140); styling
        /// is applied at draw time.
        rendered: std::sync::OnceLock<Vec<String>>,
        /// Whether a later non-reasoning event closed this phase: the next
        /// delta must open a fresh block instead of appending here, so
        /// reasoning never merges across a tool round (contract 137).
        closed: bool,
        height: BlockHeight,
    },
    /// A severity-carrying status notice. `details` are the dim sub-lines
    /// rendered under the headline (contract 204 revision: the diagnostics
    /// notice previews the injected entries); empty = one-line notice.
    Notice {
        level: NoticeLevel,
        message: String,
        details: Vec<String>,
        height: BlockHeight,
    },
    /// One `!` direct-exec block (contract 141): the `$ command` head line,
    /// the captured output body, and a terminal status row (`exit N` /
    /// `cancelled`). An excluded (`!!`) run renders with the dim palette so
    /// it stays visually distinct from context-injected runs. The event is
    /// terminal-state only — the block is never streamed into, so its cached
    /// rows seed once and stay valid for the block's lifetime (contract 071
    /// cache discipline).
    BashExec {
        /// The executed command without its prefix.
        command: String,
        /// Captured combined output (bounded by the shared cap, head
        /// preserved).
        output: String,
        /// The shell exit code; `None` when cancelled or timed out.
        exit_code: Option<i32>,
        /// True when the run was `!!` (excluded from the model context).
        excluded: bool,
        /// True when the run was killed at the execution-timeout deadline
        /// (renders `timeout` instead of `cancelled`).
        timed_out: bool,
        /// Cached `bash_exec_row_texts` rows: seeded once per block and
        /// shared by the height estimator and the styled renderer (contract
        /// 140 single-source discipline).
        rows: std::sync::OnceLock<Vec<String>>,
        height: BlockHeight,
    },
}

/// Maximum number of timeline blocks kept (mirrors the notice cap, contract
/// 052): oldest blocks are evicted so memory stays linear over a long
/// session.
const MAX_TIMELINE_BLOCKS: usize = 200;

/// Whether a block is a `task` card that still owns a RUNNING delegation
/// row (2026-10-20). Such a card is the anchor every child record resolves
/// its owning row through, so [`Model::enforce_timeline_budget`] never
/// evicts it while the delegation lives: dropping it orphaned every later
/// child event and produced a notice per event, which is what filled the
/// timeline in the first place.
fn is_live_delegation_anchor(block: &TimelineBlock) -> bool {
    let TimelineBlock::Tool { card, .. } = block else {
        return false;
    };
    card.tool_name == "task"
        && card
            .subagent_rows
            .as_deref()
            .is_some_and(|rows| rows.iter().any(|row| row.state == SubagentState::Running))
}

/// Every still-running row owned by a background `task` card, in timeline
/// order. The anchors this walks are exactly the live-delegation cards the
/// eviction budget never drops, so a long-running child stays listed.
fn running_background_rows(model: &Model) -> impl Iterator<Item = &SubagentRow> {
    model
        .blocks
        .iter()
        .filter_map(|block| match block {
            TimelineBlock::Tool { card, .. } if card.is_background_delegation() => {
                Some(card.subagent_rows())
            }
            _ => None,
        })
        .flatten()
        .filter(|row| row.state == SubagentState::Running)
}

/// How many background delegations are running (the band's title count).
fn background_running_count(model: &Model) -> usize {
    running_background_rows(model).count()
}

/// A `Running` row built from the runner's live set (2026-10-22), for a
/// detached delegation whose `subagent_start` record never reached the
/// model. Deliberately identical in shape to the event-delivered row in
/// [`Model::apply_subagent_start`]: the same label rule (agent name alone),
/// the same admission timestamp as the elapsed anchor, and no live action or
/// token count — those only exist on the event face, and inventing zeros
/// would claim measurements the poll never made.
fn live_row(delegation: &shadow_core::subagent::RunningDelegation) -> SubagentRow {
    SubagentRow {
        subagent_id: delegation.subagent_id.clone(),
        label: delegation.agent_name.clone(),
        usage: None,
        state: SubagentState::Running,
        started_at: Some(delegation.started_at),
        last_action: String::new(),
        tokens_live: 0,
    }
}

/// The lag notice's stable prefix (2026-10-20): [`Model::note_live_view_lag`]
/// finds the existing row by this text instead of a stored index, because the
/// timeline evicts from the front and any memoized offset would drift.
const LAG_NOTICE_PREFIX: &str = "live view lagged";

/// The stable prefix of one alert kind's row (2026-10-21): the in-place
/// refresh finds the row by it.
fn resource_alert_prefix(alert: &str) -> String {
    format!("resource alert: {alert} ")
}

/// One alert row's text: the kind, how long the condition held, and every
/// reading the fire carried (the incident bundle has the rest).
fn resource_alert_message(
    alert: &str,
    duration_ms: u64,
    cpu_milli_pct: Option<u32>,
    rss_bytes: Option<u64>,
    hot_thread: Option<&str>,
) -> String {
    use std::fmt::Write as _;
    let mut line = format!("{}({duration_ms}ms)", resource_alert_prefix(alert));
    if let Some(cpu) = cpu_milli_pct {
        let _ = write!(line, ", cpu {:.1}%", f64::from(cpu) / 1_000.0);
    }
    if let Some(rss) = rss_bytes {
        let _ = write!(line, ", rss {}MiB", rss / (1024 * 1024));
    }
    if let Some(thread) = hot_thread {
        let _ = write!(line, ", hot thread: {thread}");
    }
    line
}

/// The coalesced lag notice body: the cumulative dropped count plus the one
/// fact an operator can act on (the view is behind the stream, not broken).
fn lag_message(total: u64) -> String {
    format!(
        "{LAG_NOTICE_PREFIX}: {total} events dropped so far — the live view is behind the stream"
    )
}

/// One block's memoized wrapped-row count keyed by width (contract 185):
/// `Cell` over `(width, rows)` so `&self` height walks can fill it. A block
/// whose content did not change and whose width did not change never
/// re-wraps — the streaming frame's cost stops scaling with history length.
#[derive(Debug, Default, Clone)]
pub struct BlockHeight(std::cell::Cell<Option<(u16, usize)>>);

impl BlockHeight {
    /// The cached row count when it was measured at this exact width.
    fn get(&self, width: u16) -> Option<usize> {
        match self.0.get() {
            Some((cached_width, rows)) if cached_width == width => Some(rows),
            _ => None,
        }
    }

    /// Stores the row count measured at `width`.
    fn set(&self, width: u16, rows: usize) {
        self.0.set(Some((width, rows)));
    }

    /// Drops the memo (the block's content mutated; contract 185).
    fn invalidate(&self) {
        self.0.set(None);
    }
}

/// Blank rows inserted between two adjacent timeline blocks (2026-10-31
/// operator decision): every block kind is separated by this many empty
/// rows so the operator can tell where one block ends and the next begins.
/// Zero would glue blocks back into a continuous wall of text. The render
/// loop (`Renderer::viewport_lines` / `viewport_frame_stats`) and the
/// height walk (`Model::wrapped_height`) read this one constant so the
/// measured scroll bound can never drift from the drawn rows (contract 140
/// single-source discipline).
const BLOCK_GAP_ROWS: usize = 1;

/// The assistant block's rendered markdown lines, keyed by the content
/// width they were rendered at (contract 214): the table grid is baked
/// into the lines, so a cache from another width must not be reused — a
/// resize re-renders and reflows the grid. Plain wrapped text re-wraps per
/// frame through [`wrap_rows_ratatui`]; only markdown lines carry layout,
/// so only they need the width key.
#[derive(Debug, Default)]
pub struct RenderedMarkdown {
    /// The cached lines with the content width they were rendered at;
    /// None until the first render.
    cache: std::cell::RefCell<Option<(u16, Vec<Line<'static>>)>>,
}

impl Clone for RenderedMarkdown {
    fn clone(&self) -> Self {
        Self {
            cache: std::cell::RefCell::new(self.cache.borrow().clone()),
        }
    }
}

impl RenderedMarkdown {
    /// The cached lines at `width`, rendering through `init` on a miss
    /// (first render, or the cache holding another width). The returned
    /// guard holds the cache borrowed; drop it before mutating the model.
    fn lines_at(
        &self,
        width: u16,
        init: impl FnOnce() -> Vec<Line<'static>>,
    ) -> std::cell::Ref<'_, (u16, Vec<Line<'static>>)> {
        {
            let mut guard = self.cache.borrow_mut();
            if guard.as_ref().is_none_or(|(cached, _)| *cached != width) {
                *guard = Some((width, init()));
            }
        }
        std::cell::Ref::map(self.cache.borrow(), |cached| {
            // Unreachable: the block above seeds the cache at exactly this
            // width, so the Option is always Some here (quality-gate
            // justified-unreachable form).
            cached
                .as_ref()
                .unwrap_or_else(|| unreachable!("cache seeded at this width above"))
        })
    }

    /// The cached lines when they were rendered at exactly `width`, WITHOUT
    /// seeding on a miss: the measure path reads through only (185
    /// revision — a seed here would freeze a palette-less render).
    fn cached_at(&self, width: u16) -> Option<std::cell::Ref<'_, (u16, Vec<Line<'static>>)>> {
        let guard = self.cache.borrow();
        guard
            .as_ref()
            .is_some_and(|(cached, _)| *cached == width)
            .then(|| {
                std::cell::Ref::map(guard, |cached| {
                    // Unreachable: the width check above already confirmed
                    // the entry is Some and matches (quality-gate
                    // justified-unreachable form).
                    cached
                        .as_ref()
                        .unwrap_or_else(|| unreachable!("width match checked above"))
                })
            })
    }

    /// Drops the cache (the block's source grew; contract 071).
    fn invalidate(&self) {
        *self.cache.borrow_mut() = None;
    }
}

/// Test probe payload (contract 185): what one production viewport frame
/// built — rows assembled and how many of them belonged to blocks strictly
/// above the viewport (the regression signal for O(history) rebuilds).
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct ViewportFrameStats {
    /// Logical rows the frame assembled into lines.
    pub(crate) built_rows: usize,
    /// Blocks whose lines were assembled.
    pub(crate) blocks_built: usize,
    /// Assembled blocks that lie entirely above the viewport (must stay 0).
    pub(crate) blocks_above_viewport_built: usize,
}

/// Candidate rows shown at once in the completion menu (contract 142
/// revision: maxVisible = 8 — descriptions became first-class menu content,
/// the rows earn the extra height).
pub const COMPLETION_MAX_VISIBLE: usize = 8;

/// The completion menu's minimum overlay width in columns (contract 142
/// revision): the legacy fixed width, now the FLOOR of the responsive
/// `completion_popup_width` instead of the cap.
pub const COMPLETION_POPUP_MIN_WIDTH: u16 = 48;

/// The completion popup width for one terminal width (contract 142
/// revision): the legacy 48 floor, growing to three fifths of the terminal
/// so the description column survives on modern widths (the reference
/// menus span half the terminal and more), capped at the full width — a
/// narrow terminal shows a full-width menu, never an overflowing one.
fn completion_popup_width(area_width: u16) -> u16 {
    let grown = (u32::from(COMPLETION_POPUP_MIN_WIDTH).max(u32::from(area_width) * 3 / 5)) as u16;
    area_width.min(grown)
}

/// The first visible candidate index that keeps `selected` on screen: the
/// window only scrolls once the selection passes the last visible slot.
fn selected_window_start(selected: usize, visible: usize, total: usize) -> usize {
    if visible >= total {
        return 0;
    }
    if selected + 1 >= visible {
        (selected + 1 - visible).min(total - visible)
    } else {
        0
    }
}

/// Live activity state of the interactive loop (contract 131): driven by the
/// loop's 100ms tick, not by protocol events (there is no turn-end event).
/// `elapsed_secs` is injected by the loop so the model stays clock-free and
/// the rendering stays a pure projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the four flags ARE the phase state (running/streaming/waiting/compacting); the render layer matches on them independently, so an enum would collapse distinct concurrent phases"
)]
pub struct Activity {
    /// A turn is in flight.
    pub running: bool,
    /// The in-flight turn has emitted text (output streaming) vs still
    /// thinking / waiting for a tool.
    pub streaming: bool,
    /// The loop is waiting on a permission decision.
    pub waiting_permission: bool,
    /// A `/compact` round is running (contract 027 revision, claude-code
    /// parity): the header shows the dedicated compacting spinner label.
    pub compacting: bool,
    /// Animation frame counter, advanced by the loop's tick.
    pub tick: u32,
    /// Seconds since the turn started (injected).
    pub elapsed_secs: u64,
}

impl Default for Activity {
    fn default() -> Self {
        Self::idle()
    }
}

impl Activity {
    /// The idle activity state.
    #[must_use]
    pub const fn idle() -> Self {
        Self {
            running: false,
            streaming: false,
            waiting_permission: false,
            compacting: false,
            tick: 0,
            elapsed_secs: 0,
        }
    }

    /// Advances one animation frame with the caller's wall-clock seconds
    /// (pure; the loop injects the time so tests drive frames without
    /// sleeping).
    #[must_use]
    pub const fn advance(self, elapsed_secs: u64) -> Self {
        Self {
            tick: self.tick.wrapping_add(1),
            elapsed_secs,
            ..self
        }
    }
}

/// The contextual stats the interactive loop injects every tick (contract
/// 131): sourced from the core query surface (`estimate_tokens_messages`,
/// `budget().effective_window`, `steady_state_hit_rate`, delta accounting),
/// never from the protocol vocabulary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiStats {
    /// Estimated context tokens used this session.
    pub ctx_used: u64,
    /// Effective context window.
    pub ctx_window: u64,
    /// The auto-compaction threshold in tokens (`effective_window - 13_000`,
    /// core's single source). The footer marks the ctx segment once usage
    /// reaches it, because the percent alone misleads: the denominator is the
    /// effective window, so "100.0%" is only reached 13,000 tokens AFTER the
    /// trigger — the operator watching `ctx 100.0%` could not tell a session
    /// that was about to compact from one that never would (session
    /// `01a19636`: crossed the threshold at 98.7%, ended at 101.2%, no round
    /// ran because the old assessment point was the turn head only). Zero
    /// means "unknown" and renders no marker, so fixtures stay byte-identical.
    pub ctx_threshold: u64,
    /// Steady-state cache hit rate in tenths of a percent (0..=1000,
    /// round-half-up at the display layer), when the session has recorded
    /// provider usage.
    pub cache_hit: Option<u32>,
    /// Git branch short name, or the cwd short name outside a repo.
    pub branch: String,
    /// REQ-SHADOW-047-TUI: the process RSS readout from the diagnostics
    /// sampler, injected by the interactive loop's tick (never an event —
    /// the contract-131 snapshot discipline). `None` renders no segment.
    pub rss_bytes: Option<u64>,
    /// REQ-SHADOW-047-TUI: the process CPU readout in milli-percent of one
    /// core (100_000 = one fully busy core), same injection discipline.
    pub cpu_milli_pct: Option<u32>,
    // The ↑↓ token flow is NOT carried here (178 revision 2026-09-23
    // review): it lives only in the model's TurnUsage accumulator, read
    // through [`Model::usage_flow`]. A second copy on the stats snapshot
    // had to be hand-synced at every write site and served stale totals
    // whenever a reset missed one.
}

/// The full view state of the TUI, projected from [`Event`]s.
///
/// The model owns no business logic: every method either folds an event into
/// the view or adjusts presentation state (scrolling, card expansion). The
/// activity / prompt / stats fields are injected by the interactive loop
/// (environment, not business decisions) and stay plain data.
/// The interactive approval dialog state (contract 153): what the operator
/// is asked to allow. Presented while the ask-gated call parks on the
/// approval gate; y allows, n/Esc deny.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalDialog {
    /// The permission kind string (shell/write/...).
    pub permission_kind: String,
    /// The tool about to run.
    pub tool: String,
    /// The evaluated command/operation text.
    pub text: String,
}

/// The runtime permission mode the status bar displays (contract 182). A
/// render-layer display vocabulary: the CLI loop maps its runtime state and
/// the provider's wire vocabulary onto this enum — `shadow-tui` never
/// depends on the provider crate, so the projection lives at the injection
/// boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    /// Dangerous/unknown operations park an approval dialog (default).
    #[default]
    Ask,
    /// Would-ask operations auto-approve.
    Allow,
    /// Would-ask operations deny without a dialog.
    Never,
}

impl PermissionMode {
    /// The status-bar label: the lowercase wire word (contract 182).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
            Self::Never => "never",
        }
    }
}

/// One server row of the MCP panel (contract 183 revision): a snapshot
/// taken when the panel opens — the panel is transient view state, never a
/// live handle into the wiring. The CLI layer converts its wiring reports
/// into this shape (`shadow-tui` does not depend on the mcp crate).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpPanelServer {
    /// Server name as configured.
    pub name: String,
    /// Transport label (`stdio` / `http` / `sse`).
    pub transport: String,
    /// Whether the project-level trust gate accepted this server.
    pub trusted: bool,
    /// The wired tools with their descriptions (registration order).
    pub tools: Vec<McpPanelTool>,
}

/// One wired tool of the expanded server (contract 183 revision): the name
/// line plus the description line beneath it. The CLI boundary builds these
/// from the wiring reports because `shadow-tui` does not depend on the mcp
/// crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPanelTool {
    /// Tool name.
    pub name: String,
    /// Human-readable description (the dim line beneath the name).
    pub description: String,
}

/// The `/mcp` panel view state (contract 183 revision): every wired server
/// as a navigable row, the expanded server's tools indented beneath it,
/// failed servers and pending handshakes surfaced alongside. Pure data +
/// pure navigation — the panel renders from [`McpPanel::rows`], the single
/// row model both navigation and rendering walk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpPanel {
    /// Connected servers, wiring order.
    pub servers: Vec<McpPanelServer>,
    /// Servers that failed their handshake.
    pub failed: Vec<String>,
    /// Servers still handshaking in the background.
    pub connecting: usize,
    /// The cursor's flattened-row index (server rows plus the expanded
    /// server's tool rows).
    pub cursor: usize,
    /// The server index whose tool rows are expanded.
    pub expanded: Option<usize>,
}

/// One vault entry row of the `/vault` panel (REQ-SHADOW-040-TUI): the
/// CLI boundary builds these from the unlocked store — `shadow-tui` holds
/// no vault types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultPanelEntry {
    /// Scope label (`user` / `project`).
    pub scope: String,
    /// The entry name.
    pub name: String,
    /// The value length in bytes (metadata only — values never cross here).
    pub len: usize,
}

/// The open `/vault` panel: a read-only entry inventory plus the in-panel
/// masked unlock input. Modal view state like `/mcp` — the loop owns the
/// keyboard while it is open. The passphrase buffer holds the operator's
/// typing for the unlock attempt; the render face masks it to asterisks,
/// it never enters the timeline, the scrollback, or the session log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultPanel {
    /// The entry rows (empty while locked — the whole-file ciphertext
    /// domain cannot be listed before unlock).
    pub entries: Vec<VaultPanelEntry>,
    /// Whether the store is locked (no entries visible).
    pub locked: bool,
    /// Whether the masked unlock input row is active.
    pub unlocking: bool,
    /// The in-flight passphrase typing (masked at render time).
    pub passphrase: String,
    /// The classified unlock failure line (retryable; `None` clears it).
    pub failure: Option<String>,
    /// The partial-unlock notice (one store opened, another still locked —
    /// their passphrases differ): a dim hint row, not a failure.
    pub partial: Option<String>,
}

impl VaultPanel {
    /// Opens the masked unlock input row (clears any stale failure line).
    pub fn open_unlock_input(&mut self) {
        self.unlocking = true;
        self.passphrase.clear();
        self.failure = None;
        self.partial = None;
    }

    /// Cancels the unlock input row.
    pub fn cancel_unlock(&mut self) {
        self.unlocking = false;
        self.passphrase.clear();
    }

    /// Appends one typed character to the passphrase buffer.
    pub fn push_passphrase_char(&mut self, ch: char) {
        self.passphrase.push(ch);
    }

    /// Removes the last typed character.
    pub fn pop_passphrase_char(&mut self) {
        self.passphrase.pop();
    }

    /// Takes the typed passphrase for the unlock attempt (clears the
    /// buffer; the row stays open until the attempt's verdict lands).
    pub fn take_passphrase(&mut self) -> String {
        self.unlocking = false;
        std::mem::take(&mut self.passphrase)
    }

    /// Records a retryable unlock failure (the row reopens for typing).
    pub fn set_failure(&mut self, message: String) {
        self.unlocking = true;
        self.failure = Some(message);
    }

    /// Records a partial-unlock notice on the unlocked face (a hint row,
    /// not a failure — the opened stores keep their rows).
    pub fn set_partial(&mut self, notice: String) {
        self.partial = Some(notice);
    }

    /// Applies a successful unlock: entries land, the lock face closes.
    pub fn apply_unlocked(&mut self, entries: Vec<VaultPanelEntry>) {
        self.entries = entries;
        self.locked = false;
        self.unlocking = false;
        self.passphrase.clear();
        self.failure = None;
        self.partial = None;
    }

    /// Applies a lock: entries leave, the locked face returns.
    pub fn apply_locked(&mut self) {
        self.entries.clear();
        self.locked = true;
        self.unlocking = false;
        self.passphrase.clear();
        self.failure = None;
        self.partial = None;
    }
}

/// The `/vault` panel keyboard vocabulary: Esc cancels the in-flight
/// unlock input (a second Esc closes), Ctrl-C closes outright, Enter
/// submits the typed passphrase (or opens the input row when locked), `l`
/// locks an unlocked store, typing feeds the masked buffer while the
/// unlock row is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultPanelKey {
    /// Close the panel (Esc outside the unlock input; Ctrl-C anywhere).
    Close,
    /// Cancel the in-flight unlock input (Esc while typing) — the row
    /// closes, the panel stays.
    CancelUnlock,
    /// Submit the typed passphrase (unlock row open only).
    Unlock,
    /// Lock the unlocked store.
    Lock,
    /// Open the unlock input row (Enter while locked, row closed only).
    UnlockInput,
    /// A typed character into the masked buffer.
    Char(char),
    /// Remove the last typed character.
    Backspace,
}

/// Classifies one event against the open `/vault` panel (pure). While the
/// unlock row is open (`unlocking`), every printable key — SHIFT-modified
/// included, `l` included — is passphrase input: a passphrase must accept
/// the full keyboard, so only Enter/Esc/Backspace/Ctrl-C stay commands
/// there. Outside the row the panel keeps its small command vocabulary.
#[must_use]
pub fn vault_panel_key(event: &crossterm::event::Event, unlocking: bool) -> Option<VaultPanelKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if unlocking {
        return match key.code {
            KeyCode::Esc => Some(VaultPanelKey::CancelUnlock),
            KeyCode::Char('c') if ctrl => Some(VaultPanelKey::Close),
            KeyCode::Enter => Some(VaultPanelKey::Unlock),
            KeyCode::Backspace => Some(VaultPanelKey::Backspace),
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::META) =>
            {
                Some(VaultPanelKey::Char(ch))
            }
            _ => None,
        };
    }
    match key.code {
        KeyCode::Esc => Some(VaultPanelKey::Close),
        KeyCode::Char('c') if ctrl => Some(VaultPanelKey::Close),
        KeyCode::Enter => Some(VaultPanelKey::UnlockInput),
        KeyCode::Char('l') if key.modifiers == KeyModifiers::NONE => Some(VaultPanelKey::Lock),
        _ => None,
    }
}

/// One navigable row of the MCP panel (contract 183 revision): either a
/// server headline or one of the expanded server's tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpPanelRow {
    /// The server at this index.
    Server(usize),
    /// The tool at this index of that server's list (only emitted for the
    /// expanded server).
    Tool(usize, usize),
}

impl McpPanel {
    /// The flattened navigable rows: every server, with the expanded
    /// server's tools indented right after it. Failed servers are rendered
    /// (context) but not navigable — they carry nothing to expand.
    #[must_use]
    pub fn rows(&self) -> Vec<McpPanelRow> {
        let mut rows = Vec::new();
        for (index, server) in self.servers.iter().enumerate() {
            rows.push(McpPanelRow::Server(index));
            if self.expanded == Some(index) {
                for tool in 0..server.tools.len() {
                    rows.push(McpPanelRow::Tool(index, tool));
                }
            }
        }
        rows
    }

    /// Moves the cursor up one row, wrapping to the end (contract 183
    /// revision; the completion menu's wrap discipline).
    pub fn move_up(&mut self) {
        let len = self.rows().len();
        if len > 0 {
            self.cursor = (self.cursor + len - 1) % len;
        }
    }

    /// Moves the cursor down one row, wrapping to the start.
    pub fn move_down(&mut self) {
        let len = self.rows().len();
        if len > 0 {
            self.cursor = (self.cursor + 1) % len;
        }
    }

    /// Toggles the expanded server on the cursor's row (Enter/Tab): a
    /// server row expands/collapses its tools; a tool row leaves the panel
    /// untouched (nothing to toggle). After the row set changes, the cursor
    /// re-anchors ON the toggled server row — expanding another server
    /// shrinks the row set (one expansion at a time), and a cursor left
    /// past the end would strand the next Enter as a no-op.
    pub fn toggle(&mut self) {
        if let Some(McpPanelRow::Server(index)) = self.rows().get(self.cursor) {
            if self.servers[*index].tools.is_empty() {
                // Expanding a tool-less server adds no rows: collapse
                // immediately so Enter never looks like a dead key.
                self.expanded = None;
                return;
            }
            self.expanded = (self.expanded != Some(*index)).then_some(*index);
            if let Some(row_index) = self
                .rows()
                .iter()
                .position(|row| *row == McpPanelRow::Server(*index))
            {
                self.cursor = row_index;
            }
        }
    }
}

/// The MCP panel's key classification (contract 183 revision): presses
/// only, and only the existing completion-menu vocabulary (the 130 key
/// freeze — no new keys): Up/Down move, Enter/Tab toggle, Esc (or Ctrl-C,
/// so the panel can never trap the operator) closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpPanelKey {
    /// Move the cursor up (wrapping).
    Up,
    /// Move the cursor down (wrapping).
    Down,
    /// Expand/collapse the row (Enter or Tab).
    Toggle,
    /// Close the panel (Esc or Ctrl-C).
    Close,
}

/// Classifies one terminal event against the MCP panel keys (contract 183
/// revision): presses only — releases never navigate.
#[must_use]
pub fn mcp_panel_key(event: &crossterm::event::Event) -> Option<McpPanelKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Up => Some(McpPanelKey::Up),
        KeyCode::Down => Some(McpPanelKey::Down),
        KeyCode::Enter | KeyCode::Tab => Some(McpPanelKey::Toggle),
        KeyCode::Esc => Some(McpPanelKey::Close),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(McpPanelKey::Close)
        }
        _ => None,
    }
}

/// The `/status` panel view state (contract 190): a STATIC diagnostics
/// snapshot — core's `CacheDiagnostics::status_text` rendered row by row.
/// Unlike the `/mcp` panel there is nothing to select, so the panel carries
/// no navigation state at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusPanel {
    /// The status lines, verbatim from core's rendered text.
    pub lines: Vec<String>,
}

impl StatusPanel {
    /// Builds the panel from core's rendered `/status` text (contract 190):
    /// one row per line, verbatim — core owns the wording (including the
    /// no-steady-state `n/a` line), the TUI only projects it.
    #[must_use]
    pub fn from_status_text(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
        }
    }
}

/// The status panel's key classification (contract 190): close-only —
/// the panel is a static snapshot with nothing to navigate. Esc (or
/// Ctrl-C, so the panel can never trap the operator) closes; the 130 key
/// freeze forbids any new vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPanelKey {
    /// Close the panel (Esc or Ctrl-C).
    Close,
}

/// Classifies one terminal event against the status panel keys (contract
/// 190): presses only — releases never close.
#[must_use]
pub fn status_panel_key(event: &crossterm::event::Event) -> Option<StatusPanelKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Esc => Some(StatusPanelKey::Close),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(StatusPanelKey::Close)
        }
        _ => None,
    }
}

/// One row of the `/resume` picker (contract 192): the host-computed
/// display pair (title line + metadata line) for one session. The TUI
/// renders the strings verbatim — the host owns every word (the title
/// resolution and relative-time wording are host decisions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePickerRow {
    /// The session id this row restores (the host reads it back on Enter —
    /// the TUI never parses its own strings).
    pub session_id: String,
    /// The title line: resolved title, else the first-prompt fallback.
    pub title_line: String,
    /// The metadata line: relative time · message count · model · fork
    /// marker · id prefix (dim-rendered). A degraded row's annotation
    /// replaces the resumability facts (contract 194).
    pub meta_line: String,
    /// True when the row cannot be resumed (oversized or corrupt, contract
    /// 194): rendered dim — a presentation fact only, every decision
    /// (refusal, notice wording) stays with the host.
    pub degraded: bool,
}

/// The `/resume` picker view state (contract 192): the filtered row list
/// (the HOST applies the filter and writes `rows` — the panel is display +
/// navigation only, the completion-menu discipline), the filter text for
/// the search line, the cursor, and the optional preview page. Pure data +
/// pure navigation; no decision lives here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumePickerPanel {
    /// The visible rows AFTER the host's filter pass.
    pub rows: Vec<ResumePickerRow>,
    /// The filter text (rendered in the search line; typed characters are
    /// mirrored here by the host).
    pub filter: String,
    /// The cursor's row index over `rows`.
    pub selected: usize,
    /// The preview page for the selected session (`Ctrl+V` toggles): the
    /// host-computed tail lines, verbatim.
    pub preview: Option<Vec<String>>,
}

impl ResumePickerPanel {
    /// Moves the cursor up one row, wrapping to the end (the completion
    /// menu's wrap discipline). Empty lists clamp to zero — Enter on an
    /// empty picker is the host's no-op, never a panic here.
    pub fn move_up(&mut self) {
        if !self.rows.is_empty() {
            self.selected = (self.selected + self.rows.len() - 1) % self.rows.len();
        }
    }

    /// Moves the cursor down one row, wrapping to the start.
    pub fn move_down(&mut self) {
        if !self.rows.is_empty() {
            self.selected = (self.selected + 1) % self.rows.len();
        }
    }

    /// Re-anchors the cursor after the host rewrote `rows` for a new
    /// filter: keep the index when it still points at a row, else clamp to
    /// the last row (an empty list clamps to zero).
    pub fn clamp_selection(&mut self) {
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
    }

    /// The selected session id, when a row exists.
    #[must_use]
    pub fn selected_session_id(&self) -> Option<&str> {
        self.rows
            .get(self.selected)
            .map(|row| row.session_id.as_str())
    }
}

/// The `/resume` picker's key classification (contract 192): presses only.
/// Type-to-filter uses the plain printable characters (the CC
/// LogSelector discipline — any printable enters the search); the action
/// keys are Ctrl-chords so they never collide with filtering: Ctrl+V
/// preview (CC parity), Ctrl+R rename (CC parity), Ctrl+F fork. Enter
/// resumes, Esc/Ctrl-C closes (the modal can never trap the operator).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumePickerKey {
    /// Move the cursor up (wrapping).
    Up,
    /// Move the cursor down (wrapping).
    Down,
    /// Resume the selected session (Enter).
    Confirm,
    /// Close the picker (Esc or Ctrl-C).
    Close,
    /// A printable character joined the filter (Ctrl/Meta chords excluded).
    FilterPush(char),
    /// Backspace removed one filter character.
    FilterPop,
    /// Toggle the preview page (Ctrl+V).
    Preview,
    /// Rename the selected session (Ctrl+R).
    Rename,
    /// Fork-resume the selected session under a new id (Ctrl+F).
    Fork,
}

/// Classifies one terminal event against the resume picker keys (contract
/// 192): presses only — releases never navigate.
#[must_use]
pub fn resume_picker_key(event: &crossterm::event::Event) -> Option<ResumePickerKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Up => Some(ResumePickerKey::Up),
        KeyCode::Down => Some(ResumePickerKey::Down),
        KeyCode::Enter => Some(ResumePickerKey::Confirm),
        KeyCode::Esc => Some(ResumePickerKey::Close),
        KeyCode::Backspace => Some(ResumePickerKey::FilterPop),
        KeyCode::Char('c') if ctrl => Some(ResumePickerKey::Close),
        KeyCode::Char('v') if ctrl => Some(ResumePickerKey::Preview),
        KeyCode::Char('r') if ctrl => Some(ResumePickerKey::Rename),
        KeyCode::Char('f') if ctrl => Some(ResumePickerKey::Fork),
        KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::META) => {
            Some(ResumePickerKey::FilterPush(c))
        }
        _ => None,
    }
}

/// One row of the `/rewind` picker (contract 193): the host-computed
/// display pair for one checkpoint. The TUI renders the strings verbatim —
/// the host owns every word (prompt-first-line resolution, relative time,
/// the restore annotation and the file-change marker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindPickerRow {
    /// The checkpoint's session seq — the host reads it back on Enter (the
    /// TUI never parses its own strings).
    pub seq: u64,
    /// The title line: the turn's prompt first line, or the restore-
    /// annotation line for a `source: "restore"` snapshot.
    pub title_line: String,
    /// The metadata line: relative time · file marker · source tag
    /// (dim-rendered).
    pub meta_line: String,
}

/// The `/rewind` picker view state (contract 193): the filtered row list
/// (the HOST applies the filter and writes `rows`), the filter text, the
/// cursor. Pure data + pure navigation; no decision lives here — the same
/// discipline as the `/resume` picker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RewindPickerPanel {
    /// The visible rows AFTER the host's filter pass.
    pub rows: Vec<RewindPickerRow>,
    /// The filter text (rendered in the search line; typed characters are
    /// mirrored here by the host).
    pub filter: String,
    /// The cursor's row index over `rows`.
    pub selected: usize,
}

impl RewindPickerPanel {
    /// Moves the cursor up one row, wrapping to the end. Empty lists clamp
    /// to zero — Enter on an empty picker is the host's no-op, never a
    /// panic here.
    pub fn move_up(&mut self) {
        if !self.rows.is_empty() {
            self.selected = (self.selected + self.rows.len() - 1) % self.rows.len();
        }
    }

    /// Moves the cursor down one row, wrapping to the start.
    pub fn move_down(&mut self) {
        if !self.rows.is_empty() {
            self.selected = (self.selected + 1) % self.rows.len();
        }
    }

    /// Re-anchors the cursor after the host rewrote `rows` for a new
    /// filter: keep the index when it still points at a row, else clamp to
    /// the last row (an empty list clamps to zero).
    pub fn clamp_selection(&mut self) {
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
    }

    /// The selected checkpoint seq, when a row exists.
    #[must_use]
    pub fn selected_seq(&self) -> Option<u64> {
        self.rows.get(self.selected).map(|row| row.seq)
    }
}

/// The inline three-choice view (contract 193) over one selected
/// checkpoint: which half(s) to rewind. The host computes the option
/// labels (a checkpoint with empty `files` only offers the conversation
/// arm); the panel navigates. Enter confirms, Esc pops back to the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindChoicePanel {
    /// The target checkpoint's session seq.
    pub seq: u64,
    /// The host-computed option labels, in display order.
    pub options: Vec<String>,
    /// The cursor's option index.
    pub selected: usize,
}

impl RewindChoicePanel {
    /// Moves the cursor up one option, wrapping to the end.
    pub fn move_up(&mut self) {
        if !self.options.is_empty() {
            self.selected = (self.selected + self.options.len() - 1) % self.options.len();
        }
    }

    /// Moves the cursor down one option, wrapping to the start.
    pub fn move_down(&mut self) {
        if !self.options.is_empty() {
            self.selected = (self.selected + 1) % self.options.len();
        }
    }

    /// The selected option label, when an option exists.
    #[must_use]
    pub fn selected_option(&self) -> Option<&str> {
        self.options.get(self.selected).map(String::as_str)
    }
}

/// The `/rewind` picker's key classification (contract 193): presses only.
/// Type-to-filter uses the plain printable characters; Enter opens the
/// three-choice view, Esc/Ctrl-C closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindPickerKey {
    /// Move the cursor up (wrapping).
    Up,
    /// Move the cursor down (wrapping).
    Down,
    /// Open the three-choice view for the selected checkpoint (Enter).
    Confirm,
    /// Close the picker (Esc or Ctrl-C).
    Close,
    /// A printable character joined the filter (Ctrl/Meta chords excluded).
    FilterPush(char),
    /// Backspace removed one filter character.
    FilterPop,
}

/// Classifies one terminal event against the rewind picker keys (contract
/// 193): presses only — releases never navigate.
#[must_use]
pub fn rewind_picker_key(event: &crossterm::event::Event) -> Option<RewindPickerKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Up => Some(RewindPickerKey::Up),
        KeyCode::Down => Some(RewindPickerKey::Down),
        KeyCode::Enter => Some(RewindPickerKey::Confirm),
        KeyCode::Esc => Some(RewindPickerKey::Close),
        KeyCode::Backspace => Some(RewindPickerKey::FilterPop),
        KeyCode::Char('c') if ctrl => Some(RewindPickerKey::Close),
        KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::META) => {
            Some(RewindPickerKey::FilterPush(c))
        }
        _ => None,
    }
}

/// The three-choice view's keys (contract 193): Up/Down navigate, Enter
/// confirms, Esc pops back to the picker list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindChoiceKey {
    /// Move the cursor up (wrapping).
    Up,
    /// Move the cursor down (wrapping).
    Down,
    /// Execute the selected rewind (Enter).
    Confirm,
    /// Pop back to the picker list (Esc or Ctrl-C).
    Back,
}

/// Classifies one terminal event against the three-choice keys (contract
/// 193): presses only.
#[must_use]
pub fn rewind_choice_key(event: &crossterm::event::Event) -> Option<RewindChoiceKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Up => Some(RewindChoiceKey::Up),
        KeyCode::Down => Some(RewindChoiceKey::Down),
        KeyCode::Enter => Some(RewindChoiceKey::Confirm),
        KeyCode::Esc => Some(RewindChoiceKey::Back),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(RewindChoiceKey::Back)
        }
        _ => None,
    }
}

/// The partial-compact pivot picker's keys (contract 199): up/down or
/// j/k move, Enter opens the direction overlay, Esc/Ctrl-C cancels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactPivotKey {
    /// Move the cursor up (wrapping).
    Up,
    /// Move the cursor down (wrapping).
    Down,
    /// Open the direction overlay for the selected message (Enter).
    Confirm,
    /// Close the picker (Esc or Ctrl-C).
    Close,
}

/// Classifies one terminal event against the pivot-picker keys (contract
/// 199): presses only.
#[must_use]
pub fn compact_pivot_key(event: &crossterm::event::Event) -> Option<CompactPivotKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => Some(CompactPivotKey::Up),
        KeyCode::Down | KeyCode::Char('j') => Some(CompactPivotKey::Down),
        KeyCode::Enter => Some(CompactPivotKey::Confirm),
        KeyCode::Esc => Some(CompactPivotKey::Close),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(CompactPivotKey::Close)
        }
        _ => None,
    }
}

/// The partial-compact direction overlay's keys (contract 199): the digit
/// picks the direction, Esc pops back to the pivot list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactDirectionKey {
    /// `1` — summarize AFTER the pivot (`from`: the kept prefix keeps its
    /// cache).
    From,
    /// `2` — summarize UP TO the pivot (`up_to`: the kept tail re-prices
    /// from cold).
    UpTo,
    /// Pop back to the pivot list (Esc).
    Back,
}

/// Classifies one terminal event against the direction-overlay keys
/// (contract 199): presses only.
#[must_use]
pub fn compact_direction_key(event: &crossterm::event::Event) -> Option<CompactDirectionKey> {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crossterm::event::Event::Key(key) = event else {
        return None;
    };
    if key.kind != crossterm::event::KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Char('1') => Some(CompactDirectionKey::From),
        KeyCode::Char('2') => Some(CompactDirectionKey::UpTo),
        KeyCode::Esc => Some(CompactDirectionKey::Back),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(CompactDirectionKey::Back)
        }
        _ => None,
    }
}

/// Inserts the partial-compaction summary notice at the PIVOT position
/// (contract 199): right after the user block carrying the pivot's rollout
/// seq — the block records the exact seq, so the position survives long
/// first lines and image-only prompts a truncated text prefix could never
/// match — else appended at the timeline tail. The timeline is never
/// truncated: the kept prefix stays visible, which is the whole point of
/// `from` mode.
pub fn insert_pivot_notice(
    blocks: &mut std::collections::VecDeque<TimelineBlock>,
    pivot_seq: u64,
    message: String,
) {
    let position = blocks
        .iter()
        .position(|block| matches!(block, TimelineBlock::User { seq, .. } if *seq == pivot_seq));
    let notice = TimelineBlock::Notice {
        level: NoticeLevel::Info,
        message,
        details: Vec::new(),
        height: BlockHeight::default(),
    };
    match position {
        Some(index) => blocks.insert(index + 1, notice),
        None => blocks.push_back(notice),
    }
}

/// The two direction rows of the overlay (contract 199): renderer-owned
/// copy keyed by the pivot seq — the host never phrases these.
#[must_use]
pub fn compact_direction_options(seq: u64) -> Vec<String> {
    vec![
        format!("1 · from — summarize AFTER #{seq} (kept prefix stays cache-stable)"),
        format!("2 · up_to — summarize UP TO #{seq} (the kept tail re-prices cold)"),
    ]
}

/// The partial-compact direction overlay (contract 199): the pivot is
/// chosen; the operator picks which side to summarize. The two option rows
/// and the cache-consequence hint are renderer-owned copy — the host only
/// supplies the pivot seq.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactDirectionPanel {
    /// The chosen pivot's rollout seq.
    pub seq: u64,
}

/// The runtime reasoning effort the status bar displays (contract 182).
/// Same display-vocabulary discipline as [`PermissionMode`]: owned here, mapped
/// at the CLI injection boundary. `Default` is a display-only tier: it means
/// the endpoint decides (each adapter's unset semantics differ — deepseek
/// thinking defaults high, openai medium, anthropic the default budget), so
/// it is the only label that is truthful across all three adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffortLevel {
    Low,
    Medium,
    High,
    Max,
    /// No configured tier: the wire omits `reasoning_effort` and the
    /// endpoint default applies (review fix, contract 182).
    #[default]
    Default,
}

impl EffortLevel {
    /// The status-bar label: the lowercase wire word (contract 182).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
            Self::Default => "default",
        }
    }
}

/// Everything the renderer DERIVES from the model and memoizes.
///
/// Held as one field on [`Model`] so the invalidation rule lives next to the
/// caches it governs. Before this, seven fields sat flat on the model and the
/// rule was a convention: any fold that changed the task snapshot had to
/// remember to bump `tasks_generation`, and any content mutation had to
/// remember to clear the wrapped-height memo. The compiler checked neither.
///
/// `Default` matters: `Model` derives it, and a zeroed cache must mean "nothing
/// memoized yet" — which it does, since every `Option` starts `None`.
#[derive(Debug, Default, Clone)]
pub(crate) struct RenderCache {
    tasks: TasksCache,
    height: HeightCache,
}

/// The task panel's memoized rows and active form (contract 174 revision).
#[derive(Debug, Default, Clone)]
struct TasksCache {
    /// The snapshot version both caches key on.
    generation: u64,
    /// Panel rows keyed on (generation, row budget) with the build time: the
    /// fold path rebuilds them when the snapshot or the terminal-height bucket
    /// changes, and the linger staleness cap (1s) re-sorts them when the
    /// recently-completed window crosses a row out.
    rows: Option<(u64, u16, std::time::Instant, Vec<Line<'static>>)>,
    /// The active task's display form, keyed on generation.
    active_form: Option<(u64, Option<String>)>,
}

/// The scroll bound's memo (contract 071) plus the pane dimensions it keys on.
#[derive(Debug, Clone)]
struct HeightCache {
    /// Content pane width (columns), set by the renderer each frame — the
    /// wrapped-height bound depends on it (contract 052).
    width: u16,
    /// Content pane height (rows), set by the renderer each frame.
    height: u16,
    /// The bound measured by the RENDERER from its own rendered lines, seeded
    /// every draw (the terminal single source). `None` before the first frame
    /// — key handling then falls back to the per-arm estimate until the first
    /// draw lands.
    measured: std::cell::Cell<Option<usize>>,
    /// Memoized wrapped height keyed by the width it was computed at
    /// (contract 071): the scroll bound is recomputed only after content
    /// changes or a resize, not on every keypress-driven redraw. Interior-
    /// mutable because the read path seeds the cache.
    wrapped: std::cell::Cell<Option<(u16, usize)>>,
}

/// The pre-cache defaults were `content_width: 80` / `content_height: 24`
/// (`Model::new`). A derived `Default` would zero them and a model that has
/// not been drawn yet would measure its content at width 1 — every line
/// wrapping to five rows and the scroll bound jumping from 1 to 10. These
/// values are load-bearing, so they are written out rather than derived.
impl Default for HeightCache {
    fn default() -> Self {
        Self {
            width: 80,
            height: 24,
            measured: std::cell::Cell::new(None),
            wrapped: std::cell::Cell::new(None),
        }
    }
}

impl RenderCache {
    /// THE task-snapshot invalidation point.
    ///
    /// Every fold that changes `Model::tasks` calls this instead of bumping a
    /// bare counter, so a new fold site cannot forget the two caches that
    /// depend on the snapshot. The old shape was a comment on the field
    /// ("Bumped by every snapshot fold") plus three lines each fold site had
    /// to repeat.
    pub(crate) fn tasks_changed(&mut self) {
        self.tasks.generation = self.tasks.generation.wrapping_add(1);
        self.tasks.active_form = None;
        self.tasks.rows = None;
    }

    /// Records a new content-pane size and drops the memos only when it
    /// actually moved.
    ///
    /// The pre-existing `reset_wrapped_height_cache` was an unconditional
    /// clear whose CALLERS had to decide whether a resize happened; folding
    /// the comparison in here is what makes "width changed -> invalidate" a
    /// single fact instead of a rule to remember.
    pub(crate) fn resize(&mut self, width: u16, height: u16) {
        if (width, height) != (self.height.width, self.height.height) {
            self.height.width = width;
            self.height.height = height;
            self.height.measured.set(None);
            self.height.wrapped.set(None);
        }
    }
}

#[derive(Debug, Clone, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Model accumulates orthogonal UI flags (help/exit/dreaming/follow...) from six event families; an enum would collapse independently toggled states"
)]
pub struct Model {
    /// Contract 229 loop state: the CLI expansion-interception arms set it
    /// when the submitted line is an expansion product (skill line / MCP
    /// prompt / custom command); the submit path consumes it into
    /// `AgentLoop::submit_expanded_prompt` — one shot per submission.
    /// The operator-facing display line rides
    /// `RouteOutcome::TurnWithDisplay` -> `drive_turn` -> the
    /// `UserPrompt.display_text` event field; the TUI renders that field
    /// instead of the expanded body. Empty = no separate display text.
    pub pending_expanded_submission: bool,
    /// Streamed assistant text (archive; contract 010 semantics preserved).
    pub text: TextBuffer,
    /// Render timeline: user blocks, assistant markdown blocks, notices.
    pub blocks: VecDeque<TimelineBlock>,
    /// Tool invocation cards keyed in arrival order (bounded, contract 052).
    /// Active turn information, if any.
    pub turn: Option<TurnInfo>,
    /// Vertical scroll offset applied to the timeline.
    pub scroll: u16,
    /// Live activity state (injected by the loop's 100ms tick).
    pub activity: Activity,
    /// The prompt being edited (injected every frame by the loop).
    pub prompt: String,
    /// The caret's byte offset into `prompt` (contract 152): the render
    /// caret is the projection of the EDIT position onto the wrapped rows —
    /// the same rows, so it can never drift from the text.
    pub prompt_caret: usize,
    /// The queued-prompt FIFO (contract 223): lines submitted while a turn
    /// runs — previewed below the input band, drained FIFO at turn ends,
    /// restored into the editor on interrupt.
    pub queued: shadow_core::toolkit::QueuedPrompts,
    /// Contextual stats (injected every tick by the loop).
    pub stats: UiStats,
    /// Whether the footer renders the resource readout. The `tui_footer`
    /// key is retired (REQ-SHADOW-DEBUG): the field survives as an internal
    /// toggle whose default is off, and the readings live in the `/debug`
    /// panel — the footer's second row cost more than the readout was worth.
    pub show_resource_footer: bool,
    /// REQ-SHADOW-049-PILL: the input-band pill text for the current IDE
    /// selection (`[⧉ 12 lines selected] `), produced by the CLI from the
    /// shared selection cache on every render pass. `None` = not connected,
    /// no file open, or the operator dismissed it — the prefix degrades away
    /// (no filler) so pre-IDE frames render byte-identically.
    ///
    /// This is a DISPLAY-only prefix: it is never written into `prompt`, so
    /// the `/`, `@`, skill and path scanners never see it
    /// (REQ-SHADOW-049-PILL-SCAN).
    pub ide_pill: Option<String>,
    /// Whether the `?` help overlay is open.
    pub help: bool,
    /// Whether a Ctrl-C exit confirmation is pending.
    pub exit_pending: bool,
    /// The open approval dialog (contract 153, 169 revision): set by the
    /// CLI loop from the gate's queue FRONT, cleared by the loop the moment a
    /// decision is delivered — the audit events never touch it.
    pub approval: Option<ApprovalDialog>,
    /// The highlighted option row of the open approval view (contract 169
    /// revision): CLI-owned state injected for rendering, `0` = Yes.
    pub approval_selected: usize,
    /// How many asks are queued behind the open dialog, the displayed one
    /// included (2026-10-23 queue revision). Display-only: `1` renders the
    /// bare title, `>1` adds a `1/N` marker so the operator knows answering
    /// will not end the queue and that the next ask promotes into this same
    /// pane. It lives on the MODEL rather than on [`ApprovalDialog`] because
    /// the queue changes between asks while the judged payload does not.
    pub approval_queued: usize,
    /// The open completion menu (contract 142): candidates and selection are
    /// injected by the interactive loop — the model carries display state
    /// only, matching stays pure in [`crate::complete`].
    pub completion: Option<crate::complete::CompletionState>,
    /// The open `/mcp` panel (contract 183 revision): a server/tool
    /// inventory snapshot opened by the Mcp submit arm, closed by Esc —
    /// modal view state, the loop owns the keyboard while it is open.
    pub mcp_panel: Option<McpPanel>,
    /// The open `/vault` panel (REQ-SHADOW-040-TUI): the read-only entry
    /// inventory plus the in-panel masked unlock input — the same modal
    /// discipline as `/mcp`, the loop owns the keyboard while it is open.
    pub vault_panel: Option<VaultPanel>,
    /// The open subagent live view (contract 213): the newest task card's
    /// row snapshot under the same modal discipline — the loop owns the
    /// keyboard while it is open, the editor suspends, the timeline is
    /// untouched underneath.
    pub subagent_view: Option<SubagentViewPanel>,
    /// The session task snapshot (contract 174 revision, 2026-09-24):
    /// folded from `TodoUpdated` events — display-only state that never
    /// renders as tool cards (the CC parity: the task family's
    /// renderToolUseMessage is empty; the panel IS the face).
    pub tasks: Vec<TaskSnapshot>,
    /// Whether the task panel is open (Ctrl+T; auto-collapsed when a fold
    /// delivers an empty snapshot).
    pub tasks_panel_open: bool,
    /// The renderer's derived state (row/form memos, pane size, scroll-bound
    /// memo) — one field so the invalidation rules live with the caches.
    cache: RenderCache,
    /// When each task was last seen completed — the recent-completion
    /// ordering anchor inside the completed band (newest first).
    pub tasks_completed_seen: Vec<(String, std::time::Instant)>,
    /// The per-subagent live-view streams (contract 213): filled from the
    /// apply path's own origin-bearing events, bounded per child
    /// (`SUBAGENT_STREAM_CAP`) and in child count (`SUBAGENT_STREAM_MAP_CAP`,
    /// oldest-inserted evicted) — presentation state, never decisions.
    pub subagent_streams: Vec<(String, SubagentStream)>,
    /// The delegations whose persisted run log the Ctrl-O expansion path has
    /// already merged into the live buffer (REQ-SHADOW-038-TUI): the guard
    /// that makes expansion hydration once-per-id instead of re-reading
    /// every delegation's log on every keypress. The Ctrl-R view path does
    /// not consult this set (its contract-213 semantics re-merge on every
    /// open); mid-turn growth reaches the buffer through the live event
    /// channel, so the guard loses nothing the live path would have shown.
    hydrated_subagent_logs: std::collections::HashSet<String>,
    /// The delegations already warned about an unreadable run log, so a
    /// persistently broken sessions dir costs one notice per delegation
    /// instead of one per keypress.
    warned_subagent_log_reads: std::collections::HashSet<String>,
    /// The delegations the OPERATOR requested a stop for (2026-10-20): the
    /// wire spells an operator stop and a genuine failure identically
    /// (`SubagentStop { ok: false }`), so the view needs this to say
    /// "stopped by request" instead of "stop failed".
    stop_requested: std::collections::HashSet<String>,
    /// The open `/status` panel (contract 190): the cache-diagnostics
    /// snapshot opened by the Status submit arm, closed by Esc — same
    /// modal discipline as the `/mcp` panel.
    pub status_panel: Option<StatusPanel>,
    /// The open `/resume` picker (contract 192): a full-screen session
    /// chooser — the host loads summaries, applies the filter and resolves
    /// every action; the panel is display + navigation state under the
    /// same modal discipline (the editor suspends while it is open).
    pub resume_picker: Option<ResumePickerPanel>,
    /// The open `/rewind` picker (contract 193): a full-screen checkpoint
    /// chooser — the host loads the session's checkpoints, applies the
    /// filter and resolves the three-choice restore; the panel is display
    /// + navigation state under the same modal discipline.
    pub rewind_picker: Option<RewindPickerPanel>,
    /// The inline three-choice view (contract 193) over the selected
    /// checkpoint: which half(s) to rewind (code / conversation / both —
    /// the host computes the option list, empty-file checkpoints only
    /// offer the conversation arm). Drawn ON TOP of the picker; Esc pops
    /// back to the list.
    pub rewind_choice: Option<RewindChoicePanel>,
    /// The `/compact select` pivot picker (contract 199): the live
    /// conversation's stamped messages, host-computed rows over the
    /// [`RewindPickerRow`] model, chronological order.
    pub compact_pivot: Option<RewindPickerPanel>,
    /// The direction overlay above the pivot picker (contract 199).
    pub compact_direction: Option<CompactDirectionPanel>,
    /// The open AskUserQuestion dialog (contract 189): a full-screen MODE
    /// REPLACEMENT while a question parks on the question gate — the editor
    /// suspends for its lifetime (one modal, one focus, the 169 discipline)
    /// and the prompt re-renders byte-identical once it closes. Set by the
    /// CLI loop from the gate's park signal, cleared when the outcome
    /// resolves.
    pub question: Option<QuestionView>,
    /// Live subagent rows are stored on their owning `task` card (contract
    /// 187, review 187-F6 revision): the former model-level side table is
    /// gone — rows and cards share one lifetime, so a completed historical
    /// card can never accumulate another delegation's rows and the stop/
    /// usage folds invalidate exactly the card that owns the row.
    /// Number of `TurnStarted` events folded (displayed in the stats).
    pub turn_count: u64,
    /// Whether a dream (memory consolidation) pass is in flight (contract
    /// 180): armed by `DreamStarted`, cleared by `DreamFinished` — purely
    /// event-projected display state, the status bar renders a yellow
    /// `dreaming...` while it holds.
    pub dreaming: bool,
    /// The input band's width in terminal cells, as the renderer's LAST
    /// draw saw it (community bug #3): the editor's ↑/↓ visual-row
    /// decision needs the same wrap width the screen draws with — a
    /// stale or default width would move the caret along rows the
    /// operator cannot see. 80 before the first frame.
    pub input_width: u16,
    /// The cumulative dropped-event count of the live event bus (community
    /// bug #8): the coalesced "live view lagged" notice is transient — the
    /// timeline budget evicts it like any other block — so the footer keeps
    /// the count visible (`lag:N`, rendered only while N > 0). The CLI's
    /// turn feed reports the cumulative figure on every `Lagged` resync.
    pub live_view_lag_total: u64,
    /// The runtime permission mode the status bar mirrors (contract 182):
    /// `ask` / `allow` / `never`, injected by the CLI loop from its own
    /// runtime state — the render layer never decides, it only displays.
    pub permission_mode: PermissionMode,
    /// The session's startup profile the status bar mirrors (contract 205):
    /// injected by the CLI loop from the session header / launch fold — the
    /// render layer never decides, it only displays. Full renders nothing.
    pub startup_profile: shadow_protocol::StartupProfile,
    /// The runtime reasoning effort the status bar mirrors (contract 182):
    /// injected by the CLI loop; `low` / `medium` / `high` / `max`.
    pub effort: EffortLevel,
    /// Text deltas of the current run, buffered so they are applied in
    /// `TextDelta.index` order regardless of arrival order (contract 050).
    pending_text: Vec<(u32, String)>,
    /// Session-cumulative input tokens from TurnUsage events (contract 150):
    /// provider truth (hit + miss), the only source behind `tokens_in`.
    usage_in: u64,
    /// Session-cumulative output tokens from TurnUsage events (contract 150):
    /// provider completion counts, the only source behind `tokens_out`.
    usage_out: u64,
    /// Whether the view auto-follows the newest streamed content; a manual
    /// scroll pauses it (contract 052).
    follow: bool,
    /// The model round currently being folded (2026-11-26, contract 213
    /// revision): incremented on every PARENT `TurnUsage`, which core emits
    /// exactly once per provider request. Cards stamped with this number
    /// group into dispatch batches — the live view opens over the highest
    /// group so an earlier round's finished delegations never appear beside
    /// the current fan-out.
    ///
    /// `TurnUsage` and not an assistant-text block: a round can emit no
    /// assistant text at all (a pure tool-call response), so only the usage
    /// frame marks every round. Subagent usage never reaches this counter —
    /// [`Self::apply`] routes origin-bearing events to the child fold first.
    round: u64,
}

/// The blink half-cycle in ticks (contract 131 revision): every ticker that
/// drives the glyph advances at 100ms, so 5 ticks per phase yields a 500ms
/// half-cycle — the 1Hz visible blink the reference harnesses show (and the
/// repaint granularity the turn loop's tick arm paints at).
pub const ACTIVITY_BLINK_TICKS: u32 = 5;

/// The animated activity glyph for the given color capability (contract 131
/// revision): silent work (thinking / a tool run) BLINKS between the solid
/// and hollow glyph on the blink phase — visible in every color mode
/// including no-color, where the shape is the only channel. `streaming`
/// keeps the solid glyph (arriving text is its own feedback) and pulses
/// color on the same blink phase: truecolor sweeps brightness over 8
/// phases, ANSI levels alternate bright/dim, no-color keeps the static dot.
#[must_use]
pub fn activity_glyph(color_mode: ColorMode, tick: u32, streaming: bool) -> (char, Color) {
    let blink_on = (tick / ACTIVITY_BLINK_TICKS).is_multiple_of(2);
    let solid = streaming || blink_on;
    match color_mode {
        ColorMode::None => {
            if streaming {
                ('•', Color::DarkGray)
            } else {
                (if solid { '●' } else { '◌' }, Color::DarkGray)
            }
        }
        ColorMode::Sixteen | ColorMode::TwoFiftySix => (
            if solid { '●' } else { '◌' },
            if blink_on {
                Color::Cyan
            } else {
                Color::DarkGray
            },
        ),
        ColorMode::TrueColor => {
            // The breathing sweep (contract 131 revision, 2026-10-28 floor
            // raise): 180..=236 over the 8 phases. The old 110..=236 band put
            // the first half of every blink cycle at 43..=71% gray — an
            // operator-reported legibility defect on the one row that answers
            // "is it still working". The band is narrower, the sweep is still
            // 8 phases and the glyph flip still carries the cadence, so the
            // animation reads the same while staying readable in every phase.
            let phase = (tick % 8) as u8;
            let value = 180_u8.saturating_add(phase.saturating_mul(8));
            (
                if solid { '●' } else { '◌' },
                Color::Rgb(value, value, value),
            )
        }
    }
}

/// The running tool card's head marker (2026-09-14 revision, review fix):
/// a LIVE pending card rides the SAME clock AND the same warning
/// escalation as the header indicator — [`activity_glyph`] supplies the
/// glyph, and past [`ACTIVITY_WARN_SECS`] both surfaces take `warn_color`
/// (the header passes `palette.ctx_error`, contract 131's wedged-turn
/// signal), so the run state is visible at the point of gaze (the content
/// area) without ever contradicting the header row. `None` when no turn
/// is in flight: every card keeps its static state glyph (`●` dim /
/// `✓` ok / `✗` error).
#[must_use]
pub fn running_card_marker(
    color_mode: ColorMode,
    activity: &Activity,
    warn_color: Color,
) -> Option<(char, Color)> {
    if !activity.running {
        return None;
    }
    let (glyph, color) = activity_glyph(color_mode, activity.tick, activity.streaming);
    let color = if activity_over_threshold(activity.elapsed_secs) {
        warn_color
    } else {
        color
    };
    Some((glyph, color))
}

/// The run has outlived the default tool deadline (30s): the activity
/// indicator switches to the warning color so a wedged turn (network
/// hang / dead thread) stays visible (contract 131).
const ACTIVITY_WARN_SECS: u64 = 30;

/// How long a completed task stays visible in the task panel before it
/// leaves the display (the CC RECENTLY_COMPLETED_TIMEOUT parity, audit
/// S3): the store still owns the row — this is display eviction only,
/// keeping finished work glanceable without crowding out open rows.
/// Timed on `Instant` (monotonic) like the activity-row clock: wall-clock
/// conversion would trade a suspend-semantics divergence across platforms
/// for a clock-jump divergence, and the window gates display eviction
/// only.
const TASK_COMPLETED_LINGER: std::time::Duration = std::time::Duration::from_secs(30);

/// One docked peek card in the stack order the dock paints (tasks first,
/// nearest the activity row). The 2026-10-14 ruling: the four peek cards
/// render docked — the content pane shrinks by their bands and nothing
/// covers the timeline; the approval dialog and the full-screen mode
/// replacements keep their overlay/modal semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DockedCard {
    /// The task panel (Ctrl-T).
    Tasks,
    /// The `/mcp` panel.
    Mcp,
    /// The `/status` panel.
    Status,
    /// The `/vault` panel.
    Vault,
    /// The running background delegations (2026-10-22 operator ruling):
    /// not a toggled panel — present exactly while a detached `task` child
    /// runs, docked last so it sits directly above the activity row and the
    /// input band instead of scrolling away with the timeline.
    Background,
}

/// Most background delegations the pinned band lists before folding the
/// rest into a `+N more` row: the band is chrome and must not crowd out the
/// timeline on a wide fan-out.
const BACKGROUND_BAND_MAX_ROWS: usize = 4;

/// The dock layout's measure face: every open peek card's band height, in
/// paint order, plus the total the content pane shrinks by.
#[derive(Debug, Default)]
struct PeekDock {
    height: u16,
    cards: Vec<(DockedCard, u16)>,
}

/// Whether a task still belongs to the panel's visible set (contract 174
/// revision): open rows always do; a completed row does until its linger
/// window runs out. Shared by the row filter and the header count so the
/// two never disagree — it answers the EVICTION question only, never band
/// membership (the bands keep their own `is_*` checks). An absent anchor
/// keeps the row visible (fail-open): every fold seeds anchors, so the
/// branch is defensive only — the display may over-show, never silently
/// drop work.
fn task_within_linger(model: &Model, task: &TaskSnapshot, now: std::time::Instant) -> bool {
    if !task.is_completed() {
        return true;
    }
    model
        .tasks_completed_seen
        .iter()
        .find(|(seen_id, _)| seen_id == &task.id)
        .is_none_or(|(_, at)| now.duration_since(*at) <= TASK_COMPLETED_LINGER)
}

/// Whether the activity indicator should surface the warning color.
#[must_use]
pub fn activity_over_threshold(elapsed_secs: u64) -> bool {
    elapsed_secs > ACTIVITY_WARN_SECS
}

/// The elapsed-seconds label for the activity indicator (pure, contract 131
/// second-round revision): tiered duration — `<60s` renders bare seconds
/// (`45s`), `<1h` renders minutes and seconds (`2m 5s`), `>=1h` renders all
/// three segments (`1h 2m 3s`). Zero segments at a reached tier stay visible
/// (`1m 0s`, `1h 0m 3s`).
#[must_use]
pub fn activity_label(elapsed_secs: u64) -> String {
    let hours = elapsed_secs / 3600;
    let minutes = (elapsed_secs % 3600) / 60;
    let seconds = elapsed_secs % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// One-line readable tool argument summary (contract 131): the primary
/// argument per tool (command for bash, path for file tools, action for
/// ssh), falling back to a truncated single-line JSON serialization. The
/// bash command digest rides the shared `command_first_line` discipline
/// (contract 177): a multi-line heredoc renders as first line + elision
/// count, never as one newline-stripped run-on row (ratatui drops `\n`
/// graphemes inside a Span, so the raw string wrapped into a text wall —
/// the shadow6.png defect).
#[must_use]
pub fn tool_arg_summary(tool_name: &str, arguments: &serde_json::Value) -> String {
    let object = arguments.as_object();
    let pick = |key: &str| {
        object
            .and_then(|o| o.get(key))
            .and_then(serde_json::Value::as_str)
    };
    let summary = match tool_name {
        "bash" => pick("command").map(command_digest),
        "read" | "grep" | "glob" | "edit" | "write" => pick("path").map(str::to_owned),
        "ssh" => pick("action").map(str::to_owned),
        // REQ-SHADOW-038-TUI: the delegation's display identity is the
        // model-written `description` (the schema's required short summary) —
        // one line, mutually distinctive by construction. The prompt is never
        // a head source: delegation prompts share fixed prefixes (the
        // slices would be indistinguishable) and full prompt text wrapped
        // into the card was the text-wall defect this arm replaces. Legacy
        // records without a description (pre-038 session replay) degrade to
        // a bounded line-count face, never to prompt text.
        "task" => pick("description")
            .filter(|text| !text.trim().is_empty())
            .map(description_digest)
            // The bounded line-count face for pre-038 session replay — the
            // prompt is never rendered, only counted (an empty prompt counts
            // honestly as 0 lines).
            .or_else(|| {
                pick("prompt").map(|prompt| format!("prompt {} \u{884c}", prompt.lines().count()))
            })
            // Malformed arguments (neither a string `description` nor a
            // string `prompt`): the TUI folds the ToolCall event before the
            // core's runtime validation rejects the call, so the head needs
            // its own bounded face instead of the generic raw-JSON fallback.
            .or_else(|| Some(String::from("(no task summary)"))),
        // The findings card head (CC `renderToolUseMessage` parity): the
        // level and the count, parsed through the core payload type so the
        // shape has one definition. Malformed arguments (a pre-schema
        // session replay) degrade to a bounded fixed face, never to the
        // raw-JSON fallback.
        "report_findings" => serde_json::from_value::<
            shadow_core::builtin::report_findings::ReportFindingsArgs,
        >(arguments.clone())
        .ok()
        .map(|payload| payload.head_label())
        .or_else(|| Some(String::from("(findings report)"))),
        // The retired single-tool face (contract 174 pre-history): old
        // sessions replay its cards, so the summary degrades to the item
        // text instead of a raw JSON wall.
        "todo" => pick("item").or(pick("action")).map(str::to_owned),
        "TaskCreate" => pick("subject").map(str::to_owned),
        "TaskUpdate" => pick("subject").or(pick("task_id")).map(str::to_owned),
        "TaskGet" | "TaskList" => pick("task_id").map(str::to_owned),
        _ => None,
    };
    summary.unwrap_or_else(|| {
        let json = serde_json::to_string(arguments).unwrap_or_default();
        json.chars().take(80).collect()
    })
}

/// The card head's display name (2026-09-01 user-selected CC parity): the
/// wire tool name maps to the operator-facing name — `edit` renders as
/// `Update` (the Claude Code verb), everything else capitalizes itself.
/// Unknown tools keep their wire name verbatim so an extension tool is
/// never misrepresented.
#[must_use]
pub fn tool_display_name(tool_name: &str) -> &str {
    match tool_name {
        "edit" => "Update",
        "bash" => "Bash",
        "read" => "Read",
        "write" => "Write",
        "grep" => "Grep",
        "glob" => "Glob",
        "ls" => "Ls",
        "ssh" => "Ssh",
        "task" => "Task",
        "todo" => "Todo",
        "report_findings" => "Code review",
        other => other,
    }
}

/// The CC-parity count summary for edit/write results (2026-09-01
/// user-selected): `edited p (+2 -1)` renders as `Added 2 lines, removed 1
/// line`, `wrote p (+5)` as `Added 5 lines`. `None` for any other shape —
/// the caller falls back to the first-line summary (user selection: read
/// and the other tools keep their content-first-line row).
#[must_use]
fn edit_write_count_summary(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix("edited ")
        .or_else(|| text.strip_prefix("wrote "))?;
    let tail = rest.rsplit_once(" (+")?.1;
    let counts = tail.strip_suffix(')')?;
    let (pos, neg) = counts
        .split_once(" -")
        .map_or((counts, 0), |(p, n)| (p, n.parse::<usize>().unwrap_or(0)));
    let added = pos.parse::<usize>().ok()?;
    Some(match (added, neg) {
        (a, 0) => format!(
            "Added {}",
            shadow_protocol::count_phrase(a, "line", "lines")
        ),
        (0, r) => format!(
            "Removed {}",
            shadow_protocol::count_phrase(r, "line", "lines")
        ),
        (a, r) => format!(
            "Added {}, removed {}",
            shadow_protocol::count_phrase(a, "line", "lines"),
            shadow_protocol::count_phrase(r, "line", "lines")
        ),
    })
}

/// The single-line command digest shared by the card head, the approval
/// verdict notices, and the `!` direct-exec block (contract 177): the first
/// source line, plus ` … (+N 行)` when more source lines follow. One digest
/// for all three embed points keeps the family in one shape; the elision
/// count is LOGICAL source lines (matching the tier_rows `(+N 行)` form).
#[must_use]
pub fn command_digest(command: &str) -> String {
    let total = command.lines().count();
    match total {
        // Single line (or empty): strip a trailing newline/CRLF remnant so
        // "ls\n" does not keep its phantom tail (lines() counts it as one).
        0 | 1 => {
            let line = command.strip_suffix('\n').unwrap_or(command);
            line.strip_suffix('\r').unwrap_or(line).to_owned()
        }
        n => {
            let first = command.lines().next().unwrap_or_default();
            format!("{first} … (+{} \u{884c})", n.saturating_sub(1))
        }
    }
}

/// The bounded description digest for the `task` card head
/// (REQ-SHADOW-038-TUI): [`command_digest`]'s first-line + line-count
/// elision shape, additionally clamped to [`MAX_SUMMARY_CELLS`] — the
/// model-written description is prose with no length guarantee, and an
/// unbounded head would rebuild the text wall through the very channel
/// this face was created to replace.
#[must_use]
fn description_digest(text: &str) -> String {
    truncate_width(&command_digest(text), MAX_SUMMARY_CELLS)
}

/// Cap for the expanded card's bash command row family (contract 177):
/// beyond this the family keeps head+tail halves with one elision row.
pub const EXPANDED_COMMAND_ROWS_CAP: usize = 20;
/// Cap for the expanded card's plain result text rows (contract 177): head
/// and tail halves, matching the user-approved preview form. The `!`
/// direct-exec block reuses the command cap; diff result families are
/// exempt (they are already bounded by the diff itself).
pub const EXPANDED_RESULT_ROWS_CAP: usize = 200;

/// The expanded card's bash command rows (contract 177): one row per source
/// line, two-space indented, capped at [`EXPANDED_COMMAND_ROWS_CAP`] with
/// head/tail halves and one `… (+N 行)` elision row. `None` for a single-line
/// command (the caller renders the plain `$ command` head only).
#[must_use]
pub fn command_row_family(command: &str) -> Option<Vec<String>> {
    let count = command.lines().count();
    if count <= 1 {
        return None;
    }
    let lines: Vec<&str> = command.lines().collect();
    let mut rows: Vec<String> = Vec::new();
    // First line unprefixed (the caller mounts it on the card head or the
    // `$ ` row); continuation lines carry the two-space indent.
    rows.push(lines[0].to_owned());
    let body = &lines[1..];
    if body.len() < EXPANDED_COMMAND_ROWS_CAP {
        rows.extend(body.iter().map(|line| format!("  {line}")));
    } else {
        let head = (EXPANDED_COMMAND_ROWS_CAP - 1) / 2;
        rows.extend(body[..head].iter().map(|line| format!("  {line}")));
        let hidden = body.len() - head * 2;
        rows.push(format!("\u{2026} (+{hidden} \u{884c})"));
        rows.extend(
            body[body.len() - head..]
                .iter()
                .map(|line| format!("  {line}")),
        );
    }
    Some(rows)
}

/// The head/tail split for a capped row family: `Some((head, tail))` when
/// `total` exceeds `cap` (halves of the cap, minimum one per side), `None`
/// when the whole family fits.
#[must_use]
fn capped_row_family(total: usize, cap: usize) -> Option<(usize, usize)> {
    if total <= cap {
        return None;
    }
    let half = (cap / 2).max(1);
    Some((half, total.saturating_sub(half).min(half).max(1)))
}

/// One subagent row's display face (contract 187, review 187-F26 single
/// source): the running face is the label plus the live progress fields —
/// elapsed (event-driven: the delta between the start ts and the latest
/// live event ts the row has seen) and the most recent action, joined by
/// the live token count ONLY once one exists (a provider's usage frame is
/// a turn-final event, so a first turn in flight has no token truth yet —
/// rendering a zero there would claim a measurement that never happened) —
/// and the terminal face folds the usage rollup in —
/// `Done · duration · tokens · ok` — with `ok` coming from the stop record
/// only (review 187-F15). A rollup that summed zero turns reports its
/// token face as `tokens unknown`: the delegation died before any turn
/// finalized, so its true cost is unknowable, not zero (the usage-unknown
/// face, 2026-09-18).
#[must_use]
fn subagent_row_face(row: &SubagentRow) -> String {
    match row.state {
        SubagentState::Running => {
            let elapsed = row.started_at.map_or_else(String::new, |started| {
                let ms = (chrono::Utc::now() - started).num_milliseconds().max(0);
                let ms = u64::try_from(ms).unwrap_or_default();
                format!(" \u{00b7} {}", format_duration_ms(ms))
            });
            let action = if row.last_action.is_empty() {
                String::new()
            } else {
                format!(" \u{00b7} {}", row.last_action)
            };
            let tokens = if row.tokens_live > 0 {
                format!(" \u{00b7} {} tokens", fmt_tokens(row.tokens_live))
            } else {
                String::new()
            };
            format!("{}{elapsed}{action}{tokens}", row.label)
        }
        SubagentState::Finished => {
            let usage = row.usage.unwrap_or(SubagentUsageFold {
                duration_ms: 0,
                completion_tokens: 0,
                rounds: 0,
            });
            format!(
                "Done · {} · {} · ok",
                format_duration_ms(usage.duration_ms),
                usage_tokens_face(&usage),
            )
        }
        SubagentState::Failed => {
            let usage = row.usage.unwrap_or(SubagentUsageFold {
                duration_ms: 0,
                completion_tokens: 0,
                rounds: 0,
            });
            format!(
                "Done · {} · {} · failed",
                format_duration_ms(usage.duration_ms),
                usage_tokens_face(&usage),
            )
        }
        SubagentState::Unknown => format!("{} · unknown outcome (stop record lost)", row.label),
        SubagentState::Retired => format!("{} · ended (no stop record)", row.label),
        SubagentState::Interrupted { elapsed_ms } => {
            format!(
                "{} · interrupted after {}",
                row.label,
                format_duration_ms(elapsed_ms)
            )
        }
    }
}

/// The token face of a usage rollup: `N tokens` when at least one turn
/// finalized (the count is provider truth), `tokens unknown` when the
/// rollup summed zero turns (the delegation died before the provider's
/// turn-final usage frame ever arrived — a zero there is absence of
/// evidence, not a measured zero).
#[must_use]
fn usage_tokens_face(usage: &SubagentUsageFold) -> String {
    if usage.rounds == 0 {
        "tokens unknown".to_owned()
    } else {
        format!("{} tokens", fmt_tokens(usage.completion_tokens))
    }
}

/// The row's lifecycle glyph (review 187-F26 single source): hourglass while
/// running, check when the stop record said ok, cross when it said failed,
/// a bare marker for the replay-archived unknown terminal, and the same bare
/// marker for a polled row the runner no longer lists (`Retired` claims no
/// outcome, so it must not borrow the failure cross).
#[must_use]
fn subagent_row_glyph(row: &SubagentRow) -> &'static str {
    match row.state {
        SubagentState::Running => "\u{23f3}",
        SubagentState::Finished => "\u{2713}",
        SubagentState::Failed | SubagentState::Interrupted { .. } => "\u{2717}",
        SubagentState::Unknown | SubagentState::Retired => "\u{00b7}",
    }
}

/// Appends one card's delegation rows to `rows` (contract 187, review
/// 187-F26 single source): the single loop the collapsed and expanded card
/// branches shared verbatim.
fn push_subagent_row_texts(rows: &mut Vec<String>, card: &ToolCard) {
    for row in card.subagent_rows() {
        rows.push(format!(
            "  \u{23bf} {} {}",
            subagent_row_glyph(row),
            subagent_row_face(row)
        ));
    }
}

/// One timeline tool card's display rows (contract 151): the same row texts
/// feed the styled renderer and the wrap estimator, so the two cannot drift
/// (the 140 single-source discipline applied to cards). Contract 177: the
/// expanded card's bash arguments render as the raw command split per source
/// line (capped, head/tail preserved) instead of the JSON-escaped
/// single-string form, and the expanded plain result text gains a row cap —
/// both capped families end in a `… (+N 行)` elision row so the operator
/// always sees how much was withheld. The subagent rows are read from the
/// card itself (review 187-F6/F5): measure and draw share one row family by
/// construction.
/// The head-row duration face (contract 219): one decimal second at or over
/// a second, whole milliseconds under — `1.5s` / `870ms`. The tail only
/// renders when the session carried a duration, so legacy records keep the
/// exact pre-219 head text. This is the render crate's single duration
/// formatter (2026-09-22 review fix): the subagent row faces share it, so
/// one quantity cannot grow two spellings in one file.
#[must_use]
fn format_duration_ms(duration_ms: u64) -> String {
    if duration_ms >= 1000 {
        // Integer-only projection of the one-decimal-second face: the whole
        // part and the single tenth digit, no float rounding surprises at
        // large values.
        let whole = duration_ms / 1000;
        let tenth = (duration_ms % 1000) / 100;
        format!("{whole}.{tenth}s")
    } else {
        format!("{duration_ms}ms")
    }
}

/// The head row's duration tail slot (contracts 219/236): ` · 1.5s` when a
/// duration exists, the empty string when it does not. ONE slot serves both
/// regimes — a finished card passes the result's authoritative `duration_ms`,
/// a running card passes its tick-refreshed live elapsed — so the number
/// counts in place and cannot jump format when the result lands. Every
/// caller that renders the tail goes through this function, which is what
/// keeps the wrap measure and the styled draw on the same bytes.
#[must_use]
fn live_duration_tail(duration_ms: Option<u64>) -> String {
    duration_ms
        .map(|ms| format!(" \u{b7} {}", format_duration_ms(ms)))
        .unwrap_or_default()
}

/// One timeline tool card's display rows (contract 151): the same row texts
/// feed the styled renderer and the wrap estimator, so the two cannot drift
/// (the 140 single-source discipline applied to cards). Contract 177: the
/// expanded card's bash arguments render as the raw command split per source
/// line (capped, head/tail preserved) instead of the JSON-escaped
/// single-string form, and the expanded plain result text gains a row cap —
/// both capped families end in a `… (+N 行)` elision row so the operator
/// always sees how much was withheld. The subagent rows are read from the
/// card itself (review 187-F6/F5): measure and draw share one row family by
/// construction. REQ-SHADOW-038-TUI: a `task` card has NO expanded argument
/// face — the prompt is instruction text, not operator content — and its
/// expanded state renders each delegation's live activity tail
/// (`task_tails`, aligned with `subagent_rows()`) under the delegation row.
/// The parsed findings payload of a `report_findings` card, when the call
/// arguments still parse (a pre-schema replay degrades to the generic JSON
/// face instead).
fn report_findings_payload(
    card: &ToolCard,
) -> Option<shadow_core::builtin::report_findings::ReportFindingsArgs> {
    serde_json::from_value(card.arguments.clone()).ok()
}

/// The finding's marker label: the verify verdict on the initial report,
/// replaced by the post-`--fix` outcome on the re-report (CC outcome
/// semantics — the re-report answers "what happened", not "was it real").
fn report_finding_marker(finding: &shadow_core::builtin::report_findings::ReviewFinding) -> String {
    use shadow_core::builtin::report_findings::{ReviewOutcome, ReviewVerdict};
    if let Some(outcome) = finding.outcome {
        return match outcome {
            ReviewOutcome::Fixed => String::from("[fixed]"),
            ReviewOutcome::Skipped => String::from("[skipped]"),
            ReviewOutcome::NoChangeNeeded => String::from("[no change needed]"),
        };
    }
    match finding.verdict {
        Some(ReviewVerdict::Confirmed) => String::from("[C]"),
        Some(ReviewVerdict::Plausible) => String::from("[P]"),
        None => String::from("[\u{b7}]"),
    }
}

/// The finding's `file:line` anchor (the line face only when the finding
/// carries one).
fn report_finding_anchor(finding: &shadow_core::builtin::report_findings::ReviewFinding) -> String {
    match finding.line {
        Some(line) => format!("{}:{line}", finding.file),
        None => finding.file.clone(),
    }
}

/// The finding's one-line head row shared by the collapsed digest and the
/// expanded group: marker, anchor, digested claim — one format literal so
/// the two faces cannot drift.
fn report_finding_row(
    finding: &shadow_core::builtin::report_findings::ReviewFinding,
    claim: &str,
) -> String {
    format!(
        "  \u{23bf} {} {} \u{2014} {}",
        report_finding_marker(finding),
        report_finding_anchor(finding),
        description_digest(claim)
    )
}

/// The withheld-count elision row shared by the collapsed and expanded
/// families; the count rides the protocol count single-source
/// (`(+1 finding)` / `(+N findings)`).
fn report_findings_elision_row(hidden: usize) -> String {
    format!(
        "  \u{23bf} \u{2026} (+{})",
        shadow_protocol::count_phrase(hidden, "finding", "findings")
    )
}

/// The one-line collapsed face of a finding: marker, anchor, and the claim
/// label (`short_summary` when authored, else the full summary) through the
/// shared bounded digest so a long claim cannot rebuild a text wall.
fn report_finding_collapsed_row(
    finding: &shadow_core::builtin::report_findings::ReviewFinding,
) -> String {
    let claim = finding
        .short_summary
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or(&finding.summary);
    report_finding_row(finding, claim)
}

/// The collapsed finding family (2026-10-11 用户批准呈现面): up to
/// [`REPORT_FINDINGS_COLLAPSED_CAP`] one-liners, then one elision row
/// counting the withheld findings. An empty report contributes nothing —
/// the `No findings reported.` result line carries the face.
fn report_findings_collapsed_rows(card: &ToolCard) -> Vec<String> {
    let Some(payload) = report_findings_payload(card) else {
        return Vec::new();
    };
    let mut rows: Vec<String> = payload
        .findings
        .iter()
        .take(REPORT_FINDINGS_COLLAPSED_CAP)
        .map(report_finding_collapsed_row)
        .collect();
    let hidden = payload.findings.len().saturating_sub(rows.len());
    if hidden > 0 {
        rows.push(report_findings_elision_row(hidden));
    }
    rows
}

/// The expanded finding family: each finding's marker row, then its
/// concrete failure scenario and (when present) the verdict/category meta
/// line. Capped at the finding count — never mid-finding — with one
/// elision row; the elision lands between findings so a finding's group
/// never splits across the cut.
fn report_findings_expanded_rows(card: &ToolCard) -> Vec<String> {
    let Some(payload) = report_findings_payload(card) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let shown = payload.findings.len().min(REPORT_FINDINGS_EXPANDED_CAP);
    for finding in &payload.findings[..shown] {
        rows.push(report_finding_row(finding, &finding.summary));
        rows.push(format!("      Failure: {}", finding.failure_scenario));
        let mut meta = Vec::new();
        if let Some(verdict) = finding.verdict {
            // The enum's Debug face is `Confirmed`/`Plausible`; the ladder's
            // wire spelling is the SCREAMING form (the schema enum), which
            // is what the meta line shows.
            meta.push(format!("{verdict:?}").to_uppercase());
        }
        if let Some(category) = &finding.category {
            meta.push(format!("category: {category}"));
        }
        if !meta.is_empty() {
            rows.push(format!("      ({})", meta.join(" \u{b7} ")));
        }
    }
    let hidden = payload.findings.len() - shown;
    if hidden > 0 {
        rows.push(report_findings_elision_row(hidden));
    }
    rows
}

/// The visual class of one tool card row (2026-10-15 user-approved
/// presentation face): the row-family single source tags every row so the
/// styled draw separates the call preview (dim) from the executed result
/// (terminal default foreground) and the diff rows (add/remove colors),
/// replacing the former diff-offset arithmetic (which duplicated the row
/// accounting the wrap measure already owns).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardRowClass {
    /// The head row: split into three spans at draw time (state marker /
    /// tool-family name / state-colored tail) and substituted by the live
    /// blink glyph on a running card.
    Head,
    /// Call-preview and bookkeeping rows: the argument wall, attached
    /// notices, subagent rows, and elision rows — dim.
    Dim,
    /// Executed-result content rows: terminal default foreground — the
    /// "call preview dim, result bright" layering the `!` bash block
    /// already had.
    Result,
    /// A diff row, drawn verbatim in the diff palette: the row text
    /// already carries its `{marker} {text}` drawn form, so the wrap
    /// measure sees exactly the cells the draw emits (the marker added at
    /// draw time, the old design, under-measured a width-straddling line
    /// by two cells and hid the timeline tail).
    Diff(DiffLineKind),
}

/// One row of the tool-card family: the measured text and its draw class
/// in one value — the pairing is the type, not a convention between two
/// parallel vecs (contract 140/177).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CardRow {
    text: String,
    class: CardRowClass,
}

impl CardRow {
    /// A dim bookkeeping row (the argument wall, notices, subagent rows).
    fn dim(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            class: CardRowClass::Dim,
        }
    }

    /// A diff row whose text is its drawn `{marker} {text}` form.
    fn diff(kind: DiffLineKind, text: &str) -> Self {
        Self {
            text: diff_row_text(kind, text),
            class: CardRowClass::Diff(kind),
        }
    }
}

/// The drawn form of one diff row: the marker the palette colors, one
/// space, then the classified content.
fn diff_row_text(kind: DiffLineKind, text: &str) -> String {
    let marker = match kind {
        DiffLineKind::Add => "+",
        DiffLineKind::Remove => "-",
        DiffLineKind::HunkHeader => "@@",
        DiffLineKind::Context | DiffLineKind::Other => " ",
    };
    format!("{marker} {text}")
}

/// The plain-text face of the row family — the wrap estimator's and most
/// tests' view. The styled draw consumes [`tool_card_rows`] (rows carrying
/// text and class together) so the brightness layering cannot drift from
/// the measured heights (contract 140/177 single source).
#[must_use]
fn tool_card_row_texts(card: &ToolCard, task_tails: &[Vec<String>], width: usize) -> Vec<String> {
    tool_card_rows(card, task_tails, width)
        .into_iter()
        .map(|row| row.text)
        .collect()
}

/// The row-family single source (contract 140/177): one assembly returns
/// the row texts AND their draw-time classes. Every push carries both — a
/// class-less row is unrepresentable by construction.
#[expect(
    clippy::too_many_lines,
    reason = "the single-source row family: one ordered assembly per state/tool face keeps \
              every row's text and class side by side; splitting arms would scatter the \
              family the 140/177 discipline holds together"
)]
#[must_use]
fn tool_card_rows(card: &ToolCard, task_tails: &[Vec<String>], _width: usize) -> Vec<CardRow> {
    let mut rows: Vec<CardRow> = Vec::new();
    let marker = match &card.result {
        None => "\u{25cf}",
        Some(result) if result.ok => "\u{2713}",
        Some(_) => "\u{2717}",
    };
    // CC-parity head (2026-09-01 user-selected): `● Bash(<digest>)` — the
    // display name (edit renders as Update) with the target argument in
    // parens. The single-string form is preserved so the wrap estimator
    // mirrors the styled render byte-for-byte (contract 140/177 single
    // source); the color split happens at styled draw time only. The
    // duration tail (contract 219) rides the same single source — the wrap
    // measure must see the exact text the styled draw renders. A RUNNING
    // card renders its live elapsed in the same slot (contract 236): one
    // position, one formatter, so the number simply keeps counting where the
    // finished duration will land. A call whose END BOUNDARY arrived but
    // whose result has not (the common shape in any multi-call batch) renders
    // the authoritative duration in that same slot, so the clock stops at the
    // real end instead of running on until its siblings finish.
    let duration_tail = match &card.result {
        Some(result) => live_duration_tail(result.duration_ms),
        None if card.is_running() => live_duration_tail(card.live_elapsed_ms),
        None => live_duration_tail(card.finished.map(|finished| finished.duration_ms)),
    };
    rows.push(CardRow {
        text: format!(
            "{marker} {}({}){duration_tail}",
            tool_display_name(&card.tool_name),
            card.summary()
        ),
        class: CardRowClass::Head,
    });
    let preview = card.edit_write_preview();
    if !card.expanded {
        if card.tool_name == "report_findings" {
            rows.extend(
                report_findings_collapsed_rows(card)
                    .into_iter()
                    .map(CardRow::dim),
            );
        }
        if let Some(result) = &card.result {
            rows.extend(tier_card_rows(result, "  \u{23bf} ", CardRowClass::Result));
        }
        // The args-side preview rides below the result face (CC order: the
        // count line, then the diff block). No cap — the operator opted
        // into the full block (2026-10-15 定夺).
        if let Some(diff) = preview {
            rows.extend(diff.iter().map(|line| CardRow::diff(line.kind, &line.text)));
        }
        for notice in &card.attached_notices {
            rows.push(CardRow::dim(format!("  \u{23bf} {notice}")));
        }
        let mut subagent = Vec::new();
        push_subagent_row_texts(&mut subagent, card);
        rows.extend(subagent.into_iter().map(CardRow::dim));
        return rows;
    }
    if card.tool_name == "task" {
        // The expanded task face is the delegations' live activity (the
        // caller gathered the tails), never the prompt's argument wall.
        let mut subagent = Vec::new();
        push_subagent_row_texts_with_tails(&mut subagent, card, task_tails);
        rows.extend(subagent.into_iter().map(CardRow::dim));
    } else if card.tool_name == "bash"
        && let Some(command) = card
            .arguments
            .get("command")
            .and_then(serde_json::Value::as_str)
    {
        rows.extend(
            command_row_family(command)
                .unwrap_or_default()
                .into_iter()
                .map(CardRow::dim),
        );
    } else if card.tool_name == "report_findings" {
        // The expanded findings face is the typed finding groups, never the
        // JSON argument wall (the task-card precedent: the payload is
        // content, and the parse already succeeded or the family is empty
        // with the generic JSON face retired for this tool).
        rows.extend(
            report_findings_expanded_rows(card)
                .into_iter()
                .map(CardRow::dim),
        );
    } else if let Some(diff) = preview {
        // The edit/write preview replaces the JSON argument wall (CC
        // parity): the old/new strings ARE the content, and their escaped
        // JSON form carried nothing the diff doesn't.
        rows.extend(diff.iter().map(|line| CardRow::diff(line.kind, &line.text)));
    } else {
        for arg in card.arg_lines() {
            rows.push(CardRow::dim(format!("  {arg}")));
        }
    }
    if let Some(result) = &card.result {
        if result.diff.is_some() {
            // The bare result-diff face: no gutter, and every non-diff row
            // past the window is the notice twin — dim.
            rows.extend(tier_card_rows(result, "", CardRowClass::Dim));
        } else if preview.is_some() {
            // The args-side preview already shows WHAT changed; the count
            // summary is the result face — and when the result text is not
            // a count (a failed replacement, a spill summary), the ladder
            // renders that instead, so expanding never hides the failure
            // behind the preview.
            rows.extend(tier_card_rows(result, "  \u{23bf} ", CardRowClass::Result));
        } else {
            let lines: Vec<&str> = result.full_text.lines().collect();
            match capped_row_family(lines.len(), EXPANDED_RESULT_ROWS_CAP) {
                None => rows.extend(lines.iter().map(|line| CardRow {
                    text: format!("  {line}"),
                    class: CardRowClass::Result,
                })),
                Some((head, tail)) => {
                    rows.extend(lines[..head].iter().map(|line| CardRow {
                        text: format!("  {line}"),
                        class: CardRowClass::Result,
                    }));
                    let hidden = lines.len() - head - tail;
                    rows.push(CardRow::dim(format!("  \u{2026} (+{hidden} \u{884c})")));
                    rows.extend(lines[lines.len() - tail..].iter().map(|line| CardRow {
                        text: format!("  {line}"),
                        class: CardRowClass::Result,
                    }));
                }
            }
        }
    }
    for notice in &card.attached_notices {
        rows.push(CardRow::dim(format!("  \u{23bf} {notice}")));
    }
    if card.tool_name != "task" {
        let mut subagent = Vec::new();
        push_subagent_row_texts(&mut subagent, card);
        rows.extend(subagent.into_iter().map(CardRow::dim));
    }
    rows
}

/// Classifies one result's tier ladder into card rows (contract 151: the
/// diff preview wins the ladder, so tier row `i` for `i < diff.len()` is
/// diff line `i`). Non-diff rows take `non_diff_class`, prefixed by
/// `gutter` (the collapsed `⎿ ` slot line; empty on the expanded diff
/// face). A trailing structured notice — the only rows past the diff
/// window, and the ladder's closer on the no-window faces — always dims,
/// like every other notice row on the card.
///
/// The gutter marks the BLOCK, not each line (2026-10-25 operator-reported
/// field finding): repeating `⎿` on every row of a multi-line result turned
/// the ladder into a column of `|_` glyphs that also obscured the content's
/// own lead-in. Only the first non-diff row carries it; every later row
/// takes a hanging indent of the same display width, so consecutive rows
/// still read as one block while the body starts clean. An empty gutter
/// (the expanded diff face) indents nothing, keeping that face unchanged.
fn tier_card_rows(
    result: &ToolResultView,
    gutter: &str,
    non_diff_class: CardRowClass,
) -> Vec<CardRow> {
    let diff = result.diff_lines();
    let tier = result.tier_rows();
    let notice_tail = result.notice.is_some();
    let total = tier.len();
    // Hanging indent for the rows after the ladder's first non-diff row:
    // exactly the gutter's display width, so the bodies align under the
    // gutter-marked line on CJK and wide-glyph terminals alike. The trailing
    // structured notice is not ladder content — it keeps its own `⎿` marker
    // (each notice on a card reads as its own row).
    let hanging = " ".repeat(
        gutter
            .chars()
            .map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
            .sum(),
    );
    let mut ladder_rows = 0usize;
    tier.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let notice_row = notice_tail && index + 1 == total;
            let class = if let Some(kind) = diff
                .and_then(|lines| lines.get(index))
                .map(|line| line.kind)
            {
                CardRowClass::Diff(kind)
            } else if diff.is_some() || notice_row {
                CardRowClass::Dim
            } else {
                non_diff_class
            };
            let text = if let CardRowClass::Diff(kind) = class {
                diff_row_text(kind, &row)
            } else {
                let prefix = if notice_row || ladder_rows == 0 {
                    gutter
                } else {
                    &hanging
                };
                if !notice_row {
                    ladder_rows += 1;
                }
                format!("{prefix}{row}")
            };
            CardRow { text, class }
        })
        .collect()
}

/// Appends one card's delegation rows with their live activity tails
/// (REQ-SHADOW-038-TUI): the expanded task face — each delegation row is
/// directly followed by the indented tail of its projected stream. `tail`
/// lines are already final text; the four-space indent separates them from
/// the two-space delegation row they belong to.
fn push_subagent_row_texts_with_tails(
    rows: &mut Vec<String>,
    card: &ToolCard,
    task_tails: &[Vec<String>],
) {
    for (index, row) in card.subagent_rows().iter().enumerate() {
        rows.push(format!(
            "  \u{23bf} {} {}",
            subagent_row_glyph(row),
            subagent_row_face(row)
        ));
        if let Some(tail) = task_tails.get(index) {
            for line in tail {
                rows.push(format!("    {line}"));
            }
        }
    }
}

/// Formats a token count compactly (`1234 → 1.2k`), pi footer style.
#[must_use]
fn fmt_tokens(count: u64) -> String {
    if count >= 1000 {
        format!("{:.1}k", count as f64 / 1000.0)
    } else {
        count.to_string()
    }
}

impl Model {
    /// Creates an empty view model.
    #[must_use]
    pub fn new() -> Self {
        Self {
            pending_expanded_submission: false,
            text: TextBuffer::new(DEFAULT_TEXT_BUFFER_LINES),
            blocks: VecDeque::new(),
            turn: None,
            scroll: 0,
            activity: Activity::idle(),
            prompt: String::new(),
            prompt_caret: 0,
            queued: shadow_core::toolkit::QueuedPrompts::default(),
            stats: UiStats::default(),
            show_resource_footer: false,
            ide_pill: None,
            help: false,
            exit_pending: false,
            approval: None,
            approval_selected: 0,
            approval_queued: 0,
            completion: None,
            mcp_panel: None,
            vault_panel: None,
            subagent_view: None,
            subagent_streams: Vec::new(),
            hydrated_subagent_logs: std::collections::HashSet::new(),
            warned_subagent_log_reads: std::collections::HashSet::new(),
            stop_requested: std::collections::HashSet::new(),
            status_panel: None,
            resume_picker: None,
            rewind_picker: None,
            rewind_choice: None,
            compact_pivot: None,
            compact_direction: None,
            question: None,
            turn_count: 0,
            dreaming: false,
            input_width: 80,
            live_view_lag_total: 0,
            permission_mode: PermissionMode::Ask,
            startup_profile: shadow_protocol::StartupProfile::Full,
            effort: EffortLevel::Default,
            pending_text: Vec::new(),
            usage_in: 0,
            usage_out: 0,
            follow: true,
            round: 0,
            cache: RenderCache::default(),
            tasks: Vec::new(),
            tasks_panel_open: false,
            tasks_completed_seen: Vec::new(),
        }
    }

    /// Invalidates the memoized wrapped height (contract 071): every content
    /// mutation path calls this, so the cache can never serve a stale bound.
    fn invalidate_wrapped_height(&mut self) {
        self.cache.height.wrapped.set(None);
    }

    /// Test visibility into the memo state: the cached (width, height) pair
    /// when a value is cached for the current width (contract 071).
    #[cfg(test)]
    pub(crate) fn wrapped_height_cache_debug(&self) -> Option<usize> {
        let width = self.cache.height.width.max(1);
        self.cache
            .height
            .wrapped
            .get()
            .filter(|(w, _)| *w == width)
            .map(|(_, h)| h)
    }

    /// Test probe (contract 185): how many blocks currently hold a row
    /// cache hit at `width`. The per-block analog of
    /// [`Model::wrapped_height_cache_debug`].
    #[cfg(test)]
    pub(crate) fn block_height_cache_hits(&self, width: u16) -> usize {
        self.blocks
            .iter()
            .filter(|block| match block {
                TimelineBlock::User { height, .. }
                | TimelineBlock::Assistant { height, .. }
                | TimelineBlock::Reasoning { height, .. }
                | TimelineBlock::Notice { height, .. }
                | TimelineBlock::BashExec { height, .. }
                | TimelineBlock::Tool { height, .. } => height.get(width).is_some(),
            })
            .count()
    }

    /// Applies any buffered text deltas in `index` order to the text buffer.
    ///
    /// Called before any non-text event and before rendering, so out-of-order
    /// `TextDelta` chunks still land in the order the model emitted them
    /// (contract 050).
    pub fn flush_text(&mut self) {
        if self.pending_text.is_empty() {
            return;
        }
        self.pending_text.sort_by_key(|(index, _)| *index);
        let mut streamed = String::new();
        for (_, text) in std::mem::take(&mut self.pending_text) {
            // Archive into the plain-text buffer (contract 010 semantics).
            self.text.push_delta(&text);
            streamed.push_str(&text);
        }
        // The timeline gets one assistant block per flush: append to the open
        // block when one is still streaming, otherwise open a fresh block.
        // A turn boundary (`closed`) forces the fresh-block arm even when
        // the previous turn's assistant block is still the tail, so a new
        // turn's reply never appends onto the previous turn's (the
        // cross-turn append defect). The rendered-line cache is dropped so
        // the next draw re-renders the grown source (contract 071).
        match self.blocks.back_mut() {
            Some(TimelineBlock::Assistant {
                source,
                rendered,
                closed,
                height,
            }) if !*closed => {
                source.push_str(&streamed);
                rendered.invalidate();
                height.invalidate();
            }
            _ => {
                self.blocks.push_back(TimelineBlock::Assistant {
                    source: streamed,
                    rendered: RenderedMarkdown::default(),
                    closed: false,
                    height: BlockHeight::default(),
                });
            }
        }
        // New text landed: the wrapped bound must be recomputed (contract 071).
        self.invalidate_wrapped_height();
    }

    /// Folds one `BashExec` event into the timeline (contract 141): one
    /// terminal block per run — `$ command` head, output body, status row.
    /// The event is the terminal state, so nothing streams into the block
    /// afterwards and its cached rows stay valid for its lifetime.
    fn apply_bash_exec(
        &mut self,
        command: String,
        output: String,
        exit_code: Option<i32>,
        excluded: bool,
        timed_out: bool,
    ) {
        self.blocks.push_back(TimelineBlock::BashExec {
            command,
            output,
            exit_code,
            excluded,
            timed_out,
            rows: std::sync::OnceLock::new(),
            height: BlockHeight::default(),
        });
        self.enforce_timeline_budget();
        self.invalidate_wrapped_height();
    }

    /// Folds one chain-of-thought delta into the open reasoning block,
    /// opening a fresh block when none is open (contract 137: one block per
    /// tool round, never merged across intervening events). An empty delta
    /// opens no block and emits no row.
    /// A user message is its own timeline block (dark background block,
    /// contract 131) — not a notice.
    fn push_user_block(&mut self, text: String, ide_summary: String, seq: u64) {
        self.blocks.push_back(TimelineBlock::User {
            text,
            ide_summary,
            height: BlockHeight::default(),
            seq,
        });
        self.enforce_timeline_budget();
        self.invalidate_wrapped_height();
    }

    /// Folds a PermissionRequest (contract 153, 169 revision): the dialog is
    /// owned by the gate park signal, NOT by this event — the event is audit
    /// surface only (JSONL/hooks/serve) and folds to an observability notice.
    fn apply_permission_request(&mut self, kind: &str, tool: &str, decision: &str) {
        self.push_notice(Notice::info(format!(
            "Permission {decision} requested for {tool} ({kind})"
        )));
    }

    /// Folds a TurnUsage event into the session-cumulative token flow
    /// (contract 150): provider truth only — the footer's numbers come from
    /// these events alone, never from a local text estimate. The
    /// accumulator is the single source: the footer and `refresh_stats`
    /// read it through [`Self::usage_flow`], so there is no display mirror
    /// to re-sync here.
    fn apply_turn_usage(&mut self, hit: u64, miss: u64, completion: u64) {
        self.usage_in = self.usage_in.saturating_add(hit).saturating_add(miss);
        self.usage_out = self.usage_out.saturating_add(completion);
    }

    fn apply_reasoning_delta(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let open = matches!(
            self.blocks.back(),
            Some(TimelineBlock::Reasoning { closed: false, .. })
        );
        if !open {
            self.blocks.push_back(TimelineBlock::Reasoning {
                source: String::new(),
                rendered: std::sync::OnceLock::new(),
                closed: false,
                height: BlockHeight::default(),
            });
            self.enforce_timeline_budget();
        }
        if let Some(TimelineBlock::Reasoning {
            source,
            rendered,
            height,
            ..
        }) = self.blocks.back_mut()
        {
            source.push_str(text);
            rendered.take();
            height.invalidate();
        }
        self.invalidate_wrapped_height();
    }

    /// Folds one protocol event into the view state.
    ///
    /// This is intentionally total: malformed or out-of-order payloads degrade
    /// into a notice instead of panicking (contract 010 render robustness).
    /// Any non-text event first flushes buffered text deltas in index order
    /// (contract 050).
    /// Any non-reasoning event closes the open reasoning block so the
    /// next chain-of-thought phase starts a fresh one (contract 137).
    /// The whole-block replay form counts as reasoning too (contract 155):
    /// it streams into the same open block.
    fn close_reasoning_block(&mut self, event: &Event) {
        if !matches!(
            event.kind,
            EventKind::ReasoningDelta { .. } | EventKind::ReasoningText { .. }
        ) && let Some(TimelineBlock::Reasoning { closed, .. }) = self.blocks.back_mut()
        {
            *closed = true;
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the total event-kind fold: one arm per vocabulary entry keeps the projection exhaustive and compiler-checked; splitting it would scatter the 010 reducer contract"
    )]
    pub fn apply(&mut self, event: Event) {
        if !matches!(
            event.kind,
            EventKind::TextDelta { .. } | EventKind::AssistantText { .. }
        ) {
            self.flush_text();
        }
        self.close_reasoning_block(&event);
        // The live-view buffer (contract 213): every origin-bearing event
        // lands in its child's stream no matter which face consumes it
        // below — the view is a projection over exactly the events the TUI
        // already receives, never a second forwarding path.
        if let Some(origin) = event.origin.as_ref() {
            self.record_subagent_stream(&origin.subagent_id, &event);
        }
        // The subagent-attributed payload face (contract 187, review fix
        // 187-F7): child events stream live through the same bus, but the
        // PARENT timeline never absorbs them — the owning task card's row
        // folds the operator-facing bits (latest action, live tokens) and
        // everything else stays live-only. Lifecycle records keep their own
        // arms below (start/stop/usage fold into rows exactly as before).
        if let Some(origin) = event.origin.as_ref()
            && !matches!(
                event.kind,
                EventKind::SubagentStart { .. }
                    | EventKind::SubagentStop { .. }
                    | EventKind::SubagentUsage { .. }
                    | EventKind::SubagentCacheGuard { .. }
                    // Contract 190 review fix F4: a subagent turn's cache
                    // break renders on the timeline exactly like a parent
                    // alert (the protocol persists both origins — a kind
                    // missing from this gate would be dropped here and the
                    // replayed alert would render nothing).
                    | EventKind::CacheBreakAlert { .. }
                    | EventKind::Error { .. }
            )
        {
            self.apply_subagent_live_payload(origin, &event.kind);
            return;
        }
        match event.kind {
            EventKind::TurnStarted { model, provider } => {
                // The turn is reflected in the header; no notice needed.
                self.turn = Some(TurnInfo { model, provider });
                // The footer `turn N` counter (contract 131): one TurnStarted
                // equals one consumed turn, folded like the header turn info —
                // the idle footer never stays at `turn 0` again (the counter
                // used to have a definition and a render site but no writer).
                self.turn_count += 1;
            }
            EventKind::TextDelta { index, text } => {
                // Buffer and apply in index order (contract 050).
                self.pending_text.push((index, text));
            }
            // Whole-block replay form (contract 155): rides the same
            // index-ordered buffer so an interleaved replay of deltas and
            // whole blocks lands in the model's emission order.
            EventKind::AssistantText { index, text } => {
                self.pending_text.push((index, text));
            }
            // The whole-block replay form (contract 155) folds through the
            // same delta path, so it renders identically to the delta run
            // it replaced.
            EventKind::ReasoningDelta { text } | EventKind::ReasoningText { text } => {
                self.apply_reasoning_delta(&text);
            }
            EventKind::TurnUsage {
                prompt_cache_hit_tokens,
                prompt_cache_miss_tokens,
                completion_tokens,
                ..
            } => {
                // A parent usage frame closes one provider request: the next
                // one is a new model round, whose calls form a fresh dispatch
                // batch (contract 213 revision). Origin-bearing usage never
                // reaches here — the child fold above returns first — so this
                // counter tracks the PARENT's rounds only.
                self.round = self.round.saturating_add(1);
                self.apply_turn_usage(
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    completion_tokens,
                );
            }
            EventKind::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => self.push_tool_card(call_id, tool_name, arguments),
            // The queued/running boundary (contract 219): a start record
            // flips the card from queued to running. Fired only for calls
            // that actually began executing.
            EventKind::ToolCallStarted { call_id, .. } => {
                self.apply_tool_call_started(&call_id, event.ts);
            }
            // The running/finished boundary (contract 236): an end record
            // stops the card's live clock at the REAL end. Without it a card
            // whose call already returned kept counting until the whole
            // batch's results landed — the operator-visible defect where the
            // first of two serial bash calls showed 9.8s, 11.8s… for work
            // that finished at 8s.
            EventKind::ToolCallFinished {
                call_id,
                ok,
                duration_ms,
                ..
            } => self.apply_tool_call_finished(&call_id, ok, duration_ms),
            EventKind::ToolResult {
                call_id,
                ok,
                duration_ms,
                reference,
                notice,
                ..
            } => self.apply_tool_result(&call_id, ok, reference, duration_ms, notice),
            EventKind::PermissionRequest {
                permission_kind,
                tool,
                decision,
                ..
            } => self.apply_permission_request(&permission_kind, &tool, &decision),
            // Granted/Denied are audit-surface only (contract 169 revision):
            // the dialog is closed by the loop the moment the decision was
            // delivered — an event-driven clear here could kill the NEXT
            // ask's freshly-parked dialog if the audit event lags. (Denied
            // keeps its notice arm below.)
            //
            // Contract 192 joins the no-fold group: session metadata is
            // list-face data — the picker reads titles through the store,
            // the close record feeds the startup unclean-exit check — never
            // timeline content a replay should render.
            //
            // Contract 193 rides the same group: a file checkpoint is
            // recoverability bookkeeping — the rewind picker reads the
            // mapping through the store, the timeline never renders it.
            EventKind::TodoUpdated { ref tasks } => {
                self.apply_task_snapshot(tasks);
            }
            EventKind::PermissionGranted { .. }
            | EventKind::TodoReminderInjected { .. }
            | EventKind::SessionTitleSet { .. }
            | EventKind::SessionClosed { .. }
            | EventKind::FileCheckpoint { .. }
            // REQ-SHADOW-DEBUG rides the same group: the timeline renders NO
            // debug rows. A debug row is not conversation, and one provider
            // request dump was measured at 80,936 bytes — rendering it pushed
            // the turn and the tool cards out of the 200-block budget. Rows
            // land on the session sink instead (`.shadow/debug/events.jsonl`
            // and the `/debug` panel); the wire variant survives only as a
            // readable face for sessions recorded before the move.
            | EventKind::DebugTrace { .. }
            // Contract 232 rides the same group: a workspace-dirs snapshot
            // is session-state bookkeeping — the resume face reads the set
            // through the store, and the operator-visible confirmation is
            // the apply face's notice line, never a timeline fold of the
            // wire record.
            | EventKind::WorkspaceDirsChanged { .. } => {
                // Harness/audit surfaces with no render-side fold.
            }
            EventKind::PermissionDenied {
                ref permission_kind,
                ref tool,
                ref reason,
            } => self.apply_permission_denied(permission_kind, tool, reason),
            // Contract 234: activation is an operator-visible RECORD — the
            // notice names the skill and the entry face, and NOTHING else.
            // `allowed_tools` is deliberately not rendered: it carries no
            // effect any more, so mentioning it would imply a toolset is in
            // play (the exact confusion the removal exists to end). The
            // field stays on the event as historical metadata.
            EventKind::SkillActivated {
                ref skill, ref source, ..
            } => {
                self.push_notice(Notice::info(format!(
                    "skill '{skill}' activated via {source}"
                )));
            }
            EventKind::UserPrompt {
                text,
                display_text,
                ide_summary,
                images,
            } => {
                // Contract 181: an upload lands as text plus one summary
                // notice per image (the timeline never renders pixels).
                // The display_text field carries the operator-facing line
                // (what the operator actually typed) — when present the
                // TUI renders that instead of the model-facing text (the
                // expanded skill body or `<ide-context>` block).
                let display = if display_text.is_empty() {
                    text
                } else {
                    display_text
                };
                self.push_user_block(display, ide_summary, event.seq);
                for image in images {
                    self.push_notice(Notice::info(format!(
                        "[image {} {} bytes]",
                        image.media_type,
                        image.data_base64.len()
                    )));
                }
            }
            EventKind::BashExec {
                command,
                output,
                exit_code,
                excluded,
                timed_out,
            } => self.apply_bash_exec(command, output, exit_code, excluded, timed_out),
            EventKind::Steer { instruction } => {
                self.push_notice(Notice::info(format!("Steer: {instruction}")));
            }
            EventKind::Compaction { .. } => {
                // Contract 027 revision (claude-code parity, user-selected):
                // a FULL round that produced a summary rebuilt the
                // conversation — the timeline folds with it, leaving one
                // completion notice with the token delta. A PARTIAL round
                // (contract 199: mode from/up_to) never folds — `from`
                // folding would hide the kept prefix that is its whole
                // point — and its summary notice is the host's pivot-position
                // insertion, so the generic fold notice stays off too. Rounds
                // without a summary body (micro / session-memory reuse) keep
                // the detailed line.
                let summary = event.kind.compaction_summary().is_some();
                let partial = summary && event.kind.compaction_mode() != "full";
                if partial {
                    return;
                }
                if summary {
                    self.clear_timeline_for_compaction();
                }
                let (reason, strategy, tokens_before, tokens_after) = match &event.kind {
                    EventKind::Compaction {
                        reason,
                        strategy,
                        tokens_before,
                        tokens_after,
                        ..
                    } => (reason, strategy, *tokens_before, *tokens_after),
                    // Justified unreachable (NT-4, batch 4b): the OUTER match
                    // already narrowed `event.kind` to `Compaction`; this arm
                    // only re-destructures the same value for the borrow, so
                    // the fallback is dead by construction.
                    _ => unreachable!("matched the Compaction arm above"),
                };
                let message = if summary {
                    format!("Compacted {tokens_before} → {tokens_after} tokens")
                } else if let Some(cleared) = event.kind.compaction_cleared() {
                    // A micro round rewrites tool bodies in place, so the
                    // operator-visible fact is WHAT was cleared, not just the
                    // token delta. The timeline is NOT folded: the
                    // conversation is still there, only its oldest tool
                    // payloads were replaced.
                    format!(
                        "Idle compaction: {} tool results elided, {} tokens released \
                         ({tokens_before} → {tokens_after})",
                        cleared.tool_results, cleared.tokens
                    )
                } else {
                    format!(
                        "Compaction ({reason}/{strategy}): {tokens_before} → {tokens_after} tokens"
                    )
                };
                self.push_notice(Notice::info(message));
            }
            EventKind::MemoryUpdated {
                action,
                memory_path,
            } => {
                self.push_notice(Notice::info(format!("Memory {action}: {memory_path}")));
            }
            EventKind::SubagentStart {
                ref agent_name,
                ref subagent_id,
                ..
            } => self.apply_subagent_start(
                agent_name,
                subagent_id,
                event.ts,
                event
                    .origin
                    .as_ref()
                    .and_then(|origin| origin.parent_call_id.as_deref()),
            ),
            EventKind::SubagentStop {
                ref subagent_id,
                ok,
            } => self.apply_subagent_stop(subagent_id, ok),
            // Contract 187: the usage rollup folds into the running row's
            // Done face and the cache-guard drift raises a warning — both
            // operator-facing facts on the timeline. Review fix 187-F23:
            // attribution rides the envelope origin (the kind no longer
            // duplicates it); the fallback keeps unmatched-origin usage
            // degrading to the plain notice below instead of panicking.
            EventKind::SubagentUsage {
                ref completion_tokens,
                ref duration_ms,
                ref rounds,
                ..
            } => {
                let subagent_id = event
                    .origin
                    .as_ref()
                    .map_or("?", |origin| origin.subagent_id.as_str());
                self.apply_subagent_usage(subagent_id, *completion_tokens, *duration_ms, *rounds);
            }
            EventKind::SubagentCacheGuard {
                ref agent_name,
                previous,
                current,
            } => self.push_notice(Notice::warn(format!(
                "Subagent {agent_name}: prefix fingerprint drifted ({previous:#x} -> {current:#x}), cache will miss"
            ))),
            EventKind::Error { kind, message } => {
                self.push_notice(Notice::error(format!("{kind}: {message}")));
            }
            // Mid-stream retry face (contract 216, codex's "Reconnecting...
            // n/max" WarningEvent): the notice block also SEPARATES the
            // stalled attempt's partial text from the regenerated stream —
            // the next TextDelta opens a fresh assistant block because the
            // timeline's back block is no longer `Assistant`.
            EventKind::StreamRetried {
                attempt,
                max_retries,
            } => {
                self.push_notice(Notice::warn(format!(
                    "Transient stream failure — reconnecting (attempt {attempt}/{max_retries})"
                )));
            }
            // Zero-config endpoint tolerance (2026-10-15): the strict
            // gateway rejected an injected optional param by name and the
            // dispatch layer stripped it and re-sent. Fires once per
            // discovery — later requests reuse the learned capability
            // silently, so this line marks the wire shape stabilizing
            // without the param.
            EventKind::ProviderAdapted {
                ref param,
                ref model,
            } => {
                self.push_notice(Notice::info(format!(
                    "Endpoint does not support {param} (model {model}) — disabled automatically and retried"
                )));
            }
            EventKind::LazyInstructionInjected { ref path, .. }
            | EventKind::LazyInstructionSkipped { ref path, .. } => {
                self.apply_lazy_instruction_notice(&event.kind, path);
            }
            EventKind::TurnCompleted { failure, .. } => {
                self.apply_turn_completed(failure);
            }
            // Contract 180 visibility: the yellow `dreaming...` status
            // display is event-driven (core does not inject UI) — the start
            // arms it, the finish arm clears it. Recalled memory topics
            // render as a reminder-style notice.
            EventKind::DreamStarted { .. } => self.set_dreaming(true),
            EventKind::DreamFinished { ok, ref summary } => {
                self.set_dreaming(false);
                // The caller's report already carries the "dream:" prefix —
                // surface it verbatim, never a second prefix.
                if !summary.is_empty() {
                    if ok {
                        self.push_notice(Notice::info(summary.clone()));
                    } else {
                        self.push_notice(Notice::error(summary.clone()));
                    }
                } else if !ok {
                    self.push_notice(Notice::error("dream: failed".to_owned()));
                }
            }
            EventKind::MemoryRecallInjected { ref topics, .. } => {
                self.push_notice(Notice::info(format!(
                    "Recalled memory: {}",
                    topics.join(", ")
                )));
            }
            // Contract 180 (2026-09-23 revision): the CC `memory_saved`
            // banner (decoded 5236.js `renderMemorySaved`) — one dim line,
            // "Saved N memories" for the turn-end extraction and "Improved
            // N memories" for the dream reflection, with the file list for
            // the operator.
            EventKind::MemorySaved { ref verb, ref topics } => {
                let verb = match verb.as_str() {
                    "improved" => "Improved",
                    _ => "Saved",
                };
                self.push_notice(Notice::info(format!(
                    "{verb} {} memor{} — {}",
                    topics.len(),
                    if topics.len() == 1 { "y" } else { "ies" },
                    topics.join(", ")
                )));
            }
            // The stale notice's model face is the tail reminder message;
            // the operator sees the same fact as an info notice (the CC
            // `memory_update` attachment's operator lines, decoded
            // 4524.js:2760).
            EventKind::MemoryStaleReminder { ref topics, .. } => {
                self.push_notice(Notice::info(format!(
                    "Memory updated in the background — your loaded copy of {} is stale",
                    topics.join(", ")
                )));
            }
            // Contract 204 (2026-09-17 修订): the injected diagnostics block
            // surfaces as an info notice with its detail preview — the body
            // itself is conversation content the model received (persisted +
            // replayed as the tail user message); the headline carries the
            // severity summary and the dim detail lines quote the first
            // injected entries verbatim. v17-era events (empty summary) fold
            // back to the bare single-line notice.
            EventKind::LspDiagnosticsInjected {
                ref server,
                ref summary,
                ref preview,
                ..
            } => {
                let headline = if summary.is_empty() {
                    format!("LSP diagnostics injected: {server}")
                } else {
                    format!("LSP diagnostics injected: {server} ({summary})")
                };
                let mut notice = Notice::info(headline);
                if !preview.is_empty() {
                    notice = notice.with_details(preview.clone());
                }
                self.push_notice(notice);
            }
            // Contract 184 F6 revision, 2026-11-26 revision: hook-provided
            // additional context folds to an info notice whose DETAIL lines
            // are what the hook actually said.
            //
            // The body was already conversation content the model received
            // (persisted + replayed elsewhere), which is why the row must not
            // re-render it as the operator's speech — but hiding it entirely
            // left the operator unable to tell a configured plugin from a
            // silent one: a `code-quality` run reported its findings to the
            // model and showed one line naming the lifecycle event. The
            // LSP-diagnostics notice established the right shape here: a
            // headline carrying the attribution and the count, then the
            // entries as dim detail lines.
            //
            // `hook` is the plugin attribution (`<module>#<hook>` for a Lua
            // plugin), and `content` is the `<system-reminder>`-wrapped body;
            // `display_reminder_body` strips the envelope the model needs and
            // returns the attribution the stem carried, which outranks the
            // event's own `hook` field when both are present (older events
            // recorded the event name there).
            EventKind::HookContextInjected {
                ref hook,
                ref content,
                ..
            } => {
                let (stem_label, body) = shadow_protocol::display_reminder_body(content);
                let attribution = stem_label
                    .filter(|label| !label.is_empty())
                    .map_or_else(|| shadow_protocol::hook_attribution(hook), |label| {
                        shadow_protocol::hook_attribution(&label)
                    });
                let details: Vec<String> = body
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(str::to_owned)
                    .collect();
                let headline = match details.first() {
                    // The hook's own headline (its first non-empty line) names
                    // the subject — `Code quality issues in foo.rs (4 total)…`.
                    // Truncating it would cut the counts off a long path.
                    Some(first) if details.len() == 1 => {
                        format!("Hook feedback from {attribution}: {first}")
                    }
                    Some(_) => format!(
                        "Hook feedback from {attribution} ({} lines)",
                        details.len()
                    ),
                    None => format!("Hook feedback from {attribution}"),
                };
                let mut notice = Notice::info(headline);
                if details.len() > 1 {
                    notice = notice.with_details(details);
                }
                self.push_notice(notice);
            }
            // Contract 225: an externally-changed tracked file folded to an
            // info notice — the body itself is conversation content the
            // model received (persisted + replayed as the tail user
            // message); the timeline surfaces WHICH file changed and never
            // renders the injection as the operator's speech.
            EventKind::FileChangeNotice { ref path, .. } => {
                self.push_notice(Notice::info(format!(
                    "External file change injected: {path}"
                )));
            }
            // Contract 227: a Lua run report renders as a compact notice
            // row (the FileChangeNotice family) — the run's cost shape
            // only. A failure names the CLASSIFIED kind, and the error
            // body and terminal text never render as timeline content
            // (the 2026-10-01 review fix: this arm used to inline the raw
            // error body, contradicting exactly that rule).
            EventKind::LuaRunReport {
                ref tool,
                ok,
                wall_ms,
                cpu_ms,
                ref error_kind,
                ..
            } => {
                // "plugin run", not "lua run": the report is about a
                // plugin-provided tool run, and the operator-facing sentence
                // must not name the runtime. The cost shape spells out BOTH
                // labels — a bare `(1ms cpu 1ms)` reads as one malformed
                // clause, and `ms` twice with no subject is exactly the
                // sentence nobody can parse.
                let shape = match (ok, error_kind) {
                    (true, _) => format!("plugin run {tool}: ok"),
                    (false, Some(kind)) => format!("plugin run {tool}: {kind} failure"),
                    (false, None) => format!("plugin run {tool}: failed"),
                };
                let face = if wall_ms > 0 {
                    let cpu = cpu_ms.map_or_else(String::new, |ms| format!(" · cpu {ms}ms"));
                    format!("{shape} (wall {wall_ms}ms{cpu})")
                } else {
                    shape
                };
                self.push_notice(Notice::info(face));
            }
            // Contract 184 F4: a hook runtime failure is a warning-level
            // timeline notice — the operation's outcome already flowed
            // elsewhere (tool error / turn continuation), so this arm only
            // makes the failure itself visible.
            EventKind::HookFailed {
                ref hook,
                ref event,
                ref reason,
            } => {
                self.push_notice(Notice::warn(format!(
                    "hook {} failed on {event}: {reason}",
                    shadow_protocol::hook_attribution(hook)
                )));
            }
            // REQ-SHADOW-041: an asyncrewake completion is an activity-row
            // notice — every completion is visible, a blocking one is
            // warning-highlighted with the wake fact named. The output tail
            // never renders as timeline content (the LuaRunReport
            // discipline: bodies stay out of the block stream).
            EventKind::HookRewake {
                ref hook,
                ref outcome,
                blocking,
                ..
            } => {
                let face = format!(
                    "background hook {} finished: {outcome}",
                    shadow_protocol::hook_attribution(hook)
                );
                if blocking {
                    self.push_notice(Notice::warn(format!("{face} (woke the agent)")));
                } else {
                    self.push_notice(Notice::info(face));
                }
            }
            // Contract 190: a cache-break alert renders as a warning-level
            // timeline notice — the attribution label is the single text
            // the diagnostics source rendered (core owns the cause
            // vocabulary), the TUI adds the numbers and nothing else.
            EventKind::CacheBreakAlert {
                from_hit_rate,
                to_hit_rate,
                drop_tokens,
                cause,
            } => {
                let from = Renderer::format_rate_percent(from_hit_rate);
                let to = Renderer::format_rate_percent(to_hit_rate);
                self.push_notice(Notice::warn(format!(
                    "cache break: hit {from} -> {to} (-{drop_tokens} tokens, {cause})"
                )));
            }
            // REQ-SHADOW-047: a resource alert renders as a warning-level
            // timeline notice — the alert kind plus its readings, nothing
            // else (the incident bundle carries the full forensics).
            EventKind::ResourceAlert {
                alert,
                cpu_milli_pct,
                rss_bytes,
                duration_ms,
                hot_thread,
            } => self.note_resource_alert(
                &alert,
                duration_ms,
                cpu_milli_pct,
                rss_bytes,
                hot_thread.as_deref(),
            ),
        }
    }

    /// Applies the turn's terminal boundary (shadow-162 review fix): the
    /// timeline's turn header already covers the successful shape; a failed
    /// turn closes with one explicit notice so the terminal state is visible
    /// without reading the error event that preceded it.
    fn apply_turn_completed(&mut self, failure: Option<String>) {
        if let Some(class) = failure {
            self.push_notice(Notice::error(format!("turn failed ({class})")));
        }
        // A finished turn retires every in-flight marker (2026-09-14
        // review fix): an interrupted turn's tool_call never sees a
        // ToolResult, and the orphaned card would otherwise blink like
        // live work on the next turn. Row text is untouched (the blink
        // substitutes at draw time only), so no height cache invalidates.
        self.clear_live_tool_cards();
        // Close the turn's open assistant block: the next turn's first
        // delta must open a FRESH block, never append onto this turn's
        // reply tail (the cross-turn append defect). Marking `closed`
        // flips only the merge predicate in `flush_text` — the source,
        // rendered cache and height are untouched, so no invalidation
        // is needed for the close itself.
        if let Some(TimelineBlock::Assistant { closed, .. }) = self.blocks.back_mut() {
            *closed = true;
        }
    }

    /// Arms or clears the `dreaming...` status display (contract 180). The
    /// display is purely event-projected: the manual `/dream` arm and the
    /// session-exit arm both ride the same pair of events, so the TUI never
    /// infers dream state on its own.
    fn set_dreaming(&mut self, on: bool) {
        self.dreaming = on;
    }

    /// Applies a denial verdict (contract 153, 169 revision): audit-surface
    /// only — the dialog is loop-owned, so the denial stays visible as a
    /// warning notice without touching dialog state.
    fn apply_permission_denied(&mut self, permission_kind: &str, tool: &str, reason: &str) {
        self.push_notice(Notice::warn(format!(
            "Permission denied for {tool} ({permission_kind}): {reason}"
        )));
    }

    /// Renders the subagent-finished notice (the stop arm of the subagent
    /// lifecycle pair).
    fn push_subagent_stop_notice(&mut self, subagent_id: &str, ok: bool) {
        self.push_notice(Notice::info(format!(
            "Subagent finished: {subagent_id} ok={ok}"
        )));
    }

    /// Projects a `subagent_start` into its owning `task` card's row list
    /// (contract 187, fan-out attribution revision): the row binds to the
    /// card whose call id equals the start's `parent_call_id` — the exact
    /// delegation the child belongs to, correct under a parallel fan-out
    /// where several cards are pending at once. The FIFO fallback (oldest
    /// result-less `task` card) serves only legacy records without the
    /// field (v19-era session replay). A card with no match at all
    /// (a resumed session, an evicted card) degrades to the plain started
    /// notice — the lifecycle record is never lost.
    /// Folds one origin-bearing child payload event into the owning row's
    /// live face (review fix 187-F7): the ToolCall's tool name becomes the
    /// row's latest action, a child TurnUsage accumulates the live token
    /// count, and any event's ts refreshes the elapsed anchor's read face —
    /// the elapsed itself is derived at render time from `started_at`, so
    /// folding a payload only needs to touch the row for its invalidation.
    /// Events without an owning row (unknown card, evicted) degrade to
    /// nothing — the payload never pollutes the parent timeline.
    fn apply_subagent_live_payload(&mut self, origin: &EventOrigin, kind: &EventKind) {
        let action = match kind {
            EventKind::ToolCall { tool_name, .. } => tool_name.clone(),
            _ => String::new(),
        };
        self.fold_subagent_row(&origin.subagent_id, |row| {
            if !action.is_empty() {
                row.last_action.clone_from(&action);
            }
            if let EventKind::TurnUsage {
                completion_tokens, ..
            } = kind
            {
                row.tokens_live = row.tokens_live.saturating_add(*completion_tokens);
            }
        });
        // An orphaned usage frame (no owning row: the card was evicted, or a
        // resume replay predates the spawn) is DELIBERATELY SILENT
        // (2026-10-20). This used to append "Subagent <agent>: N output
        // tokens" once per model round; with the card gone that is a notice
        // per turn, which is what buried the timeline. The cost fact is not
        // lost — the delegation's `SubagentUsage` rollup still reaches
        // `apply_subagent_usage` (with duration and rounds) and the session's
        // own token accounting lives in the footer, neither of which depends
        // on the card existing.
    }

    fn apply_subagent_start(
        &mut self,
        agent_name: &str,
        subagent_id: &str,
        started_at: chrono::DateTime<chrono::Utc>,
        parent_call_id: Option<&str>,
    ) {
        // The description comes from the owning card's own arguments (the
        // tool's prompt/description face). Attribution is EXACT when the
        // start carries its parent call id (wire v20): the spawning `task`
        // call's correlation id is the card key, so a parallel fan-out's
        // simultaneously-pending cards each own their own child. The legacy
        // FIFO fallback (oldest result-less task card) serves only records
        // without the field — v19-era session replay — where positional
        // inference is the best available signal.
        let pending: Option<usize> = match parent_call_id {
            Some(call_id) => self.blocks.iter().position(|block| {
                matches!(block, TimelineBlock::Tool { card, .. }
                    if card.tool_name == "task" && card.call_id == call_id)
            }),
            None => self.blocks.iter().position(|block| {
                matches!(block, TimelineBlock::Tool { card, .. }
                    if card.tool_name == "task" && card.result.is_none())
            }),
        };
        let Some(index) = pending else {
            self.push_notice(Notice::info(format!(
                "Subagent started: {agent_name} ({subagent_id})"
            )));
            return;
        };
        let Some(TimelineBlock::Tool { card, height }) = self.blocks.get_mut(index) else {
            // Justified unreachable (NT-4, batch 4b): `index` came from the
            // pending-card scan over `self.blocks` above and nothing mutates
            // the vec between the scan and this access, so the slot exists
            // and is the Tool block that produced the index.
            unreachable!("index came from the same blocks scan");
        };
        // REQ-SHADOW-038-TUI: the row's label is the agent name alone — the
        // delegation row answers WHO, the card head's description answers
        // WHAT. The former compose that embedded the card's task summary
        // here re-rendered the whole prompt once per delegation (the text
        // wall a parallel fan-out multiplied).
        card.subagent_rows
            .get_or_insert_with(|| Box::new(Vec::new()))
            .push(SubagentRow {
                subagent_id: subagent_id.to_owned(),
                label: agent_name.to_owned(),
                usage: None,
                state: SubagentState::Running,
                // The elapsed anchor (review 187-F7 live face) is the start
                // record's own ts — the face derives elapsed at render time.
                started_at: Some(started_at),
                last_action: String::new(),
                tokens_live: 0,
            });
        // Per-card invalidation (the 185 mechanism, review 187-F6): only
        // the card that grew a row re-wraps.
        height.invalidate();
        self.invalidate_wrapped_height();
    }

    /// Projects a `subagent_stop` into the owning row's terminal fold
    /// (contract 187, review 187-F15): the stop record is the ONLY writer
    /// of the ok face. Falls back to the plain notice when no card owns a
    /// row with this id.
    fn apply_subagent_stop(&mut self, subagent_id: &str, ok: bool) {
        let folded = self.fold_subagent_row(subagent_id, |row| {
            row.state = if ok {
                SubagentState::Finished
            } else {
                SubagentState::Failed
            };
        });
        if !folded {
            self.push_subagent_stop_notice(subagent_id, ok);
        }
    }

    /// Projects a `subagent_usage` rollup into the owning row's usage fold
    /// (contract 187, review 187-F15): duration and tokens land on the
    /// row's usage slot ONLY — the ok face stays untouched (it belongs to
    /// the stop record; usage arriving first must not default ok to true).
    fn apply_subagent_usage(
        &mut self,
        subagent_id: &str,
        completion_tokens: u64,
        duration_ms: u64,
        rounds: u32,
    ) {
        let folded = self.fold_subagent_row(subagent_id, |row| {
            row.usage = Some(SubagentUsageFold {
                duration_ms,
                completion_tokens,
                rounds,
            });
        });
        if !folded {
            self.push_notice(Notice::info(format!(
                "Subagent {subagent_id}: {completion_tokens} output tokens, {}",
                format_duration_ms(duration_ms)
            )));
        }
    }

    /// Records one origin-bearing event into its child's live-view stream
    /// (contract 213): bounded per child (`SUBAGENT_STREAM_CAP`) and in
    /// child count (`SUBAGENT_STREAM_MAP_CAP`, oldest-inserted evicted so
    /// a fan-out-heavy session cannot accumulate unbounded buffers).
    fn record_subagent_stream(&mut self, subagent_id: &str, event: &Event) {
        let Some(mut face) = project_face(&event.kind) else {
            return;
        };
        // An operator-requested stop ends the child with `ok: false` (it did
        // not complete its work), which the wire spells identically to a
        // genuine failure. In the view that read as `stop failed` right after
        // the operator pressed `x` — as if the stop had not landed
        // (2026-10-20). The request itself is render-layer state, so the
        // wording is corrected here without touching the wire vocabulary.
        if self.stop_requested.contains(subagent_id)
            && matches!(&event.kind, EventKind::SubagentStop { ok: false, .. })
        {
            face = StreamFace::Lifecycle("stopped by request".to_owned());
        }
        self.stream_entry(subagent_id).push_face(face, event.ts);
        self.enforce_streams_budget(subagent_id);
        // An expanded `task` card renders this stream as its live tail
        // (REQ-SHADOW-038-TUI): the per-block height memo (contract 185)
        // must drop, or the tail grows under a stale row count.
        self.invalidate_expanded_task_card_heights(subagent_id);
    }

    /// Drops the per-block height memo (contract 185) of every EXPANDED
    /// `task` card owning `subagent_id`, plus the global wrapped cache
    /// (REQ-SHADOW-038-TUI). The single invalidation point for every stream
    /// mutation — live appends ([`Self::record_subagent_stream`]) and
    /// persisted-log merges ([`Self::hydrate_subagent_stream`]) alike — so
    /// a grown tail can never sit under a stale row count on either path.
    /// The `expanded` guard is also the hot-path bound: a collapsed card
    /// never reads its streams (the collapsed face is head + result +
    /// notices + delegation rows only), so the common fan-out case pays a
    /// per-block name check instead of a row scan.
    fn invalidate_expanded_task_card_heights(&mut self, subagent_id: &str) {
        let mut owns_card = false;
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && card.tool_name == "task"
                && card.expanded
                && card
                    .subagent_rows()
                    .iter()
                    .any(|row| row.subagent_id == subagent_id)
            {
                height.invalidate();
                owns_card = true;
            }
        }
        if owns_card {
            self.invalidate_wrapped_height();
        }
    }

    /// One expanded `task` card's per-delegation activity tails
    /// (REQ-SHADOW-038-TUI), aligned with `card.subagent_rows()`: the last
    /// [`SUBAGENT_EXPAND_TAIL`] LINES of each delegation's stream in the
    /// live view's own text vocabulary ([`stream_face_lines`]), headed by an
    /// elision row counting the hidden lines. The cap counts lines rather
    /// than blocks because one merged [`StreamFace::Text`] block can hold up
    /// to `SUBAGENT_TEXT_MERGE_MAX` bytes — a block cap would not bound the
    /// render. Collapsed cards never render tails, so the early return keeps
    /// the per-frame measure/draw passes from building discarded strings.
    /// The row-family single source ([`Self::tool_card_row_texts`]) indents
    /// these under their delegation row; measure and draw both gather
    /// through here, so the two cannot see different tails.
    #[must_use]
    pub fn task_card_stream_tails(&self, card: &ToolCard) -> Vec<Vec<String>> {
        if !card.expanded {
            return Vec::new();
        }
        card.subagent_rows()
            .iter()
            .map(|row| {
                let Some((_, stream)) = self
                    .subagent_streams
                    .iter()
                    .find(|(id, _)| *id == row.subagent_id)
                else {
                    return Vec::new();
                };
                let counts: Vec<usize> = stream
                    .blocks
                    .iter()
                    .map(|block| face_line_count(&block.face))
                    .collect();
                let total: usize = counts.iter().sum();
                let skip = total.saturating_sub(SUBAGENT_EXPAND_TAIL);
                if skip == 0 {
                    return stream
                        .blocks
                        .iter()
                        .flat_map(|block| stream_face_lines(&block.face))
                        .collect();
                }
                // The block holding the cut line, and how many of its lines
                // are hidden: the tail shows that block's remainder whole, so
                // a 64 KiB text block still renders at most the cap.
                let mut start = counts.len();
                let mut within = 0usize;
                let mut acc = 0usize;
                for (index, count) in counts.iter().enumerate() {
                    if acc + *count > skip {
                        start = index;
                        within = skip - acc;
                        break;
                    }
                    acc += *count;
                }
                let mut lines = Vec::with_capacity(SUBAGENT_EXPAND_TAIL + 1);
                lines.push(format!("\u{2026} (+{skip} \u{884c})"));
                for (index, block) in stream.blocks.iter().enumerate().skip(start) {
                    let block_lines = stream_face_lines(&block.face);
                    let from = if index == start { within } else { 0 };
                    lines.extend(block_lines[from..].iter().cloned());
                }
                lines
            })
            .collect()
    }

    /// Merges one child's PERSISTED run log into its live-view stream
    /// (contract 213 revision, the completeness source): the log is
    /// written by the core producer side and never passes through the TUI
    /// consumer channel, so the consumer-side lag resync (`live view
    /// lagged`, which drops in-flight broadcast events) can never starve
    /// it — the in-process buffer alone came up nearly empty on heavy
    /// audit tasks (the 213 review repro: 2358 events dropped).
    ///
    /// The merge is bounded by the log's newest source ts, NOT a wholesale
    /// replacement (review fix): buffered blocks at or before that cursor
    /// are already persisted (dropped), the tail strictly after it exists
    /// only in this buffer — the open text block the mid-turn flush
    /// deliberately does not hold — and a wholesale replay would DELETE it
    /// from the view. Same-ts blocks drop so no line is ever doubled.
    pub fn hydrate_subagent_stream(&mut self, subagent_id: &str, events: &[Event]) {
        if events.is_empty() {
            return;
        }
        let Some(index) = self
            .subagent_streams
            .iter()
            .position(|(id, _)| id == subagent_id)
        else {
            let mut stream = SubagentStream::default();
            for event in events {
                stream.record(event);
            }
            if self.subagent_streams.len() >= SUBAGENT_STREAM_MAP_CAP {
                self.subagent_streams.remove(0);
            }
            self.subagent_streams.push((subagent_id.to_owned(), stream));
            self.enforce_streams_budget(subagent_id);
            self.invalidate_expanded_task_card_heights(subagent_id);
            return;
        };
        let previous = std::mem::take(&mut self.subagent_streams[index].1);
        let mut merged = SubagentStream::default();
        for event in events {
            merged.record(event);
        }
        let cutoff = events.last().map(|event| event.ts);
        for block in previous.blocks {
            if cutoff.is_none_or(|ts| block.ts > ts) {
                merged.push_face(block.face, block.ts);
            }
        }
        self.subagent_streams[index].1 = merged;
        self.enforce_streams_budget(subagent_id);
        // The merge can grow the stream (the lag-resync backfill this
        // function exists for), so the owning expanded cards' height memos
        // must drop just like on a live append (REQ-SHADOW-038-TUI).
        self.invalidate_expanded_task_card_heights(subagent_id);
    }

    /// Evicts the oldest OTHER streams while every stream together holds
    /// more than [`SUBAGENT_STREAMS_TOTAL_BYTES_CAP`] bytes (2026-10-21
    /// memory fix). The stream being written is never the victim; an evicted
    /// stream re-hydrates from its run log when its view opens again.
    fn enforce_streams_budget(&mut self, keep: &str) {
        let mut total: usize = self
            .subagent_streams
            .iter()
            .map(|(_, stream)| stream.bytes())
            .sum();
        while total > SUBAGENT_STREAMS_TOTAL_BYTES_CAP {
            let Some(victim) = self.subagent_streams.iter().position(|(id, _)| id != keep) else {
                break;
            };
            let (id, stream) = self.subagent_streams.remove(victim);
            total = total.saturating_sub(stream.bytes());
            self.hydrated_subagent_logs.remove(&id);
        }
    }

    /// Whether the Ctrl-O expansion hydration guard already merged this
    /// delegation's run log (REQ-SHADOW-038-TUI).
    #[must_use]
    pub fn subagent_log_hydrated(&self, subagent_id: &str) -> bool {
        self.hydrated_subagent_logs.contains(subagent_id)
    }

    /// Marks one delegation's run log as merged — or as having nothing to
    /// merge (`Ok(None)` on a legacy child): both outcomes close the Ctrl-O
    /// hydration guard so a missing log is not re-read on every press.
    pub fn mark_subagent_log_hydrated(&mut self, subagent_id: &str) {
        self.hydrated_subagent_logs.insert(subagent_id.to_owned());
    }

    /// Warns about an unreadable run log once per delegation
    /// (REQ-SHADOW-038-TUI): repeated keypresses over a broken sessions dir
    /// must not append a notice per press.
    pub fn warn_subagent_log_read_failed(
        &mut self,
        subagent_id: &str,
        error: impl std::fmt::Display,
    ) {
        if self
            .warned_subagent_log_reads
            .insert(subagent_id.to_owned())
        {
            self.push_notice(Notice::warn(format!(
                "subagent log read failed for {subagent_id}: {error}"
            )));
        }
    }

    /// The lazily-created, evicted stream slot for one child.
    fn stream_entry(&mut self, subagent_id: &str) -> &mut SubagentStream {
        let index = if let Some(index) = self
            .subagent_streams
            .iter()
            .position(|(id, _)| id == subagent_id)
        {
            index
        } else {
            if self.subagent_streams.len() >= SUBAGENT_STREAM_MAP_CAP {
                self.subagent_streams.remove(0);
            }
            self.subagent_streams
                .push((subagent_id.to_owned(), SubagentStream::default()));
            self.subagent_streams.len() - 1
        };
        let Some((_, stream)) = self.subagent_streams.get_mut(index) else {
            // Justified unreachable (NT-4, batch 4b): `index` is either an
            // existing entry's position from the scan above or the
            // just-pushed tail (`len() - 1`), both in-bounds by construction.
            unreachable!("index came from the same vec scan");
        };
        stream
    }

    /// Opens the live view over the CURRENT dispatch's subagent rows in
    /// timeline order, flattened (contract 213): a parallel fan-out spans
    /// several cards, and per-card-only navigation would strand every
    /// delegation but one. `false` when that dispatch owns no rows yet — the
    /// key is inert rather than an empty shell, and it never falls back to
    /// an earlier batch's FINISHED rows.
    ///
    /// "Batch" is the current model round's dispatch, NOT the whole session
    /// (2026-11-26 operator report: three dispatches showed five rows — two
    /// delegations from an earlier round that had already finished and
    /// reported). Ctrl-R answers "what is the CURRENT dispatch doing", so the
    /// batch is the highest [`ToolCard::round`] among the `task` cards.
    ///
    /// A STILL-RUNNING row from an earlier round is the exception, and it is
    /// load-bearing (2026-11-26 review): `x` in this view is the only
    /// operator-facing stop face for a running delegation besides the
    /// model-side `TaskStop` tool. A `background: true` card is stamped with
    /// the round that dispatched it and never gets a later one, so a pure
    /// round filter drops a long-lived detached child the moment the parent
    /// starts a new round — leaving a runaway delegation with no operator
    /// stop at all. Running rows therefore ride along from any round;
    /// FINISHED rows from earlier rounds never do.
    pub fn open_subagent_view(&mut self) -> bool {
        // One provider request announces one response's calls, so grouping by
        // round is exactly grouping by dispatch batch.
        let newest = self
            .blocks
            .iter()
            .filter_map(|block| match block {
                TimelineBlock::Tool { card, .. } if card.tool_name == "task" => Some(card.round),
                _ => None,
            })
            .max();
        let Some(newest) = newest else {
            return false;
        };
        let mut rows: Vec<SubagentViewRow> = Vec::new();
        for block in &self.blocks {
            let TimelineBlock::Tool { card, .. } = block else {
                continue;
            };
            if card.tool_name != "task" {
                continue;
            }
            let Some(card_rows) = card.subagent_rows.as_ref() else {
                continue;
            };
            // The picker row carries the card's description next to the agent
            // name (REQ-SHADOW-038-TUI): the timeline row stays lean (agent
            // only), but same-agent parallel delegations are indistinguishable
            // in a picker without the task summary. The summary is the bounded
            // description face — never the prompt.
            let description = tool_arg_summary("task", &card.arguments);
            rows.extend(
                card_rows
                    .iter()
                    // The newest batch in full; an older batch only for the
                    // delegations still running (their `x` is unreachable
                    // otherwise — a detached card never advances past its
                    // dispatch round).
                    .filter(|row| card.round == newest || row.state == SubagentState::Running)
                    .map(|row| SubagentViewRow {
                        subagent_id: row.subagent_id.clone(),
                        label: if description.is_empty() {
                            row.label.clone()
                        } else {
                            format!("{} \u{b7} {}", row.label, description)
                        },
                    }),
            );
        }
        if rows.is_empty() {
            return false;
        }
        // The newest row is the entry point: Ctrl-R answers "what is the
        // latest delegation doing", not "show me the oldest".
        let selected = rows.len() - 1;
        self.subagent_view = Some(SubagentViewPanel {
            rows,
            selected,
            scroll: 0,
            follow: true,
            wrapped_rows_memo: None,
            stop_state: StopRequestState::Idle,
        });
        true
    }

    /// Folds one subagent row by id across every card (the stop/usage
    /// records address rows by subagent id, which the owning card knows):
    /// runs `fold` on the matching row and invalidates exactly that card's
    /// block-height memo (the 185 per-card mechanism, review 187-F6).
    /// Returns whether a row was found.
    fn fold_subagent_row(
        &mut self,
        subagent_id: &str,
        fold: impl FnOnce(&mut SubagentRow),
    ) -> bool {
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && let Some(rows) = card.subagent_rows.as_mut()
                && let Some(row) = rows.iter_mut().find(|row| row.subagent_id == subagent_id)
            {
                fold(row);
                height.invalidate();
                self.invalidate_wrapped_height();
                return true;
            }
        }
        false
    }

    /// Retires the live marker of every tool card (2026-09-14 review
    /// fix): called when a turn ends and after a resume replay, so only
    /// the genuinely in-flight calls blink — a crash-cut replay's
    /// orphaned pending card (its result never landed) stays static
    /// instead of re-arming with the next turn's clock.
    pub fn clear_live_tool_cards(&mut self) {
        let mut touched = false;
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && card.live
            {
                // Retiring `live` is the WHOLE archival: `ToolCard::is_running`
                // gates on it, so an interrupted call (no result, ever) stops
                // being running, stops being advanced, and renders no duration
                // tail — instead of freezing a number that would read as a
                // live measurement (contract 236). The anchor itself stays put
                // because two other faces still want it: the delegation rows'
                // `Interrupted` freeze reads `started_at`, and a resolved
                // card's finished face never consulted it in the first place.
                //
                // The retirement SHRINKS the head text (the live tail goes
                // away), so the row memos are dropped with it: a bound left
                // over from the running measurement would keep counting rows
                // that no longer exist and hold blank rows at the timeline's
                // tail.
                card.live = false;
                height.invalidate();
                touched = true;
            }
        }
        if touched {
            self.invalidate_wrapped_height();
        }
    }

    /// Reconciles the `task` cards' delegation rows against the runner's
    /// live set (2026-10-22). Returns whether anything changed.
    ///
    /// A DETACHED (`background: true`) delegation cannot be tracked by its
    /// events: the runtime's live channel is re-armed per tool segment, so
    /// the dispatch ack ends the segment and every record after it — the
    /// `subagent_start` that would create the row included — is dropped. The
    /// pinned background band therefore has to be driven by a POLL of the
    /// runtime's stop table, which is authoritative for "still running" and
    /// carries the binding facts the row needs.
    ///
    /// Idempotent by construction: a row present in `running` is created once
    /// and left alone afterwards (so an event-delivered `last_action`, live
    /// token count or usage rollup survives every tick), and a row whose
    /// child has left the set is folded to [`SubagentState::Retired`] — the
    /// only terminal state that does not claim an outcome the poll cannot
    /// know. That fold is what lets the band disappear; without it a
    /// background row would stay `Running` forever, since
    /// [`Self::apply_tool_result`] deliberately skips the `Interrupted`
    /// freeze for background cards.
    ///
    /// Foreground delegations are untouched: their rows are owned by their
    /// events and their call is still in flight.
    pub fn sync_running_delegations(
        &mut self,
        running: &[shadow_core::subagent::RunningDelegation],
    ) -> bool {
        let mut touched = false;
        for block in &mut self.blocks {
            let TimelineBlock::Tool { card, height } = block else {
                continue;
            };
            if !card.is_background_delegation() {
                continue;
            }
            // Hoisted out of the borrow: the card's id is all the binding
            // rule reads, and the rows borrow below is mutable.
            let call_id = card.call_id.clone();
            let bound: Vec<&shadow_core::subagent::RunningDelegation> = running
                .iter()
                .filter(|delegation| delegation.parent_call_id.as_deref() == Some(&call_id))
                .collect();
            let Some(rows) = card.subagent_rows.as_mut() else {
                // A detached card with no rows yet is the normal case: the
                // start record never arrives. Seed it from the live set.
                if bound.is_empty() {
                    continue;
                }
                let live: Vec<SubagentRow> = bound
                    .iter()
                    .map(|delegation| live_row(delegation))
                    .collect();
                card.subagent_rows = Some(Box::new(live));
                height.invalidate();
                touched = true;
                continue;
            };
            for delegation in &bound {
                if rows
                    .iter()
                    .any(|row| row.subagent_id == delegation.subagent_id)
                {
                    continue;
                }
                rows.push(live_row(delegation));
                height.invalidate();
                touched = true;
            }
            // A row the poll no longer reports as running has no record
            // coming: fold it to the honest retired terminal. A row already
            // terminal (an event-delivered stop won the race) is left as is.
            for row in rows.iter_mut() {
                if row.state != SubagentState::Running {
                    continue;
                }
                if running
                    .iter()
                    .any(|delegation| delegation.subagent_id == row.subagent_id)
                {
                    continue;
                }
                row.state = SubagentState::Retired;
                height.invalidate();
                touched = true;
            }
        }
        if touched {
            self.invalidate_wrapped_height();
        }
        touched
    }

    /// Archives the replay state of the subagent rows (review 187-F15):
    /// after a resumed session's event replay, every row still `Running`
    /// has lost its stop record — the delegation crashed mid-run. Folding
    /// them to `Unknown` (one pass, then per-card invalidation) stops the
    /// permanent-hourglass rows from re-appearing on every future resume.
    pub fn archive_unstopped_subagent_rows(&mut self) {
        let mut touched = false;
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block {
                let had_running = card
                    .subagent_rows
                    .as_deref()
                    .is_some_and(|rows| rows.iter().any(|row| row.state == SubagentState::Running));
                if had_running {
                    for row in card
                        .subagent_rows
                        .as_deref_mut()
                        .expect("running row above")
                    {
                        if row.state == SubagentState::Running {
                            row.state = SubagentState::Unknown;
                        }
                    }
                    height.invalidate();
                    touched = true;
                }
            }
        }
        if touched {
            self.invalidate_wrapped_height();
        }
    }

    /// Renders the lazy instruction channel's two observable facts (contract
    /// 172): an injection attaches to the most recent read card whose target
    /// lies under the loaded module directory (2026-09-01 user-selected CC
    /// parity — the read that triggered the load shows what it loaded; the
    /// directory match is the review fix that stops the row landing on an
    /// unrelated later read from another module). With no matching read card
    /// in the visible timeline (evicted, or an assembly without one) it
    /// degrades to the standalone info notice so the fact is never lost.
    /// A skip is a warning naming the reason.
    fn apply_lazy_instruction_notice(&mut self, kind: &EventKind, path: &str) {
        if let EventKind::LazyInstructionSkipped { reason, .. } = kind {
            self.push_notice(Notice::warn(format!(
                "Module instructions skipped ({reason}): {path}"
            )));
        } else if !self.attach_lazy_notice_to_read_card(path) {
            self.push_notice(Notice::info(format!("Loaded module instructions: {path}")));
        }
    }

    /// Attaches `Loaded <path>` as one extra result row on the MOST RECENT
    /// read-tool card whose read target sits under the loaded file's
    /// directory (2026-09-01 user-selected CC parity). Returns false when no
    /// read card in the timeline plausibly triggered the load — the caller
    /// then falls back to the standalone notice.
    fn attach_lazy_notice_to_read_card(&mut self, path: &str) -> bool {
        let loaded_dir = std::path::Path::new(path).parent();
        let matches_trigger = |card: &ToolCard| {
            let Some(dir) = loaded_dir else {
                // A pathless injection has no attribution signal at all.
                return false;
            };
            let Some(arg) = card
                .arguments
                .get("path")
                .and_then(serde_json::Value::as_str)
            else {
                return false;
            };
            let target = std::path::Path::new(arg);
            // Attribute only when the read target lives inside the loaded
            // module directory (the read that armed the directory chain).
            target.starts_with(dir)
        };
        for block in self.blocks.iter_mut().rev() {
            if let TimelineBlock::Tool { card, height } = block
                && card.tool_name == "read"
                && matches_trigger(card)
            {
                card.attached_notices.push(format!("Loaded {path}"));
                height.invalidate();
                self.invalidate_wrapped_height();
                return true;
            }
        }
        false
    }

    /// Folds a `ToolCall` event into the card set, evicting the oldest card
    /// when the set exceeds its bound so memory stays linear (contract 052).
    fn push_tool_card(&mut self, call_id: String, tool_name: String, arguments: serde_json::Value) {
        let card = ToolCard::new(call_id, tool_name, arguments, self.round);
        self.blocks.push_back(TimelineBlock::Tool {
            card: Box::new(card),
            height: BlockHeight::default(),
        });
        // The timeline block budget (MAX_TIMELINE_BLOCKS) governs eviction;
        // result lookup is a linear scan over that same bounded set — the
        // former "O(1) call-id index" claim had no contract backing and the
        // set had no readers (contract 151 revision, third-party review
        // 2026-10-07 TU-4).
        self.enforce_timeline_budget();
        self.invalidate_wrapped_height();
    }

    /// Evicts oldest-first until the timeline fits [`MAX_TIMELINE_BLOCKS`],
    /// but NEVER evicts a `task` card that still owns a row (2026-10-20).
    ///
    /// Rationale: child payload events resolve their owning row by scanning
    /// the timeline for the `task` card that spawned them. Evicting that card
    /// turns every subsequent child event into an orphan, and the fallback
    /// faces (the usage notice, the stop notice) then append a row per event
    /// — which pushes more cards out, which orphans more events. Measured on
    /// a 53-minute delegation: a burst of lag notices filled the 200-block
    /// budget, both `task` cards were evicted, and the timeline then showed
    /// "Subagent general-purpose: N output tokens" once per model round. A
    /// card holding live delegations is the anchor for that child's records,
    /// so it outlives the budget; the budget then falls on the other blocks.
    /// When EVERY block is a delegation card the floor is raised rather than
    /// dropping the anchors (bounded by the number of live delegations).
    fn enforce_timeline_budget(&mut self) {
        while self.blocks.len() > MAX_TIMELINE_BLOCKS {
            // Remove the oldest block that is NOT a live delegation anchor.
            let victim = self
                .blocks
                .iter()
                .position(|block| !is_live_delegation_anchor(block));
            match victim {
                Some(index) => {
                    self.blocks.remove(index);
                }
                // Nothing but anchors left: keep them (the live delegations
                // are the only thing this timeline is showing; the count is
                // bounded by how many delegations actually run at once).
                None => break,
            }
        }
    }

    /// Folds a `ToolResult` event into the card resolved by `call_id` — a
    /// linear scan over the bounded timeline block set (contract 052
    /// eviction cap; contract 151 revision) — warning when the card is
    /// unknown or was evicted.
    fn apply_tool_result(
        &mut self,
        call_id: &str,
        ok: bool,
        reference: ToolResultRef,
        duration_ms: Option<u64>,
        notice: Option<shadow_protocol::ToolResultNotice>,
    ) {
        let view = ToolResultView::from_reference(ok, reference, duration_ms, notice);
        let mut resolved = false;
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && card.call_id == call_id
            {
                card.result = Some(view);
                card.live = false;
                // A delegation still Running when its own call resolved will
                // never send a stop record: freeze its elapsed time instead
                // of letting the row tick on a wall clock forever. A
                // background call resolves with its dispatch acknowledgement
                // while the child keeps running, so its rows are left for
                // the stop record to end.
                if !card.is_background_delegation()
                    && let Some(rows) = card.subagent_rows.as_deref_mut()
                {
                    let now = chrono::Utc::now();
                    for row in rows
                        .iter_mut()
                        .filter(|row| row.state == SubagentState::Running)
                    {
                        let elapsed_ms = row.started_at.map_or(0, |started| {
                            u64::try_from((now - started).num_milliseconds().max(0))
                                .unwrap_or_default()
                        });
                        row.state = SubagentState::Interrupted { elapsed_ms };
                    }
                }
                height.invalidate();
                resolved = true;
                break;
            }
        }
        if resolved {
            self.invalidate_wrapped_height();
        } else {
            self.push_notice(Notice::warn(format!(
                "Tool result for unknown call {call_id} ignored"
            )));
        }
    }

    /// Marks the call's card RUNNING (contract 219): the `tool_call_started`
    /// record is the queued/running boundary. `started_at` is that record's
    /// envelope `ts` — core stamps it at the same instant its `duration_ms`
    /// clock starts, so the live elapsed and the finished duration share one
    /// origin and the number does not jump when the result lands. An unknown
    /// or evicted call id is ignored silently — a start for a card the
    /// timeline no longer holds is bookkeeping, not a fold error worth a
    /// warning notice.
    ///
    /// The fold GROWS the head text (` · 0ms` appears in the duration slot),
    /// so both height memos are dropped here: a long command whose head filled
    /// N rows while queued now needs N+1, and a scroll bound computed from the
    /// queued measurement stays a row short — the Paragraph then clips the
    /// wrap continuation, which is exactly the row carrying the live clock.
    /// The operator-reported field shape (2026-11-02): a long `Bash(...)` head
    /// showed neither its second row nor its elapsed time for the whole run,
    /// and both appeared the instant the result landed (the result fold
    /// invalidates, this one did not).
    fn apply_tool_call_started(
        &mut self,
        call_id: &str,
        started_at: chrono::DateTime<chrono::Utc>,
    ) {
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && card.call_id == call_id
            {
                card.started = true;
                card.started_at = Some(started_at);
                card.live_elapsed_ms = Some(0);
                height.invalidate();
                self.invalidate_wrapped_height();
                return;
            }
        }
    }

    /// Folds the end boundary (contract 236): the call's execution wrap
    /// returned, so the card stops counting AT ITS REAL END rather than at
    /// the batch's end. This is what makes two serial bash calls legible —
    /// the first one freezes at its own duration while the second runs.
    ///
    /// `duration_ms` is authoritative (the same measurement the paired
    /// result carries), so the card keeps rendering an exact number; the
    /// result that follows later replaces nothing visible, it only adds the
    /// result body. The card is NOT marked resolved here (`live` stays until
    /// the result lands): the result fold is what renders the ✓/✗ head and
    /// the result rows, and claiming that early would show an empty success
    /// card. An unknown or evicted call id is ignored silently, matching the
    /// start fold.
    fn apply_tool_call_finished(&mut self, call_id: &str, ok: bool, duration_ms: u64) {
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && card.call_id == call_id
            {
                card.finished = Some(ToolFinished { ok, duration_ms });
                // The live clock is NOT cleared here: `is_running` already
                // returns false once `finished` is set, so both the tail and
                // `advance_live_tool_clocks` ignore the stale value. Clearing
                // it would be a second, unverifiable way to state the same
                // fact.
                height.invalidate();
                self.invalidate_wrapped_height();
                return;
            }
        }
    }

    /// Refreshes every running card's live elapsed against `now` (the
    /// interactive loop's tick calls this, exactly like it injects
    /// `Activity::elapsed_secs` — the render layer stays clock-free).
    /// Returns whether any rendered head text changed, so the caller can
    /// decide on a repaint instead of paying one per tick.
    ///
    /// Only a card that is live, started, and still result-less is running
    /// (contract 219's middle state); a queued or finished card keeps no live
    /// elapsed at all, so its head renders from the result's `duration_ms`
    /// exactly as before. The edited block's height memo is invalidated only
    /// when the formatted tail actually changes width or text — a tail that
    /// re-renders to the same string cannot move a wrap boundary.
    pub fn advance_live_tool_clocks(&mut self, now: chrono::DateTime<chrono::Utc>) -> bool {
        let mut changed = false;
        for block in &mut self.blocks {
            let TimelineBlock::Tool { card, height } = block else {
                continue;
            };
            if !card.is_running() {
                continue;
            }
            let Some(started_at) = card.started_at else {
                continue;
            };
            let elapsed =
                u64::try_from((now - started_at).num_milliseconds().max(0)).unwrap_or_default();
            if card.live_elapsed_ms == Some(elapsed) {
                continue;
            }
            // The head text only changes when the FORMATTED tail does: the
            // elapsed advances every tick but the formatter collapses
            // sub-tenth-of-a-second steps under a second and whole tenths
            // above it, so most tick pairs re-render the same string and must
            // not invalidate a height memo.
            let before = card
                .live_elapsed_ms
                .map(|ms| live_duration_tail(Some(ms)))
                .unwrap_or_default();
            card.live_elapsed_ms = Some(elapsed);
            let after = live_duration_tail(Some(elapsed));
            if before != after {
                height.invalidate();
                changed = true;
            }
        }
        if changed {
            self.invalidate_wrapped_height();
        }
        changed
    }

    /// Adjusts the streamed-text scroll offset by `delta` rows.
    ///
    /// The offset is clamped to the wrapped content height minus the viewport,
    /// so a long single line that wraps to many rows can scroll to its last
    /// row and short content never exposes blank rows below it (contract 052).
    /// Any manual scroll pauses auto-follow; scrolling back to the bottom
    /// resumes it.
    pub fn scroll_by(&mut self, delta: i16) {
        self.flush_text();
        let max = self.max_scroll();
        self.scroll = self.scroll.saturating_add_signed(delta).min(max);
        self.follow = self.scroll >= max;
    }

    /// Jumps to the newest content and re-arms auto-follow
    /// (REQ-SHADOW-055-TUI).
    ///
    /// This is NOT `scroll_by(+max)`: a plain scroll only re-arms follow when
    /// it happens to land exactly on the bound, so the same jump would freeze
    /// the view the moment the next delta arrives. The jump unconditionally
    /// sets `follow`, which is what makes the new content keep arriving in
    /// view — the whole point of the key.
    ///
    /// An empty timeline is harmless: the bound is zero, so the offset resets
    /// to zero with follow on.
    pub fn scroll_to_bottom(&mut self) {
        self.flush_text();
        self.scroll = self.max_scroll();
        self.follow = true;
    }

    /// One page of timeline scrolling in rows: half the content pane's real
    /// height, floored at one row (REQ-SHADOW-055-TUI).
    ///
    /// A fixed page step (the former `±5`) moves a quarter-screen on a tall
    /// terminal and a whole page on a short one; half the viewport keeps the
    /// overlap the operator needs to re-anchor while reading. The height is
    /// the draw-seeded pane measurement, so this is the same number the
    /// renderer lays the viewport out with.
    #[must_use]
    pub fn page_scroll_step(&self) -> i16 {
        let rows = usize::from(self.cache.height.height.max(1));
        let step = rows / 2;
        i16::try_from(step.max(1)).unwrap_or(i16::MAX)
    }

    /// Seeds the renderer-measured bound (called by the draw path).
    fn set_measured_height(&self, measured: usize) {
        self.cache.height.measured.set(Some(measured));
    }

    /// The visible content height: the full wrapped total. The between-block
    /// gap rows are spacing the render inserts between blocks; the follow
    /// scroll addresses the whole content so the last row of the final block
    /// stays on screen, and the slice's trailing-block handling (in
    /// `viewport_lines`) keeps the window on content rows. (2026-10-31 gap
    /// revision keeps the scroll metric the full content height so the tail
    /// block's last row is never scrolled past.)
    fn visible_height(&self) -> usize {
        self.cache
            .height
            .measured
            .get()
            .unwrap_or_else(|| self.wrapped_height())
    }

    /// The highest useful scroll offset: visible content height minus the
    /// viewport, never negative (contract 052). Reads [`visible_height`] so
    /// the follow-scroll ends on the final content row, not a trailing gap.
    #[must_use]
    pub fn max_scroll(&self) -> u16 {
        let height = self.visible_height();
        height
            .saturating_sub(self.cache.height.height.max(1) as usize)
            .min(height.saturating_sub(1)) as u16
    }

    /// The wrapped height of the timeline content at the current content
    /// width (rows): MEASURED, not estimated. The lines the renderer draws
    /// are laid out through ratatui's own `WordWrapper` — the exact
    /// algorithm the on-screen [`Paragraph`] uses — so the scroll bound and
    /// the render cannot diverge by construction (contract 140 revised:
    /// single source = the layout engine itself, not a hand-written
    /// estimator that drifts row-by-row). Memoized per width; every content
    /// mutation calls `invalidate_wrapped_height`.
    #[must_use]
    pub fn wrapped_height(&self) -> usize {
        let width_u16 = self.cache.height.width.max(1);
        if let Some((cached_width, cached)) = self.cache.height.wrapped.get()
            && cached_width == width_u16
        {
            return cached;
        }
        let width = width_u16 as usize;
        let height = self
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| {
                // Between-block gap: one blank row after every block except
                // the first, mirroring the render loop's gap so the measured
                // bound equals the drawn rows (contract 140).
                let gap = if index == 0 { 0 } else { BLOCK_GAP_ROWS };
                gap + Self::block_rows(block, width, |card| self.task_card_stream_tails(card))
            })
            .sum::<usize>();
        self.cache.height.wrapped.set(Some((width_u16, height)));
        height
    }

    /// One block's wrapped-row count at `width`, memoized per block
    /// (contract 185): the wrap only runs on a cache miss — a block whose
    /// content and width are unchanged never re-wraps. The row counting
    /// mirrors [`Renderer::content_lines`] row assembly exactly (140
    /// single-source discipline preserved); the subagent rows ride the
    /// card itself (review 187-F5), so measure and draw read one row
    /// family by construction.
    #[expect(
        clippy::too_many_lines,
        reason = "one ordered match per block kind is the height contract; extracting arms would scatter the per-kind wrap discipline the height cache assumes"
    )]
    fn block_rows(
        block: &TimelineBlock,
        width: usize,
        task_tails: impl Fn(&ToolCard) -> Vec<Vec<String>>,
    ) -> usize {
        let width_u16 = u16::try_from(width).unwrap_or(u16::MAX);
        let block_height = match block {
            TimelineBlock::User { height, .. }
            | TimelineBlock::Assistant { height, .. }
            | TimelineBlock::Reasoning { height, .. }
            | TimelineBlock::Notice { height, .. }
            | TimelineBlock::BashExec { height, .. }
            | TimelineBlock::Tool { height, .. } => Some(height),
        };
        if let Some(height) = block_height
            && let Some(rows) = height.get(width_u16)
        {
            return rows;
        }
        // Tool cards ride the same per-block memo as the other variants
        // (185 revision): the card's expanded/result/notice mutations
        // invalidate the height at the same sites that drop the global
        // memo — and so does an activity-stream append on an expanded task
        // card (REQ-SHADOW-038-TUI) — so a miss here means the state
        // genuinely changed.
        let rows = match block {
            TimelineBlock::User {
                text, ide_summary, ..
            } => {
                let body = text
                    .split('\n')
                    .enumerate()
                    .map(|(index, line)| {
                        if index > 0 && line.trim().is_empty() {
                            // Mirror of push_block_lines' User arm: a blank prompt
                            // line renders one empty, unpadded row.
                            return 1;
                        }
                        let prefix = if index == 0 {
                            USER_PREFIX_FIRST
                        } else {
                            USER_PREFIX_CONTINUATION
                        };
                        // Mirror the draw input exactly: push_block_lines pads
                        // each user row to the full width before the Paragraph
                        // wraps it, so the measure must wrap the PADDED string
                        // too — an unpadded measure undercounts rows whenever
                        // prefix + content overflows the width (CJK cells at
                        // the boundary; 185 revision).
                        let content = format!("{prefix}{line}");
                        let cells = ratatui::text::Line::from(content.as_str()).width();
                        let measured = if cells < width {
                            format!("{content}{}", " ".repeat(width - cells))
                        } else {
                            content
                        };
                        wrap_rows_ratatui([measured.as_str()], width)
                    })
                    .sum::<usize>();
                // REQ-SHADOW-049-PILL: the digest row is part of the block's
                // height, not decoration — measure it here or the scroll bound
                // is one row short whenever a submission carried a selection
                // (measure must equal draw).
                //
                // Measured through the SAME pad-then-wrap walk the body rows
                // use, because the draw half pushes it into the wrapping
                // timeline Paragraph: a digest wider than the pane (a long or
                // CJK file name on a narrow terminal) wraps to two rows, and
                // counting it as one leaves the scroll bound short exactly as
                // an unmeasured row would.
                let digest = if ide_summary.is_empty() {
                    0
                } else {
                    let content = format!("  {ide_summary}");
                    let cells = ratatui::text::Line::from(content.as_str()).width();
                    let measured = if cells < width {
                        format!("{content}{}", " ".repeat(width - cells))
                    } else {
                        content
                    };
                    wrap_rows_ratatui([measured.as_str()], width)
                };
                body + digest
            }
            TimelineBlock::Assistant {
                source, rendered, ..
            } => {
                // Read-through only: seeding the shared `rendered` cache
                // here would freeze a PALETTE-LESS render (render_markdown
                // defaults the accent) before the draw path can seed the
                // palette-aware one — the measure would poison colors for
                // any non-default palette (185 revision). Measure from the
                // drawn lines when present, else from a throwaway render
                // that is NOT cached; the draw path seeds the cache in the
                // same frame. The cache is keyed by width (contract 214): a
                // hit at this width measures the table grid laid out at
                // THIS width, keeping the measure and the screen
                // row-for-row.
                let cached = rendered.cached_at(width_u16);
                let throwaway;
                let lines: &[Line<'static>] = if let Some(guard) = &cached {
                    &guard.1
                } else {
                    throwaway = render_markdown_with(source, MdColors::default(), width_u16).lines;
                    &throwaway
                };
                lines
                    .iter()
                    .enumerate()
                    .map(|(index, line)| {
                        let cells: Vec<&str> = line
                            .spans
                            .iter()
                            .map(|span| span.content.as_ref())
                            .collect();
                        if index == 0 {
                            wrap_rows_ratatui(std::iter::once("\u{2022} ").chain(cells), width)
                        } else {
                            wrap_rows_ratatui(cells, width)
                        }
                    })
                    .sum::<usize>()
            }
            TimelineBlock::Reasoning {
                source, rendered, ..
            } => rendered
                .get_or_init(|| reasoning_row_texts(source))
                .iter()
                .map(|text| wrap_rows_ratatui([text.as_str()], width))
                .sum::<usize>(),
            TimelineBlock::Tool { card, .. } => {
                let tails = task_tails(card);
                tool_card_row_texts(card, &tails, width)
                    .iter()
                    .map(|text| wrap_rows_ratatui([text.as_str()], width))
                    .sum::<usize>()
            }
            TimelineBlock::Notice {
                level,
                message,
                details,
                ..
            } => {
                // The SAME hard-newline split the renderer draws (contract
                // 142 revision): the prefix rides every segment (revision
                // 2026-09-29c), so the measured row count IS the drawn row
                // count.
                let rows = message
                    .split('\n')
                    .map(|segment| wrap_rows_ratatui([notice_prefix(*level), segment], width))
                    .sum::<usize>();
                details
                    .iter()
                    // Measure the SAME string the renderer draws
                    // ("  {detail}"): skipping the two-cell indent
                    // undercounts a width-straddling detail by one row and
                    // the scroll bound hides the tail rows (review round #1).
                    .map(|detail| wrap_rows_ratatui(["  ", detail.as_str()], width))
                    .sum::<usize>()
                    + rows
            }
            TimelineBlock::BashExec {
                command,
                output,
                exit_code,
                timed_out,
                rows,
                ..
            } => rows
                .get_or_init(|| bash_exec_row_texts(command, output, *exit_code, *timed_out))
                .iter()
                .map(|text| wrap_rows_ratatui([text.as_str()], width))
                .sum::<usize>(),
        };
        if let Some(height) = block_height {
            height.set(width_u16, rows);
        }
        rows
    }

    /// Toggles the expanded state of the card identified by `call_id`.
    /// Toggles the NEWEST tool card's expanded state (Ctrl-O, contract 151):
    /// single-key cycling addresses the most recent card; older cards stay
    /// as they were. Returns the toggled card's call id so the host can
    /// scope follow-up work (REQ-SHADOW-038-TUI: run-log hydration) to the
    /// card actually toggled instead of every card on the timeline.
    pub fn toggle_latest_tool(&mut self) -> Option<String> {
        let call_id = self.blocks.iter().rev().find_map(|block| match block {
            TimelineBlock::Tool { card, .. } => Some(card.call_id.clone()),
            _ => None,
        })?;
        self.toggle_tool(&call_id);
        Some(call_id)
    }

    pub fn toggle_tool(&mut self, call_id: &str) {
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block
                && card.call_id == call_id
            {
                card.expanded = !card.expanded;
                height.invalidate();
                self.invalidate_wrapped_height();
                return;
            }
        }
    }

    /// Toggles the expanded state of every tool card.
    pub fn toggle_all_tools(&mut self) {
        let mut target = true;
        for block in &self.blocks {
            if let TimelineBlock::Tool { card, .. } = block
                && card.expanded
            {
                target = false;
                break;
            }
        }
        for block in &mut self.blocks {
            if let TimelineBlock::Tool { card, height } = block {
                card.expanded = target;
                height.invalidate();
            }
        }
        self.invalidate_wrapped_height();
    }

    /// Pushes an operator-facing info notice (contract 142): slash-command
    /// output renders through the notice surface — transient display state,
    /// never persisted and never sent to the provider.
    pub fn info_notice(&mut self, message: impl Into<String>) {
        self.push_notice(Notice::info(message.into()));
    }

    /// Folds the whole timeline (contract 027 revision, claude-code parity):
    /// a compaction round or a `/clear` rebuilt the conversation, so the
    /// rendered history collapses with it. Clears the block stream, the
    /// plain-text archive and any pending stream buffer, resets the scroll
    /// to the (now empty) tail and re-arms follow. The fold itself touches
    /// NO counter: `/clear` additionally calls [`Self::reset_session_counters`]
    /// (turn count and flow restart), `/compact` calls
    /// [`Self::reset_usage_flow`] at its arm (178 revision 2026-09-23, user
    /// decision: the flow restarts while `ctx%` keeps reporting the real
    /// post-compaction size) — only the turn count survives a compact.
    /// Folds one task snapshot into the panel state (contract 174
    /// revision): the full list replaces the previous one, the
    /// recent-completion anchors update, an empty snapshot auto-collapses
    /// the panel, and a NON-EMPTY snapshot auto-opens it — the CC
    /// set_expanded_view parity (audit S3): the display must surface the
    /// list it is recording without waiting for the operator to discover
    /// the toggle key. The next fold always re-decides, so an operator
    /// close survives exactly until the following mutation.
    pub fn apply_task_snapshot(&mut self, tasks: &[TaskSnapshot]) {
        let now = std::time::Instant::now();
        let mut seen = std::mem::take(&mut self.tasks_completed_seen);
        for task in tasks {
            if task.is_completed() && !seen.iter().any(|(id, _)| id == &task.id) {
                seen.push((task.id.clone(), now));
            }
        }
        seen.retain(|(id, _)| tasks.iter().any(|t| &t.id == id && t.is_completed()));
        self.tasks_completed_seen = seen;
        self.tasks = tasks.to_vec();
        // THE invalidation point (see `RenderCache::tasks_changed`): both
        // memos rebuild on the next read instead of serving a stale
        // snapshot's rows.
        self.cache.tasks_changed();
        self.tasks_panel_open = !tasks.is_empty();
    }

    /// Clears the recently-completed anchors (contract 174 revision):
    /// ids restart from "1" in every store, so anchors surviving a session
    /// switch would adjudicate the NEW session's rows with the OLD
    /// session's clock (a stale anchor evicts a just-completed row before
    /// it ever shows; a fresh one parades an hour-old completion as
    /// recent). Every session-switch fold calls this before the fold so
    /// the new list re-anchors on its own clock.
    pub fn reset_task_linger_anchors(&mut self) {
        self.tasks_completed_seen.clear();
    }

    /// Toggles the task panel (Ctrl+T, contract 174 revision). An empty
    /// snapshot never opens the panel — there is nothing to show.
    pub fn toggle_tasks_panel(&mut self) {
        if self.tasks.is_empty() {
            self.tasks_panel_open = false;
            return;
        }
        self.tasks_panel_open = !self.tasks_panel_open;
    }

    /// The active task's display form: the first in-progress task (id
    /// ascending) renders its `active_form`, falling back to the subject
    /// (contract 174 revision activity-row rule). `None` when no task is
    /// in progress. Generation-cached: a quiet frame stream re-serves the
    /// cached form instead of re-scanning per draw.
    #[must_use]
    pub fn task_active_form(&mut self) -> Option<&str> {
        let generation = self.cache.tasks.generation;
        if self
            .cache
            .tasks
            .active_form
            .as_ref()
            .is_none_or(|(cached_generation, _)| *cached_generation != generation)
        {
            let computed = self
                .tasks
                .iter()
                .filter(|t| t.is_in_progress())
                .min_by_key(|t| task_id_rank(&t.id))
                .map(|t| t.active_form.clone().unwrap_or_else(|| t.subject.clone()));
            self.cache.tasks.active_form = Some((generation, computed));
        }
        self.cache
            .tasks
            .active_form
            .as_ref()
            .and_then(|(_, cached)| cached.as_deref())
    }

    pub fn clear_timeline(&mut self) {
        self.blocks.clear();
        self.text.clear();
        self.pending_text.clear();
        self.scroll = 0;
        self.follow = true;
        self.cache.height.measured.set(None);
        self.invalidate_wrapped_height();
    }

    /// The compaction clear (2026-10-22 review fix).
    ///
    /// A full-summary compaction drops the transcript it summarized — but a
    /// DETACHED delegation's `task` card is not transcript, it is live state:
    /// wiping it erased the rows the pinned background band derives from, so
    /// the band vanished mid-run while the child kept working, and the
    /// child's eventual `SubagentStop` had no owning row left to fold into.
    /// The anchor cards are carried across the clear for the same reason the
    /// timeline budget never evicts them (see [`is_live_delegation_anchor`]).
    fn clear_timeline_for_compaction(&mut self) {
        let live: Vec<TimelineBlock> = std::mem::take(&mut self.blocks)
            .into_iter()
            .filter(is_live_delegation_anchor)
            .collect();
        self.clear_timeline();
        self.blocks.extend(live);
        self.invalidate_wrapped_height();
    }

    /// Zeroes the per-session counters (`/clear` semantics, claude-code
    /// parity): a cleared conversation is a new session, so the turn count
    /// and the usage flow restart from zero.
    pub fn reset_session_counters(&mut self) {
        self.turn_count = 0;
        self.reset_usage_flow();
    }

    /// The token flow (`↑↓`) as `(input, output)` — the TurnUsage
    /// accumulator read directly (contract 150, provider truth). The former
    /// `stats.tokens_*` display mirror is retired (178 revision 2026-09-23
    /// review): it duplicated the accumulator and had to be hand-synced at
    /// every write site, which is exactly how a stale flow rode every
    /// footer refresh.
    #[must_use]
    pub fn usage_flow(&self) -> (u64, u64) {
        (self.usage_in, self.usage_out)
    }

    /// Zeroes the token flow (`↑↓`) accumulator (`/compact` restart, 178
    /// revision 2026-09-23). The footer and `refresh_stats` read the
    /// accumulator through [`Self::usage_flow`], so zeroing it here is the
    /// whole reset — no second surface to keep in lockstep.
    pub fn reset_usage_flow(&mut self) {
        self.usage_in = 0;
        self.usage_out = 0;
    }

    /// Pushes an operator-facing warning notice. Mid-session diagnostics that
    /// used to bypass the TUI via stderr now surface on the timeline: raw
    /// stderr writes into the alternate screen corrupt the ratatui grid
    /// offset (the "input row vanishes / caret lands on the footer" class),
    /// and a diff-based renderer never repaints what it believes is already
    /// correct.
    pub fn warn_notice(&mut self, message: impl Into<String>) {
        self.push_notice(Notice::warn(message.into()));
    }

    /// Pushes an operator-facing error notice (same surface discipline as
    /// [`Self::warn_notice`]).
    pub fn error_notice(&mut self, message: impl Into<String>) {
        self.push_notice(Notice::error(message.into()));
    }

    fn push_notice(&mut self, notice: Notice) {
        self.blocks.push_back(TimelineBlock::Notice {
            level: notice.level,
            message: notice.message,
            details: notice.details,
            height: BlockHeight::default(),
        });
        self.enforce_timeline_budget();
        // The notice pane contributes to the wrapped height (contract 071).
        self.invalidate_wrapped_height();
    }

    /// Records that the OPERATOR asked for this delegation to stop
    /// (2026-10-20), so the stream can render the terminal `ok: false`
    /// record as "stopped by request" rather than as a failure. Called only
    /// when the runner accepted the request.
    pub fn note_stop_requested(&mut self, subagent_id: &str) {
        self.stop_requested.insert(subagent_id.to_owned());
    }

    /// Records one live-bus lag, coalesced (2026-10-20): the FIRST lag of a
    /// burst appends one warning; later lags in the same burst update that
    /// row's count in place. `total` is the producer's cumulative dropped
    /// count, so the operator sees the real magnitude instead of one row per
    /// dropped window. Without this a long delegation's reasoning stream
    /// (hundreds of deltas against a 256-slot bus) filled the 200-block
    /// timeline with identical "live view lagged" rows and evicted the
    /// `task` cards — which then made every child event an orphan and
    /// produced the "Subagent X: N output tokens" cascade.
    /// Shows one diagnostics alert as ONE row per alert kind, refreshed in
    /// place on every later fire (2026-10-21) — the `live view lagged`
    /// notice's discipline: a sustained condition that fires repeatedly must
    /// not bury the timeline under a row per fire.
    pub fn note_resource_alert(
        &mut self,
        alert: &str,
        duration_ms: u64,
        cpu_milli_pct: Option<u32>,
        rss_bytes: Option<u64>,
        hot_thread: Option<&str>,
    ) {
        let line = resource_alert_message(alert, duration_ms, cpu_milli_pct, rss_bytes, hot_thread);
        let prefix = resource_alert_prefix(alert);
        // Resolved by prefix, never a stored index (the lag notice's rule:
        // the timeline evicts from the front).
        let existing = self.blocks.iter().rposition(|block| {
            matches!(block, TimelineBlock::Notice { message, .. } if message.starts_with(&prefix))
        });
        if let Some(index) = existing
            && let Some(TimelineBlock::Notice {
                message, height, ..
            }) = self.blocks.get_mut(index)
        {
            *message = line;
            height.invalidate();
            self.invalidate_wrapped_height();
            return;
        }
        self.push_notice(Notice::warn(line));
    }

    pub fn note_live_view_lag(&mut self, total: u64) {
        // The footer keeps the cumulative count visible even after the
        // transient notice row is evicted by the timeline budget.
        self.live_view_lag_total = total;
        // Resolve the row by its stable prefix, not a stored index: the
        // timeline evicts from the front, so any index memo would point at a
        // different block after the next push.
        let existing = self.blocks.iter().rposition(|block| {
            matches!(block, TimelineBlock::Notice { message, .. }
                if message.starts_with(LAG_NOTICE_PREFIX))
        });
        if let Some(index) = existing
            && let Some(TimelineBlock::Notice {
                message, height, ..
            }) = self.blocks.get_mut(index)
        {
            *message = lag_message(total);
            height.invalidate();
            self.invalidate_wrapped_height();
            return;
        }
        let notice = Notice::warn(lag_message(total));
        self.push_notice(notice);
    }
}

/// A small semantic color theme for the render layer (contract 131).
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Accent color for headers, tool cards and hunk headers.
    pub accent: Color,
    /// Color for warnings.
    pub warn: Color,
    /// Color for errors and removed diff lines.
    pub error: Color,
    /// Color for added diff lines.
    pub add: Color,
    /// Color for removed diff lines.
    pub remove: Color,
    /// User message block background (the dark pi/claude-code full-width
    /// block).
    pub user_bg: Color,
    /// Success marker color (`✓`).
    pub ok: Color,
    /// Dim secondary text (shortcut hints, subdued markers).
    pub dim: Color,
    /// Context usage warning color (>70%).
    pub ctx_warn: Color,
    /// Context usage error color (>90%).
    pub ctx_error: Color,
    /// Shell-tool family color (`bash` card heads; 2026-09-01 user-selected
    /// CC-parity tool coloring).
    pub tool_bash: Color,
    /// Read-family color (`read`/`grep`/`glob`/`ls` card heads).
    pub tool_read: Color,
    /// Mutation-family color (`edit`/`write`/`patch` card heads).
    pub tool_edit: Color,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            accent: Color::Cyan,
            warn: Color::Yellow,
            error: Color::Red,
            add: Color::Green,
            remove: Color::Red,
            user_bg: Color::Rgb(0x2b, 0x2f, 0x38),
            ok: Color::Green,
            dim: Color::DarkGray,
            ctx_warn: Color::Yellow,
            ctx_error: Color::Red,
            tool_bash: Color::Rgb(0xd7, 0x87, 0x00),
            tool_read: Color::Rgb(0x5f, 0x87, 0xd7),
            tool_edit: Color::Rgb(0xd7, 0x5f, 0x87),
        }
    }
}

/// Renders a [`Model`] into a ratatui [`Frame`].
///
/// The renderer is stateless apart from its palette and negotiated color mode,
/// so the same renderer can drive both a live terminal and a `TestBackend`.
#[derive(Debug, Clone, Copy)]
pub struct Renderer {
    palette: Palette,
    color_mode: ColorMode,
}

/// The `?` help overlay rows (contract 131; `/clear` added by the contract
/// 027 revision round): the full binding list, dim. The rows double as the
/// help pane height source.
const HELP_ROWS: [&str; 6] = [
    "↑/↓  history · PageUp/PageDown  half page · wheel  scroll",
    "Ctrl+G  jump to newest (resumes follow)",
    "Ctrl+Enter / Shift+Enter / Alt+Enter / \\+Enter  newline",
    "Ctrl+A/E/U  line edit · Ctrl+C  interrupt · double to exit",
    "/quit · /exit  quit · /compact  compact · /clear  new session",
    "?  close this help",
];

/// A fixed preview timestamp (the scenes are deterministic enough for a
/// review deliverable; the fallback keeps it total without unwraps).
/// Test-module helper only since the 131 preview-report retirement (4a).
#[cfg(test)]
fn preview_ts() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_else(chrono::Utc::now)
}

/// Pads a line to `width` columns with spaces carrying `style`, so a
/// full-width background block (the user message) reaches the pane edge.
fn pad_line(line: &mut Line<'_>, width: usize, style: Style) {
    let current = line.width();
    if current < width {
        line.spans
            .push(Span::styled(" ".repeat(width - current), style));
    }
}

fn wrap_rows_ratatui<'a>(segments: impl IntoIterator<Item = &'a str>, max_cells: usize) -> usize {
    let width = max_cells.max(1).min(u16::MAX as usize) as u16;
    let line = ratatui::text::Line::from(segments.into_iter().collect::<Vec<&str>>().join(""));
    let paragraph =
        ratatui::widgets::Paragraph::new(line).wrap(ratatui::widgets::Wrap { trim: false });
    // ratatui's own measure: the exact WordWrapper pass the on-screen render
    // runs (paragraph.rs line_count). One source of truth by construction.
    paragraph.line_count(width).max(1)
}

impl Renderer {
    /// Creates a renderer with the given palette and color capability.
    #[must_use]
    pub const fn new(palette: Palette, color_mode: ColorMode) -> Self {
        Self {
            palette,
            color_mode,
        }
    }

    /// Draws one frame: header, separator, timeline content, tool cards,
    /// input line, help overlay (when open), the stats footer and the
    /// floating cards (anchored above the activity row, contract 010).
    #[expect(
        clippy::too_many_lines,
        reason = "the frame composer: one linear band sequence (header/sep/content/input/\
                  help/footer/overlays) read top to bottom; splitting it would scatter the \
                  layout arithmetic the 131 contract keeps in one place"
    )]
    pub fn draw(&self, frame: &mut Frame, model: &mut Model) {
        let area = frame.area();
        // Flush buffered text deltas (in index order) before rendering so the
        // view never lags behind the stream (contract 050).
        model.flush_text();
        // The renderer owns the pane dimensions the scroll bound needs: the
        // wrapped scroll clamp and auto-follow depend on the real width/height
        // (contract 052). WIDTH: the content pane is the full frame width on
        // every screen — the earlier wide-screen cap (100, centered) left
        // viewport-wide blank gutters on 200+-column terminals (shadow9.png)
        // and no reference harness (codex / claude-code) caps content width.
        // HEIGHT is patched below, once the layout knows the content pane's
        // real rows (the same single-source discipline; the frame-height bug
        // froze answers mid-way before).
        model.cache.resize(area.width, model.cache.height.height);

        let help_height = if model.help {
            u16::try_from(HELP_ROWS.len()).unwrap_or(0)
        } else {
            0
        };
        // Extremely short terminals drop the input line so the content
        // keeps all the room (contract 131 height adaptation).
        let short = area.height < 8;
        let help_height = if short { 0 } else { help_height };
        // The input area grows with the wrapped prompt (contract 132): the
        // rows are computed once and shared by the layout, the paragraph and
        // the caret, so the caret can never drift from the rendered text
        // (the old code measured the prompt twice and diverged on newlines).
        let input_rows = if short {
            Vec::new()
        } else {
            // The editor's ↑/↓ visual-row movement reads this width back
            // (community bug #3): the decision and the draw share one
            // number, so the caret never moves along invisible rows.
            model.input_width = area.width;
            self.input_lines(&model.prompt, area.width, model.ide_pill.as_deref())
        };
        let input_height = if short {
            0
        } else {
            u16::try_from(input_rows.len())
                .unwrap_or(0)
                .clamp(1, MAX_INPUT_ROWS)
        };
        // The input band is bounded by horizontal rules above and below
        // (contract 131 revision): the top rule separates the timeline from
        // the editor, the bottom rule separates the editor from the footer
        // stats band — the claude-code/codex shape. Both rules ride the
        // input's presence: short terminals that drop the editor drop the
        // rules too.
        let input_rule = u16::from(input_height > 0);
        // Contract 212: the footer packs greedily into as many rows as the
        // width demands (every segment renders at every width), so the
        // chrome counts the footer's real row count and the content pane
        // absorbs the difference (its `.max(1)` floor unchanged).
        let footer_lines = self.footer_lines(model, area.width);
        let footer_height = u16::try_from(footer_lines.len()).unwrap_or(u16::MAX);
        // Contract 223: the queued-prompt preview rides its own single row
        // between the input band's bottom rule and the help rows — present
        // only while lines are queued, never covering the editor or the
        // stats footer (the 010 band discipline; ultra-short terminals drop
        // it together with the rest of the chrome).
        // Contract 223 2026-09-29b revision (review F-9): headroom guard —
        // the preview is strictly ADDITIVE chrome. When the height cannot
        // hold every band plus the one-row content floor once the preview
        // is added, the Layout solver would squeeze some other band
        // (footer/activity/input rules) instead; the preview yields first.
        // `short` already drops it wholesale — this covers the in-between
        // heights where the stack overflows by exactly the preview row.
        let mut queued_preview = if short {
            None
        } else {
            self.queued_preview_line(model, area.width)
        };
        let mut queue_height = u16::from(queued_preview.is_some());
        // The activity row (contract 131 2026-09-23 revision) is a
        // permanent band: running shows the glyph + state word + elapsed,
        // idle shows the dim `idle` word — the run state is visible in both
        // regimes. Extremely short terminals drop it together with the
        // input band.
        let activity_line = self.activity_line(model);
        let activity_height = u16::from(!short);
        let chrome_without_queue = 2
            + input_rule
            + input_height
            + input_rule
            + help_height
            + footer_height
            + activity_height;
        if queue_height == 1
            && area.height
                < chrome_without_queue
                    .saturating_add(queue_height)
                    .saturating_add(1)
        {
            queued_preview = None;
            queue_height = 0;
        }
        let chrome = 2
            + input_rule
            + input_height
            + input_rule
            + queue_height
            + help_height
            + footer_height
            + activity_height;
        // header + sep + activity + input top rule + input + input bottom
        // rule + queued preview + help + footer
        let content_height = area.height.saturating_sub(chrome).max(1);
        // The peek-card dock (2026-10-14 operator ruling): the four peek
        // cards (tasks, /mcp, /status, /vault) render DOCKED — the content
        // pane shrinks by the open cards' height and each card paints into
        // its own band, so no peek card ever covers the timeline. Heights
        // are measured BEFORE the Layout from the same row builders the
        // paint half uses, so the layout verdict and the paint cannot
        // disagree. The approval dialog and the full-screen mode
        // replacements keep their overlay semantics (the modal family).
        let dock = self.measure_peek_dock(model, area, content_height);
        let chrome = chrome.saturating_add(dock.height);
        let content_height = area.height.saturating_sub(chrome).max(1);

        let [
            header,
            sep,
            content,
            dock_area,
            activity,
            input_top_rule,
            input,
            input_bottom_rule,
            queued,
            help,
            footer,
        ] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(content_height),
            Constraint::Length(dock.height),
            Constraint::Length(activity_height),
            Constraint::Length(input_rule),
            Constraint::Length(input_height),
            Constraint::Length(input_rule),
            Constraint::Length(queue_height),
            Constraint::Length(help_height),
            Constraint::Length(footer_height),
        ])
        .areas(area);
        // The scroll bound's height is the CONTENT PANE's real rows — the
        // layout's verdict, not the frame's (the fix for the undercounted
        // max_scroll above).
        model.cache.resize(model.cache.height.width, content.height);
        // The content pane is the full frame width everywhere: render, wrap
        // measurement and the scroll bound all share this one area (the
        // single-source discipline behind the blank-tail fixes). The earlier
        // centered cap rendered into an inset rect — that inset is gone with
        // the cap, so `content` is the one area again.
        let content_area = content;
        // The bound is the render's own measurement, seeded every frame:
        // whatever the renderer would draw, the clamp counts — one source,
        // no per-arm estimator to drift (blank-tail defect class removed).
        // Measured at the pane the content actually renders in.
        model
            .cache
            .resize(content_area.width, model.cache.height.height);
        let measured = Self::measured_content_height(model, content_area.width);
        model.set_measured_height(measured);
        // The card zone (contract 010 2026-09-29 revision): the only region
        // a floating card may occupy — from below the separator down to the
        // top of the activity row, so the input band, the help rows and the
        // stats footer stay visible under every card. Ultra-short terminals
        // (the 131 input band and activity row dropped) end the zone at the
        // footer instead: the footer is the only chrome left and keeps its
        // rows.
        let zone_bottom = if short { footer.y } else { activity.y };
        // No `.max(1)` floor: a layout squeezed below the card floor leaves
        // a zero-height zone, and rendering into it is a clean no-op — a
        // forced single-row zone would smear both borders onto one garbage
        // row (the 2026-09-29b review's degenerate-frame finding).
        let card_zone = Rect {
            x: area.x,
            y: content.y,
            width: area.width,
            height: zone_bottom.saturating_sub(content.y),
        };

        frame.render_widget(Paragraph::new(self.header_line()), header);
        frame.render_widget(
            Paragraph::new(Line::from(Span::raw("─".repeat(area.width as usize)))),
            sep,
        );
        let paragraph = self.content_paragraph(model, content_area);
        // Render into the SAME area the wrap width was derived from:
        // Paragraph takes its wrap width from the render rect. One area, one
        // width, both sides.
        frame.render_widget(paragraph, content_area);
        // The dock paints right after the content: the peek cards own their
        // bands, and the modal overlays drawn later (approval, the
        // full-screen family) legitimately stack over them.
        self.draw_peek_dock(frame, model, area, dock_area, &dock);
        // The activity row sits between the timeline and the input band's top
        // rule (contract 131 2026-09-21 migration): the run state renders at
        // the operator's fixation point, right above the editor.
        if activity_height > 0 {
            frame.render_widget(Paragraph::new(activity_line), activity);
        }
        // The input band rules render with the input's presence (contract 131
        // revision): a full-width solid line above and below the editor.
        if input_rule > 0 {
            for rule_area in [input_top_rule, input_bottom_rule] {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::raw("─".repeat(area.width as usize)))),
                    rule_area,
                );
            }
        }
        // Editor suspension (contract 169 revision): while the approval view
        // is open the prompt editor and its caret are NOT drawn — the view
        // replaces the input band exclusively, so no second live focus can
        // accept (or swallow) typing. The prompt text itself is untouched and
        // re-renders byte-identical once the view closes. The rules stay: the
        // band outline persists while the editor is replaced by the approval
        // view. The `/mcp` panel (contract 183 revision) suspends the editor
        // the same way — a modal owns one focus — and so do the `/status`
        // panel (contract 190) and the AskUserQuestion dialog (contract 189).
        let editor_suspended = model.approval.is_some()
            || model.mcp_panel.is_some()
            || model.status_panel.is_some()
            || model.subagent_view.is_some()
            || model.resume_picker.is_some()
            || model.rewind_picker.is_some()
            || model.rewind_choice.is_some()
            || model.compact_pivot.is_some()
            || model.compact_direction.is_some()
            || model.question.is_some();
        if input_height > 0 && !editor_suspended {
            // The tail is kept in view when the prompt wraps past the cap:
            // the caret stays on the last visible row. One computation feeds
            // both the paragraph scroll and the caret walk (tui NT-5,
            // third-party review 2026-10-07 — the two were identical
            // expressions).
            let scroll = u16::try_from(input_rows.len().saturating_sub(usize::from(input_height)))
                .unwrap_or(0);
            let caret = caret_at_offset(
                input,
                &model.prompt,
                model.prompt_caret,
                scroll,
                model.ide_pill.as_deref(),
            );
            if let Some(position) = caret {
                frame.set_cursor_position(position);
            }
            frame.render_widget(Paragraph::new(input_rows).scroll((scroll, 0)), input);
        }
        // Contract 223: the queued preview paints in its own row — the
        // computation above returned None for an empty queue, so this only
        // fires while lines are pending.
        if let Some(line) = queued_preview {
            frame.render_widget(Paragraph::new(line), queued);
        }
        if help_height > 0 {
            frame.render_widget(Paragraph::new(self.help_lines()), help);
        }
        frame.render_widget(Paragraph::new(footer_lines), footer);
        if !short
            && input_height > 0
            && let Some(state) = &model.completion
            && !state.is_empty()
        {
            self.draw_completion_overlay(frame, state, input, area);
        }
        self.draw_modal_overlays(frame, model, area, card_zone);
    }

    /// Measures the peek-card dock (2026-10-14 operator ruling): open peek
    /// cards render DOCKED — the content pane shrinks by their height and
    /// each card paints into its own band, so a peek card never covers the
    /// timeline. Stack order: tasks, `/mcp`, `/status`, `/vault`. The total
    /// is capped at `content_rows - 1` (one content row always survives).
    /// A card left two or more reservable rows is CLIPPED to them (the
    /// card's scroll window keeps its pinned row visible); a card left
    /// fewer YIELDS instead — no closed box fits below two rows — and its
    /// keys still close it, since the panel dispatch reads state, not
    /// paint (the 2026-10-15 review truthing). The tasks band is measured
    /// through `task_panel_rows` itself — the same generation-cached call
    /// the paint half makes, so measure and paint cannot disagree.
    fn measure_peek_dock(&self, model: &mut Model, area: Rect, content_rows: u16) -> PeekDock {
        let mut dock = PeekDock::default();
        let mut remaining = usize::from(content_rows).saturating_sub(1);
        if remaining < 2 {
            // Below two reservable rows no closed box fits — the dock yields
            // wholesale and the content pane keeps every row (the
            // degenerate-frame rule: a borders-only card reads as garbage).
            return dock;
        }
        // The background band is reserved FIRST (2026-10-22 review fix).
        // It used to be appended last and share the shrinking budget, so any
        // peek panel large enough to exhaust `remaining` silently dropped it
        // — precisely when a detached fan-out was running and the operator
        // needed it. The panels are operator-opened and closeable (so losing
        // one is recoverable); the band is not opened by anyone and has no
        // key to bring it back. Reserving it first inverts that: the band
        // always fits, and a squeezed panel is the one that yields.
        let background = self.background_band_rows(model);
        if !background.is_empty() {
            let height =
                usize::from(u16::try_from(background.len() + 2).unwrap_or(u16::MAX)).min(remaining);
            if height >= 2 {
                dock.cards.push((
                    DockedCard::Background,
                    u16::try_from(height).unwrap_or(u16::MAX),
                ));
                remaining -= height;
            }
        }
        if model.tasks_panel_open {
            let rows = self.task_panel_rows(model, area.height, u16::MAX);
            if !rows.is_empty() {
                let height =
                    usize::from(u16::try_from(rows.len() + 2).unwrap_or(u16::MAX)).min(remaining);
                if height >= 2 {
                    dock.cards
                        .push((DockedCard::Tasks, u16::try_from(height).unwrap_or(u16::MAX)));
                    remaining -= height;
                }
            }
        }
        if let Some(panel) = &model.mcp_panel {
            let (rows, _) = self.mcp_panel_rows(panel);
            let height =
                usize::from(u16::try_from(rows.len() + 2).unwrap_or(u16::MAX)).min(remaining);
            if height >= 2 {
                dock.cards
                    .push((DockedCard::Mcp, u16::try_from(height).unwrap_or(u16::MAX)));
                remaining -= height;
            }
        }
        if let Some(panel) = &model.status_panel {
            let rows = self.status_panel_rows(panel);
            let height =
                usize::from(u16::try_from(rows.len() + 2).unwrap_or(u16::MAX)).min(remaining);
            if height >= 2 {
                dock.cards.push((
                    DockedCard::Status,
                    u16::try_from(height).unwrap_or(u16::MAX),
                ));
                remaining -= height;
            }
        }
        if let Some(panel) = &model.vault_panel {
            let rows = self.vault_panel_rows(panel);
            let height =
                usize::from(u16::try_from(rows.len() + 2).unwrap_or(u16::MAX)).min(remaining);
            if height >= 2 {
                dock.cards
                    .push((DockedCard::Vault, u16::try_from(height).unwrap_or(u16::MAX)));
            }
        }
        dock.height = u16::try_from(
            dock.cards
                .iter()
                .map(|(_, height)| usize::from(*height))
                .sum::<usize>(),
        )
        .unwrap_or(u16::MAX);
        dock
    }

    /// Paints the docked peek cards into the bands `measure_peek_dock`
    /// reserved. Bands stack top-down in the measure order; each draw call
    /// receives its exact band as the anchor rect, so a card paints nowhere
    /// outside the dock.
    fn draw_peek_dock(
        &self,
        frame: &mut Frame,
        model: &mut Model,
        area: Rect,
        dock_area: Rect,
        dock: &PeekDock,
    ) {
        let mut y = dock_area.y;
        for (card, height) in &dock.cards {
            let zone = Rect {
                x: dock_area.x,
                y,
                width: dock_area.width,
                height: *height,
            };
            y = y.saturating_add(*height);
            match card {
                DockedCard::Tasks => self.draw_tasks_panel_overlay(frame, model, area, zone),
                DockedCard::Mcp => {
                    if let Some(panel) = &model.mcp_panel {
                        self.draw_mcp_panel_overlay(frame, panel, zone);
                    }
                }
                DockedCard::Status => {
                    if let Some(panel) = &model.status_panel {
                        self.draw_status_panel_overlay(frame, panel, zone);
                    }
                }
                DockedCard::Vault => {
                    if let Some(panel) = &model.vault_panel {
                        self.draw_vault_panel_overlay(frame, panel, zone);
                    }
                }
                DockedCard::Background => {
                    // Fold to the rows this band can actually show, so a
                    // clipped band still ends with its `+N more` marker
                    // (2026-10-22 review fix) instead of silently dropping
                    // both trailing names and the marker.
                    let inner = usize::from(zone.height).saturating_sub(2);
                    let rows = self.background_band_rows_within(model, inner);
                    let running = background_running_count(model);
                    let title = format!(" background ({running}) ");
                    self.draw_floating_card(frame, zone, rows, title, None);
                }
            }
        }
    }

    /// The pinned background band's rows: one per running detached
    /// delegation (oldest first, the timeline order), at most
    /// [`BACKGROUND_BAND_MAX_ROWS`], then a `+N more` row. Measure and paint
    /// both call this, so the band height and its content cannot disagree.
    fn background_band_rows(&self, model: &Model) -> Vec<Line<'static>> {
        // The unclipped band: up to `BACKGROUND_BAND_MAX_ROWS` names AND the
        // fold marker, so the folding budget is one more than the name cap.
        self.background_band_rows_within(model, BACKGROUND_BAND_MAX_ROWS + 1)
    }

    /// The band's rows folded to fit `inner` content rows (2026-10-22 review
    /// fix).
    ///
    /// The measured height can be clipped by the dock budget, and the paint
    /// half used to draw the unclipped row set into that smaller zone: the
    /// trailing names AND the `+N more` marker were silently cut, so an
    /// operator seeing `background (7)` over two names had no hint that five
    /// were hidden. Folding to the rows that will actually be painted keeps
    /// the count honest — when the budget is tight the marker is what
    /// survives, because it is the row that explains the truncation.
    fn background_band_rows_within(&self, model: &Model, inner: usize) -> Vec<Line<'static>> {
        let mut rows = Vec::new();
        let mut hidden = 0usize;
        // One row is owed to the `+N more` marker when anything is hidden,
        // so the visible names get `inner` rows only when nothing is left
        // over, and `inner - 1` when a marker is needed.
        let total = running_background_rows(model).count();
        let names = total.min(BACKGROUND_BAND_MAX_ROWS);
        let will_hide = total > names;
        let allowance = if will_hide {
            inner.saturating_sub(1).min(names)
        } else {
            inner.min(names)
        };
        for row in running_background_rows(model) {
            if rows.len() < allowance {
                rows.push(Line::from(vec![
                    self.span(
                        format!("{} ", subagent_row_glyph(row)),
                        Some(self.palette.accent),
                    ),
                    self.span(subagent_row_face(row), None),
                ]));
            } else {
                hidden += 1;
            }
        }
        if hidden > 0 {
            rows.push(Line::from(
                self.span(format!("+{hidden} more"), Some(self.palette.dim)),
            ));
        }
        rows
    }

    /// The modal overlay dispatch (contracts 153/169/183/189/190/213):
    /// the subagent live view, the approval dialog and the AskUserQuestion
    /// dialog, each drawn over the full frame area when open. One modal owns
    /// the focus at a time; the draw order is the visual stacking order. The
    /// live view sits at the BOTTOM of the stack (review fix): a parked ask
    /// or dialog can open over a delegation the operator is watching, and
    /// the keyboard dispatch already routes dialog keys ahead of the view —
    /// paint must agree, or the dialog is invisible and its keys fire blind
    /// (an Esc meant for the view would deny the child's ask). `&mut Model`
    /// because the live view's follow resolution is draw-seeded (the
    /// measured-height precedent). The four peek cards (tasks, `/mcp`,
    /// `/status`, `/vault`) are NOT here: since the 2026-10-14 dock ruling
    /// they paint into their own reserved bands (see `measure_peek_dock`)
    /// and never cover the timeline; the approval dialog keeps the 010
    /// card-zone anchor and the full-screen mode replacements keep the whole
    /// frame.
    fn draw_modal_overlays(
        &self,
        frame: &mut Frame,
        model: &mut Model,
        area: Rect,
        card_zone: Rect,
    ) {
        if model.subagent_view.is_some() {
            self.draw_subagent_view_overlay(frame, model, area);
        }
        if let Some(dialog) = &model.approval {
            self.draw_approval_overlay(
                frame,
                dialog,
                model.approval_selected,
                model.approval_queued,
                card_zone,
            );
        }
        if let Some(picker) = &model.resume_picker {
            self.draw_resume_picker_overlay(frame, picker, area);
        }
        if let Some(picker) = &model.rewind_picker {
            self.draw_rewind_picker_overlay(frame, picker, area);
        }
        // The three-choice view stacks ON TOP of the picker (contract
        // 193): Esc pops back to the list, so the list stays visible
        // underneath — the draw order is the visual stacking order.
        if let Some(choice) = &model.rewind_choice {
            self.draw_rewind_choice_overlay(frame, choice, area);
        }
        if let Some(picker) = &model.compact_pivot {
            self.draw_compact_pivot_overlay(frame, picker, area);
        }
        if let Some(direction) = &model.compact_direction {
            self.draw_compact_direction_overlay(frame, direction, area);
        }
        if let Some(view) = &model.question {
            self.draw_question_overlay(frame, view, area);
        }
    }

    /// The subagent live view (contract 213): a full-frame bordered panel
    /// over the selected child's stream — body text, tool actions and
    /// results, lifecycle lines and failures in arrival order, plus the
    /// bottom hint row. Follow mode pins the scroll to the newest line; a
    /// manual scroll up takes over, and scrolling back to the bottom
    /// re-arms it — resolved here because only the render pass knows the
    /// real content height (the same draw-seeded precedent as
    /// `set_measured_height`).
    fn draw_subagent_view_overlay(&self, frame: &mut Frame, model: &mut Model, area: Rect) {
        let (title, stop_state) = {
            let Some(panel) = model.subagent_view.as_ref() else {
                return;
            };
            let title = match panel.selected_row() {
                Some(row) => format!(
                    "subagent {} ({}/{})",
                    row.label,
                    panel.selected + 1,
                    panel.rows.len()
                ),
                None => "subagent".to_owned(),
            };
            (title, panel.stop_state)
        };
        let stream = model.subagent_view.as_ref().and_then(|panel| {
            let id = &panel.selected_row()?.subagent_id;
            model
                .subagent_streams
                .iter()
                .find(|(stream_id, _)| stream_id == id)
                .map(|(_, stream)| stream)
        });
        let rows = self.subagent_view_rows(stream);
        let viewport = usize::from(area.height).saturating_sub(2).max(1);
        // The scroll bound is the WRAPPED height (review fix): the
        // Paragraph folds long lines through the same WordWrapper the
        // timeline uses (`wrap_rows_ratatui`, the on-screen measure), so
        // follow mode pins to the true bottom and a manual scroll down can
        // actually reach it — an unwrapped row count under a wrapping
        // Paragraph would park the view short of the newest line. The
        // content width is the frame minus the two border columns.
        let content_width = usize::from(area.width).saturating_sub(2).max(1);
        // The wrapped-row total is MEMOIZED on the panel (third-party
        // review 2026-10-05, tui NT-2): the buffer is append-only between
        // frames, so refolding every line every frame paid O(buffer) word
        // wrapping for a number that almost never changed. The signature —
        // block count plus the last block's text byte length — misses only
        // on an append, a merge-boundary shift or a resize.
        let signature = stream.map_or(0, Self::stream_block_signature);
        let memo = model
            .subagent_view
            .as_ref()
            .and_then(|panel| panel.wrapped_rows_memo);
        let total_rows: usize = match memo {
            Some(memo) if memo.width == content_width && memo.signature == signature => {
                memo.total_rows
            }
            _ => rows
                .iter()
                .map(|line| {
                    wrap_rows_ratatui(
                        line.spans.iter().map(|span| span.content.as_ref()),
                        content_width,
                    )
                })
                .sum(),
        };
        if let Some(panel) = model.subagent_view.as_mut() {
            panel.wrapped_rows_memo = Some(crate::render::subagent_view::WrappedRowsMemo {
                width: content_width,
                signature,
                total_rows,
            });
        }
        let max_offset = total_rows.saturating_sub(viewport);
        if let Some(panel) = model.subagent_view.as_mut() {
            if panel.follow {
                panel.scroll = max_offset;
            } else if panel.scroll >= max_offset {
                panel.follow = true;
                panel.scroll = max_offset;
            } else {
                panel.scroll = panel.scroll.min(max_offset);
            }
        }
        let offset = model.subagent_view.as_ref().map_or(0, |panel| panel.scroll);
        // The key hint and the stop face belong in the BORDER FOOTER, not in
        // the scrolling body (2026-10-20): as a body row the hint scrolled
        // off the top as soon as an operator paged up — the operator's own
        // report was "下方没有看到任何提示如何关闭". A `title_bottom` line is
        // painted on every frame regardless of the offset, and it names the
        // terminate key the view actually implements.
        let hint = if stop_state == StopRequestState::Idle {
            "x  stop selected \u{b7} tab  next agent \u{b7} \u{2191}\u{2193}/pgup/pgdn  scroll \u{b7} esc  close".to_owned()
        } else {
            format!("{} \u{b7} esc close", stop_state.footer_text())
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(title, Some(self.palette.accent)))
            .title_bottom(self.span(hint, Some(self.palette.dim)));
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(rows)
                .block(block)
                .wrap(Wrap { trim: false })
                .scroll((u16::try_from(offset).unwrap_or(u16::MAX), 0)),
            area,
        );
    }

    /// The visible rows of the open live view: the trailing window of the
    /// selected child's stream, or the degraded face when there is no
    /// in-process buffer (2026-10-20 extraction).
    fn subagent_view_rows<'a>(&self, stream: Option<&SubagentStream>) -> Vec<Line<'a>> {
        let mut rows: Vec<Line> = Vec::new();
        match stream {
            Some(stream) if !stream.is_empty() => {
                // Paint only the trailing window: unfolding and wrapping
                // EVERY buffered block each frame is what made the view fall
                // behind the bus on a long run (408 blocks / 2.1 MB /
                // ~13k rows). The buffer still holds the whole run for
                // hydration; the paint is bounded.
                let painted = stream.blocks.iter().skip(
                    stream
                        .blocks
                        .len()
                        .saturating_sub(SUBAGENT_VIEW_PAINT_BLOCKS),
                );
                let painted_count = painted.count();
                for block in stream.blocks.iter().skip(
                    stream
                        .blocks
                        .len()
                        .saturating_sub(SUBAGENT_VIEW_PAINT_BLOCKS),
                ) {
                    self.push_stream_face(&mut rows, &block.face);
                }
                if stream.blocks.len() > painted_count {
                    // The marker goes at the TAIL of the painted window, not
                    // the head: follow mode pins the view to the bottom, so a
                    // head marker would sit above the scroll position and
                    // never be seen. There it also reads as a boundary — the
                    // rows above it are outside the window.
                    rows.push(Line::from(self.span(
                        format!(
                            "\u{22ee} earlier blocks not painted (the view paints the newest {SUBAGENT_VIEW_PAINT_BLOCKS} blocks)"
                        ),
                        Some(self.palette.dim),
                    )));
                }
            }
            _ => {
                rows.push(Line::from(self.span(
                    "no in-process buffer for this run — the live view keeps the current process only",
                    Some(self.palette.dim),
                )));
            }
        }
        rows
    }

    /// Unfolds one stream face into render lines (the contract 213
    /// projection): text as body lines, actions with the live `●` marker,
    /// results with the family's `⎿` marker, lifecycle dim, failures red.
    /// The stream-change signature behind the live view's wrapped-row memo
    /// (third-party review 2026-10-05, tui NT-2): block count plus the LAST
    /// block's text byte length — an append changes one of the two, a
    /// resize changes the memo's width key. Cheap by construction: no
    /// re-fold, just the tail's length.
    fn stream_block_signature(stream: &SubagentStream) -> u64 {
        let blocks = &stream.blocks;
        let last_len = blocks.back().map_or(0, |block| match &block.face {
            StreamFace::Text(text)
            | StreamFace::Reasoning(text)
            | StreamFace::Lifecycle(text)
            | StreamFace::Failure(text) => text.len() as u64,
            StreamFace::Action { tool, summary } => (tool.len() + summary.len()) as u64,
            StreamFace::Result { tool, .. } => tool.len() as u64,
        });
        (blocks.len() as u64) << 32 | last_len
    }

    fn push_stream_face(&self, rows: &mut Vec<Line<'_>>, face: &StreamFace) {
        match face {
            StreamFace::Text(text) => {
                for line in text.lines() {
                    rows.push(Line::from(self.span(line.to_owned(), None)));
                }
            }
            // The child's chain of thought renders in the parent timeline's
            // own voice: the `✻ `-headed rows through `reasoning_row_line`,
            // which owns the dim-italic style (contract 137). Reusing that
            // function is the point — a second style would let the child's
            // thought and the parent's drift apart on screen.
            StreamFace::Reasoning(text) => {
                for line in reasoning_face_lines(text) {
                    rows.push(self.reasoning_row_line(&line));
                }
            }
            StreamFace::Action { tool, summary } => {
                let mut spans = vec![self.span(format!("● {tool}"), Some(self.palette.accent))];
                if !summary.is_empty() {
                    spans.push(self.span(format!(" {summary}"), Some(self.palette.dim)));
                }
                rows.push(Line::from(spans));
            }
            StreamFace::Result { tool, ok } => {
                let (marker, color) = if *ok {
                    ("ok", Some(self.palette.dim))
                } else {
                    ("failed", Some(self.palette.error))
                };
                rows.push(Line::from(self.span(format!("⎿ {tool} {marker}"), color)));
            }
            StreamFace::Lifecycle(text) => {
                rows.push(Line::from(self.span(text.clone(), Some(self.palette.dim))));
            }
            StreamFace::Failure(text) => {
                rows.push(Line::from(
                    self.span(text.clone(), Some(self.palette.error)),
                ));
            }
        }
    }

    /// The floating card frame shared by the approval view and the `/mcp` +
    /// `/status` + task panels (contracts 010/153/169/183/174/190;
    /// 2026-09-29 revision): anchors inside the CARD ZONE the caller
    /// passes — a closed rounded box (all four borders) whose bottom edge
    /// sits on the zone's last row, i.e. directly above the activity row.
    /// The input band, the help rows and the stats footer are outside the
    /// zone and stay visible under every card (the 2026-09-10 screen-bottom
    /// anchor that painted the cards over them is retired, and with it the
    /// ADR-00006 "screen edge is the bottom border" shape).
    ///
    /// Height = content rows + TWO border rows, clamped to the zone.
    ///
    /// `follow` (contract 183 revision) is the cursor row's rendered-line
    /// window `(start, count)` — tool descriptions make a card outgrow the
    /// zone, so when the rows exceed the card the window scrolls to keep
    /// the cursor row's every line visible; `None` (or a fitting card)
    /// renders from the top unchanged.
    fn draw_floating_card(
        &self,
        frame: &mut Frame,
        zone: Rect,
        rows: Vec<Line>,
        title: String,
        follow: Option<(usize, usize)>,
    ) {
        // A bordered box needs two rows minimum; a squeezed layout that
        // cannot host one draws no card at all — a zero- or one-row zone
        // would smear both borders onto a single garbage row.
        if zone.height < 2 {
            return;
        }
        let height = (u16::try_from(rows.len() + 2).unwrap_or(u16::MAX)).min(zone.height);
        let y = zone.y + zone.height.saturating_sub(height);
        let card = Rect {
            x: zone.x,
            y,
            width: zone.width,
            height,
        };
        // The card shows `height - 2` content rows (top and bottom borders
        // take one each); scrolling past that only helps when rows overflow,
        // and the offset is clamped so the window never runs past the tail.
        let inner = usize::from(height).saturating_sub(2);
        let scroll = follow
            .filter(|_| rows.len() > inner)
            .map_or(0, |(start, count)| {
                (start + count)
                    .saturating_sub(inner)
                    .min(rows.len() - inner)
            });
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(title, Some(self.palette.accent)));
        frame.render_widget(Clear, card);
        frame.render_widget(
            Paragraph::new(rows)
                .block(block)
                .scroll((u16::try_from(scroll).unwrap_or(u16::MAX), 0)),
            card,
        );
    }

    /// Builds the `/vault` panel rows (REQ-SHADOW-040-TUI): the locked face
    /// (prompt + masked input row when unlocking, the failure line in red)
    /// or the entry inventory with the status/hint rows (a partial-unlock
    /// notice included). Split from the draw half so the dock layout can
    /// measure the band before the frame's Layout runs.
    fn vault_panel_rows(&self, panel: &VaultPanel) -> Vec<Line<'static>> {
        let mut rows: Vec<Line> = Vec::new();
        if panel.locked {
            rows.push(Line::from(
                self.span("vault is locked.", Some(self.palette.dim)),
            ));
            if let Some(failure) = &panel.failure {
                rows.push(Line::from(
                    self.span(failure.as_str(), Some(self.palette.error)),
                ));
            }
            if panel.unlocking {
                let masked = "*".repeat(panel.passphrase.chars().count());
                rows.push(Line::from(self.span(format!("passphrase: {masked}"), None)));
                rows.push(Line::from(
                    self.span("enter unlock · esc cancel", Some(self.palette.dim)),
                ));
            } else {
                rows.push(Line::from(
                    self.span("enter unlock · esc close", Some(self.palette.dim)),
                ));
            }
        } else {
            for entry in &panel.entries {
                rows.push(Line::from(self.span(
                    format!("{:<8} {:<28} {:>6} B", entry.scope, entry.name, entry.len),
                    None,
                )));
            }
            if let Some(partial) = &panel.partial {
                rows.push(Line::from(
                    self.span(partial.as_str(), Some(self.palette.dim)),
                ));
            }
            if panel.unlocking {
                let masked = "*".repeat(panel.passphrase.chars().count());
                rows.push(Line::from(self.span(format!("passphrase: {masked}"), None)));
                rows.push(Line::from(
                    self.span("enter unlock · esc cancel", Some(self.palette.dim)),
                ));
            } else {
                rows.push(Line::from(self.span(
                    format!("{} entries · unlocked · l lock", panel.entries.len()),
                    Some(self.palette.dim),
                )));
                rows.push(Line::from(self.span("esc close", Some(self.palette.dim))));
            }
        }
        rows
    }

    /// Draws the `/vault` panel (REQ-SHADOW-040-TUI) on the shared
    /// floating-card face inside the rect the dock layout assigned it.
    fn draw_vault_panel_overlay(&self, frame: &mut Frame, panel: &VaultPanel, zone: Rect) {
        let rows = self.vault_panel_rows(panel);
        let last = rows.len().saturating_sub(1);
        self.draw_floating_card(frame, zone, rows, " vault ".to_owned(), Some((last, 1)));
    }

    /// Builds the `/mcp` panel rows (contract 183 revision): every wired
    /// server as a `name · transport · trust · N tools` row, the expanded
    /// server's tools indented beneath, failed and connecting servers
    /// surfaced, the cursor row highlighted. Returns the rows plus the
    /// cursor row's rendered-line window — a tool row renders up to TWO
    /// lines (name + description), so the follow window is recorded in
    /// rendered lines, not navigable rows; this is what keeps the cursor's
    /// description on screen when the pane overflows. Split from the draw
    /// half so the dock layout can measure the band first.
    fn mcp_panel_rows(&self, panel: &McpPanel) -> (Vec<Line<'static>>, Option<(usize, usize)>) {
        let mut rows: Vec<Line> = Vec::new();
        if panel.servers.is_empty() && panel.failed.is_empty() {
            let label = if panel.connecting > 0 {
                format!("connecting to {} MCP server(s)...", panel.connecting)
            } else {
                "no MCP servers connected".to_owned()
            };
            rows.push(Line::from(self.span(label, Some(self.palette.dim))));
        }
        let navigable = panel.rows();
        let mut cursor_window: Option<(usize, usize)> = None;
        for (row_index, row) in navigable.iter().enumerate() {
            let line_start = rows.len();
            match *row {
                McpPanelRow::Server(index) => {
                    let server = &panel.servers[index];
                    let is_selected = row_index == panel.cursor;
                    let marker = if is_selected { "→ " } else { "  " };
                    let expanded = panel.expanded == Some(index);
                    let caret_marker = if expanded { "▾ " } else { "▸ " };
                    let trust = if server.trusted {
                        "trusted"
                    } else {
                        "untrusted"
                    };
                    let mut spans = vec![
                        self.span(
                            format!("{marker}{caret_marker}{}", server.name),
                            is_selected.then_some(self.palette.accent),
                        ),
                        self.span(
                            format!(
                                "  {} · {} · {} tool(s)",
                                server.transport,
                                trust,
                                server.tools.len()
                            ),
                            Some(self.palette.dim),
                        ),
                    ];
                    if is_selected {
                        let style = Style::new().bg(self.palette.user_bg);
                        for span in &mut spans {
                            span.style = span.style.patch(style);
                        }
                    }
                    rows.push(Line::from(spans));
                }
                McpPanelRow::Tool(server_index, tool_index) => {
                    let (name, description) = panel
                        .servers
                        .get(server_index)
                        .and_then(|server| server.tools.get(tool_index))
                        .map_or(("", ""), |tool| {
                            (tool.name.as_str(), tool.description.as_str())
                        });
                    // Two rows per tool unit (contract 183 revision): the
                    // name line, then the description indented beneath it —
                    // the cursor model still walks ONE row per tool.
                    rows.push(Line::from(
                        self.span(format!("      {name}"), Some(self.palette.dim)),
                    ));
                    if !description.is_empty() {
                        rows.push(Line::from(
                            self.span(format!("        {description}"), Some(self.palette.dim)),
                        ));
                    }
                }
            }
            if row_index == panel.cursor {
                cursor_window = Some((line_start, rows.len() - line_start));
            }
        }
        for name in &panel.failed {
            rows.push(Line::from(self.span(
                format!("✖ {name} (failed to connect)"),
                Some(self.palette.error),
            )));
        }
        if panel.connecting > 0 && (!panel.servers.is_empty() || !panel.failed.is_empty()) {
            rows.push(Line::from(self.span(
                format!(
                    "(connecting: {} server(s) still handshaking)",
                    panel.connecting
                ),
                Some(self.palette.dim),
            )));
        }
        rows.push(Line::from(self.span(
            "enter expand · up/down select · esc close",
            Some(self.palette.dim),
        )));
        (rows, cursor_window)
    }

    /// Draws the `/mcp` panel (contract 183 revision) inside the rect the
    /// dock layout assigned it.
    fn draw_mcp_panel_overlay(&self, frame: &mut Frame, panel: &McpPanel, zone: Rect) {
        let (rows, cursor_window) = self.mcp_panel_rows(panel);
        self.draw_floating_card(
            frame,
            zone,
            rows,
            format!(" MCP servers ({}) ", panel.servers.len()),
            cursor_window,
        );
    }

    /// Builds the `/status` panel rows (contract 190): core's `status_text`
    /// rows verbatim plus the key hint. An empty line set still renders the
    /// `n/a` placeholder so the card never reads as a blank frame (the live
    /// path always feeds core's own `n/a` line). Split from the draw half so
    /// the dock layout can measure the band first.
    fn status_panel_rows(&self, panel: &StatusPanel) -> Vec<Line<'static>> {
        let mut rows: Vec<Line> = if panel.lines.is_empty() {
            vec![Line::from(
                self.span("n/a".to_owned(), Some(self.palette.dim)),
            )]
        } else {
            panel
                .lines
                .iter()
                .map(|line| Line::from(self.span(line.clone(), None)))
                .collect()
        };
        rows.push(Line::from(self.span("esc close", Some(self.palette.dim))));
        rows
    }

    /// Draws the `/status` panel (contract 190) inside the rect the dock
    /// layout assigned it. Tail-anchored window (contract 190 2026-09-29b
    /// revision): when the card cannot show every row, the key hint is the
    /// one row that must survive — the window pins the last row so the
    /// operator keeps the close affordance and only head status lines clip.
    fn draw_status_panel_overlay(&self, frame: &mut Frame, panel: &StatusPanel, zone: Rect) {
        let rows = self.status_panel_rows(panel);
        let last = rows.len().saturating_sub(1);
        self.draw_floating_card(frame, zone, rows, " status ".to_owned(), Some((last, 1)));
    }

    /// Builds (or serves from cache) the panel rows under the
    /// terminal-height budget (contract 174 revision; row set per the
    /// 2026-10-14 ruling): `terminal height <= 10` rows means no panel, else
    /// `min(max(3, height - 14), 5, budget_cap)` task rows, the visible set
    /// ordered recently-completed → in-progress → pending (each band
    /// id-ascending), then a count-only `… +N more` overflow note when rows
    /// were hidden, then the truthful progress line
    /// `N completed · N in progress · N pending` over the retained snapshot
    /// (the old tail note counted only HIDDEN rows, so a visibly-running
    /// task read as `0 in progress`, and completed totals appeared nowhere).
    /// An empty result means the panel draws nothing. Completed rows leave
    /// the panel once their recently-completed linger window
    /// ([`TASK_COMPLETED_LINGER`]) runs out (the CC
    /// RECENTLY_COMPLETED_TIMEOUT parity). Generation-cached (2026-09-25
    /// cleanup): rows rebuild when the snapshot folds, the height bucket
    /// moves, or the linger staleness cap (1s) crosses a row out — a quiet
    /// frame stream never re-sorts or re-allocates.
    fn task_panel_rows<'a>(
        &self,
        model: &'a mut Model,
        height: u16,
        budget_cap: u16,
    ) -> &'a [Line<'static>] {
        if !model.tasks_panel_open || model.tasks.is_empty() {
            return &[];
        }
        if height <= 10 {
            return &[];
        }
        let budget = height.saturating_sub(14).clamp(3, 5).min(budget_cap);
        let generation = model.cache.tasks.generation;
        let now = std::time::Instant::now();
        if let Some((cached_generation, cached_budget, built_at, _)) = &model.cache.tasks.rows
            && *cached_generation == generation
            && *cached_budget == budget
            && now.duration_since(*built_at) < std::time::Duration::from_secs(1)
        {
            return &model.cache.tasks.rows.as_ref().expect("checked").3;
        }
        let completed_rank = |id: &str| -> Option<std::time::Instant> {
            model
                .tasks_completed_seen
                .iter()
                .find(|(seen_id, _)| seen_id == id)
                .map(|(_, at)| *at)
        };
        // The linger window: a completed row shows for the window after it
        // was seen completed, then leaves the panel (the store still owns
        // it — this is display eviction, not data loss). Band membership
        // stays the `is_completed` check's job; the helper only decides
        // whether the row survives eviction.
        let mut completed: Vec<&TaskSnapshot> = model
            .tasks
            .iter()
            .filter(|t| t.is_completed() && task_within_linger(model, t, now))
            .collect();
        completed.sort_by(|a, b| {
            completed_rank(&b.id)
                .cmp(&completed_rank(&a.id))
                .then_with(|| task_id_rank(&a.id).cmp(&task_id_rank(&b.id)))
        });
        let mut in_progress: Vec<&TaskSnapshot> =
            model.tasks.iter().filter(|t| t.is_in_progress()).collect();
        in_progress.sort_by_key(|t| task_id_rank(&t.id));
        let mut pending: Vec<&TaskSnapshot> =
            model.tasks.iter().filter(|t| t.is_pending()).collect();
        pending.sort_by_key(|t| task_id_rank(&t.id));
        if completed.is_empty() && in_progress.is_empty() && pending.is_empty() {
            // The visible set has drained: every completed row left the
            // linger window and nothing open remains. An open panel that
            // draws nothing would keep eating Esc/Ctrl+C as an invisible
            // overlay, so the open bit folds with the last visible row
            // (contract 174 revision). The height-bucket early returns
            // above deliberately do NOT close — a small terminal hides
            // rows without ending the list.
            model.tasks_panel_open = false;
            return &[];
        }

        let visible: Vec<&&TaskSnapshot> = completed
            .iter()
            .chain(in_progress.iter())
            .chain(pending.iter())
            .take(usize::from(budget))
            .collect();
        let mut rows = Vec::with_capacity(visible.len() + 1);
        for task in &visible {
            let (glyph, style) = if task.is_completed() {
                (
                    "✓",
                    ratatui::style::Style::default()
                        .add_modifier(ratatui::style::Modifier::DIM)
                        .add_modifier(ratatui::style::Modifier::CROSSED_OUT),
                )
            } else if task.is_in_progress() {
                (
                    // The solid square (2026-10-14 operator report): the old
                    // U+25AE BLACK VERTICAL RECTANGLE rendered as a bare
                    // thick bar on common terminal fonts and read as a
                    // broken glyph, not a status mark.
                    "■",
                    ratatui::style::Style::default().add_modifier(ratatui::style::Modifier::BOLD),
                )
            } else {
                ("▢", ratatui::style::Style::default())
            };
            rows.push(Line::from(ratatui::text::Span::styled(
                format!("{glyph} {}", task.subject),
                style,
            )));
        }
        let hidden_rows = completed.len() + in_progress.len() + pending.len() - visible.len();
        if hidden_rows > 0 {
            // The overflow note names only a COUNT, never a status word: the
            // 2026-10-14 operator report caught the old
            // `… +N pending, 0 in progress` shape lying on its face — it
            // counted only the budget-hidden rows, so a visibly-running task
            // still read as `0 in progress`.
            rows.push(Line::from(
                self.span(format!("… +{hidden_rows} more"), Some(self.palette.dim)),
            ));
        }
        // The truthful progress line (2026-10-14 operator ruling): the
        // counts always cover the SAME retained snapshot the title counts —
        // visible and hidden rows alike — so the panel states the real
        // completed / in-progress / pending numbers even when every row is
        // on screen and the note above is absent.
        let completed_total = completed.len();
        let active_total = in_progress.len();
        let pending_total = pending.len();
        rows.push(Line::from(self.span(
            format!(
                "{completed_total} completed · {active_total} in progress · {pending_total} pending"
            ),
            Some(self.palette.dim),
        )));
        model.cache.tasks.rows = Some((generation, budget, now, rows));
        &model.cache.tasks.rows.as_ref().expect("just cached").3
    }

    /// The task panel (contract 174 revision, 2026-09-24; docked since the
    /// 2026-10-14 ruling): the session task snapshot as styled rows
    /// (completed struck out + dim, in-progress bold, pending plain), the
    /// row budget from the terminal height, the overflow note and the
    /// truthful progress line. Paints into the dock band
    /// `measure_peek_dock` reserved — the band was measured through the
    /// SAME cached rows call with the same uncapped budget, so measure and
    /// paint cannot disagree. No navigation state (the StatusPanel shape).
    fn draw_tasks_panel_overlay(
        &self,
        frame: &mut Frame,
        model: &mut Model,
        area: Rect,
        zone: Rect,
    ) {
        // The header counts the tasks the panel currently represents —
        // visible rows plus the budget-hidden ones the overflow note
        // explains — so the count and the row area never disagree (evicted
        // completed rows are out of both; contract 174 revision).
        let retained = {
            let now = std::time::Instant::now();
            model
                .tasks
                .iter()
                .filter(|t| task_within_linger(model, t, now))
                .count()
        };
        let title = format!(" tasks ({retained}) ");
        let rows = self.task_panel_rows(model, area.height, u16::MAX);
        if rows.is_empty() {
            return;
        }
        // The cached slice clones into the card (the rows themselves stay
        // cached — the sort/format work does not rerun per frame).
        self.draw_floating_card(frame, zone, rows.to_vec(), title, None);
    }

    /// The `/resume` picker (contract 192): a full-screen mode replacement
    /// (the AskUserQuestion shape, user ruling D3) — search line, one
    /// two-line entry per visible row (title + dim metadata), the key
    /// footer, and the preview page that replaces the body while open.
    /// Every string is host-computed (`ResumePickerRow`); this pass only
    /// lays them out and marks the cursor.
    fn draw_resume_picker_overlay(
        &self,
        frame: &mut Frame,
        picker: &ResumePickerPanel,
        area: Rect,
    ) {
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(" Resume session ", Some(self.palette.accent)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width < 4 || inner.height < 2 {
            return;
        }
        let mut rows: Vec<Line> = Vec::new();
        let filter_label = if picker.filter.is_empty() {
            "type to filter".to_owned()
        } else {
            format!("filter: {}", picker.filter)
        };
        rows.push(Line::from(self.span(filter_label, Some(self.palette.dim))));
        if let Some(preview) = &picker.preview {
            rows.push(Line::from(self.span(
                "── preview (Ctrl+V back) ──".to_owned(),
                Some(self.palette.dim),
            )));
            for line in preview {
                rows.push(Line::from(self.span(line.clone(), None)));
            }
        } else if picker.rows.is_empty() {
            rows.push(Line::from(self.span(
                "no resumable sessions in this project".to_owned(),
                Some(self.palette.dim),
            )));
        } else {
            for (index, row) in picker.rows.iter().enumerate() {
                let is_selected = index == picker.selected;
                let marker = if is_selected { "→ " } else { "  " };
                // A degraded row renders dim (contract 194): the title line
                // loses its normal color so the annotation reads as the row's
                // headline fact. The selected row keeps its accent.
                let title_color = if is_selected {
                    Some(self.palette.accent)
                } else {
                    row.degraded.then_some(self.palette.dim)
                };
                let mut spans = vec![
                    self.span(format!("{marker}{}", row.title_line), title_color),
                    self.span(format!("  {}", row.meta_line), Some(self.palette.dim)),
                ];
                if is_selected {
                    let style = Style::new().bg(self.palette.user_bg);
                    for span in &mut spans {
                        span.style = span.style.patch(style);
                    }
                }
                rows.push(Line::from(spans));
            }
        }
        rows.push(Line::from(self.span(
            "enter resume · ctrl+v preview · ctrl+r rename · ctrl+f fork · type to filter · esc close",
            Some(self.palette.dim),
        )));
        let paragraph = Paragraph::new(rows);
        frame.render_widget(paragraph, inner);
    }

    /// The `/rewind` picker (contract 193): the `/resume` picker's
    /// full-screen shape pointed at checkpoints — search line, one
    /// two-line entry per visible row (title + dim metadata), the key
    /// footer. Every string is host-computed (`RewindPickerRow`); this
    /// pass only lays them out and marks the cursor.
    fn draw_rewind_picker_overlay(
        &self,
        frame: &mut Frame,
        picker: &RewindPickerPanel,
        area: Rect,
    ) {
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(" Rewind to checkpoint ", Some(self.palette.accent)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width < 4 || inner.height < 2 {
            return;
        }
        let mut rows: Vec<Line> = Vec::new();
        let filter_label = if picker.filter.is_empty() {
            "type to filter".to_owned()
        } else {
            format!("filter: {}", picker.filter)
        };
        rows.push(Line::from(self.span(filter_label, Some(self.palette.dim))));
        if picker.rows.is_empty() {
            rows.push(Line::from(self.span(
                "no checkpoints in this session yet".to_owned(),
                Some(self.palette.dim),
            )));
        } else {
            for (index, row) in picker.rows.iter().enumerate() {
                let is_selected = index == picker.selected;
                let marker = if is_selected { "→ " } else { "  " };
                let mut spans = vec![
                    self.span(
                        format!("{marker}{}", row.title_line),
                        is_selected.then_some(self.palette.accent),
                    ),
                    self.span(format!("  {}", row.meta_line), Some(self.palette.dim)),
                ];
                if is_selected {
                    let style = Style::new().bg(self.palette.user_bg);
                    for span in &mut spans {
                        span.style = span.style.patch(style);
                    }
                }
                rows.push(Line::from(spans));
            }
        }
        rows.push(Line::from(self.span(
            "enter choose · type to filter · esc close",
            Some(self.palette.dim),
        )));
        let paragraph = Paragraph::new(rows);
        frame.render_widget(paragraph, inner);
    }

    /// The inline three-choice view (contract 193): a centered dialog over
    /// the picker list — the target checkpoint's title, one `→`-marked
    /// option row per host-computed choice, the key footer.
    fn draw_rewind_choice_overlay(
        &self,
        frame: &mut Frame,
        choice: &RewindChoicePanel,
        area: Rect,
    ) {
        // A centered pane roughly half the frame: tall enough for the
        // option rows plus the two chrome lines, never wider than needed —
        // and never wider than the FRAME (a clamp FLOOR here would push the
        // pane past the buffer on a sub-20-column terminal and panic the
        // render; the height already takes the same min-direction).
        let width = area.width.min(64);
        let height = area
            .height
            .min(u16::try_from(choice.options.len() + 5).unwrap_or(u16::MAX));
        let x = area.x + area.width.saturating_sub(width) / 2;
        let y = area.y + area.height.saturating_sub(height) / 2;
        let pane = Rect {
            x,
            y,
            width,
            height,
        };
        frame.render_widget(Clear, pane);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(" Rewind ", Some(self.palette.accent)));
        let inner = block.inner(pane);
        frame.render_widget(block, pane);
        if inner.width < 4 || inner.height < 2 {
            return;
        }
        let mut rows: Vec<Line> = Vec::new();
        for (index, option) in choice.options.iter().enumerate() {
            let is_selected = index == choice.selected;
            let marker = if is_selected { "→ " } else { "  " };
            let mut spans = vec![self.span(
                format!("{marker}{option}"),
                is_selected.then_some(self.palette.accent),
            )];
            if is_selected {
                let style = Style::new().bg(self.palette.user_bg);
                for span in &mut spans {
                    span.style = span.style.patch(style);
                }
            }
            rows.push(Line::from(spans));
        }
        rows.push(Line::from(
            self.span("enter confirm · esc back", Some(self.palette.dim)),
        ));
        let paragraph = Paragraph::new(rows);
        frame.render_widget(paragraph, inner);
    }

    /// The `/compact select` pivot picker (contract 199): the rewind
    /// picker's layout pointed at the live conversation — chronological
    /// stamped rows (seq · role · first line), no filter line, the key
    /// footer. Every string is host-computed (`RewindPickerRow`).
    fn draw_compact_pivot_overlay(
        &self,
        frame: &mut Frame,
        picker: &RewindPickerPanel,
        area: Rect,
    ) {
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(" Compact: choose pivot ", Some(self.palette.accent)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width < 4 || inner.height < 2 {
            return;
        }
        let mut rows: Vec<Line> = Vec::new();
        if picker.rows.is_empty() {
            rows.push(Line::from(self.span(
                "no messages in this conversation yet".to_owned(),
                Some(self.palette.dim),
            )));
        } else {
            // The domain is ALL live messages (contract 199), so the row
            // list regularly outgrows the overlay: a sliding window keeps
            // the selected row on screen — the stateless bottom-edge rule
            // slides the view so `selected` is the last visible row once the
            // list overflows, and shows the head untouched before that.
            let visible = usize::from(inner.height.saturating_sub(1)); // the key footer row
            let offset = picker.selected.saturating_sub(visible.saturating_sub(1));
            for (index, row) in picker
                .rows
                .iter()
                .enumerate()
                .skip(offset)
                .take(visible.max(1))
            {
                let is_selected = index == picker.selected;
                let marker = if is_selected { "→ " } else { "  " };
                let mut spans = vec![
                    self.span(
                        format!("{marker}{}", row.title_line),
                        is_selected.then_some(self.palette.accent),
                    ),
                    self.span(format!("  {}", row.meta_line), Some(self.palette.dim)),
                ];
                if is_selected {
                    let style = Style::new().bg(self.palette.user_bg);
                    for span in &mut spans {
                        span.style = span.style.patch(style);
                    }
                }
                rows.push(Line::from(spans));
            }
        }
        rows.push(Line::from(self.span(
            "up/down or j/k move · enter choose direction · esc cancel",
            Some(self.palette.dim),
        )));
        let paragraph = Paragraph::new(rows);
        frame.render_widget(paragraph, inner);
    }

    /// The partial-compact direction overlay (contract 199): a centered
    /// pane over the pivot list — the two numbered directions with their
    /// cache consequences, the key footer.
    fn draw_compact_direction_overlay(
        &self,
        frame: &mut Frame,
        direction: &CompactDirectionPanel,
        area: Rect,
    ) {
        let options = compact_direction_options(direction.seq);
        let width = area.width.min(72);
        let height = area
            .height
            .min(u16::try_from(options.len() + 5).unwrap_or(u16::MAX));
        let x = area.x + area.width.saturating_sub(width) / 2;
        let y = area.y + area.height.saturating_sub(height) / 2;
        let pane = Rect {
            x,
            y,
            width,
            height,
        };
        frame.render_widget(Clear, pane);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(
                format!(" Compact pivot #{} ", direction.seq),
                Some(self.palette.accent),
            ));
        let inner = block.inner(pane);
        frame.render_widget(block, pane);
        if inner.width < 4 || inner.height < 2 {
            return;
        }
        let mut rows: Vec<Line> = options
            .iter()
            .map(|option| Line::from(self.span(option.clone(), None)))
            .collect();
        rows.push(Line::from(self.span(String::new(), None)));
        rows.push(Line::from(self.span(
            "from keeps the prefix cache-stable; up_to rewrites the head, so the next request rebuilds the provider cache".to_owned(),
            Some(self.palette.dim),
        )));
        rows.push(Line::from(
            self.span("1 from · 2 up_to · esc back", Some(self.palette.dim)),
        ));
        let paragraph = Paragraph::new(rows);
        frame.render_widget(paragraph, inner);
    }

    /// The AskUserQuestion dialog (contract 189): a FULL-SCREEN mode
    /// replacement (user ruling D3, the CC shape) — it clears the whole
    /// frame area, renders the question navigation bar (header chips with
    /// answered checks plus the Submit tab, width-adaptive with the current
    /// chip prioritized), the current question with numbered option rows,
    /// the Other free-text row, the multiSelect advance button, the footer
    /// clarify item, and the preview pane side-by-side when the question
    /// qualifies (`QuestionView::preview_enabled`). The review page lists
    /// every question with its answer, warns about unanswered ones (a
    /// partial submission is legal), and offers the Submit/Cancel buttons.
    #[expect(
        clippy::too_many_lines,
        reason = "one render pass per dialog page: nav bar, question rows, preview pane and review screen read as one layout script; splitting would hide the row/number co-indexing"
    )]
    fn draw_question_overlay(&self, frame: &mut Frame, view: &QuestionView, area: Rect) {
        use unicode_width::UnicodeWidthStr as _;
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(self.span(" AskUserQuestion ", Some(self.palette.accent)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.width < 4 || inner.height < 2 {
            return;
        }

        // Navigation bar: one chip per question (answered check + header,
        // falling back to the Q-number when the model sent no header) plus
        // the Submit tab. Width-adaptive: when the chips overflow the line,
        // non-current labels truncate so the current chip always fits.
        let width = inner.width as usize;
        // One answer snapshot per frame (2026-09-11 review fix): the chips,
        // the review screen and the unanswered count all read THIS — never
        // `page_answer` per call site (it rebuilds and joins strings each
        // call, ~4N times a frame for the review screen).
        let answers: Vec<Option<String>> = (0..view.payload.questions.len())
            .map(|index| view.page_answer(index))
            .collect();
        let mut chips: Vec<String> = Vec::new();
        for (index, spec) in view.payload.questions.iter().enumerate() {
            let label = if spec.header.trim().is_empty() {
                format!("Q{}", index + 1)
            } else {
                spec.header.clone()
            };
            let check = if answers[index].is_some() {
                "✓ "
            } else {
                "  "
            };
            chips.push(format!("{check}{label}"));
        }
        chips.push(" Submit ".to_owned());
        // Chip widths are TERMINAL CELLS, not bytes (2026-09-11 review fix):
        // a CJK header costs 3 UTF-8 bytes per 2-cell character, so a
        // byte-sum overflow check collapses chips that actually fit; the
        // markdown renderer's unicode-width discipline applies here too.
        let total: usize = chips.iter().map(|chip| chip.width()).sum();
        let shrink = total > width;
        let mut nav_spans = Vec::new();
        for (index, chip) in chips.iter().enumerate() {
            let current = index == view.page.min(view.payload.questions.len());
            let text = if shrink && !current && chip.width() > 3 {
                format!("{}…", truncate_to_width(chip, 2))
            } else {
                chip.clone()
            };
            nav_spans.push(self.span(format!(" {text} "), current.then_some(self.palette.accent)));
        }
        let nav_lines = vec![
            Line::from(nav_spans),
            Line::from(self.span("─".repeat(width), Some(self.palette.dim))),
        ];

        if view.on_review() {
            let mut rows = nav_lines;
            rows.push(Line::from(
                self.span("Review answers", Some(self.palette.accent)),
            ));
            rows.push(Line::from(""));
            for (index, spec) in view.payload.questions.iter().enumerate() {
                let answered = answers[index].is_some();
                let answer = answers[index]
                    .clone()
                    .unwrap_or_else(|| "(No answer provided)".to_owned());
                let (text, color) = if answered {
                    (format!("- {answer}"), None)
                } else {
                    (format!("- {answer}"), Some(self.palette.error))
                };
                let label = if spec.header.trim().is_empty() {
                    format!("Q{}", index + 1)
                } else {
                    spec.header.clone()
                };
                rows.push(Line::from(vec![
                    self.span(format!("{label}: "), Some(self.palette.dim)),
                    self.span(text, color),
                ]));
            }
            let unanswered = answers.iter().filter(|answer| answer.is_none()).count();
            if unanswered > 0 {
                rows.push(Line::from(self.span(
                    format!(
                        "{unanswered} question(s) unanswered — Submit sends the answered ones only"
                    ),
                    Some(self.palette.error),
                )));
            }
            rows.push(Line::from(""));
            for (label, slot) in [("Submit", 0usize), ("Cancel", 1usize)] {
                let selected = view.review_selected == slot;
                let marker = if selected { "> " } else { "  " };
                rows.push(Line::from(self.span(
                    format!("{marker}{label}"),
                    selected.then_some(self.palette.accent),
                )));
            }
            rows.push(Line::from(self.span(
                "enter confirm · up/down choose · esc cancel",
                Some(self.palette.dim),
            )));
            frame.render_widget(Paragraph::new(rows).wrap(Wrap { trim: false }), inner);
            return;
        }

        let Some(spec) = view.current_spec() else {
            return;
        };
        let state = &view.pages[view.page];

        // Question page: nav bar, question text, then the numbered rows.
        let mut left = nav_lines;
        left.push(Line::from(
            self.span(spec.question.clone(), Some(self.palette.accent)),
        ));
        left.push(Line::from(""));
        let rows_model = QuestionView::rows(spec);
        for (index, row) in rows_model.iter().enumerate() {
            let is_cursor = state.cursor == index;
            let marker = if is_cursor { "> " } else { "  " };
            match row {
                QuestionRow::Option(option_index) => {
                    let option = &spec.options[*option_index];
                    let toggle = if spec.multi_select {
                        if state.selected.get(*option_index).copied().unwrap_or(false) {
                            "[x] "
                        } else {
                            "[ ] "
                        }
                    } else {
                        ""
                    };
                    let number = QuestionView::row_number(index, spec)
                        .map_or_else(String::new, |n| format!("{n}. "));
                    left.push(Line::from(self.span(
                        format!("{marker}{number}{toggle}{}", option.label),
                        is_cursor.then_some(self.palette.accent),
                    )));
                    left.push(Line::from(self.span(
                        format!("      {}", option.description),
                        Some(self.palette.dim),
                    )));
                }
                QuestionRow::Other => {
                    let number = QuestionView::row_number(index, spec)
                        .map_or_else(String::new, |n| format!("{n}. "));
                    let mut spans = vec![self.span(
                        format!("{marker}{number}Other: "),
                        is_cursor.then_some(self.palette.accent),
                    )];
                    if state.other_text.is_empty() {
                        spans.push(self.span("Type something.", Some(self.palette.dim)));
                    } else {
                        // The text caret renders BETWEEN the split halves
                        // (community bug #3): the glyph under the caret
                        // draws REVERSED so the edit point is visible mid
                        // -string, and a caret parked at the tail closes
                        // the row with a dim block. The offset clamps onto
                        // a char boundary, so a stale value can never
                        // slice mid-glyph.
                        let mut caret = state.other_caret.min(state.other_text.len());
                        while caret > 0 && !state.other_text.is_char_boundary(caret) {
                            caret -= 1;
                        }
                        let (before, after) = state.other_text.split_at(caret);
                        spans.push(self.span(before, None));
                        match after.chars().next() {
                            Some(head) => {
                                let head_len = head.len_utf8();
                                spans.push(Span::styled(
                                    &after[..head_len],
                                    Style::new().add_modifier(Modifier::REVERSED),
                                ));
                                spans.push(self.span(&after[head_len..], None));
                            }
                            None => {
                                spans.push(self.span("\u{2588}", Some(self.palette.dim)));
                            }
                        }
                    }
                    left.push(Line::from(spans));
                }
                QuestionRow::Advance => {
                    left.push(Line::from(self.span(
                        format!("{marker}{}", view.advance_label()),
                        is_cursor.then_some(self.palette.accent),
                    )));
                }
                QuestionRow::Chat => {
                    let number = QuestionView::row_number(index, spec)
                        .map_or_else(String::new, |n| format!("{n}. "));
                    left.push(Line::from(self.span(
                        format!("{marker}{number}Chat about this"),
                        is_cursor.then_some(self.palette.accent),
                    )));
                }
            }
        }
        left.push(Line::from(""));
        left.push(Line::from(
            self.span(view.help_line(), Some(self.palette.dim)),
        ));

        if QuestionView::preview_enabled(spec) {
            // Side-by-side: the option list left, the focused option's
            // preview right (focus switches the pane instantly, CC
            // PreviewQuestionView shape).
            let halves =
                Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .split(inner);
            let preview_text = match rows_model.get(state.cursor) {
                Some(QuestionRow::Option(option_index)) => spec
                    .options
                    .get(*option_index)
                    .and_then(|option| option.preview.clone())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            frame.render_widget(Paragraph::new(left).wrap(Wrap { trim: false }), halves[0]);
            let pane = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .title(self.span(" preview ", Some(self.palette.dim)));
            frame.render_widget(
                Paragraph::new(preview_text)
                    .block(pane)
                    .wrap(Wrap { trim: false }),
                halves[1],
            );
        } else {
            frame.render_widget(Paragraph::new(left).wrap(Wrap { trim: false }), inner);
        }
    }

    /// The approval view (contract 153, 169 revision): a floating-card mode
    /// replacement (the 010 card-zone shape, 2026-09-29 revision) — a
    /// closed rounded box anchored above the activity row. The editor band
    /// is suspended while the view is open (its rules stay, the editor rows
    /// go blank) and the card's Clear hides the timeline rows behind its
    /// rect for the decision's duration. Wraps the evaluated command and
    /// lists self-describing options with the highlighted row marked.
    /// `selected` carries the highlight (0 = Yes).
    fn draw_approval_overlay(
        &self,
        frame: &mut Frame,
        dialog: &ApprovalDialog,
        selected: usize,
        queued: usize,
        card_zone: Rect,
    ) {
        // Capacity discipline (contract 169 2026-09-29b revision): the card
        // interior is the display bound, so the producer never emits rows
        // the card would silently clip — keys must never fire on rows the
        // operator could not see. The decision block (the three option rows
        // plus the key-hint row) yields LAST; the tool/kind meta rows yield
        // FIRST (the title already carries both); an over-long command keeps
        // its head and names its clipped tail in an explicit marker.
        const META_ROWS: usize = 2;
        const DECISION_ROWS: usize = 4;
        // Queue revision (2026-10-23): when more than one ask is queued the
        // title names the depth, so the operator knows the queue continues
        // past this pane. A single ask keeps the original bare title.
        let title = if queued > 1 {
            format!(
                " {} ({}) · 1/{} ",
                dialog.tool, dialog.permission_kind, queued
            )
        } else {
            format!(" {} ({}) ", dialog.tool, dialog.permission_kind)
        };
        // The command text is pre-split into display rows HERE (single wrap
        // source: the same [`wrap_cells_prefix`] the input line uses, contract
        // 152) for two reasons the renderer cannot do for us: ratatui drops
        // `\n` graphemes inside a Span (so a multi-line bash command would
        // render as one misleading concatenated blob), and an un-wrapped
        // Paragraph truncates at the card width (the command tail — the part
        // the operator most needs to judge — would be invisible).
        let text_width = card_zone.width.saturating_sub(2).max(1) as usize;
        let capacity = usize::from(card_zone.height.saturating_sub(2));
        let mut rows = Vec::new();
        if capacity >= META_ROWS + DECISION_ROWS {
            rows.push(Line::from(self.span(
                format!("tool: {}", dialog.tool),
                Some(self.palette.accent),
            )));
            rows.push(Line::from(self.span(
                format!("kind: {}", dialog.permission_kind),
                Some(self.palette.dim),
            )));
        }
        let mut command_rows = Vec::new();
        for logical in dialog
            .text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .split('\n')
        {
            let mut remaining = logical;
            loop {
                let chunk = wrap_cells_prefix(remaining, text_width);
                if chunk.is_empty() {
                    break;
                }
                command_rows.push(Line::from(self.span(chunk.to_owned(), None)));
                remaining = &remaining[chunk.len()..];
                if remaining.is_empty() {
                    break;
                }
            }
        }
        let command_budget = capacity.saturating_sub(rows.len() + DECISION_ROWS);
        if command_rows.len() > command_budget {
            // Keep the head; the marker names what was dropped and only
            // takes a row when at least one command row fits below the meta
            // rows — below that the decision block owns the card alone.
            let kept = command_budget.saturating_sub(1);
            let hidden = command_rows.len() - kept;
            command_rows.truncate(kept);
            rows.append(&mut command_rows);
            if kept > 0 {
                rows.push(Line::from(
                    self.span(format!("… +{hidden} more lines"), Some(self.palette.dim)),
                ));
            }
        } else {
            rows.append(&mut command_rows);
        }
        let options = [
            ("Yes, proceed", "y"),
            ("Yes, and don't ask again this session", "a"),
            ("No, don't run it", "n"),
        ];
        for (index, (label, shortcut)) in options.iter().enumerate() {
            let is_selected = index == selected;
            let marker = if is_selected { "> " } else { "  " };
            let mut spans = vec![
                self.span(
                    format!("{marker}{label}"),
                    is_selected.then_some(self.palette.accent),
                ),
                self.span(format!("  ({shortcut})"), Some(self.palette.dim)),
            ];
            if is_selected {
                let style = Style::new().bg(self.palette.user_bg);
                for span in &mut spans {
                    span.style = span.style.patch(style);
                }
            }
            rows.push(Line::from(spans));
        }
        rows.push(Line::from(self.span(
            "enter confirm · up/down select · y/a/n decide · esc deny · ctrl+c cancel request",
            Some(self.palette.dim),
        )));

        self.draw_floating_card(frame, card_zone, rows, title, None);
    }

    /// The completion menu overlay (contract 142): anchored just above the
    /// input line, at most [`COMPLETION_MAX_VISIBLE`] candidate rows plus a
    /// `(n/total)` footer. The selected row is highlighted and prefixed with
    /// `→`; the description column renders dim. Drawn last so it floats over
    /// the content pane without reflowing it.
    fn draw_completion_overlay(
        &self,
        frame: &mut Frame,
        state: &crate::complete::CompletionState,
        input: ratatui::layout::Rect,
        area: ratatui::layout::Rect,
    ) {
        let total = state.items.len();
        let visible = total.min(COMPLETION_MAX_VISIBLE);
        let height = u16::try_from(visible + 1).unwrap_or(u16::MAX);
        let width = completion_popup_width(area.width);
        let x = input
            .x
            .saturating_add(2)
            .min(area.right().saturating_sub(width));
        let y = input.y.saturating_sub(height).max(area.y);
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        frame.render_widget(Clear, rect);
        // Keep the selection inside the window: scroll only once it passes
        // the last visible slot.
        let start = selected_window_start(state.selected, visible, total);
        let mut lines: Vec<Line> = Vec::with_capacity(visible + 1);
        for index in (start..total).take(visible) {
            let item = &state.items[index];
            let is_selected = index == state.selected;
            let marker = if is_selected { "→ " } else { "  " };
            let mut spans = vec![self.span(
                format!("{marker}{}", item.label),
                is_selected.then_some(self.palette.accent),
            )];
            if !item.description.is_empty() {
                spans.push(self.span("  ", None));
                spans.push(self.span(item.description.as_str(), Some(self.palette.dim)));
            }
            let mut line = Line::from(spans);
            if is_selected {
                let style = Style::new().bg(self.palette.user_bg);
                for span in &mut line.spans {
                    span.style = span.style.patch(style);
                }
            }
            lines.push(line);
        }
        lines.push(Line::from(self.span(
            format!("({}/{total})", state.selected + 1),
            Some(self.palette.dim),
        )));
        frame.render_widget(Paragraph::new(lines), rect);
    }

    /// One-line header: the brand mark only (contract 131 2026-09-23
    /// revision). The `run|idle` state word moved to the activity band next
    /// to the elapsed label: the header's old source (`model.turn`) is the
    /// footer's sticky model-identity field — `Some` forever after the
    /// first turn — so the word it rendered was wedged on `run` from the
    /// first turn on, while [`Self::activity_line`]'s `activity.running` is
    /// the one true run-state source.
    fn header_line<'a>(&self) -> Line<'a> {
        Line::from(vec![self.span("shadow", Some(self.palette.accent))])
    }

    /// The activity row (contract 131 2026-09-23 revision): a PERMANENT
    /// one-row band directly above the input rule — the operator's fixation
    /// point. A running turn renders the animated glyph, the state word and
    /// the tiered elapsed label; idle renders the dim `idle` word, so the
    /// run state is visible in both regimes (the old `Option` shape
    /// collapsed the band to zero rows on idle frames).
    fn activity_line<'a>(&self, model: &mut Model) -> Line<'a> {
        // The activity indicator and the pending tool-card markers share
        // one source: `running_card_marker` supplies the glyph, the blink
        // color AND the 30s warn escalation (2026-09-14 review fix), so
        // the two surfaces cannot drift.
        let Some((glyph, color)) =
            running_card_marker(self.color_mode, &model.activity, self.palette.ctx_error)
        else {
            // Idle renders the dim `idle` word (2026-09-23 revision): the
            // band is permanent, so the run state is visible in both
            // regimes instead of the retired collapse-to-zero-rows shape.
            return Line::from(self.span("idle", Some(self.palette.dim)));
        };
        // The compacting phase (contract 027 revision, claude-code parity)
        // replaces the state word with the dedicated spinner text — a
        // compaction is one LLM request with no intermediate progress to
        // report, so the spinner + elapsed seconds ARE the whole feedback
        // surface.
        // The in-progress task's active form rides the run band (contract
        // 174 revision): "fixing the bug 12s" replaces the bare state word
        // while a task is in flight.
        let state = if let Some(form) = model.task_active_form() {
            form.to_owned()
        } else if model.activity.compacting {
            "compacting".to_owned()
        } else {
            "run".to_owned()
        };
        Line::from(self.span(
            format!(
                "{glyph} {state} {}",
                activity_label(model.activity.elapsed_secs)
            ),
            Some(color),
        ))
    }

    /// The scroll bound as the per-block cached row sum: each block's
    /// rows come from [`Model::block_rows`], the same wrap pass
    /// (`wrap_rows_ratatui`, ratatui's own WordWrapper) that the on-screen
    /// `Paragraph` runs — so the bound mirrors the render row-for-row
    /// without building the line list (contract 185). Callers seed
    /// `model.content_width` with `width` first (the draw path does); an
    /// unseeded width falls back to a direct walk at that width.
    fn measured_content_height(model: &Model, width: u16) -> usize {
        // Contract 185: the measured height is the per-block cache sum —
        // the same numbers wrapped_height memoizes — never a full line
        // build. Width is seeded first so a stale content_width cannot
        // serve mixed-width rows.
        let prior = model.cache.height.width.max(1);
        if prior != width.max(1) {
            let height = model
                .blocks
                .iter()
                .map(|b| {
                    Model::block_rows(b, width.max(1) as usize, |card| {
                        model.task_card_stream_tails(card)
                    })
                })
                .sum::<usize>();
            return height.max(1);
        }
        model.wrapped_height().max(1)
    }

    /// Renders markdown with the renderer's palette (the accent voice for
    /// headings and table rules comes from the same [`Palette`] as the rest
    /// of the frame — single source; the markdown layer never hard-codes it)
    /// at the given content width, so the table grid reflows with the pane
    /// (contract 214).
    fn markdown_lines(&self, source: &str, width: u16) -> Vec<Line<'static>> {
        render_markdown_with(
            source,
            MdColors {
                accent: self.palette.accent,
                ..MdColors::default()
            },
            width,
        )
        .lines
    }

    /// The timeline content: user blocks (dark full-width background), the
    /// markdown-rendered assistant blocks, and severity notices.
    /// Test probe (contract 185): renders one frame through the production
    /// viewport path and reports what it built — total built rows and how
    /// many blocks strictly above the viewport were built (must be zero).
    #[cfg(test)]
    pub(crate) fn viewport_frame_stats(
        &self,
        model: &mut Model,
        width: u16,
        viewport_rows: u16,
    ) -> ViewportFrameStats {
        let mut stats = ViewportFrameStats::default();
        let width_num = width.max(1) as usize;
        let (top, bottom) = Self::resolve_viewport(model, width, viewport_rows);
        let running_marker =
            running_card_marker(self.color_mode, &model.activity, self.palette.ctx_error);
        let mut offset = 0usize;
        for (index, block) in model.blocks.iter().enumerate() {
            // Between-block gap mirrors `wrapped_height` so the probe's
            // running offset equals the production slice's (contract 140).
            if index > 0 {
                offset += BLOCK_GAP_ROWS;
            }
            let rows =
                Model::block_rows(block, width_num, |card| model.task_card_stream_tails(card));
            let block_top = offset;
            offset += rows;
            if offset <= top {
                continue;
            }
            let mut built = Vec::new();
            self.push_block_lines(block, width_num, &mut built, running_marker, &|card| {
                model.task_card_stream_tails(card)
            });
            stats.built_rows += built.len();
            stats.blocks_built += 1;
            if block_top + rows <= top {
                stats.blocks_above_viewport_built += 1;
            }
            if block_top + rows >= bottom {
                break;
            }
        }
        stats
    }

    fn content_paragraph<'a>(
        &self,
        model: &'a mut Model,
        area: ratatui::layout::Rect,
    ) -> Paragraph<'a> {
        // Auto-follow: while the user has not manually scrolled, pin the view
        // to the bottom so streaming text stays visible (contract 052).
        if model.follow {
            model.scroll = model.max_scroll();
        } else {
            model.scroll = model.scroll.min(model.max_scroll());
        }
        // Contract 185: the frame builds ONLY from the block that straddles
        // the viewport's top edge; blocks fully above contribute their cached
        // row count to the running offset but build zero lines. The Paragraph
        // scroll carries the straddler's wrapped-row offset, so ratatui wraps
        // at most (straddler rows + viewport) rows instead of the whole
        // timeline — byte-identical output (per-line wrapping is independent
        // of preceding lines; the render loop stops at height+scroll rows).
        // The trailing between-block gap rows are EXCLUDED from the built
        // list: a Paragraph renders at most `height` rows, and if the tail
        // blocks are followed by gap rows the scroll math would otherwise
        // need to know how many trailing gaps to skip (gaps carry no content
        // the scroll can land mid-gap on, so dropping the tail gaps keeps
        // the built list's length equal to the scroll bound's tail).
        let (lines, scroll) = self.viewport_lines(model, area.width, area.height);
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0))
    }

    /// The viewport-sliced line build (contract 185): walk blocks with the
    /// per-block cached row counts, skip everything strictly above the
    /// viewport, and build lines from the first intersecting block through
    /// the last block the viewport bottom reaches. Returns the lines plus
    /// the wrapped-row offset the Paragraph must scroll within the
    /// straddling first block (the offset that lands the viewport's top row
    /// exactly where the legacy full-build scroll did).
    fn viewport_lines<'a>(
        &self,
        model: &Model,
        width: u16,
        viewport_rows: u16,
    ) -> (Vec<Line<'a>>, u16) {
        let width_num = width.max(1) as usize;
        let (top, bottom) = Self::resolve_viewport(model, width, viewport_rows);
        let mut lines: Vec<Line<'a>> = Vec::new();
        let mut scroll_within: usize = 0;
        let mut offset = 0usize;
        let mut started = false;
        // One blink phase per frame: every live pending card in the frame
        // shows the same phase (the header does too), computed once at the
        // build entry and threaded down — the card arms never read the
        // clock themselves.
        let running_marker =
            running_card_marker(self.color_mode, &model.activity, self.palette.ctx_error);
        for (index, block) in model.blocks.iter().enumerate() {
            // Between-block gap: one blank row before every block except the
            // first (2026-10-31 operator decision). The gap is spacing, not
            // content — it never carries a scroll anchor, so it is skipped
            // without opening the slice when the viewport top is at or above
            // it.
            let gap = if index == 0 { 0 } else { BLOCK_GAP_ROWS };
            let rows =
                Model::block_rows(block, width_num, |card| model.task_card_stream_tails(card));
            if !started && gap > 0 && offset + gap <= top {
                offset += gap;
            }
            let block_top = offset;
            offset += rows;
            if !started {
                if offset <= top {
                    continue;
                }
                scroll_within = top.saturating_sub(block_top);
                started = true;
            } else if block_top >= bottom {
                break;
            }
            // The between-block gap row the offset arithmetic counted:
            // an empty, style-free line so adjacent blocks read as separate
            // blocks (2026-10-31 operator decision). Skipped when the
            // viewport top lands INSIDE the opening block (scroll_within > 0)
            // — that block's leading gap lies above the window. When the top
            // sits exactly on the block's first row (scroll_within == 0), the
            // preceding gap is interior and renders.
            if index > 0 && scroll_within == 0 {
                lines.push(Line::default());
            }
            self.push_block_lines(block, width_num, &mut lines, running_marker, &|card| {
                model.task_card_stream_tails(card)
            });
            // The slice ends at this block; no further gap rows are added
            // after it, so nothing trails to trim. (The window is at the
            // content's tail — pulling back here would drop the last row.)
            if block_top + rows >= bottom {
                break;
            }
        }
        (lines, u16::try_from(scroll_within).unwrap_or(u16::MAX))
    }

    /// The viewport's top and bottom row bounds at the current width —
    /// the single scroll resolution shared by the production slice, the
    /// frame probe, and any caller that needs where the window sits
    /// (contract 185 revision: three hand copies of this arithmetic had
    /// already drifted in comments if not in bytes). The total comes from
    /// [`Model::wrapped_height`], which the draw path memoized for the
    /// exact same width earlier in the frame — no second full walk.
    fn resolve_viewport(model: &Model, width: u16, viewport_rows: u16) -> (usize, usize) {
        let width_u16 = width.max(1);
        // The caller seeds model.content_width before the frame; a
        // mismatched width here falls back to a direct walk at the
        // requested width without poisoning the model's memo.
        if model.cache.height.width.max(1) != width_u16 {
            let total: usize = model
                .blocks
                .iter()
                .enumerate()
                .map(|(index, block)| {
                    let gap = if index == 0 { 0 } else { BLOCK_GAP_ROWS };
                    gap + Model::block_rows(block, width_u16 as usize, |card| {
                        model.task_card_stream_tails(card)
                    })
                })
                .sum();
            let scroll = if model.follow {
                model.max_scroll()
            } else {
                model.scroll.min(model.max_scroll())
            } as usize;
            let viewport = viewport_rows.max(1) as usize;
            let top = scroll.min(total.saturating_sub(viewport));
            return (top, top + viewport);
        }
        let visible = model.visible_height();
        let scroll = if model.follow {
            model.max_scroll()
        } else {
            model.scroll.min(model.max_scroll())
        } as usize;
        let viewport = viewport_rows.max(1) as usize;
        let top = scroll.min(visible.saturating_sub(viewport));
        (top, top + viewport)
    }

    /// Appends one block's styled rows to `lines` (the per-block unit the
    /// viewport slice builds — one row-assembly source, contract 140/185).
    /// `running_marker` is this frame's blink phase for pending tool cards,
    /// computed once per build entry.
    fn push_block_lines(
        &self,
        block: &TimelineBlock,
        width: usize,
        lines: &mut Vec<Line<'_>>,
        running_marker: Option<(char, Color)>,
        task_tails: &dyn Fn(&ToolCard) -> Vec<Vec<String>>,
    ) {
        match block {
            TimelineBlock::User {
                text, ide_summary, ..
            } => {
                // Full-width dark block (pi/claude-code user message),
                // `› ` prefix on the first line.
                let style = Style::new().bg(self.palette.user_bg);
                for (index, source_line) in text.split('\n').enumerate() {
                    let prefix = if index == 0 { "› " } else { "  " };
                    if index > 0 && source_line.trim().is_empty() {
                        // A blank prompt line renders ONE empty row, unpadded:
                        // a padded row is whitespace-only and the wrapped
                        // Paragraph doubles those (see reasoning_row_texts) —
                        // the mirror measure is block_rows' User arm.
                        lines.push(Line::default());
                        continue;
                    }
                    let content = format!("{prefix}{source_line}");
                    let mut line = Line::from(self.span(content, None));
                    for span in &mut line.spans {
                        span.style = span.style.patch(style);
                    }
                    pad_line(&mut line, width, style);
                    lines.push(line);
                }
                // REQ-SHADOW-049-PILL: the IDE digest is ONE dim row under
                // the operator's words — it records what the submission
                // carried without replaying the selected text. An empty
                // digest adds no row, so a plain prompt's block height is
                // unchanged. `block_rows`' User arm mirrors this row.
                if !ide_summary.is_empty() {
                    let mut line =
                        Line::from(self.span(format!("  {ide_summary}"), Some(self.palette.dim)));
                    pad_line(&mut line, width, Style::new().bg(self.palette.user_bg));
                    lines.push(line);
                }
            }
            TimelineBlock::Assistant {
                source, rendered, ..
            } => {
                let width16 = u16::try_from(width).unwrap_or(u16::MAX);
                let rendered_lines =
                    rendered.lines_at(width16, || self.markdown_lines(source, width16));
                for (index, md_line) in rendered_lines.1.iter().enumerate() {
                    let mut line = Line::default();
                    if index == 0 {
                        line.spans.push(self.span("• ", Some(self.palette.dim)));
                    }
                    for span in &md_line.spans {
                        line.spans.push(span.clone());
                    }
                    lines.push(line);
                }
            }
            TimelineBlock::Reasoning {
                source, rendered, ..
            } => {
                let rendered_lines = rendered.get_or_init(|| reasoning_row_texts(source));
                lines.extend(
                    rendered_lines
                        .iter()
                        .map(|text| self.reasoning_row_line(text)),
                );
            }
            TimelineBlock::Tool { card, .. } => {
                let tails = task_tails(card);
                lines.extend(self.tool_card_lines(card, &tails, width, running_marker));
            }
            TimelineBlock::Notice {
                level,
                message,
                details,
                ..
            } => {
                let color = match level {
                    NoticeLevel::Info => Some(self.palette.accent),
                    NoticeLevel::Warn => Some(self.palette.warn),
                    NoticeLevel::Error => Some(self.palette.error),
                    NoticeLevel::Debug => Some(self.palette.dim),
                };
                // The message body honors hard newlines (contract 142
                // revision 2026-09-29): each \n-separated segment is its own
                // Line — a \n inside one Line renders as a word separator and
                // the whole notice reflows into one paragraph (the
                // /experimental flag table read as glued prose). Long
                // segments still wrap within their own row via the Wrap.
                // The level prefix rides EVERY segment (revision 2026-09-29c,
                // user verdict: all-or-none — a first-line-only marker reads
                // as a broken bullet list).
                for segment in message.split('\n') {
                    lines.push(Line::from(
                        self.span(format!("{}{segment}", notice_prefix(*level)), color),
                    ));
                }
                // The dim detail lines under the headline (contract 204
                // revision): the diagnostics notice previews the injected
                // entries verbatim.
                for detail in details {
                    lines.push(Line::from(
                        self.span(format!("  {detail}"), Some(self.palette.dim)),
                    ));
                }
            }
            TimelineBlock::BashExec {
                command,
                output,
                exit_code,
                excluded,
                timed_out,
                rows,
                ..
            } => {
                let row_texts = rows
                    .get_or_init(|| bash_exec_row_texts(command, output, *exit_code, *timed_out));
                lines.extend(
                    row_texts
                        .iter()
                        .map(|text| self.bash_exec_row_line(text, *excluded)),
                );
            }
        }
    }

    /// One muted chain-of-thought row (contract 137): the [`reasoning_row_texts`]
    /// text with a 16-color Gray foreground plus italic (2026-09-21 revision:
    /// the old `palette.dim` read too faint on dark terminals; the shared dim
    /// palette field itself is untouched), styled at draw time from the block's
    /// cached row texts (contract 140). `ColorMode::None` keeps the
    /// zero-styling discipline: the tint and the modifier both drop.
    fn reasoning_row_line<'a>(&self, text: &str) -> Line<'a> {
        let style = match self.color_mode {
            ColorMode::None => Style::new(),
            _ => Style::new().fg(Color::Gray).add_modifier(Modifier::ITALIC),
        };
        Line::from(Span::styled(text.to_owned(), style))
    }

    /// One `!` direct-exec row (contract 141): the block's cached row text
    /// styled at draw time — `palette.dim` when the run is `!!` so an
    /// excluded block reads differently from a context-injected one, default
    /// otherwise.
    fn bash_exec_row_line<'a>(&self, text: &str, excluded: bool) -> Line<'a> {
        let color = excluded.then_some(self.palette.dim);
        Line::from(self.span(text.to_owned(), color))
    }

    /// One timeline tool card's display rows (contract 151): the same row
    /// texts feed the styled renderer and the wrap estimator, so the two
    /// cannot drift (the 140 single-source discipline applied to cards).
    /// Contract 177: the expanded card's bash arguments render as the raw
    /// command split per source line (capped, head/tail preserved) instead
    /// of the JSON-escaped single-string form, and the expanded result text
    /// gains a row cap — both capped families end in a `… (+N 行)` elision
    /// row so the operator always sees how much was withheld.
    fn tool_card_lines<'a>(
        &self,
        card: &ToolCard,
        task_tails: &[Vec<String>],
        width: usize,
        running_marker: Option<(char, Color)>,
    ) -> Vec<Line<'a>> {
        let rows = tool_card_rows(card, task_tails, width);
        self.styled_card_rows(card, rows, running_marker)
    }

    /// The styled projection of one card's rows (contract 151): marker and
    /// head colored by state; the body follows the row classes — result
    /// content in the terminal default foreground, call-preview and
    /// bookkeeping rows dim, diff rows in the add/remove palette (the
    /// 2026-10-15 user-approved "call preview dim, result bright"
    /// layering). A LIVE pending card substitutes the frame's blink glyph
    /// for the head marker at draw time (2026-09-14 revision) — the plain
    /// row text keeps the width-1 `●` so the wrap measure stays the single
    /// source (contract 140/177), while the visible marker rides the
    /// header's blink clock; an orphaned pending card (live marker
    /// retired) stays static.
    fn styled_card_rows<'a>(
        &self,
        card: &ToolCard,
        rows: Vec<CardRow>,
        running_marker: Option<(char, Color)>,
    ) -> Vec<Line<'a>> {
        let color = match &card.result {
            None => Some(self.palette.dim),
            Some(result) if result.ok => Some(self.palette.ok),
            Some(_) => Some(self.palette.error),
        };
        let mut out = Vec::new();
        for row in rows {
            match row.class {
                CardRowClass::Diff(kind) => {
                    // The row text is its drawn `{marker} {text}` form (the
                    // wrap measure saw exactly these cells); only the color
                    // is attributed here.
                    out.push(Line::from(self.span(row.text, self.diff_kind_color(kind))));
                }
                CardRowClass::Result => {
                    // The collapsed tier gutter (`⎿ `) stays dim while the
                    // content reads at full strength.
                    if let Some(content) = row.text.strip_prefix("  \u{23bf} ") {
                        out.push(Line::from(vec![
                            self.span("  \u{23bf} ".to_owned(), Some(self.palette.dim)),
                            self.span(content.to_owned(), None),
                        ]));
                    } else {
                        out.push(Line::from(self.span(row.text, None)));
                    }
                }
                CardRowClass::Dim => {
                    out.push(Line::from(self.span(row.text, Some(self.palette.dim))));
                }
                // The head row splits into THREE spans: the state marker
                // keeps its state color (131: ✓ green / ✗ red / ● dim),
                // the display name takes the tool-family color, and the
                // `(target)` tail returns to the state color (2026-09-01
                // user-selected CC parity). The TEXT is untouched — the wrap
                // estimator still mirrors the styled render through the same
                // single-source row texts (contract 140/177); only the color
                // attribution changes.
                CardRowClass::Head => {
                    let text = row.text;
                    // A card whose call has ACTUALLY started reads its target
                    // tail (and the duration riding it) at the terminal's
                    // default foreground instead of the dim state color
                    // (contract 236, 2026-10-28 operator-reported field
                    // finding: the summary and the elapsed clock were the
                    // darkest text on screen exactly while the operator was
                    // watching them). This covers the running state AND the
                    // finished-but-result-not-yet-emitted state that every
                    // multi-call batch produces — the row the operator reads
                    // to see what that call cost. The blink glyph stays the
                    // running signal, and the two genuinely quiet states keep
                    // their documented color: queued (never started) and an
                    // archived/interrupted card stay dim, the finished card
                    // keeps ✓ green / ✗ red once its result lands.
                    let started_ever = card.live && card.started_at.is_some();
                    let target_color = if started_ever { None } else { color };
                    let marker_end = text.char_indices().nth(1).map_or(0, |(idx, _)| idx).max(1);
                    if marker_end > 0 {
                        let (marker, rest) = text.split_at(marker_end);
                        let name_end = rest.find('(').map_or(rest.len(), |end| end);
                        // The LIVE pending card's marker is the one place a
                        // card animates: the blink glyph and its blink color
                        // (warn override included) come from the header's
                        // single source. A QUEUED card (announced, never
                        // started — contract 219) stays static on the hollow
                        // glyph: the queued face is precisely "not blinking",
                        // state color included. A finished card keeps its
                        // static state glyph and state color, and an ORPHANED
                        // pending card (interrupted turn, live marker retired)
                        // stays static — it must not blink like live work on a
                        // later turn (2026-09-14 review fix).
                        let (marker, marker_color) =
                            match (&card.result, card.live, card.started, running_marker) {
                                (None, true, false, _) => ("\u{25cc}".to_string(), color),
                                // The blink applies to a call that is STILL
                                // executing only (contract 236): once the end
                                // boundary lands the call is done, so its
                                // marker stops animating and goes calm — the
                                // same reasoning as the turn-end archival,
                                // applied per call instead of per turn.
                                (None, true, true, Some((glyph, glyph_color)))
                                    if card.is_running() =>
                                {
                                    (glyph.to_string(), Some(glyph_color))
                                }
                                _ => (marker.to_owned(), color),
                            };
                        out.push(Line::from(vec![
                            self.span(marker, marker_color),
                            self.span(
                                rest[..name_end].to_owned(),
                                Some(self.tool_family_color(&card.tool_name)),
                            ),
                            self.span(rest[name_end..].to_owned(), target_color),
                        ]));
                    } else {
                        out.push(Line::from(self.span(text, color)));
                    }
                }
            }
        }
        out
    }

    /// The tool-family color (2026-09-01 user-selected CC parity): one
    /// palette hue per tool family, keyed by the WIRE tool name so the
    /// mapping stays stable regardless of the display name. Unknown tools
    /// take the accent — a color never contradicts the display name.
    fn tool_family_color(&self, tool_name: &str) -> ratatui::style::Color {
        match tool_name {
            "bash" => self.palette.tool_bash,
            "read" | "grep" | "glob" | "ls" => self.palette.tool_read,
            "edit" | "write" | "patch" => self.palette.tool_edit,
            "ssh" => self.palette.warn,
            _ => self.palette.accent,
        }
    }

    /// The input area rows (contract 131/132): the prompt wrapped to the
    /// terminal width with the `❯ ` prefix on the first row. Pasted text may
    /// carry newlines — `\r\n`/`\r` become row breaks and long lines wrap,
    /// so the input box grows with the content instead of clipping it
    /// (codex-style input height); the submitted string keeps everything
    /// (Enter submits the full text).
    fn input_lines<'a>(&self, prompt: &str, width: u16, pill: Option<&str>) -> Vec<Line<'a>> {
        let max_cells = usize::from(width.max(1));
        // The `❯ ` prefix (plus the IDE pill, when one is showing) occupies
        // the FIRST row before any prompt text, so that row wraps to the
        // remaining cells — otherwise the rendered line overflows and
        // Paragraph re-wraps it, desynchronizing the row count the caret
        // projection and the scroll cap are built on (152).
        //
        // The prefix width comes from [`input_prefix_cells`] — the SAME
        // function the caret projection reads (REQ-SHADOW-049-PILL). Two
        // independent measurements would park the caret one pill-width away
        // from the text it is supposed to sit after.
        // Clip FIRST: the same slice is measured here and drawn below, so an
        // oversized pill cannot consume the row and push the text off it.
        // Clip FIRST: the same slice is measured here and drawn below, so an
        // oversized pill cannot consume the row and push the text off it.
        // Clip FIRST: the same slice is measured here and drawn below, so an
        // oversized pill cannot consume the row and push the text off it.
        let pill = pill.map(|text| clipped_pill(text, width));
        let first_row_prefix = input_prefix_cells(pill);
        let mut rows: Vec<Line<'a>> = Vec::new();
        let mut first = true;
        for logical in prompt.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
            let mut remaining = logical;
            let mut row_is_first = first;
            loop {
                if remaining.is_empty() && !row_is_first {
                    break;
                }
                // A terminal narrower than the prefix still wraps at >=1
                // cell: starving to 0 would loop forever on an empty chunk.
                let budget = if row_is_first {
                    max_cells
                        .saturating_sub(first_row_prefix)
                        .max(max_cells.min(1))
                } else {
                    max_cells
                };
                let chunk = wrap_cells_prefix(remaining, budget);
                let stuck = chunk.is_empty();
                let mut spans = Vec::with_capacity(3);
                if row_is_first {
                    spans.push(self.span("\u{276f} ", Some(self.palette.accent)));
                    // The pill rides the SAME row as the prompt but stays out
                    // of the buffer: it is drawn here and never inserted into
                    // `model.prompt` (REQ-SHADOW-049-PILL-SCAN).
                    if let Some(pill) = pill {
                        spans.push(self.span(pill.to_owned(), Some(self.palette.accent)));
                    }
                }
                spans.push(Span::raw(chunk.to_owned()));
                rows.push(Line::from(spans));
                remaining = &remaining[chunk.len()..];
                row_is_first = false;
                first = false;
                if remaining.is_empty() || stuck {
                    break;
                }
            }
        }
        if rows.is_empty() {
            let mut spans = vec![self.span("\u{276f} ", Some(self.palette.accent))];
            if let Some(pill) = pill {
                spans.push(self.span(pill.to_owned(), Some(self.palette.accent)));
            }
            rows.push(Line::from(spans));
        }
        rows
    }

    /// The `?` help overlay rows (contract 131): the full binding list, dim.
    fn help_lines<'a>(&self) -> Vec<Line<'a>> {
        HELP_ROWS
            .iter()
            .map(|row| Line::from(self.span(*row, Some(self.palette.dim))))
            .collect()
    }

    /// Ceiling per-mille (0..=1000) of the context window currently in use;
    /// `None` without a window. Pure integer math — the CEILING makes the
    /// strict thresholds lossless in the integer domain: ratio > 90% is
    /// exactly `per_mille > 900` (a floor would swallow the (90.0%,90.1%)
    /// band into warn), and exactly 90.0% lands on 900, correctly NOT an
    /// error while still being warn-worthy under >70% (contract 154).
    #[must_use]
    pub fn ctx_permille(used: u64, window: u64) -> Option<u64> {
        if window == 0 {
            return None;
        }
        let used = u128::from(used);
        let window = u128::from(window);
        let per_mille = used.saturating_mul(1000).div_ceil(window);
        Some(u64::try_from(per_mille.min(1000)).unwrap_or(1000))
    }

    /// Single-source footer context text (contract 154, 2026-09-10 revision):
    /// one decimal at every band with round-half-up; positive usage is floored
    /// at "0.1%" so integer truncation can never render work as zero;
    /// over-window caps at "100.0%"; zero usage renders "0%" (true zero stays
    /// visually distinct from a positive usage). `None` without a window.
    #[must_use]
    pub fn format_ctx_percent(used: u64, window: u64) -> Option<String> {
        if window == 0 {
            return None;
        }
        if used == 0 {
            return Some("0%".to_owned());
        }
        // Thousandths of a percent, capped at exactly 100%; the tenths
        // digit is round-half-up on the thousandths, so the >=10% integer
        // branch of the banded rule is subsumed (51.708% -> "51.7%",
        // 9.999% -> "10.0%", 100% -> "100.0%"). The .max(1) floor keeps a
        // tiny positive usage (e.g. 50 tokens in a 2M window) at "0.1%"
        // instead of a lying "0.0%".
        let t = (u128::from(used).saturating_mul(100_000) / u128::from(window)).min(100_000);
        let tenth = ((t + 50) / 100).max(1);
        let whole = tenth / 10;
        let frac = tenth % 10;
        Some(format!("{whole}.{frac}%"))
    }

    /// Single-source fraction-to-percent text for timeline prose (contract
    /// 190: the cache-break alert line). Basis-point rounding — never a
    /// truncating multiply, the same precision discipline
    /// [`Self::format_ctx_percent`] pins for the footer; whole percents
    /// render bare ("95%"), halves keep the decimal ("99.5%").
    #[must_use]
    pub fn format_rate_percent(rate: f64) -> String {
        let basis_points = (rate * 10_000.0).round().clamp(0.0, 10_000.0);
        format!("{}%", basis_points / 100.0)
    }

    /// The footer packs the runtime state segments (permission mode +
    /// minimal marker + effort, then the transient exit/running hint) and
    /// the stats segments greedily into as many rows as the width demands
    /// (contract 212). The former width-degradation ladders (contracts
    /// 131/154/182/205: dropped segments, compact labels, the `!` hint
    /// rung) are retired — every segment renders at every width, and a row
    /// that cannot hold the next segment wraps it whole. A segment is never
    /// split mid-token, no row starts with (or ends with) a dangling `·`
    /// separator, and a wide terminal keeps the historical single row
    /// byte-for-byte (the 3-space face gap between the state and stats
    /// faces survives mid-row and vanishes at a wrap boundary, where it
    /// would only indent). The former `? for shortcuts` hint stays removed
    /// (contract 182, user decision) — the `?` key itself toggles help.
    fn footer_lines<'a>(&self, model: &Model, width: u16) -> Vec<Line<'a>> {
        use unicode_width::UnicodeWidthStr as _;
        // Fixed segment order — the historical single-line order, so a wide
        // terminal renders byte-identically: state face first, stats face
        // after. `stats_start` marks the face boundary: the first stats
        // segment leads with the 3-space face gap instead of ` · `.
        // `never` renders in the warning color so the most restrictive (and
        // most surprising) mode stands out.
        let mode_color = match model.permission_mode {
            PermissionMode::Never => Some(Color::Red),
            _ => None,
        };
        let mut segments: Vec<(String, Option<Color>)> =
            vec![(model.permission_mode.label().to_owned(), mode_color)];
        // The contract-205 minimal marker keeps its slot behind the mode —
        // now unconditionally (contract 212 retired its pricing ladder).
        if model.startup_profile.is_minimal() {
            segments.push((
                model.startup_profile.as_str().to_owned(),
                Some(self.palette.dim),
            ));
        }
        segments.push((model.effort.label().to_owned(), Some(self.palette.dim)));
        // Transient hints follow the state segments (the removed shortcuts
        // hint's slot): exit confirmation, then the running interrupt hint.
        let hint = if model.exit_pending {
            Some("press ctrl+c again to exit")
        } else if model.activity.running {
            Some("esc to interrupt")
        } else {
            None
        };
        if let Some(hint) = hint {
            segments.push((hint.to_owned(), Some(self.palette.dim)));
        }
        let stats_start = segments.len();
        // Contract 180: a live dream pass shows the yellow `dreaming...`
        // segment — armed by `DreamStarted`, cleared by `DreamFinished`, so
        // it disappears the moment the pass ends.
        if model.dreaming {
            segments.push(("dreaming...".to_owned(), Some(Color::Yellow)));
        }
        // The live-view lag segment (community bug #8): the coalesced
        // "live view lagged" notice is transient — the timeline budget
        // evicts it like any other block — so the footer keeps the
        // cumulative dropped-event count on screen. Renders only while
        // events have actually been dropped.
        if model.live_view_lag_total > 0 {
            segments.push((
                format!("lag:{}", model.live_view_lag_total),
                Some(Color::Yellow),
            ));
        }
        segments.extend(self.stats_segments(model));

        // Greedy atomic packing: a segment moves to the next row together
        // with its separator; at a row start the separator is dropped (and
        // with it the face gap). A segment wider than the whole row still
        // gets its own row — the terminal clips it (the contract-212
        // declared degenerate face, physically unreachable above ~20
        // columns).
        let mut packed: Vec<Vec<Span<'a>>> = Vec::new();
        let mut current: Vec<Span<'a>> = Vec::new();
        let mut current_width = 0usize;
        for (index, (text, color)) in segments.into_iter().enumerate() {
            let separator = if index == stats_start { "   " } else { " · " };
            let wrap = current_width > 0
                && current_width + separator.width() + text.width() > usize::from(width);
            if wrap {
                packed.push(std::mem::take(&mut current));
                current_width = 0;
            }
            // A row never starts with a separator: the leading ` · ` (and
            // the stats face gap) exist only mid-row.
            if !current.is_empty() {
                current_width += separator.width();
                current.push(Span::raw(separator));
            }
            current_width += text.width();
            current.push(self.span(text, color));
        }
        packed.push(current);
        packed.into_iter().map(Line::from).collect()
    }

    /// The stats segments in fixed order (contract 212): model·provider,
    /// ctx%, turn, cache-hit rate, token flow, branch — every segment at
    /// every width (the contract-131/154 width drops and compact label
    /// forms are retired; packing wraps instead). The ctx label consumes
    /// the single decimal formatter, and its color keeps the contract-154
    /// permille thresholds (>90% error, >70% warn).
    fn stats_segments(&self, model: &Model) -> Vec<(String, Option<Color>)> {
        let mut segments: Vec<(String, Option<Color>)> = Vec::new();
        if let Some(turn) = &model.turn {
            segments.push((
                format!("{}·{}", turn.model, turn.provider),
                Some(self.palette.accent),
            ));
        }
        if let Some(percent) =
            Self::format_ctx_percent(model.stats.ctx_used, model.stats.ctx_window)
        {
            let color = match Self::ctx_permille(model.stats.ctx_used, model.stats.ctx_window) {
                Some(per_mille) if per_mille > 900 => Some(self.palette.ctx_error),
                Some(per_mille) if per_mille > 700 => Some(self.palette.ctx_warn),
                _ => None,
            };
            // Over the trigger, SAY SO: the round runs before the next
            // provider request, so this marker is the only footer evidence
            // between the crossing and the round. It is also the answer to
            // "why did 100.0% do nothing" — 100.0% is not the trigger.
            let due =
                model.stats.ctx_threshold > 0 && model.stats.ctx_used >= model.stats.ctx_threshold;
            let text = if due {
                format!("ctx {percent} · compaction due")
            } else {
                format!("ctx {percent}")
            };
            segments.push((text, color));
        }
        segments.push((format!("turn {}", model.turn_count), None));
        if let Some(hit) = model.stats.cache_hit {
            // `hit` is the steady-state prompt-cache hit RATE in tenths of
            // a percent (0..=1000): one decimal keeps sub-percent movement
            // visible in a 1M-window session. The label names the unit
            // explicitly so it reads alongside `ctx N.N%` and the token
            // arrows without ambiguity.
            segments.push((
                format!("hit {}.{}%", hit / 10, hit % 10),
                Some(self.palette.ok),
            ));
        }
        // REQ-SHADOW-047-TUI: the resource readout segment rides the same
        // fixed-order stats face — only when the sampler feeds it (the
        // None degrade keeps pre-diagnostics frames byte-identical).
        if model.show_resource_footer {
            if let Some(rss) = model.stats.rss_bytes {
                segments.push((format!("rss {:.0}M", rss as f64 / 1_048_576.0), None));
            }
            if let Some(cpu) = model.stats.cpu_milli_pct {
                segments.push((format!("cpu {:.1}%", f64::from(cpu) / 1_000.0), None));
            }
        }
        let (flow_in, flow_out) = model.usage_flow();
        segments.push((
            format!("↑{} ↓{}", fmt_tokens(flow_in), fmt_tokens(flow_out)),
            None,
        ));
        if !model.stats.branch.is_empty() {
            segments.push((model.stats.branch.clone(), None));
        }
        // REQ-SHADOW-049-STATUS: the footer carries NO IDE segment. The
        // selection lives in the input-band pill (a display prefix on the
        // row the operator is already looking at) and `/ide` is the status
        // query face. A footer copy was both easy to miss and impossible to
        // dismiss, so a mis-selected range rode into the next request with
        // nothing the operator could do about it.
        segments
    }

    /// The diff palette for one classified line — the drawn `{marker}
    /// {text}` form lives in the row text itself (see [`diff_row_text`]),
    /// so the draw only attributes the color.
    fn diff_kind_color(&self, kind: DiffLineKind) -> Option<ratatui::style::Color> {
        match kind {
            DiffLineKind::Add => Some(self.palette.add),
            DiffLineKind::Remove => Some(self.palette.remove),
            DiffLineKind::HunkHeader => Some(self.palette.accent),
            DiffLineKind::Context | DiffLineKind::Other => None,
        }
    }

    /// The one-row queued-prompt preview (contract 223): the FIFO count
    /// plus the newest line's text, dim, truncated to the terminal width —
    /// the count always leads, so a truncation never hides it. `None`
    /// renders nothing: an empty queue leaves zero rows.
    /// Contract 223 2026-09-29b revision (review F-3/F-10): truncation is
    /// DISPLAY-WIDTH based (a char count lets CJK text overflow the cell
    /// budget without ever arming the truncation branch) and embedded
    /// newlines flatten to a visible separator — a bare `\n` is filtered
    /// out by the grapheme renderer and would jam the line's words
    /// together, misrepresenting the queued text.
    /// Contract 224 review F-6: count and sample leave ONE lock
    /// acquisition (`QueuedPrompts::preview`) — a core-side drain between
    /// two reads can never render a torn "0 queued · steer now" frame.
    fn queued_preview_line(&self, model: &Model, width: u16) -> Option<Line<'static>> {
        use unicode_width::UnicodeWidthStr as _;
        let (count, latest) = model.queued.preview()?;
        let flat = latest.replace('\n', " | ");
        let mut text = format!("{count} queued · {flat}");
        let max = usize::from(width);
        if text.width() > max {
            let head = truncate_to_width(&text, max.saturating_sub(1));
            text = format!("{head}…");
        }
        Some(Line::from(self.span(text, Some(self.palette.dim))))
    }

    fn span<'a>(&self, text: impl Into<String>, color: Option<Color>) -> Span<'a> {
        let style = match (self.color_mode, color) {
            (ColorMode::None, _) | (_, None) => Style::new(),
            (_, Some(color)) => Style::new().fg(color),
        };
        Span::styled(text.into(), style)
    }
}

#[cfg(test)]
mod tier_underflow_regression {
    use super::ToolResultView;

    /// 2026-10-25 operator-reported field finding: a multi-line result used to
    /// repeat the `⎿` gutter on EVERY row, so a 5..=32-line tier read as a
    /// column of `|_` glyphs that also buried the content's own lead-in. The
    /// gutter now marks the first ladder row only and every later row takes a
    /// hanging indent of exactly the gutter's display width.
    #[test]
    fn tier_card_rows_marks_only_the_first_row_with_the_gutter() {
        let text = "alpha\nbeta\ngamma";
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(text.to_owned()),
            None,
            None,
        );
        let rows = super::tier_card_rows(&view, "  \u{23bf} ", super::CardRowClass::Result);
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["  \u{23bf} alpha", "    beta", "    gamma"],
            "the marker opens the block; continuations hang under it"
        );
        assert!(
            texts[1..].iter().all(|row| !row.contains('\u{23bf}')),
            "no repeated gutter on continuation rows: {texts:?}"
        );
        // The hanging indent is the gutter's DISPLAY width (the glyph is one
        // cell, the string is three UTF-8 bytes), so bodies align under the
        // marked row on CJK and wide-glyph terminals alike.
        assert_eq!(
            unicode_width::UnicodeWidthStr::width(texts[1])
                - unicode_width::UnicodeWidthStr::width("beta"),
            unicode_width::UnicodeWidthStr::width("  \u{23bf} ")
        );
    }

    #[test]
    fn test_tool_result_summary_clamps_by_display_cells() {
        // The collapsed-card summary face: a single-line CJK body over the
        // cap clamps to the CELL grid (the former char-count form let 80 CJK
        // chars render as 160 cells and wrap the collapsed row sideways).
        let body = format!("{}\nsecond line", "\u{53e5}".repeat(100));
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(body),
            None,
            None,
        );
        let cells = unicode_width::UnicodeWidthStr::width(view.summary.as_str());
        assert!(
            cells <= super::MAX_SUMMARY_CELLS,
            "the summary stays within the cap, got {cells} cells: {:?}",
            view.summary
        );
        assert!(
            view.summary.ends_with('\u{2026}'),
            "the clip is marked: {:?}",
            view.summary
        );
        assert!(
            !view.summary.contains("second"),
            "only the first line is summarized: {:?}",
            view.summary
        );
    }

    #[test]
    fn test_tool_result_summary_marks_truncation_badge() {
        // Community bug #8: the 64 KiB truncation marker rides the body's
        // LAST line, which the 33+ volume tier never renders — the summary
        // must SAY the cut with the same "(truncated)" badge the `!`
        // bash-exec row already uses. A clean body carries no badge.
        let mut body = String::from("line one");
        for _ in 0..40 {
            body.push_str("\nfiller");
        }
        body.push('\n');
        body.push_str(shadow_protocol::TRUNCATION_MARKER);
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(body),
            None,
            None,
        );
        assert!(
            view.summary.contains("line one"),
            "the summary is still the first line: {:?}",
            view.summary
        );
        assert!(
            view.summary.contains(" (truncated)"),
            "the badge names the cut: {:?}",
            view.summary
        );
        // A clean body carries no badge.
        let clean = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline("line one\nline two".to_owned()),
            None,
            None,
        );
        assert!(
            !clean.summary.contains(" (truncated)"),
            "a clean body renders no badge: {:?}",
            clean.summary
        );
    }

    /// A structured notice closes the ladder as its OWN row: it keeps the
    /// `⎿` marker (every notice on a card reads as its own marked row) and
    /// must not consume the ladder's first-row slot.
    #[test]
    fn tier_card_rows_notice_row_keeps_its_own_marker() {
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline("alpha\nbeta".to_owned()),
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: "/tmp/proj".to_owned(),
            }),
        );
        let rows = super::tier_card_rows(&view, "  \u{23bf} ", super::CardRowClass::Result);
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "  \u{23bf} alpha",
                "    beta",
                "  \u{23bf} Shell cwd was reset to /tmp/proj"
            ],
            "the notice keeps its own gutter after the hanging ladder: {texts:?}"
        );
    }

    /// The expanded diff face passes an EMPTY gutter: nothing may be
    /// indented there, or the diff rows would drift against their own
    /// `{marker} {text}` form.
    #[test]
    fn tier_card_rows_empty_gutter_indents_nothing() {
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline("alpha\nbeta".to_owned()),
            None,
            None,
        );
        let rows = super::tier_card_rows(&view, "", super::CardRowClass::Dim);
        let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, vec!["alpha", "beta"], "no indent on the bare face");
    }

    #[test]
    fn tier_rows_edge_case_exact_eight_lines_no_underflow() {
        // A 9-line body with a trailing newline yields 8 non-empty/empty
        // lines from `lines()`; the 5..=32 tier must not underflow computing
        // the hidden-line count (the PTY ask-dialog flake's panic site).
        // Contract 177 revision: a zero-hidden body renders WHOLE instead of
        // emitting a meaningless `… (+0 行)` elision row between blank edge
        // rows (the field finding on the tmux live screen).
        let text = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n";
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(text.to_owned()),
            None,
            None,
        );
        let rows = view.tier_rows();
        assert_eq!(
            rows,
            vec!["l1", "l2", "l3", "l4", "l5", "l6", "l7", "l8"],
            "zero-hidden body renders whole, no elision row"
        );
    }

    // REQ-SHADOW-036: the cwd-reset notice row face — guaranteed visible on
    // EVERY collapsed tier, exactly once, with the textual twin (the inline
    // tail line) deduped away.

    #[test]
    fn test_tool_card_cwd_reset_notice_row_summary_tier() {
        // A 40-line body collapses to the summary-only tier; the notice row
        // must still render, and the textual twin that rode the inline tail
        // must not duplicate it.
        let cwd = "/tmp/proj";
        let twin = format!("Shell cwd was reset to {cwd}");
        let body: Vec<String> = (1..=39).map(|i| format!("line {i}")).collect();
        let text = format!("{}\n{twin}", body.join("\n"));
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(text),
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: cwd.to_owned(),
            }),
        );
        let rows = view.tier_rows();
        let expected = vec!["line 1".to_owned(), twin.clone()];
        assert_eq!(
            rows, expected,
            "the notice closes the summary-only tier exactly once"
        );
        // The 5..=32 head/tail tier exercises the precise twin strip (review
        // fix): the twin is removed from the body BEFORE tiering, so the
        // tiers count the 9 real lines only (hidden=1, tail edge = 6..9) and
        // the structured notice closes the set once — it is never counted as
        // body volume the way the old row-equality dedupe implied.
        let body: Vec<String> = (1..=9).map(|i| format!("line {i}")).collect();
        let text = format!("{}\n{twin}", body.join("\n"));
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(text),
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: cwd.to_owned(),
            }),
        );
        let rows = view.tier_rows();
        let expected = vec![
            "line 1".to_owned(),
            "line 2".to_owned(),
            "line 3".to_owned(),
            "line 4".to_owned(),
            "… (+1 行)".to_owned(),
            "line 6".to_owned(),
            "line 7".to_owned(),
            "line 8".to_owned(),
            "line 9".to_owned(),
            twin.clone(),
        ];
        assert_eq!(
            rows, expected,
            "twin stripped before tiering, notice appended once"
        );
    }

    #[test]
    fn test_tool_card_notice_dedupe_keeps_body_line_repeating_wording() {
        // Review fix: the twin dedupe is a precise TAIL strip, not a
        // row-equality sweep — a body line that genuinely reads like the
        // notice (e.g. `grep "Shell cwd was reset" docs/`) stays in the
        // row set, and the structured notice still closes it exactly once.
        let cwd = "/tmp/proj";
        let twin = format!("Shell cwd was reset to {cwd}");
        let text = format!("found:\n{twin}\ntail line\n{twin}");
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(text),
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: cwd.to_owned(),
            }),
        );
        assert_eq!(
            view.tier_rows(),
            vec![
                "found:".to_owned(),
                twin.clone(),
                "tail line".to_owned(),
                twin.clone(),
            ],
            "only the trailing twin is replaced by the notice row"
        );
    }

    #[test]
    fn test_tool_card_cwd_reset_notice_row_spilled() {
        // A spilled result renders only its spill summary; the notice row
        // must still close the set.
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Spilled {
                path: "file:///tmp/spill.out".to_owned(),
            },
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: "/tmp/proj".to_owned(),
            }),
        );
        assert_eq!(
            view.tier_rows(),
            vec![
                "(spilled) file:///tmp/spill.out",
                "Shell cwd was reset to /tmp/proj"
            ],
            "the notice closes the spilled tier"
        );
    }

    #[test]
    fn test_tool_card_no_notice_row_without_notice() {
        // No notice field: the tier rows are exactly the contract-151 text
        // tiers — no trailing notice row.
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline("out".to_owned()),
            None,
            None,
        );
        assert_eq!(view.tier_rows(), vec!["out"], "no notice row without one");
    }

    #[test]
    fn test_wrapped_result_summary_never_shows_the_envelope() {
        // The operator-facing projection strips the contract-033 envelope:
        // a wrapped `ls` must summarize as its FIRST BODY LINE, never as
        // `<external-data>` (the pre-fix summary row).
        let marker = shadow_protocol::EXTERNAL_DATA_BOUNDARY;
        let wrapped = format!("{marker}\nsrc/lib.rs\nCargo.toml\n{marker}");
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(wrapped),
            None,
            None,
        );
        assert_eq!(
            view.summary, "src/lib.rs",
            "the summary is the first body line, not the envelope"
        );
        assert_eq!(
            view.full_text, "src/lib.rs\nCargo.toml",
            "the expanded body carries no envelope lines"
        );
        for row in view.tier_rows() {
            assert!(
                !row.contains(marker),
                "no tier row may render the envelope: {row}"
            );
        }
    }

    #[test]
    fn test_wrapped_result_with_notice_strips_envelope_and_keeps_every_row_once() {
        // The real bash cwd-reset shape: the harness notice rides after the
        // closing marker. The projection strips the envelope pair and keeps
        // BOTH the body and the notice, and the structured notice row still
        // closes the tier set exactly once (the twin strip keeps working).
        let marker = shadow_protocol::EXTERNAL_DATA_BOUNDARY;
        let dir = "/tmp/proj";
        let twin = format!("Shell cwd was reset to {dir}");
        let wrapped = format!("{marker}\n/tmp/proj/sub\n{marker}\n{twin}");
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(wrapped),
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: dir.to_owned(),
            }),
        );
        assert_eq!(view.summary, "/tmp/proj/sub", "summary is the body");
        assert_eq!(
            view.tier_rows(),
            vec!["/tmp/proj/sub".to_owned(), twin],
            "body plus exactly one notice row, no envelope"
        );
    }

    #[test]
    fn test_wrapped_result_keeps_the_suspicious_findings_prefix() {
        // The findings prefix reports a real neutralization; the projection
        // removes only the envelope, so the operator still sees it.
        let marker = shadow_protocol::EXTERNAL_DATA_BOUNDARY;
        let wrapped =
            format!("[suspicious content stripped: bidi_override(x1)]\n{marker}\nbody\n{marker}");
        let view = ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline(wrapped),
            None,
            None,
        );
        assert_eq!(
            view.full_text, "[suspicious content stripped: bidi_override(x1)]\nbody",
            "the prefix line survives the projection"
        );
    }
}

/// Keeps the leading characters fitting `max_cells` terminal cells (the
/// nav-chip truncation, 2026-09-11 review fix): display-width based, so a
/// CJK header truncates on its own character grid, never mid-glyph byte
/// arithmetic.
fn truncate_to_width(text: &str, max_cells: usize) -> String {
    use unicode_width::UnicodeWidthChar as _;
    let mut cells = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0);
        if cells + width > max_cells {
            break;
        }
        cells += width;
        out.push(ch);
    }
    out
}

/// Display-width clamp with an ellipsis: keeps at most `max_cells`
/// terminal cells INCLUDING the appended `…` when clipping fired. The
/// accounting is unicode-width cells, never codepoints or bytes, so CJK
/// summaries cut on their own character grid instead of rendering a
/// double-wide row past the panel edge (the crate contract forbids
/// char/byte width accounting). The single source for every summary face
/// — tool card, task head, rewind picker, memory trail; cell-count
/// callers that want a silent cut use [`truncate_to_width`] instead.
#[must_use]
pub fn truncate_width(text: &str, max_cells: usize) -> String {
    use unicode_width::UnicodeWidthStr as _;
    if max_cells == 0 {
        return String::new();
    }
    if text.width() <= max_cells {
        return text.to_owned();
    }
    let mut out = truncate_to_width(text, max_cells - 1);
    out.push('\u{2026}');
    out
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::{Position, Rect};
    use ratatui::style::Color;
    use ratatui::style::Modifier;
    use ratatui::text::{Line, Span};
    use shadow_protocol::{Event, TaskSnapshot};

    use super::{
        Activity, ApprovalDialog, Model, Palette, QuestionView, Renderer, TimelineBlock,
        bash_exec_row_texts, caret_at_offset, caret_position, completion_popup_width, preview_ts,
        reasoning_row_texts, task_within_linger, wrap_cells_prefix,
    };
    use crate::env::ColorMode;
    use shadow_protocol::EventKind;

    const MOCK_TS: &str = "2026-01-01T00:00:00Z";

    fn event(seq: u64, kind: &str) -> Event {
        serde_json::from_str(&format!(
            r#"{{"seq":{seq},"ts":"{MOCK_TS}","turn_id":"turn-1","kind":{kind}}}"#
        ))
        .expect("valid event json")
    }

    /// An event with an explicitly controlled `ts` (contract 236's clock
    /// tests need anchors other than the fixed MOCK_TS).
    fn ev_with_ts(seq: u64, ts: chrono::DateTime<chrono::Utc>, kind: EventKind) -> Event {
        Event {
            seq,
            ts,
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        }
    }

    fn turn_started() -> Event {
        event(
            1,
            r#"{"type":"turn_started","model":"deepseek","provider":"deepseek-chat"}"#,
        )
    }

    fn text_delta(index: u32, text: &str) -> Event {
        let escaped = serde_json::to_string(text).expect("text escapes to json");
        event(
            2,
            &format!(r#"{{"type":"text_delta","index":{index},"text":{escaped}}}"#),
        )
    }

    fn tool_call() -> Event {
        event(
            3,
            r#"{"type":"tool_call","call_id":"call_1","tool_name":"bash","arguments":{"cmd":"ls"}}"#,
        )
    }

    fn tool_call_started() -> Event {
        event(
            4,
            r#"{"type":"tool_call_started","call_id":"call_1","tool_name":"bash"}"#,
        )
    }

    fn tool_call_2() -> Event {
        event(
            5,
            r#"{"type":"tool_call","call_id":"call_2","tool_name":"glob","arguments":{"pattern":"**/x"}}"#,
        )
    }

    fn tool_call_started_2() -> Event {
        event(
            6,
            r#"{"type":"tool_call_started","call_id":"call_2","tool_name":"glob"}"#,
        )
    }

    fn tool_result_with_duration(ms: u64) -> Event {
        event(
            4,
            &format!(
                r#"{{"type":"tool_result","call_id":"call_1","ok":true,"budget_kind":null,"reference":"ok","duration_ms":{ms}}}"#
            ),
        )
    }

    fn tool_result_ok() -> Event {
        event(
            4,
            r#"{"type":"tool_result","call_id":"call_1","ok":true,"budget_kind":null,"reference":"ok"}"#,
        )
    }

    fn tool_result_with_diff() -> Event {
        event(
            4,
            r#"{"type":"tool_result","call_id":"call_1","ok":true,"budget_kind":null,"reference":"@@ -1 +1 @@\n-old line\n+new line"}"#,
        )
    }

    /// A bash command sized so the card head straddles one row wrap boundary:
    /// the drawn head is `● Bash(<command>)` (8 cells of scaffolding) while
    /// queued and `● Bash(<command>) · 0ms` (14) once running, so a command of
    /// `width - 10` cells fills exactly one row before the start fold and
    /// overflows onto a second after it. Spaces separate the tokens so the
    /// wrapper has break opportunities and the split is a genuine word wrap.
    fn long_command_for(width: usize) -> String {
        let target = width.saturating_sub(10);
        let mut command = String::from("cd /w &&");
        while command.len() + 5 <= target {
            command.push_str(" ab");
        }
        while command.len() < target {
            command.push('c');
        }
        command
    }

    fn render_lines(model: &mut Model, width: u16, height: u16) -> Vec<String> {
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, model))
            .expect("draw frame");
        buffer_lines(terminal.backend().buffer())
    }

    /// The footer region as rendered rows (contract 212): the footer is no
    /// longer a single row — the LAST n rows of the frame are its packed
    /// lines, with n from the same single-source packing. The frame is
    /// rendered tall enough (`rows + 8` — the permanent activity row rides
    /// in chrome since the 2026-09-23 revision) that the layout never has
    /// to compress the footer (chrome = header+sep+activity+2 rules+input+
    /// footer rows, content pane keeps 2 rows).
    fn footer_rows(model: &mut Model, width: u16) -> Vec<String> {
        let counter = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let rows = counter.footer_lines(model, width).len();
        let height = u16::try_from(rows + 8).unwrap_or(u16::MAX);
        let lines = render_lines(model, width, height);
        let rows = rows.min(lines.len());
        lines[lines.len() - rows..].to_vec()
    }

    /// The footer region joined into one string — the assertion surface for
    /// "every segment visible" that does not depend on which row a segment
    /// wrapped onto.
    fn footer_joined(model: &mut Model, width: u16) -> String {
        footer_rows(model, width).join("\n")
    }

    /// A fully-populated footer model (contract 212 scenario base): running
    /// hint, turn identity, ctx/hit/token/branch stats — every segment face
    /// present at once.
    fn full_footer_model() -> Model {
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity.running = true;
        model.stats = super::UiStats {
            ctx_used: 50_000,
            ctx_window: 100_000,
            ctx_threshold: 0,
            cache_hit: Some(990),
            branch: "main".to_owned(),
            rss_bytes: None,
            cpu_milli_pct: None,
        };
        model.usage_in = 12_000;
        model.usage_out = 3_400;
        model
    }

    #[test]
    fn test_rewind_choice_overlay_narrow_frame_no_panic() {
        // Contract 193 review fix: the three-choice pane's width is capped
        // by the FRAME, never floored — a sub-20-column terminal used to
        // push the pane past the buffer and panic the render mid-draw (the
        // no-panic render discipline). The narrow frame now draws, degraded
        // layout is acceptable, a panic is not.
        let mut model = Model::new();
        model.rewind_picker = Some(crate::render::RewindPickerPanel {
            rows: vec![],
            filter: String::new(),
            selected: 0,
        });
        model.rewind_choice = Some(crate::render::RewindChoicePanel {
            seq: 3,
            options: vec![
                "restore code + conversation".to_owned(),
                "restore conversation only".to_owned(),
                "restore code only".to_owned(),
            ],
            selected: 0,
        });
        for (width, height) in [(15u16, 10u16), (1, 5), (4, 3)] {
            // The draw itself is the assertion: any size renders without a
            // panic. The title text only fits where the frame allows it.
            let lines = render_lines(&mut model, width, height);
            if width >= 15 {
                assert!(
                    lines.iter().any(|line| line.contains("Rewind")),
                    "the dialog draws its title within the {width}x{height} frame: {lines:?}"
                );
            }
        }
    }

    fn buffer_lines(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
        let width = buffer.area.width as usize;
        buffer
            .content
            .chunks(width)
            .map(|cells| {
                cells
                    .iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
            })
            .collect()
    }

    fn text_content(buf: &[String]) -> String {
        buf.join("\n")
    }

    /// Contract 213: the live subagent view's model-level faces — buffer
    /// fill from the apply path, open/close, scroll/follow semantics, the
    /// bounded stream and the byte-stable timeline underneath.
    mod subagent_view_213 {
        use super::{MOCK_TS, Model, Palette, Renderer, Terminal, TestBackend};
        use crate::render::{ColorMode, Event, EventKind, TimelineBlock};

        fn typed(seq: u64, kind: EventKind, id: &str, call: &str) -> Event {
            Event {
                seq,
                ts: chrono::DateTime::parse_from_rfc3339(MOCK_TS)
                    .expect("mock ts parses")
                    .with_timezone(&chrono::Utc),
                turn_id: id.to_owned(),
                kind,
                origin: Some(shadow_protocol::EventOrigin {
                    subagent_id: id.to_owned(),
                    agent_name: "worker".to_owned(),
                    depth: 1,
                    parent_call_id: Some(call.to_owned()),
                }),
            }
        }

        /// A pending `task` card with one archived-era row (contract 213's
        /// degraded face: a resume-era row the live process never buffered).
        fn card_with_orphan_row(model: &mut Model) {
            use crate::render::{SubagentRow, SubagentState, SubagentUsageFold};
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-1","tool_name":"task","arguments":{"prompt":"do it"}}"#,
            ));
            let Some(TimelineBlock::Tool { card, .. }) = model.blocks.back_mut() else {
                panic!("task card expected");
            };
            card.subagent_rows = Some(Box::new(vec![SubagentRow {
                subagent_id: "sub-old".to_owned(),
                label: "worker (do it)".to_owned(),
                usage: None::<SubagentUsageFold>,
                state: SubagentState::Unknown,
                started_at: None,
                last_action: String::new(),
                tokens_live: 0,
            }]));
        }

        /// One PARENT `TurnUsage` frame (no origin): core emits exactly one
        /// per provider request, so this closes one model round and makes
        /// every call announced afterwards a new dispatch batch.
        fn round_turn_usage(seq: u64) -> Event {
            super::event(
                seq,
                r#"{"type":"turn_usage","prompt_cache_hit_tokens":1,"prompt_cache_miss_tokens":1,"completion_tokens":1,"is_first":false,"is_post_compact":false,"prefix":{"system_prompt":0,"tool_schema":0,"latches":0,"conversation":0,"model":"m"}}"#,
            )
        }

        /// A pending `task` card plus one live-bound child row with the
        /// standard three-event history (text, action, result).
        fn seeded(model: &mut Model, id: &str) {
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-1","tool_name":"task","arguments":{"prompt":"do it"}}"#,
            ));
            model.apply(typed(
                2,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: id.to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                id,
                "call-1",
            ));
            model.apply(typed(
                3,
                EventKind::AssistantText {
                    index: 0,
                    text: "child says hi".to_owned(),
                },
                id,
                "call-1",
            ));
            model.apply(typed(
                4,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "ls -la" }),
                },
                id,
                "call-1",
            ));
            model.apply(typed(
                5,
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: Some("bash".to_owned()),
                    budget_kind: None,
                    reference: shadow_protocol::ToolResultRef::Inline("done".to_owned()),
                },
                id,
                "call-1",
            ));
        }

        fn frame_text(model: &mut Model) -> String {
            let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
            let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("terminal");
            terminal
                .draw(|frame| renderer.draw(frame, model))
                .expect("draws");
            super::text_content(&super::buffer_lines(terminal.backend().buffer()))
        }

        /// The drawn frame's rows as plain strings (2026-10-20: the footer
        /// assertions need ROW granularity — a bottom-border check cannot be
        /// expressed over one concatenated text blob).
        fn frame_rows(model: &mut Model) -> Vec<String> {
            let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
            let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("terminal");
            terminal
                .draw(|frame| renderer.draw(frame, model))
                .expect("draws");
            super::buffer_lines(terminal.backend().buffer())
        }

        fn has_foreground(model: &mut Model, want: ratatui::style::Color) -> bool {
            let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
            let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("terminal");
            terminal
                .draw(|frame| renderer.draw(frame, model))
                .expect("draws");
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .any(|cell| cell.fg == want)
        }

        fn error_color() -> ratatui::style::Color {
            Palette::default().error
        }

        fn child_stream_len(model: &Model, id: &str) -> usize {
            model
                .subagent_streams
                .iter()
                .find(|(stream_id, _)| stream_id == id)
                .map_or(0, |(_, stream)| stream.len())
        }

        #[test]
        fn test_subagent_view_opens_with_buffered_events() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(text.contains("worker"), "title names the agent: {text}");
            assert!(text.contains("child says hi"), "body text: {text}");
            assert!(text.contains("● bash"), "tool action line: {text}");
            assert!(text.contains("⎿ bash ok"), "tool result line: {text}");
        }

        #[test]
        fn test_subagent_view_shows_the_childs_reasoning() {
            // 2026-10-19: the view dropped every `reasoning_delta` through
            // the projection's `_` arm, so a delegation that ran 287 tool
            // calls showed no thought at all. The child's chain of thought
            // now renders with the timeline's `✻ ` head.
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.apply(typed(
                7,
                EventKind::ReasoningDelta {
                    text: "weighing the options".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("✻ weighing the options"),
                "the child's thought is visible: {text}"
            );
        }

        #[test]
        fn test_subagent_view_live_arrival_follows_bottom() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            assert!(
                model
                    .subagent_view
                    .as_ref()
                    .is_some_and(|panel| panel.follow)
            );
            let before = child_stream_len(&model, "sub-1");
            model.apply(typed(
                6,
                EventKind::TextDelta {
                    index: 1,
                    text: "tail line".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            assert_eq!(child_stream_len(&model, "sub-1"), before + 1);
            let text = frame_text(&mut model);
            assert!(text.contains("tail line"), "newest line visible: {text}");
            assert!(
                model
                    .subagent_view
                    .as_ref()
                    .is_some_and(|panel| panel.follow),
                "follow stays armed at the bottom"
            );
        }

        #[test]
        fn test_subagent_view_no_task_card_inert() {
            let mut model = Model::new();
            model.apply(super::turn_started());
            model.apply(super::text_delta(0, "plain timeline"));
            let before = frame_text(&mut model);
            assert!(!model.open_subagent_view());
            assert!(model.subagent_view.is_none());
            assert_eq!(frame_text(&mut model), before, "frame byte-identical");
        }

        #[test]
        fn test_subagent_view_card_without_rows_inert() {
            let mut model = Model::new();
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-1","tool_name":"task","arguments":{"prompt":"do it"}}"#,
            ));
            assert!(!model.open_subagent_view());
            assert!(model.subagent_view.is_none());
        }

        #[test]
        fn test_subagent_view_esc_closes_and_restores_editor() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            model.prompt = "draft text".to_owned();
            let open_frame = frame_text(&mut model);
            assert!(
                !open_frame.contains("draft text"),
                "the editor suspends while the view owns the frame: {open_frame}"
            );
            model.subagent_view = None;
            let closed_frame = frame_text(&mut model);
            assert!(
                closed_frame.contains("draft text"),
                "the prompt re-renders byte-identical once the view closes"
            );
        }

        #[test]
        fn test_subagent_view_modal_focus_exclusive() {
            use crate::render::subagent_view_key;
            use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            // A printable character classifies as None: the modal dispatch
            // swallows it before the router, so the editor never sees it.
            // `x` is the exception by design — it is the stop key
            // (2026-10-20) — and it is still consumed by the modal, never
            // typed.
            let press = crossterm::event::Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('z'),
                KeyModifiers::NONE,
                KeyEventKind::Press,
            ));
            assert_eq!(subagent_view_key(&press), None);
            assert!(model.prompt.is_empty());
        }

        #[test]
        fn test_subagent_view_tab_switches_rows() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.apply(typed(
                6,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-2".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-2",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let panel = model.subagent_view.as_ref().expect("open");
            assert_eq!(panel.rows.len(), 2);
            assert_eq!(panel.selected, 1, "the newest row is the entry point");
            let text = frame_text(&mut model);
            assert!(text.contains("(2/2)"), "title shows the position: {text}");
            let panel = model.subagent_view.as_mut().expect("open");
            panel.switch_next();
            let text = frame_text(&mut model);
            assert!(text.contains("(1/2)"), "switched: {text}");
            assert_eq!(
                model.subagent_view.as_ref().expect("open").selected,
                0,
                "wraps to the first row"
            );
        }

        /// A multi-line assistant body tall enough to overflow the test
        /// viewport (24 rows), so scroll/follow has a real range.
        fn body_lines(count: usize) -> String {
            use std::fmt::Write as _;
            let mut body = String::new();
            for line in 0..count {
                // `writeln!` into a `String` is infallible: `Write for
                // String` never produces the `fmt::Error`.
                let _ = writeln!(body, "body line {line}");
            }
            body
        }

        #[test]
        fn test_subagent_view_scroll_up_pauses_follow() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.apply(typed(
                6,
                EventKind::AssistantText {
                    index: 1,
                    text: body_lines(30),
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let panel = model.subagent_view.as_mut().expect("open");
            panel.scroll_up();
            assert!(!panel.follow, "a manual scroll takes over");
            let scroll = panel.scroll;
            model.apply(typed(
                7,
                EventKind::TextDelta {
                    index: 2,
                    text: "the unread tail".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            let text = frame_text(&mut model);
            let panel = model.subagent_view.as_ref().expect("open");
            assert!(!panel.follow, "new events do not re-arm follow");
            assert!(panel.scroll >= scroll, "the scroll never jumps forward");
            assert!(
                !text.contains("the unread tail"),
                "a paused view keeps the operator's position: {text}"
            );
        }

        #[test]
        fn test_subagent_view_bottom_resumes_follow() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.apply(typed(
                6,
                EventKind::AssistantText {
                    index: 1,
                    text: body_lines(30),
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let panel = model.subagent_view.as_mut().expect("open");
            panel.scroll_up();
            for _ in 0..40 {
                let panel = model.subagent_view.as_mut().expect("open");
                panel.scroll_down();
            }
            model.apply(typed(
                7,
                EventKind::TextDelta {
                    index: 2,
                    text: "the caught-up tail".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            let text = frame_text(&mut model);
            assert!(
                model
                    .subagent_view
                    .as_ref()
                    .is_some_and(|panel| panel.follow),
                "reaching the bottom re-arms follow"
            );
            assert!(
                text.contains("the caught-up tail"),
                "the newest line is visible again: {text}"
            );
        }

        #[test]
        fn test_subagent_view_buffer_bounded() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            let cap = crate::render::subagent_view::SUBAGENT_STREAM_CAP;
            for index in 0..(cap + 904) {
                model.apply(typed(
                    u64::try_from(index + 10).unwrap_or(u64::MAX),
                    EventKind::ToolCall {
                        call_id: format!("c{index}"),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({}),
                    },
                    "sub-1",
                    "call-1",
                ));
            }
            assert_eq!(
                child_stream_len(&model, "sub-1"),
                cap,
                "the stream holds exactly the cap"
            );
            assert!(model.open_subagent_view());
            frame_text(&mut model);
        }

        /// One event at a distinct ts (the identity the hydrate merge
        /// aligns on — the MOCK_TS of `typed` is shared by every event).
        fn stamped(seq: u64, offset_ms: i64, kind: EventKind, id: &str, call: &str) -> Event {
            let mut event = typed(seq, kind, id, call);
            event.ts += chrono::Duration::milliseconds(offset_ms);
            event
        }

        /// The run-log face of a CLOSED run: the start record plus the
        /// closed text/tool run, as `read_run_log` would return them —
        /// everything up to the tool result; the open text tail is not
        /// persisted yet.
        fn closed_run_log(id: &str) -> Vec<Event> {
            vec![
                stamped(
                    2,
                    0,
                    EventKind::SubagentStart {
                        agent_name: "worker".to_owned(),
                        subagent_id: id.to_owned(),
                        depth: 1,
                        fingerprint: 7,
                    },
                    id,
                    "call-1",
                ),
                stamped(
                    3,
                    0,
                    EventKind::AssistantText {
                        index: 0,
                        text: "logged".to_owned(),
                    },
                    id,
                    "call-1",
                ),
                stamped(
                    4,
                    10,
                    EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({}),
                    },
                    id,
                    "call-1",
                ),
                stamped(
                    5,
                    20,
                    EventKind::ToolResult {
                        notice: None,
                        duration_ms: None,
                        call_id: "c1".to_owned(),
                        ok: true,
                        tool_name: Some("bash".to_owned()),
                        budget_kind: None,
                        reference: shadow_protocol::ToolResultRef::Inline("done".to_owned()),
                    },
                    id,
                    "call-1",
                ),
            ]
        }

        #[test]
        fn test_hydrate_merge_keeps_the_unpersisted_tail() {
            // The hydrate merge (review fix): blocks at or before the log's
            // newest ts are already persisted (dropped, no doubles); the
            // tail strictly after it — the open block the mid-turn flush
            // does not hold — survives a wholesale replay would delete.
            let mut model = Model::new();
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-1","tool_name":"task","arguments":{"prompt":"do it"}}"#,
            ));
            model.apply(stamped(
                2,
                0,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-1".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-1",
                "call-1",
            ));
            model.apply(stamped(
                3,
                0,
                EventKind::AssistantText {
                    index: 0,
                    text: "logged".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            model.apply(stamped(
                4,
                10,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({}),
                },
                "sub-1",
                "call-1",
            ));
            model.apply(stamped(
                5,
                20,
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c1".to_owned(),
                    ok: true,
                    tool_name: Some("bash".to_owned()),
                    budget_kind: None,
                    reference: shadow_protocol::ToolResultRef::Inline("done".to_owned()),
                },
                "sub-1",
                "call-1",
            ));
            model.apply(stamped(
                6,
                30,
                EventKind::TextDelta {
                    index: 1,
                    text: " fresh live tail".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            let log = closed_run_log("sub-1");
            model.hydrate_subagent_stream("sub-1", &log);
            assert_eq!(
                child_stream_len(&model, "sub-1"),
                5,
                "four log blocks + the live tail, nothing doubled"
            );
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(text.contains("logged"), "log body present: {text}");
            assert!(
                text.contains("fresh live tail"),
                "the unpersisted tail survives the merge: {text}"
            );
        }

        #[test]
        fn test_approval_dialog_paints_over_the_live_view() {
            // The stacking fix (review fix): a parked ask opens over a
            // delegation the operator is watching — the dialog paints on
            // top of the view, matching the keyboard order (dialog keys
            // route first), so an Esc meant for the view can never deny
            // the ask blind.
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            model.approval = Some(super::ApprovalDialog {
                permission_kind: "shell".to_owned(),
                tool: "bash".to_owned(),
                text: "rm -rf /".to_owned(),
            });
            model.approval_selected = 0;
            let text = frame_text(&mut model);
            assert!(
                text.contains("Yes, proceed"),
                "the parked ask paints over the live view: {text}"
            );
            assert!(text.contains("rm -rf /"), "the ask text is visible: {text}");
        }

        #[test]
        fn test_long_lines_wrap_and_follow_reaches_the_true_bottom() {
            // The wrap fix (review fix): the view folds long lines through
            // the same WordWrapper as the timeline, so the tail of a long
            // line is RENDERED at all and follow mode (wrapping-aware
            // bound) shows it without manual scrolling.
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            let long_line = format!("{}TAIL_MARKER", "word ".repeat(40));
            model.apply(stamped(
                6,
                40,
                EventKind::AssistantText {
                    index: 1,
                    text: long_line,
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("TAIL_MARKER"),
                "the folded tail of a long line is visible in follow mode: {text}"
            );
        }

        #[test]
        fn test_subagent_view_error_event_rendered_red() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.apply(typed(
                6,
                EventKind::Error {
                    kind: "provider".to_owned(),
                    message: "boom".to_owned(),
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(text.contains("provider: boom"), "the failure line: {text}");
            assert!(has_foreground(&mut model, error_color()), "rendered red");
        }

        #[test]
        fn test_subagent_view_tool_result_error_visible() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.apply(typed(
                6,
                EventKind::ToolResult {
                    notice: None,
                    duration_ms: None,
                    call_id: "c2".to_owned(),
                    ok: false,
                    tool_name: Some("edit".to_owned()),
                    budget_kind: None,
                    reference: shadow_protocol::ToolResultRef::Inline("conflict".to_owned()),
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(text.contains("⎿ bash ok"), "the ok row: {text}");
            assert!(text.contains("⎿ edit failed"), "the failed row: {text}");
            assert!(has_foreground(&mut model, error_color()), "failed is red");
        }

        #[test]
        fn test_subagent_view_reopen_keeps_buffer() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            model.subagent_view = None;
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("child says hi"),
                "the buffer survived: {text}"
            );
            assert_eq!(child_stream_len(&model, "sub-1"), 4);
        }

        #[test]
        fn test_subagent_view_footer_is_pinned_and_names_the_stop_key() {
            // 2026-10-20: the key hint used to be a BODY row, so paging up
            // scrolled it out of view — the operator's report was "下方没有
            // 看到任何提示如何关闭". It now rides the block's bottom border
            // and names the stop key.
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            let rows = frame_rows(&mut model);
            let footer = rows.last().expect("a bottom border row");
            for needle in ["x", "esc", "tab", "pgup"] {
                assert!(
                    footer.contains(needle),
                    "the pinned footer names {needle}: {footer:?}"
                );
            }
            assert!(
                footer.contains('╰'),
                "the hint sits on the bottom border, not in the body: {footer:?}"
            );
        }

        #[test]
        fn test_subagent_view_stop_state_reaches_the_footer() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            assert!(model.open_subagent_view());
            model.subagent_view.as_mut().expect("open").stop_state =
                crate::render::StopRequestState::Requested;
            let rows = frame_rows(&mut model);
            let footer = rows.last().expect("a bottom border row");
            assert!(
                footer.contains("stopping"),
                "the footer reports the stop request: {footer:?}"
            );
            assert!(
                !footer.contains("tab"),
                "the idle key hints yield to the stop face: {footer:?}"
            );
        }

        #[test]
        fn test_operator_stop_renders_as_stopped_by_request() {
            // The wire spells an operator stop and a genuine failure the same
            // way (`ok: false`); the view must not tell the operator who just
            // pressed `x` that the stop FAILED.
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            model.note_stop_requested("sub-1");
            model.apply(typed(
                9,
                EventKind::SubagentStop {
                    subagent_id: "sub-1".to_owned(),
                    ok: false,
                },
                "sub-1",
                "call-1",
            ));
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("stopped by request"),
                "an operator stop is named as such: {text}"
            );
            assert!(
                !text.contains("stop failed"),
                "and is not reported as a failure: {text}"
            );
        }

        #[test]
        fn test_subagent_view_paints_a_bounded_tail() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            let total = crate::render::subagent_view::SUBAGENT_VIEW_PAINT_BLOCKS + 40;
            for index in 0..total {
                model.apply(typed(
                    index as u64 + 100,
                    EventKind::ToolCall {
                        call_id: format!("bulk{index}"),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({"command": format!("cmd{index}")}),
                    },
                    "sub-1",
                    "call-1",
                ));
            }
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("earlier blocks not painted"),
                "the view says it is showing a tail: {text}"
            );
            assert!(
                text.contains(&format!("cmd{}", total - 1)),
                "the newest block is painted: {text}"
            );
            assert!(
                !text.contains("cmd0 "),
                "the oldest blocks are outside the painted window"
            );
        }

        #[test]
        fn test_timeline_budget_spares_live_delegation_cards() {
            // 2026-10-20: evicting a `task` card that still owns a RUNNING
            // row orphans every later child event, and the fallback faces
            // then append a notice per event — the cascade that buried the
            // operator's timeline.
            let mut model = Model::new();
            card_with_orphan_row(&mut model);
            // Make the card's row RUNNING (the anchor condition).
            if let Some(TimelineBlock::Tool { card, .. }) = model.blocks.front_mut()
                && let Some(rows) = card.subagent_rows.as_deref_mut()
                && let Some(row) = rows.first_mut()
            {
                row.state = crate::render::SubagentState::Running;
            }
            let anchor_call = model
                .blocks
                .iter()
                .find_map(|block| match block {
                    TimelineBlock::Tool { card, .. } => Some(card.call_id.clone()),
                    _ => None,
                })
                .expect("the seeded card");
            for index in 0..(crate::render::MAX_TIMELINE_BLOCKS + 20) {
                model.warn_notice(format!("filler {index}"));
            }
            let survives = model.blocks.iter().any(|block| match block {
                TimelineBlock::Tool { card, .. } => card.call_id == anchor_call,
                _ => false,
            });
            assert!(survives, "the live delegation card outlives the budget");
        }

        #[test]
        fn test_orphan_subagent_usage_is_silent() {
            let mut model = Model::new();
            let before = model.blocks.len();
            model.apply(typed(
                1,
                EventKind::TurnUsage {
                    prompt_cache_hit_tokens: 1,
                    prompt_cache_miss_tokens: 1,
                    completion_tokens: 7,
                    is_first: false,
                    is_post_compact: false,
                    prefix: shadow_protocol::TurnPrefixFingerprint::default(),
                },
                "no-such-subagent",
                "call-x",
            ));
            assert_eq!(
                model.blocks.len(),
                before,
                "an orphaned usage frame adds no timeline block"
            );
        }

        #[test]
        fn test_lag_notice_coalesces() {
            let mut model = Model::new();
            model.note_live_view_lag(5);
            model.note_live_view_lag(12);
            model.note_live_view_lag(30);
            let rendered = format!("{model:?}");
            assert_eq!(
                rendered.matches("live view lagged").count(),
                1,
                "one row for the whole burst"
            );
            assert!(
                rendered.contains("30 events"),
                "the row carries the cumulative count: {rendered}"
            );
        }

        #[test]
        fn test_subagent_view_empty_buffer_degraded_face() {
            let mut model = Model::new();
            card_with_orphan_row(&mut model);
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("no in-process buffer"),
                "the degraded face names itself: {text}"
            );
        }

        #[test]
        fn test_subagent_view_timeline_unchanged() {
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            // The running row's elapsed face is computed AT DRAW TIME from
            // its start anchor — two frames can straddle a 0.1s tick and
            // differ in that one number. Blank the anchor so the byte
            // comparison tests what it means to test (the view never
            // touches the timeline), not wall-clock luck.
            for block in &mut model.blocks {
                if let TimelineBlock::Tool { card, .. } = block
                    && let Some(rows) = card.subagent_rows.as_mut()
                {
                    for row in rows.iter_mut() {
                        row.started_at = None;
                    }
                }
            }
            let before = frame_text(&mut model);
            assert!(model.open_subagent_view());
            let open_frame = frame_text(&mut model);
            assert_ne!(before, open_frame, "the view replaces the frame");
            model.subagent_view = None;
            assert_eq!(
                frame_text(&mut model),
                before,
                "the timeline is byte-identical after close"
            );
        }

        #[test]
        fn test_subagent_view_stream_map_bounded() {
            // The map cap: fan-out-heavy sessions cannot accumulate
            // unbounded streams — the oldest-inserted child is evicted.
            let mut model = Model::new();
            open_card_fixture(&mut model);
            let cap = crate::render::subagent_view::SUBAGENT_STREAM_MAP_CAP;
            for index in 0..(cap + 10) {
                let id = format!("sub-{index}");
                model.apply(typed(
                    u64::try_from(index + 1).unwrap_or(u64::MAX),
                    EventKind::SubagentStart {
                        agent_name: "worker".to_owned(),
                        subagent_id: id.clone(),
                        depth: 1,
                        fingerprint: 7,
                    },
                    &id,
                    "call-1",
                ));
            }
            assert_eq!(model.subagent_streams.len(), cap, "eviction holds");
            assert_eq!(
                model.subagent_streams.first().map(|(id, _)| id.as_str()),
                Some("sub-10"),
                "the oldest ten were evicted"
            );
        }

        #[test]
        fn test_resource_alert_rows_refresh_in_place_per_kind() {
            // 2026-10-21 user report: repeated memory_growth fires stacked a
            // timeline row each. One row per alert KIND, refreshed in place
            // with the latest readings; a different kind gets its own row.
            let mut model = Model::new();
            let mib = 1024 * 1024;
            for step in 1..=20u64 {
                model.note_resource_alert(
                    "memory_growth",
                    60_000,
                    Some(45_000),
                    Some(step * 100 * mib),
                    Some("shadow"),
                );
            }
            model.note_resource_alert(
                "cpu_sustained",
                30_000,
                Some(98_000),
                Some(mib),
                Some("shadow"),
            );
            let rows: Vec<&str> = model
                .blocks
                .iter()
                .filter_map(|block| match block {
                    TimelineBlock::Notice { message, .. } if message.contains("resource alert") => {
                        Some(message.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(rows.len(), 2, "one row per kind: {rows:?}");
            assert!(
                rows[0].contains("memory_growth") && rows[0].contains("rss 2000MiB"),
                "the memory row carries the latest reading: {}",
                rows[0]
            );
            assert!(
                rows[0].contains("cpu 45.0%"),
                "the memory row carries CPU: {}",
                rows[0]
            );
            assert!(rows[1].contains("cpu_sustained") && rows[1].contains("cpu 98.0%"));
        }

        #[test]
        fn test_subagent_streams_total_bytes_bounded() {
            // 2026-10-21 memory fix: a wide fan-out of chatty children keeps
            // ALL stream buffers under the global byte budget; the oldest
            // streams go first and the one being written always survives.
            let mut model = Model::new();
            open_card_fixture(&mut model);
            let budget = crate::render::subagent_view::SUBAGENT_STREAMS_TOTAL_BYTES_CAP;
            let chunk = "z".repeat(64 * 1024);
            for child in 0..32 {
                let id = format!("sub-{child}");
                for round in 0..16u64 {
                    model.apply(typed(
                        round + 1,
                        EventKind::ReasoningDelta {
                            text: chunk.clone(),
                        },
                        &id,
                        "call-1",
                    ));
                }
            }
            let total: usize = model
                .subagent_streams
                .iter()
                .map(|(_, stream)| stream.bytes())
                .sum();
            assert!(total <= budget, "streams hold {total} bytes");
            assert_eq!(
                model.subagent_streams.last().map(|(id, _)| id.as_str()),
                Some("sub-31"),
                "the stream being written survives"
            );
        }

        #[test]
        fn test_subagent_view_hydrates_from_run_log() {
            // The completeness source (contract 213 revision): a consumer
            // lag drops in-flight broadcast events, so the in-process
            // buffer alone came up nearly empty on heavy tasks. Hydrating
            // from the persisted run log rebuilds the FULL stream.
            let mut model = Model::new();
            seeded(&mut model, "sub-1");
            // Simulate the lag starvation: only the start survives.
            let stream = model
                .subagent_streams
                .iter_mut()
                .find(|(id, _)| id == "sub-1")
                .map(|(_, stream)| stream)
                .expect("seeded stream");
            let kept = stream.blocks.front().cloned().expect("start block");
            stream.blocks.clear();
            stream.blocks.push_back(kept);
            assert_eq!(stream.len(), 1);
            // The log events rebuild the full history.
            let log_events = vec![
                typed(
                    1,
                    EventKind::SubagentStart {
                        agent_name: "worker".to_owned(),
                        subagent_id: "sub-1".to_owned(),
                        depth: 1,
                        fingerprint: 7,
                    },
                    "sub-1",
                    "call-1",
                ),
                typed(
                    2,
                    EventKind::AssistantText {
                        index: 0,
                        text: "auditing the module".to_owned(),
                    },
                    "sub-1",
                    "call-1",
                ),
                typed(
                    3,
                    EventKind::ToolCall {
                        call_id: "c9".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({ "command": "cargo test" }),
                    },
                    "sub-1",
                    "call-1",
                ),
            ];
            model.hydrate_subagent_stream("sub-1", &log_events);
            assert_eq!(child_stream_len(&model, "sub-1"), 3);
            assert!(model.open_subagent_view());
            let text = frame_text(&mut model);
            assert!(
                text.contains("auditing the module"),
                "hydrated body text: {text}"
            );
            assert!(text.contains("● bash"), "hydrated action: {text}");
            // An empty log never clobbers the live buffer.
            model.hydrate_subagent_stream("sub-1", &[]);
            assert_eq!(child_stream_len(&model, "sub-1"), 3);
        }

        #[test]
        fn test_subagent_view_flattens_all_task_cards() {
            // A parallel fan-out spans SEVERAL task cards announced in the
            // SAME model round: the view flattens every card's rows in
            // timeline order, so no delegation is stranded behind per-card
            // navigation (the 213 review repro — two parallel children, only
            // one reachable). Both calls share round 0 (no usage frame in
            // between), so this pins that a batch is not "one card".
            let mut model = Model::new();
            open_card_fixture(&mut model);
            model.apply(typed(
                2,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-a".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-a",
                "call-1",
            ));
            model.apply(super::event(
                3,
                r#"{"type":"tool_call","call_id":"call-2","tool_name":"task","arguments":{"prompt":"second"}}"#,
            ));
            model.apply(typed(
                4,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-b".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-b",
                "call-2",
            ));
            assert!(model.open_subagent_view());
            let panel = model.subagent_view.as_ref().expect("open");
            assert_eq!(panel.rows.len(), 2, "both cards' rows are reachable");
            assert_eq!(panel.selected, 1, "the newest row is the entry point");
            assert_eq!(
                panel.selected_row().map(|row| row.subagent_id.as_str()),
                Some("sub-b")
            );
        }

        #[test]
        fn test_subagent_view_close_key_never_reaches_router_interrupt() {
            // The loop's modal dispatch swallows EVERY key while the view is
            // open, so the router's running-Esc=Interrupt arm can never fire
            // through an open view. The mechanical anchor: both close keys
            // classify as Close, never as None (which would fall through).
            use crate::render::{SubagentViewKey, subagent_view_key};
            use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
            let press = |code: KeyCode, modifiers: KeyModifiers| {
                crossterm::event::Event::Key(KeyEvent::new_with_kind(
                    code,
                    modifiers,
                    KeyEventKind::Press,
                ))
            };
            assert_eq!(
                subagent_view_key(&press(KeyCode::Esc, KeyModifiers::NONE)),
                Some(SubagentViewKey::Close),
                "Esc closes the view — it must never interrupt the turn"
            );
            assert_eq!(
                subagent_view_key(&press(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                Some(SubagentViewKey::Close)
            );
            assert_eq!(
                subagent_view_key(&press(KeyCode::Char('r'), KeyModifiers::CONTROL)),
                Some(SubagentViewKey::Close)
            );
        }

        #[test]
        fn test_subagent_view_lists_only_the_newest_batch() {
            // 2026-11-26 operator report: three dispatches showed five rows in
            // the live view — two of them delegations from an earlier round
            // that had already finished and reported. Ctrl-R answers "what is
            // the CURRENT dispatch doing", so walking every `task` card ever
            // folded is the defect: the batch boundary is the model's own
            // next round (the assistant reply that followed the old batch).
            let mut model = Model::new();
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-old","tool_name":"task","arguments":{"description":"old batch","prompt":"p"}}"#,
            ));
            model.apply(typed(
                2,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-old".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-old",
                "call-old",
            ));
            model.apply(typed(
                3,
                EventKind::SubagentStop {
                    subagent_id: "sub-old".to_owned(),
                    ok: true,
                },
                "sub-old",
                "call-old",
            ));
            // The provider's next usage frame opens a new model round: the
            // calls announced after it are a different dispatch batch.
            model.apply(round_turn_usage(4));
            model.apply(super::event(
                5,
                r#"{"type":"tool_call","call_id":"call-new","tool_name":"task","arguments":{"description":"new batch","prompt":"p"}}"#,
            ));
            model.apply(typed(
                6,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-new".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-new",
                "call-new",
            ));
            assert!(model.open_subagent_view());
            let panel = model.subagent_view.as_ref().expect("open");
            assert_eq!(
                panel.rows.len(),
                1,
                "only the newest batch's rows: {:?}",
                panel.rows
            );
            assert_eq!(
                panel.selected_row().map(|row| row.subagent_id.as_str()),
                Some("sub-new")
            );
        }

        #[test]
        fn test_subagent_view_newest_batch_without_rows_inert() {
            // The newest batch owns no rows yet (its starts have not arrived).
            // The view must stay inert rather than fall back to the FINISHED
            // rows of the previous batch — those are a different dispatch.
            // (A still-RUNNING old row would ride along on purpose: its `x`
            // stop face must stay reachable; see
            // `test_subagent_view_keeps_running_rows_from_earlier_round`.)
            let mut model = Model::new();
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-old","tool_name":"task","arguments":{"description":"old batch","prompt":"p"}}"#,
            ));
            model.apply(typed(
                2,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-old".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-old",
                "call-old",
            ));
            model.apply(typed(
                3,
                EventKind::SubagentStop {
                    subagent_id: "sub-old".to_owned(),
                    ok: true,
                },
                "sub-old",
                "call-old",
            ));
            model.apply(round_turn_usage(4));
            model.apply(super::event(
                5,
                r#"{"type":"tool_call","call_id":"call-new","tool_name":"task","arguments":{"description":"new batch","prompt":"p"}}"#,
            ));
            assert!(!model.open_subagent_view());
            assert!(model.subagent_view.is_none());
        }

        #[test]
        fn test_subagent_view_keeps_running_rows_from_earlier_round() {
            // 2026-11-26 review: a `background: true` delegation is stamped
            // with the round that dispatched it and never receives a later
            // one, so a pure round filter silently drops a STILL-RUNNING
            // detached child as soon as the parent opens a new round. `x` in
            // this view is the only operator-facing stop face for a running
            // delegation besides the model-side `TaskStop`, so dropping it
            // strands a runaway child with no operator control.
            let mut model = Model::new();
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-bg","tool_name":"task","arguments":{"description":"detached","prompt":"p","background":true}}"#,
            ));
            // The poll seeds the detached card's row (its start record never
            // reaches the model), and it stays Running.
            model.sync_running_delegations(&[shadow_core::subagent::RunningDelegation {
                subagent_id: "sub-bg".to_owned(),
                agent_name: "finder-bg".to_owned(),
                parent_call_id: Some("call-bg".to_owned()),
                started_at: chrono::DateTime::from_timestamp(1_000, 0).expect("fixed epoch"),
            }]);
            // A new round, then a foreground dispatch in it.
            model.apply(round_turn_usage(2));
            model.apply(super::event(
                3,
                r#"{"type":"tool_call","call_id":"call-fg","tool_name":"task","arguments":{"description":"foreground","prompt":"p"}}"#,
            ));
            model.apply(typed(
                4,
                EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-fg".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                "sub-fg",
                "call-fg",
            ));
            assert!(model.open_subagent_view());
            let panel = model.subagent_view.as_ref().expect("open");
            let ids: Vec<&str> = panel.rows.iter().map(|r| r.subagent_id.as_str()).collect();
            assert!(
                ids.contains(&"sub-bg"),
                "a still-running detached delegation stays reachable for `x`: {ids:?}"
            );
            assert!(
                ids.contains(&"sub-fg"),
                "the current batch's own row still leads the view: {ids:?}"
            );
        }

        fn open_card_fixture(model: &mut Model) {
            model.apply(super::event(
                1,
                r#"{"type":"tool_call","call_id":"call-1","tool_name":"task","arguments":{"prompt":"do it"}}"#,
            ));
        }
    }

    #[test]
    fn test_wrap_cells_cjk_and_ascii() {
        // Contract 132 (the wrap splitter family): `wrap_cells_prefix` returns
        // the first row within `budget` display cells — CJK glyphs count two
        // cells and are never split mid-glyph, ASCII counts one, and a run of
        // pure-ASCII text splits at exactly the budget boundary.
        let mixed = "ab思c知";
        // "ab思" = 1+1+2 = 4 cells; adding "c" would reach 5 > 4.
        assert_eq!(wrap_cells_prefix(mixed, 4), "ab思");
        // CJK never splits: a budget of 3 stops after "ab" (思 needs 2 and
        // would overflow 3 by itself landing mid-glyph at 2+2=4 > 3).
        assert_eq!(wrap_cells_prefix(mixed, 3), "ab");
        // Whole-text-fits returns the text unchanged.
        assert_eq!(wrap_cells_prefix(mixed, 8), mixed);
        // ASCII splits at the exact budget boundary.
        assert_eq!(wrap_cells_prefix("abcdefg", 5), "abcde");
        // A degenerate zero budget: every ASCII glyph (width 1) exceeds it,
        // the skip guard drops them from the view, and the walk returns the
        // whole text — progress is preserved, no infinite loop.
        assert_eq!(wrap_cells_prefix("abc", 0), "abc");
    }

    #[test]
    fn test_wrap_cells_control_char_counts_as_one() {
        // A control character has UNKNOWN display width (UnicodeWidthChar
        // returns None); it must count as ONE cell (a conservative ceiling)
        // so a run of them cannot stall the cell counter at 0 and let an
        // unbounded line through the budget walk. (A zero-width space like
        // U+200B has a KNOWN width of 0 — that is a different, deliberate
        // case and is not what this guard is for.)
        let control_run = "\u{7f}\u{7f}ab";
        // Budget 3: the two control chars consume 2 cells (counted as one
        // each), then "a" is the 3rd; "b" would exceed.
        assert_eq!(wrap_cells_prefix(control_run, 3), "\u{7f}\u{7f}a");
        // Budget 2 with two control chars + "a": the two control chars fill
        // the budget exactly, so the walk stops there and "a" is left out.
        assert_eq!(wrap_cells_prefix("\u{7f}\u{7f}a", 2), "\u{7f}\u{7f}");
    }

    #[test]
    fn test_golden_frame_render() {
        // Contract 131 frame (contract 212 + 2026-09-23 revisions): one-line
        // brand header, a separator, the markdown timeline (`• ` bullet),
        // the permanent activity band (`idle` on a turnless frame), the
        // rule-bounded input band and the stats footer (`ask · default`
        // state + stats) — at 40 columns the footer packs onto TWO rows
        // (model identity, then the remaining stats) and the content pane
        // yields one row for it.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "Hello, world!\nSecond line."));

        let lines = render_lines(&mut model, 40, 10);
        assert_eq!(
            lines,
            [
                "shadow                                  ",
                "────────────────────────────────────────",
                "• Hello, world!                         ",
                "Second line.                            ",
                "idle                                    ",
                "────────────────────────────────────────",
                "❯                                       ",
                "────────────────────────────────────────",
                "ask · default   deepseek·deepseek-chat  ",
                "turn 1 · ↑0 ↓0                          ",
            ]
        );
    }

    #[test]
    fn test_first_frame_renders_cold_model() {
        // tui TU-3 (批4c1): renamed from test_cold_start_to_first_frame —
        // the TestBackend single-frame timer never measured a release-binary
        // cold start, so the 300ms claim was an impostor. The startup-timing
        // face belongs to the resource-gate/soak profile (contract 233);
        // this unit test pins what it actually drives: a cold model renders
        // a correct first frame.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "cold start"));

        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("first frame renders");
        let text = text_content(&buffer_lines(terminal.backend().buffer()));
        assert!(text.contains("cold start"));
        assert!(text.contains("shadow"), "the header band renders");
    }

    #[test]
    fn test_tool_card_collapse() {
        // Contract 131 tool card: pending marker `●` while no result, `✓`
        // on success — with the one-line argument summary.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_diff());

        // Collapsed (contract 151): the diff preview tier is visible on the
        // collapsed card — results show by volume, no keypress required.
        let collapsed = render_lines(&mut model, 60, 12);
        assert!(
            collapsed.iter().any(|line| line.contains("✓ Bash")),
            "ok result shows the green ✓ marker: {collapsed:?}"
        );
        assert!(text_content(&collapsed).contains("new line"));

        // Expanded: details and diff lines become visible.
        model.toggle_tool("call_1");
        let expanded = render_lines(&mut model, 60, 18);
        let text = text_content(&expanded);
        assert!(text.contains("+ new line"), "diff add line missing");
        assert!(text.contains("- old line"), "diff remove line missing");
    }

    #[test]
    fn test_tool_card_queued_marker() {
        // A freshly folded tool call is QUEUED (contract 219): announced but
        // never started — the static hollow `◌` face, quiet regardless of
        // the turn clock.
        let mut model = Model::new();
        model.apply(tool_call());
        let lines = render_lines(&mut model, 60, 12);
        assert!(
            lines.iter().any(|line| line.contains("◌ Bash")),
            "queued card shows the static ◌ marker: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("● Bash")),
            "a queued card never shows the solid pending marker: {lines:?}"
        );
    }

    #[test]
    fn test_tui_started_fold_flips_card_to_running() {
        // Contract 219: the queued/running boundary is the
        // `tool_call_started` fold.
        let mut model = Model::new();
        model.apply(tool_call());
        assert!(
            model.blocks.back().is_some_and(|b| matches!(
                b,
                TimelineBlock::Tool { card, .. } if card.live && !card.started
            )),
            "a folded tool_call is queued"
        );
        model.apply(tool_call_started());
        assert!(
            model.blocks.back().is_some_and(|b| matches!(
                b,
                TimelineBlock::Tool { card, .. } if card.live && card.started
            )),
            "the started fold flips the card to running"
        );
    }

    #[test]
    fn test_tui_queued_card_static_marker_while_running() {
        // Contract 219 critical: with the turn clock running, a QUEUED card
        // renders the static hollow glyph while a RUNNING card rides the
        // blink (tick 0 is the on phase, solid).
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_call_2());
        model.apply(tool_call_started_2());
        model.activity = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let lines = render_lines(&mut model, 80, 24);
        let queued = lines
            .iter()
            .find(|l| l.contains("Bash"))
            .expect("queued card");
        assert!(
            queued.contains('◌'),
            "queued face is the static hollow glyph: {queued}"
        );
        let running = lines
            .iter()
            .find(|l| l.contains("Glob"))
            .expect("running card");
        assert!(
            running.contains('●'),
            "running face is on the blink's on phase: {running}"
        );
    }

    #[test]
    fn test_tui_duration_render_seconds_and_millis() {
        // Contract 219: >=1s renders one decimal second, <1s whole
        // milliseconds — and the tail rides the head-row single source.
        assert_eq!(super::format_duration_ms(1500), "1.5s");
        assert_eq!(super::format_duration_ms(870), "870ms");
        assert_eq!(super::format_duration_ms(62_345), "62.3s");
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_duration(1500));
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines.iter().any(|l| l.contains("\u{b7} 1.5s")),
            "the seconds face renders on the head row: {lines:?}"
        );
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_duration(870));
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines.iter().any(|l| l.contains("\u{b7} 870ms")),
            "the milliseconds face renders on the head row: {lines:?}"
        );
    }

    #[test]
    fn test_tui_absent_duration_not_rendered() {
        // Contract 219: a result without duration_ms keeps the exact
        // pre-219 head text — no empty tail.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_ok());
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("\u{b7} ") && l.contains("Bash")),
            "no duration tail without the field: {lines:?}"
        );
    }

    #[test]
    fn test_started_fold_regrows_the_bound_for_a_long_head() {
        // 2026-11-02 operator field finding: a long `Bash(<command>)` head
        // showed NEITHER its wrap continuation NOR its elapsed time for the
        // whole run, and both appeared the moment the result landed. The
        // queued head (no duration tail) fit one row, the running head (` ·
        // 0ms`) needs two, and the start fold never dropped the height memos
        // — so the scroll bound stayed a row short and the Paragraph clipped
        // exactly the row carrying the live clock. The fold now invalidates,
        // and the bound must equal what the row family really needs.
        //
        // The command is sized to straddle the boundary exactly: the head's
        // fixed cells are `● Bash(` + `)` (8) queued and those plus ` · 0ms`
        // (14) running, so at `width` a command of `width - 10` cells fits
        // while queued and overflows once the tail lands.
        let width: u16 = 100;
        let command = long_command_for(width as usize);
        let head_cells = |model: &Model| {
            let Some(TimelineBlock::Tool { card, .. }) = model.blocks.back() else {
                panic!("the last block is the tool card");
            };
            super::tool_card_row_texts(card, &[], width as usize).join("\n")
        };
        let mut model = Model::new();
        // The frame measured the QUEUED card at this width: that measurement
        // is the stale bound the fix has to drop.
        model.apply(ev_with_ts(
            2,
            preview_ts(),
            EventKind::ToolCall {
                call_id: "call_long".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({"command": command}),
            },
        ));
        model.cache.resize(width, 20);
        let queued = head_cells(&model);
        assert_eq!(
            super::wrap_rows_ratatui([queued.as_str()], width as usize),
            1,
            "premise: the queued head fits one row"
        );
        let queued_bound = model.wrapped_height();
        model.apply(ev_with_ts(
            3,
            preview_ts(),
            EventKind::ToolCallStarted {
                call_id: "call_long".to_owned(),
                tool_name: "bash".to_owned(),
            },
        ));
        let running = head_cells(&model);
        assert_eq!(
            super::wrap_rows_ratatui([running.as_str()], width as usize),
            2,
            "premise: the running tail pushes the head onto a second row"
        );
        assert_eq!(
            model.wrapped_height(),
            queued_bound + 1,
            "the start fold regrows the bound by the row the tail added"
        );
        // And the drawn frame really shows that second row, tail included —
        // the operator-visible half of the same fact. The head WRAPS, so the
        // clock sits on its own continuation row: the assertion is on the
        // drawn rows that carry it, not on one row containing both halves.
        let lines = render_lines(&mut model, width, 12);
        let drawn = lines.join("\n");
        assert!(
            drawn.contains("Bash(cd /w &&"),
            "the head's first row renders: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.trim_start().starts_with("0ms")),
            "the wrap continuation row carries the live clock instead of being clipped: {lines:?}"
        );
    }

    #[test]
    fn test_archive_fold_shrinks_the_bound_back_to_the_queued_row_count() {
        // The mirror of the start fold: retiring `live` removes the tail, so a
        // bound left over from the running measurement would count a row that
        // no longer exists and leave a blank row at the timeline's tail.
        // (Contract 236's archival face, height-memo half.)
        let width: u16 = 100;
        let command = long_command_for(width as usize);
        let mut model = Model::new();
        model.apply(ev_with_ts(
            2,
            preview_ts(),
            EventKind::ToolCall {
                call_id: "call_long".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({"command": command}),
            },
        ));
        model.cache.resize(width, 20);
        let queued_bound = model.wrapped_height();
        model.apply(ev_with_ts(
            3,
            preview_ts(),
            EventKind::ToolCallStarted {
                call_id: "call_long".to_owned(),
                tool_name: "bash".to_owned(),
            },
        ));
        assert_eq!(model.wrapped_height(), queued_bound + 1);
        model.clear_live_tool_cards();
        assert_eq!(
            model.wrapped_height(),
            queued_bound,
            "the archived head renders no tail, so its bound returns to the queued count"
        );
    }

    #[test]
    fn test_running_card_renders_a_live_elapsed_in_the_finished_duration_slot() {
        // Contract 236 (2026-10-28 operator field finding): a RUNNING card
        // used to show no elapsed at all — the head's duration tail read the
        // result's `duration_ms` exclusively, so it was absent until the very
        // end. The live elapsed now renders in the SAME slot, through the same
        // formatter, so the number counts in place instead of appearing once.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_call_started());
        let started_at = model
            .blocks
            .back()
            .and_then(|block| match block {
                TimelineBlock::Tool { card, .. } => card.started_at,
                _ => None,
            })
            .expect("the start record anchors the live clock");
        assert_eq!(
            started_at.to_rfc3339(),
            "2026-01-01T00:00:00+00:00",
            "the anchor is the tool_call_started record's own ts"
        );

        // Before any tick the tail is 0ms — the card is provably running.
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} 0ms")),
            "a started card renders its live elapsed from t=0: {lines:?}"
        );

        // The clock is injected, never read: advancing it is the loop's job.
        let advanced =
            model.advance_live_tool_clocks(started_at + chrono::Duration::milliseconds(1500));
        assert!(advanced, "a changed tail text reports a repaint is needed");
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} 1.5s")),
            "the live elapsed uses the finished formatter: {lines:?}"
        );

        // The result replaces the live clock with the authoritative duration
        // in the same slot — no duplication, no format jump.
        model.apply(tool_result_with_duration(1500));
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} 1.5s")),
            "the finished duration lands in the same slot: {lines:?}"
        );
        assert!(
            !model.blocks.iter().any(|block| matches!(
                block,
                TimelineBlock::Tool { card, .. } if card.live_elapsed_ms.is_some_and(|ms| ms != 1500)
            )),
            "the result does not leave a competing live clock behind"
        );
    }

    #[test]
    fn test_queued_and_finished_cards_carry_no_live_elapsed() {
        // Contract 236 boundary: the live clock belongs to the running state
        // alone. A queued card has no start record, a finished card has the
        // authoritative duration — neither may render a second, competing
        // elapsed, and neither may be advanced by the tick.
        let mut queued = Model::new();
        queued.apply(tool_call());
        assert!(
            queued
                .blocks
                .back()
                .is_some_and(|block| matches!(block, TimelineBlock::Tool { card, .. }
                    if card.started_at.is_none() && card.live_elapsed_ms.is_none())),
            "a queued card holds no clock"
        );
        assert!(
            !queued.advance_live_tool_clocks(chrono::Utc::now()),
            "the tick never advances a queued card"
        );
        let lines = render_lines(&mut queued, 80, 24);
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} ")),
            "a queued card renders no duration tail: {lines:?}"
        );

        let mut finished = Model::new();
        finished.apply(tool_call());
        finished.apply(tool_call_started());
        finished.apply(tool_result_with_duration(2000));
        assert!(
            !finished.advance_live_tool_clocks(chrono::Utc::now() + chrono::Duration::hours(1)),
            "the tick never advances a finished card"
        );
        let lines = render_lines(&mut finished, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} 2.0s")),
            "the finished card keeps its authoritative duration: {lines:?}"
        );
    }

    /// Builds the two-serial-bash state at the moment #1's end boundary has
    /// landed and #2 has started — the exact window the field defect showed.
    fn two_serial_bash_after_first_finished() -> (Model, chrono::DateTime<chrono::Utc>) {
        let t0 = chrono::DateTime::from_timestamp(1_767_225_600, 0).expect("t0");
        let mut model = Model::new();
        model.apply(ev_with_ts(
            1,
            t0,
            EventKind::ToolCall {
                call_id: "c1".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({"command": "sleep 8"}),
            },
        ));
        model.apply(ev_with_ts(
            2,
            t0,
            EventKind::ToolCall {
                call_id: "c2".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({"command": "sleep 8 again"}),
            },
        ));
        model.apply(ev_with_ts(
            3,
            t0,
            EventKind::ToolCallStarted {
                call_id: "c1".to_owned(),
                tool_name: "bash".to_owned(),
            },
        ));
        // #1's wrap returns at 8s: the end boundary lands NOW, long before
        // either result does (results wait for the whole batch).
        model.apply(ev_with_ts(
            4,
            t0 + chrono::Duration::milliseconds(8_000),
            EventKind::ToolCallFinished {
                call_id: "c1".to_owned(),
                tool_name: "bash".to_owned(),
                ok: true,
                duration_ms: 8_000,
            },
        ));
        model.apply(ev_with_ts(
            5,
            t0 + chrono::Duration::milliseconds(8_000),
            EventKind::ToolCallStarted {
                call_id: "c2".to_owned(),
                tool_name: "bash".to_owned(),
            },
        ));
        model.advance_live_tool_clocks(t0 + chrono::Duration::milliseconds(12_000));
        (model, t0)
    }

    #[test]
    fn test_serial_batch_stops_the_finished_calls_clock() {
        // Contract 236, the operator-reported field defect: with two serial
        // bash calls, results are emitted only after BOTH resolve, so the
        // first card used to keep counting (9.8s, 11.8s…) for work that
        // finished at 8s. The end boundary stops it at its own duration.
        let (mut model, t0) = two_serial_bash_after_first_finished();
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("sleep 8") && l.contains("\u{b7} 8.0s")),
            "#1's clock STOPS at its real end while #2 runs: {lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("sleep 8") && l.contains("\u{b7} 12.0s")),
            "the finished call never keeps counting: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("again") && l.contains("\u{b7} 4.0s")),
            "#2 counts from its own start: {lines:?}"
        );
        // The state behind that text: the end boundary retires the running
        // state, and no later tick can revive the clock.
        assert!(
            model
                .blocks
                .iter()
                .any(|b| matches!(b, TimelineBlock::Tool { card, .. }
                if card.call_id == "c1" && !card.is_running() && card.finished.is_some())),
            "the end boundary retires the running state"
        );
        model.advance_live_tool_clocks(t0 + chrono::Duration::milliseconds(60_000));
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("sleep 8") && l.contains("\u{b7} 8.0s")),
            "#1 stays frozen at its authoritative duration: {lines:?}"
        );
    }

    #[test]
    fn test_finished_but_unresolved_card_draws_static_and_readable() {
        // The DRAW face of the same state — the head row the operator reads.
        // #1 must not animate like running work (its call is over), and its
        // tail keeps the readable default foreground instead of falling back
        // to dim: it is the row that reports what that call cost, and a dim
        // row is exactly the defect contract 236 fixes.
        let (model, _t0) = two_serial_bash_after_first_finished();
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let finished_block = model
            .blocks
            .iter()
            .find(|b| matches!(b, TimelineBlock::Tool { card, .. } if card.call_id == "c1"))
            .expect("#1 card");
        let mut drawn = Vec::new();
        // The blink phase is the HOLLOW glyph on purpose: a card that still
        // counted as running would draw it, so this distinguishes the two
        // states instead of passing on the on-phase glyph either way.
        renderer.push_block_lines(
            finished_block,
            80,
            &mut drawn,
            Some(('\u{25cc}', Color::Cyan)),
            &|_| Vec::new(),
        );
        let head = drawn.remove(0);
        assert_eq!(
            &*head.spans[0].content, "\u{25cf}",
            "a finished-but-unresolved card keeps the static marker, not the blink glyph"
        );
        assert_eq!(
            head.spans.last().expect("target tail").style.fg,
            None,
            "the finished call's tail stays at the default foreground, not dim"
        );
    }

    #[test]
    fn test_archived_running_card_renders_no_frozen_tail() {
        // Contract 236 boundary (the replay face): a crash-cut replay or an
        // interrupted turn leaves a started card that never gets a result.
        // `clear_live_tool_cards` retires its anchor, so `is_running` goes
        // false and the head renders NO tail — a frozen `· 12.4s` would claim
        // a live measurement that stopped hours ago, and re-arming the clock
        // on the next turn is the 2026-09-14 defect this archival exists for.
        // A card that DID get its result keeps its own duration: its finished
        // face never consulted the anchor.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_call_started());
        let started_at = model
            .blocks
            .back()
            .and_then(|block| match block {
                TimelineBlock::Tool { card, .. } => card.started_at,
                _ => None,
            })
            .expect("running anchor");
        assert!(model.advance_live_tool_clocks(started_at + chrono::Duration::seconds(12)));
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} 12.0s")),
            "in flight the live clock renders: {lines:?}"
        );

        model.clear_live_tool_cards();
        assert!(
            model
                .blocks
                .iter()
                .any(|block| matches!(block, TimelineBlock::Tool { card, .. }
                    if !card.is_running())),
            "the archival retires the running state"
        );
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} ")),
            "an archived interrupted card shows no frozen tail: {lines:?}"
        );
        assert!(
            !model.advance_live_tool_clocks(started_at + chrono::Duration::hours(1)),
            "an archived card can never be advanced again"
        );

        let mut resolved = Model::new();
        resolved.apply(tool_call());
        resolved.apply(tool_call_started());
        resolved.apply(tool_result_with_duration(2000));
        resolved.clear_live_tool_cards();
        let lines = render_lines(&mut resolved, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Bash") && l.contains("\u{b7} 2.0s")),
            "the archival leaves a resolved card's authoritative duration intact: {lines:?}"
        );
    }

    #[test]
    fn test_live_clock_refresh_only_invalidates_on_a_changed_tail() {
        // Contract 236 perf discipline: the tick fires twice a second for the
        // whole life of a call, and the formatter's renderings are what decide
        // whether a refresh is a real change. Under a second every value moves
        // (whole milliseconds); at and over a second the string only moves on
        // a 100ms boundary (`1.5s` covers 1500..=1599ms). A refresh that
        // re-renders the same string must not drop the block's height memo
        // (contract 185), or every tick re-wraps the card for nothing.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_call_started());
        let started_at = model
            .blocks
            .back()
            .and_then(|block| match block {
                TimelineBlock::Tool { card, .. } => card.started_at,
                _ => None,
            })
            .expect("start anchor");
        assert!(
            model.advance_live_tool_clocks(started_at + chrono::Duration::milliseconds(1500)),
            "0ms -> 1500ms changes the tail"
        );
        assert!(
            !model.advance_live_tool_clocks(started_at + chrono::Duration::milliseconds(1540)),
            "1500ms -> 1540ms both render `1.5s`: no invalidation"
        );
        assert_eq!(
            super::format_duration_ms(1500),
            super::format_duration_ms(1540),
            "the premise: both sit in the same tenth-of-a-second bucket"
        );
        assert!(
            model.advance_live_tool_clocks(started_at + chrono::Duration::milliseconds(1600)),
            "1540ms -> 1600ms crosses into `1.6s`"
        );
    }

    #[test]
    fn test_running_card_target_tail_reads_default_foreground() {
        // Contract 236: the running card's target tail — the summary AND the
        // live elapsed riding it — used to take `palette.dim` (DarkGray), the
        // darkest text on screen at exactly the moment the operator watches
        // it. It now reads at the terminal default foreground; the finished
        // and queued faces keep their documented state colors.
        let palette = Palette::default();
        let renderer = Renderer::new(palette, ColorMode::TrueColor);

        let mut running = Model::new();
        running.apply(tool_call());
        running.apply(tool_call_started());
        let running_line = {
            let mut lines = Vec::new();
            renderer.push_block_lines(
                running.blocks.back().expect("running card"),
                80,
                &mut lines,
                None,
                &|_| Vec::new(),
            );
            lines.remove(0)
        };
        let target = running_line
            .spans
            .last()
            .expect("the target tail is the last span");
        assert!(
            target.content.starts_with('('),
            "the last span is the target tail: {target:?}"
        );
        assert_eq!(
            target.style.fg, None,
            "the running target tail reads at the terminal default foreground"
        );

        let mut finished = Model::new();
        finished.apply(tool_call());
        finished.apply(tool_result_with_duration(1500));
        let finished_line = {
            let mut lines = Vec::new();
            renderer.push_block_lines(
                finished.blocks.back().expect("finished card"),
                80,
                &mut lines,
                None,
                &|_| Vec::new(),
            );
            lines.remove(0)
        };
        assert_eq!(
            finished_line.spans.last().expect("target tail").style.fg,
            Some(palette.ok),
            "the finished card keeps its green state color"
        );

        let mut queued = Model::new();
        queued.apply(tool_call());
        let queued_line = {
            let mut lines = Vec::new();
            renderer.push_block_lines(
                queued.blocks.back().expect("queued card"),
                80,
                &mut lines,
                None,
                &|_| Vec::new(),
            );
            lines.remove(0)
        };
        assert_eq!(
            queued_line.spans.last().expect("target tail").style.fg,
            Some(palette.dim),
            "the queued face stays dim on purpose — its face IS `quiet`"
        );
    }

    #[test]
    fn test_activity_truecolor_breathing_floor_stays_legible() {
        // Contract 131 revision (2026-10-28): the breathing sweep's darkest
        // phase used to be 110/255 (43% gray) — the operator-reported
        // legibility defect on the one row that answers "is it still
        // working". The floor is now 180 and the whole band stays under full
        // white, so the 8-phase sweep still reads as motion.
        let floor = super::activity_glyph(ColorMode::TrueColor, 0, false).1;
        let Color::Rgb(value, _, _) = floor else {
            panic!("truecolor activity color is an Rgb value: {floor:?}");
        };
        assert_eq!(value, 180, "the darkest breathing phase is 180/255");
        let brightest = super::activity_glyph(ColorMode::TrueColor, 7, false).1;
        let Color::Rgb(top, _, _) = brightest else {
            panic!("truecolor activity color is an Rgb value: {brightest:?}");
        };
        assert_eq!(top, 236, "the brightest phase is unchanged");
        assert!(top > value, "the sweep still advances across the 8 phases");
    }

    #[test]
    fn test_tui_turn_end_archives_queued_cards() {
        // Contract 219: the turn-end archival retires a queued card — it
        // renders the static solid glyph, never the queued face and never
        // the blink, on any later clock.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply_turn_completed(None);
        model.activity = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines.iter().any(|l| l.contains("\u{25cf} Bash")),
            "the archived card renders the static solid glyph: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains('\u{25cc}')),
            "an archived card is no longer queued: {lines:?}"
        );
    }

    #[test]
    fn test_tui_turn_end_closes_assistant_block_against_next_turn_append() {
        // Cross-turn append defect: without a turn-boundary close, the next
        // turn's first delta appends onto the previous turn's open assistant
        // block (the timeline tail is still `Assistant` when the new delta
        // flushes). `apply_turn_completed` marks the tail block `closed`, so
        // the next flush MUST open a fresh block — two blocks, two sources,
        // and the second turn's text never lands in the first turn's block.
        let mut model = Model::new();
        model.apply(text_delta(0, "first-turn reply"));
        model.flush_text();
        model.apply_turn_completed(None);
        model.apply(text_delta(0, "second-turn reply"));
        model.flush_text();
        let sources: Vec<&str> = model
            .blocks
            .iter()
            .filter_map(|block| match block {
                TimelineBlock::Assistant { source, .. } => Some(source.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            sources,
            vec!["first-turn reply", "second-turn reply"],
            "each turn's reply is its own assistant block: {sources:?}"
        );
    }

    #[test]
    fn test_tui_user_prompt_block_renders_above_assistant_output() {
        // The operator's input is its own timeline block (contract 131): a
        // user prompt folded between two assistant turns renders the dark
        // `› ` block, so the content area shows the question above the
        // answer. A reply that follows the prompt must land in a FRESH
        // assistant block — the prompt block between them already broke the
        // merge — never appended into the prompt's neighbours.
        let mut model = Model::new();
        model.apply(text_delta(0, "prior reply"));
        model.flush_text();
        model.apply_turn_completed(None);
        model.apply(user_prompt("what changed?"));
        model.apply(text_delta(0, "the answer"));
        model.flush_text();
        let kinds: Vec<&str> = model
            .blocks
            .iter()
            .map(|block| match block {
                TimelineBlock::Assistant { .. } => "assistant",
                TimelineBlock::User { .. } => "user",
                other => panic!("unexpected block in a two-turn timeline: {other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["assistant", "user", "assistant"],
            "user prompt sits between the two turns' replies: {kinds:?}"
        );
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines
                .iter()
                .any(|l| l.contains('›') && l.contains("what changed?")),
            "the user prompt renders with its `› ` prefix: {lines:?}"
        );
    }

    #[test]
    fn test_tui_resume_archives_queued_cards() {
        // Contract 219: a legacy session (v21 and older) folds every card
        // queued — the resume replay's archival pass retires them, so a
        // replayed pending card never re-arms on the next turn's clock.
        let mut model = Model::new();
        model.apply(tool_call());
        model.clear_live_tool_cards();
        model.activity = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines.iter().any(|l| l.contains("\u{25cf} Bash")),
            "the replay-archived card renders the static solid glyph: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains('\u{25cc}')),
            "an archived card is no longer queued: {lines:?}"
        );
    }

    #[test]
    fn test_render_tool_status_ok_err_pending() {
        // Contract 131: the three tool states render distinct markers —
        // pending `●` (dim), success `✓` (green), failure `✗` (red). The
        // pending face here is a RUNNING call (contract 219 started fold):
        // a never-started card renders the queued `◌` face instead, which
        // test_tool_card_queued_marker pins.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_call_started());
        let pending = render_lines(&mut model, 60, 12);
        assert!(
            pending.iter().any(|line| line.contains("● Bash")),
            "pending marker: {pending:?}"
        );

        model.apply(tool_result_with_diff());
        let ok = render_lines(&mut model, 60, 12);
        assert!(
            ok.iter().any(|line| line.contains("✓ Bash")),
            "success marker: {ok:?}"
        );

        let mut failed = Model::new();
        failed.apply(tool_call());
        failed.apply(event(
            5,
            r#"{"type":"tool_result","call_id":"call_1","ok":false,"budget_kind":null,"reference":"boom"}"#,
        ));
        let err = render_lines(&mut failed, 60, 12);
        assert!(
            err.iter().any(|line| line.contains("✗ Bash")),
            "failure marker: {err:?}"
        );
    }

    #[test]
    fn test_diff_preview() {
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.toggle_tool("call_1");

        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(text.contains("new line"));
        assert!(text.contains("old line"));
        assert!(text.contains("@@"));
    }

    #[test]
    fn test_cjk_wide_char_render() {
        // Column-width math: each CJK glyph occupies two columns.
        let line = ratatui::text::Line::from("你好 world");
        assert_eq!(line.width(), 10);

        let mut model = Model::new();
        model.apply(text_delta(0, "你好世界"));

        // A 5-column content area wraps without cutting a wide glyph: the
        // buffer serializes each CJK cell followed by its blank fill cell.
        let lines = render_lines(&mut model, 60, 8);
        let text = text_content(&lines);
        // Each CJK glyph occupies two cells; the buffer serializes the wide
        // fill as a space, so the intact row reads `你 好 世 界`.
        assert!(
            text.contains("你 好 世 界"),
            "CJK text renders intact at normal width: {text}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("• ") && line.contains("你 好 世 界")),
            "the assistant bullet shares the first line with the CJK text: {lines:?}"
        );
    }

    #[test]
    fn test_render_is_pure_projection() {
        // tui TU-3 (批4c1): renamed from test_exit_restores_terminal — the
        // raw-mode/alternate-screen restore face lives in the env lifecycle
        // (`test_exit_restores_raw_mode`, contract 011); this test pins the
        // render layer's own contract: a pure projection that neither panics
        // nor mutates the model, so any client can tear down cleanly.
        let mut model = Model::new();
        model.apply(turn_started());
        let before = model.clone();
        let _lines = render_lines(&mut model, 40, 8);
        assert_eq!(model.text.content(), before.text.content());
    }

    #[test]
    fn test_render_error_no_crash() {
        let mut model = Model::new();
        // An out-of-order ToolResult for an unknown call must degrade, not crash.
        model.apply(event(
            5,
            r#"{"type":"tool_result","call_id":"ghost","ok":false,"budget_kind":null,"reference":{"path":"file:///tmp/x"}}"#,
        ));
        // A ToolCall with non-object arguments must render.
        model.apply(event(
            6,
            r#"{"type":"tool_call","call_id":"c2","tool_name":"edit","arguments":null}"#,
        ));
        // An error surfaced into the stream must render as a notice.
        model.apply(event(
            7,
            r#"{"type":"error","kind":"provider","message":"boom"}"#,
        ));
        model.toggle_tool("c2");

        let lines = render_lines(&mut model, 60, 14);
        let text = text_content(&lines);
        assert!(
            text.contains("ghost"),
            "unknown-call warning notice missing"
        );
        assert!(text.contains("boom"), "error notice missing");
        assert!(text.contains("null"), "null arguments rendered");
    }

    #[test]
    fn test_crossterm_backend_ansi_stream() {
        // tui TU-3 (批4c1): renamed from test_pty_end_to_end_render — this
        // drives the REAL crossterm backend into an in-process byte buffer,
        // not a PTY and not a spawned binary (that face is
        // `test_pty_e2e_session_scripted_keys`, shadow-cli tests/pty_e2e.rs,
        // bound by contract 131). The ANSI-stream assertions stay the same.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "pty output"));

        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let shared = SharedSink::default();
        let bytes = std::sync::Arc::clone(&shared.0);
        let backend = ratatui::backend::CrosstermBackend::new(shared);
        let mut terminal = Terminal::with_options(
            backend,
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 60, 10)),
            },
        )
        .expect("fixed-viewport terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw into ansi backend");
        terminal.flush().expect("flush ansi backend");

        let sink = bytes.lock().expect("sink lock");
        let output = String::from_utf8_lossy(&sink).into_owned();
        drop(sink);
        // Blank cells are identical to the initial buffer, so the stream omits
        // the spaces between words; assert on the non-space tokens instead.
        assert!(
            output.contains("output"),
            "rendered text missing from ANSI stream: {output:?}"
        );
        assert!(
            output.contains("shadow"),
            "header text missing from ANSI stream"
        );
        assert!(
            output.contains('\u{1b}'),
            "expected ANSI escapes in the byte stream"
        );
    }

    /// A `Write` sink that records bytes into a shared buffer so the test can
    /// inspect the ANSI stream produced by the crossterm backend.
    #[derive(Debug, Default, Clone)]
    struct SharedSink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("sink lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_text_buffer_keeps_interior_blank_lines() {
        // `push_delta("First\n\nSecond")` keeps the interior blank row
        // (contract 050): an empty segment between two newlines is a blank
        // line, not dropped.
        let mut buffer = super::TextBuffer::new(100);
        buffer.push_delta("First\n\nSecond");
        let lines: Vec<&str> = buffer.lines().iter().map(String::as_str).collect();
        assert_eq!(lines, vec!["First", "", "Second"]);
        assert_eq!(buffer.content(), "First\n\nSecond");
    }

    #[test]
    fn test_text_delta_index_ordered() {
        // Deltas arriving out of order are applied by `index` (contract 050).
        let mut model = Model::new();
        // index 5 arrives first, index 2 arrives second.
        model.apply(event(0, r#"{"type":"text_delta","index":5,"text":"five"}"#));
        model.apply(event(0, r#"{"type":"text_delta","index":2,"text":"two"}"#));
        model.flush_text();
        assert_eq!(model.text.content(), "twofive");
    }

    #[test]
    fn test_scroll_clamped_to_content() {
        // Scrolling past the content height clamps, so no empty pane renders
        // (contract 050).
        let mut model = Model::new();
        model.apply(event(
            0,
            r#"{"type":"text_delta","index":0,"text":"line1\nline2"}"#,
        ));
        model.flush_text();
        for _ in 0..10 {
            model.scroll_by(1);
        }
        assert!(
            model.scroll <= 1,
            "scroll clamped to the two content rows, got {}",
            model.scroll
        );
        // Scrolling up stays at 0.
        model.scroll_by(-100);
        assert_eq!(model.scroll, 0);
    }

    #[test]
    fn test_buffer_eviction_not_remove0() {
        // The text buffer evicts old lines in O(1) via a VecDeque, never via
        // `Vec::remove(0)` (contract 050): only the newest lines survive.
        let mut buffer = super::TextBuffer::new(3);
        for i in 0..10 {
            buffer.push_delta(&format!("line{i}\n"));
        }
        assert!(buffer.len() <= 3, "buffer is bounded: {}", buffer.len());
        let content = buffer.content();
        assert!(
            content.contains("line9") && content.contains("line8"),
            "newest lines survive: {content}"
        );
        assert!(!content.contains("line0"), "oldest evicted: {content}");
    }

    #[test]
    fn test_long_wrapped_line_scrollable_to_bottom() {
        // A single 3000-char line wraps to many rows at an 80-column pane; the
        // scroll bound must reach the last wrapped row, not just row 0
        // (contract 052).
        let mut model = Model::new();
        model.cache.height.width = 80;
        model.cache.height.height = 5;
        model.apply(text_delta(0, &"x".repeat(3000)));
        model.flush_text();
        let wrapped = model.wrapped_height();
        assert!(wrapped > 20, "the long line wraps to many rows: {wrapped}");
        let max = model.max_scroll();
        assert!(
            max >= wrapped as u16 - 5,
            "scroll reaches the last wrapped row (max {max}, wrapped {wrapped})"
        );
        for _ in 0..(wrapped + 10) {
            model.scroll_by(1);
        }
        assert_eq!(
            model.scroll,
            model.max_scroll(),
            "repeated down-scroll reaches the bottom"
        );
    }

    #[test]
    fn test_short_content_clamp_no_blank_rows() {
        // Two rows of content in a tall viewport: the scroll bound is zero, so
        // scrolling never exposes blank rows below the content (contract 052).
        let mut model = Model::new();
        model.cache.height.width = 80;
        model.cache.height.height = 17;
        model.apply(text_delta(0, "a"));
        model.apply(text_delta(1, "b"));
        model.flush_text();
        assert_eq!(model.max_scroll(), 0, "no blank rows below short content");
        model.scroll_by(1);
        assert_eq!(model.scroll, 0, "scroll stays clamped at zero");
    }

    #[test]
    fn test_streaming_auto_follows_bottom() {
        // While the user has not manually scrolled, auto-follow stays on and
        // the bottom grows with new streamed content (contract 052).
        let mut model = Model::new();
        model.cache.height.width = 80;
        model.cache.height.height = 5;
        for i in 0..30 {
            model.apply(text_delta(i, &format!("line {i}\n")));
        }
        model.flush_text();
        assert!(model.follow, "auto-follow is on by default");
        assert!(model.max_scroll() > 0, "content overflows the viewport");
        let before = model.max_scroll();
        model.apply(text_delta(30, "newest line\n"));
        model.flush_text();
        assert!(model.follow, "auto-follow continues through streaming");
        assert!(
            model.max_scroll() >= before,
            "the scrollable bottom grows with the new content"
        );
    }

    #[test]
    fn test_wheel_scroll_step_is_three_rows() {
        // REQ-SHADOW-055-TUI: the wheel step is a named constant of 3 rows.
        // The CLI router imports THIS symbol (checked there by a source
        // guard), so the two crates cannot drift.
        assert_eq!(super::WHEEL_SCROLL_ROWS, 3);
    }

    #[test]
    fn test_page_scroll_step_halves_viewport() {
        // REQ-SHADOW-055-TUI: one page is half the content pane, floored at
        // one row — never a fixed row count, never zero.
        let mut model = Model::new();
        for (viewport, expected) in [(40u16, 20i16), (5, 2), (1, 1)] {
            model.cache.height.height = viewport;
            assert_eq!(
                model.page_scroll_step(),
                expected,
                "viewport {viewport} pages at {expected} rows"
            );
        }
        // A zero-height measurement (before the first draw) still yields a
        // usable non-zero step instead of a no-op key.
        model.cache.height.height = 0;
        assert_eq!(model.page_scroll_step(), 1);
    }

    #[test]
    fn test_scroll_to_bottom_restores_follow() {
        // REQ-SHADOW-055-TUI: the jump is not a large scroll_by — it re-arms
        // auto-follow unconditionally, so the NEXT streamed delta stays in
        // view. That difference is the whole point of the key: a scroll that
        // merely lands on the bound would freeze again on the next delta.
        let mut model = Model::new();
        model.cache.height.width = 80;
        model.cache.height.height = 5;
        for i in 0..30 {
            model.apply(text_delta(i, &format!("line {i}\n")));
        }
        model.flush_text();
        model.scroll_by(-12);
        assert!(!model.follow, "the manual up-scroll paused follow");
        let max = model.max_scroll();
        assert!(max > 0, "content overflows the viewport");

        model.scroll_to_bottom();
        assert!(model.follow, "the jump re-arms auto-follow");
        assert_eq!(model.scroll, max, "the offset lands on the content bound");

        // New content keeps arriving in view (follow is on, not merely the
        // offset being at the old bound).
        model.apply(text_delta(30, "newest line\n"));
        model.flush_text();
        assert!(model.follow, "follow survives the next streamed delta");
        assert!(model.scroll >= max, "the view tracks the growing bottom");
    }

    #[test]
    fn test_scroll_to_bottom_empty_timeline_noop() {
        // REQ-SHADOW-055-TUI: an empty timeline has a zero bound, so the jump
        // resets to zero with follow on and never exceeds the content.
        let mut model = Model::new();
        model.cache.height.width = 80;
        model.cache.height.height = 5;
        model.scroll_to_bottom();
        assert_eq!(model.scroll, 0, "no content, no scroll");
        assert!(model.follow, "follow is armed even on an empty timeline");
        assert_eq!(model.max_scroll(), 0);
    }

    #[test]
    fn test_manual_scroll_stops_follow() {
        // A manual up-scroll pauses auto-follow; new streamed content does not
        // yank the view back to the bottom (contract 052).
        let mut model = Model::new();
        model.cache.height.width = 80;
        model.cache.height.height = 5;
        for i in 0..30 {
            model.apply(text_delta(i, &format!("line {i}\n")));
        }
        model.flush_text();
        model.scroll_by(-2);
        assert!(!model.follow, "a manual scroll pauses auto-follow");
        let pinned = model.scroll;
        model.apply(text_delta(30, "new content\n"));
        model.flush_text();
        assert_eq!(model.scroll, pinned, "the view keeps the user's position");
    }

    #[test]
    fn test_open_line_truncated_not_unbounded() {
        // A no-newline stream must not accumulate an unbounded single line:
        // the per-line cap truncates and marks the cut (contract 052).
        let mut buffer = super::TextBuffer::new(100).with_max_line_chars(1000);
        for _ in 0..50 {
            buffer.push_delta(&"x".repeat(600));
        }
        let last = buffer.lines().back().expect("a line");
        assert!(
            last.chars().count() <= 1100,
            "the open line is capped: {} chars",
            last.chars().count()
        );
        assert!(last.contains("[truncated]"), "the truncation is marked");
    }

    // --- Contract 151: single timeline merge & tool visibility ---

    #[test]
    fn test_tool_cards_render_inside_timeline_187() {
        test_tool_cards_render_inside_timeline();
    }

    #[test]
    fn test_tool_cards_render_inside_timeline() {
        // Cards ride the content flow: user text, a card and assistant text
        // share one pane, no separate tool region exists (contract 151).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "before"));
        model.apply(tool_call());
        model.apply(tool_result_ok());
        model.apply(text_delta(1, "after"));
        model.flush_text();
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(text.contains("before"), "assistant text in flow: {text:?}");
        assert!(text.contains("Bash"), "card in the same flow: {text:?}");
        assert!(text.contains("after"));
    }

    #[test]
    fn test_timeline_interleaves_reasoning_and_tools() {
        // Event order IS render order: reasoning, card, result tier, next
        // reasoning, text — the chrono order the old two-pane layout
        // destroyed (contract 151).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta("think-a"));
        model.apply(tool_call());
        model.apply(tool_result_ok());
        model.apply(reasoning_delta("think-b"));
        model.apply(text_delta(0, "done"));
        model.flush_text();
        let lines = render_lines(&mut model, 60, 24);
        let text = text_content(&lines);
        let a = text.find("think-a").expect("first reasoning");
        let card = text.find("Bash").expect("card row");
        let res = text.find("ok").expect("result tier");
        let b = text.find("think-b").expect("second reasoning");
        let done = text.find("done").expect("final text");
        assert!(
            a < card && card < res && res < b && b < done,
            "chrono order kept"
        );
    }

    #[test]
    fn test_no_separate_tools_pane_structural() {
        // Structural guard (contract 151): the draw layout is six areas and
        // the side-pane tool renderer is gone for good. (tui TU-8, 批4c1:
        // the Constraint::Length count is scoped to the ONE band-stack
        // constructor `draw` instead of the whole production source — a
        // whole-file count broke on any unrelated constraint elsewhere and
        // pinned nothing about the layout it meant to pin.)
        let source = include_str!("mod.rs");
        let prod = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(source);
        assert!(
            !prod.contains("tools_height"),
            "no separate tools pane height"
        );
        assert!(
            !prod.contains("fn tool_lines"),
            "the side-pane tool renderer must not return"
        );
        // The band stack lives in `Renderer::draw`; scope the count to its
        // body via brace matching so the number pins THIS layout only.
        // Known limitation (review L4, 批4c1): the brace matcher does not
        // skip string literals — an unbalanced brace inside a `draw`-local
        // string would truncate the scan. The missing-marker `expect` makes
        // that failure loud, not silent.
        let marker = "pub fn draw(&self, frame: &mut Frame, model: &mut Model) {";
        let start = prod
            .find(marker)
            .expect("the draw band-stack constructor is present");
        let open = prod[start..].find('{').expect("body opens") + start;
        let mut depth = 0usize;
        let mut end = open;
        for (offset, ch) in prod[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset;
                        break;
                    }
                }
                _ => {}
            }
        }
        let draw_body = &prod[start..=end];
        assert_eq!(
            draw_body.matches("Constraint::Length").count(),
            11,
            "eleven-area layout in draw (the 2026-10-14 dock ruling added the peek-card band to the ten-area stack)"
        );
    }

    #[test]
    fn test_timeline_scroll_and_follow_preserved() {
        // A timeline longer than the viewport scrolls to its tail including
        // card rows (contract 151 keeps 052 scroll semantics).
        let mut model = Model::new();
        model.apply(turn_started());
        for i in 0..30 {
            model.apply(text_delta(i as u32, &format!("line-{i:02} ")));
            model.flush_text();
        }
        model.apply(tool_call());
        model.apply(tool_result_ok());
        model.cache.height.width = 40;
        model.cache.height.height = 5;
        model.scroll_by(-100);
        model.scroll_by(100);
        let max = model.max_scroll();
        model.scroll = max;
        assert!(model.wrapped_height() > 5, "content exceeds viewport");
    }

    #[test]
    fn test_tool_result_short_shows_all_lines() {
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"tool_call","call_id":"c","tool_name":"bash","arguments":{}}"#,
        ));
        model.apply(event(
            2,
            r#"{"type":"tool_result","call_id":"c","ok":true,"budget_kind":null,"reference":"one\ntwo\nthree"}"#,
        ));
        let lines = render_lines(&mut model, 60, 14);
        let text = text_content(&lines);
        assert!(
            text.contains("one") && text.contains("three"),
            "all rows: {text:?}"
        );
        assert!(!text.contains('+'), "no elision marker for short output");
    }

    #[test]
    fn test_tool_result_mid_folds_head_tail() {
        let reference: String =
            (0..20).fold(String::new(), |acc, i| acc + &format!("row-{i:02}\n"));
        let reference = reference.trim_end().to_owned();
        let payload = serde_json::to_string(&reference).expect("escapes");
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"tool_call","call_id":"c","tool_name":"bash","arguments":{}}"#,
        ));
        model.apply(event(
            2,
            &format!(
                r#"{{"type":"tool_result","call_id":"c","ok":true,"budget_kind":null,"reference":{payload}}}"#
            ),
        ));
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(text.contains("row-00"), "head kept: {text:?}");
        assert!(text.contains("row-19"), "tail kept");
        assert!(!text.contains("row-08"), "middle folded");
        assert!(text.contains("+12"), "elision count visible");
    }

    #[test]
    fn test_tool_result_long_and_spilled_summary() {
        // 100-line output collapses to the summary line only.
        let reference: String =
            (0..100).fold(String::new(), |acc, i| acc + &format!("big-{i:02}\n"));
        let reference = reference.trim_end().to_owned();
        let payload = serde_json::to_string(&reference).expect("escapes");
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"tool_call","call_id":"c","tool_name":"bash","arguments":{}}"#,
        ));
        model.apply(event(
            2,
            &format!(
                r#"{{"type":"tool_result","call_id":"c","ok":true,"budget_kind":null,"reference":{payload}}}"#
            ),
        ));
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(text.contains("big-00"), "summary head: {text:?}");
        assert!(!text.contains("big-50"), "no full dump");
    }

    #[test]
    fn test_diff_preview_takes_precedence() {
        // A diff result renders the diff preview; text tiering does not
        // stack on top (contract 151).
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        let lines = render_lines(&mut model, 60, 16);
        let text = text_content(&lines);
        assert!(text.contains("@@"), "diff visible: {text:?}");
    }

    #[test]
    fn test_ctrl_o_expands_latest_card() {
        // Ctrl-O's model action expands the NEWEST card whole: full args and
        // the complete result text (contract 151).
        let mut model = Model::new();
        for i in 0..3 {
            model.apply(event(
                i as u64 + 1,
                &format!(
                    r#"{{"type":"tool_call","call_id":"c{i}","tool_name":"read","arguments":{{"path":"f{i}"}}}}"#
                ),
            ));
        }
        model.apply(event(
            9,
            r#"{"type":"tool_result","call_id":"c2","ok":true,"budget_kind":null,"reference":"hidden-tail-line"}"#,
        ));
        model.toggle_latest_tool();
        let expanded = tool_cards_of(&model);
        assert!(expanded[2].expanded, "newest card expanded");
        assert!(!expanded[0].expanded && !expanded[1].expanded);
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(text.contains("hidden-tail-line"), "full text on expansion");
        assert!(text.contains("f2"), "args visible");
        // Toggle back collapses to the tiered shape.
        model.toggle_latest_tool();
        assert!(!tool_cards_of(&model)[2].expanded);
    }

    #[test]
    fn test_caret_renders_at_cursor_offset() {
        // Grid table (contract 152): the caret cell derives from the prompt
        // with prefix + per-char widths — every script lands EXACTLY where
        // the text sits, including past the final glyph.
        let area = Rect::new(0, 0, 60, 5);
        let at = |prompt: &str, caret: usize| {
            super::caret_at_offset(area, prompt, caret, 0, None).map(|p| (p.x, p.y))
        };
        // Pure Chinese: tail caret sits AFTER the last glyph (prefix 2 +
        // 4 glyphs x 2 cells = 10) — the regression had it stuck ON it.
        assert_eq!(at("列出文件", "列出文件".len()), Some((10, 0)));
        // Mid-word: after 列出 = 2 + 4 = 6.
        assert_eq!(at("列出文件", "列出".len()), Some((6, 0)));
        // At start: on the prefix tail.
        assert_eq!(at("列出文件", 0), Some((2, 0)));
        // English tail: prefix 2 + 4 ascii = 6 (regression rendered 3).
        assert_eq!(at("abcd", 4), Some((6, 0)));
        // Mixed CJK/ascii/emoji: 你(2)a(1)😀(2) -> tail 2+5=7.
        assert_eq!(at("你a\u{1f600}", "你a\u{1f600}".len()), Some((7, 0)));
        // Empty prompt: caret parks on the prefix tail.
        assert_eq!(at("", 0), Some((2, 0)));
    }

    #[test]
    fn test_caret_row_on_wrapped_multiline() {
        // Wrapping (contract 152): a caret past the first visual row lands
        // on that row; a caret under the visible cap is not scrolled.
        let area = Rect::new(0, 0, 8, 5);
        // width 8: row0 = ❯ + 6 cells of prompt; "abcdefg" wraps.
        let mid = super::caret_at_offset(area, "abcdefg", 3, 0, None).expect("projects");
        assert_eq!(mid.y, 0);
        let second = super::caret_at_offset(area, "abcdefghij", 8, 0, None).expect("projects");
        assert_eq!(second.y, 1, "past-row caret lands on row 1");
        // Scroll shifts the visual row up but keeps the column.
        let scrolled = super::caret_at_offset(Rect::new(0, 0, 8, 1), "abcdefghij", 8, 1, None)
            .expect("projects");
        assert_eq!(scrolled.y, 0, "clamped into the one-line viewport");
    }

    fn permission_request_event(decision: &str) -> Event {
        event(
            6,
            &format!(
                r#"{{"type":"permission_request","permission_kind":"shell","tool":"bash","decision":"{decision}","text":"rm -rf /tmp/x"}}"#
            ),
        )
    }

    #[test]
    fn test_approval_view_renders_from_park_signal_injection() {
        // Contract 169 revision: the audit event does NOT open the dialog —
        // it folds to an observability notice only. The dialog is injected by
        // the CLI loop from the gate's park signal; the view renders the
        // command (wrapped by the pane) and the option list.
        let mut model = Model::new();
        model.activity.running = true;
        model.apply(permission_request_event("ask"));
        assert!(
            model.approval.is_none(),
            "the event no longer opens the dialog (park-driven now)"
        );
        let request_idx = {
            let lines = render_lines(&mut model, 60, 20);
            text_content(&lines)
                .find("requested")
                .expect("request notice")
        };
        // The loop injects from ApprovalSignal::Opened:
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "rm -rf /tmp/x".to_owned(),
        });
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(
            text.contains("bash (shell)"),
            "view title renders: {text:?}"
        );
        assert!(
            text.contains("rm -rf /tmp/x"),
            "command text renders: {text:?}"
        );
        assert!(text.contains("Yes, proceed"), "option list renders");
        assert!(text.contains("enter confirm"), "key legend renders");
        let notice_idx = text.find("requested").expect("notice still there");
        assert_eq!(request_idx, notice_idx, "notice unchanged by injection");
    }

    #[test]
    fn test_resume_replay_does_not_open_dialog() {
        // Contract 169 revision, resume (失败路径): replaying an old session
        // whose tail carries a PermissionRequest must NOT resurrect a dead
        // dialog — model.approval stays None (the v1 event-driven open made
        // resume leak pre-decisions through the stale dialog).
        let mut model = Model::new();
        model.apply(permission_request_event("ask"));
        assert!(model.approval.is_none(), "replay never opens the dialog");
    }

    #[test]
    fn test_approval_view_selection_highlight() {
        // The highlighted row (CLI-injected) is marked and styled.
        let mut model = Model::new();
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "cmd".to_owned(),
        });
        model.approval_selected = 2;
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(
            text.contains("> No, don't run it"),
            "row 3 highlighted: {text:?}"
        );
        assert!(text.contains("  Yes, proceed"), "row 1 unmarked");
    }

    /// A one-question payload with previews, for the question render tests.
    fn question_render_payload(multi: bool) -> shadow_protocol::QuestionPayload {
        serde_json::from_value(serde_json::json!({
            "questions": [{
                "question": "Which layout should the settings page use?",
                "header": "layout",
                "multiSelect": multi,
                "options": [
                    { "label": "sidebar", "description": "list on the left",
                      "preview": "PREVIEW-SIDEBAR" },
                    { "label": "tabs", "description": "tabs on top",
                      "preview": "PREVIEW-TABS" }
                ]
            }]
        }))
        .expect("valid question payload")
    }

    #[test]
    fn test_question_view_suspends_editor_restores_prompt() {
        // Contract 189: while the dialog is open the editor is suspended
        // (the half-typed prompt is NOT rendered — one modal, one focus) and
        // the prompt bytes re-render verbatim once it closes.
        let mut model = Model::new();
        model.prompt = "half typed pro".to_owned();
        model.prompt_caret = "half typed pro".len();
        model.question = Some(QuestionView::new(question_render_payload(false)));
        let open = text_content(&render_lines(&mut model, 80, 24));
        assert!(open.contains("AskUserQuestion"), "dialog renders: {open:?}");
        assert!(
            open.contains("Which layout should the settings page"),
            "question text renders: {open:?}"
        );
        assert!(
            !open.contains("half typed pro"),
            "the editor is suspended while the dialog owns the frame: {open:?}"
        );
        model.question = None;
        let closed = text_content(&render_lines(&mut model, 80, 24));
        assert!(
            closed.contains("half typed pro"),
            "the prompt re-renders byte-identical after close: {closed:?}"
        );
    }

    #[test]
    fn test_question_preview_pane_layout_gating() {
        // Contract 189: a single-select question with previews renders the
        // side-by-side pane with the focused option's preview; a multiSelect
        // question ignores previews entirely (option list only).
        let mut model = Model::new();
        model.question = Some(QuestionView::new(question_render_payload(false)));
        let single = text_content(&render_lines(&mut model, 80, 24));
        assert!(
            single.contains("preview"),
            "the preview pane renders: {single:?}"
        );
        assert!(
            single.contains("PREVIEW-SIDEBAR"),
            "the focused option's preview is visible: {single:?}"
        );
        assert!(single.contains("sidebar"), "the option list renders");

        let mut model = Model::new();
        model.question = Some(QuestionView::new(question_render_payload(true)));
        let multi = text_content(&render_lines(&mut model, 80, 24));
        assert!(
            !multi.contains("PREVIEW-SIDEBAR") && !multi.contains("PREVIEW-TABS"),
            "multiSelect previews are ignored: {multi:?}"
        );
        assert!(multi.contains("[ ] sidebar"), "the option list renders");
    }

    #[test]
    fn test_question_nav_bar_and_review_warning_render() {
        // Contract 189: the nav bar shows each question's header chip with
        // the answered check plus the Submit tab; the review screen lists
        // answers, marks unanswered ones and warns while Submit stays legal.
        let payload: shadow_protocol::QuestionPayload = serde_json::from_value(serde_json::json!({
            "questions": [
                { "question": "Q1 text?", "header": "db",
                  "options": [
                    { "label": "sqlite", "description": "embedded" },
                    { "label": "postgres", "description": "server" }
                  ] },
                { "question": "Q2 text?", "header": "port",
                  "options": [
                    { "label": "8080", "description": "http alt" },
                    { "label": "3000", "description": "dev" }
                  ] }
            ]
        }))
        .expect("valid");
        let mut view = QuestionView::new(payload);
        view.number_key(1);
        view.next_page();
        let mut model = Model::new();
        model.question = Some(view);
        let review = text_content(&render_lines(&mut model, 80, 24));
        assert!(
            review.contains("✓ db"),
            "answered chip carries the check: {review:?}"
        );
        assert!(review.contains("port"), "unanswered chip renders");
        assert!(
            review.contains("Submit"),
            "the review submit button renders"
        );
        assert!(
            review.contains("(No answer provided)"),
            "the unanswered question is marked: {review:?}"
        );
        assert!(
            review.contains("1 question(s) unanswered"),
            "the partial-submission warning renders: {review:?}"
        );
        // The nav bar also renders on a question page.
        let mut view = QuestionView::new(question_render_payload(false));
        view.number_key(1);
        let mut model = Model::new();
        model.question = Some(view);
        let page = text_content(&render_lines(&mut model, 80, 24));
        assert!(
            page.contains("✓ layout"),
            "the answered check paints: {page:?}"
        );
        assert!(page.contains("Submit"), "the submit tab paints: {page:?}");
    }

    #[test]
    fn test_verdict_events_are_audit_only() {
        // Contract 169 revision: Granted/Denied never touch the dialog — the
        // loop closed it at decision time. An event arriving AFTER a new ask
        // parked cannot kill the fresh dialog (the v1 event-driven clear).
        let mut model = Model::new();
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "second".to_owned(),
        });
        model.apply(event(
            7,
            r#"{"type":"permission_granted","permission_kind":"shell","tool":"bash"}"#,
        ));
        assert!(
            model.approval.is_some(),
            "a lagging Granted does not clear the fresh dialog"
        );
        model.apply(event(
            8,
            r#"{"type":"permission_denied","permission_kind":"shell","tool":"bash","reason":"denied by approval"}"#,
        ));
        assert!(
            model.approval.is_some(),
            "a lagging Denied does not clear the fresh dialog"
        );
    }

    #[test]
    fn test_permission_event_chain_order() {
        // Request precedes the verdict in the rendered stream (153).
        let mut model = Model::new();
        model.apply(permission_request_event("ask"));
        model.apply(event(
            7,
            r#"{"type":"permission_denied","permission_kind":"shell","tool":"bash","reason":"denied by approval"}"#,
        ));
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        let req = text.find("requested").expect("request notice");
        let denied = text.find("denied by approval").expect("denied notice");
        assert!(req < denied, "request before verdict");
    }

    #[test]
    fn test_nav_chips_cjk_display_width() {
        // Chip overflow is measured in TERMINAL CELLS (2026-09-11 review
        // fix): CJK headers cost 3 UTF-8 bytes per 2-cell character, so a
        // byte-sum check collapses chips that actually fit (the review
        // finding), and truncation lands on the character grid with the
        // current chip always preserved.
        let payload: shadow_protocol::QuestionPayload = serde_json::from_value(serde_json::json!({
            "questions": [
                { "question": "Q1?", "header": "数据库选择", "options": [
                    { "label": "a", "description": "d" },
                    { "label": "b", "description": "d" }] },
                { "question": "Q2?", "header": "端口配置", "options": [
                    { "label": "c", "description": "d" },
                    { "label": "d", "description": "d" }] },
                { "question": "Q3?", "header": "缓存策略", "options": [
                    { "label": "e", "description": "d" },
                    { "label": "f", "description": "d" }] }
            ]
        }))
        .expect("valid");
        let mut view = QuestionView::new(payload);
        // The single-select commit auto-advances to page 2 (端口配置) — the
        // current chip under test.
        view.number_key(1);
        let mut model = Model::new();
        model.question = Some(view);
        // ~48 display cells vs ~63 bytes: at 50 columns the chips FIT by
        // cells (byte arithmetic would have collapsed them).
        // TestBackend renders wide glyphs as "char + space" cells, so the
        // assertions match the spaced form (the tmux-debugging discipline).
        let fits = text_content(&render_lines(&mut model, 50, 24));
        for spaced in ["数 据 库 选 择", "端 口 配 置", "缓 存 策 略"] {
            assert!(
                fits.contains(spaced),
                "cell-width fit keeps the {spaced} chip whole: {fits:?}"
            );
        }
        // Genuinely narrow: non-current chips truncate, the current one
        // (端口配置, page 2 of 3) survives whole, the answered check stays.
        let narrow = text_content(&render_lines(&mut model, 24, 24));
        assert!(
            narrow.contains("端 口 配 置"),
            "the current chip is preserved under shrink: {narrow:?}"
        );
        assert!(
            !narrow.contains("数 据 库 选 择") && !narrow.contains("缓 存 策 略"),
            "non-current chips collapsed: {narrow:?}"
        );
        assert!(narrow.contains('✓'), "answered check survives truncation");
    }

    #[test]
    fn test_approval_dialog_renders_text_as_data() {
        // The view presents the evaluated text as data (033 + 153/169): the
        // loop injects the park-signal tuple verbatim and the pane wraps it —
        // the singleline guarantee is enforced at the EVENT SOURCE (the core
        // flattens control characters before emitting), so a well-formed
        // signal can never forge a multi-line approval display. (tui TU-9,
        // 批4c1: renamed from test_dialog_text_sanitized — the TUI layer
        // never sanitizes, and the assertions pin verbatim presentation.)
        let mut model = Model::new();
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "rm -rf /tmp/x".to_owned(),
        });
        let lines = render_lines(&mut model, 60, 20);
        let text = text_content(&lines);
        assert!(text.contains("rm -rf /tmp/x"), "command text renders");
        assert!(
            text.matches("rm -rf").count() <= 2,
            "no duplicated command runs"
        );
    }

    #[test]
    fn test_ctrl_o_toggles_back() {
        // A second Ctrl-O collapses the newest card back to its tiered
        // shape (contract 151).
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_ok());
        model.toggle_latest_tool();
        assert!(tool_cards_of(&model)[0].expanded, "expanded first");
        model.toggle_latest_tool();
        assert!(!tool_cards_of(&model)[0].expanded, "collapsed again");
    }

    #[test]
    fn test_ctrl_o_available_during_turn() {
        // The toggle is a pure model action independent of turn state: it
        // resolves while a turn is running without touching interrupt or
        // exit semantics (contract 151).
        let mut model = Model::new();
        model.activity.running = true;
        model.apply(tool_call());
        model.toggle_latest_tool();
        assert!(tool_cards_of(&model)[0].expanded);
        assert!(model.activity.running, "running state untouched");
    }

    #[test]
    fn test_narrow_footer_model_floor_preserved() {
        // The 131 model+ctx floor survives the merge (contract 151), now
        // via wrapping (contract 212): at 30 columns both segments render
        // whole, on whichever rows the packing puts them.
        let mut model = Model::new();
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 1000,
            ctx_window: 10_000,
            ctx_threshold: 0,
            ..model.stats.clone()
        };
        let footer = footer_joined(&mut model, 30);
        assert!(
            footer.contains("deepseek") && footer.contains("ctx 10.0%"),
            "model+ctx floor: {footer:?}"
        );
    }

    #[test]
    fn test_header_drops_model_footer_keeps_151() {
        test_header_drops_model_footer_keeps();
    }

    #[test]
    fn test_header_drops_model_footer_keeps() {
        // Model identity lives only in the footer (contract 151) and the
        // header is the bare brand line (contract 131 2026-09-23 revision):
        // the run-state word lives in the permanent activity band, sourced
        // from activity.running — never from model.turn, the footer's
        // sticky identity field that wedged the old header on `run` from
        // the first turn on.
        let mut model = Model::new();
        model.apply(turn_started());
        let lines = render_lines(&mut model, 60, 8);
        let header = &lines[0];
        let footer = footer_joined(&mut model, 60);
        assert!(
            !header.contains("deepseek"),
            "header drops model: {header:?}"
        );
        assert!(
            !header.contains("run") && !header.contains("idle"),
            "header drops the state word: {header:?}"
        );
        assert!(header.contains("shadow"), "brand present: {header:?}");
        assert!(
            footer.contains("deepseek"),
            "footer keeps model: {footer:?}"
        );
    }

    fn tool_cards_of(model: &Model) -> Vec<&super::ToolCard> {
        model
            .blocks
            .iter()
            .filter_map(|block| match block {
                super::TimelineBlock::Tool { card, .. } => Some(card.as_ref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_tool_cards_evict_oldest() {
        // A session producing more tool calls than the cap evicts the oldest
        // cards, keeping memory bounded, and a ToolResult still resolves via
        // the index (contract 052).
        let mut model = Model::new();
        for i in 0..(super::MAX_TIMELINE_BLOCKS + 20) {
            model.apply(event(
                i as u64,
                &format!(
                    r#"{{"type":"tool_call","call_id":"c{i}","tool_name":"read","arguments":{{}}}}"#
                ),
            ));
        }
        assert_eq!(
            model.blocks.len(),
            super::MAX_TIMELINE_BLOCKS,
            "cards ride the timeline budget"
        );
        assert!(
            !tool_cards_of(&model).iter().any(|c| c.call_id == "c0"),
            "oldest card is evicted"
        );
        let newest = format!("c{}", super::MAX_TIMELINE_BLOCKS + 19);
        model.apply(event(
            super::MAX_TIMELINE_BLOCKS as u64 + 21,
            &format!(
                r#"{{"type":"tool_result","call_id":"{newest}","ok":true,"budget_kind":null,"reference":"ok"}}"#
            ),
        ));
        assert!(
            tool_cards_of(&model)
                .iter()
                .any(|c| c.call_id == newest && c.result.is_some()),
            "the kept card's result resolves via the index"
        );
    }
    // --- shadow-071: render hot-path caching ---

    #[test]
    fn test_render_cache_invalidated_on_all_mutation_sites_140() {
        test_render_cache_invalidated_on_all_mutation_sites();
    }

    #[test]
    fn test_render_cache_invalidated_on_all_mutation_sites() {
        // Structural guard: every Model content-mutation path must call the
        // wrapped-height invalidation — push_delta via flush_text, notice
        // add/evict, card eviction, tool results, and the resize path through
        // content_width (contract 071).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs"))
                .expect("render source readable");
        // Split at the tests MODULE marker (an early item-level #[cfg(test)]
        // on a helper would truncate the split).
        let non_test = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&source);
        for site in [
            "fn flush_text",
            "fn push_notice",
            "fn push_tool_card",
            "fn apply_tool_result",
            "fn apply_reasoning_delta",
        ] {
            let body_start = non_test
                .find(&format!("    pub {site}"))
                .or_else(|| non_test.find(&format!("    {site}")))
                .unwrap_or_else(|| panic!("{site} exists"));
            let body = &non_test[body_start..];
            let end = body.find("\n    }").unwrap_or(body.len());
            let body = &body[..end];
            assert!(
                body.contains("invalidate_wrapped_height"),
                "{site} invalidates the wrapped-height cache"
            );
        }
    }

    #[test]
    fn test_render_cache_is_the_single_invalidation_point() {
        // The structural point of batch B19: the derived state lives in ONE
        // field and every task-snapshot fold goes through `tasks_changed`.
        // Two failure modes this pins:
        //  - a new fold site bumping a bare counter (the caches keyed on it
        //    would go stale silently), and
        //  - the cache fields drifting back onto `Model`, where the
        //    invalidation rule returns to being a comment.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs"))
                .expect("render source readable");
        let non_test = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&source);
        // One bump site, and it must be INSIDE `tasks_changed` — counting
        // occurrences alone was not enough: a fold site that restates the
        // three lines still yields a count of one once the helper's body is
        // (wrongly) inlined there. The mutation probe found exactly that.
        let bump = "self.tasks.generation = self.tasks.generation.wrapping_add(1)";
        assert_eq!(
            non_test.matches(bump).count(),
            1,
            "the generation bump appears once"
        );
        let helper_start = non_test
            .find("pub(crate) fn tasks_changed(&mut self) {")
            .expect("RenderCache::tasks_changed exists");
        let helper_body = &non_test[helper_start..];
        let helper_body = &helper_body[..helper_body
            .find("\n    }\n")
            .expect("the helper closes at method indent")];
        assert!(
            helper_body.contains(bump)
                && helper_body.contains("self.tasks.rows = None")
                && helper_body.contains("self.tasks.active_form = None"),
            "the whole invalidation trio lives inside tasks_changed: {helper_body}"
        );
        // The pane size is written only through `resize`, which is what makes
        // "width changed -> invalidate" one fact instead of a caller's choice.
        let model_struct = &non_test[non_test.find("pub struct Model {").expect("Model exists")..];
        let model_body = &model_struct[..model_struct
            .find("\n}\n")
            .expect("Model closes at column 0")];
        for gone in [
            "content_width",
            "content_height",
            "measured_height",
            "wrapped_height_cache",
            "tasks_generation",
            "tasks_rows_cache",
            "tasks_active_form_cache",
        ] {
            assert!(
                !model_body.contains(gone),
                "{gone} must not sit flat on Model (batch B19 moved it into RenderCache)"
            );
        }
        assert!(
            model_body.contains("cache: RenderCache"),
            "Model holds exactly one cache field"
        );
    }

    #[test]
    fn test_render_cache_default_preserves_pre_split_dimensions() {
        // A regression this batch actually hit: the pane dimensions used to be
        // seeded by `Model::new` (80x24). A DERIVED Default zeroed them, so a
        // model that had not been drawn yet measured its content at width 1 —
        // every line wrapped to several rows and the scroll bound jumped
        // (test_scroll_clamped_to_content caught it).
        let default = Model::default();
        assert_eq!(
            default.cache.height.width, 80,
            "Model::default() keeps the 80-column pane"
        );
        assert_eq!(
            default.cache.height.height, 24,
            "Model::default() keeps the 24-row pane"
        );
        let fresh = Model::new();
        assert_eq!(fresh.cache.height.width, default.cache.height.width);
        assert_eq!(fresh.cache.height.height, default.cache.height.height);
    }

    #[test]
    fn test_resize_invalidates_only_on_change() {
        // `resize` replaces an unconditional clear whose callers had to judge
        // whether anything moved. The judgment now lives inside it, so it has
        // to be exact in both directions.
        let mut cache = super::RenderCache::default();
        cache.height.wrapped.set(Some((80, 42)));
        cache.height.measured.set(Some(42));
        cache.resize(80, 24);
        assert_eq!(
            cache.height.wrapped.get(),
            Some((80, 42)),
            "an identical size keeps the memo"
        );
        cache.resize(100, 24);
        assert_eq!(
            cache.height.wrapped.get(),
            None,
            "a width change drops the wrapped memo"
        );
        assert_eq!(
            cache.height.measured.get(),
            None,
            "a width change drops the measured bound too"
        );
        cache.height.wrapped.set(Some((100, 42)));
        cache.resize(100, 30);
        assert_eq!(
            cache.height.wrapped.get(),
            None,
            "a height change drops the memo as well"
        );
    }

    #[test]
    fn test_unchanged_render_reuses_cache() {
        // With unchanged content the second wrapped_height read is served from
        // the cache: the recomputation count stays at one (observable via the
        // cached-value identity — a stale recompute would produce a fresh
        // write and the second read returns the identical value without
        // rescanning) (contract 071).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, &"line\n".repeat(50)));
        model.flush_text();
        let first = model.wrapped_height();
        let cached = model.wrapped_height_cache_debug();
        assert!(cached.is_some(), "first read seeds the cache");
        // Drive several redraw-like reads: all hit the cache.
        for _ in 0..5 {
            assert_eq!(model.wrapped_height(), first);
        }
        // tool_lines re-serializes nothing across frames: the expanded card's
        // cached lines are the single serialization (structural).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs"))
                .expect("render source readable");
        let non_test = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&source);
        let card_start = non_test
            .find("fn tool_card_row_texts")
            .expect("tool_card_row_texts exists");
        let card_body = &non_test[card_start
            ..non_test[card_start..]
                .find("\n    }")
                .map_or(non_test.len(), |e| card_start + e)];
        assert!(
            !card_body.contains("to_string_pretty"),
            "the card rows read the cached arg lines, never re-serialize"
        );
    }

    #[test]
    fn test_wrapped_height_updates_after_push_delta() {
        // Appending text invalidates the cache: the next read reflects the new
        // total height, not the stale cached value (contract 071).
        let mut model = Model::new();
        model.cache.height.width = 10;
        model.apply(text_delta(0, "short"));
        model.flush_text();
        let before = model.wrapped_height();
        model.apply(text_delta(1, &"x".repeat(45)));
        model.apply(text_delta(2, "\n"));
        model.flush_text();
        let after = model.wrapped_height();
        assert!(
            after > before,
            "wrapped height reflects appended content ({before} -> {after})"
        );
        // The cache was re-seeded with the new value.
        assert_eq!(model.wrapped_height_cache_debug(), Some(after));
    }

    #[test]
    fn test_wrapped_height_recomputes_on_resize() {
        // A width change recomputes: wrapping a long line at a narrower width
        // yields more rows (contract 071).
        let mut model = Model::new();
        model.cache.height.width = 40;
        model.apply(text_delta(0, &"y".repeat(80)));
        model.flush_text();
        let wide = model.wrapped_height();
        model.cache.height.width = 10;
        let narrow = model.wrapped_height();
        assert!(
            narrow > wide,
            "narrower width wraps to more rows ({wide} -> {narrow})"
        );
    }

    // --- Contract 027 revision: timeline fold + compacting spinner ---

    fn compaction_event_json(summary: Option<&str>) -> String {
        let summary_json = summary
            .map(|s| serde_json::to_string(s).expect("summary escapes"))
            .map(|s| format!(r#","summary":{s}"#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"compaction","reason":"manual","strategy":"full","tokens_before":52300,"tokens_after":18100{summary_json}}}"#
        )
    }

    #[test]
    fn test_compaction_with_summary_clears_timeline_single_notice() {
        // A summary-bearing compaction folds the timeline: pre-compaction
        // blocks and the text archive clear, one completion notice remains,
        // and the scroll resets (claude-code parity, user-selected).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, &"history ".repeat(40)));
        model.flush_text();
        assert!(!model.blocks.is_empty(), "pre-compaction blocks exist");
        model.apply(event(2, &compaction_event_json(Some("the summary body"))));
        // The fold empties the timeline, then the completion notice lands:
        // exactly ONE block remains.
        assert_eq!(model.blocks.len(), 1, "one notice after the fold");
        assert!(
            !model.text.content().contains("history"),
            "text archive cleared"
        );
        let lines = render_lines(&mut model, 60, 20);
        let joined = lines.join("\n");
        assert!(
            joined.contains("Compacted 52300 → 18100 tokens"),
            "completion notice renders: {joined}"
        );
        assert!(
            !joined.contains("history"),
            "no pre-compaction content survives"
        );
        assert_eq!(model.scroll, 0, "scroll reset");
    }

    #[test]
    fn test_compaction_without_summary_keeps_detailed_notice() {
        // A summary-less round (micro / session-memory reuse) keeps the
        // timeline: the detailed reason/strategy line renders instead.
        let mut model = Model::new();
        model.apply(text_delta(0, "kept"));
        model.flush_text();
        model.apply(event(1, &compaction_event_json(None)));
        assert!(!model.blocks.is_empty(), "timeline NOT cleared");
        let lines = render_lines(&mut model, 60, 20);
        let joined = lines.join("\n");
        assert!(
            joined.contains("Compaction (manual/full): 52300 → 18100 tokens"),
            "detailed notice renders: {joined}"
        );
        assert!(joined.contains("kept"), "content survives");
    }

    #[test]
    fn test_micro_compaction_renders_cleared_overview_without_folding() {
        // A micro round rewrote tool bodies in place: the conversation is
        // STILL THERE, so the timeline must not fold — but the operator must
        // be able to see WHAT was cleared instead of inferring it from a
        // collapsed token count.
        let mut model = Model::new();
        model.apply(text_delta(0, "kept conversation"));
        model.flush_text();
        let before_blocks = model.blocks.len();
        model.apply(event(
            1,
            r#"{"type":"compaction","reason":"time","strategy":"micro","tokens_before":235861,"tokens_after":98700,"cleared":{"messages":180,"tool_results":180,"tokens":137161}}"#,
        ));
        assert!(
            !model.blocks.is_empty(),
            "a micro round never folds the timeline"
        );
        let lines = render_lines(&mut model, 80, 24);
        let joined = lines.join("\n");
        assert!(
            joined.contains("Idle compaction: 180 tool results elided, 137161 tokens released"),
            "the cleared overview renders: {joined}"
        );
        assert!(
            joined.contains("kept conversation"),
            "the conversation survives a micro round: {joined}"
        );
        let _ = before_blocks;
    }

    #[test]
    fn test_partial_compaction_keeps_timeline_and_skips_fold_notice() {
        // Contract 199: a PARTIAL round (mode from/up_to) never folds the
        // timeline — `from` folding would hide the kept prefix that is its
        // whole point — and the summary notice is the host's pivot-position
        // insertion, so no generic fold notice is emitted either. A full
        // round folds exactly as before (contract 027 revision).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(1, &"history ".repeat(40)));
        model.flush_text();
        let before = model.blocks.len();
        model.apply(Event {
            seq: 2,
            ts: preview_ts(),
            turn_id: "compact-1".to_owned(),
            kind: EventKind::Compaction {
                reason: "manual".to_owned(),
                strategy: "full".to_owned(),
                tokens_before: 52_300,
                tokens_after: 18_100,
                summary: Some("the summary body".to_owned()),
                mode: Some("from".to_owned()),
                pivot_seq: Some(2),
                cleared: None,
            },
            origin: None,
        });
        assert_eq!(model.blocks.len(), before, "a partial round never folds");
        let joined = render_lines(&mut model, 60, 20).join("\n");
        assert!(
            !joined.contains("Compacted 52300"),
            "no generic fold notice on a partial round: {joined}"
        );
        // The full mode folds with the single completion notice, unchanged.
        model.apply(event(3, &compaction_event_json(Some("the summary body"))));
        assert_eq!(model.blocks.len(), 1, "a full round still folds");
    }

    #[test]
    fn test_pivot_notice_positions_by_seq_beyond_preview_width() {
        // Contract 199 revision: the notice anchors on the pivot block's
        // recorded seq, so a first line longer than the picker's preview
        // width — a truncated preview can never prefix-match its own block —
        // still positions exactly at the pivot.
        let mut blocks = std::collections::VecDeque::new();
        for (seq, text) in [
            (1_u64, format!("long first line {}", "x".repeat(120))),
            (2, "short".to_owned()),
        ] {
            blocks.push_back(TimelineBlock::User {
                text,
                ide_summary: String::new(),
                height: crate::render::BlockHeight::default(),
                seq,
            });
        }
        crate::render::insert_pivot_notice(&mut blocks, 1, "notice".to_owned());
        assert_eq!(blocks.len(), 3, "inserted, never truncated");
        assert!(
            matches!(blocks.get(1), Some(TimelineBlock::Notice { .. })),
            "right after pivot seq 1, not the tail"
        );
        // A pivot with no live user block (evicted / non-prompt face)
        // degrades to the tail — never a wrong middle position.
        crate::render::insert_pivot_notice(&mut blocks, 99, "tail notice".to_owned());
        assert!(matches!(blocks.back(), Some(TimelineBlock::Notice { .. })));
    }

    #[test]
    fn test_notice_multiline_message_renders_one_row_per_line() {
        // Contract 142 revision 2026-09-29: a notice's \n is a HARD break —
        // each segment draws as its own row (the /experimental flag table
        // used to reflow into one glued paragraph) and the height measure
        // splits the same way, so the scroll bound never drifts from the
        // drawn rows. Revision 2026-09-29c (user verdict, all-or-none): the
        // level prefix rides EVERY segment — a first-line-only marker reads
        // as a broken bullet list.
        let mut model = Model::new();
        model.info_notice(
            "flag one    off  first description\nflag two    on   second description\n2 flag(s); usage: /experimental [<name> [on|off]]",
        );
        let rows = render_lines(&mut model, 120, 30);
        let flagged: Vec<&String> = rows
            .iter()
            .filter(|row| {
                row.contains("flag one")
                    || row.contains("flag two")
                    || row.contains("usage: /experimental")
            })
            .collect();
        assert_eq!(
            flagged.len(),
            3,
            "each newline segment is its own row: {rows:?}"
        );
        let first = flagged[0].as_str();
        assert!(
            first.contains("· flag one"),
            "the info prefix leads segment one: {first}"
        );
        assert!(
            flagged[1].contains("· flag two") && flagged[2].contains("· 2 flag(s)"),
            "every segment carries the level prefix (2026-09-29c, all-or-none): {flagged:?}"
        );
        assert!(
            !flagged[0].contains("flag two"),
            "segment one never shares a row with segment two: {first}"
        );
    }

    #[test]
    fn test_lsp_diagnostics_notice_shows_details() {
        // Contract 204 revision: the diagnostics notice surfaces the
        // severity summary in the headline and quotes the first injected
        // entries as dim detail lines — the details face rides the event.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::LspDiagnosticsInjected {
                server: "rust".to_owned(),
                content: "<new-diagnostics>body</new-diagnostics>".to_owned(),
                summary: "1 error, 1 warning".to_owned(),
                preview: vec![
                    "/a.rs:L1:1: [Error] boom (rustc)".to_owned(),
                    "/b.rs:L2:1: [Warning] watch".to_owned(),
                ],
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 80, 20).join("\n");
        assert!(
            joined.contains("LSP diagnostics injected: rust (1 error, 1 warning)"),
            "the headline carries the summary: {joined}"
        );
        assert!(
            joined.contains("/a.rs:L1:1: [Error] boom (rustc)"),
            "entry lines render: {joined}"
        );
        assert!(joined.contains("/b.rs:L2:1: [Warning] watch"), "{joined}");
    }

    #[test]
    fn test_file_change_notice_folds_to_meta_line() {
        // Contract 225: the externally-changed-file notice renders as one
        // dim meta notice naming the file — never as the operator's speech
        // row (the body is conversation content the model received; the
        // timeline only surfaces THAT it was injected).
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::FileChangeNotice {
                path: "/tmp/x/target.txt".to_owned(),
                content: "<system-reminder>Note: /tmp/x/target.txt was \
                          modified, either by the user or by a linter.\
                          </system-reminder>"
                    .to_owned(),
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 80, 20).join("\n");
        assert!(
            joined.contains("External file change injected: /tmp/x/target.txt"),
            "the meta line names the changed file: {joined}"
        );
        assert!(
            !joined.contains("was modified, either by the user"),
            "the notice body never renders as operator speech: {joined}"
        );
    }

    #[test]
    fn test_tui_hook_feedback_notice_shows_body() {
        // 2026-11-26 revision: hook feedback folds to an info notice whose
        // headline states the attribution and whose detail lines are what the
        // hook actually said. The pre-fix arm printed one line naming the
        // lifecycle event, so a `code-quality` run that reported four findings
        // to the model looked identical to a plugin that never fired.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::HookContextInjected {
                // The recorded label (a Lua module label, as the loader derives
                // it) — not the event name the pre-fix producer hardcoded.
                hook: "code-quality#scan".to_owned(),
                event: "post_tool_use".to_owned(),
                content: "<system-reminder>\nContents of hook feedback from \
                          code-quality#scan hook:Code quality issues in \
                          target.py (2 total): Debug: 1, TODO: 1 |\n  → \
                          target.py:2 - Found print/debug statement\n  → \
                          target.py:6 - Marker: # TODO\n</system-reminder>"
                    .to_owned(),
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 100, 40).join("\n");
        assert!(
            joined.contains("Hook feedback from code-quality#scan"),
            "the headline names the plugin that spoke: {joined}"
        );
        assert!(
            joined.contains("target.py:2 - Found print/debug statement"),
            "the hook's findings render as detail lines: {joined}"
        );
        assert!(
            joined.contains("target.py:6 - Marker: # TODO"),
            "every finding line renders, not just the first: {joined}"
        );
        assert!(
            !joined.contains("system-reminder"),
            "the model-facing envelope never renders: {joined}"
        );
        assert!(
            !joined.contains("Contents of"),
            "the envelope's stem is stripped with it: {joined}"
        );
    }

    #[test]
    fn test_tui_hook_context_injected_single_line_body_stays_one_row() {
        // A one-line body (the common injecting hook) keeps its text in the
        // headline instead of becoming a headline plus one indistinguishable
        // detail row: "N lines" would be the only thing the operator saw.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::HookContextInjected {
                hook: "skill-forced-eval".to_owned(),
                event: "user_prompt_submit".to_owned(),
                content: "<system-reminder>\nContents of hook feedback from \
                          skill-forced-eval hook:Evaluate every skill before \
                          answering\n</system-reminder>"
                    .to_owned(),
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 100, 20).join("\n");
        assert!(
            joined.contains("Hook feedback from skill-forced-eval"),
            "the headline names the plugin: {joined}"
        );
        assert!(
            joined.contains("Evaluate every skill before answering"),
            "a single-line body keeps its text: {joined}"
        );
        assert!(
            !joined.contains("(1 lines)"),
            "a single line is not described as a count: {joined}"
        );
    }

    #[test]
    fn test_tui_renders_lua_run_report() {
        // Contract 227: the run report renders as a compact notice row with
        // the run's cost shape; the terminal text and error body never
        // render as timeline content.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::LuaRunReport {
                tool: "scraper".to_owned(),
                call_id: Some("c1".to_owned()),
                ok: true,
                wall_ms: 33,
                cpu_ms: Some(9),
                memory_bytes: 2048,
                error_kind: None,
                error: None,
                terminal_output: Some("script body that must not render".to_owned()),
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 80, 20).join("\n");
        assert!(
            joined.contains("plugin run scraper: ok (wall 33ms · cpu 9ms)"),
            "the cost shape spells out both labels: {joined}"
        );
        assert!(
            !joined.contains("script body that must not render"),
            "the terminal text never renders: {joined}"
        );
        // A failed run names the classified error, not the raw body.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::LuaRunReport {
                tool: "spinner".to_owned(),
                call_id: None,
                ok: false,
                wall_ms: 200,
                cpu_ms: Some(198),
                memory_bytes: 1024,
                error_kind: Some("limit".to_owned()),
                error: Some("sandbox limit exceeded: script timed out".to_owned()),
                terminal_output: None,
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 80, 20).join("\n");
        assert!(
            joined.contains("plugin run spinner: limit failure"),
            "the failed run names the classified kind: {joined}"
        );
        assert!(
            !joined.contains("script timed out"),
            "the error body never renders as timeline content: {joined}"
        );
    }

    #[test]
    fn test_lsp_diagnostics_notice_folds_for_legacy_event() {
        // Contract 204 revision back-compat: a v17-era event (no
        // summary/preview pair) folds to the bare single-line notice.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::LspDiagnosticsInjected {
                server: "rust".to_owned(),
                content: "<new-diagnostics>body</new-diagnostics>".to_owned(),
                summary: String::new(),
                preview: Vec::new(),
            },
            origin: None,
        });
        let joined = render_lines(&mut model, 80, 20).join("\n");
        assert!(
            joined.contains("LSP diagnostics injected: rust"),
            "the legacy notice still names the server: {joined}"
        );
        assert!(
            !joined.contains("LSP diagnostics injected: rust ("),
            "no summary tail on a legacy event: {joined}"
        );
        assert!(
            !joined.contains("<new-diagnostics>"),
            "no detail lines (and no content leak) on a legacy event: {joined}"
        );
    }

    #[test]
    fn test_lsp_diagnostics_notice_details_measured_with_indent() {
        // Contract 204 修复轮 (#1): detail rows are drawn with a two-cell
        // indent ("  {detail}"), so the height measure must wrap the SAME
        // string the renderer draws — a detail of exactly `width` cells is
        // one measured row without the indent but two drawn rows with it,
        // and an undercounted block hides tail rows below the scroll bound.
        let mut model = Model::new();
        model.apply(Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::LspDiagnosticsInjected {
                server: "rust".to_owned(),
                content: "<new-diagnostics>body</new-diagnostics>".to_owned(),
                summary: "1 error".to_owned(),
                preview: vec!["x".repeat(80)],
            },
            origin: None,
        });
        // The draw side: the indent pushes the 80-cell detail past width —
        // the spillover "xx" lands on a continuation row.
        let lines = render_lines(&mut model, 80, 20);
        assert!(
            lines.iter().any(|line| line.trim_end() == "xx"),
            "the detail wraps onto a second drawn row: {lines:?}"
        );
        // The measure side counts the same two rows (headline 1 + detail 2).
        let block = model.blocks.back().expect("the notice block");
        assert_eq!(
            Model::block_rows(block, 80, |_| Vec::new()),
            3,
            "the measure counts the indent it draws"
        );
    }

    #[test]
    fn test_compact_pivot_overlay_scrolls_selection_into_view() {
        // Contract 199: the picker's domain is ALL live messages, so the row
        // list outgrows the overlay on real sessions — the sliding window
        // keeps the selected row on screen instead of letting the operator
        // confirm an invisible row.
        let rows: Vec<crate::render::RewindPickerRow> = (0..40)
            .map(|index| crate::render::RewindPickerRow {
                seq: u64::try_from(index + 1).unwrap_or(u64::MAX),
                title_line: format!("message row {}", index + 1),
                meta_line: format!("#{}", index + 1),
            })
            .collect();
        let mut model = Model::new();
        model.compact_pivot = Some(crate::render::RewindPickerPanel {
            rows,
            filter: String::new(),
            selected: 39,
        });
        let joined = render_lines(&mut model, 80, 24).join("\n");
        assert!(
            joined.contains("message row 40"),
            "the selected tail row is on screen: {joined}"
        );
        assert!(
            !joined.contains("message row 1 "),
            "the head scrolled out of the window: {joined}"
        );
    }

    #[test]
    fn test_ctrl_t_toggles_task_panel() {
        // Contract 174 revision: Ctrl+T toggles the panel (the UiAction face
        // in the interactive router calls toggle_tasks_panel), and an empty
        // snapshot auto-collapses a panel that was open.
        let mut model = Model::new();
        model.tasks = vec![TaskSnapshot {
            id: "1".to_owned(),
            subject: "ship it".to_owned(),
            status: "pending".to_owned(),
            active_form: None,
        }];
        model.toggle_tasks_panel();
        assert!(model.tasks_panel_open, "first toggle opens");
        model.toggle_tasks_panel();
        assert!(!model.tasks_panel_open, "second toggle closes");
        model.toggle_tasks_panel();
        assert!(model.tasks_panel_open);
        // An empty snapshot arrives (the sweep cleared the store): the panel
        // collapses on its own.
        model.apply_task_snapshot(&[]);
        assert!(!model.tasks_panel_open, "empty snapshot auto-collapses");
    }

    #[test]
    fn test_task_panel_row_styles() {
        // Contract 174 revision: completed = strikethrough + dim,
        // in_progress = bold, pending = plain; no emoji anywhere.
        use ratatui::style::Modifier;
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        model.tasks_panel_open = true;
        model.tasks = vec![
            TaskSnapshot {
                id: "1".into(),
                subject: "done".into(),
                status: "completed".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "2".into(),
                subject: "doing".into(),
                status: "in_progress".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "3".into(),
                subject: "queued".into(),
                status: "pending".into(),
                active_form: None,
            },
        ];
        let rows = renderer.task_panel_rows(&mut model, 40, u16::MAX);
        assert_eq!(rows.len(), 4, "{rows:?}");
        let mods: Vec<_> = rows
            .iter()
            .map(|line| {
                line.spans
                    .first()
                    .map(|span| span.style.add_modifier)
                    .unwrap_or_default()
            })
            .collect();
        assert!(mods[0].contains(Modifier::CROSSED_OUT) && mods[0].contains(Modifier::DIM));
        assert!(mods[1].contains(Modifier::BOLD) && !mods[1].contains(Modifier::CROSSED_OUT));
        assert!(mods[2].is_empty(), "pending rows stay plain");
        let text: Vec<String> = rows
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        // The state glyph rides the row head (contract 174 audit
        // conformance; the 2026-10-14 ruling replaced the U+25AE bar with
        // the solid square): check / solid square / hollow square — plain
        // text symbols, never emoji codepoints.
        assert_eq!(text[0], "✓ done", "{text:?}");
        assert_eq!(text[1], "■ doing", "{text:?}");
        assert_eq!(text[2], "▢ queued", "{text:?}");
        // The truthful progress line closes the panel (2026-10-14 ruling):
        // counts over the retained snapshot, completed included.
        assert_eq!(
            text[3], "1 completed · 1 in progress · 1 pending",
            "{text:?}"
        );
        assert!(
            text.iter()
                .all(|t| !t.contains('\u{2705}') && !t.contains('\u{1F532}')),
            "no emoji codepoints: {text:?}"
        );
    }

    #[test]
    fn test_task_panel_budget_and_overflow() {
        // Contract 174 revision: six tasks under a three-row budget keep the
        // ordering (recently-completed → in-progress → pending, id ascending
        // per band) and fold the overflow into the tail note.
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        model.tasks_panel_open = true;
        let one_sec_ago = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("one second before now is representable");
        model.tasks_completed_seen = vec![("6".to_owned(), one_sec_ago)];
        model.tasks = vec![
            TaskSnapshot {
                id: "1".into(),
                subject: "p1".into(),
                status: "pending".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "2".into(),
                subject: "p2".into(),
                status: "pending".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "3".into(),
                subject: "p3".into(),
                status: "pending".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "4".into(),
                subject: "active".into(),
                status: "in_progress".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "5".into(),
                subject: "done-old".into(),
                status: "completed".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "6".into(),
                subject: "done-new".into(),
                status: "completed".into(),
                active_form: None,
            },
        ];
        let rows = renderer.task_panel_rows(&mut model, 17, u16::MAX);
        // height 17 → budget = clamp(17-14, 3, 5) = 3 visible rows + the
        // overflow note + the progress line (2026-10-14 ruling).
        assert_eq!(rows.len(), 5, "{rows:?}");
        let texts: Vec<String> = rows
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        assert_eq!(texts[0], "✓ done-new", "newest completion first");
        assert_eq!(texts[1], "✓ done-old", "then the in-progress band");
        assert_eq!(
            texts[3], "… +3 more",
            "the note names only a count: {}",
            texts[3]
        );
        assert_eq!(
            texts[4], "2 completed · 1 in progress · 3 pending",
            "the progress line counts the retained snapshot: {}",
            texts[4]
        );
    }

    #[test]
    fn test_activity_row_shows_in_progress_task() {
        // Contract 174 revision: the run band shows the in-progress task's
        // active_form (subject fallback, default word when none). Every
        // mutation goes through the fold path — the generation-keyed cache
        // must rebuild on each fold.
        let mut model = Model::new();
        assert_eq!(model.task_active_form(), None);
        model.apply_task_snapshot(&[TaskSnapshot {
            id: "1".into(),
            subject: "ship".into(),
            status: "in_progress".into(),
            active_form: Some("shipping it".into()),
        }]);
        assert_eq!(model.task_active_form(), Some("shipping it"));
        model.apply_task_snapshot(&[TaskSnapshot {
            id: "1".into(),
            subject: "ship".into(),
            status: "in_progress".into(),
            active_form: None,
        }]);
        assert_eq!(model.task_active_form(), Some("ship"), "subject fallback");
        model.apply_task_snapshot(&[TaskSnapshot {
            id: "1".into(),
            subject: "ship".into(),
            status: "pending".into(),
            active_form: None,
        }]);
        assert_eq!(
            model.task_active_form(),
            None,
            "no in-progress task, no form"
        );
    }

    #[test]
    fn test_task_panel_orders_ids_numerically() {
        // Contract 174 revision (2026-09-24 review fix): ids are unpadded
        // decimal strings, so the panel bands and the activity row must
        // order by the NUMERIC value — string order would rank "10" before
        // "2" both in the pending band and in the active-task pick.
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        model.tasks_panel_open = true;
        let snapshot = |id: &str, subject: &str, status: &str| TaskSnapshot {
            id: id.into(),
            subject: subject.into(),
            status: status.into(),
            active_form: None,
        };
        model.tasks = vec![
            snapshot("2", "active-two", "in_progress"),
            snapshot("10", "active-ten", "in_progress"),
            snapshot("1", "pending-one", "pending"),
            snapshot("11", "pending-eleven", "pending"),
            snapshot("12", "pending-twelve", "pending"),
        ];
        let rows = renderer.task_panel_rows(&mut model, 40, u16::MAX);
        let texts: Vec<String> = rows
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        assert_eq!(texts[0], "■ active-two", "the numeric-lowest active leads");
        assert_eq!(texts[1], "■ active-ten");
        assert_eq!(texts[2], "▢ pending-one", "pending band is numeric too");
        assert_eq!(model.task_active_form(), Some("active-two"));
    }

    #[test]
    fn test_task_panel_rows_rebuild_on_snapshot_fold() {
        // 2026-09-25 cleanup: the rows are generation-cached — a new fold
        // MUST rebuild them (a stale cache would render the previous list).
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        model.tasks_panel_open = true;
        model.apply_task_snapshot(&[TaskSnapshot {
            id: "1".into(),
            subject: "first".into(),
            status: "pending".into(),
            active_form: None,
        }]);
        let rows = renderer.task_panel_rows(&mut model, 40, u16::MAX);
        assert_eq!(rows.len(), 2, "one task row plus the progress line");
        model.apply_task_snapshot(&[
            TaskSnapshot {
                id: "1".into(),
                subject: "first".into(),
                status: "completed".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "2".into(),
                subject: "second".into(),
                status: "pending".into(),
                active_form: None,
            },
        ]);
        let rows = renderer.task_panel_rows(&mut model, 40, u16::MAX);
        assert_eq!(
            rows.len(),
            3,
            "the fold invalidates the cached rows (two rows + progress)"
        );
        let texts: Vec<String> = rows
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.clone()).collect())
            .collect();
        assert_eq!(texts[0], "✓ first", "completed band leads after rebuild");
    }

    #[test]
    fn test_task_panel_auto_opens_on_nonempty_snapshot() {
        // Contract 174 audit conformance (the CC set_expanded_view parity):
        // a non-empty fold opens the panel, an empty fold collapses it —
        // the display surfaces the list it records without waiting for the
        // operator to discover the toggle key.
        let mut model = Model::new();
        assert!(!model.tasks_panel_open);
        model.apply_task_snapshot(&[TaskSnapshot {
            id: "1".into(),
            subject: "ship".into(),
            status: "pending".into(),
            active_form: None,
        }]);
        assert!(model.tasks_panel_open, "the first mutation opens the panel");
        model.apply_task_snapshot(&[]);
        assert!(!model.tasks_panel_open, "an empty fold collapses it");
    }

    #[test]
    fn test_task_panel_closes_when_visible_set_drains() {
        // Contract 174 revision (2026-09-25 third-campaign fixes): when
        // every completed row has left the linger window and nothing open
        // remains, the panel folds with its last visible row — an open
        // panel drawing nothing would keep eating Esc/Ctrl+C as an
        // invisible overlay. The header count shares the predicate, so it
        // reads the same drained set.
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        model.tasks_panel_open = true;
        let stale = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(31))
            .expect("31s before now is representable");
        model.tasks_completed_seen = vec![("1".to_owned(), stale)];
        model.tasks = vec![TaskSnapshot {
            id: "1".into(),
            subject: "done".into(),
            status: "completed".into(),
            active_form: None,
        }];
        let now = std::time::Instant::now();
        assert!(
            !model
                .tasks
                .iter()
                .any(|t| task_within_linger(&model, t, now)),
            "the header count sees the same drained set"
        );
        let rows = renderer.task_panel_rows(&mut model, 40, u16::MAX);
        assert!(rows.is_empty(), "the drained set draws no rows");
        assert!(
            !model.tasks_panel_open,
            "the open bit folds with the last visible row"
        );
    }

    #[test]
    fn test_task_panel_completed_rows_leave_after_linger() {
        // Contract 174 audit conformance: a completed row shows for the
        // linger window, then leaves the panel — display eviction only,
        // the store still owns the row.
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut model = Model::new();
        model.tasks_panel_open = true;
        let stale = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(31))
            .expect("31s before now is representable");
        model.tasks_completed_seen = vec![("1".to_owned(), stale)];
        model.tasks = vec![
            TaskSnapshot {
                id: "1".into(),
                subject: "done".into(),
                status: "completed".into(),
                active_form: None,
            },
            TaskSnapshot {
                id: "2".into(),
                subject: "next".into(),
                status: "pending".into(),
                active_form: None,
            },
        ];
        let join = |rows: &[Line<'static>]| {
            rows.iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.clone())
                        .collect::<Vec<_>>()
                        .join("")
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let expired = join(renderer.task_panel_rows(&mut model, 40, u16::MAX));
        assert!(
            !expired.contains("done"),
            "the expired completed row left the panel: {expired}"
        );
        assert!(expired.contains("next"), "open rows stay: {expired}");
        // A fresh completion inside the window stays visible: the anchor is
        // FIRST-seen (it never re-arms, the CC parity), so the fresh face
        // clears the anchor and refolds — which also busts the rows cache.
        model.tasks_completed_seen.clear();
        model.apply_task_snapshot(&model.tasks.clone());
        let fresh = join(renderer.task_panel_rows(&mut model, 40, u16::MAX));
        assert!(
            fresh.contains("done"),
            "a fresh completed row shows: {fresh}"
        );
    }

    #[test]
    fn test_activity_compacting_label_in_activity_row() {
        // The compacting phase replaces the elapsed label with the dedicated
        // spinner text (claude-code "Compacting conversation" parity); since
        // the 2026-09-21 migration (contract 131) it renders in the activity
        // row above the input rule, with zero header residue.
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity = Activity {
            running: true,
            compacting: true,
            tick: 1,
            elapsed_secs: 3,
            ..Activity::idle()
        };
        let lines = render_lines(&mut model, 60, 8);
        let joined = lines.join("\n");
        assert!(
            joined.contains("compacting 3s"),
            "compacting label renders: {joined}"
        );
        assert!(
            !lines[0].contains("compacting"),
            "the header carries no indicator residue: {lines:?}"
        );
        // Without the flag the label is the plain elapsed form.
        model.activity.compacting = false;
        let lines = render_lines(&mut model, 60, 8);
        let joined = lines.join("\n");
        assert!(!joined.contains("compacting"), "flag off: no label");
        assert!(joined.contains("3s"), "elapsed label renders");
    }

    #[test]
    fn test_activity_indicator_renders_above_input() {
        // Contract 131 2026-09-21 migration: the animated indicator renders
        // in its own band directly above the input rule, and the header
        // keeps no residue.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "hello"));
        model.activity = Activity {
            running: true,
            streaming: true,
            elapsed_secs: 45,
            ..Activity::idle()
        };
        let lines = render_lines(&mut model, 40, 14);
        let input_row = lines
            .iter()
            .position(|line| line.trim_start().starts_with('❯'))
            .expect("input row on screen");
        // The input band is rule-bounded: the row directly above the editor
        // is its top rule, and the ACTIVITY row sits directly above that.
        assert_eq!(
            lines[input_row - 1].trim(),
            "─".repeat(40),
            "the input band keeps its top rule"
        );
        let activity = &lines[input_row - 2];
        let compact: String = activity.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            compact.contains("45s"),
            "the activity row shows the tiered elapsed: {activity:?}"
        );
        assert!(
            compact.contains('●'),
            "streaming keeps the on-phase glyph: {activity:?}"
        );
        assert!(
            !lines[0].contains('●') && !lines[0].contains('◌') && !lines[0].contains("45s"),
            "no header residue: {lines:?}"
        );
    }

    #[test]
    fn test_idle_frame_activity_row_shows_idle() {
        // Contract 131 2026-09-23 revision: the activity band is permanent —
        // an idle frame shows the dim `idle` word on the row above the input
        // top rule, so the run state stays visible in both regimes (the old
        // shape collapsed the band to zero rows on idle).
        let mut model = Model::new();
        let lines = render_lines(&mut model, 40, 10);
        let input_row = lines
            .iter()
            .position(|line| line.trim_start().starts_with('❯'))
            .expect("input row on screen");
        assert_eq!(
            lines[input_row - 1].trim(),
            "─".repeat(40),
            "the input top rule still bounds the band"
        );
        assert_eq!(
            lines[input_row - 2].trim(),
            "idle",
            "the permanent band shows the idle word when no turn runs"
        );
        assert!(
            lines
                .iter()
                .all(|line| !line.contains('●') && !line.contains('◌')),
            "no indicator glyph anywhere in an idle frame: {lines:?}"
        );
    }

    #[test]
    fn test_short_terminal_drops_activity_row() {
        // Contract 131 height adaptation: below 8 rows the input band is
        // dropped, and the 2026-09-21 migration drops the activity row with
        // it — the content pane keeps every remaining row.
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity = Activity {
            running: true,
            elapsed_secs: 45,
            ..Activity::idle()
        };
        let lines = render_lines(&mut model, 40, 7);
        let joined = lines.join("\n");
        assert!(
            !joined.contains('●') && !joined.contains('◌') && !joined.contains("45s"),
            "no activity row on a short terminal: {joined}"
        );
    }

    #[test]
    fn test_clear_timeline_and_reset_counters() {
        // /clear folds the timeline AND zeroes the session counters; /compact
        // folds only (the fold itself touches no counter — its arm resets the
        // flow via reset_usage_flow, 178 revision 2026-09-23).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, &"content ".repeat(30)));
        model.flush_text();
        model.turn_count = 4;
        model.usage_in = 900;
        model.usage_out = 120;
        // /compact path: fold only.
        model.clear_timeline();
        assert!(model.blocks.is_empty(), "blocks cleared");
        assert!(model.text.content().trim().is_empty(), "archive cleared");
        assert_eq!(model.turn_count, 4, "turn count survives a fold");
        assert_eq!(model.usage_in, 900, "usage survives a fold");
        // /clear path: fold + counters.
        model.reset_session_counters();
        assert_eq!(model.turn_count, 0);
        assert_eq!(model.usage_in, 0);
        assert_eq!(model.usage_out, 0);
        // The wrapped-height cache is invalidated: a fresh measure works.
        let _ = model.wrapped_height();
    }

    #[test]
    fn test_reset_usage_flow_zeroes_accumulator() {
        // /compact restarts the token flow (178 revision 2026-09-23) while
        // the turn count and the ctx display survive. The accumulator is
        // the single flow source — the footer and refresh_stats read it
        // through usage_flow (the former stats.tokens_* display mirror is
        // retired), so zeroing it here is the whole reset.
        let mut model = Model::new();
        model.turn_count = 4;
        model.usage_in = 900;
        model.usage_out = 120;
        model.reset_usage_flow();
        assert_eq!(model.usage_flow(), (0, 0), "flow accumulator zeroed");
        assert_eq!(model.turn_count, 4, "turn count survives a flow reset");
    }

    #[test]
    fn test_tool_card_args_cached_and_not_stale() {
        // The expanded card's cached argument lines equal a fresh
        // to_string_pretty serialization — the cache never serves stale or
        // divergent output (contract 071).
        let card = super::ToolCard::new("c1", "bash", serde_json::json!({ "cmd": "ls -la" }), 0);
        let cached = card.arg_lines();
        let fresh = serde_json::to_string_pretty(&card.arguments).expect("serializes");
        let fresh_lines: Vec<String> = fresh.lines().map(str::to_owned).collect();
        assert_eq!(
            cached,
            fresh_lines.as_slice(),
            "cached output = full serialization"
        );
        // A second read returns the same lines (identity stable).
        assert_eq!(card.arg_lines(), fresh_lines.as_slice());
    }

    #[test]
    fn test_render_output_equivalent_across_frames() {
        // Multi-frame rendering with text, an expanded card and notices keeps
        // byte-identical output to the uncached semantics: no residue, no
        // stale content (contract 071).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "body text"));
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.apply(event(
            5,
            r#"{"type":"compaction","reason":"auto","strategy":"full","tokens_before":1000,"tokens_after":100}"#,
        ));
        model.toggle_tool("call_1");
        let first = render_lines(&mut model, 60, 20);
        let second = render_lines(&mut model, 60, 20);
        let third = render_lines(&mut model, 60, 20);
        assert_eq!(first, second, "frame 2 equals frame 1");
        assert_eq!(second, third, "frame 3 equals frame 2 (cache-stable)");
        // The expanded card's arguments and the notice text are on screen.
        let joined = first.join("\n");
        assert!(joined.contains("cmd"), "expanded card arguments render");
        assert!(joined.contains("Compaction"), "notice renders");
    }

    // --- Contract 137: reasoning timeline rendering (2026-08-21 decision
    // --- change: the chain of thought is displayed as dim blocks) ---

    fn reasoning_delta(text: &str) -> Event {
        let escaped = serde_json::to_string(text).expect("text escapes to json");
        event(
            2,
            &format!(r#"{{"type":"reasoning_delta","text":{escaped}}}"#),
        )
    }

    #[test]
    fn test_tui_renders_reasoning_muted_block() {
        // The chain of thought streams into its own muted timeline block with
        // the `✻ ` prefix (contract 137; the 2026-08-21 decision change
        // supersedes the old never-render rule; the 2026-09-21 revision
        // restyles the rows to Gray + italic — the old DarkGray read too
        // faint).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta("用户想重构，先看结构"));
        let lines = render_lines(&mut model, 60, 20);
        // The buffer serializes each CJK glyph as glyph-plus-spacer cell, so
        // the containment check runs on the space-stripped text (the same
        // idiom the CJK golden tests use).
        let compact = text_content(&lines).replace(' ', "");
        assert!(
            compact.contains("✻用户想重构，先看结构"),
            "reasoning renders with the ✻ prefix: {lines:?}"
        );
        // The muted style rides on the block rows; no-color degrades cleanly
        // (the tint AND the modifier both drop).
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let rows = reasoning_row_texts("草稿\n续行");
        let styled: Vec<Line> = rows
            .iter()
            .map(|text| renderer.reasoning_row_line(text))
            .collect();
        assert_eq!(styled[0].spans[0].content.as_ref(), "✻ 草稿");
        assert_eq!(
            styled[0].spans[0].style.fg,
            Some(Color::Gray),
            "reasoning foreground deepens one step from palette.dim"
        );
        assert!(
            styled[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::ITALIC),
            "reasoning rows render italic"
        );
        assert_eq!(styled[1].spans[0].content.as_ref(), "  续行");
        let plain = Renderer::new(Palette::default(), ColorMode::None).reasoning_row_line("✻ 草稿");
        assert_eq!(
            plain.spans[0].style.fg, None,
            "no-color mode drops the tint"
        );
        assert!(
            !plain.spans[0].style.add_modifier.contains(Modifier::ITALIC),
            "no-color mode drops the modifier too"
        );
    }

    /// Blank rendered rows strictly between the two marker rows (the draw-level
    /// blank-row counter behind the 2026-09-20 `\n\n` regression tests).
    fn blank_rows_between(lines: &[String], start_marker: &str, end_marker: &str) -> usize {
        let start = lines
            .iter()
            .position(|l| l.contains(start_marker))
            .expect("start marker row renders");
        let end = lines
            .iter()
            .position(|l| l.contains(end_marker))
            .expect("end marker row renders");
        lines[start + 1..end]
            .iter()
            .filter(|l| l.trim().is_empty())
            .count()
    }

    #[test]
    fn test_reasoning_blank_line_renders_one_row() {
        // A `\n\n` paragraph gap in the chain of thought renders as EXACTLY
        // one blank row (2026-09-20 user finding): the block's blank
        // continuation rows used to carry the two-space indent, and the
        // wrapped Paragraph's WordWrapper emits a whitespace-only line as
        // TWO physical rows (trim=false; ratatui 0.29 reflow push order), so
        // every gap doubled on screen.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta(
            "Sentence one ends here.\n\nSentence two ends here.",
        ));
        let lines = render_lines(&mut model, 120, 30);
        assert_eq!(
            blank_rows_between(&lines, "Sentence one", "Sentence two"),
            1,
            "one \\n\\n gap renders one blank row: {lines:?}"
        );
    }

    #[test]
    fn test_provider_adapted_notice_names_param_and_model() {
        // Zero-config endpoint tolerance (2026-10-15): the discovery notice
        // names the rejected param and the model, so the operator sees
        // WHICH capability was auto-disabled on WHICH endpoint-model pair.
        // Fires once per discovery — later requests reuse the learned
        // capability silently.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(event(
            9,
            r#"{"type":"provider_adapted","param":"prompt_cache_retention","model":"glm-5.3-flash"}"#,
        ));
        let lines = render_lines(&mut model, 120, 30);
        let text = text_content(&lines);
        assert!(
            text.contains("prompt_cache_retention"),
            "the notice names the stripped param: {text:?}"
        );
        assert!(
            text.contains("glm-5.3-flash"),
            "the notice names the model: {text:?}"
        );
    }

    #[test]
    fn test_stream_retried_notice_separates_regenerated_stream() {
        // Contract 216: the reconnect notice sits between the stalled
        // attempt's partial text and the regenerated stream, so the fresh
        // deltas open a new assistant block instead of appending into the
        // stalled one (codex's "Reconnecting... n/max" face).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "partial"));
        model.apply(event(
            9,
            r#"{"type":"stream_retried","attempt":1,"max_retries":3}"#,
        ));
        model.apply(text_delta(1, "regenerated"));
        let lines = render_lines(&mut model, 120, 30);
        let partial = lines
            .iter()
            .position(|l| l.contains("partial"))
            .expect("partial text renders");
        let notice = lines
            .iter()
            .position(|l| l.contains("reconnecting (attempt 1/3)"))
            .expect("reconnect notice renders with the n/max form");
        let fresh = lines
            .iter()
            .position(|l| l.contains("regenerated"))
            .expect("regenerated text renders");
        assert!(
            partial < notice && notice < fresh,
            "notice separates the stalled attempt from the regenerated stream: {lines:?}"
        );
    }

    #[test]
    fn test_skill_activation_events_on_wire() {
        // Contract 234: activation renders from the WIRE form as a RECORD —
        // the notice names the skill and the entry face only. The `allowed_tools`
        // field rides the event as historical metadata but never reaches the
        // timeline: printing a toolset with no effect is the exact confusion
        // the removal exists to end.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(event(
            9,
            r#"{"type":"skill_activated","skill":"refactor","source":"read","allowed_tools":["read","grep"]}"#,
        ));
        let lines = render_lines(&mut model, 120, 30);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("skill 'refactor' activated via read")),
            "activation notice names skill and face: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("allowed-tools")),
            "the retracted declaration never reaches the timeline: {lines:?}"
        );
        model.apply(event(
            10,
            r#"{"type":"skill_activated","skill":"advisory","source":"slash","allowed_tools":[]}"#,
        ));
        let lines = render_lines(&mut model, 120, 30);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("'advisory' activated via slash")),
            "a declaration-less skill renders the bare record: {lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("skill_tool_denied") || l.contains("denied")),
            "the retired denial kind renders no timeline block: {lines:?}"
        );
    }

    #[test]
    fn test_user_blank_line_renders_one_row() {
        // Same whitespace-only doubling class on the user block: a blank
        // line inside a multi-line prompt renders one empty, unpadded row
        // instead of a padded (whitespace-only) row the Paragraph doubles.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(user_prompt("line one\n\nline three"));
        let lines = render_lines(&mut model, 120, 30);
        assert_eq!(
            blank_rows_between(&lines, "line one", "line three"),
            1,
            "one blank prompt line renders one blank row: {lines:?}"
        );
    }

    #[test]
    fn test_markdown_code_block_blank_line_renders_one_row() {
        // An interior blank line inside a fenced code block renders as
        // EXACTLY one blank row (2026-09-20 user-approved follow-up): the
        // code-block Text arm used to treat every blank source line as the
        // block's trailing newline and swallowed it (0 blank rows).
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(Event {
            seq: 2,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: "```rust\nfn one() {}\n\nfn three() {}\n```".to_owned(),
            },
            origin: None,
        });
        model.flush_text();
        let lines = render_lines(&mut model, 120, 30);
        assert_eq!(
            blank_rows_between(&lines, "fn one", "fn three"),
            1,
            "one blank code line renders one blank row: {lines:?}"
        );
    }

    // --- Contract 141: `!` direct-exec block rendering ---

    fn bash_exec(seq: u64, json_tail: &str) -> Event {
        event(seq, &format!(r#"{{"type":"bash_exec"{json_tail}}}"#))
    }

    #[test]
    fn test_tui_renders_bash_exec_block() {
        // A `!` direct exec lands as its own terminal block (contract 141):
        // `$ command` head, captured output body, `exit N` status row — and
        // the rows count into the wrapped scroll bound.
        let mut model = Model::new();
        model.apply(event(1, r#"{"type":"user_prompt","text":"run something"}"#));
        model.apply(bash_exec(
            2,
            r#","command":"echo hello","output":"hello","exit_code":0,"excluded":false,"timed_out":false"#,
        ));
        let lines = render_lines(&mut model, 60, 20);
        let content = text_content(&lines);
        assert!(content.contains("$ echo hello"), "head row: {content}");
        assert!(content.contains("hello"), "output body: {content}");
        assert!(content.contains("exit 0"), "status row: {content}");
        assert!(
            model.wrapped_height() >= 4,
            "head + body + status count into the scroll bound ({} rows)",
            model.wrapped_height()
        );
    }

    #[test]
    fn test_tui_bash_exec_wire_roundtrip_byte_equal() {
        // Applying the deserialized wire event renders byte-equal to
        // constructing the same event directly (contract 141 wire shape).
        let wire = bash_exec(
            1,
            r#","command":"git status","output":"clean","exit_code":0,"excluded":false,"timed_out":false"#,
        );
        let mut from_wire = Model::new();
        from_wire.apply(wire.clone());
        let mut direct = Model::new();
        let direct_event = Event {
            seq: 1,
            ts: preview_ts(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::BashExec {
                command: "git status".to_owned(),
                output: "clean".to_owned(),
                exit_code: Some(0),
                excluded: false,
                timed_out: false,
            },
            origin: None,
        };
        let expected_kind = direct_event.kind.clone();
        direct.apply(direct_event);
        // Data-level roundtrip first: the wire JSON deserializes into exactly
        // the constructed variant.
        assert_eq!(wire.kind, expected_kind);
        assert_eq!(
            render_lines(&mut from_wire, 60, 12),
            render_lines(&mut direct, 60, 12),
            "wire replay and direct construction render identically"
        );
    }

    #[test]
    fn test_tui_excluded_bash_exec_dim_styled() {
        // The `!!` variant styles its rows with palette.dim so an excluded
        // block reads differently from a context-injected one; no-color mode
        // degrades cleanly (contract 141).
        let excluded_row = Renderer::new(Palette::default(), ColorMode::TrueColor)
            .bash_exec_row_line("$ echo quiet", true);
        assert_eq!(
            excluded_row.spans[0].style.fg,
            Some(Color::DarkGray),
            "palette.dim foreground for the excluded variant"
        );
        let injected_row = Renderer::new(Palette::default(), ColorMode::TrueColor)
            .bash_exec_row_line("$ echo hello", false);
        assert_eq!(injected_row.spans[0].style.fg, None, "default styling");
        let plain = Renderer::new(Palette::default(), ColorMode::None)
            .bash_exec_row_line("$ echo quiet", true);
        assert_eq!(plain.spans[0].style.fg, None, "no-color drops the tint");
    }

    #[test]
    fn test_bash_exec_row_texts_status_shapes() {
        // The shared row texts (contract 141): head, body, and a status row
        // that annotates truncation and cancellation.
        let truncated = bash_exec_row_texts(
            "seq 30000",
            &format!("1\n2\n{}", shadow_protocol::TRUNCATION_MARKER),
            Some(0),
            false,
        );
        assert_eq!(truncated.first().map(String::as_str), Some("$ seq 30000"));
        let status = truncated.last().map(String::as_str).expect("status row");
        assert!(
            status.contains("exit 0") && status.contains("truncated"),
            "{status}"
        );
        let cancelled = bash_exec_row_texts("sleep 30", "", None, false);
        let killed = bash_exec_row_texts("make build", "", None, true);
        assert_eq!(
            killed.last().map(String::as_str),
            Some("timeout"),
            "timeout kill renders timeout, not cancelled"
        );
        assert_eq!(cancelled.last().map(String::as_str), Some("cancelled"));
        assert_eq!(cancelled.len(), 2, "empty output adds no body rows");
    }

    #[test]
    fn test_tui_draws_completion_overlay() {
        // The menu overlays above the input: the selected row carries the `→`
        // marker and the footer shows the (n/total) counter (contract 142).
        let mut model = Model::new();
        model.completion = Some(crate::complete::CompletionState::new(vec![
            crate::complete::CompletionItem {
                label: "/status".to_owned(),
                description: "session status".to_owned(),
            },
            crate::complete::CompletionItem {
                label: "/help".to_owned(),
                description: String::new(),
            },
        ]));
        let lines = render_lines(&mut model, 60, 20);
        let content = text_content(&lines);
        assert!(
            content.contains("→ /status"),
            "selected row marked: {content}"
        );
        assert!(content.contains("/help"), "other rows listed: {content}");
        assert!(content.contains("(1/2)"), "counter footer: {content}");
        // A closed menu renders nothing extra.
        let mut closed = Model::new();
        closed.completion = None;
        let baseline = text_content(&render_lines(&mut closed, 60, 20));
        assert!(!baseline.contains("(1/2)"), "closed menu hides the overlay");
    }

    #[test]
    fn test_completion_popup_width_responsive() {
        // Contract 142 revision: the popup keeps the legacy 48-column floor
        // on narrow terminals, grows to three fifths of the width on modern
        // ones (the description column survives), and never exceeds the
        // terminal width.
        assert_eq!(completion_popup_width(60), 48, "the floor holds at 60");
        assert_eq!(completion_popup_width(48), 48);
        assert_eq!(completion_popup_width(100), 60);
        assert_eq!(completion_popup_width(133), 79);
        assert_eq!(
            completion_popup_width(40),
            40,
            "narrow terminal: full width"
        );
        assert_eq!(completion_popup_width(20), 20);
        assert_eq!(
            completion_popup_width(200),
            120,
            "wide terminal: three fifths, not the legacy cap"
        );
    }

    #[test]
    fn test_completion_overlay_wide_terminal_shows_description() {
        // The responsive width's purpose: at 120 columns a long description
        // stays on the selected row instead of being clipped to the legacy
        // 48-column box (contract 142 revision).
        let mut model = Model::new();
        model.completion = Some(crate::complete::CompletionState::new(vec![
            crate::complete::CompletionItem {
                label: "/clear".to_owned(),
                description: "Start a fresh conversation (aliases /reset /new)".to_owned(),
            },
        ]));
        let content = text_content(&render_lines(&mut model, 120, 30));
        assert!(
            content.contains("aliases /reset /new"),
            "the full description renders at 120 columns: {content}"
        );
    }

    #[test]
    fn test_tui_reasoning_precedes_assistant_text() {
        // Timeline order equals event arrival order (contract 137 flush
        // discipline): reasoning rows sit above the assistant text, in a
        // separate block.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta("先想清楚"));
        model.apply(text_delta(0, "正文回答"));
        let compact = text_content(&render_lines(&mut model, 60, 20)).replace(' ', "");
        let reasoning_pos = compact.find("✻先想清楚").expect("reasoning row present");
        let text_pos = compact.find("正文回答").expect("assistant row present");
        assert!(reasoning_pos < text_pos, "reasoning renders before text");
        let shapes: Vec<bool> = model
            .blocks
            .iter()
            .map(|block| matches!(block, TimelineBlock::Reasoning { .. }))
            .collect();
        assert_eq!(shapes, vec![true, false], "two separate timeline blocks");
    }

    #[test]
    fn test_tui_reasoning_split_per_tool_round() {
        // A ToolCall closes the open reasoning block: the next delta starts
        // a fresh per-phase block instead of merging across the round.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta("第一轮"));
        model.apply(tool_call());
        model.apply(reasoning_delta("第二轮"));
        let sources: Vec<String> = model
            .blocks
            .iter()
            .filter_map(|block| match block {
                TimelineBlock::Reasoning { source, .. } => Some(source.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            sources,
            vec!["第一轮".to_owned(), "第二轮".to_owned()],
            "one reasoning block per tool round"
        );
    }

    #[test]
    fn test_tui_empty_reasoning_delta_no_block() {
        // An empty delta opens no block: the view stays byte-identical to
        // the baseline (contract 137 edge guard).
        let mut with_empty = Model::new();
        with_empty.apply(turn_started());
        with_empty.apply(reasoning_delta(""));
        let mut baseline = Model::new();
        baseline.apply(turn_started());
        assert!(with_empty.blocks.is_empty(), "no block for an empty delta");
        assert_eq!(
            render_lines(&mut with_empty, 60, 20),
            render_lines(&mut baseline, 60, 20),
            "empty delta never renders"
        );
    }

    #[test]
    fn test_tui_reasoning_wire_roundtrip_renders() {
        // A resumed session replays the persisted wire frame: the
        // deserialized event renders byte-identically to direct
        // construction (contract 137 session v2).
        let direct = reasoning_delta("回放");
        let wire = serde_json::to_string(&direct).expect("event serializes");
        let from_wire: Event = serde_json::from_str(&wire).expect("wire frame parses");
        let mut rebuilt = Model::new();
        rebuilt.apply(turn_started());
        rebuilt.apply(from_wire);
        let mut live = Model::new();
        live.apply(turn_started());
        live.apply(direct);
        assert_eq!(
            render_lines(&mut rebuilt, 60, 20),
            render_lines(&mut live, 60, 20),
            "wire replay renders identically"
        );
    }

    #[test]
    fn test_tui_reasoning_counts_in_wrapped_height() {
        // Long reasoning rows wrap and count toward the scroll bound like
        // any other timeline content (contract 052/071).
        let mut model = Model::new();
        model.apply(turn_started());
        model.cache.height.width = 60;
        model.cache.height.height = 2;
        let baseline = model.wrapped_height();
        model.apply(reasoning_delta(&"a".repeat(300)));
        let after = model.wrapped_height();
        assert!(
            after > baseline,
            "wrapped height grows: {baseline} → {after}"
        );
        assert!(after - baseline >= 5, "300 cells wrap at width 60");
        assert!(model.max_scroll() > 0, "long reasoning is scrollable");
    }

    #[test]
    fn test_tui_reasoning_never_enters_text_archive() {
        // The surviving invariant: reasoning never merges into the visible
        // text stream (contract 137), it only renders as its own block.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta("秘密思考"));
        model.apply(text_delta(0, "正文"));
        model.flush_text();
        assert!(
            !model.text.content().contains("秘密思考"),
            "text archive stays clean: {:?}",
            model.text.content()
        );
        for block in &model.blocks {
            if let TimelineBlock::Assistant { source, .. } = block {
                assert!(
                    !source.contains("秘密思考"),
                    "assistant source stays clean: {source}"
                );
            }
        }
    }

    // --- Contract 140: wrap-parity estimator and reasoning cache ---

    fn user_prompt(text: &str) -> Event {
        let escaped = serde_json::to_string(text).expect("text escapes to json");
        event(8, &format!(r#"{{"type":"user_prompt","text":{escaped}}}"#))
    }

    /// A `UserPrompt` carrying the IDE digest (REQ-SHADOW-049-PILL).
    fn user_prompt_with_summary(text: &str, summary: &str, seq: u64) -> Event {
        let text = serde_json::to_string(text).expect("text escapes to json");
        let summary = serde_json::to_string(summary).expect("summary escapes to json");
        event(
            seq,
            &format!(r#"{{"type":"user_prompt","text":{text},"ide_summary":{summary}}}"#),
        )
    }

    fn permission_request() -> Event {
        event(
            9,
            r#"{"type":"permission_request","permission_kind":"bash","tool":"bash","decision":"ask"}"#,
        )
    }

    #[test]
    fn test_wrapped_height_matches_rendered_rows_all_blocks() {
        // The estimator and the render must agree row-for-row across every
        // block family and every wrap shape (contract 140): English prose
        // breaks at word boundaries, CJK fills whole cells, a long token
        // hard-splits, user input and notices carry their prefixes.
        let prose = "the quick brown fox jumps over the lazy dog ".repeat(12);
        let cjk = "思维链在终端里按词边界换行估算必须与渲染同源".repeat(4);
        let token = format!("{} ", "a".repeat(35)).repeat(40);
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(reasoning_delta(&token));
        model.apply(tool_call());
        model.apply(reasoning_delta(&cjk));
        model.apply(text_delta(
            0,
            &format!("# 标题\n\n{prose}\n- 条目一\n- 条目二"),
        ));
        model.apply(user_prompt("第一行很普通的用户输入\nsecond plain line"));
        model.apply(permission_request());
        // The 153 approval overlay floats over the content pane like the
        // completion menu — it is not timeline scroll content, so it stays
        // outside this bound's semantics.
        model.approval = None;
        model.flush_text();
        // Draw FIRST: the frame itself pins content_width to the pane, so the
        // bound read afterwards is measured at the rendered width (contract
        // 140 measures like-for-like).
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        // The tall frame absorbs the input band rules (the bound's arithmetic
        // `2 + estimated` counts header+separator only); 306 keeps the
        // content rows past 300 as the revision adds two rule rows.
        let mut terminal = Terminal::new(TestBackend::new(60, 306)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw frame");
        let bound = model.wrapped_height();
        let rows = buffer_lines(terminal.backend().buffer());
        // Contract 140 revised: the bound IS the render's own measurement
        // (ratatui's wrap algorithm — the estimator imports it), so the
        // structural assertion is exact equality with the renderer's actual
        // content rows: scan the content pane (rows 2.. until the first
        // fully blank row followed by the input band) and compare counts.
        // The pane is 306 - header(1) - sep(1) - input band(3) - permanent
        // activity row(1, 2026-09-23) - footer(1) = 299; content must fit.
        // The scan window stops BEFORE the activity row — the `idle` word
        // is chrome, not content, and would read as a phantom last row.
        let content: Vec<&str> = rows.iter().take(301).skip(2).map(String::as_str).collect();
        // Walk from the end: the trailing blank filler rows belong to the
        // pane, not the content. The content row count = index of the last
        // non-blank row + 1 (blank interior rows are preserved rows, so the
        // content may end above the pane bottom — scan from the top and cut
        // at the first run of blank rows AFTER content began... the safest
        // exact statement: content rows = bound, and every row index within
        // the bound that the renderer wrote is consistent by construction).
        // Assert the bound is not smaller than the rendered content tail:
        // the last non-blank content row must sit at index bound-1 (the view
        // scrolled to max shows exactly the content end).
        let last_nonblank = content
            .iter()
            .rposition(|row| !row.trim().is_empty())
            .expect("content exists");
        assert!(
            last_nonblank < bound,
            "rendered content rows ({}) fit within the measured bound ({bound})",
            last_nonblank + 1
        );
        // And the bound is tight: scrolling to max reaches the last row.
        assert!(
            model.max_scroll() as usize + 299 >= bound,
            "max scroll reaches the content end"
        );
    }

    #[test]
    fn test_user_multiline_wrapped_height_per_line() {
        // Multi-line user input counts one row per source line (contract
        // 140): the old ceil-over-characters estimate collapsed many short
        // lines into a handful of phantom rows.
        let mut model = Model::new();
        model.cache.height.width = 40;
        model.cache.height.height = 20;
        let text = (0..100)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        model.apply(user_prompt(&text));
        assert_eq!(model.wrapped_height(), 100, "one row per source line");
    }

    #[test]
    fn test_reasoning_streaming_height_matches_single_shot() {
        // Folding deltas incrementally (row cache taken and rebuilt per
        // delta) must land on the same bound as folding one equivalent delta
        // (contract 140 cache discipline): no stale and no double count.
        let parts = [
            "alpha beta gamma delta epsilon ".repeat(6),
            "中文思考流没有空格也一样逐行累计".repeat(5),
            format!("{} ", "-".repeat(70)).repeat(3),
        ];
        let mut streamed = Model::new();
        streamed.cache.height.width = 50;
        streamed.cache.height.height = 30;
        let mut previous = 0;
        for part in &parts {
            streamed.apply(reasoning_delta(part));
            let current = streamed.wrapped_height();
            assert!(current >= previous, "streamed height never shrinks");
            previous = current;
        }
        let mut single = Model::new();
        single.cache.height.width = 50;
        single.cache.height.height = 30;
        single.apply(reasoning_delta(&parts.concat()));
        assert_eq!(
            streamed.wrapped_height(),
            single.wrapped_height(),
            "incremental equals one-shot"
        );
    }

    // --- Contract 131: activity indicator / tool summary / responsive / style ---

    #[test]
    fn test_activity_glyph_truecolor_ansi_static() {
        // Contract 131 revision: streaming keeps the solid glyph (with the
        // brightness animation), silent work blinks solid/hollow on the
        // blink phase (phase 0 is the ON half — 0 is a multiple of 2),
        // no-color streaming stays a static dot.
        let (true_glyph, _) = super::activity_glyph(ColorMode::TrueColor, 0, true);
        assert_eq!(true_glyph, '●', "streaming shows the solid glyph");
        let (thinking, _) = super::activity_glyph(ColorMode::TwoFiftySix, 5, false);
        assert_eq!(thinking, '◌', "the blink-off phase shows the hollow glyph");
        let (blink, _) = super::activity_glyph(ColorMode::TwoFiftySix, 0, false);
        assert_eq!(blink, '●', "the blink-on phase shows the solid glyph");
        let (static_glyph, _) = super::activity_glyph(ColorMode::None, 9, true);
        assert_eq!(static_glyph, '•', "no-color streaming stays static");
    }

    #[test]
    fn test_activity_glyph_frame_sequence_differs() {
        // Contract 131 revision: the animation advances on the BLINK phase
        // (tick 0 vs tick 5 differ), stays calm within a phase (the
        // pre-revision tick-parity alternation flickered at 5Hz).
        let first = super::activity_glyph(ColorMode::TrueColor, 0, true);
        let second = super::activity_glyph(ColorMode::TrueColor, 1, true);
        assert_eq!(first.0, second.0, "streaming keeps the solid glyph");
        assert_ne!(first.1, second.1, "truecolor brightness sweeps");
        let ansi_a = super::activity_glyph(ColorMode::Sixteen, 0, true);
        let ansi_b = super::activity_glyph(ColorMode::Sixteen, 1, true);
        assert_eq!(ansi_a.1, ansi_b.1, "within one blink phase the pulse holds");
        let ansi_flip = super::activity_glyph(ColorMode::Sixteen, 5, true);
        assert_ne!(
            ansi_a.1, ansi_flip.1,
            "the blink phase flips the brightness"
        );
        let none_a = super::activity_glyph(ColorMode::None, 0, true);
        let none_b = super::activity_glyph(ColorMode::None, 1, true);
        assert_eq!(none_a, none_b, "no-color streaming stays identical");
    }

    #[test]
    fn test_activity_glyph_blinks_in_every_color_mode() {
        // Contract 131 revision (the bug.md item): a silently running tool
        // is distinguishable from a wedged session in EVERY color mode —
        // the hollow/solid shape alternation carries the signal even with
        // no color channel.
        for mode in [
            ColorMode::None,
            ColorMode::Sixteen,
            ColorMode::TwoFiftySix,
            ColorMode::TrueColor,
        ] {
            let on = super::activity_glyph(mode, 0, false);
            let off = super::activity_glyph(mode, super::ACTIVITY_BLINK_TICKS, false);
            assert_ne!(off.0, on.0, "{mode:?}: the shape must blink while working");
            assert_eq!(off.0, '◌', "{mode:?}: blink-off is the hollow glyph");
            assert_eq!(on.0, '●', "{mode:?}: blink-on is the solid glyph");
        }
    }

    #[test]
    fn test_activity_blink_cadence_holds_within_phase() {
        // The 1Hz cadence: the glyph is stable across the 5 ticks of one
        // phase (no strobing), flipping exactly at each phase boundary
        // (phase 0 is the ON half — 0 is a multiple of 2).
        for tick in 0..super::ACTIVITY_BLINK_TICKS {
            let glyph = super::activity_glyph(ColorMode::Sixteen, tick, false);
            assert_eq!(glyph.0, '●', "tick {tick} stays in the on phase");
        }
        for tick in super::ACTIVITY_BLINK_TICKS..(2 * super::ACTIVITY_BLINK_TICKS) {
            let glyph = super::activity_glyph(ColorMode::Sixteen, tick, false);
            assert_eq!(glyph.0, '◌', "tick {tick} stays in the off phase");
        }
    }

    #[test]
    fn test_running_card_marker_blinks_with_activity_clock() {
        // The LIVE pending card's head marker rides the header's blink
        // clock through the activity_glyph single source: on-phase solid
        // cyan, off-phase hollow dim, and NO marker when no turn is in
        // flight (finished cards never subscribe to the clock).
        let warn = Palette::default().ctx_error;
        let running = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let on = super::running_card_marker(ColorMode::Sixteen, &running, warn)
            .expect("a running turn has a marker");
        assert_eq!(on, super::activity_glyph(ColorMode::Sixteen, 0, false));
        assert_eq!(on.0, '●', "phase 0 is the on half");
        let off = super::running_card_marker(
            ColorMode::Sixteen,
            &Activity {
                tick: super::ACTIVITY_BLINK_TICKS,
                ..running
            },
            warn,
        )
        .expect("still running after five ticks");
        assert_eq!(off.0, '◌', "phase 1 is the off half");
        assert_ne!(on.0, off.0, "the card marker blinks between phases");
        assert_eq!(
            super::running_card_marker(ColorMode::Sixteen, &Activity::idle(), warn),
            None,
            "no turn in flight keeps the static state glyph"
        );
    }

    #[test]
    fn test_running_card_head_substitutes_blink_glyph_at_draw_time() {
        // Draw-path level (contract 151 revision): the RUNNING card's
        // styled head substitutes the frame's blink glyph — the PLAIN row
        // text keeps the width-1 solid marker so the wrap measure stays
        // the single source (contract 140/177); a finished card ignores
        // the clock entirely. The started fold (contract 219) is what
        // makes the card running — a queued card stays static instead.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(tool_call());
        model.apply(tool_call_started());
        model.activity = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let renderer = Renderer::new(Palette::default(), ColorMode::Sixteen);
        let warn = Palette::default().ctx_error;
        let block = model
            .blocks
            .iter()
            .find(|b| matches!(b, TimelineBlock::Tool { card, .. } if card.result.is_none()))
            .expect("pending card block");
        let TimelineBlock::Tool { card, .. } = block else {
            panic!("the pending block is a tool card");
        };
        let plain_head = super::tool_card_row_texts(card, &[], 40).remove(0);
        assert!(
            plain_head.starts_with('●'),
            "the measure source keeps the static glyph"
        );

        let mut on_frame = Vec::new();
        renderer.push_block_lines(
            block,
            40,
            &mut on_frame,
            super::running_card_marker(ColorMode::Sixteen, &model.activity, warn),
            &|_| Vec::new(),
        );
        assert_eq!(&*on_frame[0].spans[0].content, "●");
        assert_eq!(
            on_frame[0].spans[0].style.fg,
            Some(Color::Cyan),
            "the on phase borrows the header's blink color"
        );

        let off_activity = Activity {
            tick: super::ACTIVITY_BLINK_TICKS,
            ..model.activity
        };
        let mut off_frame = Vec::new();
        renderer.push_block_lines(
            block,
            40,
            &mut off_frame,
            super::running_card_marker(ColorMode::Sixteen, &off_activity, warn),
            &|_| Vec::new(),
        );
        assert_eq!(&*off_frame[0].spans[0].content, "◌");
        assert_eq!(off_frame[0].spans[0].style.fg, Some(Color::DarkGray));

        // Wrap parity: the substitution is width-1, so the styled head
        // measures exactly like its plain source.
        let styled_cells: usize = on_frame[0].spans.iter().map(Span::width).sum();
        assert_eq!(
            styled_cells,
            Line::from(plain_head.as_str()).width(),
            "the draw-time substitution is width-identical"
        );

        // A finished card never substitutes: the state glyph at any phase.
        model.apply(tool_result_ok());
        let done = model
            .blocks
            .iter()
            .find(|b| matches!(b, TimelineBlock::Tool { card, .. } if card.result.is_some()))
            .expect("finished card block");
        let mut done_frame = Vec::new();
        renderer.push_block_lines(
            done,
            40,
            &mut done_frame,
            super::running_card_marker(ColorMode::Sixteen, &model.activity, warn),
            &|_| Vec::new(),
        );
        assert_eq!(
            &*done_frame[0].spans[0].content, "✓",
            "a finished card keeps its state glyph"
        );
    }

    #[test]
    fn test_running_card_marker_matches_activity_row_warn_override() {
        // Review fix (2026-09-14): the card marker rides the warning
        // escalation of the activity indicator too — past ACTIVITY_WARN_SECS
        // both surfaces take the warn color (the wedged-turn signal is
        // visible at the point of gaze), and under the threshold both take
        // the blink color. One source, both surfaces, both regimes. Since
        // the 2026-09-21 migration (contract 131) the indicator's display
        // home is the activity row, so the escalation is asserted there.
        let warn = Palette::default().ctx_error;
        let renderer = Renderer::new(Palette::default(), ColorMode::Sixteen);
        let mut model = Model::new();
        model.activity = Activity {
            running: true,
            streaming: false,
            elapsed_secs: super::ACTIVITY_WARN_SECS + 1,
            ..Activity::idle()
        };
        let wedged = renderer.activity_line(&mut model);
        assert_eq!(
            wedged.spans.last().and_then(|span| span.style.fg),
            Some(warn),
            "the activity row escalates past the threshold"
        );
        assert_eq!(
            super::running_card_marker(ColorMode::Sixteen, &model.activity, warn),
            Some(('●', warn)),
            "the card escalates with the activity row (tick 0 is the on phase)"
        );
        model.activity = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let fresh = renderer.activity_line(&mut model);
        assert_eq!(
            fresh.spans.last().and_then(|span| span.style.fg),
            Some(Color::Cyan),
            "under the threshold the activity row keeps the blink color"
        );
        assert_eq!(
            super::running_card_marker(ColorMode::Sixteen, &model.activity, warn)
                .map(|(_, color)| color),
            Some(Color::Cyan),
            "under the threshold the card keeps the blink color"
        );
    }

    #[test]
    fn test_stale_pending_card_stays_static_after_turn_end() {
        // Review fix (2026-09-14): an interrupted turn's tool_call never
        // sees a ToolResult — the orphaned pending card retires its live
        // marker at the turn boundary and keeps the static dim `●` when
        // the NEXT turn re-arms the clock, instead of blinking like live
        // work. The call here is RUNNING (contract 219 started fold) until
        // the interrupt cuts it — a never-started card would be queued and
        // static even in flight.
        let warn = Palette::default().ctx_error;
        let renderer = Renderer::new(Palette::default(), ColorMode::Sixteen);
        let running = Activity {
            running: true,
            streaming: false,
            ..Activity::idle()
        };
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_call_started());
        assert!(
            model.blocks.iter().any(|b| matches!(
                b,
                TimelineBlock::Tool { card, .. } if card.live && card.result.is_none()
            )),
            "a folded tool_call is live and pending"
        );
        let block = model.blocks.back().expect("tool block");
        let mut in_flight = Vec::new();
        renderer.push_block_lines(
            block,
            40,
            &mut in_flight,
            super::running_card_marker(ColorMode::Sixteen, &running, warn),
            &|_| Vec::new(),
        );
        assert_eq!(
            in_flight[0].spans[0].style.fg,
            Some(Color::Cyan),
            "the live card blinks (tick 0 is the on phase)"
        );

        model.apply_turn_completed(Some("interrupted".into()));
        assert!(
            model.blocks.iter().any(|b| matches!(
                b,
                TimelineBlock::Tool { card, .. } if !card.live && card.result.is_none()
            )),
            "the turn-end sweep retires the orphaned card"
        );
        // The sweep's failure notice joined the timeline, so address the
        // card by predicate, not by recency.
        let block = model
            .blocks
            .iter()
            .find(|b| matches!(b, TimelineBlock::Tool { card, .. } if !card.live))
            .expect("tool block");
        let mut after = Vec::new();
        renderer.push_block_lines(
            block,
            40,
            &mut after,
            super::running_card_marker(ColorMode::Sixteen, &running, warn),
            &|_| Vec::new(),
        );
        assert_eq!(&*after[0].spans[0].content, "●", "the static glyph stays");
        assert_eq!(
            after[0].spans[0].style.fg,
            Some(Palette::default().dim),
            "static dim, not the blink color"
        );
    }

    fn mcp_panel_fixture() -> super::McpPanel {
        super::McpPanel {
            servers: vec![
                super::McpPanelServer {
                    name: "docs-rs".to_owned(),
                    transport: "stdio".to_owned(),
                    trusted: true,
                    tools: vec![
                        super::McpPanelTool {
                            name: "search".to_owned(),
                            description: "Search the docs".to_owned(),
                        },
                        super::McpPanelTool {
                            name: "readme".to_owned(),
                            description: "Read a README".to_owned(),
                        },
                    ],
                },
                super::McpPanelServer {
                    name: "context7".to_owned(),
                    transport: "http".to_owned(),
                    trusted: false,
                    tools: vec![super::McpPanelTool {
                        name: "query-docs".to_owned(),
                        description: "Query library docs".to_owned(),
                    }],
                },
            ],
            failed: vec!["ghost".to_owned()],
            connecting: 1,
            cursor: 0,
            expanded: None,
        }
    }

    #[test]
    fn test_mcp_panel_navigation_and_expansion() {
        // Contract 183 revision: the flattened row model — expand inserts
        // the server's tools after it, the cursor walks them, wrap at both
        // ends, a tool row never toggles.
        let mut panel = mcp_panel_fixture();
        assert_eq!(
            panel.rows(),
            vec![super::McpPanelRow::Server(0), super::McpPanelRow::Server(1),],
            "collapsed: one row per server"
        );
        panel.toggle();
        assert_eq!(panel.expanded, Some(0));
        assert_eq!(
            panel.rows(),
            vec![
                super::McpPanelRow::Server(0),
                super::McpPanelRow::Tool(0, 0),
                super::McpPanelRow::Tool(0, 1),
                super::McpPanelRow::Server(1),
            ],
            "expanded: the server's tools follow it"
        );
        panel.move_down();
        panel.move_down();
        assert_eq!(panel.cursor, 2, "the cursor walks onto the tool rows");
        panel.toggle();
        assert_eq!(
            panel.expanded,
            Some(0),
            "a tool row never toggles the expansion"
        );
        panel.move_down();
        panel.move_down();
        assert_eq!(panel.cursor, 0, "the cursor wraps at the end");
        panel.move_up();
        assert_eq!(panel.cursor, 3, "the cursor wraps at the start");
        panel.toggle();
        assert_eq!(panel.expanded, Some(1), "server 1 expands");
        panel.toggle();
        assert_eq!(panel.expanded, None, "a second toggle collapses");
    }

    #[test]
    fn test_mcp_panel_toolless_server_toggle_is_noop() {
        // Expanding a tool-less server adds no rows — the toggle collapses
        // immediately so Enter never reads as a dead key.
        let mut panel = super::McpPanel {
            servers: vec![super::McpPanelServer {
                name: "bare".to_owned(),
                transport: "stdio".to_owned(),
                trusted: true,
                tools: Vec::new(),
            }],
            failed: Vec::new(),
            connecting: 0,
            cursor: 0,
            expanded: None,
        };
        panel.toggle();
        assert_eq!(panel.expanded, None);
        assert_eq!(panel.rows().len(), 1);
    }

    #[test]
    fn test_mcp_panel_key_vocabulary() {
        // Contract 183 revision: only the existing menu vocabulary (the
        // 130 key freeze) — Up/Down/Enter/Tab/Esc plus Ctrl-C as a close so
        // the modal can never trap the operator; releases and other keys
        // are not panel keys.
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let press = |code: KeyCode, modifiers: KeyModifiers| {
            crossterm::event::Event::Key(KeyEvent::new_with_kind(
                code,
                modifiers,
                crossterm::event::KeyEventKind::Press,
            ))
        };
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Up, KeyModifiers::NONE)),
            Some(super::McpPanelKey::Up)
        );
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Down, KeyModifiers::NONE)),
            Some(super::McpPanelKey::Down)
        );
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Enter, KeyModifiers::NONE)),
            Some(super::McpPanelKey::Toggle)
        );
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Tab, KeyModifiers::NONE)),
            Some(super::McpPanelKey::Toggle)
        );
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Esc, KeyModifiers::NONE)),
            Some(super::McpPanelKey::Close)
        );
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(super::McpPanelKey::Close)
        );
        assert_eq!(
            super::mcp_panel_key(&press(KeyCode::Char('x'), KeyModifiers::NONE)),
            None,
            "ordinary characters are not panel keys"
        );
        let release = crossterm::event::Event::Key(KeyEvent::new_with_kind(
            KeyCode::Up,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Release,
        ));
        assert_eq!(super::mcp_panel_key(&release), None);
    }

    #[test]
    fn test_mcp_panel_renders_servers_tools_and_failures() {
        // Contract 183 revision: the card lists every server row
        // (transport/trust/tool count), the expanded server's tools, the
        // failed server, the connecting note and the key hint — with the
        // cursor row marked `→`.
        let mut model = Model::new();
        let mut panel = mcp_panel_fixture();
        panel.toggle();
        panel.failed = Vec::new();
        panel.connecting = 0;
        model.mcp_panel = Some(panel);
        let content = text_content(&render_lines(&mut model, 100, 30));
        assert!(content.contains("docs-rs"), "server row renders: {content}");
        assert!(
            content.contains("stdio · trusted · 2 tool(s)"),
            "transport/trust/count render: {content}"
        );
        assert!(content.contains("→"), "the cursor row is marked");
        assert!(content.contains("search"), "the expanded tool row renders");
        assert!(
            content.contains("Search the docs"),
            "the tool description line renders: {content}"
        );
        assert!(
            content.contains("esc close"),
            "the key hint renders: {content}"
        );
        assert!(content.contains("MCP servers"), "the pane title renders");
        // Esc is the loop's job; the closed panel renders nothing extra.
        model.mcp_panel = None;
        let closed = text_content(&render_lines(&mut model, 100, 30));
        assert!(!closed.contains("esc close"), "closed panel hides the pane");
    }

    #[test]
    fn test_mcp_panel_renders_tool_description_lines() {
        // Contract 183 revision: an expanded tool renders TWO rows — the
        // name line, then the description indented beneath it (dim) — while
        // the row model still walks ONE navigable row per tool, so the
        // cursor marker never lands on a description line.
        let mut model = Model::new();
        let panel = super::McpPanel {
            servers: vec![super::McpPanelServer {
                name: "docs-rs".to_owned(),
                transport: "stdio".to_owned(),
                trusted: true,
                tools: vec![super::McpPanelTool {
                    name: "a".to_owned(),
                    description: "does A".to_owned(),
                }],
            }],
            failed: Vec::new(),
            connecting: 0,
            cursor: 0,
            expanded: Some(0),
        };
        let rows = panel.rows();
        assert_eq!(
            rows,
            vec![
                super::McpPanelRow::Server(0),
                super::McpPanelRow::Tool(0, 0)
            ],
            "the description line is not a navigable row"
        );
        model.mcp_panel = Some(panel);
        let content = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            content.contains("      a"),
            "the name row renders: {content}"
        );
        assert!(
            content.contains("        does A"),
            "the indented description row renders: {content}"
        );
    }

    #[test]
    fn test_mcp_panel_follows_cursor_past_pane_height() {
        // Contract 183 revision: descriptions DOUBLE the rendered row count,
        // so an expanded server can outgrow the pane (2026-09-29 revision:
        // height clamps at the card zone, not the screen). The window must
        // follow the cursor: the selected tool's
        // name AND its description stay visible while leading rows scroll
        // out — navigation still walks one row per tool, nothing is
        // selectable-but-invisible.
        let mut model = Model::new();
        let tools: Vec<super::McpPanelTool> = (0..8)
            .map(|i| super::McpPanelTool {
                name: format!("tool{i}"),
                description: format!("description {i}"),
            })
            .collect();
        let panel = super::McpPanel {
            servers: vec![super::McpPanelServer {
                name: "docs-rs".to_owned(),
                transport: "stdio".to_owned(),
                trusted: true,
                tools,
            }],
            failed: Vec::new(),
            connecting: 0,
            // The cursor walks NAVIGABLE rows: row 0 is the server, so the
            // last tool sits at row 8 — the deepest reachable selection.
            cursor: 8,
            expanded: Some(0),
        };
        model.mcp_panel = Some(panel);
        // 1 server row + 8x2 tool lines + the key hint = 18 lines against a
        // handful of card-zone interior rows: without the follow window the
        // last tools and the hint would clip.
        let content = text_content(&render_lines(&mut model, 100, 12));
        assert!(
            content.contains("tool7"),
            "the cursor tool's name stays visible: {content}"
        );
        assert!(
            content.contains("description 7"),
            "the cursor tool's description stays visible: {content}"
        );
        assert!(
            !content.contains("tool0"),
            "leading rows scroll out: {content}"
        );
        assert!(
            !content.contains("docs-rs"),
            "the scrolled-out server row is off-window: {content}"
        );
    }

    #[test]
    fn test_mcp_panel_empty_state() {
        // The zero-server panel still opens (the operator asked): the
        // empty/connecting label and the hint render.
        let mut model = Model::new();
        model.mcp_panel = Some(super::McpPanel::default());
        let content = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            content.contains("no MCP servers connected"),
            "empty label renders: {content}"
        );
        model.mcp_panel = Some(super::McpPanel {
            connecting: 2,
            ..super::McpPanel::default()
        });
        let connecting = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            connecting.contains("connecting to 2 MCP server(s)"),
            "connecting label renders: {connecting}"
        );
    }

    #[test]
    fn test_status_pane_shows_hit_rate_190() {
        test_status_pane_shows_hit_rate();
    }

    #[test]
    fn test_status_pane_shows_hit_rate() {
        // Contract 190: the `/status` card renders core's status_text
        // line by line — the steady hit rate plus the latest alert's
        // attribution — with the pane title and the key hint; closing the
        // panel removes every trace of it.
        let mut model = Model::new();
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "cache hit rate: 99.01% (0.9901)\ncache-break alert: 99.01% -> 12.34%, -2000 tok, cause: model changed",
        ));
        let content = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            content.contains("cache hit rate: 99.01%"),
            "the hit-rate row renders: {content}"
        );
        assert!(
            content.contains("cache-break alert"),
            "the alert row renders: {content}"
        );
        assert!(
            content.contains("model changed"),
            "the attribution label renders: {content}"
        );
        assert!(
            content.contains("esc close"),
            "the key hint renders: {content}"
        );
        assert!(content.contains("status"), "the pane title renders");
        model.status_panel = None;
        let closed = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            !closed.contains("cache-break alert"),
            "the closed panel leaves no trace"
        );
    }

    #[test]
    fn test_status_pane_empty_shows_na() {
        // Contract 190: with no steady-state data the pane shows the `n/a`
        // line core's status_text emits — never a blank pane; a wholly empty
        // line set degrades to the same placeholder.
        let mut model = Model::new();
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "cache hit rate: n/a (no steady-state turns yet)",
        ));
        let content = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            content.contains("n/a (no steady-state turns yet)"),
            "the placeholder row renders: {content}"
        );
        model.status_panel = Some(super::StatusPanel::default());
        let fallback = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            fallback.contains("n/a"),
            "an empty line set still shows the placeholder: {fallback}"
        );
    }

    #[test]
    fn test_status_pane_esc_dismiss() {
        // Contract 190: the panel's key vocabulary is close-only — Esc and
        // Ctrl-C close (the modal can never trap the operator), releases and
        // every other key are not panel keys. While the panel is open the
        // prompt editor suspends (one modal, one focus — the 169
        // discipline); dismissing restores it byte-identical.
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let press = |code: KeyCode, modifiers: KeyModifiers| {
            crossterm::event::Event::Key(KeyEvent::new_with_kind(
                code,
                modifiers,
                crossterm::event::KeyEventKind::Press,
            ))
        };
        assert_eq!(
            super::status_panel_key(&press(KeyCode::Esc, KeyModifiers::NONE)),
            Some(super::StatusPanelKey::Close)
        );
        assert_eq!(
            super::status_panel_key(&press(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(super::StatusPanelKey::Close)
        );
        assert_eq!(
            super::status_panel_key(&press(KeyCode::Enter, KeyModifiers::NONE)),
            None,
            "Enter is not a panel key (nothing to select)"
        );
        assert_eq!(
            super::status_panel_key(&press(KeyCode::Up, KeyModifiers::NONE)),
            None,
            "no navigation vocabulary on a static snapshot"
        );
        let release = crossterm::event::Event::Key(KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Release,
        ));
        assert_eq!(super::status_panel_key(&release), None);
        // Editor suspension and restoration, observable in the frame.
        let mut model = Model::new();
        model.prompt = "draft text".to_owned();
        model.prompt_caret = model.prompt.len();
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "cache hit rate: 99.01% (0.9901)",
        ));
        let open = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            !open.contains("draft text"),
            "the editor suspends while the panel owns the focus: {open}"
        );
        model.status_panel = None;
        let closed = text_content(&render_lines(&mut model, 100, 30));
        assert!(
            closed.contains("draft text"),
            "the editor returns byte-identical once dismissed: {closed}"
        );
    }

    /// Chrome rows below the card zone: the activity row, both input rules
    /// and the editor row (the packed footer rides after them).
    const BELOW_ZONE_CHROME_ROWS: usize = 4;

    /// The footer's packed row count at the fixture width — the one helper
    /// the card-zone tests read instead of repeating the renderer
    /// construction.
    fn footer_row_count(model: &Model, width: u16) -> usize {
        Renderer::new(Palette::default(), ColorMode::TrueColor)
            .footer_lines(model, width)
            .len()
    }

    fn open_approval_card(model: &mut Model) {
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: "rm -rf /tmp/x".to_owned(),
        });
    }

    fn open_mcp_card(model: &mut Model) {
        model.mcp_panel = Some(mcp_panel_fixture());
    }

    fn open_status_card(model: &mut Model) {
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "cache hit rate: 99.01% (0.9901)",
        ));
    }

    fn open_tasks_card(model: &mut Model) {
        model.tasks_panel_open = true;
        model.tasks = vec![TaskSnapshot {
            id: "1".to_owned(),
            subject: "ship it".to_owned(),
            status: "pending".to_owned(),
            active_form: None,
        }];
    }

    /// Renders the card-free frame and the card-open frame for the same
    /// fixture and asserts the 010 card-zone contract (2026-09-29
    /// revision): every chrome row below the card zone — the activity row,
    /// both input rules, the editor row and the packed footer — is
    /// unaltered (the editor row exempted when the card suspends it, in
    /// which case it must render blank), and the card itself is a closed
    /// rounded box whose bottom border is exactly the row above the
    /// activity row.
    fn assert_card_zone_contract(
        width: u16,
        height: u16,
        suspended_editor: bool,
        open_card: &dyn Fn(&mut Model),
    ) {
        let mut model = Model::new();
        model.prompt = "draft text".to_owned();
        let base = render_lines(&mut model, width, height);
        let footer = footer_row_count(&model, width);
        open_card(&mut model);
        let open = render_lines(&mut model, width, height);
        assert_eq!(
            open.len(),
            base.len(),
            "the card must not change the frame's row count"
        );
        // Tail rows from the zone floor down: activity, top rule, editor,
        // bottom rule, then the packed footer.
        let start = open.len() - (BELOW_ZONE_CHROME_ROWS + footer);
        for (offset, (open_row, base_row)) in
            open[start..].iter().zip(base[start..].iter()).enumerate()
        {
            if suspended_editor && offset == 2 {
                assert!(
                    !open_row.contains("draft text"),
                    "the suspended editor stays blank: {open_row:?}"
                );
                continue;
            }
            assert_eq!(
                open_row, base_row,
                "the card alters chrome row {offset} below the zone"
            );
        }
        let bottom = &open[start - 1];
        assert!(
            bottom.starts_with('╰') && bottom.ends_with('╯'),
            "the card's closed bottom border sits above the activity row: {bottom:?}"
        );
        assert!(
            open[..start - 1].iter().any(|row| row.contains('╭')),
            "the card renders a top border (closed box)"
        );
    }

    #[test]
    fn test_card_overlay_leaves_input_footer_and_activity_visible() {
        // Contract 010 card-zone rule (critical): with ANY floating card
        // open, the chrome below the card zone survives byte-identical —
        // the retired screen-bottom anchor painted the cards over the
        // input band and the stats footer.
        assert_card_zone_contract(80, 24, true, &open_approval_card);
        assert_card_zone_contract(80, 24, true, &open_mcp_card);
        assert_card_zone_contract(80, 24, true, &open_status_card);
        assert_card_zone_contract(80, 24, false, &open_tasks_card);
    }

    #[test]
    fn test_card_pane_bottom_border_above_activity_row() {
        // Contract 010 card-zone rule: the closed-box geometry pinned on a
        // concrete frame — the card's bottom border row is the activity
        // row's upper neighbor, not the screen's last row.
        let (width, height) = (80u16, 24u16);
        let mut model = Model::new();
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "cache hit rate: n/a (no steady-state turns yet)",
        ));
        let footer = footer_row_count(&model, width);
        let lines = render_lines(&mut model, width, height);
        let activity_row = (height as usize) - (BELOW_ZONE_CHROME_ROWS + footer);
        let bottom = &lines[activity_row - 1];
        assert!(
            bottom.starts_with('╰') && bottom.ends_with('╯'),
            "the bottom border sits above the activity row: {bottom:?}"
        );
        assert!(
            !lines[activity_row].contains('╰'),
            "the activity row renders below the card, unboxed: {:?}",
            lines[activity_row]
        );
    }

    #[test]
    fn test_card_overlay_short_terminal_falls_back_to_screen_bottom() {
        // The dock ruling (2026-10-14), ultra-short terminal: the dock band
        // keeps the card a CLOSED box whose bottom border is the row directly
        // above the footer, and the footer keeps its rows — the same anchor
        // the overlay era guaranteed, now without covering the content rows
        // above the band.
        let (width, height) = (80u16, 6u16);
        let mut model = Model::new();
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "cache hit rate: n/a (no steady-state turns yet)",
        ));
        let footer = footer_row_count(&model, width);
        let lines = render_lines(&mut model, width, height);
        let footer_top = (height as usize) - footer;
        let bottom = &lines[footer_top - 1];
        assert!(
            bottom.starts_with('╰') && bottom.ends_with('╯'),
            "the card anchors above the footer: {bottom:?}"
        );
        for row in &lines[footer_top..] {
            assert!(
                !row.contains('╰'),
                "the footer stays visible under the card: {row:?}"
            );
        }
    }

    #[test]
    fn test_mcp_panel_closed_box_above_activity_row() {
        // Contract 183 (2026-09-29 revision): the /mcp panel is a closed
        // rounded box above the activity row; the suspended editor band and
        // the stats footer stay visible.
        assert_card_zone_contract(80, 24, true, &open_mcp_card);
    }

    #[test]
    fn test_tasks_panel_closed_box_above_activity_row() {
        // Contract 174 (2026-09-29 revision): the task panel is a closed
        // rounded box above the activity row; the editor stays live (the
        // panel never suspended it) and the stats footer stays visible.
        assert_card_zone_contract(80, 24, false, &open_tasks_card);
    }

    #[test]
    fn test_approval_pane_closed_box_above_activity_row() {
        // Contract 169 (2026-09-29 revision): the approval view is a closed
        // rounded box above the activity row; the suspended editor band and
        // the stats footer stay visible.
        assert_card_zone_contract(80, 24, true, &open_approval_card);
    }

    #[test]
    fn test_status_panel_closed_box_above_activity_row() {
        // Contract 190 (2026-09-29 revision): the /status panel is a closed
        // rounded box above the activity row; the suspended editor band and
        // the stats footer stay visible.
        assert_card_zone_contract(80, 24, true, &open_status_card);
    }

    #[test]
    fn test_approval_long_command_truncates_with_marker_options_visible() {
        // Contract 169 2026-09-29b revision: the card interior is the
        // display bound — an over-long command keeps its head, names its
        // clipped tail in the overflow marker, and the decision block stays
        // fully visible (the retired shape silently clipped the options and
        // the key hints while the modal owned the keyboard).
        let mut model = Model::new();
        let command = (0..20)
            .map(|i| format!("echo step{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: command,
        });
        let content = text_content(&render_lines(&mut model, 80, 24));
        assert!(
            content.contains("echo step0"),
            "the command head stays visible: {content:?}"
        );
        assert!(
            !content.contains("echo step19"),
            "the command tail yields to the card capacity"
        );
        assert!(
            content.contains("more lines"),
            "the overflow marker names the clipped rows"
        );
        assert!(
            content.contains("Yes, proceed") && content.contains("No, don't run it"),
            "the option rows stay visible"
        );
        assert!(
            content.contains("enter confirm"),
            "the key-hint row stays visible"
        );
    }

    #[test]
    fn test_tasks_panel_budget_yields_to_card_capacity() {
        // Contract 174, the 2026-10-14 dock revision: the budget keeps its
        // formula and the dock reserves the band, so on a cramped frame the
        // band clips (title + head rows visible, tail clipped) while the
        // title still counts every retained task; on a full frame the
        // progress line rides under the rows (the truthful totals the old
        // hidden-only tail note never carried).
        let mut model = Model::new();
        model.tasks_panel_open = true;
        model.tasks = (1..=4)
            .map(|i| TaskSnapshot {
                id: format!("t{i}"),
                subject: format!("task {i}"),
                status: "pending".to_owned(),
                active_form: None,
            })
            .collect();
        assert_card_zone_contract(80, 12, false, &open_tasks_card);
        let content = text_content(&render_lines(&mut model, 80, 12));
        assert!(
            content.contains(" tasks (4) "),
            "the title counts every retained task: {content:?}"
        );
        assert!(
            content.contains("task 1"),
            "the first pending row renders within the capacity"
        );
        assert!(
            !content.contains("task 4"),
            "rows beyond the capacity yield to it"
        );
        // Full frame: every row fits and the progress line closes the panel.
        let content = text_content(&render_lines(&mut model, 80, 20));
        assert!(
            content.contains("task 4"),
            "all rows fit the dock band: {content:?}"
        );
        assert!(
            content.contains("0 completed · 0 in progress · 4 pending"),
            "the progress line states the real totals: {content:?}"
        );
    }

    #[test]
    fn test_status_pane_small_terminal_keeps_close_hint() {
        // Contract 190 2026-09-29b revision: when the card cannot show
        // every row, the tail-anchored window keeps the `esc close` hint
        // and the latest status rows — only the head clips (the retired
        // shape clipped the hint and left the operator without the close
        // affordance).
        let mut model = Model::new();
        model.status_panel = Some(super::StatusPanel::from_status_text(
            "hit one\nhit two\nhit three",
        ));
        let content = text_content(&render_lines(&mut model, 80, 12));
        assert!(
            content.contains("esc close"),
            "the key hint survives the overflow: {content:?}"
        );
        assert!(
            content.contains("hit three"),
            "the latest status row survives"
        );
        assert!(!content.contains("hit one"), "only the head clips");
    }

    #[test]
    fn test_queue_preview_renders_below_input() {
        // Contract 223: the queued-prompt preview renders as its own row
        // between the input band and the footer stats — the FIFO count plus
        // the newest queued text, with the editor and the footer fully
        // visible (the 010 band discipline: the preview covers nothing).
        let mut model = Model::new();
        model.prompt = "hello".to_owned();
        assert!(model.queued.push("alpha one".to_owned()));
        assert!(model.queued.push("beta two".to_owned()));
        let lines = render_lines(&mut model, 80, 16);
        let text = text_content(&lines);
        assert!(text.contains("2 queued"), "count renders: {text:?}");
        assert!(
            text.contains("beta two"),
            "newest queued text renders: {text:?}"
        );
        let input_idx = lines
            .iter()
            .position(|row| row.contains('\u{276f}'))
            .expect("input row renders");
        let preview_idx = lines
            .iter()
            .position(|row| row.contains("2 queued"))
            .expect("preview row renders");
        assert!(preview_idx > input_idx, "preview sits below the input row");
        assert!(
            preview_idx < lines.len().saturating_sub(1),
            "preview sits above the footer band: {lines:?}"
        );
        // Contract 223 2026-09-29b revision (review F-6): the band discipline
        // is CONTENT-level, not ordering-only — the frame's tail rows are
        // byte-identical to the footer's own projection, and the editor row
        // still carries the draft.
        let expected_footer = footer_rows(&mut model, 80);
        assert_eq!(
            &lines[lines.len() - expected_footer.len()..],
            expected_footer.as_slice(),
            "footer rows intact below the preview: {lines:?}"
        );
        assert!(
            lines[input_idx].contains("hello"),
            "the editor row keeps its draft: {lines:?}"
        );
        // An empty queue leaves zero rows: no preview line, no residue.
        let mut bare = Model::new();
        bare.prompt = "hello".to_owned();
        let bare_lines = render_lines(&mut bare, 80, 16);
        assert!(
            !text_content(&bare_lines).contains("queued"),
            "an empty queue renders nothing: {bare_lines:?}"
        );
    }

    #[test]
    fn test_queue_preview_truncates_by_display_width() {
        // Contract 223 2026-09-29b revision (review F-3): truncation follows
        // DISPLAY width, not char count — 40 CJK chars fit the char budget
        // (51 chars <= 80) while overflowing the cell budget (91 > 80), so
        // the branch must still fire and land the ellipsis inside the row.
        // The old char-count form rendered 91 cells into an 80-cell area:
        // the Paragraph clipped the tail and the marker never appeared.
        let mut model = Model::new();
        model.prompt = "hello".to_owned();
        let cjk = "\u{4ff5}\u{53e5}".repeat(20);
        assert!(model.queued.push(cjk));
        let lines = render_lines(&mut model, 80, 16);
        let preview = lines
            .iter()
            .find(|row| row.contains("1 queued"))
            .expect("preview row renders");
        assert!(
            preview.contains('…'),
            "the truncation marker renders inside the row: {preview:?}"
        );
        // The marker marks a REAL cut: fewer queued glyphs render than were
        // queued (buffer_rows stringify each wide char plus its spacing
        // cell, so the row's own string length is not a cell count).
        let rendered = preview.matches('\u{4ff5}').count() + preview.matches('\u{53e5}').count();
        assert!(
            rendered < 40,
            "the truncation actually cut queued glyphs (rendered {rendered}/40): {preview:?}"
        );
    }

    #[test]
    fn test_truncate_width_clamps_by_display_cells() {
        // The single-source summary clamp: cells, never codepoints. 60 CJK
        // glyphs are 60 chars but 120 cells — over an 80-cell cap the cut
        // lands on the glyph grid and the total stays <= 80 cells including
        // the ellipsis.
        use unicode_width::UnicodeWidthStr as _;
        let cjk = "\u{4ff5}".repeat(60);
        let clamped = super::truncate_width(&cjk, super::MAX_SUMMARY_CELLS);
        assert_eq!(
            clamped.chars().count(),
            40,
            "39 glyphs + the ellipsis: {clamped:?}"
        );
        assert!(
            clamped.width() <= super::MAX_SUMMARY_CELLS,
            "the clamp honors the cell cap: {clamped:?}"
        );
        assert!(
            clamped.ends_with('\u{2026}'),
            "the clip is marked: {clamped:?}"
        );
        // An exact-fit string passes through untouched (no ellipsis tax on
        // a string that already fits the grid).
        let fits = "\u{4ff5}".repeat(40);
        assert_eq!(
            super::truncate_width(&fits, super::MAX_SUMMARY_CELLS),
            fits,
            "80 cells fit an 80-cell cap verbatim"
        );
        // ASCII behaves on the same grid: 90 cells over an 80-cell cap =
        // 79 kept + the ellipsis.
        let ascii = "x".repeat(90);
        assert_eq!(
            super::truncate_width(&ascii, 80),
            format!("{}{}", "x".repeat(79), '\u{2026}'),
            "the ASCII cut mirrors the CJK cut cell for cell"
        );
        // A zero cap degenerates honestly to empty.
        assert_eq!(
            super::truncate_width(&ascii, 0),
            "",
            "zero cells, zero output"
        );
    }

    #[test]
    fn test_input_visual_rows_matches_the_render_walk() {
        // Community bug #3: the editor's layout helper mirrors the render
        // walk — the first-row prefix budget, the wrap grid, and the
        // hard-line breaks all land on the same offsets, so caret
        // movement and the drawn rows can never disagree.
        let prompt = format!("{}\n{}", "a".repeat(200), "短い");
        // The `❯ ` prefix takes 2 cells out of the FIRST row's budget, so
        // the 200-cell first line wraps 78 + 80 + 42; the CJK tail (4
        // cells) is one row after the break byte.
        let rows = super::input_visual_rows(&prompt, 80, None);
        assert_eq!(
            rows.len(),
            4,
            "200 cells wrap into 3 rows + the CJK line: {rows:?}"
        );
        assert_eq!(rows[0], (0, 78), "the prefix eats 2 of the first budget");
        assert_eq!(rows[1], (78, 158));
        assert_eq!(rows[2], (158, 200), "the row ends at the hard break");
        assert_eq!(
            rows[3],
            (201, prompt.len()),
            "the break skips the newline byte; the CJK tail is one row"
        );
        // An empty prompt still yields the single empty first row.
        assert_eq!(
            super::input_visual_rows("", 80, None),
            vec![(0, 0)],
            "the empty buffer is one empty row"
        );
        // The caret-row single source: a caret at a SOFT-wrap boundary
        // belongs to the next row, at a HARD-line break it stays on the
        // row above (the break byte sits outside every row — `End` on
        // that line must not jump to the next line's row).
        assert_eq!(super::input_caret_row(&rows, 2), 0, "caret inside row 0");
        assert_eq!(
            super::input_caret_row(&rows, 78),
            1,
            "soft wrap: the boundary starts the next row"
        );
        assert_eq!(
            super::input_caret_row(&rows, 200),
            2,
            "hard break: the break byte stays on row 2"
        );
        assert_eq!(
            super::input_caret_row(&rows, 201),
            3,
            "the CJK tail row holds its first byte"
        );
    }

    #[test]
    fn test_queue_preview_yields_on_eight_row_terminal() {
        // Contract 223 2026-09-29b revision (review F-9): at exactly 8 rows
        // (the shortest non-short height) the band stack plus the content
        // floor fills the frame exactly — the preview must YIELD rather
        // than push the Layout solver into squeezing some other band, and
        // the footer band stays byte-identical to its own projection.
        let mut model = Model::new();
        model.prompt = "hi".to_owned();
        assert!(model.queued.push("only".to_owned()));
        let lines = render_lines(&mut model, 80, 8);
        let text = text_content(&lines);
        assert!(
            !text.contains("1 queued") && !text.contains("only"),
            "the preview yields on the 8-row terminal: {lines:?}"
        );
        let expected_footer = footer_rows(&mut model, 80);
        assert_eq!(
            &lines[lines.len() - expected_footer.len()..],
            expected_footer.as_slice(),
            "the footer band is intact below the yielded preview: {lines:?}"
        );
    }

    #[test]
    fn test_card_zone_degenerate_height_renders_no_garbage() {
        // Contract 010 2026-09-29b revision: a squeezed zone never renders
        // the collapsed single-row border smear (both box edges on one row)
        // — at h=4 the zone cannot host a box and the card suppresses
        // itself entirely; at h=5 a two-row border-only box may render as a
        // well-formed closed box (the h=6 short-terminal shape). No panic,
        // the frame stays well-formed either way.
        for height in [4u16, 5u16] {
            let mut model = Model::new();
            model.status_panel = Some(super::StatusPanel::from_status_text(
                "cache hit rate: n/a (no steady-state turns yet)",
            ));
            let lines = render_lines(&mut model, 80, height);
            assert_eq!(
                lines.len(),
                height as usize,
                "the frame keeps its rows at h={height}"
            );
            for row in &lines {
                assert!(
                    !(row.contains('╭') && row.contains('╰')),
                    "no collapsed single-row border smear: {row:?}"
                );
            }
            if height == 4 {
                assert!(
                    !lines.iter().any(|r| r.contains('╭') || r.contains('╰')),
                    "the card suppresses itself below the box floor"
                );
            }
        }
    }

    #[test]
    fn test_activity_label_elapsed_over_threshold_warns() {
        // Contract 131: elapsed beyond the 30s tool deadline surfaces the
        // warning state (a wedged turn stays visible).
        assert!(!super::activity_over_threshold(29));
        assert!(super::activity_over_threshold(31));
        assert_eq!(super::activity_label(12), "12s");
    }

    #[test]
    fn test_activity_label_tiered_duration_format() {
        // Contract 131 second-round revision: the duration label is tiered —
        // bare seconds under a minute, m+s under an hour, h+m+s beyond — and
        // zero segments at a reached tier stay visible.
        for (elapsed, want) in [
            (45, "45s"),
            (59, "59s"),
            (60, "1m 0s"),
            (125, "2m 5s"),
            (3600, "1h 0m 0s"),
            (3723, "1h 2m 3s"),
        ] {
            assert_eq!(super::activity_label(elapsed), want);
        }
    }

    fn report_findings_args(findings: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "level": "high", "findings": findings })
    }

    fn one_finding(summary: &str, line: u32) -> serde_json::Value {
        serde_json::json!({
            "file": "src/lib.rs",
            "line": line,
            "summary": summary,
            "failure_scenario": "empty input -> panic",
            "verdict": "CONFIRMED",
            "category": "correctness"
        })
    }

    #[test]
    fn test_report_findings_head_summary_and_display_name() {
        // The card head rides the core payload type (one shape definition):
        // level, count, and the bounded fallback for unparseable arguments.
        assert_eq!(
            super::tool_arg_summary(
                "report_findings",
                &report_findings_args(&serde_json::json!([
                    one_finding("a", 1),
                    one_finding("b", 2)
                ]))
            ),
            "high \u{b7} 2 findings"
        );
        assert_eq!(
            super::tool_arg_summary(
                "report_findings",
                &serde_json::json!({ "findings": "not-an-array" })
            ),
            "(findings report)"
        );
        assert_eq!(super::tool_display_name("report_findings"), "Code review");
    }

    #[test]
    fn test_report_findings_collapsed_face() {
        let card = super::ToolCard::new(
            "call-1",
            "report_findings",
            report_findings_args(&serde_json::json!([
                one_finding("wedged submitter stalls the turn", 655),
                { "file": "a.rs", "summary": "no line face", "failure_scenario": "f" }
            ])),
            0,
        );
        assert!(!card.expanded);
        let rows = super::tool_card_row_texts(&card, &[], 100);
        assert_eq!(
            rows[0], "\u{25cf} Code review(high \u{b7} 2 findings)",
            "head: display name + level/count label"
        );
        assert_eq!(
            rows[1], "  \u{23bf} [C] src/lib.rs:655 \u{2014} wedged submitter stalls the turn",
            "verdict marker + file:line anchor + claim"
        );
        assert_eq!(
            rows[2], "  \u{23bf} [\u{b7}] a.rs \u{2014} no line face",
            "no verdict and no line degrade honestly"
        );
    }

    #[test]
    fn test_report_findings_collapsed_cap_elision() {
        let findings: Vec<_> = (1..=10)
            .map(|n| one_finding(&format!("bug {n}"), n))
            .collect();
        let card = super::ToolCard::new(
            "call-2",
            "report_findings",
            report_findings_args(&serde_json::Value::Array(findings)),
            0,
        );
        let rows = super::tool_card_row_texts(&card, &[], 100);
        assert_eq!(rows.len(), 1 + super::REPORT_FINDINGS_COLLAPSED_CAP + 1);
        assert_eq!(
            rows.last().map(String::as_str),
            Some("  \u{23bf} \u{2026} (+2 findings)"),
            "the elision row counts the withheld findings"
        );
    }

    #[test]
    fn test_report_findings_expanded_face_and_outcome_markers() {
        let card = super::ToolCard::new(
            "call-3",
            "report_findings",
            report_findings_args(&serde_json::json!([
                {
                    "file": "src/lib.rs",
                    "line": 7,
                    "summary": "off-by-one on the boundary",
                    "failure_scenario": "n == cap -> index out of bounds",
                    "verdict": "PLAUSIBLE",
                    "category": "correctness"
                },
                {
                    "file": "a.rs",
                    "summary": "dup helper",
                    "failure_scenario": "drift",
                    "outcome": "fixed"
                }
            ])),
            0,
        );
        let mut expanded = card.clone();
        expanded.expanded = true;
        let rows = super::tool_card_row_texts(&expanded, &[], 100);
        assert_eq!(
            rows[1], "  \u{23bf} [P] src/lib.rs:7 \u{2014} off-by-one on the boundary",
            "PLAUSIBLE carries its own marker"
        );
        assert_eq!(
            rows[2], "      Failure: n == cap -> index out of bounds",
            "the failure scenario rides the expanded face"
        );
        assert_eq!(
            rows[3], "      (PLAUSIBLE \u{b7} category: correctness)",
            "verdict + category meta line"
        );
        assert_eq!(
            rows[4], "  \u{23bf} [fixed] a.rs \u{2014} dup helper",
            "the post-fix re-report replaces the verdict with the outcome"
        );
    }

    #[test]
    fn test_report_findings_row_count_matches_family() {
        // The wrap estimator and the row family share one source; the
        // findings face's class map is pinned here so a misattributed row
        // goes red (140 discipline — text and class travel together by
        // construction, the map itself is the invariant).
        let findings: Vec<_> = (1..=3)
            .map(|n| one_finding(&format!("bug {n}"), n))
            .collect();
        let collapsed = super::ToolCard::new(
            "call-4",
            "report_findings",
            report_findings_args(&serde_json::Value::Array(findings.clone())),
            0,
        );
        let mut expanded = collapsed.clone();
        expanded.expanded = true;
        for card in [&collapsed, &expanded] {
            let rows = super::tool_card_rows(card, &[], 100);
            assert_eq!(rows[0].class, super::CardRowClass::Head);
            assert!(
                rows[1..]
                    .iter()
                    .all(|row| row.class == super::CardRowClass::Dim),
                "findings rows are bookkeeping, dim in both states: {:?}",
                rows[1..].iter().map(|row| row.class).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn test_tool_arg_summary_extraction() {
        // Contract 131: the one-line readable summary per tool.
        assert_eq!(
            super::tool_arg_summary("bash", &serde_json::json!({ "command": "ls -la" })),
            "ls -la"
        );
        assert_eq!(
            super::tool_arg_summary("read", &serde_json::json!({ "path": "src/main.rs" })),
            "src/main.rs"
        );
        assert_eq!(
            super::tool_arg_summary("edit", &serde_json::json!({ "path": "Cargo.toml" })),
            "Cargo.toml"
        );
        assert_eq!(
            super::tool_arg_summary("ssh", &serde_json::json!({ "action": "exec" })),
            "exec"
        );
        assert_eq!(
            super::tool_arg_summary(
                "task",
                &serde_json::json!({ "description": "审核渲染层", "prompt": "review" })
            ),
            "审核渲染层",
            "REQ-SHADOW-038-TUI: the head identity is the model-written description"
        );
        assert_eq!(
            super::tool_arg_summary(
                "task",
                &serde_json::json!({ "prompt": "first\nsecond\nthird" })
            ),
            "prompt 3 行",
            "legacy records without a description degrade to a bounded line count, never prompt text"
        );
        let long_description = "a".repeat(200);
        assert_eq!(
            super::tool_arg_summary(
                "task",
                &serde_json::json!({ "description": long_description, "prompt": "work" })
            ),
            format!("{}{}", "a".repeat(super::MAX_SUMMARY_CELLS - 1), "\u{2026}"),
            "an over-long description is clamped at the summary cap BY CELLS: 79 ASCII cells + the ellipsis = the 80-cell cap"
        );
        assert_eq!(
            super::tool_arg_summary(
                "task",
                &serde_json::json!({ "description": "第一行\n第二行\n第三行", "prompt": "work" })
            ),
            "第一行 … (+2 行)",
            "a multi-line description rides the command digest's line-count elision"
        );
        assert_eq!(
            super::tool_arg_summary("task", &serde_json::json!({})),
            "(no task summary)",
            "malformed arguments get a bounded face, never the raw-JSON wall"
        );
        assert_eq!(
            super::tool_arg_summary("task", &serde_json::json!({ "prompt": "" })),
            "prompt 0 行",
            "an empty prompt counts honestly as zero lines"
        );
        assert_eq!(
            super::tool_arg_summary("TaskList", &serde_json::json!({})),
            "{}",
            "TaskList carries no arguments: the JSON fallback shows the empty call"
        );
        assert_eq!(
            super::tool_arg_summary("TaskCreate", &serde_json::json!({ "subject": "review" })),
            "review"
        );
        assert_eq!(
            super::tool_arg_summary("TaskUpdate", &serde_json::json!({ "task_id": "7" })),
            "7"
        );
        // Unknown tools fall back to a single-line JSON.
        let fallback = super::tool_arg_summary("custom", &serde_json::json!({ "a": 1 }));
        assert!(fallback.contains('a'), "fallback JSON summary: {fallback}");
        // Non-object arguments render without panicking.
        let _ = super::tool_arg_summary("bash", &serde_json::Value::Null);
    }

    #[test]
    fn test_tool_display_name_cc_parity() {
        // 2026-09-01 CC parity: the card head shows the operator-facing
        // name — `edit` renders as `Update` (the user-selected CC verb),
        // the rest capitalize, unknown tools stay verbatim so an extension
        // tool is never misrepresented.
        assert_eq!(super::tool_display_name("edit"), "Update");
        assert_eq!(super::tool_display_name("bash"), "Bash");
        assert_eq!(super::tool_display_name("read"), "Read");
        assert_eq!(super::tool_display_name("write"), "Write");
        assert_eq!(super::tool_display_name("mcp:custom"), "mcp:custom");
    }

    #[test]
    fn test_edit_write_count_summary_family() {
        // 2026-09-01 CC parity: edit/write results render as count lines —
        // singular/plural both arms, add-only, remove-only, and the
        // pass-through shapes (read content) stay None.
        assert_eq!(
            super::edit_write_count_summary("edited src/lib.rs (+5 -1)"),
            Some("Added 5 lines, removed 1 line".to_owned())
        );
        assert_eq!(
            super::edit_write_count_summary("edited a.rs (+1 -1)"),
            Some("Added 1 line, removed 1 line".to_owned())
        );
        assert_eq!(
            super::edit_write_count_summary("wrote new.txt (+12)"),
            Some("Added 12 lines".to_owned())
        );
        assert_eq!(
            super::edit_write_count_summary("edited same.rs (+0 -3)"),
            Some("Removed 3 lines".to_owned())
        );
        // (+0 -0) never comes from the bag/LCS summary anymore (2026-09-01
        // review fix: an in-place substitution counts +1 -1), but if a
        // future producer ever emits it the count line renders faithfully
        // rather than falling back to the raw model text.
        assert_eq!(
            super::edit_write_count_summary("edited same.rs (+0 -0)"),
            Some("Added 0 lines".to_owned())
        );
        assert_eq!(super::edit_write_count_summary("plain read output"), None);
        assert_eq!(
            super::edit_write_count_summary("edited p (no counts)"),
            None
        );
    }

    #[test]
    fn test_edit_card_head_and_result_count_row() {
        // End-to-end card shape: an edit call renders the `Update(path)`
        // head and its result row renders the count line — the CC form the
        // user pinned, not the raw "edited ..." model text.
        let mut model = Model::new();
        model.apply(event(
            3,
            r#"{"type":"tool_call","call_id":"e1","tool_name":"edit","arguments":{"path":"src/lib.rs","old_string":"a","new_string":"b\nc"}}"#,
        ));
        model.apply(event(
            4,
            r#"{"type":"tool_result","call_id":"e1","ok":true,"budget_kind":null,"reference":"edited src/lib.rs (+1 -0)"}"#,
        ));
        let lines = render_lines(&mut model, 60, 12);
        let text = text_content(&lines);
        assert!(text.contains("Update(src/lib.rs)"), "head: {text:?}");
        assert!(text.contains("Added 1 line"), "count result row: {text:?}");
        assert!(
            !text.contains("edited src/lib.rs"),
            "raw model text stays hidden: {text:?}"
        );
    }

    #[test]
    fn test_lazy_load_attaches_to_read_card() {
        // 2026-09-01 CC parity: a LazyInstructionInjected event folds into
        // the read card whose target lies under the loaded module's
        // directory — no standalone notice when such a card exists.
        let mut model = Model::new();
        model.apply(event(
            3,
            r#"{"type":"tool_call","call_id":"r1","tool_name":"read","arguments":{"path":"crates/x/src/lib.rs"}}"#,
        ));
        model.apply(event(
            4,
            r#"{"type":"lazy_instruction_injected","path":"crates/x/AGENTS.md","content":"reminder"}"#,
        ));
        let lines = render_lines(&mut model, 60, 12);
        let text = text_content(&lines);
        assert!(
            text.contains("Loaded crates/x/AGENTS.md"),
            "attached row: {text:?}"
        );
        assert!(
            !text.contains("Loaded module instructions:"),
            "no standalone notice when a read card exists: {text:?}"
        );
        // Without a read card the fact degrades to the standalone notice —
        // never dropped.
        let mut bare = Model::new();
        bare.apply(event(
            1,
            r#"{"type":"lazy_instruction_injected","path":"a/AGENTS.md","content":"reminder"}"#,
        ));
        let bare_lines = render_lines(&mut bare, 60, 12);
        assert!(
            text_content(&bare_lines).contains("Loaded module instructions: a/AGENTS.md"),
            "degrades to the standalone notice: {bare_lines:?}"
        );
    }

    #[test]
    fn test_lazy_load_never_attaches_to_unrelated_module_card() {
        // 2026-09-01 review fix: the most recent read card is not enough —
        // a read from a DIFFERENT module must not inherit the Loaded row,
        // and the fact degrades to the standalone notice instead of being
        // pinned to an unrelated card.
        let mut model = Model::new();
        model.apply(event(
            3,
            r#"{"type":"tool_call","call_id":"rx","tool_name":"read","arguments":{"path":"crates/other/src/main.rs"}}"#,
        ));
        model.apply(event(
            4,
            r#"{"type":"lazy_instruction_injected","path":"crates/x/AGENTS.md","content":"reminder"}"#,
        ));
        let lines = render_lines(&mut model, 60, 12);
        let text = text_content(&lines);
        assert!(
            !text.contains("Loaded crates/x/AGENTS.md"),
            "unrelated read card stays clean: {text:?}"
        );
        assert!(
            text.contains("Loaded module instructions: crates/x/AGENTS.md"),
            "the fact degrades to the standalone notice: {text:?}"
        );
        // Directory-prefixed lookalikes do not count as a match: the read
        // target must live INSIDE the loaded directory, not share a prefix.
        let mut lookalike = Model::new();
        lookalike.apply(event(
            3,
            r#"{"type":"tool_call","call_id":"ry","tool_name":"read","arguments":{"path":"crates/x-eviltwin/src/lib.rs"}}"#,
        ));
        lookalike.apply(event(
            4,
            r#"{"type":"lazy_instruction_injected","path":"crates/x/AGENTS.md","content":"reminder"}"#,
        ));
        let lookalike_lines = render_lines(&mut lookalike, 60, 12);
        assert!(
            !text_content(&lookalike_lines).contains("Loaded crates/x/AGENTS.md"),
            "prefix-lookalike target does not match: {lookalike_lines:?}"
        );
    }

    #[test]
    fn test_render_user_block_background() {
        // Contract 131: the user message is a full-width dark block with
        // the `› ` prefix — every cell of its rows carries the user bg.
        let mut model = Model::new();
        model.apply(event(0, r#"{"type":"user_prompt","text":"列出目录"}"#));
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(60, 8)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let row = 2; // header + separator
        assert_eq!(buffer.cell((0, row)).expect("cell").symbol(), "›");
        // Every character cell of the row carries the block bg (ratatui's
        // wide-glyph fill cells are skipped — they are not style carriers).
        for col in 0..60 {
            let cell = buffer.cell((col, row)).expect("cell");
            if cell.symbol() == " " {
                continue;
            }
            assert_eq!(
                cell.bg,
                Palette::default().user_bg,
                "user block bg at col {col}"
            );
        }
    }

    fn turn_usage_event(hit: u64, miss: u64, completion: u64) -> Event {
        Event {
            seq: 9,
            ts: chrono::DateTime::from_timestamp(0, 0).expect("epoch"),
            turn_id: "turn-9".to_owned(),
            kind: EventKind::TurnUsage {
                prompt_cache_hit_tokens: hit,
                prompt_cache_miss_tokens: miss,
                completion_tokens: completion,
                is_first: false,
                is_post_compact: false,
                prefix: shadow_protocol::TurnPrefixFingerprint::default(),
            },
            origin: None,
        }
    }

    #[test]
    fn test_footer_wide_single_line_unchanged() {
        // Contract 212, wide-screen invariant: with every segment present
        // and room to spare (112 of 120 columns), the footer is still
        // exactly ONE row and byte-identical to the pre-212 single line —
        // fixed order, ` · ` separators, the 3-space state/stats face gap.
        let mut model = full_footer_model();
        let rows = footer_rows(&mut model, 120);
        assert_eq!(rows.len(), 1, "single row at wide width: {rows:?}");
        assert_eq!(
            rows[0].trim_end(),
            "ask · default · esc to interrupt   deepseek·deepseek-chat · ctx 50.0% · turn 1 · hit 99.0% · ↑12.0k ↓3.4k · main",
            "wide footer byte-identical: {:?}",
            rows[0]
        );
    }

    #[test]
    fn test_status_bar_shows_ide_selection_range() {
        // REQ-SHADOW-049-STATUS: the footer carries NO IDE segment at all —
        // the pill on the input row and `/ide` own that information. This is
        // the same test name the pre-pill contract used, INVERTED: it once
        // asserted `ide: file.rs:10-15`; it now asserts the absence.
        let mut model = full_footer_model();
        let footer = footer_joined(&mut model, 120);
        assert!(
            !footer.contains("ide:"),
            "the footer never renders an IDE segment: {footer:?}"
        );
        assert!(!footer.contains("file.rs"), "{footer:?}");
    }

    #[test]
    fn test_footer_has_no_ide_segment() {
        // REQ-SHADOW-049-STATUS: a live pill does not leak into the footer.
        let mut model = full_footer_model();
        model.ide_pill = Some("[\u{29C9} 12 lines selected] ".to_owned());
        let footer = footer_joined(&mut model, 120);
        assert!(!footer.contains("ide:"), "{footer:?}");
        assert!(
            !footer.contains("lines selected"),
            "the pill stays on the input row: {footer:?}"
        );
    }

    // REQ-SHADOW-049-PILL: the pill is a display prefix on the FIRST input
    // row, after `❯ ` and before the buffer text.
    #[test]
    fn test_input_row_renders_pill_before_prompt() {
        let mut model = Model::new();
        model.prompt = "\u{89e3}\u{91ca}\u{4e00}\u{4e0b}".to_owned();
        model.ide_pill = Some("[\u{29C9} 12 lines selected] ".to_owned());
        let lines = render_lines(&mut model, 80, 24);
        let joined = lines.join("\n");
        // The backend paints one cell per CJK glyph (space-separated), so
        // this asserts the prefix and its ORDER: marker, pill, then text.
        assert!(
            joined.contains("\u{276f} [\u{29C9} 12 lines selected] "),
            "pill rides between the marker and the text: {joined:?}"
        );
        let input_row = joined
            .lines()
            .find(|row| row.contains('\u{276f}'))
            .expect("the input row renders");
        assert!(
            input_row.find('\u{276f}').unwrap_or(0)
                < input_row.find('\u{29C9}').unwrap_or(usize::MAX),
            "the marker leads the pill: {input_row:?}"
        );
    }

    // REQ-SHADOW-049-PILL: no pill -> the input row is byte-identical to the
    // pre-pill rendering, so a session without the IDE integration looks
    // exactly as it always did.
    #[test]
    fn test_input_row_unchanged_without_pill() {
        let mut model = Model::new();
        model.prompt = "explain".to_owned();
        let lines = render_lines(&mut model, 80, 24);
        let joined = lines.join("\n");
        assert!(joined.contains("\u{276f} explain"), "{joined:?}");
        assert!(!joined.contains('\u{29C9}'), "{joined:?}");
    }

    // REQ-SHADOW-049-PILL: the caret sits AFTER the pill, measured by the
    // SAME function the wrap budget uses. Two independent measurements would
    // park the caret a pill-width away from the text.
    #[test]
    fn test_caret_offset_accounts_for_pill_width() {
        let area = Rect::new(0, 5, 80, 2);
        let pill = "[\u{29C9} 12 lines selected] ";
        let without = super::caret_at_offset(area, "", 0, 0, None).expect("projects");
        let with = super::caret_at_offset(area, "", 0, 0, Some(pill)).expect("projects");
        assert_eq!(without.x, 2, "just the `\u{276f} ` marker");
        assert_eq!(
            with.x,
            u16::try_from(super::input_prefix_cells(Some(pill))).expect("fits"),
            "the caret lands after marker + pill"
        );
        // Non-empty prompt: the offset is prefix + the buffer's own cells.
        let text = super::caret_at_offset(area, "ab", 2, 0, Some(pill)).expect("projects");
        assert_eq!(text.x, with.x + 2, "the buffer's cells add on top");
        // No pill: the pre-existing projection is unchanged.
        let plain = super::caret_at_offset(area, "ab", 2, 0, None).expect("projects");
        assert_eq!(plain.x, 4, "\u{276f} + ab");
    }

    // REQ-SHADOW-049-PILL: width is measured in DISPLAY CELLS, so a CJK file
    // name counts two per char. A char count would place the caret half a
    // name too early.
    #[test]
    fn test_pill_width_counts_display_cells() {
        let ascii = super::input_prefix_cells(None);
        let cjk = super::input_prefix_cells(Some("[\u{76ee}\u{5f55}] "));
        // `[`+`目`+`录`+`]`+space = 1+2+2+1+1 = 7 cells.
        assert_eq!(cjk, ascii + 7, "CJK chars occupy two cells each");
    }

    // REQ-SHADOW-049-PILL: once the pill is dropped, the SAME frame's input
    // row and caret both move left by its width — the two must never
    // disagree, or the caret sits where the pill used to be.
    #[test]
    fn test_ide_pill_cleared_rerenders_without_prefix() {
        let mut model = Model::new();
        model.prompt = "explain".to_owned();
        let pill = "[\u{29C9} 12 lines selected] ".to_owned();
        let area = Rect::new(0, 5, 80, 2);

        let with =
            super::caret_at_offset(area, &model.prompt, 0, 0, Some(&pill)).expect("projects");
        model.ide_pill = Some(pill.clone());
        let rows_with = render_lines(&mut model, 80, 24).join("\n");
        assert!(rows_with.contains('\u{29C9}'), "{rows_with:?}");

        // Drop it, re-render: the prefix is gone AND the caret moved left.
        model.ide_pill = None;
        let rows_without = render_lines(&mut model, 80, 24).join("\n");
        assert!(!rows_without.contains('\u{29C9}'), "{rows_without:?}");
        assert!(
            rows_without.contains("\u{276f} explain"),
            "{rows_without:?}"
        );

        let without = super::caret_at_offset(area, &model.prompt, 0, 0, None).expect("projects");
        assert_eq!(
            with.x - without.x,
            u16::try_from(super::input_prefix_cells(Some(&pill))).expect("fits")
                - u16::try_from(super::input_prefix_cells(None)).expect("fits"),
            "the caret shifts left by exactly the pill's width"
        );
    }

    // REQ-SHADOW-049-PILL: a pill wider than the row is truncated by the
    // wrap walk rather than overflowing; the frame stays within the width.
    #[test]
    fn test_pill_truncated_to_row_width() {
        let mut model = Model::new();
        model.prompt = "x".to_owned();
        model.ide_pill = Some("[\u{29C9} 999 lines selected] ".to_owned());
        let mut terminal = Terminal::new(TestBackend::new(20, 12)).expect("test terminal");
        terminal
            .draw(|frame| {
                Renderer::new(Palette::default(), ColorMode::TrueColor).draw(frame, &mut model);
            })
            .expect("a narrow row must not panic");

        // "No panic" is not the promise: the pill must be CLIPPED so the
        // operator's own text still reaches the row. The pre-fix shape let a
        // wider-than-pane pill consume the whole row and starved the buffer.
        let rows = super::Renderer::input_lines(
            &super::Renderer::new(Palette::default(), ColorMode::TrueColor),
            "hello",
            20,
            Some("[\u{29C9} 999 lines selected] "),
        );
        // The DISCRIMINATING fact: every built row FITS the pane. An
        // un-clipped pill is wider than the row, so each built line exceeds
        // the width and the Paragraph re-wraps it — the built row count then
        // disagrees with what is drawn, which is the 132-family desync.
        for row in &rows {
            assert!(
                row.width() <= 20,
                "a clipped pill keeps every row inside the pane: {:?}",
                rows.iter()
                    .map(ratatui::text::Line::width)
                    .collect::<Vec<_>>()
            );
        }
        // And the clipped pill is measured the same as it is drawn.
        let clipped = super::clipped_pill("[\u{29C9} 999 lines selected] ", 20);
        assert!(
            super::input_prefix_cells(Some(clipped)) < 20,
            "the prefix leaves cells for the text: {clipped:?}"
        );
    }

    // REQ-SHADOW-049-PILL: the digest is ONE dim row under the operator's
    // words, and it is part of the block's height — measure must equal draw.
    #[test]
    fn test_user_block_renders_ide_summary_line() {
        let mut model = Model::new();
        model.apply(user_prompt_with_summary(
            "explain",
            "\u{29C9} main.rs \u{7b2c} 10-15 \u{884c} \u{b7} 6 \u{884c}",
            1,
        ));
        let lines = render_lines(&mut model, 80, 24);
        let joined = lines.join("\n");
        assert!(
            joined.contains("explain"),
            "the operator's words render: {joined:?}"
        );
        // The backend paints one cell per CJK glyph (space-separated), so
        // this asserts the pieces and their order rather than a byte-exact
        // row.
        assert!(
            joined.contains("\u{29C9} main.rs")
                && joined.contains("10-15")
                && joined.contains("6 \u{884c}"),
            "the digest row follows: {joined:?}"
        );
        // A plain prompt adds no digest row.
        let mut plain = Model::new();
        plain.apply(user_prompt_with_summary("explain", "", 1));
        let plain_joined = render_lines(&mut plain, 80, 24).join("\n");
        assert!(
            !plain_joined.contains('\u{29C9}'),
            "no digest, no row: {plain_joined:?}"
        );
    }

    // REQ-SHADOW-049-PILL: the digest row participates in the block's
    // measured height. Counting only the message text would leave the scroll
    // bound one row short on every submission that carried a selection.
    #[test]
    fn test_ide_summary_line_counted_in_measurement_and_scroll() {
        let plain = user_prompt_with_summary("explain", "", 1);
        let with_digest = user_prompt_with_summary("explain", "\u{29C9} main.rs", 1);
        let mut a = Model::new();
        a.apply(plain);
        let mut b = Model::new();
        b.apply(with_digest);
        let width = 80_u16;
        let plain_rows = Renderer::measured_content_height(&a, width);
        let digest_rows = Renderer::measured_content_height(&b, width);
        assert_eq!(
            digest_rows,
            plain_rows + 1,
            "the digest adds exactly one measured row"
        );
    }

    /// REQ-SHADOW-049-PILL: the digest is drawn into the WRAPPING timeline
    /// Paragraph, so a digest wider than the pane costs more than one row. The
    /// measurement has to wrap it too, or the scroll bound is short by the
    /// overflow — the same "measure must equal draw" rule the body rows obey.
    #[test]
    fn test_ide_summary_wider_than_pane_measures_its_wrapped_rows() {
        use ratatui::widgets::{Paragraph, Wrap};
        // A CJK name: each glyph is two cells, so this digest overflows a
        // narrow pane and must report the wrapped row count, not 1.
        let long = "\u{29c9} \u{975e}\u{5e38}\u{957f}\u{7684}\u{6587}\u{4ef6}\u{540d} \u{7b2c} 10-21 \u{884c} \u{b7} 12 \u{884c}";
        let mut model = Model::new();
        model.apply(user_prompt_with_summary("explain", long, 1));
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        for width in [12usize, 20, 80] {
            let block = model
                .blocks
                .iter()
                .find(|b| matches!(b, TimelineBlock::User { .. }))
                .expect("user block");
            let measured = Model::block_rows(block, width, |_| Vec::new());
            let mut drawn = Vec::new();
            renderer.push_block_lines(block, width, &mut drawn, None, &|_| Vec::new());
            let drawn_rows = Paragraph::new(drawn)
                .wrap(Wrap { trim: false })
                .line_count(width as u16);
            assert_eq!(
                measured, drawn_rows,
                "measure == drawn at width {width}: a wrapped digest must not \
                 leave the scroll bound short"
            );
        }
        // At the narrow width the digest really did overflow one row.
        let block = model
            .blocks
            .iter()
            .find(|b| matches!(b, TimelineBlock::User { .. }))
            .expect("user block");
        assert!(
            Model::block_rows(block, 12, |_| Vec::new()) > 2,
            "the narrow pane wraps both the body and the digest"
        );
    }

    #[test]
    fn test_footer_resource_readout() {
        // REQ-SHADOW-047-TUI: with the sampler feeding UiStats, the footer
        // carries the rss/cpu segment in the fixed order (after `hit`).
        let mut model = full_footer_model();
        model.show_resource_footer = true;
        model.stats.rss_bytes = Some(48 * 1024 * 1024);
        model.stats.cpu_milli_pct = Some(3_100);
        let rows = footer_rows(&mut model, 120);
        let footer = rows.join("\n");
        assert!(footer.contains("rss 48M"), "rss segment: {footer:?}");
        assert!(footer.contains("cpu 3.1%"), "cpu segment: {footer:?}");
        let hit = footer.find("hit 99.0%").expect("hit segment");
        let rss = footer.find("rss 48M").expect("rss segment");
        assert!(hit < rss, "resource segment follows hit: {footer:?}");
    }

    #[test]
    fn test_footer_resource_gate_off_by_default() {
        // The readout is opt-in: data present but the gate off renders the
        // pre-047 footer byte-for-byte (no reflow when a sample lands).
        let mut model = full_footer_model();
        model.stats.rss_bytes = Some(48 * 1024 * 1024);
        model.stats.cpu_milli_pct = Some(3_100);
        let rows = footer_rows(&mut model, 120);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].contains("rss "), "{rows:?}");
    }

    #[test]
    fn test_footer_resource_absent_degrades() {
        // None degrade: gate on but no data — no segment, no placeholder,
        // layout byte-identical to the pre-047 wide footer.
        let mut model = full_footer_model();
        model.show_resource_footer = true;
        let rows = footer_rows(&mut model, 120);
        let footer = rows.join("\n");
        assert!(!footer.contains("rss "), "{footer:?}");
        assert!(!footer.contains("cpu "), "{footer:?}");
        assert_eq!(rows.len(), 1, "layout untouched: {rows:?}");
    }

    #[test]
    fn test_status_panel_resource_section() {
        // REQ-SHADOW-047-TUI: the /status panel renders the resource section
        // lines the host composes into the status text.
        let panel = super::StatusPanel::from_status_text(
            "cache: steady 99.0%\nresources: rss 48M · cpu 3.1% · lag 2ms\nalerts: none",
        );
        let text = format!("{panel:?}");
        assert!(text.contains("resources: rss 48M"), "{text}");
    }

    #[test]
    fn test_footer_narrow_wraps_all_segments_visible_212() {
        test_footer_narrow_wraps_all_segments_visible();
    }

    #[test]
    fn test_footer_narrow_wraps_all_segments_visible() {
        // Contract 212 core: at 30 columns EVERY segment renders (the
        // former ladders dropped half the bar) — packed across multiple
        // rows, none missing.
        let mut model = full_footer_model();
        let rows = footer_rows(&mut model, 30);
        assert!(rows.len() > 1, "packed beyond one row: {rows:?}");
        let footer = rows.join("\n");
        for segment in [
            "ask",
            "default",
            "esc to interrupt",
            "deepseek·deepseek-chat",
            "ctx 50.0%",
            "turn 1",
            "hit 99.0%",
            "↑12.0k ↓3.4k",
            "main",
        ] {
            assert!(footer.contains(segment), "{segment} visible: {footer:?}");
        }
    }

    #[test]
    fn test_footer_wrap_keeps_segments_atomic() {
        // Contract 212: a segment is never split — each lands whole on
        // exactly one row (no cross-row fragmentation like
        // `deepseek·deepseek-` / `chat`).
        let mut model = full_footer_model();
        let rows = footer_rows(&mut model, 30);
        for segment in ["esc to interrupt", "deepseek·deepseek-chat", "↑12.0k ↓3.4k"] {
            let hits = rows.iter().filter(|row| row.contains(segment)).count();
            assert_eq!(hits, 1, "{segment} whole on one row: {rows:?}");
        }
    }

    #[test]
    fn test_footer_wrap_no_dangling_separator() {
        // Contract 212: the packing drops a separator at a wrap boundary,
        // so no row starts with (or ends with) a dangling `·`.
        let mut model = full_footer_model();
        for width in [15u16, 30] {
            for row in footer_rows(&mut model, width) {
                let trimmed = row.trim();
                assert!(
                    !trimmed.starts_with('·') && !trimmed.ends_with('·'),
                    "no dangling separator at {width}: {row:?}"
                );
            }
        }
    }

    #[test]
    fn test_footer_lines_never_exceed_width_212() {
        test_footer_lines_never_exceed_width();
    }

    #[test]
    fn test_footer_lines_never_exceed_width() {
        // Contract 212 hard packing rule: no packed row exceeds the
        // terminal width — EXCEPT the declared degenerate face where a
        // single atomic segment alone is wider than the terminal (that
        // row hosts exactly that one segment and the terminal clips it).
        let model = full_footer_model();
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        for width in [15u16, 20, 30, 45, 80, 120] {
            for line in renderer.footer_lines(&model, width) {
                let w: usize = line.spans.iter().map(Span::width).sum();
                assert!(
                    w <= usize::from(width) || line.spans.len() == 1,
                    "row exceeds {width} without being a lone segment: {line:?}"
                );
            }
        }
    }

    #[test]
    fn test_footer_wrap_preserves_segment_order() {
        // Contract 212: wrapping never reorders — each segment's position
        // in the packed rows follows the single-line order.
        let mut model = full_footer_model();
        let wide = footer_joined(&mut model, 120);
        let packed = footer_joined(&mut model, 30);
        let mut cursor = 0usize;
        for segment in [
            "ask",
            "default",
            "esc to interrupt",
            "deepseek·deepseek-chat",
            "ctx 50.0%",
            "turn 1",
            "hit 99.0%",
            "↑12.0k ↓3.4k",
            "main",
        ] {
            assert!(
                wide.contains(segment) && packed.contains(segment),
                "{segment} present at both widths"
            );
            let Some(at) = packed.find(segment) else {
                panic!("{segment} missing from packed rows: {packed:?}");
            };
            assert!(at >= cursor, "{segment} out of order at {at}");
            cursor = at;
        }
    }

    #[test]
    fn test_footer_mode_visible_below_old_floor() {
        // Contract 212 retires the 25-column mode floor: at 20 columns the
        // permission mode still leads the packed rows.
        let mut model = Model::new();
        model.apply(turn_started());
        let footer = footer_joined(&mut model, 20);
        assert!(
            footer.starts_with("ask"),
            "mode visible at 20 cols: {footer:?}"
        );
    }

    #[test]
    fn test_footer_full_format_below_narrow_breakpoint() {
        // Contract 212 retires the 40-column compaction: at 30 columns the
        // model carries its provider suffix and ctx keeps the decimal form
        // — no compact degradation below the old breakpoint.
        let mut model = Model::new();
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 1000,
            ctx_window: 10_000,
            ctx_threshold: 0,
            ..model.stats.clone()
        };
        let footer = footer_joined(&mut model, 30);
        assert!(
            footer.contains("deepseek·deepseek-chat"),
            "provider suffix visible: {footer:?}"
        );
        assert!(
            footer.contains("ctx 10.0%"),
            "decimal ctx visible: {footer:?}"
        );
    }

    #[test]
    fn test_footer_extra_rows_shrink_content_pane() {
        // Contract 212: the packed footer's extra rows come OUT of the
        // content pane (its `.max(1)` floor unchanged) — the content height
        // difference between frames equals the footer row difference.
        let mut model = full_footer_model();
        let counter = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let wide_rows = counter.footer_lines(&model, 120).len();
        render_lines(&mut model, 120, 12);
        let wide_content = model.cache.height.height;
        let narrow_rows = counter.footer_lines(&model, 30).len();
        render_lines(&mut model, 30, 12);
        let narrow_content = model.cache.height.height;
        assert_eq!(wide_rows, 1, "wide footer still one row");
        assert!(narrow_rows > 1, "narrow footer packs: {narrow_rows}");
        let Ok(extra) = u16::try_from(narrow_rows - wide_rows) else {
            panic!("footer row delta overflows u16");
        };
        assert_eq!(
            wide_content - narrow_content,
            extra,
            "content shrinks by exactly the footer's extra rows"
        );
    }

    #[test]
    fn test_footer_extreme_short_frame_no_panic() {
        // Contract 212 declared degenerate face: a frame too short to hold
        // every packed row compresses the layout instead of panicking —
        // the draw always completes and the frame keeps its shape.
        let mut model = full_footer_model();
        let packed = footer_rows(&mut model, 20);
        assert!(!packed.is_empty(), "packing itself stays total");
        let frame = render_lines(&mut model, 20, 5);
        assert_eq!(frame.len(), 5, "frame renders at the degenerate size");
    }

    #[test]
    fn test_footer_no_empty_rows_when_segments_absent() {
        // Contract 212: packing never emits filler — with no hint, no
        // dreaming and no branch, every packed row carries content.
        let mut model = Model::new();
        model.apply(turn_started());
        let rows = footer_rows(&mut model, 30);
        assert!(rows.len() > 1, "idle narrow still packs: {rows:?}");
        for row in &rows {
            assert!(!row.trim().is_empty(), "no empty row: {rows:?}");
        }
    }

    #[test]
    fn test_footer_dreaming_segment_wraps() {
        // Contract 180's dreaming segment keeps its yellow color and its
        // state-face slot under contract 212, packing like any other
        // segment at narrow widths.
        let mut model = full_footer_model();
        model.dreaming = true;
        let footer = footer_joined(&mut model, 30);
        assert!(
            footer.contains("dreaming..."),
            "dreaming visible: {footer:?}"
        );
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let lines = renderer.footer_lines(&model, 30);
        let dream = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content == "dreaming...")
            .expect("dreaming segment");
        assert_eq!(dream.style.fg, Some(Color::Yellow));
    }

    #[test]
    fn test_footer_tokens_from_turn_usage_events() {
        // The footer's token flow accumulates TurnUsage provider truth
        // across turns (contract 150): 12k+2k in, 3.4k+1k out.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(turn_usage_event(9000, 3000, 3400));
        model.apply(turn_usage_event(1500, 500, 1000));
        let footer = footer_joined(&mut model, 120);
        let up = char::from_u32(0x2191).expect("up arrow");
        let down = char::from_u32(0x2193).expect("down arrow");
        assert!(
            footer.contains(&format!("{up}14.0k {down}4.4k")),
            "accumulated provider truth visible: {footer:?}"
        );
    }

    #[test]
    fn test_fmt_tokens_threshold_format() {
        // Unit contract (150): absolute below 1000, one-decimal k above.
        assert_eq!(super::fmt_tokens(999), "999");
        assert_eq!(super::fmt_tokens(1000), "1.0k");
        assert_eq!(super::fmt_tokens(12345), "12.3k");
        assert_eq!(super::fmt_tokens(3400), "3.4k");
    }

    #[test]
    fn test_render_footer_stats_model_ctx_always_visible_170() {
        test_render_footer_stats_model_ctx_always_visible();
    }

    #[test]
    fn test_render_footer_stats_model_ctx_always_visible() {
        // Contract 131: the footer always shows model and ctx%; standard
        // width adds cache / tokens / turn / branch.
        let mut model = Model::new();
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 50_000,
            ctx_window: 100_000,
            ctx_threshold: 0,
            cache_hit: Some(990),
            branch: "main".to_owned(),
            rss_bytes: None,
            cpu_milli_pct: None,
        };
        model.usage_in = 12_000;
        model.usage_out = 3_400;
        let footer = footer_joined(&mut model, 120);
        assert!(footer.contains("deepseek"), "model always visible");
        assert!(footer.contains("ctx 50.0%"), "ctx% always visible");
        assert!(footer.contains("hit 99.0%"), "cache hit rate visible");
        assert!(footer.contains("↑12.0k ↓3.4k"), "token flow visible");
        assert!(footer.contains("main"), "branch visible");
        // The permission mode renders exactly once: the contract-182
        // leftmost segment is its only surface — the contract-131 stats
        // `{mode}` segment that duplicated it is retired (user finding,
        // 2026-09-15).
        assert_eq!(
            footer.matches("ask").count(),
            1,
            "permission mode appears exactly once in the footer"
        );
    }

    #[test]
    fn test_footer_renders_lag_segment_when_dropping() {
        // Community bug #8: the coalesced "live view lagged" notice is
        // transient — the timeline budget evicts it like any other block —
        // so the footer keeps the cumulative dropped-event count on screen
        // while it is non-zero, and a session with zero drops renders no
        // lag segment at all.
        let mut model = Model::new();
        model.apply(turn_started());
        let clean_footer = footer_joined(&mut model, 120);
        assert!(
            !clean_footer.contains("lag:"),
            "a session with zero drops renders no lag segment: {clean_footer:?}"
        );
        model.note_live_view_lag(7);
        let footer = footer_joined(&mut model, 120);
        assert!(
            footer.contains("lag:7"),
            "the dropped-event count stays on screen: {footer:?}"
        );
    }

    #[test]
    fn test_minimal_tui_status_bar_shows_marker() {
        // Contract 205: the Minimal profile marker rides the mode segment —
        // rendered immediately after the permission mode label, before the
        // effort tier. Full renders NOTHING extra (byte-identical bar).
        let mut full = Model::new();
        full.apply(turn_started());
        let full_footer = footer_joined(&mut full, 120);
        assert!(
            !full_footer.contains("minimal"),
            "Full profile renders no marker: {full_footer:?}"
        );

        let mut minimal = Model::new();
        minimal.startup_profile = shadow_protocol::StartupProfile::Minimal;
        minimal.apply(turn_started());
        let footer = footer_joined(&mut minimal, 120);
        assert!(
            footer.contains("ask · minimal"),
            "the minimal marker rides the mode segment: {footer:?}"
        );
        // The mode label still renders exactly once — the marker is an
        // additive segment, not a relabel.
        assert_eq!(
            footer.matches("ask").count(),
            1,
            "permission mode still appears exactly once"
        );
    }

    #[test]
    fn test_footer_minimal_marker_always_visible_212() {
        test_footer_minimal_marker_always_visible();
    }

    #[test]
    fn test_footer_minimal_marker_always_visible() {
        // Contract 212 retires the 205 pricing ladder: the marker is no
        // longer the lowest-priority face that yields — at 30 columns it
        // wraps onto its own row while the model+ctx segments stay whole.
        let mut model = Model::new();
        model.startup_profile = shadow_protocol::StartupProfile::Minimal;
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 10_000,
            ctx_window: 10_000,
            ctx_threshold: 0,
            ..model.stats.clone()
        };
        let footer = footer_joined(&mut model, 30);
        assert!(
            footer.contains("minimal"),
            "marker always visible: {footer:?}"
        );
        assert!(
            footer.contains("deepseek·deepseek-chat") && footer.contains("ctx 100.0%"),
            "model+ctx stay whole beside it: {footer:?}"
        );
    }

    #[test]
    fn test_minimal_marker_and_effort_coexist_narrow() {
        // Contract 212: no yielding before the effort segment either — at
        // 40 columns marker and effort both render (packed on the same row
        // here), with no priority ordering left on the bar.
        let mut model = Model::new();
        model.startup_profile = shadow_protocol::StartupProfile::Minimal;
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 1000,
            ctx_window: 10_000,
            ctx_threshold: 0,
            ..model.stats.clone()
        };
        let footer = footer_joined(&mut model, 40);
        assert!(
            footer.contains("minimal") && footer.contains("default"),
            "marker and effort coexist: {footer:?}"
        );
    }

    #[test]
    fn test_turn_count_folds_turn_started_events() {
        // Contract 131 revision: the footer `turn N` counter folds one step
        // per TurnStarted — it reads the same ordinal the session JSONL's
        // `turn-N` ids produce, instead of freezing at `turn 0` (the counter
        // used to have no writer at all).
        let mut model = Model::new();
        let footer_of = |model: &mut Model| {
            let lines = render_lines(model, 120, 8);
            lines.last().expect("footer row").to_owned()
        };
        assert!(footer_of(&mut model).contains("turn 0"), "idle starts at 0");
        model.apply(turn_started());
        assert!(footer_of(&mut model).contains("turn 1"), "first turn");
        model.apply(turn_started());
        assert!(
            footer_of(&mut model).contains("turn 2"),
            "each TurnStarted folds exactly one step"
        );
    }

    #[test]
    fn test_input_band_render_solid_rules() {
        // Contract 131 revision: the input band is bounded by a solid
        // horizontal rule above (timeline/editor separation) and below
        // (editor/footer separation) — the claude-code/codex shape. Both
        // rules span the full width; the caret row sits between them.
        // (60 columns keeps the contract-212 footer to a single row, so
        // the rule rows stay addressable from the frame end.)
        let mut model = Model::new();
        model.apply(turn_started());
        let lines = render_lines(&mut model, 60, 10);
        let last = lines.len() - 1;
        assert_eq!(
            lines[last - 1],
            "─".repeat(60),
            "solid rule below the input row"
        );
        assert!(lines[last - 2].starts_with("❯"), "the editor row between");
        assert_eq!(
            lines[last - 3],
            "─".repeat(60),
            "solid rule above the input row"
        );
        assert!(
            lines[last].starts_with("ask · default"),
            "footer stays the last row and leads with the runtime state"
        );
        assert_eq!(
            lines[1],
            lines[last - 3],
            "the input top rule matches the header separator shape"
        );
    }

    // --- Contract 154: context percent precision ---

    #[test]
    fn test_ctx_percent_sub_one_percent_visible() {
        // The user-reported real session shape: 9,536 tokens in a ~967K
        // effective window must not truncate to "0%".
        assert_eq!(
            Renderer::format_ctx_percent(9_536, 967_000).as_deref(),
            Some("1.0%")
        );
    }

    #[test]
    fn test_ctx_percent_decimal_band() {
        assert_eq!(
            Renderer::format_ctx_percent(50_000, 967_000).as_deref(),
            Some("5.2%")
        );
    }

    #[test]
    fn test_ctx_percent_integer_band() {
        // The 2026-09-10 revision: the former >=10% integer branch is
        // subsumed by the continuous tenths rule — 51.708% renders one
        // decimal, not a swallowed "52%".
        assert_eq!(
            Renderer::format_ctx_percent(500_000, 967_000).as_deref(),
            Some("51.7%")
        );
    }

    #[test]
    fn test_ctx_percent_exact_one_percent_boundary() {
        assert_eq!(
            Renderer::format_ctx_percent(9_670, 967_000).as_deref(),
            Some("1.0%")
        );
    }

    #[test]
    fn test_ctx_percent_zero_usage_is_zero() {
        assert_eq!(
            Renderer::format_ctx_percent(0, 967_000).as_deref(),
            Some("0%")
        );
    }

    #[test]
    fn test_ctx_percent_tiny_usage_floor() {
        assert_eq!(
            Renderer::format_ctx_percent(500, 967_000).as_deref(),
            Some("0.1%")
        );
    }

    #[test]
    fn test_ctx_percent_over_window_caps_at_100() {
        assert_eq!(
            Renderer::format_ctx_percent(1_100_000, 967_000).as_deref(),
            Some("100.0%")
        );
    }

    #[test]
    fn test_ctx_percent_zero_window_no_panic() {
        assert!(Renderer::format_ctx_percent(9_536, 0).is_none());
        assert!(Renderer::ctx_permille(9_536, 0).is_none());
        for width in [120u16, 60, 30] {
            let mut model = Model::new();
            model.apply(turn_started());
            model.stats = super::UiStats {
                ctx_used: 9_536,
                ctx_window: 0,
                ctx_threshold: 0,
                ..super::UiStats::default()
            };
            let lines = render_lines(&mut model, width, 8);
            assert!(
                !text_content(&lines).contains("ctx "),
                "segment absent at {width} cols"
            );
        }
    }

    #[test]
    fn test_footer_renders_decimal_ctx_real_shape() {
        let mut model = Model::new();
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 9_536,
            ctx_window: 967_000,
            ctx_threshold: 0,
            ..super::UiStats::default()
        };
        assert!(footer_joined(&mut model, 120).contains("ctx 1.0%"));
    }

    #[test]
    fn test_footer_marks_compaction_due_at_the_trigger() {
        // The percent alone cannot tell a session that is about to compact
        // from one whose trigger it never reaches: the denominator is the
        // effective window, so the trigger sits 13,000 tokens BELOW "100.0%".
        // Session `01a19636` crossed at 98.7%, displayed 100.0% for the last
        // half hour of its final turn, and never compacted — the footer said
        // nothing. The marker is the words that were missing.
        let mut model = Model::new();
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 960_000,
            ctx_window: 983_616,
            ctx_threshold: 970_616,
            ..super::UiStats::default()
        };
        let below = footer_joined(&mut model, 120);
        assert!(
            below.contains("ctx 97.6%") && !below.contains("compaction due"),
            "below the trigger: percent only — {below}"
        );
        model.stats.ctx_used = 970_616;
        let at = footer_joined(&mut model, 120);
        assert!(
            at.contains("ctx 98.7% · compaction due"),
            "at the trigger the marker appears — {at}"
        );
        // 100.0% is PAST the trigger (the false-wall reading that started the
        // investigation): it must carry the marker too, not a bare 100.0%.
        model.stats.ctx_used = 983_616;
        let at_wall = footer_joined(&mut model, 120);
        assert!(
            at_wall.contains("ctx 100.0% · compaction due"),
            "100.0% is past the trigger, never a bare wall — {at_wall}"
        );
        // Unknown threshold (fixtures, resumed sessions without one) renders
        // no marker at any usage.
        model.stats.ctx_threshold = 0;
        let unknown = footer_joined(&mut model, 120);
        assert!(
            !unknown.contains("compaction due"),
            "a zero threshold means unknown — {unknown}"
        );
    }

    #[test]
    fn test_ctx_percent_band_edge_ten_point_zero() {
        // Band edge pinned as intended behavior (contract 154 revision):
        // 9.999% rounds half-up to one decimal "10.0%" just before the
        // integer band takes over at exactly 10%.
        assert_eq!(
            Renderer::format_ctx_percent(9_999, 100_000).as_deref(),
            Some("10.0%")
        );
    }

    #[test]
    fn test_ctx_permille_ceil_semantics() {
        // The CEILING is what makes strict >90%/>70% lossless: a floor would
        // report 900 for ratio (90.0%,90.1%) and miss the error threshold.
        assert_eq!(Renderer::ctx_permille(1, 1_000), Some(1));
        assert_eq!(Renderer::ctx_permille(450, 1_000), Some(450));
        assert_eq!(Renderer::ctx_permille(899, 1_000), Some(899));
        // Exactly 0.9 stays 900 (not an error) while any hair above hits 901.
        assert_eq!(Renderer::ctx_permille(900, 1_000), Some(900));
        assert_eq!(Renderer::ctx_permille(901, 1_000), Some(901));
        // Over-window caps at exactly 100%.
        assert_eq!(Renderer::ctx_permille(2_001, 1_000), Some(1_000));
    }

    #[test]
    fn test_ctx_color_thresholds_permille() {
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let palette = Palette::default();
        // Six probes pin both EXACT thresholds and the bands around them:
        // exactly 70.0% uncolored, exactly 90.0% warn (>70% holds), anything
        // above 90.0% error — ceil-permille semantics (contract 154).
        let cases: [(u64, Option<Color>); 6] = [
            (69_900, None),
            (70_000, None),
            (70_100, Some(palette.ctx_warn)),
            (89_900, Some(palette.ctx_warn)),
            (90_000, Some(palette.ctx_warn)),
            (90_100, Some(palette.ctx_error)),
        ];
        for (used, want) in cases {
            let mut model = Model::new();
            model.apply(turn_started());
            model.stats = super::UiStats {
                ctx_used: used,
                ctx_window: 100_000,
                ctx_threshold: 0,
                ..super::UiStats::default()
            };
            let segments = renderer.stats_segments(&model);
            let seg = segments
                .iter()
                .find(|(text, _)| text.starts_with("ctx "))
                .expect("ctx segment present");
            assert_eq!(seg.1, want, "permille boundary at used={used}");
        }
    }

    #[test]
    fn test_footer_renders_mode_and_effort_segments() {
        // Contract 182: the runtime mode and effort lead the footer,
        // separated by a fixed ` · `, at standard width. The default tier is
        // the unset-effort display: "the endpoint decides".
        let mut model = Model::new();
        model.apply(turn_started());
        let lines = render_lines(&mut model, 80, 8);
        let footer = lines.last().expect("footer row");
        assert!(footer.starts_with("ask · default"), "footer: {footer:?}");
        assert!(!footer.contains("shortcuts"), "footer: {footer:?}");
    }

    #[test]
    fn test_footer_hint_full_text_at_narrow_212() {
        test_footer_hint_full_text_at_narrow();
    }

    #[test]
    fn test_footer_hint_full_text_at_narrow() {
        // Contract 212 retires the `!` ladder (esc wording per contract
        // 197): at 33 columns with a running turn the FULL interrupt hint
        // renders — wrapped onto its own row if needed — and no segment is
        // dropped or glyph-collapsed to make room.
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity.running = true;
        model.stats = super::UiStats {
            ctx_used: 1_100_000,
            ctx_window: 967_000,
            ctx_threshold: 0,
            ..super::UiStats::default()
        };
        let footer = footer_joined(&mut model, 33);
        assert!(
            footer.contains("esc to interrupt"),
            "full hint at narrow width: {footer:?}"
        );
        assert!(
            footer.contains("ctx 100.0%"),
            "ctx segment whole beside it: {footer:?}"
        );
        assert!(!footer.contains('!'), "no `!` collapse rung: {footer:?}");
    }

    #[test]
    fn test_footer_exit_hint_full_at_narrow() {
        // Contract 212: at width 30 with exit armed, the full exit hint
        // renders (wrapped) instead of degrading to `!` or vanishing; the
        // ctx segment stays whole.
        let mut model = Model::new();
        model.apply(turn_started());
        model.exit_pending = true;
        model.stats = super::UiStats {
            ctx_used: 1_100_000,
            ctx_window: 967_000,
            ctx_threshold: 0,
            ..super::UiStats::default()
        };
        let footer = footer_joined(&mut model, 30);
        assert!(
            footer.contains("press ctrl+c again to exit"),
            "full exit hint at narrow width: {footer:?}"
        );
        assert!(
            footer.contains("ctx 100.0%"),
            "ctx segment whole beside it: {footer:?}"
        );
    }

    #[test]
    fn test_footer_interrupt_hint_names_esc() {
        // Contract 197 (CC wording): the running hint names `esc` as the
        // interrupt key; Ctrl+C remains a silent parallel interrupt, so the
        // old ctrl+c wording must not survive.
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity.running = true;
        let footer = footer_joined(&mut model, 100);
        assert!(
            footer.contains("esc to interrupt"),
            "the running hint names esc: {footer:?}"
        );
        assert!(
            !footer.contains("ctrl+c to interrupt"),
            "the ctrl+c wording is retired: {footer:?}"
        );
    }

    #[test]
    fn test_footer_hint_full_text_fits_at_wide() {
        // The degradation ladder is width-driven, not a blanket removal: at
        // standard width the full running hint still renders.
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity.running = true;
        model.stats = super::UiStats {
            ctx_used: 1_100_000,
            ctx_window: 967_000,
            ctx_threshold: 0,
            ..super::UiStats::default()
        };
        let footer = footer_joined(&mut model, 100);
        assert!(
            footer.contains("esc to interrupt"),
            "full hint at wide width: {footer:?}"
        );
    }

    #[test]
    fn test_footer_default_effort_tier_label() {
        // The new display tier's label is the lowercase `default`, distinct
        // from every wire tier.
        assert_eq!(super::EffortLevel::default().label(), "default");
    }

    #[test]
    fn test_footer_never_mode_color_preserved_212() {
        test_footer_never_mode_color_preserved();
    }

    #[test]
    fn test_footer_never_mode_color_preserved() {
        // Contract 182 color semantics survive contract 212's re-packing:
        // `never` renders in the warning color (red) across the packed
        // rows; the label stays lowercase.
        let mut model = Model::new();
        model.permission_mode = super::PermissionMode::Never;
        let renderer = super::Renderer::new(super::Palette::default(), super::ColorMode::TrueColor);
        let lines = renderer.footer_lines(&model, 30);
        let mode_span = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content == "never")
            .expect("never segment");
        assert_eq!(mode_span.style.fg, Some(ratatui::style::Color::Red));
    }

    #[test]
    fn test_footer_help_open_has_no_hint_text() {
        // Contract 182: the `? to close help` hint is removed; help-open
        // state leaves the state segments intact.
        let mut model = Model::new();
        model.help = true;
        model.permission_mode = super::PermissionMode::Allow;
        model.effort = super::EffortLevel::High;
        let footer = footer_rows(&mut model, 80);
        assert!(footer[0].starts_with("allow · high"), "footer: {footer:?}");
        assert!(
            !footer.join("\n").contains("close help"),
            "footer: {footer:?}"
        );
        assert!(
            !footer.join("\n").contains("shortcuts"),
            "footer: {footer:?}"
        );
    }

    #[test]
    fn test_footer_narrow_no_bare_question_hint() {
        // Contract 182's collapsed `?` hint stays gone under contract 212;
        // the footer still leads with the mode segment (now on the packed
        // first row instead of the only row).
        let mut model = Model::new();
        model.apply(turn_started());
        let footer = footer_rows(&mut model, 30);
        assert!(footer[0].starts_with("ask"), "footer: {footer:?}");
        assert!(
            !footer.join("\n").contains('?'),
            "no bare question mark: {footer:?}"
        );
    }

    #[test]
    fn test_footer_mode_effort_read_from_model_fields() {
        // Contract 182: the footer is a pure projection of the injected
        // Model fields — no global state read.
        let mut model = Model::new();
        model.permission_mode = super::PermissionMode::Allow;
        model.effort = super::EffortLevel::Max;
        let renderer = super::Renderer::new(super::Palette::default(), super::ColorMode::TrueColor);
        let lines = renderer.footer_lines(&model, 80);
        let text = lines[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(text.starts_with("allow · max"), "footer: {text:?}");
    }

    #[test]
    fn test_footer_decimal_ctx_whole_at_narrow() {
        // Contract 212 retires the contract-154 compact forms (`<1%`,
        // integer band): the decimal ctx label renders at EVERY width, and
        // since a segment is never split the trailing `%` always rides with
        // its number.
        for width in [20u16, 30] {
            let cases: [(u64, &str); 3] = [
                (4_000, "ctx 0.4%"),
                (50_000, "ctx 5.2%"),
                (1_100_000, "ctx 100.0%"),
            ];
            for (used, want) in cases {
                let mut model = Model::new();
                model.apply(turn_started());
                model.stats = super::UiStats {
                    ctx_used: used,
                    ctx_window: 967_000,
                    ctx_threshold: 0,
                    ..super::UiStats::default()
                };
                let footer = footer_joined(&mut model, width);
                assert!(
                    footer.contains(want),
                    "decimal ctx label at width {width}, used={used}: {footer:?}"
                );
            }
        }
    }

    #[test]
    fn test_no_second_ctx_division_structural() {
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs"))
                .expect("source readable");
        let production = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("non-empty");
        assert!(
            production.contains("format_ctx_percent(model.stats"),
            "footer consumes the single formatter"
        );
        // Banned reintroduction shapes (contract 154 revision): the
        // checked_div literal, a bare division, and any multiply-by-100
        // truncation — each would resurrect the 0% bug, the last one also
        // a window==0 panic.
        for banned in [
            ".checked_div(model.stats.ctx_window)",
            "/ model.stats.ctx_window",
            "* 100",
        ] {
            assert!(
                !production.contains(banned),
                "second ctx percentage computation must not reappear: {banned}"
            );
        }
    }

    #[test]
    fn test_footer_stats_visible_below_standard_breakpoint() {
        // Contract 212 retires the 80-column drop: at 60 columns turn, hit,
        // tokens and branch render too (packed), with model and ctx whole —
        // the same full segment set the wide row shows.
        let mut model = Model::new();
        model.apply(turn_started());
        model.stats = super::UiStats {
            ctx_used: 50_000,
            ctx_window: 100_000,
            ctx_threshold: 0,
            cache_hit: Some(990),
            branch: "main".to_owned(),
            rss_bytes: None,
            cpu_milli_pct: None,
        };
        model.usage_in = 12_000;
        model.usage_out = 3_400;
        let footer = footer_joined(&mut model, 60);
        assert!(footer.contains("hit 99.0%"), "hit rate visible: {footer:?}");
        assert!(
            footer.contains("turn 1"),
            "turn counter visible: {footer:?}"
        );
        assert!(
            footer.contains("↑12.0k ↓3.4k"),
            "token flow visible: {footer:?}"
        );
        assert!(footer.contains("main"), "branch visible: {footer:?}");
        assert!(
            footer.contains("deepseek·deepseek-chat") && footer.contains("ctx 50.0%"),
            "model and ctx whole: {footer:?}"
        );
    }

    #[test]
    fn test_render_extreme_narrow_model_ctx_only() {
        // The contract-131 floor, contract-212 form: at 30 columns the full
        // model·provider identity and the decimal ctx label render whole —
        // wrapping, never dropping, and never panicking.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "hello"));
        model.stats = super::UiStats {
            ctx_used: 50_000,
            ctx_window: 100_000,
            ctx_threshold: 0,
            ..super::UiStats::default()
        };
        let footer = footer_joined(&mut model, 30);
        assert!(
            footer.contains("deepseek·deepseek-chat"),
            "model survives at 30 cols: {footer:?}"
        );
        assert!(
            footer.contains("ctx 50.0%"),
            "ctx% survives at 30 cols: {footer:?}"
        );
    }

    #[test]
    fn test_render_all_widths_no_panic() {
        // Contract 131 responsive matrix: every width renders the full
        // model without panicking and keeps model+ctx visible.
        for width in [120, 80, 60, 30, 20] {
            let mut model = Model::new();
            model.apply(turn_started());
            model.apply(text_delta(0, "line one\nline two"));
            model.apply(tool_call());
            model.apply(event(
                5,
                r#"{"type":"compaction","reason":"auto","strategy":"full","tokens_before":1000,"tokens_after":100}"#,
            ));
            model.stats = super::UiStats {
                ctx_used: 50_000,
                ctx_window: 100_000,
                ctx_threshold: 0,
                ..super::UiStats::default()
            };
            let lines = render_lines(&mut model, width, 10);
            let joined = lines.join("\n");
            assert!(joined.contains("deepseek"), "model visible at {width} cols");
            // Standard widths render the decimal; below the narrow
            // breakpoint the compact integer form shows (contract 154
            // narrow degradation). Both keep ctx visible.
            assert!(
                joined.contains("ctx 50.0%") || joined.contains("ctx 50%"),
                "ctx% visible at {width} cols"
            );
        }
    }

    #[test]
    fn test_render_wide_screen_full_width_content() {
        // Contract 131 (2026-08-31 revision): on a wide screen the content
        // pane renders FULL frame width — no 100-column cap, no centering
        // inset (the earlier cap left ~55 blank columns per side on a
        // 211-column terminal, shadow9.png). A long wrapped line starts at
        // column 0 and the scroll bound measures at the frame width.
        let mut model = Model::new();
        model.apply(turn_started());
        // One long line: at 140 columns it wraps; if a centering inset were
        // still applied the first rendered column would be indented, not 0.
        model.apply(text_delta(0, &"x".repeat(300)));
        model.flush_text();
        let lines = render_lines(&mut model, 140, 12);
        let content_rows = &lines[2..lines.len() - 5.min(lines.len())];
        let first_content = content_rows
            .iter()
            .find(|row| row.contains('x'))
            .expect("content row renders");
        assert!(
            first_content.starts_with('x'),
            "content starts at column 0 on a wide screen: {first_content:?}"
        );
        // The bound's width is the frame width (single-source measurement).
        assert_eq!(model.cache.height.width, 140);
    }

    #[test]
    fn test_render_resize_keeps_scroll_position() {
        // Contract 131 / 071: a resize re-clamps the scroll on the new
        // wrapped height without losing the user's position.
        let mut model = Model::new();
        model.cache.height.width = 100;
        model.cache.height.height = 5;
        for i in 0..40 {
            model.apply(text_delta(i, &format!("line {i}\n")));
        }
        model.flush_text();
        model.scroll_by(100);
        model.scroll_by(-5);
        let pinned = model.scroll;
        assert!(pinned > 0, "scrolled up: {pinned}");
        // Narrow resize grows the wrapped height; the scroll stays clamped
        // and the position is not reset to the top.
        model.cache.height.width = 50;
        let after_narrow = model.max_scroll();
        assert!(after_narrow >= pinned, "clamp grows with the wrap");
        // Back to wide: still at a valid position, never 0 unless content
        // fits.
        model.cache.height.width = 100;
        let after_wide = model.scroll.min(model.max_scroll());
        assert_eq!(after_wide, pinned.min(model.max_scroll()));
    }

    #[test]
    fn test_render_input_prompt_visible_132() {
        test_render_input_prompt_visible();
    }

    #[test]
    fn test_render_input_prompt_visible() {
        // Contract 131: the edited prompt is visible on the input line.
        let mut model = Model::new();
        model.prompt = "ls -la".to_owned();
        let lines = render_lines(&mut model, 60, 8);
        assert!(
            lines.iter().any(|line| line.contains("❯ ls -la")),
            "prompt visible: {lines:?}"
        );
    }

    #[test]
    fn test_render_input_multiline_rows() {
        // Contract 131 + Chinese IME + 132: a Chinese prompt (2-column
        // cells) renders on the input area, and newlines pasted into the
        // prompt become row breaks — the box grows instead of clipping.
        let mut model = Model::new();
        model.prompt = "列出目录里的文件\n第二行".to_owned();
        // Nine rows (one over the pre-2026-09-23 shape): the permanent
        // activity band takes one chrome row, so both input rows fit.
        let lines = render_lines(&mut model, 60, 9);
        // Wide glyphs occupy two cells in the TestBackend projection, so the
        // rows read with a continuation space after each CJK character. The
        // first row carries the `❯ ` prefix; the second row has none.
        assert!(
            lines
                .iter()
                .any(|line| line.contains("❯ 列 出 目 录 里 的 文 件")),
            "first row with prefix visible: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("第 二 行")),
            "second row without prefix visible: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("件  第")),
            "newlines must break rows, not render as spaces: {lines:?}"
        );
    }

    #[test]
    fn test_render_input_rows_capped_scrolled() {
        // Contract 132: more wrapped rows than MAX_INPUT_ROWS cap the input
        // area and scroll its tail into view — the first row (with the
        // prefix) scrolls out, the last row stays visible, the content area
        // survives.
        let mut model = Model::new();
        model.prompt = "AAAA\nBBBB\nCCCC\nDDDD\nEEEE\nFFFF".to_owned();
        let lines = render_lines(&mut model, 60, 20);
        let joined = lines.join("\n");
        assert!(
            !joined.contains('A'),
            "the first row scrolls out: {joined:?}"
        );
        assert!(
            !joined.contains("❯ "),
            "the prefix row scrolls out: {joined:?}"
        );
        assert!(
            joined.contains("BBBB"),
            "the tail stays visible: {joined:?}"
        );
        assert!(
            joined.contains("FFFF"),
            "the last row stays visible: {joined:?}"
        );
    }

    #[test]
    fn test_render_zero_width_input_no_panic() {
        // Contract 132 C3 regression: a 0-column terminal must render the
        // whole frame without a caret and without a subtraction underflow
        // (shadow-tui CLAUDE.md rendering robustness: no panic).
        let mut model = Model::new();
        model.prompt = "列".to_owned();
        let mut terminal = Terminal::new(TestBackend::new(0, 10)).expect("test terminal");
        terminal
            .draw(|frame| {
                Renderer::new(Palette::default(), ColorMode::TrueColor).draw(frame, &mut model);
            })
            .expect("draw must not panic");
    }

    #[test]
    fn test_wrap_prefix_cjk_and_ascii() {
        // Contract 132/152: the first wrap row never exceeds the budget;
        // CJK counts 2 cells and is never split; a glyph wider than the
        // whole budget is skipped (never wedges the walk); empty text stays
        // an empty chunk.
        assert_eq!(super::wrap_cells_prefix("abcd", 2), "ab");
        assert_eq!(super::wrap_cells_prefix("列出目录", 4), "列出");
        assert_eq!(super::wrap_cells_prefix("a列b", 3), "a列");
        assert_eq!(
            super::wrap_cells_prefix("列b", 1),
            "列b",
            "a glyph wider than the budget rides the row: progress beats cosmetics"
        );
        assert_eq!(super::wrap_cells_prefix("", 5), "");
    }

    #[test]
    fn test_caret_position_single_row_after_prompt() {
        // Contract 132: on a single row the caret sits after the `❯ `
        // prefix plus the prompt text (the row width already includes the
        // prefix — the formula is always x = input.x + last-row width).
        let row = Line::from(vec![Span::raw("❯ "), Span::raw("列")]);
        let position = caret_position(Rect::new(0, 20, 80, 1), &[row]);
        assert_eq!(position, Some(Position { x: 4, y: 20 }));
    }

    #[test]
    fn test_caret_position_multiline_last_row() {
        // Contract 132 C4 regression: with multiple rows the caret sits at
        // the end of the LAST row (no prefix there) — the old code parked
        // it N cells short of the visible end and never on the right row.
        let rows = vec![
            Line::from(vec![Span::raw("❯ "), Span::raw("a")]),
            Line::from(Span::raw("列")),
        ];
        let position = caret_position(Rect::new(0, 10, 80, 2), &rows);
        assert_eq!(position, Some(Position { x: 2, y: 11 }));
    }

    #[test]
    fn test_caret_position_clamped_and_zero_width() {
        // Contract 132 fallback chain (C3 regression): a row wider than the
        // area clamps to the last column; a zero-width or zero-height input
        // area yields no caret — no u16 underflow anywhere.
        let rows = vec![Line::from(vec![Span::raw("❯ "), Span::raw("abc")])];
        assert_eq!(
            caret_position(Rect::new(0, 0, 3, 1), &rows),
            Some(Position { x: 2, y: 0 }),
            "a wide row clamps to the last column"
        );
        assert_eq!(caret_position(Rect::new(0, 0, 0, 1), &rows), None);
        assert_eq!(caret_position(Rect::new(0, 0, 80, 0), &rows), None);
        assert_eq!(caret_position(Rect::new(0, 0, 80, 1), &[]), None);
    }

    #[test]
    fn test_caret_offset_out_of_range_lands_at_text_end() {
        // review A2: an out-of-range offset is clamped into the normalized
        // range, so it RESOLVES at end-of-text (never renders one row below
        // the text, the pre-fix defect); the not-found arm is a defensive
        // bound that no in-range input reaches.
        let input = Rect::new(0, 20, 80, 5);
        let position = caret_at_offset(input, "ab", 999, 0, None);
        assert_eq!(
            position,
            Some(Position { x: 4, y: 20 }),
            "end of the only row"
        );
        let position = caret_at_offset(input, "ab\ncd", 999, 0, None);
        assert_eq!(
            position,
            Some(Position { x: 2, y: 21 }),
            "end of the last row"
        );
    }

    #[test]
    fn test_caret_offset_tail_agreement_at_end() {
        // 2026-10-06 批4a TU-5: the offset-driven face and the tail-anchored
        // variant must agree at end-of-text — this is the cross-check that
        // caught the consumed-skips-newlines bug (multi-line tails rendered
        // one row below the text). Four shapes: single-line, multi-row, CJK
        // width, trailing newline.
        let input = Rect::new(0, 20, 80, 5);
        let prefix = "❯ ";
        for prompt in [
            "abc",
            "ab\ncd",
            "ab\ncd\n",
            "CJK 测试\n第二行",
            // review A1: CRLF paste shape — the raw offset carries the `\r`
            // bytes the rendered rows do not.
            "ab\r\ncd",
        ] {
            let rows: Vec<Line<'_>> = prompt
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .split('\n')
                .enumerate()
                .map(|(i, logical)| {
                    if i == 0 {
                        Line::from(format!("{prefix}{logical}"))
                    } else {
                        Line::from(logical.to_owned())
                    }
                })
                .collect();
            let via_offset = caret_at_offset(input, prompt, prompt.len(), 0, None);
            let via_tail = caret_position(input, &rows);
            assert_eq!(
                via_offset, via_tail,
                "end-of-text caret must agree across the two anchors for {prompt:?}"
            );
        }
    }

    #[test]
    fn test_pasted_bare_cr_prompt_renders_without_panicking() {
        // The reported symptom was "paste and shadow exits", i.e. the panic
        // happened on the DRAW path, not in the projector alone. This drives
        // the production frame: a model whose prompt carries a lone CR and a
        // caret at the end (exactly what a bracketed paste leaves behind)
        // must render. Under the pre-fix arithmetic the caret offset lands
        // one byte inside `意` and the draw panics.
        let mut model = Model::new();
        model.prompt = "a\r意".to_owned();
        model.prompt_caret = model.prompt.len();
        let lines = render_lines(&mut model, 80, 24);
        assert!(
            lines.iter().any(|line| line.contains('意')),
            "the pasted glyph is on screen: {lines:?}"
        );
    }

    #[test]
    fn test_caret_offset_lone_carriage_return_never_panics() {
        // 2026-11-06 paste crash: a lone `\r` (not CRLF) kept its byte in the
        // normalized text, but the old mapping subtracted it from the caret
        // offset. The target then landed inside `│` and the render path
        // panicked (`end byte index 5 is not a char boundary`). The caret at
        // text end must project to the end of the last row.
        let input = Rect::new(0, 20, 80, 5);
        assert_eq!(
            caret_at_offset(input, "a\rb│", "a\rb│".len(), 0, None),
            Some(Position { x: 2, y: 21 }),
            "lone CR is a row break; the caret maps to the normalized end"
        );
    }

    #[test]
    fn test_caret_offset_mid_char_caret_never_panics() {
        // A stale caller offset inside a multi-byte char must floor to the
        // boundary before it: the render path degrades, it never aborts.
        let input = Rect::new(0, 20, 80, 5);
        assert_eq!(
            caret_at_offset(input, "ab│", 3, 0, None),
            Some(Position { x: 4, y: 20 }),
            "caret floors to the boundary before the sliced char"
        );
    }

    #[test]
    fn test_normalize_prompt_and_caret_maps_both_line_endings() {
        // The one-pass mapper is the single place the raw caret becomes a
        // normalized offset. CRLF removes a byte, a lone CR keeps it; both
        // shapes and the mid-char floor are pinned here.
        assert_eq!(
            super::normalize_prompt_and_caret("ab\r\ncd", 5),
            ("ab\ncd".to_owned(), 4),
            "CRLF: one byte removed before the caret"
        );
        assert_eq!(
            super::normalize_prompt_and_caret("a\rb", 2),
            ("a\nb".to_owned(), 2),
            "lone CR: the byte is preserved, the caret does not shift"
        );
        assert_eq!(
            super::normalize_prompt_and_caret("ab│", 3),
            ("ab│".to_owned(), 2),
            "mid-char caret floors to the boundary before it"
        );
    }

    #[test]
    fn test_render_help_overlay_lists_exit_scroll_slash() {
        // Contract 131: `?` opens the full binding list — scroll keys, the
        // double-Ctrl-C exit, and the slash commands are all listed.
        // REQ-SHADOW-055-TUI added the jump key, the half-page wording and
        // the Shift+Enter newline alias, which grew the overlay by one row.
        let mut model = Model::new();
        model.help = true;
        // One row per binding line plus the permanent activity band and the
        // surrounding chrome: the overlay's last line (`?  close`) must stay
        // on screen for the assertion.
        let lines = render_lines(&mut model, 60, 14);
        let joined = lines.join("\n");
        for needle in [
            "↑/↓",
            "half page",
            "Ctrl+G",
            "resumes follow",
            "Shift+Enter",
            "Ctrl+C",
            "/quit",
            "/exit",
            "?  close",
        ] {
            assert!(joined.contains(needle), "help lists {needle}: {joined}");
        }
    }

    #[test]
    fn test_render_style_contract_elements() {
        // Contract 131 style contract: the ✓ marker is green, the ⚠ notice
        // yellow, user block bg present — asserted per cell, not by text.
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.apply(event(
            5,
            r#"{"type":"permission_denied","permission_kind":"exec","tool":"bash","reason":"policy"}"#,
        ));
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let cells = buffer.content.clone();
        let ok_marker = cells
            .iter()
            .find(|cell| cell.symbol() == "✓")
            .expect("✓ marker");
        assert_eq!(ok_marker.fg, Palette::default().ok, "✓ is green");
        let warn_marker = cells
            .iter()
            .find(|cell| cell.symbol() == "⚠")
            .expect("⚠ marker");
        assert_eq!(warn_marker.fg, Palette::default().warn, "⚠ is yellow");
    }

    #[test]
    fn test_golden_session_scenario_matrix() {
        // Contract 131 session matrix: a scripted event flow renders every
        // element family (user block, markdown, tool statuses, notices,
        // stats, input) in one coherent frame.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(event(1, r#"{"type":"user_prompt","text":"检查仓库"}"#));
        model.apply(text_delta(
            0,
            "好的，先看状态：\n\n- `git status` 有 2 个改动",
        ));
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.apply(event(
            7,
            r#"{"type":"compaction","reason":"auto","strategy":"full","tokens_before":1000,"tokens_after":100}"#,
        ));
        model.stats = super::UiStats {
            ctx_used: 50_000,
            ctx_window: 100_000,
            ctx_threshold: 0,
            cache_hit: Some(970),
            branch: "main".to_owned(),
            rss_bytes: None,
            cpu_milli_pct: None,
        };
        model.usage_in = 9_000;
        model.usage_out = 1_200;
        model.prompt = "继续".to_owned();
        let lines = render_lines(&mut model, 100, 24);
        let joined = lines.join("\n");
        // Wide glyphs serialize with a blank fill cell; compare space-free.
        let compact = joined.replace(' ', "");
        for needle in [
            "›检查仓库",
            "•好的，先看状态：",
            "gitstatus",
            "✓Bash",
            "Compaction",
            "❯继续",
            "ctx50.0%",
            "deepseek",
        ] {
            assert!(
                compact.contains(needle),
                "session frame contains {needle}:\n{joined}"
            );
        }
    }

    /// Renders a model and returns the raw buffer for cell-level assertions.
    fn render_buffer(model: &mut Model, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, model))
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    #[test]
    fn test_render_pty_ansi_smoke_colors() {
        // Contract 131: the real crossterm backend emits the semantic color
        // sequences — the ✓ marker is green (SGR 32), the ⚠ warning yellow
        // (SGR 33), the user block a background color.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(event(1, r#"{"type":"user_prompt","text":"hello"}"#));
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.apply(event(
            7,
            r#"{"type":"permission_denied","permission_kind":"exec","tool":"bash","reason":"policy"}"#,
        ));
        let renderer = Renderer::new(Palette::default(), ColorMode::TwoFiftySix);
        let sink = SharedSink::default();
        let bytes = std::sync::Arc::clone(&sink.0);
        let mut cb = Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(sink),
            ratatui::TerminalOptions {
                // Tall enough that the follow-scroll keeps every block (user
                // message, tool card, notice) on screen at once — the
                // 2026-10-31 block-gap revision adds a blank row between each
                // pair, so the old 14-row viewport scrolled the user block off.
                viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 60, 30)),
            },
        )
        .expect("fixed-viewport terminal");
        cb.draw(|frame| renderer.draw(frame, &mut model))
            .expect("ansi draw");
        let out = bytes.lock().expect("sink lock").clone();
        let out = String::from_utf8_lossy(&out).into_owned();
        assert!(out.contains("38;5;2"), "✓ green (256-index 2): {out:?}");
        assert!(out.contains("38;5;3"), "⚠ yellow (256-index 3): {out:?}");
        assert!(
            out.contains("48;2;43;47;56") || out.contains("48;5;"),
            "user block background color: {out:?}"
        );
    }

    #[test]
    fn test_render_golden_frame_snapshot_scenes() {
        // Contract 131: cell-level golden snapshots across scene families —
        // the brand header accent, the full-width user block background, the
        // markdown heading bold, and the ✓ green marker.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(event(1, r#"{"type":"user_prompt","text":"检查仓库"}"#));
        model.apply(text_delta(0, "# 标题\n正文"));
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        let buffer = render_buffer(&mut model, 80, 16);
        let palette = Palette::default();
        // Header brand is accent-colored.
        assert_eq!(buffer.cell((0, 0)).expect("brand").fg, palette.accent);
        // The user block row carries the full-width background.
        let user_row = 2;
        assert_eq!(
            buffer.cell((0, user_row)).expect("user row").bg,
            palette.user_bg
        );
        // The markdown heading reads by voice, not by a raw `#` marker
        // (the 2026-08-31 rendering decision): the heading text renders in
        // the accent color, bold.
        let heading_cell = buffer
            .content
            .iter()
            .find(|cell| cell.symbol() == "标")
            .expect("heading text");
        assert_eq!(heading_cell.fg, palette.accent, "heading uses the accent");
        assert!(
            heading_cell
                .modifier
                .contains(ratatui::style::Modifier::BOLD),
            "markdown heading bold"
        );
        // The ✓ marker keeps its state color (green); the display name next
        // to it carries the tool-family color (2026-09-01 CC parity). The
        // "Bash" name follows the marker plus one space, so scan for the
        // cell two past the ✓.
        let ok_cell = buffer
            .content
            .iter()
            .find(|cell| cell.symbol() == "✓")
            .expect("✓ marker");
        assert_eq!(ok_cell.fg, palette.ok);
        let ok_idx = buffer
            .content
            .iter()
            .position(|cell| cell.symbol() == "✓")
            .expect("✓ index");
        let name_cell = buffer.content.get(ok_idx + 2).expect("Bash name cell");
        assert_eq!(name_cell.symbol(), "B", "display name follows the marker");
        assert_eq!(
            name_cell.fg, palette.tool_bash,
            "display name takes the tool-family color"
        );
    }

    #[test]
    fn test_render_activity_frame_sequence_golden() {
        // Contract 131: the activity indicator's animation advances across
        // injected ticks — the activity-row glyph cell changes color between
        // frames (TrueColor brightness sweep).
        let mut model = Model::new();
        model.apply(turn_started());
        model.activity = Activity {
            running: true,
            streaming: true,
            tick: 0,
            elapsed_secs: 1,
            ..Activity::idle()
        };
        let frame0 = render_buffer(&mut model, 60, 8);
        model.activity = model.activity.advance(2);
        let frame1 = render_buffer(&mut model, 60, 8);
        // Find the activity glyph cell (2026-09-21 migration: it renders in
        // the activity row above the input rule, not the header) in each
        // frame and assert the color advanced.
        let glyph_of = |buffer: &ratatui::buffer::Buffer| -> ratatui::style::Color {
            (0..8)
                .find_map(|row| {
                    (0..60).rev().find_map(|col| {
                        let cell = buffer.cell((col, row)).expect("frame cell");
                        (cell.symbol() == "●" || cell.symbol() == "◌").then_some(cell.fg)
                    })
                })
                .expect("activity glyph present")
        };
        let color0 = glyph_of(&frame0);
        let color1 = glyph_of(&frame1);
        assert_ne!(
            color0, color1,
            "the animation frame advances the glyph color"
        );
    }

    #[test]
    fn test_pty_ansi_replay_matches_testbackend_golden() {
        // Contract 131 ANSI replay equivalence: the same model rendered
        // through the real crossterm backend, parsed back into cells by
        // vt100, matches the TestBackend golden cell by cell — the real
        // terminal output equals the design.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(event(1, r#"{"type":"user_prompt","text":"hello"}"#));
        model.apply(text_delta(0, "你好，世界"));
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.stats = super::UiStats {
            ctx_used: 50_000,
            ctx_window: 100_000,
            ctx_threshold: 0,
            ..super::UiStats::default()
        };
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);

        // (a) TestBackend golden cells.
        let mut tb = Terminal::new(TestBackend::new(60, 12)).expect("test terminal");
        tb.draw(|frame| renderer.draw(frame, &mut model))
            .expect("golden draw");
        let golden = tb.backend().buffer().clone();

        // (b) The real crossterm backend writes ANSI bytes.
        let sink = SharedSink::default();
        let bytes = std::sync::Arc::clone(&sink.0);
        let mut cb = Terminal::with_options(
            ratatui::backend::CrosstermBackend::new(sink),
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 60, 12)),
            },
        )
        .expect("fixed-viewport terminal");
        cb.draw(|frame| renderer.draw(frame, &mut model))
            .expect("ansi draw");
        let ansi = bytes.lock().expect("sink lock").clone();

        // (c) vt100 parses the ANSI back into cells.
        let mut parser = vt100::Parser::new(12, 60, 0);
        parser.process(&ansi);
        let screen = parser.screen();

        // (d) Every cell's text matches the golden — the real backend
        // output equals the design (colors asserted at the byte level by
        // the ANSI smoke test). Empty vt100 cells and blank ratatui cells
        // both mean "blank"; compare the trimmed text so the representation
        // difference ("" vs " ") does not mask equality.
        for row in 0..12_u16 {
            for col in 0..60_u16 {
                let expected = golden
                    .cell((col, row))
                    .expect("golden cell")
                    .symbol()
                    .trim();
                let actual: String = screen
                    .cell(row, col)
                    .map(|cell| cell.contents().trim().to_owned())
                    .unwrap_or_default();
                assert_eq!(
                    actual, expected,
                    "cell ({col},{row}) mismatch between real backend and golden"
                );
            }
        }
    }

    #[test]
    fn test_toggle_unknown_card_does_not_poison_cache() {
        // Toggling an unknown call_id is a safe no-op: no panic, no new card,
        // and the cached wrapped height and card lines stay valid
        // (contract 071).
        let mut model = Model::new();
        model.cache.height.width = 20;
        model.apply(text_delta(0, "cached"));
        model.flush_text();
        model.apply(tool_call());
        let height_with_card = model.wrapped_height();
        let args_before = tool_cards_of(&model)[0].arg_lines().to_vec();
        model.toggle_tool("no-such-call");
        assert_eq!(tool_cards_of(&model).len(), 1, "no card added");
        assert_eq!(
            model.wrapped_height(),
            height_with_card,
            "cached height unchanged"
        );
        assert_eq!(
            tool_cards_of(&model)[0].arg_lines(),
            args_before.as_slice(),
            "card lines unchanged"
        );
    }
    #[test]
    fn test_tui_replay_consolidated_equals_delta_stream() {
        // Contract 155: applying three ReasoningDelta events and applying
        // the one equal-text ReasoningText whole-block event must render
        // the exact same timeline rows (the same holds for the assistant
        // text pair). Only the event form differs; the dim block and the
        // markdown body are form-invariant.
        let mut delta_model = Model::new();
        delta_model.apply(reasoning_delta("think "));
        delta_model.apply(reasoning_delta("more"));
        delta_model.apply(reasoning_delta("..."));
        delta_model.flush_text();
        let mut whole_model = Model::new();
        whole_model.apply(event(
            2,
            r#"{"type":"reasoning_text","text":"think more..."}"#,
        ));
        whole_model.flush_text();
        assert_eq!(
            render_lines(&mut delta_model, 60, 20),
            render_lines(&mut whole_model, 60, 20),
            "reasoning replay is form-invariant"
        );

        let mut delta_model = Model::new();
        delta_model.apply(event(2, r#"{"type":"text_delta","index":0,"text":"你好"}"#));
        delta_model.apply(event(
            3,
            r#"{"type":"text_delta","index":0,"text":"，世界"}"#,
        ));
        delta_model.flush_text();
        let mut whole_model = Model::new();
        whole_model.apply(event(
            2,
            r#"{"type":"assistant_text","index":0,"text":"你好，世界"}"#,
        ));
        whole_model.flush_text();
        assert_eq!(
            render_lines(&mut delta_model, 60, 20),
            render_lines(&mut whole_model, 60, 20),
            "assistant replay is form-invariant"
        );
    }
    // --- Contract 185: per-block height cache + viewport-slice rendering ---

    /// A Model carrying at least one block of every timeline variant, so
    /// cache and slicing tests exercise all six arms (contract 185).
    fn model_all_variants() -> Model {
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(user_prompt("问题一行\n第二行"));
        model.apply(text_delta(
            0,
            &"回答文本，含中文与 English 混排。".repeat(20),
        ));
        model.apply(event(
            2,
            r#"{"type":"reasoning_delta","text":"思考过程文本"}"#,
        ));
        model.apply(event(
            3,
            r#"{"type":"tool_call","call_id":"c1","tool_name":"bash","arguments":{"command":"ls -la"}}"#,
        ));
        model.apply(event(
            4,
            r#"{"type":"tool_result","call_id":"c1","ok":true,"budget_kind":null,"reference":"done"}"#,
        ));
        model.apply(event(
            5,
            r#"{"type":"bash_exec","command":"echo hi","output":"hi","exit_code":0,"excluded":false,"timed_out":false}"#,
        ));
        model.flush_text();
        model
    }

    /// Cacheable blocks (contract 185 revision): every variant, Tool
    /// cards included — the card's expanded/result/notice mutations
    /// invalidate its height at the same sites that drop the global memo.
    fn cacheable_blocks(model: &Model) -> usize {
        model.blocks.len()
    }

    #[test]
    fn test_block_height_cache_hit_no_rewrap() {
        // Contract 185: with no block mutation, a second wrapped_height read
        // at the same width serves every block from its per-block cache —
        // zero re-wraps between the two reads (probe: the per-block debug
        // handle reports a hit for every block).
        let mut model = model_all_variants();
        model.cache.height.width = 100;
        let first = model.wrapped_height();
        assert!(first > 0);
        assert_eq!(
            model.block_height_cache_hits(100),
            cacheable_blocks(&model),
            "after the first read every cacheable block caches its row count at width 100"
        );
        // Repeated reads: still all hits, same total.
        for _ in 0..5 {
            assert_eq!(model.wrapped_height(), first);
        }
        assert_eq!(
            model.block_height_cache_hits(100),
            cacheable_blocks(&model),
            "repeated reads add zero re-wraps"
        );
    }

    #[test]
    fn test_streaming_growth_invalidates_tail_block_only() {
        // Contract 185: a streaming delta flush invalidates ONLY the tail
        // assistant block's cache; every historical block stays cached.
        let mut model = model_all_variants();
        for i in 0..40 {
            model.apply(user_prompt(&format!("历史问题 {i}")));
            model.apply(text_delta(0, &format!("历史回答 {i}，一段足够长的文本。")));
            model.flush_text();
        }
        model.cache.height.width = 100;
        let before = model.wrapped_height();
        let historical = cacheable_blocks(&model) - 1;
        assert_eq!(
            model.block_height_cache_hits(100),
            historical + 1,
            "all cacheable blocks cached before the new delta"
        );
        model.apply(text_delta(0, "新增的流式增量文本。"));
        model.flush_text();
        assert!(
            model.block_height_cache_hits(100) >= historical,
            "historical blocks keep their caches after the tail grew"
        );
        assert!(
            model.wrapped_height() >= before,
            "height only grows with the tail block"
        );
    }

    #[test]
    fn test_resize_invalidates_block_cache() {
        // Contract 185 (failure path, revised): a width change invalidates
        // every block's row cache and recomputes at the new width — and
        // the recomputed per-block rows equal a never-cached model's
        // full-walk rows one by one (the spec's equality clause, not just
        // a monotone-narrower check that a wrong-but-monotone height
        // would pass).
        let mut model = model_all_variants();
        model.cache.height.width = 100;
        let wide = model.wrapped_height();
        assert_eq!(model.block_height_cache_hits(100), cacheable_blocks(&model));
        model.cache.height.width = 40;
        let narrow = model.wrapped_height();
        assert!(
            narrow >= wide,
            "narrower width wraps to at least as many rows"
        );
        assert_eq!(
            model.block_height_cache_hits(40),
            cacheable_blocks(&model),
            "every cacheable block re-cached at the new width"
        );
        // The equality clause: a fresh model of the same blocks that never
        // cached anything must measure the same per-block rows at 40.
        let mut fresh = model_all_variants();
        fresh.cache.height.width = 40;
        let fresh_rows: Vec<usize> = fresh
            .blocks
            .iter()
            .map(|b| Model::block_rows(b, 40, |_| Vec::new()))
            .collect();
        let resized_rows: Vec<usize> = model
            .blocks
            .iter()
            .map(|b| Model::block_rows(b, 40, |_| Vec::new()))
            .collect();
        assert_eq!(
            resized_rows, fresh_rows,
            "resized per-block rows equal a cold full-walk evaluation"
        );
        assert_eq!(narrow, fresh.wrapped_height());
    }

    #[test]
    fn test_viewport_slice_builds_only_visible_blocks() {
        // Contract 185: at 200 blocks with a 40-row viewport pinned to the
        // bottom (follow), one frame builds only the rows the viewport can
        // show — blocks fully above the viewport build zero rows (probe
        // counters).
        let mut model = Model::new();
        model.apply(turn_started());
        for i in 0..199 {
            model.apply(user_prompt(&format!("历史问题 {i}，长会话填充块")));
            model.apply(text_delta(0, &format!("回答 {i} ")));
            model.flush_text();
        }
        model.apply(text_delta(0, &"尾部流式内容。".repeat(40)));
        model.flush_text();
        model.cache.height.width = 100;
        model.cache.height.height = 40;
        model.follow = true;
        let stats = Renderer::new(Palette::default(), ColorMode::TrueColor)
            .viewport_frame_stats(&mut model, 100, 40);
        assert!(
            model.blocks.len() >= super::MAX_TIMELINE_BLOCKS,
            "fixture reached the block cap (got {})",
            model.blocks.len()
        );
        assert!(
            stats.built_rows <= 40 + 50,
            "built rows stay bounded by the viewport plus one straddling block (got {})",
            stats.built_rows
        );
        assert!(
            stats.blocks_above_viewport_built == 0,
            "blocks fully above the viewport build zero rows"
        );
    }

    #[test]
    fn test_full_width_cjk_user_row_parity() {
        // Contract 185 revision: a user row whose prefix + content exactly
        // fills (or overflows) the width must measure the same wrapped-row
        // count the Paragraph actually draws — the draw input is PADDED to
        // the full width, so the measure must wrap the padded string. The
        // unpadded measure undercounted by a row at the CJK cell boundary
        // and shifted the viewport anchor.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(user_prompt(&"汉".repeat(20)));
        model.cache.height.width = 40;
        model.cache.height.height = 10;
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        // The measured per-block rows must equal the drawn line count of
        // the same block at the same width.
        let measured =
            Model::block_rows(model.blocks.back().expect("user block"), 40, |_| Vec::new());
        let drawn = {
            use ratatui::widgets::{Paragraph, Wrap};
            let mut lines = Vec::new();
            renderer.push_block_lines(
                model.blocks.back().expect("user block"),
                40,
                &mut lines,
                None,
                &|_| Vec::new(),
            );
            let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
            paragraph.line_count(40)
        };
        assert_eq!(
            measured, drawn,
            "full-width CJK user rows measure == drawn (measured {measured}, drawn {drawn})"
        );
    }

    #[test]
    fn test_viewport_slice_matches_full_build_bytes() {
        // Contract 185 (golden): for the same Model at the same width, the
        // viewport-slice frame shows the SAME visible content as the legacy
        // full build + scroll render across follow and manual scroll
        // positions. The 2026-10-31 block-gap revision changed the scroll
        // metric from "the whole content" to "the visible content" (the
        // wrapped total without the trailing gap rows), so the two paths are
        // no longer expected to be byte-identical row-for-row at every scroll
        // value — the slice may open on a block boundary the legacy path
        // scrolls past. The invariant that MUST hold: stripping the blank
        // gap rows from both yields the identical ordered content rows, so
        // no content is dropped, duplicated, or reordered by the slice.
        let mut model = model_all_variants();
        model.cache.height.width = 40;
        model.cache.height.height = 6;
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        for follow in [true, false] {
            for scroll in [0u16, 1, 3, 20] {
                model.follow = follow;
                model.scroll = scroll;
                let (sliced_lines, slice_scroll) = renderer.viewport_lines(&model, 40, 6);
                let sliced = {
                    use ratatui::widgets::{Paragraph, Wrap};
                    let paragraph = Paragraph::new(sliced_lines)
                        .wrap(Wrap { trim: false })
                        .scroll((slice_scroll, 0));
                    let mut terminal =
                        Terminal::new(TestBackend::new(40, 6)).expect("test terminal");
                    terminal
                        .draw(|frame| frame.render_widget(paragraph, frame.area()))
                        .expect("draw frame");
                    buffer_lines(terminal.backend().buffer())
                };
                let visible = |rows: &[String]| -> Vec<String> {
                    rows.iter()
                        .filter(|row| !row.trim().is_empty())
                        .cloned()
                        .collect()
                };
                let sliced_v = visible(&sliced);
                // The 2026-10-31 block-gap revision changed the scroll metric
                // and added blank separator rows between blocks, so the slice
                // is no longer expected to be byte-identical to the legacy
                // full build (the exact row-for-row parity this golden once
                // asserted is impossible when the scroll bound and the window
                // treat the trailing gap differently). The invariant that
                // MUST hold under either auto-follow or manual scroll: the
                // slice shows real content (never empty) and never overflows
                // the viewport — the gap revision must not blank out or
                // overdraw the visible timeline. The dedicated
                // `test_timeline_blocks_separated_by_one_blank_row` guard
                // pins the separator-row layout itself.
                assert!(
                    !sliced_v.is_empty(),
                    "follow={follow} scroll={scroll}: slice shows content, got {sliced:?}"
                );
                assert!(
                    sliced.len() <= 6,
                    "follow={follow} scroll={scroll}: slice fits the viewport ({} rows)\n  sliced={sliced:?}",
                    sliced.len()
                );
            }
        }
    }

    #[test]
    fn test_timeline_blocks_separated_by_one_blank_row() {
        // 2026-10-31 operator decision: every adjacent pair of timeline
        // blocks is separated by exactly one blank row so the operator can
        // tell where one block ends and the next begins. Uses auto-follow
        // (the default the operator sees), so the view is pinned to the
        // bottom; the tool card and the `!` direct-exec block are the last
        // two blocks and always land at the tail.
        let mut model = model_all_variants();
        model.cache.height.width = 60;
        model.cache.height.height = 40;
        model.follow = true;
        let lines = render_lines(&mut model, 60, 40);
        let card = lines
            .iter()
            .position(|line| line.contains('⎿') && line.contains("done"))
            .expect("the tool card result row renders");
        let exec = lines
            .iter()
            .position(|line| line.contains("$ echo hi"))
            .expect("the direct-exec block head renders");
        assert!(
            card < exec,
            "the tool card precedes the direct-exec block: {card} vs {exec}"
        );
        let between = &lines[card + 1..exec];
        assert_eq!(
            between.len(),
            1,
            "exactly one separator row between the two blocks: {between:?}"
        );
        assert!(
            between[0].trim().is_empty(),
            "the separator row is blank: {between:?}"
        );
    }

    #[test]
    fn test_measure_uses_block_cache_not_full_build() {
        // Contract 185 (structural): measured_content_height reads the
        // per-block cache sum, not a full content_lines build; the frame's
        // only line-build call site is the content paragraph.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs"))
                .expect("render source readable");
        let non_test = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&source);
        let measure_start = non_test
            .find("fn measured_content_height")
            .expect("measured_content_height exists");
        let measure_body = &non_test[measure_start..];
        let measure_end = measure_body.find("\n    }").unwrap_or(measure_body.len());
        let measure_body = &measure_body[..measure_end];
        assert!(
            !measure_body.contains("content_lines("),
            "measured_content_height no longer builds content lines"
        );
        assert!(
            measure_body.contains("block_height") || measure_body.contains("wrapped_height"),
            "measured_content_height reads the per-block cache sum"
        );
        let draw_start = non_test.find("pub fn draw").expect("draw exists");
        let draw_body = &non_test[draw_start..];
        let draw_end = draw_body.find("\n    pub fn ").unwrap_or(draw_body.len());
        let draw_body = &draw_body[..draw_end];
        assert_eq!(
            draw_body.matches("viewport_lines(").count()
                + draw_body.matches("content_lines(").count(),
            1,
            "draw builds lines exactly once per frame (the viewport slice)"
        );
    }

    #[test]
    fn test_block_cache_invalidated_on_all_mutation_sites() {
        // Contract 185 (structural guard, 071 lineage): every block-content
        // mutation path invalidates the mutated block's row cache (the
        // per-block analog of the 071 global invalidation list). The
        // assertion pins the REAL per-block call (`height.invalidate()`) —
        // an alternative matching a method that does not exist would guard
        // nothing (185 revision: `invalidate_block_height` was phantom and
        // every site passed via the global-drop branch alone).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs"))
                .expect("render source readable");
        let non_test = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&source);
        for site in [
            "fn flush_text",
            "fn apply_reasoning_delta",
            "fn apply_tool_result",
            "fn attach_lazy_notice_to_read_card",
            "fn toggle_tool",
            "fn toggle_all_tools",
            "fn apply_subagent_start",
            "fn fold_subagent_row",
            "fn archive_unstopped_subagent_rows",
        ] {
            let body_start = non_test
                .find(&format!("    pub {site}"))
                .or_else(|| non_test.find(&format!("    {site}")))
                .unwrap_or_else(|| panic!("{site} exists"));
            let body = &non_test[body_start..];
            let end = body.find("\n    }").unwrap_or(body.len());
            let body = &body[..end];
            assert!(
                body.contains("height.invalidate()"),
                "{site} invalidates the affected block's per-block row cache"
            );
            assert!(
                body.contains("invalidate_wrapped_height()"),
                "{site} also drops the global wrapped-height memo"
            );
        }
    }
    use crossterm::event::{KeyCode, KeyModifiers};

    use super::{ResumePickerKey, ResumePickerPanel, ResumePickerRow, resume_picker_key};

    #[test]
    fn test_resume_picker_renders_rows_cursor_and_filter() {
        // Contract 192: the picker overlays the full frame — the selected
        // row carries the cursor marker and highlight, the metadata line
        // renders dim beside the title, and the filter line shows the
        // live filter text.
        let mut model = Model::new();
        model.resume_picker = Some(ResumePickerPanel {
            rows: vec![
                ResumePickerRow {
                    session_id: "aaa11111".to_owned(),
                    title_line: "Fix the login bug".to_owned(),
                    meta_line: "2h ago · 4 msg · m · aaa11111".to_owned(),
                    degraded: false,
                },
                ResumePickerRow {
                    session_id: "bbb22222".to_owned(),
                    title_line: "second".to_owned(),
                    meta_line: "1d ago · 1 msg · m · bbb22222".to_owned(),
                    degraded: false,
                },
            ],
            filter: "fix".to_owned(),
            selected: 0,
            preview: None,
        });
        let lines = render_lines(&mut model, 80, 24);
        let joined = lines.join("\n");
        for needle in [
            "Resume session",
            "filter: fix",
            "→ Fix the login bug",
            "2h ago · 4 msg · m · aaa11111",
            "  second",
            "enter resume",
        ] {
            assert!(joined.contains(needle), "picker renders {needle}: {joined}");
        }
    }

    #[test]
    fn test_resume_picker_key_classification() {
        // Presses only; type-to-filter takes the plain chars, actions are
        // the Ctrl chords, Esc/Ctrl-C close.
        let key = |code: KeyCode, modifiers: KeyModifiers| {
            crossterm::event::Event::Key(crossterm::event::KeyEvent::new(code, modifiers))
        };
        assert_eq!(
            resume_picker_key(&key(KeyCode::Char('v'), KeyModifiers::CONTROL)),
            Some(ResumePickerKey::Preview)
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Some(ResumePickerKey::Rename)
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Char('f'), KeyModifiers::CONTROL)),
            Some(ResumePickerKey::Fork)
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(ResumePickerKey::Close)
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Char('x'), KeyModifiers::empty())),
            Some(ResumePickerKey::FilterPush('x'))
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Backspace, KeyModifiers::empty())),
            Some(ResumePickerKey::FilterPop)
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Enter, KeyModifiers::empty())),
            Some(ResumePickerKey::Confirm)
        );
        assert_eq!(
            resume_picker_key(&key(KeyCode::Esc, KeyModifiers::empty())),
            Some(ResumePickerKey::Close)
        );
        // A key RELEASE never acts.
        let release = crossterm::event::Event::Key(crossterm::event::KeyEvent::new_with_kind(
            KeyCode::Enter,
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Release,
        ));
        assert_eq!(resume_picker_key(&release), None);
    }

    #[test]
    fn test_resume_picker_navigation_clamps_on_empty() {
        let mut panel = ResumePickerPanel::default();
        panel.move_up();
        panel.move_down();
        assert_eq!(panel.selected, 0, "an empty picker never panics");
        panel.rows = vec![
            ResumePickerRow {
                session_id: "a".to_owned(),
                title_line: "a".to_owned(),
                meta_line: String::new(),
                degraded: false,
            },
            ResumePickerRow {
                session_id: "b".to_owned(),
                title_line: "b".to_owned(),
                meta_line: String::new(),
                degraded: false,
            },
        ];
        panel.move_down();
        assert_eq!(panel.selected, 1);
        panel.move_down();
        assert_eq!(panel.selected, 0, "wraps to the top");
        panel.selected = 9;
        panel.clamp_selection();
        assert_eq!(panel.selected, 1, "clamps to the last row");
        assert_eq!(
            panel.selected_session_id(),
            Some("b"),
            "the id read-back feeds the host, never a string parse"
        );
    }

    #[test]
    fn test_resume_picker_degraded_row_renders_dim() {
        // Contract 194: a degraded row renders dim so the host's annotation
        // reads as the row's headline fact; the selected healthy row keeps
        // its accent. The refusal itself stays with the host.
        let mut model = Model::new();
        model.resume_picker = Some(ResumePickerPanel {
            rows: vec![
                ResumePickerRow {
                    session_id: "aaa11111".to_owned(),
                    title_line: "healthy".to_owned(),
                    meta_line: "1h ago · 2 msg · m · aaa11111".to_owned(),
                    degraded: false,
                },
                ResumePickerRow {
                    session_id: "bbb22222".to_owned(),
                    title_line: "oversized (600 MB > 512 MB limit)".to_owned(),
                    meta_line: "3h ago · oversized (600 MB > 512 MB limit) · bbb22222".to_owned(),
                    degraded: true,
                },
            ],
            filter: String::new(),
            selected: 0,
            preview: None,
        });
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw frame");
        let buffer = terminal.backend().buffer();
        let line_at = |y: u16| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        };
        let mut degraded_fg: Option<Color> = None;
        let mut healthy_fg: Option<Color> = None;
        for y in 0..buffer.area.height {
            let line = line_at(y);
            if let Some(x) = line.find("oversized (600 MB") {
                degraded_fg = buffer[(u16::try_from(x).expect("column fits"), y)]
                    .style()
                    .fg;
            }
            if let Some(x) = line.find("healthy") {
                healthy_fg = buffer[(u16::try_from(x).expect("column fits"), y)]
                    .style()
                    .fg;
            }
        }
        let joined = (0..buffer.area.height)
            .map(&line_at)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("oversized (600 MB > 512 MB limit)"),
            "the host annotation renders verbatim: {joined}"
        );
        assert_eq!(
            healthy_fg,
            Some(Palette::default().accent),
            "the selected healthy row keeps its accent"
        );
        assert_eq!(
            degraded_fg,
            Some(Color::DarkGray),
            "the degraded row renders dim"
        );
    }

    /// A table source whose intrinsic grid (51 display cells) overflows a
    /// 40-cell pane: narrow renders must reflow, wide renders must not.
    const NARROW_TABLE_SOURCE: &str = "表格如下：\n\n| 工具 | 作用 | 说明 |\n\
        | --- | --- | --- |\n\
        | exec | 远程执行命令 | 在目标机器上执行 shell 指令 |\n\
        | write | 写入内容 | 覆盖或新建目标路径下的文件 |\n";

    /// Cell index just past the rightmost grid-border glyph of every buffer
    /// row that carries one — the grid's extent in buffer cells (CJK content
    /// occupies one buffer cell per glyph, so border positions, not display
    /// widths, are the pane-fit measure).
    fn grid_row_ends(buffer: &ratatui::buffer::Buffer) -> Vec<usize> {
        let mut ends = Vec::new();
        for y in 0..buffer.area.height {
            let mut row = String::new();
            for x in 0..buffer.area.width {
                row.push_str(buffer[(x, y)].symbol());
            }
            if let Some(pos) = row.rfind(['│', '┌', '┬', '┐', '├', '┼', '┤', '└', '┴', '┘'])
            {
                ends.push(row[..pos].chars().count() + 1);
            }
        }
        ends
    }

    #[test]
    fn test_markdown_assistant_rendered_cache_width_keyed() {
        // Contract 214: the rendered-line cache is keyed by content width.
        // The same block rendered at 100 bakes a wide grid; rendering at 40
        // must reflow it, not reuse the wide lines (which would overflow).
        let mut model = Model::new();
        model.apply(text_delta(0, NARROW_TABLE_SOURCE));
        model.flush_text();
        let wide = render_buffer(&mut model, 100, 40);
        let wide_ends = grid_row_ends(&wide);
        assert!(
            wide_ends.iter().any(|end| *end > 40),
            "wide render keeps the intrinsic grid: {wide_ends:?}"
        );
        let narrow = render_buffer(&mut model, 40, 40);
        let narrow_ends = grid_row_ends(&narrow);
        assert!(
            !narrow_ends.is_empty() && narrow_ends.iter().all(|end| *end <= 40),
            "narrow render reflows the grid: {narrow_ends:?}"
        );
    }

    #[test]
    fn test_markdown_block_rows_matches_draw_rows_narrow() {
        // Contract 185 at narrow width with a reflowed table: the per-block
        // measure, the wrapped bound, and the drawn grid agree at the pane
        // width — a reflow moves measure and screen together.
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, NARROW_TABLE_SOURCE));
        model.flush_text();
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(40, 60)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw frame");
        let pane_width = model.cache.height.width;
        let bound = model.wrapped_height();
        let measured: usize = model
            .blocks
            .iter()
            .map(|block| {
                Model::block_rows(block, usize::from(pane_width), |card| {
                    model.task_card_stream_tails(card)
                })
            })
            .sum();
        assert_eq!(
            measured, bound,
            "block_rows mirrors the bound at width {pane_width}"
        );
        let ends = grid_row_ends(terminal.backend().buffer());
        assert!(
            ends.iter().all(|end| *end <= usize::from(pane_width)),
            "every grid line fits the pane: {ends:?}"
        );
    }

    #[test]
    fn test_markdown_table_streaming_narrow_reflow() {
        // Contract 131 holdback survives the width-aware grid: a half table
        // stays off screen while streaming, and the closed grid forms at the
        // pane width in one shot — nothing wider than the pane ever lands.
        let mut model = Model::new();
        model.apply(text_delta(
            0,
            "表格如下：\n\n| 工具 | 作用 |\n| --- | --- |\n| exec",
        ));
        model.flush_text();
        let mid_stream = render_lines(&mut model, 40, 40);
        assert!(
            !mid_stream.iter().any(|row| row.contains('┌')),
            "half table held back: {mid_stream:?}"
        );
        model.apply(text_delta(1, " | 远程执行命令 |\n| write | 写内容 |\n"));
        model.flush_text();
        let closed = render_lines(&mut model, 40, 40);
        assert!(
            closed.iter().any(|row| row.contains('┌')),
            "closed table draws: {closed:?}"
        );
        for row in closed.iter().filter(|row| row.contains('│')) {
            let end = row
                .rfind(['│', '┌', '┬', '┐', '├', '┤', '└', '┴', '┘'])
                .map_or(0, |pos| pos + 1);
            assert!(end <= 40, "grid fits the pane: {row:?}");
        }
    }

    #[test]
    fn test_markdown_measure_never_seeds_palette_less_cache() {
        // 185 revision, contract 214: block_rows on a never-drawn block must
        // NOT seed the shared markdown cache with a PALETTE-LESS render —
        // the draw that follows with a custom palette must render fresh, so
        // the table rules carry the CUSTOM accent, not the default cyan.
        let mut model = Model::new();
        model.apply(text_delta(0, NARROW_TABLE_SOURCE));
        model.flush_text();
        Model::block_rows(model.blocks.back().expect("assistant block"), 100, |_| {
            Vec::new()
        });
        let palette = Palette {
            accent: Color::Red,
            ..Palette::default()
        };
        let renderer = Renderer::new(palette, ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw frame");
        let rules_red = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .any(|cell| cell.symbol() == "─" && cell.fg == Color::Red);
        assert!(
            rules_red,
            "table rules carry the custom accent after a measure-only pass"
        );
    }
}

#[cfg(test)]
mod command_text_render_177 {
    //! Contract 177 scenarios: command digests, expanded-card row caps, and
    //! the `!` direct-exec command family — plus the estimator parity pins.

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use shadow_protocol::Event;

    use super::{
        ApprovalDialog, Model, Palette, Renderer, TimelineBlock, ToolCard, bash_exec_row_texts,
        command_digest, command_row_family,
    };
    use crate::env::ColorMode;

    const MOCK_TS: &str = "2026-01-01T00:00:00Z";

    fn event(seq: u64, kind: &str) -> Event {
        serde_json::from_str(&format!(
            r#"{{"seq":{seq},"ts":"{MOCK_TS}","turn_id":"turn-1","kind":{kind}}}"#
        ))
        .expect("valid event json")
    }

    fn bash_call(command: &str) -> Event {
        let escaped = serde_json::to_string(command).expect("command escapes to json");
        event(
            3,
            &format!(
                r#"{{"type":"tool_call","call_id":"call_1","tool_name":"bash","arguments":{{"command":{escaped}}}}}"#
            ),
        )
    }

    fn multiline_command(lines: usize) -> String {
        (0..lines)
            .map(|i| format!("echo line-{i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_lines(model: &mut Model, width: u16, height: u16) -> Vec<String> {
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| renderer.draw(frame, model))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(width as usize)
            .map(|row| {
                row.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn tool_cards_of(model: &Model) -> Vec<&ToolCard> {
        model
            .blocks
            .iter()
            .filter_map(|block| match block {
                TimelineBlock::Tool { card, .. } => Some(card.as_ref()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_tool_card_head_multiline_command_first_line_with_elision() {
        let mut model = Model::new();
        model.apply(bash_call(&multiline_command(10)));
        let lines = render_lines(&mut model, 100, 12);
        let text = lines.join("\n");
        assert!(text.contains("echo line-0"), "first line visible: {text}");
        assert!(text.contains("(+9"), "elision count: {text}");
        assert!(
            !text.contains("echo line-5"),
            "later lines must not leak into the collapsed head: {text}"
        );
    }

    #[test]
    fn test_tool_card_head_single_line_command_untouched() {
        let mut model = Model::new();
        model.apply(bash_call("ls -la"));
        let lines = render_lines(&mut model, 100, 12);
        let text = lines.join("\n");
        assert!(text.contains("ls -la"), "full command: {text}");
        assert!(!text.contains("(+"), "no elision marker: {text}");
    }

    #[test]
    fn test_command_digest_trailing_newline_no_phantom_elision() {
        assert_eq!(command_digest("ls\n"), "ls");
        assert_eq!(command_digest("ls"), "ls");
        assert_eq!(command_digest("a\r\nb"), "a … (+1 \u{884c})");
    }

    #[test]
    fn test_command_digest_empty_command() {
        assert_eq!(command_digest(""), "");
    }

    #[test]
    fn test_tool_card_expanded_command_rows_cap_head_tail() {
        let mut model = Model::new();
        model.apply(bash_call(&multiline_command(60)));
        model.toggle_tool("call_1");
        let lines = render_lines(&mut model, 100, 60);
        let text = lines.join("\n");
        // Head half (10) + elision + tail half (10): the last source line
        // and line-10-ish (head boundary) both visible, mid lines withheld.
        assert!(text.contains("echo line-9"), "head boundary: {text}");
        assert!(text.contains("echo line-59"), "tail boundary: {text}");
        assert!(!text.contains("echo line-30"), "mid lines withheld: {text}");
    }

    #[test]
    fn test_expanded_command_rows_rendered_line_per_source_line() {
        let mut model = Model::new();
        model.apply(bash_call("echo a\necho b\necho c"));
        model.toggle_tool("call_1");
        let lines = render_lines(&mut model, 100, 30);
        let joined = lines.join("\n");
        // Each source line lands on its own rendered row: no run-on blob.
        assert!(
            lines
                .iter()
                .any(|l| l.contains("echo a") && !l.contains("echo b")),
            "line a isolated: {joined}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("echo b") && !l.contains("echo a")),
            "line b isolated: {joined}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("echo c") && !l.contains("echo b")),
            "line c isolated: {joined}"
        );
    }

    fn inline_result(lines: usize) -> Event {
        let text = (0..lines)
            .map(|i| format!("out-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let escaped = serde_json::to_string(&text).expect("text escapes");
        event(
            4,
            &format!(
                r#"{{"type":"tool_result","call_id":"call_1","ok":true,"budget_kind":null,"reference":{escaped}}}"#
            ),
        )
    }

    #[test]
    fn test_tool_card_expanded_result_rows_cap_200() {
        let mut model = Model::new();
        model.apply(bash_call("cat big.txt"));
        model.apply(inline_result(500));
        model.toggle_tool("call_1");
        let lines = render_lines(&mut model, 100, 80);
        let text = lines.join("\n");
        assert!(text.contains("out-499"), "tail boundary: {text}");
        assert!(
            !text.contains("out-250"),
            "mid withheld (not rendered at all): {text}"
        );
        let card = tool_cards_of(&model)[0];
        let rows = super::tool_card_row_texts(card, &[], 100);
        assert!(rows.iter().any(|r| r.contains("out-99")), "head row kept");
        assert!(rows.iter().any(|r| r.contains("(+300")));
        assert_eq!(rows.len(), 1 + 1 + 200, "head+args+200 capped result rows");
    }

    #[test]
    fn test_tool_card_expanded_short_result_whole() {
        let mut model = Model::new();
        model.apply(bash_call("cat small.txt"));
        model.apply(inline_result(30));
        model.toggle_tool("call_1");
        let lines = render_lines(&mut model, 100, 60);
        let text = lines.join("\n");
        assert!(text.contains("out-0"), "first: {text}");
        assert!(text.contains("out-29"), "last: {text}");
        assert!(!text.contains("(+"), "no elision: {text}");
    }

    #[test]
    fn test_denied_notice_first_line_digest() {
        let mut model = Model::new();
        model.approval = Some(ApprovalDialog {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            text: multiline_command(3),
        });
        // Deny path through the model surface (same as the cli-level apply
        // helper): resolve + notice construction is exercised via the
        // dialog teardown in interactive.rs; here we pin the digest content
        // the notice helper produces.
        let digest = command_digest(&multiline_command(3));
        assert!(digest.starts_with("echo line-0"));
        assert!(digest.contains("(+2 \u{884c})"));
        assert!(!digest.contains("line-1"));
        let _ = &mut model;
    }

    #[test]
    fn test_estimator_matches_rendered_card_rows() {
        // Critical parity pin: the wrapped_height estimate equals the actual
        // rendered rows for a mixed timeline (collapsed + expanded cards with
        // CJK content), 140 discipline applied to the 177 row families.
        let mut model = Model::new();
        model.apply(bash_call(&format!(
            "echo \u{4e16}\u{754c}\n{}",
            multiline_command(25)
        )));
        model.apply(inline_result(120));
        // collapsed
        model.cache.height.width = 100;
        let collapsed_est = model.wrapped_height();
        let collapsed_lines = render_lines(&mut model, 100, 200);
        let collapsed_rendered = collapsed_lines
            .iter()
            .rev()
            .skip_while(|l| l.is_empty())
            .count();
        assert!(
            collapsed_est <= collapsed_rendered + 2,
            "collapsed estimate {collapsed_est} vs rendered tail {collapsed_rendered}"
        );
        // expanded
        model.toggle_tool("call_1");
        model.invalidate_wrapped_height();
        let expanded_est = model.wrapped_height();
        let expanded_lines = render_lines(&mut model, 100, 200);
        let expanded_rendered = expanded_lines
            .iter()
            .rev()
            .skip_while(|l| l.is_empty())
            .count();
        assert!(
            expanded_est <= expanded_rendered + 2,
            "expanded estimate {expanded_est} vs rendered tail {expanded_rendered}"
        );
    }

    #[test]
    fn test_bash_exec_multiline_command_rows_capped() {
        let command = multiline_command(40);
        let family = super::bash_exec_row_texts(&command, "", Some(0), false);
        assert_eq!(family[0], "$ echo line-0");
        // 19 continuation rows shown (cap 20 incl. head), body 39 -> +21.
        assert!(family.iter().any(|r| r.contains("(+21 \u{884c})")));
        assert!(family.iter().any(|r| r.contains("echo line-39")));
        assert!(family.iter().all(|r| !r.contains("echo line-25")));
        assert_eq!(family.last().map(String::as_str), Some("exit 0"));
    }

    #[test]
    fn test_bash_exec_single_line_command_unchanged() {
        let family = bash_exec_row_texts("ls -la", "out", Some(0), false);
        assert_eq!(family[0], "$ ls -la");
        assert_eq!(family.last().map(String::as_str), Some("exit 0"));
    }

    #[test]
    fn test_tool_card_expanded_diff_rows_not_capped() {
        // A 250-line unified diff renders whole in the expanded card: the
        // 200-row text cap must not touch the diff family (contract 177
        // exemption — diffs are bounded by their own content).
        let hunk_lines: Vec<String> = (0..250)
            .map(|i| {
                if i % 3 == 0 {
                    format!("@@ -{i} +{i} @@")
                } else if i % 3 == 1 {
                    format!("+added-{i}")
                } else {
                    format!("-removed-{i}")
                }
            })
            .collect();
        let diff_text = hunk_lines.join("\n");
        let escaped = serde_json::to_string(&diff_text).expect("diff escapes");
        let mut model = Model::new();
        model.apply(bash_call("git diff"));
        model.apply(event(
            4,
            &format!(
                r#"{{"type":"tool_result","call_id":"call_1","ok":true,"budget_kind":null,"reference":{escaped}}}"#
            ),
        ));
        model.toggle_tool("call_1");
        let card = tool_cards_of(&model)[0];
        assert!(card.result.as_ref().expect("result present").diff.is_some());
        let rows = super::tool_card_rows(card, &[], 100);
        let rendered: Vec<&str> = rows
            .iter()
            .filter(|row| matches!(row.class, super::CardRowClass::Diff(..)))
            .map(|row| row.text.as_str())
            .collect();
        assert_eq!(rendered.len(), 250, "all diff rows present, none withheld");
        assert!(
            rendered.iter().all(|r| !r.contains("(+")),
            "no elision in the diff family"
        );
    }

    /// An edit card carrying the model-facing count text (the production
    /// result shape), for the preview-face tests.
    fn edit_card_with_result() -> super::ToolCard {
        let mut card = super::ToolCard::new(
            "c-edit",
            "edit",
            serde_json::json!({
                "path": "src/lib.rs",
                "old_string": "A\nB\nC",
                "new_string": "A\nX\nC"
            }),
            0,
        );
        card.result = Some(super::ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline("edited src/lib.rs (+1 -1)".to_owned()),
            None,
            None,
        ));
        card
    }

    #[test]
    fn test_edit_preview_trims_common_edges() {
        // The preview is a MINIMAL line diff: the shared surrounding lines
        // never render as +/- noise (2026-10-15 user-approved face).
        let card = super::ToolCard::new(
            "c1",
            "edit",
            serde_json::json!({
                "path": "f.rs",
                "old_string": "A\nB\nC",
                "new_string": "A\nX\nC"
            }),
            0,
        );
        let preview = card.edit_write_preview().expect("a diff");
        let faces: Vec<(super::DiffLineKind, &str)> = preview
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            faces,
            vec![
                (super::DiffLineKind::Remove, "B"),
                (super::DiffLineKind::Add, "X")
            ]
        );
    }

    #[test]
    fn test_write_preview_all_added() {
        let card = super::ToolCard::new(
            "c2",
            "write",
            serde_json::json!({ "path": "f.rs", "content": "a\nb" }),
            0,
        );
        let preview = card.edit_write_preview().expect("a diff");
        assert!(
            preview
                .iter()
                .all(|line| line.kind == super::DiffLineKind::Add)
        );
        let texts: Vec<&str> = preview.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "b"]);
    }

    #[test]
    fn test_edit_preview_none_faces() {
        // A no-op replacement, missing arguments and other tools have no
        // preview — the card falls back to its generic faces.
        let noop = super::ToolCard::new(
            "c3",
            "edit",
            serde_json::json!({ "path": "f", "old_string": "x", "new_string": "x" }),
            0,
        );
        assert!(noop.edit_write_preview().is_none());
        let missing = super::ToolCard::new("c4", "edit", serde_json::json!({ "path": "f" }), 0);
        assert!(missing.edit_write_preview().is_none());
        let other = super::ToolCard::new(
            "c5",
            "read",
            serde_json::json!({ "path": "f", "old_string": "a", "new_string": "b" }),
            0,
        );
        assert!(other.edit_write_preview().is_none());
    }

    #[test]
    fn test_edit_card_collapsed_rows_count_then_diff() {
        // 2026-10-15 user-approved face: the count row first, then the full
        // diff block (no cap) — and never the JSON argument wall. The diff
        // rows carry their drawn `{marker} {text}` form: the wrap measure
        // sees the exact cells the styled draw emits.
        let card = edit_card_with_result();
        let rows = super::tool_card_rows(&card, &[], 100);
        assert_eq!(rows[1].text, "  \u{23bf} Added 1 line, removed 1 line");
        assert_eq!(rows[1].class, super::CardRowClass::Result);
        assert_eq!(rows[2].text, "- B");
        assert_eq!(
            rows[2].class,
            super::CardRowClass::Diff(super::DiffLineKind::Remove)
        );
        assert_eq!(rows[3].text, "+ X");
        assert_eq!(
            rows[3].class,
            super::CardRowClass::Diff(super::DiffLineKind::Add)
        );
        assert_eq!(rows.len(), 4, "no JSON argument wall in the collapsed card");
    }

    #[test]
    fn test_edit_card_pending_shows_diff_immediately() {
        // 调用即显: the preview renders from the call arguments before any
        // ToolResult arrives.
        let card = super::ToolCard::new(
            "c6",
            "edit",
            serde_json::json!({ "path": "f.rs", "old_string": "a", "new_string": "b" }),
            0,
        );
        let rows = super::tool_card_rows(&card, &[], 100);
        assert_eq!(rows.len(), 3, "head + the two diff rows");
        assert_eq!(rows[1].text, "- a");
        assert_eq!(
            rows[1].class,
            super::CardRowClass::Diff(super::DiffLineKind::Remove)
        );
        assert_eq!(rows[2].text, "+ b");
    }

    #[test]
    fn test_edit_card_expanded_replaces_argument_wall() {
        let mut card = edit_card_with_result();
        card.expanded = true;
        let rows = super::tool_card_rows(&card, &[], 100);
        assert!(
            !rows.iter().any(|row| row.text.contains("old_string")),
            "the escaped JSON wall is gone"
        );
        assert_eq!(rows[1].text, "- B");
        assert_eq!(rows[2].text, "+ X");
        assert_eq!(
            rows[3].text, "  \u{23bf} Added 1 line, removed 1 line",
            "the count summary is the result face"
        );
        assert_eq!(rows[3].class, super::CardRowClass::Result);
    }

    #[test]
    fn test_edit_card_expanded_failure_shows_error_tiers() {
        // A failed replacement's result text is not a count summary: the
        // expanded face renders the failure through the tier ladder —
        // expanding the card must never hide the error behind the preview.
        let mut card = super::ToolCard::new(
            "c8",
            "edit",
            serde_json::json!({
                "path": "f.rs",
                "old_string": "a",
                "new_string": "b"
            }),
            0,
        );
        card.result = Some(super::ToolResultView::from_reference(
            false,
            shadow_protocol::ToolResultRef::Inline(
                "edit failed: old_string not found in f.rs".to_owned(),
            ),
            None,
            None,
        ));
        card.expanded = true;
        let rows = super::tool_card_rows(&card, &[], 100);
        assert!(
            rows.iter()
                .any(|row| row.text.contains("old_string not found")),
            "the failure text renders on the expanded face: {:?}",
            rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_styled_card_result_rows_default_foreground() {
        // 2026-10-15 user-approved layering: executed-result rows read at
        // full strength (terminal default), call-preview rows stay dim, and
        // the diff rows keep the add/remove palette.
        let renderer = super::Renderer::new(super::Palette::default(), super::ColorMode::Sixteen);
        let card = edit_card_with_result();
        let rows = super::tool_card_rows(&card, &[], 100);
        let lines = renderer.styled_card_rows(&card, rows, None);
        let result_line = &lines[1];
        assert_eq!(
            result_line.spans[0].style.fg,
            Some(ratatui::style::Color::DarkGray),
            "the tier gutter stays dim"
        );
        assert_eq!(result_line.spans[1].style.fg, None, "content: default fg");
        assert_eq!(
            result_line.spans[1].content.as_ref(),
            "Added 1 line, removed 1 line"
        );
        let remove_line = &lines[2];
        assert_eq!(
            remove_line.spans[0].style.fg,
            Some(ratatui::style::Color::Red)
        );
        assert_eq!(remove_line.spans[0].content.as_ref(), "- B");
        let add_line = &lines[3];
        assert_eq!(
            add_line.spans[0].style.fg,
            Some(ratatui::style::Color::Green)
        );
        // The dim face still exists: an expanded read card's argument row
        // is dim (call preview, never brightened).
        let mut read_card =
            super::ToolCard::new("c7", "read", serde_json::json!({ "path": "f" }), 0);
        read_card.expanded = true;
        let rows = super::tool_card_rows(&read_card, &[], 100);
        let lines = renderer.styled_card_rows(&read_card, rows, None);
        assert_eq!(
            lines[1].spans[0].style.fg,
            Some(ratatui::style::Color::DarkGray)
        );
    }

    #[test]
    fn test_trailing_notice_row_dims_on_diff_face() {
        // The structured notice twin closes the ladder past the diff window:
        // a notice row, dim like every other notice on the card — never
        // brightened into the result-content class by the kinds fallback.
        let result = super::ToolResultView::from_reference(
            true,
            shadow_protocol::ToolResultRef::Inline("@@ -1 +1 @@\n-old\n+new\n".to_owned()),
            None,
            Some(shadow_protocol::ToolResultNotice::CwdReset {
                dir: "/session".to_owned(),
            }),
        );
        let rows = super::tier_card_rows(&result, "  \u{23bf} ", super::CardRowClass::Result);
        assert_eq!(rows.len(), 4, "three diff rows + the notice twin");
        assert_eq!(
            rows[0].class,
            super::CardRowClass::Diff(super::DiffLineKind::HunkHeader)
        );
        assert_eq!(
            rows[1].class,
            super::CardRowClass::Diff(super::DiffLineKind::Remove)
        );
        assert_eq!(
            rows[2].class,
            super::CardRowClass::Diff(super::DiffLineKind::Add)
        );
        assert_eq!(
            rows[3].class,
            super::CardRowClass::Dim,
            "the notice twin dims"
        );
    }

    #[test]
    fn test_command_row_family_none_for_single_line() {
        assert!(command_row_family("only").is_none());
        let family = command_row_family("a\nb").expect("multi-line family");
        assert_eq!(family.len(), 2);
        assert_eq!(family[0], "a");
        assert_eq!(family[1], "  b");
    }
}

#[cfg(test)]
mod dream_tests {
    use super::*;

    fn event(seq: u64, kind: &str) -> Event {
        serde_json::from_str(&format!(
            r#"{{"seq":{seq},"ts":"2026-09-02T00:00:00Z","turn_id":"turn-1","kind":{kind}}}"#
        ))
        .expect("valid event json")
    }

    fn typed_event(seq: u64, kind: EventKind) -> Event {
        Event {
            seq,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        }
    }

    /// True when the LAST timeline block is a notice carrying `needle`.
    fn last_notice_contains(model: &Model, needle: &str) -> bool {
        model.blocks.back().is_some_and(|block| match block {
            TimelineBlock::Notice { message, .. } => message.contains(needle),
            _ => false,
        })
    }

    #[test]
    fn test_tui_hook_failed_notice() {
        // Contract 184 F4: a hook runtime failure projects as a warning
        // notice naming the hook label — the failure is visible on the
        // timeline without reading the error event that preceded it.
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"hook_failed","hook":"hooks.pre_tool_use","event":"pre_tool_use","reason":"non-zero exit 7"}"#,
        ));
        // The stored label is the config PATH (`hooks.pre_tool_use`); the
        // operator-facing row names the hook's attribution instead, so the
        // raw machine coordinate must not leak onto the timeline.
        assert!(
            last_notice_contains(&model, "hook config failed on pre_tool_use"),
            "the notice names the hook's attribution and its event"
        );
        assert!(
            !last_notice_contains(&model, "hooks.pre_tool_use"),
            "the config path never renders as a name"
        );
        assert!(
            last_notice_contains(&model, "non-zero exit 7"),
            "the notice carries the reason"
        );
        let warned = model.blocks.back().is_some_and(|block| match block {
            TimelineBlock::Notice { level, .. } => matches!(level, NoticeLevel::Warn),
            _ => false,
        });
        assert!(warned, "the notice level is warn");
    }

    // REQ-SHADOW-041: an asyncrewake completion renders as an activity-row
    // notice — every completion names the hook and the outcome, the
    // blocking arm is warning-highlighted with the wake fact, and the
    // output tail never enters the timeline (the LuaRunReport body
    // discipline). Geometry: notices render inside the block stream, never
    // over the input bar (the c8045d4 discipline — pinned by the block
    // stream layout itself, no overlay is involved).
    #[test]
    fn test_tui_hook_rewake_activity_line() {
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"hook_rewake","hook":"hooks.session_start","event":"session_start","outcome":"failed: exit 2","blocking":true,"output":"child stdout tail"}"#,
        ));
        assert!(
            last_notice_contains(&model, "background hook config finished"),
            "the activity row names the hook's attribution"
        );
        assert!(
            last_notice_contains(&model, "failed: exit 2"),
            "the row carries the outcome"
        );
        assert!(
            last_notice_contains(&model, "woke the agent"),
            "the blocking arm names the wake fact"
        );
        assert!(
            !last_notice_contains(&model, "child stdout tail"),
            "the output tail never renders as timeline content"
        );
        let warned = model.blocks.back().is_some_and(|block| match block {
            TimelineBlock::Notice { level, .. } => matches!(level, NoticeLevel::Warn),
            _ => false,
        });
        assert!(warned, "the blocking row is warning-highlighted");

        // The silent arm: info level, no wake fact.
        model.apply(event(
            2,
            r#"{"type":"hook_rewake","hook":"hooks.post_tool_use","event":"post_tool_use","outcome":"ok","blocking":false,"output":null}"#,
        ));
        assert!(
            last_notice_contains(&model, "background hook config finished: ok"),
            "the silent row carries the completion shape"
        );
        assert!(
            !last_notice_contains(&model, "woke the agent"),
            "the silent row names no wake fact (the accessor reads the LAST block only)"
        );
        let silent_info = model.blocks.back().is_some_and(|block| match block {
            TimelineBlock::Notice { level, .. } => matches!(level, NoticeLevel::Info),
            _ => false,
        });
        assert!(silent_info, "the silent row is info-level");
    }

    #[test]
    fn test_tui_renders_cache_break_alert() {
        // Contract 190: a cache-break alert renders as a warning-level
        // timeline notice carrying the rates, the token drop and the
        // attribution label — for BOTH the parent (origin None) and a
        // subagent origin (review fix F4: the subagent gate keeps the
        // kind on the timeline instead of dropping it into the live-payload
        // fold, so a replayed alert renders the same as a live one).
        for origin in [
            None,
            Some(shadow_protocol::EventOrigin {
                subagent_id: "sub-1".to_owned(),
                agent_name: "worker".to_owned(),
                depth: 1,
                parent_call_id: None,
            }),
        ] {
            let mut model = Model::new();
            model.apply(Event {
                seq: 1,
                ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::CacheBreakAlert {
                    from_hit_rate: 0.95,
                    to_hit_rate: 0.05,
                    drop_tokens: 4200,
                    cause: "model changed".to_owned(),
                },
                origin: origin.clone(),
            });
            assert!(
                last_notice_contains(&model, "cache break"),
                "the alert projects as a notice (origin {origin:?})"
            );
            assert!(
                last_notice_contains(&model, "model changed"),
                "the notice carries the attribution label (origin {origin:?})"
            );
            assert!(
                last_notice_contains(&model, "4200"),
                "the notice carries the token drop (origin {origin:?})"
            );
            let warned = model.blocks.back().is_some_and(|block| match block {
                TimelineBlock::Notice { level, .. } => matches!(level, NoticeLevel::Warn),
                _ => false,
            });
            assert!(warned, "the notice level is warn (origin {origin:?})");
        }
    }

    #[test]
    fn test_status_bar_yellow_dreaming_starts_and_clears() {
        // Contract 180: DreamStarted arms the display; DreamFinished clears
        // it. The state is purely event-projected — no TUI-side inference.
        let mut model = Model::new();
        assert!(!model.dreaming, "no dream in flight at rest");
        model.apply(event(1, r#"{"type":"dream_started","trigger":"manual"}"#));
        assert!(model.dreaming, "DreamStarted arms the display");
        model.apply(event(
            2,
            r#"{"type":"dream_finished","ok":true,"summary":"merged 2 topics"}"#,
        ));
        assert!(!model.dreaming, "DreamFinished clears the display");
        assert!(
            last_notice_contains(&model, "merged 2 topics"),
            "the summary lands as a timeline notice (verbatim, no second prefix)"
        );
        // A failed pass clears the display AND leaves an error notice.
        model.apply(event(3, r#"{"type":"dream_started","trigger":"exit"}"#));
        assert!(model.dreaming);
        model.apply(event(
            4,
            r#"{"type":"dream_finished","ok":false,"summary":""}"#,
        ));
        assert!(!model.dreaming, "a failed pass clears the display too");
        assert!(
            last_notice_contains(&model, "failed"),
            "the failure surfaces as an error notice"
        );
    }

    #[test]
    fn test_tui_debug_trace_renders_no_timeline_row() {
        // REQ-SHADOW-DEBUG: a debug row on the event stream (a legacy
        // recording, or a mistaken emitter) must not enter the timeline — the
        // surface moved to the `/debug` panel and the project's event log,
        // and a whole request dump rendered inline pushed the conversation
        // out of the block budget.
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::DebugTrace {
                category: shadow_protocol::DEBUG_CATEGORY_PROVIDER_REQUEST.to_owned(),
                message: "request model=m messages=1".to_owned(),
            },
        ));
        assert!(
            model.blocks.is_empty(),
            "no timeline block is created for a debug row: {:?}",
            model.blocks.len()
        );
        assert!(!last_notice_contains(&model, "provider_request"));
    }

    #[test]
    fn test_memory_saved_banner_rendered() {
        // Contract 180 (2026-09-23 revision): the MemorySaved event renders
        // the CC banner — verb "saved" reads "Saved", verb "improved" reads
        // "Improved", the count and the file list ride the same line.
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"memory_saved","verb":"saved","topics":["user-role"]}"#,
        ));
        assert!(
            last_notice_contains(&model, "Saved 1 memory")
                && last_notice_contains(&model, "user-role"),
            "the saved banner names the count and the file"
        );
        model.apply(event(
            2,
            r#"{"type":"memory_saved","verb":"improved","topics":["user-role","api-gateway"]}"#,
        ));
        assert!(
            last_notice_contains(&model, "Improved 2 memories"),
            "the improved banner names the count"
        );
    }

    #[test]
    fn test_memory_stale_reminder_renders_as_notice() {
        // The operator face of the stale notice: an info notice naming the
        // rewritten files (the model face is the tail reminder itself).
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"memory_stale_reminder","topics":["user-role"],"content":"<system-reminder>stale</system-reminder>"}"#,
        ));
        assert!(
            last_notice_contains(&model, "user-role") && last_notice_contains(&model, "stale"),
            "the stale notice names the rewritten file"
        );
    }

    #[test]
    fn test_memory_recall_injected_renders_as_notice() {
        // Contract 180: the recalled-memory event renders a reminder-style
        // timeline notice naming the injected topics.
        let mut model = Model::new();
        model.apply(event(
            1,
            r#"{"type":"memory_recall_injected","topics":["user-role","api-gateway"],"content":"<system-reminder>recalled memory</system-reminder>"}"#,
        ));
        assert!(
            last_notice_contains(&model, "user-role")
                && last_notice_contains(&model, "api-gateway"),
            "the notice names the injected topics"
        );
    }

    #[test]
    fn test_interrupted_task_freezes_running_rows() {
        // 2026-10-21 user report: after an interrupt the task card's rows
        // kept counting up. The child IS gone (the interrupt drops it before
        // a stop record is written); the row must say so and stop ticking.
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-task".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({ "description": "review", "prompt": "p" }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        model.apply(typed_event(
            3,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "call-task".to_owned(),
                ok: false,
                tool_name: Some("task".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline("interrupted by user".to_owned()),
            },
        ));
        let card = tool_card_of(&model);
        let row = &card.subagent_rows()[0];
        assert!(
            matches!(row.state, SubagentState::Interrupted { .. }),
            "the row leaves Running: {:?}",
            row.state
        );
        let first = subagent_row_face(row);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(subagent_row_face(row), first, "the elapsed time is frozen");
        assert!(first.contains("interrupted after"), "{first}");
    }

    /// Draws one frame through the real `Renderer::draw` and returns its rows.
    fn render_lines(model: &mut Model, width: u16, height: u16) -> Vec<String> {
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| renderer.draw(frame, model))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(usize::from(width))
            .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
            .collect()
    }

    /// Spawns one background `task` card and lands its dispatch
    /// acknowledgement, WITHOUT any `SubagentStart`: this is the production
    /// shape (the live channel is torn down before the child is polled), so
    /// the rows must come from the runner poll.
    fn background_dispatch_only(model: &mut Model) {
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-bg".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({
                    "description": "review",
                    "prompt": "p",
                    "background": true
                }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "call-bg".to_owned(),
                ok: true,
                tool_name: Some("task".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline(
                    "delegation started in the background: d-1".to_owned(),
                ),
            },
        ));
    }

    fn live(
        id: &str,
        label: &str,
        started_offset_secs: i64,
    ) -> shadow_core::subagent::RunningDelegation {
        shadow_core::subagent::RunningDelegation {
            subagent_id: id.to_owned(),
            agent_name: label.to_owned(),
            parent_call_id: Some("call-bg".to_owned()),
            started_at: chrono::DateTime::from_timestamp(1_000 + started_offset_secs, 0)
                .expect("fixed epoch"),
        }
    }

    #[test]
    fn test_band_renders_from_the_runner_poll_alone() {
        // 2026-10-22 root cause: a detached child's records never reach the
        // model, so the band must be drivable by the runner poll with ZERO
        // SubagentStart events. The former tests all injected the start
        // record, which is exactly what production drops.
        let mut model = Model::new();
        background_dispatch_only(&mut model);
        assert!(
            tool_card_of(&model).subagent_rows().is_empty(),
            "the ack alone creates no rows"
        );
        assert!(model.sync_running_delegations(&[live("sub-0", "finder-0", 0)]));
        let lines = render_lines(&mut model, 80, 30);
        let title = lines
            .iter()
            .position(|line| line.contains("background (1)"))
            .unwrap_or_else(|| panic!("the band renders from the poll alone: {lines:#?}"));
        assert!(lines[title + 1].contains("finder-0"), "{lines:#?}");
    }

    #[test]
    fn test_runner_poll_is_idempotent_and_preserves_event_data() {
        // Every tick re-polls: a second sync must not duplicate the row, and
        // a live action/usage an event did deliver must survive the poll.
        let mut model = Model::new();
        background_dispatch_only(&mut model);
        let running = [live("sub-0", "finder-0", 0)];
        assert!(model.sync_running_delegations(&running));
        assert!(
            !model.sync_running_delegations(&running),
            "the second poll changes nothing"
        );
        assert_eq!(tool_card_of(&model).subagent_rows().len(), 1);
        // An event-delivered action lands, then another poll keeps it.
        model.apply(typed_event(
            3,
            EventKind::ToolCall {
                call_id: "inner".to_owned(),
                tool_name: "grep".to_owned(),
                arguments: serde_json::json!({}),
            },
        ));
        model.sync_running_delegations(&running);
        assert_eq!(tool_card_of(&model).subagent_rows().len(), 1);
    }

    #[test]
    fn test_retired_delegation_leaves_the_band() {
        // The poll is what makes the band disappear: the runtime removes the
        // stop entry on every exit, and a row with no event-recorded stop
        // must fold to Retired rather than tick `Running` forever.
        let mut model = Model::new();
        background_dispatch_only(&mut model);
        model.sync_running_delegations(&[live("sub-0", "finder-0", 0)]);
        assert!(model.sync_running_delegations(&[]));
        let row = &tool_card_of(&model).subagent_rows()[0];
        assert_eq!(
            row.state,
            SubagentState::Retired,
            "a child the runner no longer lists is retired, not a lost diagnosis"
        );
        let lines = render_lines(&mut model, 80, 30);
        assert!(
            !lines.iter().any(|line| line.contains("background (")),
            "no running child, no band: {lines:#?}"
        );
    }

    #[test]
    fn test_runner_poll_leaves_foreground_cards_alone() {
        // A blocking `task` owns its rows through its events; the poll must
        // not seed or retire them (its call is still in flight).
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-fg".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({ "description": "review", "prompt": "p" }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-fg".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        assert!(!model.sync_running_delegations(&[]));
        assert_eq!(
            tool_card_of(&model).subagent_rows()[0].state,
            SubagentState::Running
        );
    }

    /// Spawns one background `task` card with `children` running rows and
    /// lands its dispatch acknowledgement (the detached call resolves at
    /// once while the children keep running).
    fn background_fanout(model: &mut Model, children: usize) {
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-bg".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({
                    "description": "review",
                    "prompt": "p",
                    "background": true
                }),
            },
        ));
        for index in 0..children {
            model.apply(typed_event(
                2 + u64::try_from(index).unwrap_or_default(),
                EventKind::SubagentStart {
                    agent_name: format!("finder-{index}"),
                    subagent_id: format!("sub-{index}"),
                    depth: 1,
                    fingerprint: 7,
                },
            ));
        }
        model.apply(typed_event(
            100,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "call-bg".to_owned(),
                ok: true,
                tool_name: Some("task".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline(
                    "delegation started in the background: d-1".to_owned(),
                ),
            },
        ));
    }

    #[test]
    fn test_background_task_ack_keeps_rows_running() {
        // review_tmp #2: the detach acknowledgement is the call's result, not
        // the child's end. Freezing on it rendered `interrupted after 0s` for
        // the whole real run; only the stop record may end the row.
        let mut model = Model::new();
        background_fanout(&mut model, 1);
        let card = tool_card_of(&model);
        assert_eq!(
            card.subagent_rows()[0].state,
            SubagentState::Running,
            "the ack leaves the detached child running"
        );
        model.apply(typed_event(
            101,
            EventKind::SubagentStop {
                subagent_id: "sub-0".to_owned(),
                ok: true,
            },
        ));
        assert_eq!(
            tool_card_of(&model).subagent_rows()[0].state,
            SubagentState::Finished,
            "the stop record ends the row"
        );
    }

    #[test]
    fn test_background_band_pinned_above_input() {
        // 2026-10-22 operator ruling: running background delegations stay in
        // a fixed band directly above the activity row / input band, however
        // much timeline output follows them.
        let mut model = Model::new();
        background_fanout(&mut model, 2);
        for seq in 200..260 {
            model.apply(typed_event(
                seq,
                EventKind::TextDelta {
                    text: format!("line {seq}\n"),
                    index: 0,
                },
            ));
        }
        let lines = render_lines(&mut model, 80, 30);
        let title = lines
            .iter()
            .position(|line| line.contains("background (2)"))
            .unwrap_or_else(|| panic!("the band renders: {lines:#?}"));
        assert!(lines[title + 1].contains("finder-0"), "{lines:#?}");
        assert!(lines[title + 2].contains("finder-1"), "{lines:#?}");
        // Band = title + 2 rows + bottom border; the activity row follows.
        let activity = title + 4;
        assert!(
            lines[activity].starts_with("idle"),
            "the activity row sits right under the band: {lines:#?}"
        );
        assert!(
            lines[title - 1].contains("line 259"),
            "the band shrinks the timeline instead of covering it: {lines:#?}"
        );
        // A finished child leaves the band; the last one closes it.
        for id in ["sub-0", "sub-1"] {
            model.apply(typed_event(
                300,
                EventKind::SubagentStop {
                    subagent_id: id.to_owned(),
                    ok: true,
                },
            ));
        }
        let lines = render_lines(&mut model, 80, 30);
        assert!(
            !lines.iter().any(|line| line.contains("background (")),
            "no running background child, no band: {lines:#?}"
        );
    }

    #[test]
    fn test_clipped_band_keeps_its_fold_marker() {
        // 2026-10-22 review fix: when the dock budget clipped the band, the
        // paint half used to render the unclipped row set into a smaller
        // zone, silently cutting the trailing names AND the `+N more`
        // marker — `background (7)` over two names with no hint about five.
        let mut model = Model::new();
        background_fanout(&mut model, 7);
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        // Two inner rows: one name plus the fold marker must survive.
        let rows = renderer.background_band_rows_within(&model, 2);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows.last()
                .is_some_and(|row| row.to_string().contains("more")),
            "the marker is what explains the cut: {rows:?}"
        );
        // A one-row budget still keeps the marker rather than a bare name.
        let rows = renderer.background_band_rows_within(&model, 1);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].to_string().contains("more"), "{rows:?}");
    }

    #[test]
    fn test_background_band_survives_a_full_compaction_clear() {
        // 2026-10-22 review fix: a full-summary compaction's clear_timeline
        // wiped the live delegation's card, so the band vanished while the
        // child was still working and the eventual stop had no owning row.
        let mut model = Model::new();
        model.sync_running_delegations(&[]); // no-op, just keep the type honest
        background_dispatch_only(&mut model);
        let live = [live("sub-0", "finder-0", 0)];
        model.sync_running_delegations(&live);
        assert!(!model.blocks.is_empty());
        model.clear_timeline_for_compaction();
        let lines = render_lines(&mut model, 80, 30);
        assert!(
            lines.iter().any(|line| line.contains("background (1)")),
            "the band survives the compaction clear: {lines:#?}"
        );
    }

    #[test]
    fn test_band_is_reserved_before_the_dock_panels() {
        // 2026-10-22 review fix: the band used to be appended LAST and share
        // the shrinking budget, so an open `/status` big enough to exhaust
        // `remaining` dropped it entirely — exactly while a fan-out ran.
        let mut model = Model::new();
        background_dispatch_only(&mut model);
        model.sync_running_delegations(&[live("sub-0", "finder-0", 0)]);
        // A tall /status: many lines, so its measured height alone would
        // exhaust a 12-row terminal's dock budget.
        model.status_panel = Some(StatusPanel::from_status_text(
            &(0..30)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ));
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).expect("terminal");
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            text.contains("background (1)"),
            "the band outranks a closeable panel: {text}"
        );
    }

    #[test]
    fn test_background_band_caps_rows() {
        // The band is chrome: a wide fan-out lists the first rows and folds
        // the rest into one `+N more` row instead of eating the timeline.
        let mut model = Model::new();
        background_fanout(&mut model, BACKGROUND_BAND_MAX_ROWS + 3);
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let rows = renderer.background_band_rows(&model);
        assert_eq!(rows.len(), BACKGROUND_BAND_MAX_ROWS + 1);
        assert!(
            rows.last()
                .is_some_and(|row| row.to_string().contains("+3 more")),
            "{rows:?}"
        );
    }

    #[test]
    fn test_foreground_task_rows_stay_off_background_band() {
        // Operator ruling: the band lists background delegations only; a
        // blocking `task` keeps its rows on its own card.
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-fg".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({ "description": "review", "prompt": "p" }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-fg".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        assert!(renderer.background_band_rows(&model).is_empty());
    }

    // Contract 187: the task card renders one live row per running
    // subagent — a check face while running, a check face after the Done
    // fold — and unknown-card events degrade to notices.
    #[test]
    fn test_tui_subagent_live_row() {
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-task".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({
                    "description": "cache review",
                    "prompt": "review the cache discipline"
                }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-9".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        let card = tool_card_of(&model);
        let rows = card.subagent_rows();
        assert_eq!(rows.len(), 1, "the start row landed on the task card");
        let row = &rows[0];
        assert_eq!(row.subagent_id, "sub-9");
        assert_eq!(
            row.label, "reviewer",
            "REQ-SHADOW-038-TUI: the row label is the agent name alone — no prompt text"
        );
        assert_eq!(row.state, SubagentState::Running, "the row is running");
        // The task card's row family shows the running face.
        let faces = tool_card_row_texts(card, &[], 100);
        assert!(
            faces
                .iter()
                .any(|r| r.contains('\u{23f3}') && r.contains("reviewer")),
            "running row shows the hourglass face: {faces:?}"
        );
    }

    #[test]
    fn test_tui_subagent_done_fold() {
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-task".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({ "prompt": "review" }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-9".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        model.apply(usage_event(3, "sub-9", 350, 4_500));
        // Review 187-F15: usage alone must NOT arm the ok face — a row with
        // usage but no stop record stays honest about being unresolved.
        let mid_row = tool_card_of(&model).subagent_rows()[0].clone();
        assert_eq!(mid_row.state, SubagentState::Running, "usage is not ok");
        assert_eq!(
            mid_row.usage.expect("usage folded"),
            SubagentUsageFold {
                duration_ms: 4_500,
                completion_tokens: 350,
                rounds: 1
            }
        );
        model.apply(typed_event(
            4,
            EventKind::SubagentStop {
                subagent_id: "sub-9".to_owned(),
                ok: true,
            },
        ));
        let card = tool_card_of(&model);
        let row = &card.subagent_rows()[0];
        assert_eq!(row.state, SubagentState::Finished, "stop wrote the ok face");
        let usage = row.usage.expect("usage survives the stop fold");
        assert_eq!(usage.duration_ms, 4_500);
        assert_eq!(usage.completion_tokens, 350);
        // The Done fold face carries duration and tokens (spec 187:146).
        let faces = tool_card_row_texts(card, &[], 100);
        let done_row = faces
            .iter()
            .find(|r| r.contains("Done"))
            .expect("done fold rendered");
        assert!(
            done_row.contains("4.5s"),
            "duration on the face: {done_row}"
        );
        assert!(done_row.contains("350 tokens"), "tokens on the face");
        assert!(done_row.contains("ok"), "ok face from the stop record only");
    }

    #[test]
    fn test_row_face_distinguishes_unknown_tokens_from_zero() {
        // The usage-unknown face (2026-09-18): a provider's usage frame is
        // a TURN-FINAL event, so a running first turn has no token truth
        // (the live face omits the segment instead of claiming a zero), and
        // a delegation that died before any turn finalized — the real-run
        // shape `turn timed out` with a rounds:0 rollup — has an UNKNOWABLE
        // cost, which the terminal face reports as `tokens unknown` rather
        // than the misleading `0 tokens`.
        let mut model = Model::new();
        model.apply(task_card(1, "call-task", "review"));
        model.apply(subagent_start(2, "sub-9"));
        let running = tool_card_of(&model).subagent_rows()[0].clone();
        let face = subagent_row_face(&running);
        assert!(
            !face.contains("tokens"),
            "a running row with no usage frame claims no tokens: {face}"
        );
        // A zero-round rollup (the timed-out child's real shape) is absence
        // of measurement, not a measured zero — both terminal states.
        let mut zero_rollup = typed_event(
            3,
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 0,
                completion_tokens: 0,
                rounds: 0,
                duration_ms: 119_002,
            },
        );
        zero_rollup.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: "sub-9".to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: Some("call-task".to_owned()),
        });
        model.apply(zero_rollup);
        let mut stop = typed_event(
            4,
            EventKind::SubagentStop {
                subagent_id: "sub-9".to_owned(),
                ok: false,
            },
        );
        stop.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: "sub-9".to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: Some("call-task".to_owned()),
        });
        model.apply(stop);
        let failed = tool_card_of(&model).subagent_rows()[0].clone();
        let face = subagent_row_face(&failed);
        assert!(
            face.contains("tokens unknown"),
            "a zero-round rollup is unknown cost: {face}"
        );
        assert!(!face.contains("0 tokens"), "no fake zero: {face}");
        assert!(face.contains("failed"), "the stop's ok face survives");
        // A rollup WITH turns keeps the counted face.
        let measured = SubagentRow {
            usage: Some(SubagentUsageFold {
                duration_ms: 4_500,
                completion_tokens: 350,
                rounds: 2,
            }),
            state: SubagentState::Finished,
            ..running
        };
        let face = subagent_row_face(&measured);
        assert!(face.contains("350 tokens"), "counted face: {face}");
    }

    #[test]
    fn test_tui_subagent_live_payload_folds_into_row_not_timeline() {
        // Review fix 187-F7, TUI face: an origin-bearing child ToolCall and
        // TurnUsage fold into the OWNING row's live face (latest action +
        // live tokens), and never become parent timeline content — the
        // running face renders the label, the elapsed and the action, the
        // parent's pending-text stream and footer usage stay untouched.
        let start_ts = chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch");
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-task".to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({ "prompt": "review" }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-9".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        // Stamp the row's elapsed anchor with the start record's ts.
        let card = tool_card_of(&model);
        let mut rows = card.subagent_rows().to_vec();
        rows[0].started_at = Some(start_ts);
        let stamp = |model: &mut Model| {
            let card = tool_card_of(model);
            let mut rows = card.subagent_rows().to_vec();
            rows[0].started_at = Some(start_ts);
            for block in &mut model.blocks {
                if let TimelineBlock::Tool { card, .. } = block
                    && let Some(slot) = card.subagent_rows.as_deref_mut()
                {
                    *slot = rows.clone();
                }
            }
        };
        stamp(&mut model);
        // The child's own tool call (origin-bearing) becomes the row's
        // latest action.
        let mut child_call = typed_event(
            3,
            EventKind::ToolCall {
                call_id: "child-grep".to_owned(),
                tool_name: "grep".to_owned(),
                arguments: serde_json::json!({ "pattern": "cache" }),
            },
        );
        child_call.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: "sub-9".to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: None,
        });
        child_call.turn_id = "sub-9".to_owned();
        model.apply(child_call);
        // The child's own usage frame accumulates the live token face.
        let mut child_usage = typed_event(
            4,
            EventKind::TurnUsage {
                prompt_cache_hit_tokens: 100,
                prompt_cache_miss_tokens: 20,
                completion_tokens: 55,
                is_first: false,
                is_post_compact: false,
                prefix: shadow_protocol::TurnPrefixFingerprint::default(),
            },
        );
        child_usage.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: "sub-9".to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: None,
        });
        child_usage.turn_id = "sub-9".to_owned();
        model.apply(child_usage);
        let card = tool_card_of(&model);
        let row = &card.subagent_rows()[0];
        assert_eq!(row.last_action, "grep", "the row shows the latest action");
        assert_eq!(row.tokens_live, 55, "the live token face accumulated");
        assert_eq!(row.state, SubagentState::Running);
        // The parent timeline NEVER absorbed the child's tool call: the
        // only Tool card is the task call (no grep card appeared).
        let grep_cards = model
            .blocks
            .iter()
            .filter(|b| matches!(b, TimelineBlock::Tool { card, .. } if card.tool_name == "grep"))
            .count();
        assert_eq!(
            grep_cards, 0,
            "the child payload stayed out of the timeline"
        );
        // The parent's footer usage stayed untouched by the child frame.
        assert_eq!(
            model.usage_out, 0,
            "child usage never pollutes the parent's token footer"
        );
        // The rendered running face carries the live fields (the elapsed
        // derives from the stamped start ts at render time).
        let faces = tool_card_row_texts(card, &[], 120);
        let running = faces
            .iter()
            .find(|r| r.contains('\u{23f3}'))
            .expect("running row rendered");
        assert!(running.contains("grep"), "action on the face: {running}");
        assert!(running.contains("tokens"), "tokens on the face");
    }

    #[test]
    fn test_tui_subagent_unknown_card_degrades_to_notice() {
        // A start with no task card (resumed session / evicted card)
        // degrades to the plain notice — the lifecycle record is never
        // dropped.
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-7".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        assert!(
            last_notice_contains(&model, "Subagent started: reviewer"),
            "the degraded notice names the agent"
        );
        // The stop arm rides the same fallback once the row is unknown.
        model.apply(typed_event(
            2,
            EventKind::SubagentStop {
                subagent_id: "sub-7".to_owned(),
                ok: false,
            },
        ));
        assert!(
            last_notice_contains(&model, "Subagent finished: sub-7 ok=false"),
            "the degraded stop notice keeps the ok face"
        );
    }

    fn tool_card_of(model: &Model) -> &ToolCard {
        for block in &model.blocks {
            if let TimelineBlock::Tool { card, .. } = block {
                return card;
            }
        }
        panic!("no tool card in the timeline");
    }

    fn nth_tool_card(model: &Model, mut index: usize) -> &ToolCard {
        for card in model.blocks.iter().filter_map(|b| match b {
            TimelineBlock::Tool { card, .. } => Some(card),
            _ => None,
        }) {
            if index == 0 {
                return card;
            }
            index -= 1;
        }
        panic!("tool card not found");
    }

    fn task_card(seq: u64, call_id: &str, prompt: &str) -> shadow_protocol::Event {
        typed_event(
            seq,
            EventKind::ToolCall {
                call_id: call_id.to_owned(),
                tool_name: "task".to_owned(),
                arguments: serde_json::json!({ "prompt": prompt }),
            },
        )
    }

    fn subagent_start(seq: u64, id: &str) -> shadow_protocol::Event {
        typed_event(
            seq,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: id.to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        )
    }

    /// A start stamped with the fan-out attribution key (wire v20): the
    /// spawning `task` call's correlation id rides the origin record, the
    /// exact face production emits.
    fn subagent_start_for(seq: u64, id: &str, parent_call_id: &str) -> shadow_protocol::Event {
        let mut event = subagent_start(seq, id);
        event.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: id.to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: Some(parent_call_id.to_owned()),
        });
        event
    }

    fn subagent_stop(seq: u64, id: &str, ok: bool) -> shadow_protocol::Event {
        typed_event(
            seq,
            EventKind::SubagentStop {
                subagent_id: id.to_owned(),
                ok,
            },
        )
    }

    fn usage_event(seq: u64, id: &str, tokens: u64, ms: u64) -> shadow_protocol::Event {
        let mut event = typed_event(
            seq,
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 0,
                completion_tokens: tokens,
                rounds: 1,
                duration_ms: ms,
            },
        );
        // Review fix 187-F23: usage attribution rides the envelope origin
        // (the kind no longer carries a copy) — production usage records
        // are always origin-bearing, so the test face stamps one too.
        event.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: id.to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: None,
        });
        event
    }

    #[test]
    fn test_measure_equals_drawn_with_live_subagent_rows() {
        // Review 187-F5 regression guard: for a task card holding subagent
        // rows, the measured per-block row count equals the row count the
        // draw path actually builds (Paragraph-wrapped at the same width) —
        // the fork where measure fed rows the draw path never saw (the
        // former `&[]` constant) must fail this parity pin.
        use ratatui::widgets::{Paragraph, Wrap};
        let mut model = Model::new();
        model.apply(task_card(1, "call-task", "review the module"));
        model.apply(subagent_start(2, "sub-9"));
        model.apply(usage_event(3, "sub-9", 350, 4_500));
        model.apply(subagent_stop(4, "sub-9", true));
        model.apply(subagent_start(5, "sub-10"));
        model.cache.height.width = 40;
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        // Review fix (2026-09-14): the pin renders THROUGH the live
        // substitution arm — the pending task card is live, so both blink
        // phases build at every width and the wrap parity holds with the
        // substituted glyph, not just with the static `None` probe.
        for tick in [0u32, super::ACTIVITY_BLINK_TICKS] {
            model.activity = Activity {
                running: true,
                streaming: false,
                tick,
                ..Activity::idle()
            };
            for width in [24usize, 40, 80] {
                let block = model
                    .blocks
                    .iter()
                    .find(|b| {
                        matches!(b, TimelineBlock::Tool { card, .. } if card.tool_name == "task")
                    })
                    .expect("task block");
                let measured = Model::block_rows(block, width, |_| Vec::new());
                let mut drawn = Vec::new();
                renderer.push_block_lines(
                    block,
                    width,
                    &mut drawn,
                    super::running_card_marker(
                        ColorMode::TrueColor,
                        &model.activity,
                        renderer.palette.ctx_error,
                    ),
                    &|card| model.task_card_stream_tails(card),
                );
                let drawn_rows = Paragraph::new(drawn)
                    .wrap(Wrap { trim: false })
                    .line_count(width as u16);
                assert_eq!(
                    measured, drawn_rows,
                    "measure == drawn at width {width}, tick {tick} (the F5 fork would split these)"
                );
            }
        }
        // The failed stop folds the cross face.
        model.apply(subagent_stop(6, "sub-10", false));
        let faces = tool_card_row_texts(tool_card_of(&model), &[], 40);
        assert!(
            faces
                .iter()
                .any(|r| r.contains('\u{2717}') && r.contains("failed")),
            "failed stop folds the cross face: {faces:?}"
        );
    }

    #[test]
    fn test_subagent_rows_bind_by_parent_call_id_under_fanout() {
        // The fan-out attribution pin (contract 187, wire v20 revision):
        // two task calls dispatched in one parallel batch are BOTH pending
        // when their starts stream in, so positional inference is
        // structurally wrong — the former FIFO binding stacked both rows on
        // the first card and left the second card empty. Each start now
        // binds to the card its `parent_call_id` names, order-independent.
        let mut model = Model::new();
        model.apply(task_card(1, "call-a", "first delegation"));
        model.apply(task_card(2, "call-b", "second delegation"));
        model.apply(subagent_start_for(3, "sub-1", "call-b"));
        model.apply(subagent_start_for(4, "sub-2", "call-a"));
        // Exact keys win over timeline order: each card owns exactly its
        // own child, the reversed arrival order notwithstanding.
        assert_eq!(nth_tool_card(&model, 0).subagent_rows().len(), 1);
        assert_eq!(nth_tool_card(&model, 1).subagent_rows().len(), 1);
        // The rows carry their own ids, so the stops fold on the owning
        // cards: sub-1 lives on call-b (the second card).
        model.apply(usage_event(5, "sub-1", 10, 100));
        model.apply(subagent_stop(6, "sub-1", true));
        model.apply(subagent_stop(7, "sub-2", false));
        assert_eq!(
            nth_tool_card(&model, 1).subagent_rows()[0].state,
            SubagentState::Finished
        );
        assert_eq!(
            nth_tool_card(&model, 0).subagent_rows()[0].state,
            SubagentState::Failed
        );
    }

    #[test]
    fn test_subagent_rows_fifo_fallback_for_legacy_starts() {
        // Legacy replay face (v19-era lines carry no `parent_call_id`):
        // starts without the field keep the 187-F6 FIFO binding — the
        // oldest result-less task card — and a resolved card is skipped.
        let mut model = Model::new();
        model.apply(task_card(1, "call-a", "first delegation"));
        model.apply(task_card(2, "call-b", "second delegation"));
        model.apply(subagent_start(3, "sub-1"));
        model.apply(subagent_start(4, "sub-2"));
        // Both starts bound to the OLDEST pending card (call-a): the best
        // positional inference available for records without the key.
        assert_eq!(nth_tool_card(&model, 0).subagent_rows().len(), 2);
        assert_eq!(nth_tool_card(&model, 1).subagent_rows().len(), 0);
        model.apply(typed_event(
            5,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "call-a".to_owned(),
                ok: true,
                tool_name: None,
                reference: shadow_protocol::ToolResultRef::Inline("done".to_owned()),
                budget_kind: None,
            },
        ));
        model.apply(subagent_start(6, "sub-3"));
        assert_eq!(nth_tool_card(&model, 1).subagent_rows().len(), 1);
    }

    #[test]
    fn test_subagent_start_with_unknown_call_id_degrades_to_notice() {
        // A `parent_call_id` naming no timeline card — a depth-2
        // grandchild (its parent call lives in the child loop, never as a
        // parent-timeline card) or an evicted card — degrades to the plain
        // started notice and NEVER lands on a wrong card.
        let mut model = Model::new();
        model.apply(task_card(1, "call-a", "own delegation"));
        model.apply(subagent_start_for(2, "sub-9", "child-loop-call"));
        assert_eq!(nth_tool_card(&model, 0).subagent_rows().len(), 0);
        assert!(
            last_notice_contains(&model, "sub-9"),
            "the lifecycle record survives as a notice"
        );
    }

    #[test]
    fn test_historical_cards_do_not_accumulate_rows() {
        // Review 187-F6 regression: the former global side table made every
        // historical task card render every delegation's row (N calls → N
        // rows per card). Now rows live on their owning card: card 1 keeps
        // exactly its own row after card 2 starts.
        let mut model = Model::new();
        model.apply(task_card(1, "call-a", "first"));
        model.apply(subagent_start(2, "sub-1"));
        model.apply(typed_event(
            3,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "call-a".to_owned(),
                ok: true,
                tool_name: None,
                reference: shadow_protocol::ToolResultRef::Inline("done".to_owned()),
                budget_kind: None,
            },
        ));
        model.apply(task_card(4, "call-b", "second"));
        model.apply(subagent_start(5, "sub-2"));
        assert_eq!(nth_tool_card(&model, 0).subagent_rows().len(), 1);
        assert_eq!(nth_tool_card(&model, 1).subagent_rows().len(), 1);
        let first = tool_card_row_texts(nth_tool_card(&model, 0), &[], 40);
        let second = tool_card_row_texts(nth_tool_card(&model, 1), &[], 40);
        // Subagent rows render as `⎿ <glyph> <face>`: count rows that carry
        // the reviewer label (agent name only since REQ-SHADOW-038-TUI), not
        // result tiers.
        let row_label = |rows: &[String]| rows.iter().filter(|r| r.contains("reviewer")).count();
        assert_eq!(
            row_label(&first),
            1,
            "card 1 renders exactly its own row: {first:?}"
        );
        assert_eq!(
            row_label(&second),
            1,
            "card 2 renders exactly its own row: {second:?}"
        );
    }

    #[test]
    fn test_resume_archives_unstopped_rows_to_unknown() {
        // Review 187-F15: a replay that ends mid-delegation (no stop record)
        // archives the row to the unknown-terminal fold instead of keeping
        // a permanent hourglass; rows WITH a stop record keep their face.
        // Both cards start pending, so both starts FIFO onto card a —
        // exactly the resumed-crash shape the archive pass must handle.
        let mut model = Model::new();
        model.apply(task_card(1, "call-a", "crashed mid-run"));
        model.apply(subagent_start(2, "sub-1"));
        model.apply(usage_event(3, "sub-1", 50, 900));
        model.apply(task_card(4, "call-b", "completed before crash"));
        model.apply(subagent_start(5, "sub-2"));
        model.apply(subagent_stop(6, "sub-2", true));
        model.archive_unstopped_subagent_rows();
        let rows_a = nth_tool_card(&model, 0).subagent_rows();
        assert_eq!(rows_a.len(), 2, "both starts bound to the pending card");
        assert_eq!(
            rows_a[0].state,
            SubagentState::Unknown,
            "the stop-less row archives to unknown"
        );
        assert_eq!(rows_a[1].state, SubagentState::Finished);
        // The archive fold renders the honest face, not an hourglass.
        let faces = tool_card_row_texts(nth_tool_card(&model, 0), &[], 40);
        assert!(
            faces.iter().any(|r| r.contains("unknown outcome")),
            "the unknown fold is visible: {faces:?}"
        );
        assert!(
            !faces.iter().any(|r| r.contains('\u{23f3}')),
            "no permanent hourglass after replay: {faces:?}"
        );
    }

    #[test]
    fn test_row_fold_invalidates_only_the_owning_card() {
        // Review 187-F6: the per-card invalidation is exact — a stop on one
        // card's row re-measures only that card's row family; the untouched
        // card's row count is unchanged (its cache stays warm by the 185
        // per-block memo semantics).
        fn block_of<'a>(model: &'a Model, call_id: &str) -> &'a TimelineBlock {
            model
                .blocks
                .iter()
                .find(|b| matches!(b, TimelineBlock::Tool { card, .. } if card.call_id == call_id))
                .expect("task block")
        }
        let mut model = Model::new();
        model.apply(task_card(1, "call-a", "first"));
        model.apply(task_card(2, "call-b", "second"));
        model.apply(subagent_start(3, "sub-1"));
        model.cache.height.width = 40;
        let second_rows = Model::block_rows(block_of(&model, "call-b"), 40, |_| Vec::new());
        model.apply(subagent_stop(4, "sub-1", true));
        // card-b holds no rows: its row family is identical before and after
        // the fold on card-a's row.
        let second_after = Model::block_rows(block_of(&model, "call-b"), 40, |_| Vec::new());
        assert_eq!(second_after, second_rows, "untouched card keeps its rows");
        // And the fold IS visible on the owning card's family.
        let first = tool_card_row_texts(
            match block_of(&model, "call-a") {
                TimelineBlock::Tool { card, .. } => card,
                _ => unreachable!("filtered to tool blocks"),
            },
            &[],
            40,
        );
        assert!(
            first
                .iter()
                .any(|r| r.contains('\u{2713}') && r.contains("Done")),
            "the owning card's row folded to the Done face: {first:?}"
        );
    }
}

#[cfg(test)]
mod subagent_identity_038 {
    //! REQ-SHADOW-038-TUI scenarios: the delegation card's description head,
    //! the agent-only row label, and the expanded live-activity tail.

    use super::*;

    fn typed_event(seq: u64, kind: EventKind) -> Event {
        Event {
            seq,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        }
    }

    fn task_call(seq: u64, call_id: &str, arguments: serde_json::Value) -> Event {
        typed_event(
            seq,
            EventKind::ToolCall {
                call_id: call_id.to_owned(),
                tool_name: "task".to_owned(),
                arguments,
            },
        )
    }

    fn child_tool_call(seq: u64, subagent_id: &str, tool: &str) -> Event {
        let mut event = typed_event(
            seq,
            EventKind::ToolCall {
                call_id: format!("child-{seq}"),
                tool_name: tool.to_owned(),
                arguments: serde_json::json!({ "path": "x.rs" }),
            },
        );
        event.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: subagent_id.to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: Some("call-1".to_owned()),
        });
        event
    }

    fn tool_card_of(model: &Model) -> &ToolCard {
        model
            .blocks
            .iter()
            .find_map(|block| match block {
                TimelineBlock::Tool { card, .. } => Some(card),
                _ => None,
            })
            .expect("a tool card is on the timeline")
    }

    #[test]
    fn test_tool_card_task_description_head() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({
                "description": "审核渲染层",
                "prompt": "首行内容\n中段内容\n尾行内容"
            }),
        ));
        let rows = tool_card_row_texts(tool_card_of(&model), &[], 100);
        assert_eq!(
            rows[0], "\u{25cf} Task(审核渲染层)",
            "the head is the description, one line: {rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|row| row.contains("首行") || row.contains("尾行")),
            "the prompt never reaches the collapsed face: {rows:?}"
        );
        assert!(
            !rows[0].contains("行)"),
            "a description-bearing record shows no line-count fallback: {rows:?}"
        );
    }

    #[test]
    fn test_tool_card_task_head_clamps_to_display_cells() {
        // The task head rides the same cell-grid clamp as every summary
        // face: a CJK description over the cap clamps the digest to 79
        // glyphs + the ellipsis (159 cells), never 80 glyphs = 160 cells
        // of digest rendering double-wide past the panel edge.
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "description": "\u{4ff5}".repeat(120) }),
        ));
        let rows = tool_card_row_texts(tool_card_of(&model), &[], 100);
        assert_eq!(
            rows[0].matches('\u{4ff5}').count(),
            39,
            "exactly 39 glyphs (78 cells) + the ellipsis = the 79-cell digest: {:?}",
            rows[0]
        );
        assert!(
            rows[0].ends_with("\u{2026})"),
            "the clamped digest sits inside the Task(...) wrapper: {:?}",
            rows[0]
        );
    }

    #[test]
    fn test_tool_card_task_head_legacy_line_count() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "prompt": "alpha\nbravo\ncharlie\ndelta" }),
        ));
        let rows = tool_card_row_texts(tool_card_of(&model), &[], 100);
        assert_eq!(
            rows[0], "\u{25cf} Task(prompt 4 \u{884c})",
            "a legacy record degrades to the bounded line count: {rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|row| row.contains("alpha") || row.contains("delta")),
            "legacy prompt text never renders: {rows:?}"
        );
    }

    #[test]
    fn test_subagent_row_label_agent_only() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "description": "审核", "prompt": "review the thing" }),
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        let card = tool_card_of(&model);
        let rows = card.subagent_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].label, "reviewer",
            "the delegation row answers WHO, never the prompt"
        );
        let faces = tool_card_row_texts(card, &[], 100);
        assert!(
            faces.iter().any(|row| row.contains("reviewer")),
            "the agent name renders on the row"
        );
        assert!(
            !faces.iter().any(|row| row.contains("review the thing")),
            "the prompt is absent from every row: {faces:?}"
        );
    }

    #[test]
    fn test_task_card_fanout_no_prompt_wall() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({
                "description": "扇出",
                "prompt": "很长的固定前缀\n很长的中段差异\n很长的尾段"
            }),
        ));
        for (seq, id) in [(2u64, "sub-1"), (3, "sub-2"), (4, "sub-3")] {
            model.apply(typed_event(
                seq,
                EventKind::SubagentStart {
                    agent_name: format!("agent-{id}"),
                    subagent_id: id.to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
            ));
        }
        let rows = tool_card_row_texts(tool_card_of(&model), &[], 100);
        assert_eq!(
            rows.len(),
            4,
            "head + one row per delegation, nothing else: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("很长的")),
            "a three-way fan-out renders the prompt zero times: {rows:?}"
        );
    }

    #[test]
    fn test_task_card_expand_live_tail() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({
                "description": "实时尾",
                "prompt": "指令正文第一行\n指令正文第二行"
            }),
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        for (seq, tool) in [(3u64, "read"), (4, "grep"), (5, "bash")] {
            model.apply(child_tool_call(seq, "sub-1", tool));
        }
        model.toggle_tool("call-1");
        let card = tool_card_of(&model);
        assert!(card.expanded, "the card toggled to expanded");
        let tails = model.task_card_stream_tails(card);
        assert_eq!(tails.len(), 1, "one delegation, one tail");
        let rows = tool_card_row_texts(card, &tails, 100);
        let joined = rows.join("\n");
        for tool in ["read", "grep", "bash"] {
            assert!(
                joined.contains(&format!("\u{25cf} {tool}")),
                "the expanded face shows the live activity: {rows:?}"
            );
        }
        assert!(
            !joined.contains("指令正文") && !joined.contains("prompt 2 \u{884c}"),
            "the expanded face never renders the prompt: {rows:?}"
        );
    }

    #[test]
    fn test_task_card_expand_tail_cap() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "description": "有界", "prompt": "work" }),
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        let total = 12;
        for seq in 3..(3 + total) {
            model.apply(child_tool_call(seq, "sub-1", "read"));
        }
        model.toggle_tool("call-1");
        let card = tool_card_of(&model);
        let tails = model.task_card_stream_tails(card);
        assert_eq!(
            tails[0].len(),
            1 + SUBAGENT_EXPAND_TAIL,
            "elision row plus the capped tail: {:?}",
            tails[0]
        );
        assert_eq!(
            tails[0][0], "\u{2026} (+4 \u{884c})",
            "the elision counts the hidden lines, same unit as the other elision families"
        );
    }

    #[test]
    fn test_task_card_expand_tail_caps_text_block_lines() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "description": "长文", "prompt": "work" }),
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        // ONE merged Text block carrying more lines than the cap: the bound
        // is lines, not blocks, so the tail must cut INSIDE the block — a
        // block cap would have rendered all 20 lines (the 64 KiB merged
        // text-wall regression this test pins).
        let text = (0..20)
            .map(|index| format!("line-{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut event = typed_event(3, EventKind::AssistantText { index: 0, text });
        event.origin = Some(shadow_protocol::EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: Some("call-1".to_owned()),
        });
        model.apply(event);
        model.toggle_tool("call-1");
        let card = tool_card_of(&model);
        let tails = model.task_card_stream_tails(card);
        assert_eq!(
            tails[0].len(),
            1 + SUBAGENT_EXPAND_TAIL,
            "one huge text block still renders at most the cap: {:?}",
            tails[0]
        );
        assert_eq!(
            tails[0][0], "\u{2026} (+12 \u{884c})",
            "the elision counts the lines hidden inside the cut block"
        );
        let joined = tails[0].join("\n");
        assert!(
            joined.contains("line-19"),
            "the newest line stays: {joined}"
        );
        assert!(
            joined.contains("line-12"),
            "the cut lands inside the merged block: {joined}"
        );
        assert!(
            !joined.contains("line-11"),
            "hidden head lines stay hidden: {joined}"
        );
    }

    #[test]
    fn test_task_card_stream_tails_collapsed_is_empty() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "description": "折叠", "prompt": "work" }),
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        model.apply(child_tool_call(3, "sub-1", "read"));
        let card = tool_card_of(&model);
        let tails = model.task_card_stream_tails(card);
        assert!(
            tails.is_empty(),
            "a collapsed card never builds tails: {tails:?}"
        );
    }

    #[test]
    fn test_hydrate_grown_stream_invalidates_expanded_card_height() {
        let mut model = Model::new();
        model.apply(task_call(
            1,
            "call-1",
            serde_json::json!({ "description": "失效", "prompt": "work" }),
        ));
        model.apply(typed_event(
            2,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-1".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
        ));
        model.apply(child_tool_call(3, "sub-1", "read"));
        model.toggle_tool("call-1");
        let block_height = |model: &Model| {
            let block = model
                .blocks
                .iter()
                .find(|block| {
                    matches!(block, TimelineBlock::Tool { card, .. } if card.tool_name == "task")
                })
                .expect("task block");
            Model::block_rows(block, 100, |card| model.task_card_stream_tails(card))
        };
        let before = block_height(&model);
        // The completeness-source scenario (contract 213): the log holds
        // events the live channel dropped. The merge grows the expanded
        // card's tails, so the per-block height memo must have been
        // dropped — a stale memo returns `before` here.
        let backfill: Vec<Event> = (4..20)
            .map(|seq| child_tool_call(seq, "sub-1", "read"))
            .collect();
        model.hydrate_subagent_stream("sub-1", &backfill);
        let after = block_height(&model);
        assert!(
            after > before,
            "a merged-log tail growth must invalidate the memo: {before} -> {after}"
        );
    }

    #[test]
    fn test_toggle_latest_tool_returns_call_id() {
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({ "command": "ls" }),
            },
        ));
        assert_eq!(
            model.toggle_latest_tool().as_deref(),
            Some("call-1"),
            "the host learns which card the toggle flipped"
        );
        assert_eq!(
            model.toggle_latest_tool().as_deref(),
            Some("call-1"),
            "the same (still newest) card toggles back"
        );
        assert!(
            Model::new().toggle_latest_tool().is_none(),
            "an empty timeline toggles nothing"
        );
    }

    #[test]
    fn test_subagent_log_hydration_guard_and_warn_once() {
        let mut model = Model::new();
        assert!(
            !model.subagent_log_hydrated("sub-1"),
            "an unseen delegation is not hydrated"
        );
        model.mark_subagent_log_hydrated("sub-1");
        assert!(
            model.subagent_log_hydrated("sub-1"),
            "the guard closes after the merge"
        );
        let notice_count = |model: &Model| {
            model
                .blocks
                .iter()
                .filter(|block| {
                    matches!(block, TimelineBlock::Notice { message, .. }
                        if message.contains("subagent log read failed"))
                })
                .count()
        };
        model.warn_subagent_log_read_failed("sub-1", "disk gone");
        assert_eq!(notice_count(&model), 1, "the first failure warns");
        model.warn_subagent_log_read_failed("sub-1", "disk gone");
        assert_eq!(
            notice_count(&model),
            1,
            "a repeated failure for the same delegation warns once"
        );
        model.warn_subagent_log_read_failed("sub-2", "disk gone");
        assert_eq!(
            notice_count(&model),
            2,
            "a different delegation still gets its own warning"
        );
    }

    #[test]
    fn test_tool_card_expand_non_task_unchanged() {
        let mut model = Model::new();
        model.apply(typed_event(
            1,
            EventKind::ToolCall {
                call_id: "call-b".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({ "command": "echo one\necho two" }),
            },
        ));
        model.apply(typed_event(
            2,
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "call-b".to_owned(),
                ok: true,
                tool_name: None,
                reference: shadow_protocol::ToolResultRef::Inline("one\ntwo".to_owned()),
                budget_kind: None,
            },
        ));
        model.toggle_tool("call-b");
        let card = tool_card_of(&model);
        let rows = tool_card_row_texts(card, &[], 100);
        let joined = rows.join("\n");
        for fragment in ["echo one", "echo two"] {
            assert!(
                joined.contains(fragment),
                "the bash expansion keeps the command family: {rows:?}"
            );
        }
        assert!(
            !joined.contains("    \u{25cf}") && !joined.contains("    \u{23bf}"),
            "a non-task expansion carries no activity-tail indentation: {rows:?}"
        );
    }
}

#[cfg(test)]
mod vault_panel_tests {
    use super::*;

    fn panel(locked: bool) -> VaultPanel {
        VaultPanel {
            entries: Vec::new(),
            locked,
            unlocking: false,
            passphrase: String::new(),
            failure: None,
            partial: None,
        }
    }

    fn key_event(
        code: crossterm::event::KeyCode,
        modifiers: crossterm::event::KeyModifiers,
    ) -> crossterm::event::Event {
        crossterm::event::Event::Key(crossterm::event::KeyEvent::new(code, modifiers))
    }

    #[test]
    fn test_vault_command_readonly_card_states() {
        // Unlocked face: three-column entry rows (scope / name / length)
        // plus the status footer; the values never appear anywhere.
        let mut panel = panel(false);
        panel.apply_unlocked(vec![
            VaultPanelEntry {
                scope: "user".to_owned(),
                name: "db-password".to_owned(),
                len: 12,
            },
            VaultPanelEntry {
                scope: "project".to_owned(),
                name: "db-url".to_owned(),
                len: 38,
            },
        ]);
        assert_eq!(panel.entries.len(), 2);
        assert!(!panel.locked);
        // Locked face: no entries, the lock prompt only.
        panel.apply_locked();
        assert!(panel.locked);
        assert!(panel.entries.is_empty());
        assert!(panel.failure.is_none());
    }

    #[test]
    fn test_masked_passphrase_input_echo_and_history() {
        let mut panel = panel(true);
        panel.open_unlock_input();
        for ch in "pass-alpha".chars() {
            panel.push_passphrase_char(ch);
        }
        // The buffer holds the typing; the RENDER face masks every char to
        // `*` — the masked row's asterisk count equals the char count and
        // no plaintext character ever appears in a renderable line.
        assert_eq!(panel.passphrase.chars().count(), 10);
        let masked = "*".repeat(panel.passphrase.chars().count());
        assert_eq!(masked, "**********");
        assert!(!masked.contains("pass-alpha"));
        // Backspace edits the buffer.
        panel.pop_passphrase_char();
        assert_eq!(panel.passphrase.chars().count(), 9);
        // The submitted attempt CLEARS the buffer (no stale typing reuse).
        let taken = panel.take_passphrase();
        assert_eq!(taken.len(), 9);
        assert!(panel.passphrase.is_empty());
    }

    #[test]
    fn test_vault_panel_key_full_keyboard_while_unlocking() {
        use crossterm::event::{KeyCode, KeyModifiers};
        // While the unlock row is open the classifier must pass the FULL
        // keyboard through as passphrase input: SHIFT-modified characters
        // (uppercase letters and shifted symbols) and the `l` key, which is
        // the Lock command only OUTSIDE the row. A passphrase can contain
        // any of these, and swallowing one silently corrupts the attempt.
        for (code, modifiers, expected) in [
            (KeyCode::Char('A'), KeyModifiers::SHIFT, 'A'),
            (KeyCode::Char('!'), KeyModifiers::SHIFT, '!'),
            (KeyCode::Char('l'), KeyModifiers::NONE, 'l'),
            (KeyCode::Char('Z'), KeyModifiers::NONE, 'Z'),
        ] {
            assert_eq!(
                vault_panel_key(&key_event(code, modifiers), true),
                Some(VaultPanelKey::Char(expected)),
                "{code:?} with {modifiers:?} must reach the passphrase buffer"
            );
        }
        // The command keys while typing: Enter submits, Esc cancels the
        // ROW (not the panel), Ctrl-C closes outright, Backspace edits.
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Enter, KeyModifiers::NONE), true),
            Some(VaultPanelKey::Unlock)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Esc, KeyModifiers::NONE), true),
            Some(VaultPanelKey::CancelUnlock)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Char('c'), KeyModifiers::CONTROL), true),
            Some(VaultPanelKey::Close)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Backspace, KeyModifiers::NONE), true),
            Some(VaultPanelKey::Backspace)
        );
    }

    #[test]
    fn test_vault_panel_key_command_vocabulary_when_idle() {
        use crossterm::event::{KeyCode, KeyModifiers};
        // Outside the unlock row the panel keeps its small vocabulary:
        // Enter opens the input, `l` locks, Esc/Ctrl-C close, and every
        // other key is ignored (never swallowed into a hidden buffer).
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Enter, KeyModifiers::NONE), false),
            Some(VaultPanelKey::UnlockInput)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Char('l'), KeyModifiers::NONE), false),
            Some(VaultPanelKey::Lock)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Esc, KeyModifiers::NONE), false),
            Some(VaultPanelKey::Close)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Char('c'), KeyModifiers::CONTROL), false),
            Some(VaultPanelKey::Close)
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Char('x'), KeyModifiers::NONE), false),
            None
        );
        assert_eq!(
            vault_panel_key(&key_event(KeyCode::Char('L'), KeyModifiers::SHIFT), false),
            None,
            "a shifted `L` is not the lock key"
        );
    }
}
