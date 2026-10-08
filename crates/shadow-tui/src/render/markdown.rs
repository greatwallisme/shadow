//! Stream-friendly markdown rendering (contract 131).
//!
//! Maps a markdown source onto styled ratatui lines with a deliberately
//! restrained style vocabulary — 4 semantic colors plus bold/italic/
//! underlined modifiers — so the result cannot clash with the user's
//! terminal theme (the codex `styles.md` law). The renderer is a pure
//! function: [`render_markdown`] turns source text into lines, and a
//! `table_open` flag tells the streaming caller when the source ended
//! inside a table block (a half table must never reach the screen —
//! codex `table_holdback` semantics).

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// One rendered markdown source: the styled lines plus the holdback flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownRender {
    /// Styled lines, in source order.
    pub lines: Vec<Line<'static>>,
    /// True when the source ended inside a table block: the streaming
    /// caller must keep these lines off screen until the table closes.
    pub table_open: bool,
}

/// Renders `source` into styled lines (pure; see [`MarkdownRender`]). The
/// content width is unbounded, so tables keep the legacy fixed grid
/// byte-for-byte — the width-aware pass only engages through
/// [`render_markdown_with`] (contract 214 wide-screen parity).
#[must_use]
pub fn render_markdown(source: &str) -> MarkdownRender {
    render_markdown_with(source, MdColors::default(), u16::MAX)
}

/// Renders `source` with the caller's color vocabulary (the render layer
/// passes its [`MdColors`] so headings and table rules share the palette
/// single source instead of hard-coding a color here) and the available
/// content width: a table whose intrinsic grid exceeds `width` shrinks its
/// columns and wraps cell text inside the grid (contract 214).
#[must_use]
pub fn render_markdown_with(source: &str, colors: MdColors, width: u16) -> MarkdownRender {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    let mut renderer = LineBuilder::new(colors, width);
    for event in Parser::new_ext(source, options) {
        renderer.push(event);
    }
    let table_open = source_ends_in_table(source);
    // pulldown-cmark tolerantly CLOSES a truncated table (it always emits
    // `End(Table)`), so event-level holdback can never trigger; the source
    // itself decides: a trailing line that starts with `|` means the table
    // is still streaming and must be held off screen (codex table_holdback
    // intent, contract 131). The flag is consumed HERE (contract 214): the
    // half table's grid — the last one drawn — is truncated so the
    // streaming screen never shows it, and the row measure inherits the
    // same view for free.
    let held_table = table_open.then_some(renderer.table_start).flatten();
    let mut result = renderer.finish();
    result.table_open = table_open;
    if let Some(start) = held_table {
        result.lines.truncate(start);
    }
    result
}

/// True when `source` ends inside a table: the last non-blank line starts
/// with `|` but does not end with one (a table row / separator row still
/// being streamed — a complete row is closed by its trailing `|`).
#[must_use]
fn source_ends_in_table(source: &str) -> bool {
    source
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|last| last.trim_start().starts_with('|') && !last.trim_end().ends_with('|'))
}

/// The 4-semantic-color vocabulary shared with the render layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MdColors {
    /// Code and links.
    pub code: Color,
    /// Blockquote text.
    pub quote: Color,
    /// Headings (the accent the surrounding frame uses) and the table
    /// rule/border glyphs — one accent keeps block structure one voice.
    pub accent: Color,
}

impl Default for MdColors {
    fn default() -> Self {
        Self {
            code: Color::Cyan,
            quote: Color::Green,
            accent: Color::Cyan,
        }
    }
}

/// The item marker of one open list nesting level. `Ordered` carries the
/// next number to issue: pulldown-cmark hands the list's start number in
/// `Tag::List(Some(n))` and incrementing per item is the renderer's job.
#[derive(Debug, Clone, Copy)]
enum ListMarker {
    Bullet,
    Ordered { next: u64 },
}

/// A pending styled line: spans accumulated for the current source line.
#[derive(Debug, Default, Clone)]
struct OpenLine {
    spans: Vec<Span<'static>>,
}

impl OpenLine {
    /// Pushes plain text styled from the caller's inline state (strong/em/
    /// link/quote depth live on the builder, so the style is computed there).
    fn push_text(&mut self, text: &str, style: Style) {
        if style == Style::new() {
            self.spans.push(Span::raw(text.to_owned()));
        } else {
            self.spans.push(Span::styled(text.to_owned(), style));
        }
    }
}

/// Accumulates pulldown-cmark events into styled lines.
#[derive(Debug, Default)]
struct LineBuilder {
    lines: Vec<Line<'static>>,
    open: Option<OpenLine>,
    /// In a fenced/indented code block.
    in_code_block: bool,
    /// Strong (bold) emphasis depth.
    strong: u8,
    /// Emphasis (italic) depth.
    em: u8,
    /// Prefix depth of nested blockquotes.
    quote_depth: u8,
    /// List-item marker for the current list nesting. An ordered list
    /// carries its next item number so `Tag::Item` issues and increments
    /// it — the constant `"1. "` prefix rendered every item as 1 (the
    /// bug.md field report).
    list_markers: Vec<ListMarker>,
    /// Open table nesting (holdback detection).
    table_depth: u8,
    /// The current table row is the header row (render a separator after it).
    in_table_head: bool,
    /// Completed cell texts of the current table row.
    table_cells: Vec<String>,
    /// Line index where the most recent table's grid started: the holdback
    /// truncates from here when the source ends inside a table (contract
    /// 131/214).
    table_start: Option<usize>,
    /// Completed rows of the open table, held until `End(Table)` so the
    /// whole grid renders at once with computed column widths.
    table_rows: Vec<Vec<String>>,
    /// The cell text currently accumulating (inline text inside a cell).
    table_cell_text: String,
    /// Link underline state (link text is cyan + underlined).
    link: bool,
    /// The heading currently open (its level), so the heading text styles
    /// from the heading voice instead of the inline one.
    heading_level: Option<usize>,
    colors: MdColors,
    /// The available content width: a table whose intrinsic grid exceeds
    /// this shrinks its columns and wraps cell text inside the grid
    /// (contract 214).
    width: u16,
}

