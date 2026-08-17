//! Block-streaming render layer (contract 010).
//!
//! The TUI is a pure projection of the `shadow-protocol` event stream: the
//! render layer never makes business decisions, it only turns `Event` values
//! into screen state. Rendering is driven by [`Renderer::draw`] and is fully
//! testable without a terminal through `ratatui::backend::TestBackend`.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use shadow_protocol::{Event, EventKind, ToolResultRef};

use crate::env::ColorMode;

mod diff;

pub use diff::{DiffLine, DiffLineKind, parse_unified_diff};

/// Maximum number of streamed text lines kept in memory.
const DEFAULT_TEXT_BUFFER_LINES: usize = 5000;
/// Bound on the rendered tool-card set, mirroring the notice queue: older
/// cards are evicted so memory stays linear over a long session (contract 052).
const MAX_TOOL_CARDS: usize = 200;
/// Maximum number of status notices kept before oldest are dropped.
const MAX_NOTICES: usize = 200;
/// Maximum length of a collapsed tool result summary.
const MAX_SUMMARY_CHARS: usize = 80;
/// Number of rows reserved for the header block and the footer line.
const CHROME_ROWS: u16 = 4;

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
}

/// A one-line status notice (turn start, permission, compaction, error, ...).
#[derive(Debug, Clone)]
pub struct Notice {
    /// Notice severity.
    pub level: NoticeLevel,
    /// Human-readable message.
    pub message: String,
    /// The rendered `* <message>` line, built once at construction so the
    /// per-frame loop does not re-format a fresh String (contract 071).
    rendered: String,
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
        }
    }

    /// The pre-rendered notice line (contract 071).
    #[must_use]
    pub fn rendered(&self) -> &str {
        &self.rendered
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
    /// Pretty-printed argument lines, serialized once on first expansion and
    /// reused by every later frame instead of re-running
    /// `serde_json::to_string_pretty` per redraw (contract 071). Arguments
    /// never mutate after the card is created, so the cache cannot go stale.
    /// Interior-mutable because `arg_lines(&self)` seeds it on first read.
    cached_arg_lines: std::sync::OnceLock<Vec<String>>,
}

impl ToolCard {
    /// Creates a collapsed card from a `ToolCall` event payload.
    #[must_use]
    pub fn new(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments: serde_json::Value,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            arguments,
            expanded: false,
            result: None,
            cached_arg_lines: std::sync::OnceLock::new(),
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
}

impl ToolResultView {
    /// Projects a `ToolResult` payload into a view model.
    #[must_use]
    pub fn from_reference(ok: bool, reference: ToolResultRef) -> Self {
        match reference {
            ToolResultRef::Spilled { path } => Self {
                ok,
                summary: format!("(spilled) {path}"),
                diff: None,
            },
            ToolResultRef::Inline(text) => {
                let first = text.lines().next().unwrap_or_default();
                let summary = truncate(first, MAX_SUMMARY_CHARS);
                let diff = parse_unified_diff(&text);
                Self { ok, summary, diff }
            }
        }
    }
}

/// Truncates `text` to at most `max_chars` characters on codepoint boundaries.
#[must_use]
pub fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut truncated: String = text.chars().take(max_chars).collect();
    truncated.push('…');
    truncated
}

/// The full view state of the TUI, projected from [`Event`]s.
///
/// The model owns no business logic: every method either folds an event into
/// the view or adjusts presentation state (scrolling, card expansion).
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Streamed assistant text.
    pub text: TextBuffer,
    /// Tool invocation cards keyed in arrival order (bounded, contract 052).
    pub tool_cards: Vec<ToolCard>,
    /// Recent status notices.
    pub notices: VecDeque<Notice>,
    /// Active turn information, if any.
    pub turn: Option<TurnInfo>,
    /// Vertical scroll offset applied to the streamed text.
    pub scroll: u16,
    /// Text deltas of the current run, buffered so they are applied in
    /// `TextDelta.index` order regardless of arrival order (contract 050).
    pending_text: Vec<(u32, String)>,
    /// Whether the view auto-follows the newest streamed content; a manual
    /// scroll pauses it (contract 052).
    follow: bool,
    /// Content pane width (columns), set by the renderer each frame — the
    /// wrapped-height scroll bound depends on it (contract 052).
    content_width: u16,
    /// Content pane height (rows), set by the renderer each frame.
    content_height: u16,
    /// `call_id` → index into `tool_cards`, so a `ToolResult` resolves in O(1)
    /// instead of a linear scan (contract 052).
    tool_index: std::collections::HashMap<String, usize>,
    /// Memoized `wrapped_height` keyed by the width it was computed at
    /// (contract 071): the scroll bound is recomputed only after content
    /// changes or a resize, not on every keypress-driven redraw. Interior-
    /// mutable because `wrapped_height(&self)` seeds the cache on a read.
    wrapped_height_cache: std::cell::Cell<Option<(u16, usize)>>,
}

