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
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    let mut renderer = LineBuilder::default();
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
}

impl Default for MdColors {
    fn default() -> Self {
        Self {
            code: Color::Cyan,
            quote: Color::Green,
        }
    }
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
    /// List-item bullet for the current list nesting.
    list_prefix: Vec<String>,
    /// Open table nesting (holdback detection).
    table_depth: u8,
    /// The current table row is the header row (render a separator after it).
    in_table_head: bool,
    /// Completed cell texts of the current table row.
    table_cells: Vec<String>,
    /// The cell text currently accumulating (inline text inside a cell).
    table_cell_text: String,
    /// Link underline state (link text is cyan + underlined).
    link: bool,
    colors: MdColors,
}

impl LineBuilder {
    /// The style for inline text from the current nesting state: bold for
    /// strong, italic for emphasis, cyan+underlined for links, green inside
    /// a blockquote, cyan for inline code (code wins over quote color so
    /// `code` stays readable inside quotes).
    fn inline_style(&self, code: bool) -> Style {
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
                    // split on them to keep one line per source line.
                    for part in text.split('\n') {
                        if part.is_empty() {
                            self.close_line();
                            continue;
                        }
                        let line = self.ensure_open();
                        line.spans.push(Span::styled(
                            part.to_owned(),
                            Style::new().add_modifier(Modifier::DIM),
                        ));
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
                let marker = "#".repeat(level_number(level));
                let mut prefix = marker;
                prefix.push(' ');
                let line = self.ensure_open();
                line.spans.push(Span::styled(
                    prefix,
                    Style::new().add_modifier(Modifier::BOLD),
                ));
                self.strong += 1;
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
                let prefix = if start.is_some() { "1. " } else { "• " };
                self.list_prefix.push(prefix.to_owned());
            }
            Tag::Item => {
                self.close_line();
                let mut prefix = String::new();
                for _ in 0..self.quote_depth {
                    prefix.push_str("  ");
                }
                prefix.push_str(self.list_prefix.last().map_or("", String::as_str));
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
                // A new table starts with an empty row and cell buffer.
                self.in_table_head = false;
                self.table_cells.clear();
                self.table_cell_text.clear();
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
                self.strong = self.strong.saturating_sub(1);
                self.close_line();
            }
            TagEnd::Paragraph | TagEnd::List(_) | TagEnd::Item => self.close_line(),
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
            // A completed row renders as one `| a | b |` line. pulldown-cmark
            // wraps DATA rows in TableRow, but the HEADER row's cells close
            // with End(TableHead) directly — so both ends must emit, and the
            // header additionally emits a `| --- | --- |` separator so the
            // table reads as a table.
            TagEnd::TableRow | TagEnd::TableHead => {
                let cells = std::mem::take(&mut self.table_cells);
                if cells.is_empty() {
                    self.in_table_head = false;
                    return;
                }
                self.lines
                    .push(Line::from(Span::raw(format!("| {} |", cells.join(" | ")))));
                if self.in_table_head {
                    let sep: Vec<&str> = cells.iter().map(|_| "---").collect();
                    self.lines
                        .push(Line::from(Span::raw(format!("| {} |", sep.join(" | ")))));
                    self.in_table_head = false;
                }
            }
            TagEnd::Table => {
                self.table_depth = self.table_depth.saturating_sub(1);
                self.close_line();
            }
            TagEnd::Image
            | TagEnd::FootnoteDefinition
            | TagEnd::Strikethrough
            | TagEnd::MetadataBlock(_)
            | TagEnd::HtmlBlock => {}
        }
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

    #[test]
    fn test_markdown_block_heading_bold_code_blockquote() {
        // Contract 131: block-level markdown renders with the restrained
        // style vocabulary — heading keeps `#` and is bold, inline `**`
        // is bold, a fenced code block is dim, a blockquote is green.
        let out =
            render_markdown("# 标题\n\n**加粗** 正文\n\n```rust\nfn main() {}\n```\n\n> 引用\n");
        let head = &out.lines[0];
        assert_eq!(text(head), "# 标题");
        assert_eq!(head.spans[0].style, bold(), "`# ` prefix is bold");
        assert_eq!(head.spans[1].style, bold(), "heading text is bold");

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
            text(&closed.lines[0]).contains("| a | b |"),
            "table header renders as a pipe row"
        );
        assert!(
            closed
                .lines
                .iter()
                .any(|l| text(l).contains("| --- | --- |")),
            "the header is followed by a separator row"
        );
        assert!(
            closed.lines.iter().any(|l| text(l).contains("| 1 | 2 |")),
            "data rows render as pipe rows"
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
        // Contract 167: a table renders as `| cell | cell |` rows with a
        // separator under the header — never the pre-167 shape where every
        // cell collapsed onto its own stacked line.
        let out = render_markdown("| 名称 | 值 |\n|---|---|\n| cpu | 90% |\n| mem | 41% |\n");
        let joined: Vec<String> = out.lines.iter().map(text).collect();
        assert!(
            joined.iter().any(|l| l.contains("| 名称 | 值 |")),
            "header row joins its cells: {joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("| --- | --- |")),
            "separator row follows the header: {joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("| cpu | 90% |")),
            "first data row joins its cells: {joined:?}"
        );
        assert!(
            joined.iter().any(|l| l.contains("| mem | 41% |")),
            "second data row joins its cells: {joined:?}"
        );
        // Inline formatting inside a cell folds to plain text, one break
        // becomes a space.
        let inline = render_markdown("| a`x`b | c |\n|---|---|\n| **bold** | d |\n");
        let inline_joined: Vec<String> = inline.lines.iter().map(text).collect();
        assert!(
            inline_joined.iter().any(|l| l.contains("| axb | c |")),
            "code inside a cell folds into the cell text: {inline_joined:?}"
        );
        assert!(
            inline_joined.iter().any(|l| l.contains("| bold | d |")),
            "strong inside a cell folds into the cell text: {inline_joined:?}"
        );
    }
}