impl LineBuilder {
    fn new(colors: MdColors, width: u16) -> Self {
        Self {
            colors,
            width,
            ..Self::default()
        }
    }

    /// The heading voice: accent + bold; H3+ drops to dark gray so the
    /// hierarchy reads without the raw `#` markers (codex/CC convention).
    fn heading_style(&self, level: usize) -> Style {
        let base = Style::new()
            .fg(if level <= 2 {
                self.colors.accent
            } else {
                Color::DarkGray
            })
            .add_modifier(Modifier::BOLD);
        if level == 1 {
            base.add_modifier(Modifier::UNDERLINED)
        } else {
            base
        }
    }

    /// The style for inline text from the current nesting state: bold for
    /// strong, italic for emphasis, cyan+underlined for links, green inside
    /// a blockquote, cyan for inline code (code wins over quote color so
    /// `code` stays readable inside quotes). Inside a heading the heading
    /// voice (accent + bold, dimmer from H3) takes over entirely.
    fn inline_style(&self, code: bool) -> Style {
        if let Some(level) = self.heading_level {
            return self.heading_style(level);
        }
        let mut style = Style::new();
        if self.strong > 0 {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.em > 0 {
            style = style.add_modifier(Modifier::ITALIC);
        }
        if self.link {
            style = style
                .fg(self.colors.code)
                .add_modifier(Modifier::UNDERLINED);
        }
        if self.quote_depth > 0 && !code {
            style = style.fg(self.colors.quote);
        }
        if code {
            style = style.fg(self.colors.code);
        }
        style
    }

    fn close_line(&mut self) {
        if let Some(line) = self.open.take() {
            if line.spans.is_empty() {
                self.lines.push(Line::default());
            } else {
                self.lines.push(Line::from(line.spans));
            }
        }
    }

    fn ensure_open(&mut self) -> &mut OpenLine {
        self.open.get_or_insert_with(OpenLine::default)
    }

    fn push(&mut self, event: Event<'_>) {
        if self.in_code_block {
            match event {
                Event::End(TagEnd::CodeBlock) => {
                    self.in_code_block = false;
                    self.close_line();
                }
                Event::Text(text) => {
                    // Whole code block is dim: the shared style applies to
                    // every line. `split_inclusive` keeps each terminator
                    // attached: a chunk ending in `\n` closes its row, a
                    // chunk without one stays OPEN so the next Text event
                    // (pulldown may split code text mid-line) appends to the
                    // same row. A terminator directly after another closes an
                    // EMPTY row — interior blank lines render exactly one
                    // blank row each (2026-09-20: the old `split('\n')` +
                    // skip-when-closed loop treated every blank line as the
                    // block's trailing newline and swallowed it), while the
                    // final terminator closes the last content row and adds
                    // nothing. `close_line` still emits the empty open line
                    // as one `Line::default()`, which the wrapped timeline
                    // Paragraph renders as ONE physical row (only
                    // whitespace-only rows double).
                    for chunk in text.split_inclusive('\n') {
                        let terminated = chunk.ends_with('\n');
                        let content = chunk.strip_suffix('\n').unwrap_or(chunk);
                        let line = self.ensure_open();
                        if !content.is_empty() {
                            line.spans.push(Span::styled(
                                content.to_owned(),
                                Style::new().add_modifier(Modifier::DIM),
                            ));
                        }
                        if terminated {
                            self.close_line();
                        }
                    }
                }
                Event::SoftBreak | Event::HardBreak => self.close_line(),
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start_tag(tag),
            Event::End(tag_end) => self.end_tag(tag_end),
            Event::Text(text) => {
                if self.table_depth > 0 {
                    self.table_cell_text.push_str(&text);
                } else {
                    let style = self.inline_style(false);
                    self.ensure_open().push_text(&text, style);
                }
            }
            Event::Code(code) => {
                if self.table_depth > 0 {
                    self.table_cell_text.push_str(&code);
                } else {
                    let style = self.inline_style(true);
                    self.ensure_open().push_text(&code, style);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if self.table_depth > 0 {
                    // A break inside a cell folds to a single space: a cell is
                    // one logical unit in the rendered table row.
                    self.table_cell_text.push(' ');
                } else {
                    self.close_line();
                }
            }
            Event::Rule => {
                self.close_line();
                self.lines.push(Line::from(Span::raw("───")));
            }
            Event::TaskListMarker(_)
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_) => {}
        }
    }

    fn start_tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => {
                self.close_line();
                // The heading reads by color and weight, not by `#` glyphs
                // (the operator-facing convention in codex/CC): accent +
                // bold, with H3+ one dimmer step so the hierarchy survives
                // without the raw markers.
                self.heading_level = Some(level_number(level));
            }
            Tag::Paragraph
            | Tag::Image { .. }
            | Tag::FootnoteDefinition(_)
            | Tag::Strikethrough
            | Tag::MetadataBlock(_)
            | Tag::HtmlBlock => {}
            Tag::CodeBlock(kind) => {
                self.close_line();
                if !matches!(kind, CodeBlockKind::Fenced(_)) {
                    // Indented code: no closing fence event; treat the
                    // rest of the source as one block.
                    self.in_code_block = true;
                    return;
                }
                self.in_code_block = true;
            }
            Tag::BlockQuote => {
                self.quote_depth = self.quote_depth.saturating_add(1);
            }
            Tag::List(start) => {
                let marker = start.map_or(ListMarker::Bullet, |next| ListMarker::Ordered { next });
                self.list_markers.push(marker);
            }
            Tag::Item => {
                self.close_line();
                let mut prefix = String::new();
                for _ in 0..self.quote_depth {
                    prefix.push_str("  ");
                }
                match self.list_markers.last_mut() {
                    Some(ListMarker::Ordered { next }) => {
                        prefix = format!("{prefix}{next}. ");
                        *next += 1;
                    }
                    Some(ListMarker::Bullet) | None => prefix.push_str("• "),
                }
                let line = self.ensure_open();
                line.spans.push(Span::raw(prefix));
            }
            Tag::Emphasis => {
                self.em += 1;
            }
            Tag::Strong => {
                self.strong += 1;
            }
            Tag::Link { .. } => {
                self.link = true;
            }
            Tag::Table(_) => {
                self.table_depth = self.table_depth.saturating_add(1);
                self.close_line();
                // A new table starts with empty row buffers.
                self.in_table_head = false;
                self.table_cells.clear();
                self.table_cell_text.clear();
                self.table_rows.clear();
            }
            Tag::TableHead => {
                self.in_table_head = true;
            }
            Tag::TableRow => {
                // Begin a new row: drop any accumulated cells from the
                // previous row (it was already rendered at End(TableRow)).
                self.table_cells.clear();
                self.table_cell_text.clear();
            }
            Tag::TableCell => {
                // Begin a new cell.
                self.table_cell_text.clear();
            }
        }
    }