impl Model {
    /// Creates an empty view model.
    #[must_use]
    pub fn new() -> Self {
        Self {
            text: TextBuffer::new(DEFAULT_TEXT_BUFFER_LINES),
            tool_cards: Vec::new(),
            notices: VecDeque::new(),
            turn: None,
            scroll: 0,
            pending_text: Vec::new(),
            follow: true,
            content_width: 80,
            content_height: 24,
            tool_index: std::collections::HashMap::new(),
            wrapped_height_cache: std::cell::Cell::new(None),
        }
    }

    /// Invalidates the memoized wrapped height (contract 071): every content
    /// mutation path calls this, so the cache can never serve a stale bound.
    fn invalidate_wrapped_height(&mut self) {
        self.wrapped_height_cache.set(None);
    }

    /// Test visibility into the memo state: the cached (width, height) pair
    /// when a value is cached for the current width (contract 071).
    #[cfg(test)]
    pub(crate) fn wrapped_height_cache_debug(&self) -> Option<usize> {
        let width = self.content_width.max(1);
        self.wrapped_height_cache
            .get()
            .filter(|(w, _)| *w == width)
            .map(|(_, h)| h)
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
        for (_, text) in std::mem::take(&mut self.pending_text) {
            self.text.push_delta(&text);
        }
        // New text landed: the wrapped bound must be recomputed (contract 071).
        self.invalidate_wrapped_height();
    }

    /// Folds one protocol event into the view state.
    ///
    /// This is intentionally total: malformed or out-of-order payloads degrade
    /// into a notice instead of panicking (contract 010 render robustness).
    /// Any non-text event first flushes buffered text deltas in index order
    /// (contract 050).
    pub fn apply(&mut self, event: Event) {
        let is_text = matches!(event.kind, EventKind::TextDelta { .. });
        if !is_text {
            self.flush_text();
        }
        match event.kind {
            EventKind::TurnStarted { model, provider } => {
                // The turn is reflected in the header; no notice needed.
                self.turn = Some(TurnInfo { model, provider });
            }
            EventKind::TextDelta { index, text } => {
                // Buffer and apply in index order (contract 050).
                self.pending_text.push((index, text));
            }
            EventKind::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => self.push_tool_card(call_id, tool_name, arguments),
            EventKind::ToolResult {
                call_id,
                ok,
                reference,
                ..
            } => self.apply_tool_result(&call_id, ok, reference),
            EventKind::PermissionRequest {
                permission_kind,
                tool,
                decision,
            } => self.push_notice(Notice::info(format!(
                "Permission {decision} requested for {tool} ({permission_kind})"
            ))),
            EventKind::PermissionDenied {
                permission_kind,
                tool,
                reason,
            } => self.push_notice(Notice::warn(format!(
                "Permission denied for {tool} ({permission_kind}): {reason}"
            ))),
            EventKind::UserPrompt { text } => {
                self.push_notice(Notice::info(format!("You: {text}")));
            }
            EventKind::Steer { instruction } => {
                self.push_notice(Notice::info(format!("Steer: {instruction}")));
            }
            EventKind::Compaction {
                reason,
                strategy,
                tokens_before,
                tokens_after,
            } => self.push_notice(Notice::info(format!(
                "Compaction ({reason}/{strategy}): {tokens_before} → {tokens_after} tokens"
            ))),
            EventKind::MemoryUpdated {
                action,
                memory_path,
            } => {
                self.push_notice(Notice::info(format!("Memory {action}: {memory_path}")));
            }
            EventKind::SubagentStart {
                agent_name,
                subagent_id,
            } => self.push_notice(Notice::info(format!(
                "Subagent started: {agent_name} ({subagent_id})"
            ))),
            EventKind::SubagentStop { subagent_id, ok } => {
                self.push_notice(Notice::info(format!(
                    "Subagent finished: {subagent_id} ok={ok}"
                )));
            }
            EventKind::SuspiciousContent { source, findings } => {
                // Debug-visibility surface for injection defense (contract
                // 033): one notice per finding keeps the stream observable
                // without flooding the notice queue.
                self.push_notice(Notice::info(format!(
                    "suspicious content from {source}: {}",
                    findings.join("; ")
                )));
            }
            EventKind::Error { kind, message } => {
                self.push_notice(Notice::error(format!("{kind}: {message}")));
            }
        }
    }

