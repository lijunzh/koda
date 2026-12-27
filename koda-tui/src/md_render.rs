//! Streaming markdown → ratatui `Line` renderer.
//!
//! Converts raw markdown text (line by line) into styled ratatui
//! `Line`s with headers, bold, italic, inline code, fenced code
//! blocks (with syntax highlighting), lists, blockquotes, and HRs.
//!
//! This replaces the old ANSI-based `markdown.rs` with native ratatui types.

use crate::highlight::CodeHighlighter;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

const INDENT: &str = "  ";

// ── Styles ──────────────────────────────────────────────────

const HEADING_STYLE: Style = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
const CODE_STYLE: Style = Style::new().fg(Color::Yellow);
const DIM_STYLE: Style = Style::new().fg(Color::DarkGray);
const BLOCKQUOTE_STYLE: Style = Style::new().fg(Color::DarkGray);
const HR_STYLE: Style = Style::new().fg(Color::DarkGray);

// ── State machine ───────────────────────────────────────────

/// Streaming markdown renderer that tracks fenced code block state.
pub struct MarkdownRenderer {
    /// The fence of the code block it is inside.
    fence: Option<Fence>,
    /// Syntax highlighter for the current code block.
    highlighter: Option<CodeHighlighter>,
}

impl Default for MarkdownRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownRenderer {
    pub fn new() -> Self {
        Self {
            fence: None,
            highlighter: None,
        }
    }

    /// Render a single raw markdown line into a styled `Line`.
    pub fn render_line(&mut self, raw: &str) -> Line<'static> {
        // A tab at the start is an indent, for a list or a code block.
        let raw = &*raw.replace('\t', crate::scroll_buffer::TAB);

        // ── Code block fence ────────────────────────────────
        // Also one that is indented, as under a numbered step, or that
        // follows a list item's mark.
        if let Some(open) = &self.fence {
            if let Some((close, "")) = Fence::parse(raw)
                && open.closes_with(&close)
            {
                self.fence = None;
                self.highlighter = None;
                return Line::from(vec![
                    Span::raw(INDENT),
                    Span::styled("`".repeat(close.ticks), DIM_STYLE),
                ]);
            }
        } else {
            let (mark, text) = list_mark(raw).unwrap_or((String::new(), raw));
            let indent = raw.len() - text.len();
            // `- Run: ```sh`: no fence to CommonMark, but models mean one.
            if let Some((before, fence)) = fence_at_the_end(text) {
                let lang = fence.trim_start_matches('`');
                self.highlighter = (!lang.is_empty()).then(|| CodeHighlighter::new(lang));
                self.fence = Some(Fence {
                    indent,
                    ticks: fence.len() - lang.len(),
                });
                let mut spans = vec![Span::raw(format!("{INDENT}{mark}"))];
                spans.extend(render_inline(before, Style::default()));
                spans.push(Span::styled(fence.to_string(), DIM_STYLE));
                return Line::from(spans);
            }
            // A backtick after them makes it code within a line.
            if let Some((mut open, lang)) = Fence::parse(text)
                && !lang.contains('`')
            {
                open.indent += indent;
                self.highlighter = (!lang.is_empty()).then(|| CodeHighlighter::new(lang));
                self.fence = Some(open);
                return Line::from(vec![
                    Span::raw(format!("{INDENT}{mark}")),
                    Span::styled(text.trim_start().to_string(), DIM_STYLE),
                ]);
            }
        }

        // ── Inside code block: syntax highlight ─────────────
        if let Some(open) = &self.fence {
            let raw = open.without_indent(raw);
            let spans = match &mut self.highlighter {
                Some(h) => {
                    let mut s = vec![Span::raw(format!("{INDENT}  "))];
                    s.extend(h.highlight_spans(raw));
                    s
                }
                None => vec![
                    Span::raw(format!("{INDENT}  ")),
                    Span::styled(raw.to_string(), CODE_STYLE),
                ],
            };
            return Line::from(spans);
        }