    fn end_tag(&mut self, tag_end: TagEnd) {
        match tag_end {
            TagEnd::Heading(_) => {
                self.heading_level = None;
                self.close_line();
            }
            TagEnd::Paragraph | TagEnd::Item => self.close_line(),
            TagEnd::List(_) => {
                // Pop the closed list's nesting level: a nested list that
                // ends must hand control back to the enclosing list's
                // marker, or the outer items after it render with the
                // inner list's bullet.
                self.list_markers.pop();
                self.close_line();
            }
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                self.close_line();
            }
            TagEnd::BlockQuote => {
                self.quote_depth = self.quote_depth.saturating_sub(1);
            }
            TagEnd::Emphasis => {
                self.em = self.em.saturating_sub(1);
            }
            TagEnd::Strong => {
                self.strong = self.strong.saturating_sub(1);
            }
            TagEnd::Link => {
                self.link = false;
            }
            // A completed cell joins the current row buffer (contract 167:
            // cells are columns, not stacked lines).
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.table_cell_text);
                self.table_cells.push(cell);
            }
            // A completed row joins the table buffer. pulldown-cmark wraps
            // DATA rows in TableRow, but the HEADER row's cells close with
            // End(TableHead) directly — both ends append here, and the
            // header flag records where the divider belongs. Nothing is
            // drawn until End(Table): the whole table renders at once as a
            // ruled grid (columns padded to the widest cell), which is the
            // operator-facing "actually drawn" table the pipe-row form was
            // mistaken for never rendering.
            TagEnd::TableRow | TagEnd::TableHead => {
                let cells = std::mem::take(&mut self.table_cells);
                if cells.is_empty() {
                    self.in_table_head = false;
                    return;
                }
                if self.in_table_head {
                    self.in_table_head = false;
                }
                self.table_rows.push(cells);
            }
            TagEnd::Table => {
                self.table_depth = self.table_depth.saturating_sub(1);
                self.close_line();
                let rows = std::mem::take(&mut self.table_rows);
                self.draw_table(&rows);
            }
            TagEnd::Image
            | TagEnd::FootnoteDefinition
            | TagEnd::Strikethrough
            | TagEnd::MetadataBlock(_)
            | TagEnd::HtmlBlock => {}
        }
    }

    /// Draws a completed table as a ruled grid: borders and dividers on the
    /// accent, cells padded to the widest entry per column (CJK-aware), the
    /// header bold and divided from the body. A markdown table always has a
    /// header (row 0).
    ///
    /// Width-aware (contract 214): when the intrinsic grid exceeds the
    /// builder's content width, columns shrink — deficit shared
    /// proportionally to each column's own width, one display cell floor —
    /// and cell text wraps inside the grid, every physical line a complete
    /// `│ … │` row. A grid that fits is byte-identical with the legacy
    /// fixed grid.
    fn draw_table(&mut self, rows: &[Vec<String>]) {
        if rows.is_empty() {
            return;
        }
        self.table_start = Some(self.lines.len());
        let accent = Style::new().fg(self.colors.accent);
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let intrinsic = column_widths(rows);
        // Single-source geometry: a row is `│ <cell padded to w> │ … │` — the
        // cell field is w cells wide followed by ONE space before the next
        // border, so a row spans Σw + (n+1) borders + n spaces = Σw + 2n + 1
        // display cells, and the rules place a junction exactly on those
        // border columns: `┌` + (w0+1) dashes + `┬` + (w1+1) dashes + `┐` is
        // the same width. (The former arithmetic appended stray dashes around
        // the junctions, so every rule ran two cells wider than the rows —
        // the screenshot's ragged, overhanging borders.)
        let fixed = 2 * columns + 1;
        let available = usize::from(self.width);
        let widths = if intrinsic.iter().sum::<usize>() + fixed <= available {
            intrinsic
        } else {
            shrink_columns(&intrinsic, available.saturating_sub(fixed))
        };
        let rule = |left: &str, mid: &str, right: &str| {
            let mut out = String::from(left);
            for (index, w) in widths.iter().enumerate() {
                if index > 0 {
                    out.push_str(mid);
                }
                out.push_str(&"─".repeat(w + 1));
            }
            out.push_str(right);
            out
        };
        self.lines
            .push(Line::from(Span::styled(rule("┌", "┬", "┐"), accent)));
        for (index, cells) in rows.iter().enumerate() {
            if index == 1 {
                self.lines
                    .push(Line::from(Span::styled(rule("├", "┼", "┤"), accent)));
            }
            // Each cell folds into as many physical segments as its column
            // requires; the logical row occupies the tallest count and short
            // segments render as blank fields. Missing columns (a ragged
            // source row) render as blank fields too, keeping every line as
            // wide as the rules.
            let segments: Vec<Vec<String>> = (0..columns)
                .map(|col| {
                    cells
                        .get(col)
                        .map_or_else(|| vec![String::new()], |cell| wrap_cell(cell, widths[col]))
                })
                .collect();
            let tall = segments.iter().map(Vec::len).max().unwrap_or(1);
            let style = if index == 0 {
                accent.add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            for field in 0..tall {
                let body: String = segments
                    .iter()
                    .zip(widths.iter())
                    .map(|(seg, w)| {
                        let text = seg.get(field).map_or_else(String::new, String::clone);
                        let pad = w.saturating_sub(cell_width(&text));
                        format!("{text}{} ", " ".repeat(pad))
                    })
                    .collect::<Vec<_>>()
                    .join("│");
                self.lines
                    .push(Line::from(Span::styled(format!("│{body}│"), style)));
            }
        }
        self.lines
            .push(Line::from(Span::styled(rule("└", "┴", "┘"), accent)));
    }

    fn finish(mut self) -> MarkdownRender {
        self.close_line();
        MarkdownRender {
            lines: self.lines,
            table_open: self.table_depth > 0,
        }
    }
}

