//! Mouse text selection for fullscreen TUI.
//!
//! When mouse capture is enabled (for scroll wheel), native terminal
//! text selection is unavailable. This module implements click-drag
//! selection in the history panel with automatic clipboard copy.
//!
//! Design: line-granularity selection with character-level endpoints.
//! The user clicks and drags in the history area; selected text is
//! highlighted with inverted colors. On mouse release, the selection
//! is copied to clipboard automatically.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
};
use std::ops::Range;

/// A position in the history panel.
///
/// `row` is in **buffer space** (absolute visual row index across the
/// entire scroll buffer, accounting for line wrapping). This makes
/// selections stable across scroll operations — the anchor doesn't
/// become stale when the viewport moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VisualPos {
    /// Absolute visual row in the scroll buffer (0 = first row).
    pub row: u16,
    /// Column (0-based).
    pub col: u16,
}

/// Active text selection state.
#[derive(Debug, Clone)]
pub(crate) struct Selection {
    /// Where the drag started (anchor).
    pub anchor: VisualPos,
    /// Current drag position (cursor).
    pub cursor: VisualPos,
    /// The scroll-from-top offset captured at MouseDown time.
    ///
    /// Used to convert screen rows → buffer rows consistently across
    /// the entire drag (immune to buffer growth during inference).
    pub scroll_from_top: u16,
}

impl Selection {
    /// Return (start, end) normalized so start ≤ end.
    pub fn ordered(&self) -> (VisualPos, VisualPos) {
        if self.anchor.row < self.cursor.row
            || (self.anchor.row == self.cursor.row && self.anchor.col <= self.cursor.col)
        {
            (self.anchor, self.cursor)
        } else {
            (self.cursor, self.anchor)
        }
    }

    /// Check if a visual row is within the selection range.
    #[allow(dead_code)] // used in render path, will be wired for per-row highlighting
    pub fn contains_row(&self, row: u16) -> bool {
        let (start, end) = self.ordered();
        row >= start.row && row <= end.row
    }
}

/// What is selected on one row of the history: whole characters, without the
/// gutter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectedRow {
    /// The row, in buffer space.
    pub row: u16,
    /// The line it is a row of, by its index.
    line: usize,
    /// The columns, for the highlight.
    pub cols: Range<u16>,
    /// The bytes of the line, for the copy.
    bytes: Range<usize>,
}

/// The rows `selection` covers, where the panel wraps `lines` at `width`
/// ([`crate::wrap_util::wrap`]). A row with nothing selected on it, such as an
/// empty line, is there with an empty range. `gutters` has each line's gutter,
/// which its first row alone has.
pub(crate) fn selected_rows(
    lines: &[Line<'_>],
    gutters: &[u16],
    width: usize,
    selection: &Selection,
) -> Vec<SelectedRow> {
    let (start, end) = selection.ordered();
    let mut found = Vec::new();
    let mut at = 0usize;
    for (index, line) in lines.iter().enumerate() {
        if at > usize::from(end.row) {
            break;
        }
        let text = line.to_string();
        let height = crate::wrap_util::visual_line_count(&text, width);
        if at + height <= usize::from(start.row) {
            at += height;
            continue;
        }
        for (i, row) in crate::wrap_util::wrap(&text, width).into_iter().enumerate() {
            let Ok(number) = u16::try_from(at + i) else {
                break;
            };
            if number < start.row || number > end.row {
                continue;
            }
            let gutter = if i == 0 {
                gutters.get(index).copied().unwrap_or(0)
            } else {
                0
            };
            let from = if number == start.row { start.col } else { 0 }.max(gutter);
            let to = if number == end.row { end.col } else { u16::MAX };
            found.push(select(&text, row, (number, index), from, to));
        }
        at += height;
    }
    found
}

/// The characters of `row` that are in the columns `from` to `to`, that one
/// included. One two columns wide is selected by either.
fn select(
    text: &str,
    row: Range<usize>,
    (number, line): (u16, usize),
    from: u16,
    to: u16,
) -> SelectedRow {
    let mut selected = SelectedRow {
        row: number,
        line,
        cols: 0..0,
        bytes: row.start..row.start,
    };
    #[expect(
        clippy::string_slice,
        reason = "wrap returns ranges of whole graphemes, so both ends are char boundaries"
    )]
    let shown = &text[row.clone()];
    let mut col = 0u16;
    for (bytes, _, width) in crate::wrap_util::symbols(shown) {
        let next = col.saturating_add(width as u16);
        // One without a width goes with the character before it.
        let last = next.saturating_sub(1).max(col);
        if last >= from && col <= to {
            if selected.bytes.is_empty() {
                selected.cols.start = col;
                selected.bytes.start = row.start + bytes.start;
            }
            selected.cols.end = next;
            selected.bytes.end = row.start + bytes.end;
        }
        col = next;
    }
    selected
}