        // ── A proposed plan's tags, from a Plan turn ────────
        // Drawn as a frame around the plan, as Codex's TUI sets a proposed
        // plan apart, instead of as the raw tags.
        match raw.trim() {
            "<proposed_plan>" => {
                return Line::from(vec![
                    Span::raw(INDENT),
                    Span::styled("─── Proposed plan ", HEADING_STYLE),
                    Span::styled("─".repeat(42), HR_STYLE),
                ]);
            }
            "</proposed_plan>" => {
                return Line::from(vec![
                    Span::raw(INDENT),
                    Span::styled("─".repeat(60), HR_STYLE),
                ]);
            }
            _ => {}
        }

        // ── Horizontal rule ─────────────────────────────────
        if is_horizontal_rule(raw) {
            return Line::from(vec![
                Span::raw(INDENT),
                Span::styled("─".repeat(60), HR_STYLE),
            ]);
        }

        // ── Heading ─────────────────────────────────────────
        if let Some((_, text)) = parse_heading(raw) {
            // Bold and coloured, with no mark before it, as Claude Code
            // draws a heading: `•` is a list's and `▸` a folded turn's.
            return Line::from(vec![
                Span::raw(INDENT),
                Span::styled(text.to_string(), HEADING_STYLE),
            ]);
        }

        // ── Blockquote ──────────────────────────────────────
        if let Some(text) = raw.strip_prefix('>') {
            let text = text.strip_prefix(' ').unwrap_or(text);
            let mut spans = vec![Span::raw(INDENT), Span::styled("│ ", BLOCKQUOTE_STYLE)];
            spans.extend(render_inline(text, BLOCKQUOTE_STYLE));
            return Line::from(spans);
        }

        // ── Lists ───────────────────────────────────────────
        if let Some((mark, text)) = list_mark(raw) {
            let mut spans = vec![Span::raw(format!("{INDENT}{mark}"))];
            spans.extend(render_inline(text, Style::default()));
            return Line::from(spans);
        }

        // ── Regular prose ───────────────────────────────────
        let mut spans = vec![Span::raw(INDENT.to_string())];
        spans.extend(render_inline(raw, Style::default()));
        Line::from(spans)
    }
}

// ── Inline formatting parser ────────────────────────────────

/// Parse inline markdown: **bold**, *italic*, `code`, and plain text.
fn render_inline(text: &str, base: Style) -> Vec<Span<'static>> {
    render_nested(text, base, 0)
}

/// How deep emphasis is read within emphasis. A reply has two or three.
const MAX_EMPHASIS: usize = 6;

/// How many stars of a line may turn out to open nothing before the rest are
/// taken for text: each has the rest of the line read for its end.
const MAX_LONE_STARS: usize = 64;

fn render_nested(text: &str, base: Style, depth: usize) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut lone_stars = 0;
    let mut chars = text.char_indices().peekable();
    let mut plain_start = 0;

    while let Some(&(i, c)) = chars.peek() {
        match c {
            '`' => {
                // Flush plain text before this marker
                if i > plain_start {
                    #[expect(
                        clippy::string_slice,
                        reason = "plain_start and i are char_indices offsets or the index after an ASCII delimiter, so both are char boundaries"
                    )]
                    spans.push(Span::styled(text[plain_start..i].to_string(), base));
                }
                chars.next();
                // Find closing backtick
                let code_start = i + 1;
                let mut found = false;
                while let Some(&(j, c2)) = chars.peek() {
                    chars.next();
                    if c2 == '`' {
                        #[expect(
                            clippy::string_slice,
                            reason = "code_start follows an ASCII backtick and j is a char_indices offset, so both are char boundaries"
                        )]
                        spans.push(Span::styled(text[code_start..j].to_string(), CODE_STYLE));
                        plain_start = j + 1;
                        found = true;
                        break;
                    }
                }
                if !found {
                    // No closing backtick — treat as plain
                    #[expect(
                        clippy::string_slice,
                        reason = "i is a char_indices offset, so it is a char boundary"
                    )]
                    spans.push(Span::styled(text[i..].to_string(), base));
                    return spans;
                }
            }
            '*' => {
                #[expect(
                    clippy::string_slice,
                    reason = "i is a char_indices offset, so it is a char boundary"
                )]
                let stars = text[i..].bytes().take_while(|b| *b == b'*').count();
                let found = (depth < MAX_EMPHASIS && lone_stars < MAX_LONE_STARS)
                    .then(|| emphasis(text, i, stars))
                    .flatten();
                lone_stars += usize::from(found.is_none());
                let (mark, end) = found.map_or((stars, None), |(mark, end)| (mark, Some(end)));
                let style = match mark {
                    1 => base.add_modifier(Modifier::ITALIC),
                    2 => base.add_modifier(Modifier::BOLD),
                    _ => base.add_modifier(Modifier::BOLD | Modifier::ITALIC),
                };
                // Stars that emphasize nothing stay, as in `*.rs`.
                let next = end.map_or(i + stars, |end| end + mark);
                if let Some(end) = end {
                    #[expect(
                        clippy::string_slice,
                        reason = "plain_start, i and end are char_indices offsets or follow ASCII delimiters, so all are char boundaries"
                    )]
                    let (before, inside) = (&text[plain_start..i], &text[i + mark..end]);
                    if !before.is_empty() {
                        spans.push(Span::styled(before.to_string(), base));
                    }
                    spans.extend(render_nested(inside, style, depth + 1));
                    plain_start = next;
                }
                while chars.next_if(|&(j, _)| j < next).is_some() {}
            }
            _ => {
                chars.next();
            }
        }
    }

    // Flush remaining plain text
    if plain_start < text.len() {
        #[expect(
            clippy::string_slice,
            reason = "plain_start is 0 or follows an ASCII delimiter, so it is a char boundary"
        )]
        spans.push(Span::styled(text[plain_start..].to_string(), base));
    }

    spans
}

