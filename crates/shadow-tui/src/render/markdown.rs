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

/// Renders `source` into styled lines (pure; see [`MarkdownRender`]).
#[must_use]
pub fn render_markdown(source: &str) -> MarkdownRender {
    render_markdown_with(source, MdColors::default())
}

/// Renders `source` with the caller's color vocabulary (the render layer
/// passes its [`MdColors`] so headings and table rules share the palette
/// single source instead of hard-coding a color here).
#[must_use]
pub fn render_markdown_with(source: &str, colors: MdColors) -> MarkdownRender {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    let mut renderer = LineBuilder::new(colors);
    for event in Parser::new_ext(source, options) {
        renderer.push(event);
    }
    let mut result = renderer.finish();
    // pulldown-cmark tolerantly CLOSES a truncated table (it always emits
    // `End(Table)`), so event-level holdback can never trigger; the source
    // itself decides: a trailing line that starts with `|` means the table
    // is still streaming and must be held off screen (codex table_holdback
    // intent, contract 131).
    result.table_open = source_ends_in_table(source);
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
}

impl LineBuilder {
    fn new(colors: MdColors) -> Self {
        Self {
            colors,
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
                    // every line; text events carry trailing newlines, so
                    // split on them — and CLOSE the line after each part, so
                    // every source line is its own rendered line. Appending
                    // the parts into one open line merged the whole block
                    // into a single wrapped blob (the Top-5 file list in the
                    // field session rendered as one run-on row and the
                    // estimator's row count diverged from the render).
                    for part in text.split('\n') {
                        if part.is_empty() && self.open.is_none() {
                            // The trailing newline of the block (or a blank
                            // source line already closed): nothing to close.
                            continue;
                        }
                        let line = self.ensure_open();
                        if !part.is_empty() {
                            line.spans.push(Span::styled(
                                part.to_owned(),
                                Style::new().add_modifier(Modifier::DIM),
                            ));
                        }
                        self.close_line();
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
    fn draw_table(&mut self, rows: &[Vec<String>]) {
        if rows.is_empty() {
            return;
        }
        let accent = Style::new().fg(self.colors.accent);
        let widths = column_widths(rows);
        // Single-source geometry: a row is `│ <cell padded to w> │ … │` — the
        // cell field is w cells wide followed by ONE space before the next
        // border. The rules place a junction exactly on those border columns:
        // `┌` + (w0+1) dashes + `┬` + (w1+1) dashes + `┐` = the row width.
        // (The former arithmetic appended stray dashes around the junctions,
        // so every rule ran two cells wider than the rows — the screenshot's
        // ragged, overhanging borders.)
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
            let body: String = cells
                .iter()
                .enumerate()
                .map(|(col, cell)| {
                    let pad = widths[col].saturating_sub(cell_width(cell));
                    format!("{cell}{} ", " ".repeat(pad))
                })
                .collect::<Vec<_>>()
                .join("│");
            let style = if index == 0 {
                accent.add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            self.lines
                .push(Line::from(Span::styled(format!("│{body}│"), style)));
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

/// The display width of one cell's text: CJK-aware so the column widths pad
/// to aligned borders for wide glyphs too (the same measure the terminal
/// itself uses).
fn cell_width(cell: &str) -> usize {
    cell.chars()
        .map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
        .sum()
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

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::Line;

    use super::render_markdown;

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
}
