//! Where the screen wraps a line.
//!
//! ratatui's `Paragraph` wraps lines as it draws them and doesn't say where.
//! Scrolling, clicks and the mouse selection need to know, so [`wrap`] finds
//! it out in the same way: it is `WordWrapper::process_input` of ratatui's
//! `reflow.rs` for `Wrap { trim: false }`, on ranges instead of symbols. The
//! test below holds the two together.

use ratatui::buffer::CellWidth;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// The part of a line on one row of the screen: a range of its bytes. The
/// spaces a line is wrapped at are on no row.
pub(crate) type Row = Range<usize>;

/// Part of a line that is being put together.
#[derive(Default)]
struct Part {
    range: Option<Row>,
    width: usize,
}

impl Part {
    fn add(&mut self, range: Row, width: usize) {
        self.range = Some(match self.range.take() {
            Some(before) => before.start..range.end,
            None => range,
        });
        self.width += width;
    }

    fn append(&mut self, other: Part) {
        if let Some(range) = other.range {
            self.add(range, other.width);
        }
    }
}

/// The symbols of `text` that ratatui draws, with where each is and how many
/// columns it takes. It leaves out control characters.
pub(crate) fn symbols(text: &str) -> impl Iterator<Item = (Row, &str, usize)> {
    text.grapheme_indices(true)
        .filter(|(_, symbol)| !symbol.contains(char::is_control))
        .map(|(at, symbol)| {
            (
                at..at + symbol.len(),
                symbol,
                usize::from(symbol.cell_width()),
            )
        })
}

/// The rows `text` takes on a screen `width` columns wide, at least one.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<Row> {
    let most = width.max(1);
    let mut rows: Vec<Row> = Vec::new();
    let mut line = Part::default();
    let mut word = Part::default();
    // Each space by itself: those a row ends at are dropped one by one.
    let mut spaces: std::collections::VecDeque<(Row, usize)> = Default::default();
    let mut spaces_width = 0;
    let mut after_a_word = false;
    let mut end = 0;

    for (at, symbol, symbol_width) in symbols(text) {
        if symbol_width > most {
            continue;
        }
        let is_space =
            symbol == "\u{200b}" || (symbol.chars().all(char::is_whitespace) && symbol != "\u{a0}");
        let overflows = line.range.is_none() && word.width + spaces_width + symbol_width > most;
        if (after_a_word && is_space) || overflows {
            for (space, width) in spaces.drain(..) {
                line.add(space, width);
            }
            line.append(std::mem::take(&mut word));
            spaces_width = 0;
        }

        let full = line.width >= most;
        let word_overflows = symbol_width > 0 && line.width + spaces_width + word.width >= most;
        if full || word_overflows {
            let mut left = most.saturating_sub(line.width);
            let row = std::mem::take(&mut line).range.unwrap_or(end..end);
            end = row.end;
            rows.push(row);
            while let Some((_, width)) = spaces.front() {
                if *width > left {
                    break;
                }
                spaces_width -= width;
                left -= width;
                spaces.pop_front();
            }
            if is_space && spaces.is_empty() {
                continue;
            }
        }

        if is_space {
            spaces_width += symbol_width;
            spaces.push_back((at, symbol_width));
        } else {
            word.add(at, symbol_width);
        }
        after_a_word = !is_space;
    }

    for (space, width) in spaces {
        line.add(space, width);
    }
    line.append(word);
    if let Some(row) = line.range {
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(0..0);
    }
    rows
}

/// How many rows `text` takes on a screen `width` columns wide.
pub fn visual_line_count(text: &str, width: usize) -> usize {
    // Most lines are short, and every line is counted for every frame.
    if text.len() <= width && text.is_ascii() {
        return 1;
    }
    wrap(text, width).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_line() {
        assert_eq!(visual_line_count("hello", 80), 1);
    }

    #[test]
    fn empty_line() {
        assert_eq!(visual_line_count("", 80), 1);
    }

    #[test]
    fn char_wrap() {
        assert_eq!(visual_line_count(&"x".repeat(160), 80), 2);
    }

    #[test]
    fn word_wrap() {
        let line = format!("{} {}", "a".repeat(75), "b".repeat(75));
        assert_eq!(visual_line_count(&line, 80), 2);
    }

    #[test]
    fn word_longer_than_width() {
        assert_eq!(visual_line_count(&"x".repeat(200), 80), 3);
    }

    #[test]
    fn exact_width() {
        assert_eq!(visual_line_count(&"x".repeat(80), 80), 1);
    }

    #[test]
    fn exact_width_plus_one() {
        assert_eq!(visual_line_count(&"x".repeat(81), 80), 2);
    }

    #[test]
    fn word_wrap_breaks_before_word() {
        let text = format!("{}  foobar", "a".repeat(76));
        assert_eq!(visual_line_count(&text, 80), 2);
    }

    /// Every row is the one ratatui draws, for text of all kinds and widths.
    #[test]
    fn it_wraps_as_ratatui_does() {
        use ratatui::{buffer::Buffer, layout::Rect, text::Line, widgets::*};
        // No zero-width space: ratatui itself panics on some wide text after
        // one, and on some that is only two or three columns wide.
        let pieces = [
            "a",
            "of",
            "word",
            "longer-word",
            "x-very-long-word-x",
            " ",
            "  ",
            "     ",
            "中文",
            "字",
            "é",
            "e\u{301}",
            "👩‍💻",
            "\u{a0}",
            "\t",
            ".",
        ];
        // The same texts on every run (xorshift).
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        for _ in 0..4000 {
            let text: String = (0..next(24)).map(|_| pieces[next(pieces.len())]).collect();
            let width = 4 + next(24);
            let rows = wrap(&text, width);
            let area = Rect::new(0, 0, width as u16, rows.len() as u16 + 2);
            let mut drawn = Buffer::empty(area);
            // The line below it shows how many rows it takes.
            Paragraph::new(vec![Line::raw(&text), Line::raw("_")])
                .wrap(Wrap { trim: false })
                .render(area, &mut drawn);
            let mut expected = Buffer::empty(area);
            for (y, row) in rows.iter().enumerate() {
                let mut x = 0;
                for (_, symbol, symbol_width) in symbols(&text[row.clone()]) {
                    if symbol_width == 0 || symbol_width > width {
                        continue;
                    }
                    expected[(x as u16, y as u16)].set_symbol(symbol);
                    x += symbol_width;
                }
            }
            expected[(0, rows.len() as u16)].set_symbol("_");
            assert_eq!(drawn, expected, "{text:?} at {width}: {rows:?}");
            assert_eq!(visual_line_count(&text, width), rows.len());
        }
    }

    /// The space a line is wrapped at is on neither row, so a word that fills
    /// the next row takes one, not two.
    #[test]
    fn a_space_at_the_edge_takes_no_room() {
        assert_eq!(wrap("aaaa bbbb", 4), [0..4, 5..9]);
        assert_eq!(visual_line_count("aaaa bbbb", 4), 2);
    }
}