/// How many of the `stars` at `start` open an emphasis, and where the stars that
/// close it are. `None` when they open nothing.
fn emphasis(text: &str, start: usize, stars: usize) -> Option<(usize, usize)> {
    let ends = |mark| emphasis_end(text, start, mark).map(|end| (mark, end));
    match stars {
        1 | 2 => ends(stars),
        // `***both***`, or one within the other: `***bold** and italic*`.
        3 => ends(3).or_else(|| [ends(1), ends(2)].into_iter().flatten().max_by_key(|e| e.1)),
        _ => None,
    }
}

/// Where the emphasis that the `mark` stars at `start` open ends: the offset
/// of the stars that close it.
///
/// CommonMark's rules, looser for bold and stricter for a star in a path, a
/// pattern or a sum:
///
/// - No space after the opening stars or before the closing ones.
/// - A single star next to punctuation opens or closes only from outside a word,
///   so that `*.rs and *.toml` is left alone. Not so between Chinese or Japanese
///   characters, which have no space around, nor for bold: models write
///   `**注意：**这` and `**C++**是` all the time.
/// - A star between letters or digits is the text's, as in `2*3*4`, and so are
///   two before a digit, as in `x**2`.
/// - So is a star beside a slash, and `**` where a path goes on: `src/**/*.rs`.
fn emphasis_end(text: &str, start: usize, mark: usize) -> Option<usize> {
    // At the edge of the text it is as if there were a space.
    let before = text.get(..start)?.chars().next_back().unwrap_or(' ');
    let inside = text.get(start + mark..)?;
    let first = inside.chars().next()?;
    if !opens(before, first, mark) {
        return None;
    }
    let mut previous = ' ';
    // Stars like these that opened something inside, and wait for their end.
    let mut open = 0;
    let mut chars = inside.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '`' {
            // Stars in code close nothing.
            if let Some(length) = inside.get(at + 1..).and_then(|rest| rest.find('`')) {
                while chars.next_if(|&(j, _)| j <= at + 1 + length).is_some() {}
            }
        } else if c == '*' {
            let mut stars = 1;
            while chars.next_if(|&(_, c)| c == '*').is_some() {
                stars += 1;
            }
            let after = chars.peek().map_or(' ', |&(_, c)| c);
            // Three end an emphasis inside this one as well: `**a *b***`.
            if stars == mark || (stars == 3 && at > 0) {
                let glob = first == '/' && after == '/';
                match (closes(previous, after, mark) && !glob, open) {
                    (true, 0) => return Some(start + mark + at + (stars - mark)),
                    (true, _) => open -= 1,
                    (false, _) if opens(previous, after, mark) => open += 1,
                    _ => {}
                }
            }
        }
        previous = c;
    }
    None
}