/// The selected text as it was written: the rows of one line in one, with the
/// spaces it was wrapped at.
pub(crate) fn selected_text(lines: &[Line<'_>], rows: &[SelectedRow]) -> String {
    rows.chunk_by(|a, b| a.line == b.line)
        .map(|rows| {
            let mut picked = rows.iter().map(|row| &row.bytes).filter(|b| !b.is_empty());
            let Some(first) = picked.next() else {
                return String::new();
            };
            let end = picked.next_back().unwrap_or(first).end;
            let text = lines[rows[0].line].to_string();
            #[expect(
                clippy::string_slice,
                reason = "both ends are ends of graphemes in this line's text"
            )]
            text[first.start..end].to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Mark the selected cells that are on screen: `area` is the text's, and
/// `scroll_from_top` the row it begins with.
pub(crate) fn highlight(
    buffer: &mut Buffer,
    area: Rect,
    scroll_from_top: u16,
    rows: &[SelectedRow],
) {
    let style = Style::default()
        .bg(Color::Rgb(68, 68, 120))
        .fg(Color::White)
        .add_modifier(Modifier::BOLD);
    for row in rows {
        let Some(y) = row.row.checked_sub(scroll_from_top) else {
            continue;
        };
        if y < area.height {
            let cells = Rect::new(
                area.x + row.cols.start,
                area.y + y,
                row.cols.end - row.cols.start,
                1,
            );
            buffer.set_style(cells.intersection(area), style);
        }
    }
}

/// Copy text to the system clipboard, returning a short status phrase.
///
/// Delegates to [`crate::clipboard`] which auto-selects arboard (local),
/// OSC 52 (SSH), or OSC 52 + tmux passthrough depending on the environment.
pub(crate) fn copy_to_clipboard(text: &str) -> Result<String, String> {
    crate::clipboard::copy_to_clipboard(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_line(text: &str) -> Line<'static> {
        Line::from(text.to_string())
    }

    #[test]
    fn test_selection_ordered() {
        let sel = Selection {
            anchor: VisualPos { row: 5, col: 10 },
            cursor: VisualPos { row: 2, col: 3 },
            scroll_from_top: 0,
        };
        let (start, end) = sel.ordered();
        assert_eq!(start.row, 2);
        assert_eq!(end.row, 5);
    }

    #[test]
    fn test_selection_contains_row() {
        let sel = Selection {
            anchor: VisualPos { row: 2, col: 0 },
            cursor: VisualPos { row: 5, col: 10 },
            scroll_from_top: 0,
        };
        assert!(!sel.contains_row(1));
        assert!(sel.contains_row(2));
        assert!(sel.contains_row(3));
        assert!(sel.contains_row(5));
        assert!(!sel.contains_row(6));
    }

    /// What is copied when `lines` are drawn `width` wide and the mouse goes
    /// from one (row, column) to the other. The marked cells must hold the
    /// same text, but for the spaces the panel wraps at.
    #[track_caller]
    fn copied(
        lines: &[Line<'static>],
        gutters: &[u16],
        width: u16,
        from: (u16, u16),
        to: (u16, u16),
    ) -> String {
        use ratatui::widgets::{Paragraph, Widget, Wrap};
        let selection = Selection {
            anchor: VisualPos {
                row: from.0,
                col: from.1,
            },
            cursor: VisualPos {
                row: to.0,
                col: to.1,
            },
            scroll_from_top: 0,
        };
        let rows = selected_rows(lines, gutters, width.into(), &selection);
        let text = selected_text(lines, &rows);

        let area = Rect::new(0, 0, width, 60);
        let mut screen = Buffer::empty(area);
        Paragraph::new(lines.to_vec())
            .wrap(Wrap { trim: false })
            .render(area, &mut screen);
        highlight(&mut screen, area, 0, &rows);
        let marked: String = area
            .positions()
            .filter(|at| screen[*at].bg == Color::Rgb(68, 68, 120))
            .map(|at| screen[at].symbol())
            .collect();
        let bare = |text: &str| text.replace([' ', '\n'], "");
        assert_eq!(bare(&marked), bare(&text), "marked and copied differ");
        text
    }

    #[test]
    fn a_selection_within_and_across_lines() {
        let lines = ["first line", "", "third line"].map(make_line);
        assert_eq!(copied(&lines, &[], 80, (0, 6), (0, 8)), "lin");
        assert_eq!(
            copied(&lines, &[], 80, (0, 6), (2, 4)),
            "line\n\nthird",
            "an empty line is one"
        );
        // Past the end of a row, and of the text.
        assert_eq!(copied(&lines, &[], 80, (0, 50), (2, 4)), "\n\nthird");
        assert_eq!(copied(&lines, &[], 80, (2, 6), (9, 0)), "line");
    }

    /// The panel wraps at words, so a row below a long paragraph isn't where
    /// cutting every line at the width would put it.
    #[test]
    fn rows_are_those_the_panel_draws() {
        let prose = "The panel wraps a paragraph between its words, and not after so \
                     many characters, which moves everything below it down a row or two.";
        let lines = [prose, "the row you mean", "another"].map(make_line);
        let below = crate::wrap_util::visual_line_count(prose, 20) as u16;
        assert!(usize::from(below) > prose.len().div_ceil(20));
        assert_eq!(
            copied(&lines, &[], 20, (below, 0), (below, 19)),
            "the row you mean"
        );
        // The rows of one line are one line, with the spaces it was cut at.
        assert_eq!(copied(&lines, &[], 20, (0, 0), (below - 1, 19)), prose);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        let lines = ["把这个文件复制到剪贴板", "ab中cd"].map(make_line);
        // Five to a row of ten columns.
        assert_eq!(copied(&lines, &[], 10, (1, 0), (1, 3)), "复制");
        assert_eq!(
            copied(&lines, &[], 10, (0, 0), (2, 1)),
            "把这个文件复制到剪贴板"
        );
        // Either half of one selects it.
        assert_eq!(copied(&lines, &[], 10, (3, 3), (3, 4)), "中c");
    }

    /// The gutter of a diff line isn't copied. Its first row alone has one.
    #[test]
    fn the_gutter_is_left_out() {
        let lines = [
            "   1   fn main() {",
            "   2 + println!(\"a long line that wraps\");",
        ]
        .map(make_line);
        assert_eq!(
            copied(&lines, &[7, 7], 24, (0, 0), (2, 23)),
            "fn main() {\nprintln!(\"a long line that wraps\");"
        );
    }
}