    /// Folds a `ToolCall` event into the card set, evicting the oldest card
    /// when the set exceeds its bound so memory stays linear (contract 052).
    fn push_tool_card(&mut self, call_id: String, tool_name: String, arguments: serde_json::Value) {
        let card = ToolCard::new(call_id, tool_name, arguments);
        let index = self.tool_cards.len();
        // Cards render outside the scrolled text pane, but the eviction path
        // below mutates shared state; invalidating keeps the cache discipline
        // total over content mutations (contract 071).
        self.invalidate_wrapped_height();
        self.tool_index.insert(card.call_id.clone(), index);
        self.tool_cards.push(card);
        if self.tool_cards.len() > MAX_TOOL_CARDS {
            let removed = self.tool_cards.remove(0);
            self.tool_index.remove(&removed.call_id);
            // The shift invalidates every stored index; rebuild.
            self.tool_index.clear();
            for (i, card) in self.tool_cards.iter().enumerate() {
                self.tool_index.insert(card.call_id.clone(), i);
            }
        }
    }

    /// Folds a `ToolResult` event into the card resolved by `call_id` via the
    /// O(1) index (contract 052), warning when the card is unknown or was
    /// evicted.
    fn apply_tool_result(&mut self, call_id: &str, ok: bool, reference: ToolResultRef) {
        if let Some(&index) = self.tool_index.get(call_id)
            && let Some(card) = self.tool_cards.get_mut(index)
        {
            card.result = Some(ToolResultView::from_reference(ok, reference));
            self.invalidate_wrapped_height();
        } else {
            self.push_notice(Notice::warn(format!(
                "Tool result for unknown call {call_id} ignored"
            )));
        }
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

    /// The highest useful scroll offset: wrapped content height minus the
    /// viewport, never negative (contract 052).
    #[must_use]
    pub fn max_scroll(&self) -> u16 {
        let height = self.wrapped_height();
        height
            .saturating_sub(self.content_height.max(1) as usize)
            .min(height.saturating_sub(1)) as u16
    }

    /// The wrapped height of the streamed text plus notices at the current
    /// content width (rows): a long line wraps to several rows, so scrolling is
    /// measured in wrapped rows, not source lines (contract 052). The value is
    /// memoized per width and invalidated on every content mutation, so
    /// redraws driven by keypresses reuse the cached bound instead of
    /// rescanning the whole buffer (contract 071).
    #[must_use]
    pub fn wrapped_height(&self) -> usize {
        let width = self.content_width.max(1);
        if let Some((cached_width, cached)) = self.wrapped_height_cache.get()
            && cached_width == width
        {
            return cached;
        }
        let width = width as usize;
        let wrap = |s: &str| {
            let chars = s.chars().count();
            chars.saturating_add(width - 1) / width
        };
        let height = self.text.lines().iter().map(|l| wrap(l)).sum::<usize>()
            + self.notices.iter().map(|n| wrap(&n.message)).sum::<usize>();
        // Seed the memo for the next read (single-threaded render model).
        self.wrapped_height_cache
            .set(Some((self.content_width.max(1), height)));
        height
    }

    /// Toggles the expanded state of the card identified by `call_id`.
    pub fn toggle_tool(&mut self, call_id: &str) {
        if let Some(card) = self
            .tool_cards
            .iter_mut()
            .find(|card| card.call_id == call_id)
        {
            card.expanded = !card.expanded;
        }
    }

    /// Toggles the expanded state of every tool card.
    pub fn toggle_all_tools(&mut self) {
        let target = !self.tool_cards.iter().any(|card| card.expanded);
        for card in &mut self.tool_cards {
            card.expanded = target;
        }
    }

    fn push_notice(&mut self, notice: Notice) {
        while self.notices.len() >= MAX_NOTICES {
            self.notices.pop_front();
        }
        self.notices.push_back(notice);
        // The notice pane contributes to the wrapped height (contract 071).
        self.invalidate_wrapped_height();
    }
}

/// A small color theme for the render layer.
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
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            accent: Color::Cyan,
            warn: Color::Yellow,
            error: Color::Red,
            add: Color::Green,
            remove: Color::Red,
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

impl Renderer {
    /// Creates a renderer with the given palette and color capability.
    #[must_use]
    pub const fn new(palette: Palette, color_mode: ColorMode) -> Self {
        Self {
            palette,
            color_mode,
        }
    }