/// Whether `mark` stars between these two characters can open an emphasis.
fn opens(before: char, after: char, mark: usize) -> bool {
    let in_a_word = before.is_ascii_alphanumeric()
        && (after.is_ascii_digit() || (mark == 1 && after.is_ascii_alphanumeric()));
    let in_a_path = before == '/' && !after.is_alphanumeric();
    if after.is_whitespace() || in_a_word || in_a_path {
        return false;
    }
    mark > 1
        || (![before, after].contains(&'/')
            && !before.is_ascii_alphanumeric()
            && (!punctuation(after) || !is_word(before)))
}

/// Whether `mark` stars between these two characters can close one.
fn closes(before: char, after: char, mark: usize) -> bool {
    if before.is_whitespace() || (before == '/' && after == '/') {
        return false;
    }
    mark > 1
        || (before != '/'
            && !after.is_ascii_alphanumeric()
            && (!punctuation(before) || !is_word(after)))
}

fn punctuation(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace()
}

/// A letter or digit of a script that puts spaces between its words.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() && unicode_width::UnicodeWidthChar::width(c) == Some(1)
}

// ── Helpers ─────────────────────────────────────────────────

/// A line of backticks that opens or closes a code block.
#[derive(Debug, Clone, Copy)]
struct Fence {
    indent: usize,
    ticks: usize,
}

impl Fence {
    /// The fence `line` is, and what follows it: the language, or nothing.
    fn parse(line: &str) -> Option<(Self, &str)> {
        let after_indent = line.trim_start_matches(' ');
        let rest = after_indent.trim_start_matches('`');
        let fence = Self {
            indent: line.len() - after_indent.len(),
            ticks: after_indent.len() - rest.len(),
        };
        (fence.ticks >= 3).then(|| (fence, rest.trim()))
    }

    /// Whether `other`, with nothing behind it, ends the block this one
    /// opened: at least as long, and indented by at most three spaces more. One
    /// further in is part of the code, such as an example in a docstring.
    fn closes_with(&self, other: &Self) -> bool {
        other.ticks >= self.ticks && other.indent <= self.indent + 3
    }

    /// A line of the block's code without the indent the fence has.
    fn without_indent<'a>(&self, line: &'a str) -> &'a str {
        let spaces = line.bytes().take_while(|b| *b == b' ').count();
        line.get(spaces.min(self.indent)..).unwrap_or(line)
    }
}

fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&level) {
        #[expect(
            clippy::string_slice,
            reason = "level counts leading ASCII '#' bytes, so it is a char boundary"
        )]
        let rest = trimmed[level..].strip_prefix(' ')?;
        Some((level, rest))
    } else {
        None
    }
}

/// `text` up to the fence it ends with, and the fence with its language, when
/// what is ahead of it announces a block: it ends in a colon or is a task's box.
/// Any other line that ends so writes about fences.
fn fence_at_the_end(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_end();
    let lang = text.rsplit('`').next()?;
    let before = text.strip_suffix(lang)?.trim_end_matches('`');
    let fence = text.strip_prefix(before)?;
    let is_one = fence.len() - lang.len() >= 3
        && lang
            .chars()
            .all(|c| c.is_alphanumeric() || "+-#_".contains(c));
    // The colon may be in bold with the text: `**Run:** `.
    let words = before.trim_end().trim_end_matches('*').trim_end();
    let announced = words.ends_with([':', '：']) || ["[ ]", "[x]", "[X]"].contains(&before.trim());
    let aside = before.trim_start().starts_with(['>', '#']) || before.contains("```");
    (is_one && announced && !aside).then_some((before, fence))
}

/// The mark of the list item `line` is, as it is shown, and the item's text.
fn list_mark(line: &str) -> Option<(String, &str)> {
    if let Some((level, text)) = parse_list_item(line) {
        return Some((format!("{}• ", " ".repeat(level * 2)), text));
    }
    parse_ordered_item(line).map(|(number, text)| (format!("{number} "), text))
}

fn parse_list_item(line: &str) -> Option<(usize, &str)> {
    let indent = line.bytes().take_while(|&b| b == b' ').count();
    #[expect(
        clippy::string_slice,
        reason = "indent counts leading ASCII space bytes, so it is a char boundary"
    )]
    let after_indent = &line[indent..];
    if let Some(rest) = after_indent
        .strip_prefix("- ")
        .or_else(|| after_indent.strip_prefix("* "))
        .or_else(|| after_indent.strip_prefix("+ "))
    {
        Some((indent / 2, rest))
    } else {
        None
    }
}