fn level_number(level: HeadingLevel) -> usize {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// The display width of one character: CJK and other wide glyphs count 2,
/// unknown widths count 0 so control and combining characters never inflate
/// the column measure.
fn char_width(ch: char) -> usize {
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// The emoji-presentation selector: a base character followed by VS16
/// renders double-width on terminals even when the base alone is narrow —
/// unicode-width counts the base only, so the sequence needs its own rule.
const VARIATION_SELECTOR_16: char = '\u{FE0F}';

/// The display width of one character pair: a base followed by VS16 counts
/// 2 (the terminal draws it wide), a bare base its own width.
fn char_pair_width(base: char, next: Option<&char>) -> usize {
    let width = char_width(base);
    if next == Some(&VARIATION_SELECTOR_16) && width <= 1 {
        2
    } else {
        width
    }
}

/// The display width of one cell's text: CJK-aware AND
/// emoji-presentation-aware (a base + VS16 pair counts 2), so the column
/// measure matches what the screen actually shows.
fn cell_width(cell: &str) -> usize {
    let mut chars = cell.chars().peekable();
    let mut total = 0usize;
    while let Some(ch) = chars.next() {
        if ch == VARIATION_SELECTOR_16 {
            continue;
        }
        total += char_pair_width(ch, chars.peek());
    }
    total
}

/// Per-column widths across all rows: the max cell width per column, the
/// grid the ruled table pads to.
fn column_widths(rows: &[Vec<String>]) -> Vec<usize> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    (0..columns)
        .map(|col| {
            rows.iter()
                .filter_map(|row| row.get(col))
                .map(|cell| cell_width(cell))
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// Distributes `budget` display cells across the columns of a grid whose
/// intrinsic widths do not fit (contract 214): every column keeps a
/// one-cell floor and the deficit is shared proportionally to each column's
/// own width — wide columns give up more — with the rounding remainder
/// handed to the widest columns first. Deterministic: integer arithmetic,
/// ties break by column order.
fn shrink_columns(intrinsic: &[usize], budget: usize) -> Vec<usize> {
    let desires: Vec<usize> = intrinsic
        .iter()
        .map(|width| width.saturating_sub(1))
        .collect();
    let total: usize = desires.iter().sum();
    let remaining = budget.saturating_sub(intrinsic.len());
    if remaining >= total {
        // Not a real deficit (or a degenerate budget): keep the grid.
        return intrinsic.to_vec();
    }
    let mut widths: Vec<usize> = Vec::with_capacity(intrinsic.len());
    let mut assigned = 0usize;
    for desire in &desires {
        let share = remaining
            .checked_mul(*desire)
            .and_then(|product| product.checked_div(total))
            .unwrap_or(0)
            .min(*desire);
        widths.push(1 + share);
        assigned += share;
    }
    let mut leftover = remaining.saturating_sub(assigned);
    let mut order: Vec<usize> = (0..intrinsic.len()).collect();
    order.sort_by_key(|&index| (std::cmp::Reverse(desires[index]), index));
    for index in order {
        if leftover == 0 {
            break;
        }
        if widths[index] < intrinsic[index] {
            widths[index] += 1;
            leftover -= 1;
        }
    }
    widths
}

/// Wraps one cell's text into display-width segments of at most `limit`
/// cells (contract 214): text that already fits returns verbatim so the
/// fitting grid stays byte-identical with the legacy output; wrapping text
/// breaks at spaces first and hard-breaks an over-wide word at the glyph
/// boundary — a wide character is never split in half, and zero-width
/// characters ride with the current segment.
fn wrap_cell(text: &str, limit: usize) -> Vec<String> {
    if cell_width(text) <= limit {
        return vec![text.to_owned()];
    }
    let mut segments: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut used = 0usize;
    for word in text.split(' ') {
        if used > 0 {
            if used + 1 + cell_width(word) <= limit {
                current.push(' ');
                used += 1;
            } else {
                segments.push(std::mem::take(&mut current));
                used = 0;
            }
        }
        let mut chars = word.chars().peekable();
        while let Some(ch) = chars.next() {
            let width = char_pair_width(ch, chars.peek());
            if width > 0 && used + width > limit {
                segments.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(ch);
            // The selector rides with its base: never split the pair across
            // segments, and never count it twice.
            if chars.peek() == Some(&VARIATION_SELECTOR_16) {
                current.push(VARIATION_SELECTOR_16);
                chars.next();
            }
            used += width;
        }
    }
    segments.push(current);
    segments
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::Line;

    use super::{LineBuilder, MdColors, render_markdown, render_markdown_with};

    /// Plain text of a line, spans concatenated.
    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn bold() -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }

    fn dim() -> Style {
        Style::new().add_modifier(Modifier::DIM)
    }

    fn italic() -> Style {
        Style::new().add_modifier(Modifier::ITALIC)
    }

    fn cyan() -> Style {
        Style::new().fg(Color::Cyan)
    }

    fn green() -> Style {
        Style::new().fg(Color::Green)
    }

    fn heading1() -> Style {
        Style::new()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
            .add_modifier(Modifier::UNDERLINED)
    }

    fn heading2() -> Style {
        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    }

    fn heading3() -> Style {
        Style::new()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::BOLD)
    }

    #[test]
    fn test_markdown_block_heading_bold_code_blockquote() {
        // Contract 131 + the 2026-08-31 rendering decision: headings lose
        // the raw `#` markers and read by the heading voice instead —
        // accent + bold (H1 underlined), H3+ one dimmer step. Inline `**`
        // is bold, a fenced code block is dim, a blockquote is green.
        let out =
            render_markdown("# 标题\n\n**加粗** 正文\n\n```rust\nfn main() {}\n```\n\n> 引用\n");
        let head = &out.lines[0];
        assert_eq!(text(head), "标题", "the raw `#` marker is consumed");
        assert_eq!(
            head.spans[0].style,
            heading1(),
            "heading text carries the heading voice"
        );

        let bold_line = &out.lines[1];
        assert_eq!(text(bold_line), "加粗 正文");
        assert_eq!(bold_line.spans[0].style, bold(), "`**bold**` is bold");

        let code = &out.lines[2];
        assert_eq!(text(code), "fn main() {}");
        assert_eq!(code.spans[0].style, dim(), "code block is dim");

        let quote = &out.lines[3];
        assert_eq!(text(quote), "引用");
        assert_eq!(quote.spans[0].style, green(), "blockquote is green");
    }

    #[test]
    fn test_markdown_heading_hierarchy_levels() {
        // The hierarchy survives without the markers: H1/H2 use the bright
        // accent voice, H3+ steps down to dark gray.
        let out = render_markdown("# 一\n\n## 二\n\n### 三\n");
        assert_eq!(text(&out.lines[0]), "一");
        assert_eq!(out.lines[0].spans[0].style, heading1(), "H1 voice");
        assert_eq!(text(&out.lines[1]), "二");
        assert_eq!(out.lines[1].spans[0].style, heading2(), "H2 voice");
        assert_eq!(text(&out.lines[2]), "三");
        assert_eq!(out.lines[2].spans[0].style, heading3(), "H3 dimmed voice");
    }

    #[test]
    fn test_markdown_table_renders_as_ruled_grid() {
        // The 2026-08-31 rendering decision (the pipe-row form read as
        // "not rendered"): a table draws as a ruled grid — borders on the
        // accent, cells padded to the widest entry per column, the header
        // bold and divided from the body. CJK cells pad by display width.
        let out = render_markdown(
            "| action | 作用 |\n| --- | --- |\n| `exec` | 远程执行命令 |\n| write | 写内容 |\n",
        );
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        assert_eq!(
            joined.len(),
            6,
            "top rule + header + divider + 2 rows + bottom rule: {joined:?}"
        );
        assert!(
            joined[0].starts_with('┌') && joined[0].ends_with('┐'),
            "top rule: {joined:?}"
        );
        assert!(
            joined[1].contains("action") && joined[1].contains("作用"),
            "header row keeps its cells: {joined:?}"
        );
        assert!(
            joined[2].starts_with('├') && joined[2].ends_with('┤'),
            "divider: {joined:?}"
        );
        assert!(
            joined[3].contains("exec") && joined[3].contains("远程执行命令"),
            "data row keeps its cells: {joined:?}"
        );
        assert!(
            joined[5].starts_with('└') && joined[5].ends_with('┘'),
            "bottom rule: {joined:?}"
        );
        // Column alignment: both data rows share the same border columns.
        let border_col = |row: &str| row.find('│');
        assert_eq!(
            border_col(&joined[3]),
            border_col(&joined[4]),
            "columns align across rows (CJK-aware padding): {joined:?}"
        );
        // Rules and rows are the same total width and the junctions sit on
        // the row border columns (the ragged-border defect: rules two cells
        // wider than rows).
        // Widths compare in DISPLAY cells (CJK counts 2): every rule must
        // span exactly the rows' cells, and the junction must sit on a row
        // border column.
        let cells = |row: &str| {
            row.chars()
                .map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
                .sum::<usize>()
        };
        assert_eq!(
            cells(&joined[0]),
            cells(&joined[3]),
            "top rule display width == row width: {joined:?}"
        );
        assert_eq!(
            cells(&joined[2]),
            cells(&joined[3]),
            "divider display width == row width: {joined:?}"
        );
        assert_eq!(
            cells(&joined[5]),
            cells(&joined[3]),
            "bottom rule display width == row width: {joined:?}"
        );
        // The top rule's junction column must land on the row's last border.
        // The junction aligns with the INNER border between column 0 and
        // column 1: the row's second '│'.
        let second_border = joined[3]
            .match_indices('│')
            .nth(1)
            .map(|(pos, _)| pos)
            .expect("row has an inner border");
        let border_cells: usize = joined[3][..second_border]
            .chars()
            .map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
            .sum();
        let junction_cells: usize = joined[0]
            .chars()
            .take_while(|ch| *ch != '┬')
            .map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
            .sum();
        assert_eq!(
            junction_cells, border_cells,
            "junction sits on the row border column: {joined:?}"
        );
        // The header row is bold; a data row is not.
        assert!(
            out.lines[1].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            !out.lines[3].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    #[test]
    fn test_markdown_inline_code_link_em() {
        // Contract 131: inline code is cyan, links are cyan+underlined,
        // emphasis is italic.
        let out = render_markdown("用 `git status` 看 [文档](https://x.dev) *注意*\n");
        let line = &out.lines[0];
        assert_eq!(
            text(line),
            "用 git status 看 文档 注意",
            "markup delimiters are consumed"
        );
        let spans = &line.spans;
        let code_span = spans
            .iter()
            .find(|s| s.content == "git status")
            .expect("inline code span");
        assert_eq!(code_span.style, cyan(), "inline code is cyan");
        let link_span = spans
            .iter()
            .find(|s| s.content == "文档")
            .expect("link text span");
        assert_eq!(
            link_span.style,
            cyan().add_modifier(Modifier::UNDERLINED),
            "link is cyan + underlined"
        );
        let em_span = spans
            .iter()
            .find(|s| s.content == "注意")
            .expect("emphasis span");
        assert_eq!(em_span.style, italic(), "emphasis is italic");
    }

    #[test]
    fn test_markdown_table_holdback_unclosed_off_screen_214() {
        test_markdown_table_holdback_unclosed_off_screen();
    }

    #[test]
    fn test_markdown_table_holdback_unclosed_off_screen_167() {
        test_markdown_table_holdback_unclosed_off_screen();
    }

    #[test]
    fn test_markdown_table_holdback_unclosed_off_screen() {
        // Contract 131: a source ending inside a table marks `table_open`
        // so the streaming caller keeps the half table off screen; a
        // closed table does not.
        let closed = render_markdown("| a | b |\n|---|---|\n| 1 | 2 |\n");
        assert!(!closed.table_open, "a complete table is not held back");
        assert!(
            text(&closed.lines[0]).starts_with('┌'),
            "the closed table drew its grid"
        );

        let truncated = render_markdown("| a | b |\n|---|---|\n| 1 | 2");
        assert!(
            truncated.table_open,
            "a table whose last data row is still streaming is held back"
        );
        let mid_separator = render_markdown("| a | b |\n|---");
        assert!(
            mid_separator.table_open,
            "a table whose separator row is incomplete is held back"
        );
    }

    #[test]
    fn test_markdown_table_cells_share_a_row() {
        // Contract 167 (grid form): cells share one drawn row — never the
        // pre-167 shape where every cell collapsed onto its own stacked
        // line. Inline formatting inside a cell folds to plain text.
        let out = render_markdown("| a`x`b | c |\n|---|---|\n| **bold** | d |\n");
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        assert!(
            joined.iter().any(|l| l.contains("axb") && l.contains('│')),
            "code inside a cell folds into the drawn row: {joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("bold") && l.contains('│')),
            "strong inside a cell folds into the drawn row: {joined:?}"
        );
        assert!(
            !joined.iter().any(|l| l.contains('*')),
            "no markup asterisks leak: {joined:?}"
        );
    }

    #[test]
    fn test_markdown_ordered_list_increments_item_numbers() {
        // The bug.md field report: `1. ... \n 2. ...` rendered every item
        // with the constant `1. ` prefix. An ordered list numbers each
        // item from the list's start number, incrementing per item.
        let out = render_markdown("1. 头部\n2. 尾部\n3. 其他\n");
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        assert_eq!(joined.len(), 3, "one line per item: {joined:?}");
        assert_eq!(
            joined[0], "1. 头部",
            "first item keeps start number: {joined:?}"
        );
        assert_eq!(joined[1], "2. 尾部", "second item increments: {joined:?}");
        assert_eq!(joined[2], "3. 其他", "third item increments: {joined:?}");
    }

    #[test]
    fn test_markdown_ordered_list_start_number_and_nesting() {
        // pulldown-cmark carries the list's start number in
        // `Tag::List(Some(n))`; a list starting at 3 must render 3, 4.
        // An unordered list stays bullets, and a nested list pushes its
        // own numbering level.
        let out = render_markdown("3. 三\n4. 四\n");
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        assert_eq!(joined[0], "3. 三", "start number is honored: {joined:?}");
        assert_eq!(
            joined[1], "4. 四",
            "counting continues from start: {joined:?}"
        );

        let nested = render_markdown("1. 外\n   - 内一\n   - 内二\n2. 外二\n");
        let joined: Vec<String> = nested.lines.iter().map(text).collect();
        assert!(
            joined.iter().any(|l| l.starts_with("1. 外")),
            "outer item keeps its number: {joined:?}"
        );
        assert!(
            joined
                .iter()
                .filter(|l| l.contains("内"))
                .all(|l| l.contains('•')),
            "inner unordered items are bullets: {joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.starts_with("2. 外二")),
            "outer numbering resumes after the nested list: {joined:?}"
        );
    }

    /// Display width of a line (spans concatenated, CJK counts 2).
    fn display_width(line: &Line<'_>) -> usize {
        line.spans
            .iter()
            .map(|span| super::cell_width(&span.content))
            .sum()
    }

    /// A three-column source whose intrinsic grid is 51 display cells.
    const WIDE_TABLE: &str = "| 工具 | 作用 | 说明 |\n\
                              | --- | --- | --- |\n\
                              | exec | 远程执行命令 | 在目标机器上执行 shell 指令 |\n\
                              | write | 写入内容 | 覆盖或新建目标路径下的文件 |\n";

    /// The per-column content widths the rendered grid declares: the run
    /// lengths of the top rule minus the junction padding.
    fn rule_widths(line: &Line<'_>) -> Vec<usize> {
        text(line)
            .split(['┌', '┬', '┐', '├', '┼', '┤', '└', '┴', '┘'])
            .filter(|run| !run.is_empty())
            .map(|run| run.chars().count() - 1)
            .collect()
    }

    #[test]
    fn test_markdown_table_wide_width_byte_identical() {
        // Contract 214: with the content width at least the intrinsic grid,
        // the width-aware pass must not move a single byte — the legacy
        // entry (no width) and the width entry render identically.
        let legacy = render_markdown(WIDE_TABLE);
        let widthed = render_markdown_with(WIDE_TABLE, MdColors::default(), 200);
        assert_eq!(legacy.lines, widthed.lines, "wide render is byte-identical");
    }

    #[test]
    fn test_markdown_table_narrow_rows_all_bordered() {
        let out = render_markdown_with(WIDE_TABLE, MdColors::default(), 40);
        assert!(out.lines.iter().any(|l| text(l).starts_with('│')));
        for line in &out.lines {
            let plain = text(line);
            assert!(
                display_width(line) <= 40,
                "every line fits the width: {plain:?}"
            );
            if plain.starts_with('│') {
                assert!(
                    plain.ends_with('│'),
                    "data rows close their grid: {plain:?}"
                );
            }
        }
    }

    #[test]
    fn test_markdown_table_narrow_borders_align() {
        let out = render_markdown_with(WIDE_TABLE, MdColors::default(), 40);
        // Every line of the reflowed grid shares one border geometry: the
        // display offsets of the border glyphs must be identical across the
        // whole table (a wrapped row's continuation lines included).
        let borders_of = |line: &Line<'_>| -> Vec<usize> {
            let mut offsets = Vec::new();
            let mut cells = 0usize;
            for ch in text(line).chars() {
                if matches!(
                    ch,
                    '│' | '┌' | '┐' | '┬' | '├' | '┼' | '┤' | '└' | '┴' | '┘'
                ) {
                    offsets.push(cells);
                }
                cells += super::char_width(ch);
            }
            offsets
        };
        let first = borders_of(&out.lines[0]);
        assert!(first.len() > 2, "grid has interior borders: {first:?}");
        for line in &out.lines {
            assert_eq!(
                borders_of(line),
                first,
                "border columns align: {:?}",
                text(line)
            );
        }
    }

    #[test]
    fn test_markdown_table_narrow_cell_content_preserved() {
        // Zero loss under hard wrapping: every content glyph the source
        // carries lands in the grid exactly once — the squashed render
        // (whitespace and borders removed) has exactly the same length as
        // the squashed source cells.
        let out = render_markdown_with(WIDE_TABLE, MdColors::default(), 30);
        let joined: String = out.lines.iter().map(text).collect();
        let squash = |s: &str| {
            s.chars()
                .filter(|ch| {
                    !matches!(
                        ch,
                        ' ' | '│'
                            | '┌'
                            | '┬'
                            | '┐'
                            | '├'
                            | '┼'
                            | '┤'
                            | '└'
                            | '┴'
                            | '┘'
                            | '─'
                    )
                })
                .collect::<String>()
        };
        let rendered = squash(&joined);
        let cells = [
            "工具",
            "作用",
            "说明",
            "exec",
            "远程执行命令",
            "在目标机器上执行 shell 指令",
            "write",
            "写入内容",
            "覆盖或新建目标路径下的文件",
        ];
        let source: usize = cells.iter().map(|cell| squash(cell).chars().count()).sum();
        assert_eq!(rendered.chars().count(), source, "every glyph lands once");
        assert!(rendered.contains("作用"), "short cells stay whole");
    }

    #[test]
    fn test_markdown_table_narrow_row_height_max_fills_blanks() {
        // Column 0 wraps to three physical lines while column 1 needs one:
        // the logical row is three lines tall and column 1's continuation
        // fields are blank.
        let source = "| left | right |\n| --- | --- |\n| abcdef ghijkl mnopqr | s |\n";
        let out = render_markdown_with(source, MdColors::default(), 16);
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        let divider = joined
            .iter()
            .position(|line| line.starts_with('├'))
            .expect("divider row");
        let data = &joined[divider + 1..joined.len() - 1];
        assert_eq!(data.len(), 3, "tall row spans 3 physical lines: {joined:?}");
        for (field, continuation) in data.iter().enumerate() {
            let fields: Vec<&str> = continuation.split('│').collect();
            if field == 0 {
                assert!(
                    fields[1].contains("abcdef"),
                    "first segment: {continuation:?}"
                );
            } else {
                assert!(
                    fields[2].trim().is_empty(),
                    "short cell continuation is blank: {continuation:?}"
                );
            }
        }
    }

    #[test]
    fn test_markdown_table_shrink_proportional() {
        // Intrinsic (40, 6) at width 30: the wide column gives up far more
        // than the narrow one, both keep at least one cell.
        let long = "a".repeat(40);
        let source = format!("| {long} | bbbbbb |\n| --- | --- |\n| {long} | bbbbbb |\n");
        let out = render_markdown_with(&source, MdColors::default(), 30);
        let widths = rule_widths(&out.lines[0]);
        assert_eq!(widths.len(), 2, "two columns: {widths:?}");
        assert!(
            40 - widths[0] > 6 - widths[1],
            "wide column shrinks more: {widths:?}"
        );
        assert!(
            widths.iter().all(|width| *width >= 1),
            "one-cell floor: {widths:?}"
        );
        for line in &out.lines {
            assert_eq!(
                display_width(line),
                30,
                "grid spans the width: {:?}",
                text(line)
            );
        }
    }

    #[test]
    fn test_markdown_table_shrink_floor_one_cell() {
        // Four narrow columns at width 20: the shrink keeps every column at
        // least one display cell and the grid inside the width.
        let source = "| aaaa | bbbb | cccc | dddd |\n| --- | --- | --- | --- |\n";
        let out = render_markdown_with(source, MdColors::default(), 20);
        let widths = rule_widths(&out.lines[0]);
        assert_eq!(widths.len(), 4, "four columns: {widths:?}");
        assert!(
            widths.iter().all(|width| *width >= 1),
            "one-cell floor: {widths:?}"
        );
        for line in &out.lines {
            assert!(
                display_width(line) <= 20,
                "grid fits the width: {:?}",
                text(line)
            );
        }
    }

    #[test]
    fn test_markdown_table_shrink_cjk_display_width() {
        // A 44-cell single-column CJK grid at width 16: measured and cut by
        // display width, so every line lands exactly on the width and no
        // double-width glyph is ever split across segments.
        let cell = "思维链在终端里按词边界换行估算必须与渲染同源";
        let source = format!("| {cell} |\n| --- |\n| {cell} |\n");
        let out = render_markdown_with(&source, MdColors::default(), 16);
        for line in &out.lines {
            assert_eq!(
                display_width(line),
                16,
                "grid spans the width: {:?}",
                text(line)
            );
        }
        let divider = out
            .lines
            .iter()
            .position(|line| text(line).starts_with('├'))
            .expect("divider row");
        for line in &out.lines[divider + 1..out.lines.len() - 1] {
            let plain = text(line);
            let fields: Vec<&str> = plain.split('│').collect();
            let segment = fields[1].trim();
            let width = segment.chars().map(super::char_width).sum::<usize>();
            assert_eq!(width % 2, 0, "no half glyph: {segment:?}");
        }
        // The 22-cell cell wraps into 6-glyph segments at this width; assert
        // a within-segment fragment instead of the whole string.
        let joined: String = out.lines.iter().map(text).collect();
        assert!(
            joined.contains("思维链在终端"),
            "cell content preserved: {joined:?}"
        );
    }

    #[test]
    fn test_markdown_table_cell_wrap_word_boundary() {
        // "alpha beta" in a 7-cell column folds at the space: whole words,
        // never a mid-word split.
        let source = "| alpha beta |\n| --- |\n| alpha beta |\n";
        let out = render_markdown_with(source, MdColors::default(), 9);
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        assert!(
            joined.iter().any(|line| line.contains("│alpha")),
            "first word on its own segment: {joined:?}"
        );
        assert!(
            joined.iter().any(|line| line.contains("│beta")),
            "second word on its own segment: {joined:?}"
        );
        assert!(
            joined.iter().all(|line| !line.contains("alpha b")),
            "no mid-word split: {joined:?}"
        );
    }

    #[test]
    fn test_markdown_table_cell_wrap_long_word_hard_break() {
        // A 40-cell unbroken word in a column shrunk to 7: hard-broken at
        // the display-width boundary into 6 whole segments.
        let long = "a".repeat(40);
        let source = format!("| {long} |\n| --- |\n| {long} |\n");
        let out = render_markdown_with(&source, MdColors::default(), 10);
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        let divider = joined
            .iter()
            .position(|line| line.starts_with('├'))
            .expect("divider row");
        let data = &joined[divider + 1..joined.len() - 1];
        assert_eq!(data.len(), 6, "40 cells at width 7 fold to 6: {joined:?}");
        for line in &out.lines {
            assert!(
                display_width(line) <= 10,
                "every line fits: {:?}",
                text(line)
            );
        }
    }

    #[test]
    fn test_markdown_table_ragged_row_blank_cells() {
        // A data row with fewer cells than the header: the missing columns
        // render as blank fields and the row stays as wide as the rules
        // (the legacy grid let ragged rows run narrow).
        let source = "| left | right |\n| --- | --- |\n| only |\n";
        let out = render_markdown_with(source, MdColors::default(), 60);
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        let row = &joined[3];
        assert_eq!(
            row.chars().map(super::char_width).sum::<usize>(),
            joined[0].chars().map(super::char_width).sum::<usize>(),
            "ragged row is rule-wide: {row:?}"
        );
        let fields: Vec<&str> = row.split('│').collect();
        assert!(
            fields[2].trim().is_empty(),
            "missing column renders blank: {row:?}"
        );
    }

    #[test]
    fn test_markdown_table_floor_grid_beyond_limit() {
        // Six columns at width 16: below the 3-per-column viability bound,
        // the grid holds its one-cell-per-column floor (contract 214
        // decision: no key-value fallback).
        let source = "| a | b | c | d | e | f |\n| --- | --- | --- | --- | --- | --- |\n";
        let out = render_markdown_with(source, MdColors::default(), 16);
        let widths = rule_widths(&out.lines[0]);
        assert_eq!(widths, vec![1; 6], "every column at the floor: {widths:?}");
        assert!(text(out.lines.last().expect("bottom rule")).starts_with('└'));
    }

    #[test]
    fn test_markdown_table_emoji_presentation_width() {
        // A ⚠️ cell (U+26A0 + VS16) renders TWO terminal cells while
        // unicode-width counts one: the column measure must count the pair
        // as 2, or every border after the emoji row shifts on a real
        // terminal (the field-report misalignment).
        assert_eq!(super::cell_width("⚠️"), 2);
        assert_eq!(super::cell_width("⚠"), 1);
        assert_eq!(super::cell_width("✅"), 2);
        let source = "| 状态 | 说明 |\n| --- | --- |\n| ⚠️ | 短 |\n| ✅ | 长一些的内容 |\n";
        let out = render_markdown_with(source, MdColors::default(), 30);
        let widths: Vec<usize> = out.lines.iter().map(display_width).collect();
        assert!(
            widths.iter().all(|width| *width == widths[0]),
            "emoji row aligns with the rest: {widths:?}"
        );
    }

    #[test]
    fn test_markdown_table_empty_rows_no_output() {
        let mut builder = LineBuilder::new(MdColors::default(), 40);
        builder.draw_table(&[]);
        assert!(builder.finish().lines.is_empty());
    }

    #[test]
    fn test_markdown_table_zero_width_no_panic() {
        // Combining marks and zero-width spaces measure 0: the grid stays
        // aligned and rendering never fails on the degenerate input.
        let source = "| e\u{0301}toile\u{200B} | 星辰 |\n| --- | --- |\n| combined | 联合 |\n";
        let out = render_markdown_with(source, MdColors::default(), 12);
        let joined: String = out.lines.iter().map(text).collect();
        for line in &out.lines {
            assert!(
                display_width(line) <= 12,
                "grid fits the width: {:?}",
                text(line)
            );
        }
        // Both columns shrink hard at this width, so the assertions are per
        // segment: no glyph is split, but longer content does fold.
        for cell in [
            "e\u{0301}toil",
            "e\u{200B}",
            "combi",
            "ned",
            "星",
            "辰",
            "联",
            "合",
        ] {
            assert!(joined.contains(cell), "cell survives: {cell:?}");
        }
    }
}