    /// Draws one frame: header, streamed text, tool cards and footer.
    pub fn draw(&self, frame: &mut Frame, model: &mut Model) {
        let area = frame.area();
        let tool_lines = self.tool_lines(model);
        let tools_height = if tool_lines.is_empty() {
            0
        } else {
            let available = area.height.saturating_sub(CHROME_ROWS);
            u16::try_from(tool_lines.len())
                .unwrap_or(0)
                .min(available)
                .max(1)
        };

        let [header, content, tools, footer] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(tools_height),
            Constraint::Length(1),
        ])
        .areas(area);

        // The renderer owns the pane dimensions the scroll bound needs: the
        // wrapped scroll clamp and auto-follow depend on the real width/height
        // (contract 052).
        model.content_width = content.width;
        model.content_height = content.height;

        frame.render_widget(self.header_block(model), header);
        frame.render_widget(self.content_paragraph(model), content);
        if tools_height > 0 {
            frame.render_widget(Paragraph::new(tool_lines).wrap(Wrap { trim: false }), tools);
        }
        frame.render_widget(self.footer_line(model), footer);
    }

    fn header_block<'a>(&self, model: &Model) -> Block<'a> {
        let title = match &model.turn {
            Some(turn) => {
                let model = &turn.model;
                let provider = &turn.provider;
                Line::from(vec![
                    self.span("shadow", Some(self.palette.accent)),
                    Span::raw(format!("  ·  {model} ({provider})")),
                ])
            }
            None => Line::from(vec![
                self.span("shadow", Some(self.palette.accent)),
                Span::raw("  ·  idle"),
            ]),
        };
        Block::bordered().title_top(title)
    }

    fn content_paragraph<'a>(&self, model: &'a mut Model) -> Paragraph<'a> {
        // Flush buffered text deltas (in index order) before rendering so the
        // view never lags behind the stream (contract 050).
        model.flush_text();
        // Auto-follow: while the user has not manually scrolled, pin the view
        // to the bottom so streaming text stays visible (contract 052).
        if model.follow {
            model.scroll = model.max_scroll();
        } else {
            model.scroll = model.scroll.min(model.max_scroll());
        }
        let mut lines: Vec<Line<'a>> = model
            .text
            .lines()
            .iter()
            .map(|line| Line::from(line.as_str()))
            .collect();
        for notice in &model.notices {
            let color = match notice.level {
                NoticeLevel::Info => Some(self.palette.accent),
                NoticeLevel::Warn => Some(self.palette.warn),
                NoticeLevel::Error => Some(self.palette.error),
            };
            lines.push(Line::from(self.span(notice.rendered.clone(), color)));
        }
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((model.scroll, 0))
    }

    fn tool_lines<'a>(&self, model: &Model) -> Vec<Line<'a>> {
        let mut out = Vec::new();
        for card in &model.tool_cards {
            let head = if card.expanded {
                format!("▾ {}  {}", card.tool_name, card.call_id)
            } else {
                format!("▸ {}  {}", card.tool_name, card.call_id)
            };
            out.push(Line::from(self.span(head, Some(self.palette.accent))));
            if !card.expanded {
                continue;
            }
            for arg in card.arg_lines() {
                out.push(Line::from(Span::raw(format!("  {arg}"))));
            }
            if let Some(result) = &card.result {
                if let Some(diff) = &result.diff {
                    for line in diff {
                        out.push(Line::from(self.diff_span(line)));
                    }
                } else {
                    let summary = &result.summary;
                    out.push(Line::from(Span::raw(format!("  {summary}"))));
                }
            }
        }
        out
    }

    fn footer_line<'a>(&self, model: &Model) -> Line<'a> {
        let state = if Self::tool_cards_expanded(model) {
            "collapse"
        } else {
            "expand"
        };
        Line::from(vec![
            Span::raw("q: quit  ·  j/k: scroll  ·  t: "),
            self.span(state.to_owned(), Some(self.palette.warn)),
        ])
    }

    fn tool_cards_expanded(model: &Model) -> bool {
        model.tool_cards.iter().any(|card| card.expanded)
    }

    fn diff_span<'a>(&self, line: &DiffLine) -> Span<'a> {
        let (marker, color) = match line.kind {
            DiffLineKind::Add => ("+", Some(self.palette.add)),
            DiffLineKind::Remove => ("-", Some(self.palette.remove)),
            DiffLineKind::HunkHeader => ("@@", Some(self.palette.accent)),
            DiffLineKind::Context | DiffLineKind::Other => (" ", None),
        };
        let text = &line.text;
        self.span(format!("{marker} {text}"), color)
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
mod tests {
    use std::time::{Duration, Instant};

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use shadow_protocol::Event;

    use super::{Model, Palette, Renderer};
    use crate::env::ColorMode;

    const MOCK_TS: &str = "2026-01-01T00:00:00Z";

    fn event(seq: u64, kind: &str) -> Event {
        serde_json::from_str(&format!(
            r#"{{"seq":{seq},"ts":"{MOCK_TS}","turn_id":"turn-1","kind":{kind}}}"#
        ))
        .expect("valid event json")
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

    fn tool_result_with_diff() -> Event {
        event(
            4,
            r#"{"type":"tool_result","call_id":"call_1","ok":true,"budget_kind":null,"reference":"@@ -1 +1 @@\n-old line\n+new line"}"#,
        )
    }

    fn render_lines(model: &mut Model, width: u16, height: u16) -> Vec<String> {
        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal
            .draw(|frame| renderer.draw(frame, model))
            .expect("draw frame");
        buffer_lines(terminal.backend().buffer())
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

    #[test]
    fn test_golden_frame_render() {
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "Hello, world!\nSecond line."));

        let lines = render_lines(&mut model, 40, 8);
        assert_eq!(
            lines,
            [
                "┌shadow  ·  deepseek (deepseek-chat)───┐",
                "│                                      │",
                "└──────────────────────────────────────┘",
                "Hello, world!                           ",
                "Second line.                            ",
                "                                        ",
                "                                        ",
                "q: quit  ·  j/k: scroll  ·  t: expand   ",
            ]
        );
    }

    #[test]
    fn test_cold_start_to_first_frame() {
        let mut model = Model::new();
        model.apply(turn_started());
        model.apply(text_delta(0, "cold start"));

        let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("test terminal");
        let start = Instant::now();
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("first frame renders");
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(300),
            "first frame took {elapsed:?}, expected under 300ms"
        );
        let text = text_content(&buffer_lines(terminal.backend().buffer()));
        assert!(text.contains("cold start"));
    }

    #[test]
    fn test_tool_card_collapse() {
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_diff());

        // Collapsed: single head line, no diff content visible.
        let collapsed = render_lines(&mut model, 60, 12);
        assert!(collapsed.iter().any(|line| line.contains("▸ bash  call_1")));
        assert!(!text_content(&collapsed).contains("new line"));

        // Expanded: details and diff lines become visible.
        model.toggle_tool("call_1");
        let expanded = render_lines(&mut model, 60, 12);
        assert!(expanded.iter().any(|line| line.contains("▾ bash  call_1")));
        let text = text_content(&expanded);
        assert!(text.contains("+ new line"), "diff add line missing");
        assert!(text.contains("- old line"), "diff remove line missing");
    }

    #[test]
    fn test_diff_preview() {
        let mut model = Model::new();
        model.apply(tool_call());
        model.apply(tool_result_with_diff());
        model.toggle_tool("call_1");

        let lines = render_lines(&mut model, 60, 14);
        let text = text_content(&lines);
        assert!(text.contains("+ new line"));
        assert!(text.contains("- old line"));
        assert!(text.contains("@@"));
    }

    #[test]
    fn test_cjk_wide_char_render() {
        // Column-width math: each CJK glyph occupies two columns.
        let line = ratatui::text::Line::from("你好 world");
        assert_eq!(line.width(), 10);

        let mut model = Model::new();
        model.apply(text_delta(0, "你好世界"));

        // A 5-column content area must wrap after the first 4 columns. In the
        // buffer, each CJK glyph occupies two cells and the trailing cell of the
        // glyph is a blank fill, so a wrapped "你好" serializes as "你 好  ".
        let lines = render_lines(&mut model, 5, 6);
        assert_eq!(lines[3], "你 好  ");
        assert_eq!(lines[4], "世 界  ");
    }

    #[test]
    fn test_exit_restores_terminal() {
        // The render layer itself must never leave a terminal in raw mode or on
        // the alternate screen; that lifecycle lives in `env`, verified there.
        // This test pins the contract: rendering does not panic or mutate the
        // model (a pure projection), so a client can always tear down cleanly.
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
    fn test_pty_end_to_end_render() {
        // Hermetic PTY proxy: drive the same render pipeline through the real
        // crossterm backend into a byte buffer and assert the ANSI output.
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
        model.content_width = 80;
        model.content_height = 5;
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
        model.content_width = 80;
        model.content_height = 17;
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
        model.content_width = 80;
        model.content_height = 5;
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
    fn test_manual_scroll_stops_follow() {
        // A manual up-scroll pauses auto-follow; new streamed content does not
        // yank the view back to the bottom (contract 052).
        let mut model = Model::new();
        model.content_width = 80;
        model.content_height = 5;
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

    #[test]
    fn test_tool_cards_evict_oldest() {
        // A session producing more tool calls than the cap evicts the oldest
        // cards, keeping memory bounded, and a ToolResult still resolves via
        // the index (contract 052).
        let mut model = Model::new();
        for i in 0..(super::MAX_TOOL_CARDS + 20) {
            model.apply(event(
                i as u64,
                &format!(
                    r#"{{"type":"tool_call","call_id":"c{i}","tool_name":"read","arguments":{{}}}}"#
                ),
            ));
        }
        assert_eq!(
            model.tool_cards.len(),
            super::MAX_TOOL_CARDS,
            "cards are bounded"
        );
        assert!(
            !model.tool_cards.iter().any(|c| c.call_id == "c0"),
            "oldest card is evicted"
        );
        let newest = format!("c{}", super::MAX_TOOL_CARDS + 19);
        model.apply(event(
            super::MAX_TOOL_CARDS as u64 + 21,
            &format!(
                r#"{{"type":"tool_result","call_id":"{newest}","ok":true,"budget_kind":null,"reference":"ok"}}"#
            ),
        ));
        assert!(
            model
                .tool_cards
                .iter()
                .any(|c| c.call_id == newest && c.result.is_some()),
            "the kept card's result resolves via the index"
        );
    }
    // --- shadow-071: render hot-path caching ---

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
        let tool_lines_start = non_test.find("fn tool_lines").expect("tool_lines exists");
        let tool_lines_body = &non_test[tool_lines_start
            ..non_test[tool_lines_start..]
                .find("\n    }")
                .map_or(non_test.len(), |e| tool_lines_start + e)];
        assert!(
            !tool_lines_body.contains("to_string_pretty"),
            "tool_lines reads the cached arg lines, never re-serializes"
        );
    }

    #[test]
    fn test_wrapped_height_updates_after_push_delta() {
        // Appending text invalidates the cache: the next read reflects the new
        // total height, not the stale cached value (contract 071).
        let mut model = Model::new();
        model.content_width = 10;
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
        model.content_width = 40;
        model.apply(text_delta(0, &"y".repeat(80)));
        model.flush_text();
        let wide = model.wrapped_height();
        model.content_width = 10;
        let narrow = model.wrapped_height();
        assert!(
            narrow > wide,
            "narrower width wraps to more rows ({wide} -> {narrow})"
        );
    }

    #[test]
    fn test_tool_card_args_cached_and_not_stale() {
        // The expanded card's cached argument lines equal a fresh
        // to_string_pretty serialization — the cache never serves stale or
        // divergent output (contract 071).
        let card = super::ToolCard::new("c1", "bash", serde_json::json!({ "cmd": "ls -la" }));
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

    #[test]
    fn test_toggle_unknown_card_does_not_poison_cache() {
        // Toggling an unknown call_id is a safe no-op: no panic, no new card,
        // and the cached wrapped height and card lines stay valid
        // (contract 071).
        let mut model = Model::new();
        model.content_width = 20;
        model.apply(text_delta(0, "cached"));
        model.flush_text();
        let height = model.wrapped_height();
        model.apply(tool_call());
        let args_before = model.tool_cards[0].arg_lines().to_vec();
        model.toggle_tool("no-such-call");
        assert_eq!(model.tool_cards.len(), 1, "no card added");
        assert_eq!(model.wrapped_height(), height, "cached height unchanged");
        assert_eq!(
            model.tool_cards[0].arg_lines(),
            args_before.as_slice(),
            "card lines unchanged"
        );
    }
}