fn parse_ordered_item(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    let num_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_end > 0 {
        #[expect(
            clippy::string_slice,
            reason = "num_end counts leading ASCII digit bytes, so it is a char boundary"
        )]
        let rest = &trimmed[num_end..];
        if let Some(text) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            #[expect(
                clippy::string_slice,
                reason = "num_end counts leading ASCII digit bytes, and an ASCII mark follows them"
            )]
            return Some((&trimmed[..num_end + 1], text));
        }
    }
    None
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    (trimmed.starts_with("---") && trimmed.chars().all(|c| c == '-' || c == ' '))
        || (trimmed.starts_with("***") && trimmed.chars().all(|c| c == '*' || c == ' '))
        || (trimmed.starts_with("___") && trimmed.chars().all(|c| c == '_' || c == ' '))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_heading_parsing() {
        assert_eq!(parse_heading("# Hello"), Some((1, "Hello")));
        assert_eq!(parse_heading("## Sub"), Some((2, "Sub")));
        assert_eq!(parse_heading("### Third"), Some((3, "Third")));
        assert_eq!(parse_heading("Not a heading"), None);
    }

    #[test]
    fn test_list_parsing() {
        assert_eq!(parse_list_item("- item"), Some((0, "item")));
        assert_eq!(parse_list_item("  - nested"), Some((1, "nested")));
        assert_eq!(parse_list_item("    - deep"), Some((2, "deep")));
        assert_eq!(parse_list_item("* star"), Some((0, "star")));
    }

    #[test]
    fn test_ordered_list() {
        assert_eq!(parse_ordered_item("1. First"), Some(("1.", "First")));
        assert_eq!(parse_ordered_item("42) Answer"), Some(("42)", "Answer")));
        assert_eq!(parse_ordered_item("Not ordered"), None);
    }

    #[test]
    fn test_horizontal_rule() {
        assert!(is_horizontal_rule("---"));
        assert!(is_horizontal_rule("***"));
        assert!(is_horizontal_rule("___"));
        assert!(!is_horizontal_rule("--"));
    }

    #[test]
    fn test_inline_bold() {
        let spans = render_inline("hello **world** end", Style::default());
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].content, "hello ");
        assert_eq!(spans[1].content, "world");
        assert!(spans[1].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(spans[2].content, " end");
    }

    #[test]
    fn test_inline_code() {
        let spans = render_inline("use `foo` here", Style::default());
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].content, "foo");
        assert_eq!(spans[1].style.fg, Some(Color::Yellow));
    }

    #[test]
    fn test_inline_italic() {
        let spans = render_inline("hello *world* end", Style::default());
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].content, "world");
        assert!(spans[1].style.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn test_code_block_toggle() {
        let mut r = MarkdownRenderer::new();
        assert!(r.fence.is_none());
        r.render_line("```rust");
        assert!(r.fence.is_some());
        r.render_line("fn main() {}");
        assert!(r.fence.is_some());
        r.render_line("```");
        assert!(r.fence.is_none());
    }

    /// `*` marks italics and `**` bold only where CommonMark says so. The rest
    /// is text, and what follows it is still read.
    #[test]
    fn stars_that_emphasize_nothing_stay() {
        let shown = |text: &str| -> String {
            render_inline(text, Style::default())
                .iter()
                .map(|span| {
                    let on = span.style.add_modifier;
                    match (
                        on.contains(Modifier::BOLD),
                        on.contains(Modifier::ITALIC),
                        span.style.fg == CODE_STYLE.fg,
                    ) {
                        (true, true, _) => format!("<bi>{}</>", span.content),
                        (true, ..) => format!("<b>{}</>", span.content),
                        (_, true, _) => format!("<i>{}</>", span.content),
                        (.., true) => format!("<c>{}</>", span.content),
                        _ => span.content.to_string(),
                    }
                })
                .collect()
        };
        for (text, expected) in [
            ("Match *.rs and *.toml files", "Match *.rs and *.toml files"),
            ("in (*.rs, *.toml) and `x`", "in (*.rs, *.toml) and <c>x</>"),
            ("*.rs is *not* here", "*.rs is <i>not</> here"),
            ("2 * 3 * 4, and 2*3*4", "2 * 3 * 4, and 2*3*4"),
            ("a ** b ** c", "a ** b ** c"),
            ("src/**/*.rs and **/*.md", "src/**/*.rs and **/*.md"),
            ("*this* and **this**", "<i>this</> and <b>this</>"),
            ("**one two**, *(three)*.", "<b>one two</>, <i>(three)</>."),
            ("**Note**: *a*", "<b>Note</>: <i>a</>"),
            ("这是**重点**内容", "这是<b>重点</>内容"),
            ("***both***", "<bi>both</>"),
            ("**a `**` b** c", "<b>a </><c>**</><b> b</> c"),
            ("*a **b** c*", "<i>a </><bi>b</><i> c</>"),
            ("**a *b***", "<b>a </><bi>b</>"),
            ("***a** b*", "<bi>a</><i> b</>"),
            ("***a* b**", "<bi>a</><b> b</>"),
            // Paths are bold like any text.
            ("**src/** – files", "<b>src/</> – files"),
            ("Use **/help**.", "Use <b>/help</>."),
            ("**Yes**/**No**", "<b>Yes</>/<b>No</>"),
            ("**/*.rs,**/*.md", "**/*.rs,**/*.md"),
            ("src/**,lib/**", "src/**,lib/**"),
            ("x**2 + y**2", "x**2 + y**2"),
            ("un**believ**able", "un<b>believ</>able"),
            // No spaces around in Chinese, and marks inside the stars.
            ("**注意：**这是重点", "<b>注意：</>这是重点"),
            ("**安装依赖（必需）**然后", "<b>安装依赖（必需）</>然后"),
            ("这是**“重点”**内容", "这是<b>“重点”</>内容"),
            ("使用**`cargo test`**命令", "使用<c>cargo test</>命令"),
            ("**C++**是", "<b>C++</>是"),
            ("*注意：*这", "<i>注意：</>这"),
            ("*open **bold** on", "*open <b>bold</> on"),
            ("** x", "** x"),
            ("****", "****"),
        ] {
            assert_eq!(shown(text), expected, "{text}");
        }
    }

    /// The lines `markdown` is shown as.
    fn shown(markdown: &str) -> Vec<String> {
        let mut md = MarkdownRenderer::new();
        markdown
            .lines()
            .map(|line| md.render_line(line).to_string())
            .collect()
    }

    /// A code block under a numbered step is indented with it. Its lines are
    /// code, without that indent.
    #[test]
    fn an_indented_code_block_is_code() {
        assert_eq!(
            shown(
                "1. Do this:\n   ```sh\n   # first step\n   pip install *.whl && ls *.txt\n     \
                 more\n   ```\n2. *Then* this"
            ),
            [
                "  1. Do this:",
                "  ```sh",
                "    # first step",
                "    pip install *.whl && ls *.txt",
                "      more",
                "  ```",
                "  2. Then this",
            ]
        );
        // A tab is an indent too.
        assert_eq!(
            shown("- x\n\t```\n\t# y\n\t```")[1..],
            ["  ```", "    # y", "  ```"]
        );
    }

    /// Or it begins on the item's own line.
    #[test]
    fn a_code_block_may_follow_a_list_mark() {
        assert_eq!(
            shown("- ```sh\n  npm i\n  ```\n1. ```sh\n   # x\n   ```\n# Heading"),
            [
                "  • ```sh",
                "    npm i",
                "  ```",
                "  1. ```sh",
                "    # x",
                "  ```",
                "  Heading"
            ]
        );
    }

    /// Models also write one behind the item's text.
    #[test]
    fn a_code_block_may_follow_the_items_text() {
        for (opener, first) in [
            ("1) ```sh", "  1) ```sh"),
            ("- [ ] ```sh", "  • [ ] ```sh"),
            ("- Run: ```sh", "  • Run: ```sh"),
            ("- 运行： ```", "  • 运行： ```"),
            ("- 运行：```sh", "  • 运行：```sh"),
            ("- **Run:** ```sh", "  • Run: ```sh"),
            ("1. **安装：** ```bash", "  1. 安装： ```bash"),
        ] {
            assert_eq!(
                shown(&format!("{opener}\n  # x\n  ```\n# Heading")),
                [first, "    # x", "  ```", "  Heading"]
            );
        }
        // Not so where the line is about fences.
        for prose in [
            "Use ``` or ```sh here",
            "Write ```x``` or ```y```",
            "Start the block with ```sh",
            "It ends as in ```rust.",
            "> Example: ```sh",
            "### Using: ```sh",
        ] {
            assert_eq!(shown(&format!("{prose}\n# Heading"))[1], "  Heading");
        }
    }

    /// A fence further in, such as an example in a docstring, is code.
    #[test]
    fn a_fence_inside_the_code_is_code() {
        assert_eq!(
            shown("```python\ndef f():\n    ```\n    f()\n    ```\n```\n# Heading")[2..],
            [
                "        ```",
                "        f()",
                "        ```",
                "  ```",
                "  Heading"
            ]
        );
    }

    /// Emphasis within emphasis is read only so deep: this used up the stack,
    /// which ends Koda.
    #[test]
    fn deeply_nested_stars_are_read() {
        let nested = format!("{}b{}", "*a ".repeat(20_000), " a*".repeat(20_000));
        let shown: String = render_inline(&nested, Style::default())
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(shown.contains('b'));
    }

    /// Only a fence at least as long, with nothing behind it, closes a block.
    #[test]
    fn a_longer_fence_holds_a_shorter_one() {
        assert_eq!(
            shown("````md\n```sh\n# x\n```\n````\n# Heading"),
            [
                "  ````md",
                "    ```sh",
                "    # x",
                "    ```",
                "  ````",
                "  Heading"
            ]
        );
        // Code within a line opens none.
        assert_eq!(shown("```x``` is code\n# Heading")[1], "  Heading");
    }

    #[test]
    fn test_unclosed_bold() {
        let spans = render_inline("**unclosed bold", Style::default());
        // Should fall back to plain text, not panic
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "**unclosed bold");
    }

    #[test]
    fn test_unclosed_backtick() {
        let spans = render_inline("`unclosed code", Style::default());
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "`unclosed code");
    }

    #[test]
    fn test_unclosed_italic() {
        let spans = render_inline("*unclosed italic", Style::default());
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "*unclosed italic");
    }

    #[test]
    fn test_empty_line() {
        let mut r = MarkdownRenderer::new();
        let line = r.render_line("");
        assert!(!line.spans.is_empty());
    }

    #[test]
    fn test_heading_is_bold() {
        let mut r = MarkdownRenderer::new();
        let line = r.render_line("# Hello World");
        assert!(
            line.spans
                .iter()
                .any(|s| s.style.add_modifier.contains(Modifier::BOLD)),
            "Heading should have bold span"
        );
    }

    #[test]
    fn test_heading_levels() {
        let mut r = MarkdownRenderer::new();
        for h in ["# H1", "## H2", "### H3"] {
            let line = r.render_line(h);
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(!text.is_empty(), "Heading '{h}' should render");
        }
    }

    #[test]
    fn test_list_item_renders() {
        let mut r = MarkdownRenderer::new();
        let line = r.render_line("- item one");
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("item one"));
    }

    #[test]
    fn test_blockquote_renders() {
        let mut r = MarkdownRenderer::new();
        let line = r.render_line("> quoted text");
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("quoted text"));
    }

    #[test]
    fn test_plain_text_passthrough() {
        let mut r = MarkdownRenderer::new();
        let line = r.render_line("Just plain text here");
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("Just plain text here"));
    }

    #[test]
    fn test_hr_renders() {
        let mut r = MarkdownRenderer::new();
        let line = r.render_line("---");
        // HR should produce a styled line
        assert!(!line.spans.is_empty());
    }

    #[test]
    fn a_proposed_plan_s_tags_are_drawn_as_its_frame() {
        let mut md = MarkdownRenderer::new();
        let text = |line: Line<'static>| {
            line.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        let open = text(md.render_line("<proposed_plan>"));
        assert!(open.contains("Proposed plan"), "{open}");
        assert!(!open.contains('<'), "{open}");
        let close = text(md.render_line("</proposed_plan>"));
        assert!(!close.contains('<'), "{close}");
        // Inside a code block, it's code.
        md.render_line("```");
        assert!(text(md.render_line("<proposed_plan>")).contains("<proposed_plan>"));
    }
}
