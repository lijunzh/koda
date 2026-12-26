//! The model's question with choices to pick from, as Claude Code's terminal
//! asks one: a numbered row per choice with what it does under it, then a row
//! to type another answer in. `↑`/`↓` and Enter pick, a number answers at
//! once, and typing goes to the last row.
//!
//! A question without choices, and an MCP server's form, are answered in the
//! input box instead (`MenuContent::AskUser`).

use crate::composer::textarea::TextArea;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use koda_client::protocol::item::UserInputOption;
use koda_client::protocol::rpc::RequestId;
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::Paragraph,
};
use std::cell::Cell;
use unicode_width::UnicodeWidthStr;

const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const SELECTED: Style = Style::new().fg(Color::Cyan);
const DIM: Style = Style::new().fg(Color::DarkGray);

/// What the last row says while nothing is typed in it.
const SOMETHING_ELSE: &str = "Type something else";

/// The most rows a typed answer takes; a longer one scrolls.
const MAX_TEXT_ROWS: u16 = 5;

/// The question on screen.
pub(crate) struct QuestionMenu {
    /// The host's request this answers.
    pub id: RequestId,
    question: String,
    options: Vec<UserInputOption>,
    /// The marked row; `options.len()` is the one to type in.
    selected: usize,
    /// What is typed in that row. The input box isn't used, so a message
    /// begun there before the question came is still there after it.
    text: TextArea,
    /// How wide that text was last drawn, which says where its rows end.
    text_width: Cell<u16>,
}

/// Which choices show what they do.
#[derive(Clone, Copy, PartialEq)]
enum Explain {
    All,
    Marked,
    Nothing,
}

/// The rows to draw, and where the typed answer goes among them: its first
/// row, its column and how many rows it has.
struct Rows {
    lines: Vec<Line<'static>>,
    text: Option<(u16, u16, u16)>,
}

impl QuestionMenu {
    pub fn new(id: RequestId, question: String, options: Vec<UserInputOption>) -> Self {
        Self {
            id,
            question,
            options,
            selected: 0,
            text: TextArea::new(),
            text_width: Cell::new(u16::MAX),
        }
    }

    /// Whether the marked row is the one to type in.
    fn typing(&self) -> bool {
        self.selected == self.options.len()
    }

    /// How many rows of the typed answer are above the cursor, and below it.
    fn text_rows(&self) -> (u16, u16) {
        let width = self.text_width.get();
        let rows = self.text.desired_height(width);
        let (_, at) = self
            .text
            .cursor_pos(Rect::new(0, 0, width, rows))
            .unwrap_or_default();
        (at, rows.saturating_sub(at + 1))
    }

    /// Put a paste in the row to type in, whole.
    pub fn paste(&mut self, text: &str) {
        // A clipboard with an image and no text pastes nothing.
        if text.is_empty() {
            return;
        }
        self.selected = self.options.len();
        self.text.insert_str(text);
    }

    /// Take a key: the answer, if it gives one.
    pub fn key(&mut self, key: KeyEvent) -> Option<String> {
        let rows = self.options.len() + 1;
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        match key.code {
            // In a typed answer of several rows they move the cursor first.
            KeyCode::Up if plain && self.typing() && self.text_rows().0 > 0 => {
                self.text.input(key);
            }
            KeyCode::Down if plain && self.typing() && self.text_rows().1 > 0 => {
                self.text.input(key);
            }
            KeyCode::Up if plain => self.selected = (self.selected + rows - 1) % rows,
            KeyCode::Down | KeyCode::Tab if plain => self.selected = (self.selected + 1) % rows,
            KeyCode::Enter if key.modifiers.is_empty() => {
                return match self.options.get(self.selected) {
                    Some(option) => Some(option.label.clone()),
                    // Nothing typed yet is no answer.
                    None => Some(self.text.text().to_string()).filter(|t| !t.trim().is_empty()),
                };
            }
            KeyCode::Enter if key.modifiers == KeyModifiers::ALT && self.typing() => {
                self.text.insert_str("\n");
            }
            _ if self.typing() => self.text.input(key),
            KeyCode::Char(c) if plain && !c.is_whitespace() => {
                let number = c.to_digit(10).and_then(|n| (n as usize).checked_sub(1));
                match number {
                    Some(at) if at < self.options.len() => {
                        return Some(self.options[at].label.clone());
                    }
                    Some(at) if at == self.options.len() => self.selected = at,
                    _ => {
                        self.selected = self.options.len();
                        self.text.input(key);
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// How many rows it takes on a screen this wide, at most `most`.
    pub fn height(&self, width: u16, most: u16) -> u16 {
        to_u16(self.rows(width, most).lines.len())
    }

    /// Draw it in `area`, with the cursor in the typed answer.
    pub fn draw(&self, frame: &mut ratatui::Frame, area: Rect) {
        let rows = self.rows(area.width, area.height);
        frame.render_widget(Paragraph::new(rows.lines), area);
        let Some((row, column, height)) = rows.text else {
            return;
        };
        let text = Rect {
            x: area.x + column,
            y: area.y + row,
            width: area.width.saturating_sub(column),
            height,
        }
        .intersection(area);
        self.text_width.set(text.width);
        if !self.text.is_empty() {
            // With a state it scrolls to the cursor, as the cursor's place does.
            frame.render_stateful_widget(&self.text, text, &mut Default::default());
        }
        if self.typing()
            && let Some(at) = self.text.cursor_pos_with_state(text, Default::default())
        {
            frame.set_cursor_position(at);
        }
    }

    /// The rows for `most` rows of screen: all of it, or with less and less
    /// of what the choices do, then with the question cut and the choices
    /// around the marked one.
    fn rows(&self, width: u16, most: u16) -> Rows {
        for (explain, airy) in [
            (Explain::All, true),
            (Explain::All, false),
            (Explain::Marked, false),
            (Explain::Nothing, false),
        ] {
            let mut lines = self.question_rows(width, usize::MAX);
            if airy {
                lines.push(Line::default());
            }
            let (choices, text, _) = self.choice_rows(width, explain);
            let text =
                text.map(|(row, column, height)| (row + to_u16(lines.len()), column, height));
            lines.extend(choices);
            if airy {
                lines.push(Line::default());
            }
            lines.extend(self.hint(width));
            if lines.len() <= usize::from(most) {
                return Rows { lines, text };
            }
        }
        self.cut_rows(width, most)
    }

    /// What fits in `most` rows when the whole of it doesn't: the marked row
    /// always, and the keys and the question's start when there is room.
    fn cut_rows(&self, width: u16, most: u16) -> Rows {
        let most = usize::from(most);
        let hint = usize::from(most >= 4);
        let (choices, text, marked) = self.choice_rows(width, Explain::Nothing);
        let room = most - hint.min(most);
        let for_question = room
            .saturating_sub(choices.len())
            .max(usize::from(room >= 2));
        let mut lines = self.question_rows(width, for_question);
        let shown = room - lines.len().min(room);
        // The marked row, and as many after the first as fit.
        let first = (marked + 1).saturating_sub(shown);
        let above = lines.len();
        lines.extend(choices.into_iter().skip(first).take(shown));
        let text = text.and_then(|(row, column, height)| {
            let row = usize::from(row).checked_sub(first)?;
            (row < shown).then(|| (to_u16(row + above), column, height.min(to_u16(shown - row))))
        });
        if hint == 1 {
            lines.extend(self.hint(width).into_iter().take(1));
        }
        Rows { lines, text }
    }

    /// The question, at most `most` rows of it.
    fn question_rows(&self, width: u16, most: usize) -> Vec<Line<'static>> {
        let mut rows = wrap(&self.question, "  ", "  ", width);
        let whole = rows.len() <= most;
        rows.truncate(most);
        if !whole && let Some(last) = rows.last_mut() {
            while last.width() >= usize::from(width) && last.pop().is_some() {}
            last.push('\u{2026}');
        }
        rows.into_iter()
            .map(|row| Line::styled(row, BOLD))
            .collect()
    }

    /// The choices and the row to type in; where the typed answer goes; and
    /// the marked choice's first row.
    fn choice_rows(
        &self,
        width: u16,
        explain: Explain,
    ) -> (Vec<Line<'static>>, Option<(u16, u16, u16)>, usize) {
        let mut lines = Vec::new();
        let mut marked = 0;
        let head = |i: usize| {
            let mark = if i == self.selected { '\u{276f}' } else { ' ' };
            format!("  {mark} {}. ", i + 1)
        };
        let style = |i| {
            if i == self.selected {
                SELECTED
            } else {
                Style::new()
            }
        };
        for (i, option) in self.options.iter().enumerate() {
            if i == self.selected {
                marked = lines.len();
            }
            let head = head(i);
            let under = " ".repeat(head.chars().count());
            let label = wrap(&option.label, &head, &under, width);
            lines.extend(label.into_iter().map(|row| Line::styled(row, style(i))));
            let explained = match explain {
                Explain::All => true,
                Explain::Marked => i == self.selected,
                Explain::Nothing => false,
            };
            if explained && !option.description.is_empty() {
                let rows = wrap(&option.description, &under, &under, width);
                lines.extend(rows.into_iter().map(|row| Line::styled(row, DIM)));
            }
        }
        let last = self.options.len();
        if self.typing() {
            marked = lines.len();
        }
        let head = head(last);
        let column = to_u16(head.chars().count());
        let row = to_u16(lines.len());
        if self.text.is_empty() {
            let under = " ".repeat(head.chars().count());
            let label = wrap(SOMETHING_ELSE, &head, &under, width).into_iter();
            lines.extend(label.map(|row| Line::styled(row, style(last))));
            return (lines, Some((row, column, 1)), marked);
        }
        let height = self
            .text
            .desired_height(width.saturating_sub(column).max(1))
            .clamp(1, MAX_TEXT_ROWS);
        lines.push(Line::styled(head, style(last)));
        lines.extend((1..height).map(|_| Line::default()));
        (lines, Some((row, column, height)), marked)
    }

    /// The keys, wrapped as the rest is.
    fn hint(&self, width: u16) -> Vec<Line<'static>> {
        let keys = if self.typing() {
            "\u{2191}/\u{2193}"
        } else {
            "\u{2191}/\u{2193} or a number"
        };
        let hint = format!("{keys} to choose \u{00b7} enter to answer \u{00b7} esc to stop");
        let rows = wrap(&hint, "  ", "  ", width).into_iter();
        rows.map(|row| Line::styled(row, DIM)).collect()
    }
}

/// `text` wrapped at `width`, `first` before its first row and `rest` before
/// the others.
fn wrap(text: &str, first: &str, rest: &str, width: u16) -> Vec<String> {
    let options = textwrap::Options::new(usize::from(width).max(first.chars().count() + 1))
        .initial_indent(first)
        .subsequent_indent(rest);
    textwrap::wrap(text.trim(), options)
        .into_iter()
        .map(|row| row.into_owned())
        .collect()
}

fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> QuestionMenu {
        let option = |label: &str, description: &str| UserInputOption {
            label: label.into(),
            description: description.into(),
        };
        QuestionMenu::new(
            RequestId::Integer(1),
            "Which time zone should the hourly view use?".into(),
            vec![
                option(
                    "The forecast's (Recommended)",
                    "I change hourly.ts and four tests.",
                ),
                option(
                    "The reader's",
                    "I change hourly.ts, six tests and the label.",
                ),
                option("Leave it", ""),
            ],
        )
    }

    fn press(menu: &mut QuestionMenu, code: KeyCode) -> Option<String> {
        menu.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn shown(menu: &QuestionMenu, width: u16, most: u16) -> Vec<String> {
        let rows = menu.rows(width, most).lines;
        rows.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn each_choice_says_what_it_does_under_it() {
        assert_eq!(
            shown(&menu(), 60, 30),
            [
                "  Which time zone should the hourly view use?",
                "",
                "  \u{276f} 1. The forecast's (Recommended)",
                "       I change hourly.ts and four tests.",
                "    2. The reader's",
                "       I change hourly.ts, six tests and the label.",
                "    3. Leave it",
                "    4. Type something else",
                "",
                "  \u{2191}/\u{2193} or a number to choose \u{00b7} enter to answer \u{00b7} esc to stop",
            ]
        );
    }

    /// A narrow screen wraps a row under its own text; none is wider.
    #[test]
    fn a_narrow_screen_wraps_under_the_text() {
        for width in 20..60 {
            let rows = shown(&menu(), width, 60);
            assert!(
                rows.iter().all(|row| row.width() <= width.into()),
                "{rows:#?}"
            );
        }
        let rows = shown(&menu(), 30, 40);
        assert!(
            rows.contains(&"       I change hourly.ts and".to_string()),
            "{rows:#?}"
        );
        assert!(
            rows.contains(&"       four tests.".to_string()),
            "{rows:#?}"
        );
    }

    /// Whatever the room, it takes no more than that, and the marked row is
    /// there.
    #[test]
    fn the_marked_row_shows_on_any_screen() {
        for typed in ["", "one\ntwo\nthree\nfour\nfive\nsix\nseven"] {
            for selected in 0..=3 {
                let mut menu = menu();
                menu.question = "why ".repeat(100);
                menu.paste(typed);
                menu.selected = selected;
                for most in 1..40 {
                    let rows = shown(&menu, 40, most);
                    assert!(rows.len() <= most.into(), "{most}: {rows:#?}");
                    let mark = format!("\u{276f} {}.", selected + 1);
                    assert!(rows.iter().any(|r| r.contains(&mark)), "{most}: {rows:#?}");
                }
            }
        }
    }

    /// What the choices do goes before the choices do, the marked one's last.
    #[test]
    fn a_small_screen_drops_what_the_other_choices_do_first() {
        let rows = shown(&menu(), 60, 7);
        assert_eq!(rows.len(), 7, "{rows:#?}");
        assert!(rows[2].contains("four tests"), "{rows:#?}");
        assert!(!rows.concat().contains("six tests"), "{rows:#?}");
    }

    #[test]
    fn keys_pick_an_answer() {
        use KeyCode::{Char, Down, Enter, Up};
        let recommended = "The forecast's (Recommended)";
        for (keys, answer) in [
            (vec![Enter], Some(recommended)),
            (vec![Char('2')], Some("The reader's")),
            (vec![Down, Down, Enter], Some("Leave it")),
            (vec![Down, Down, Down, Down, Enter], Some(recommended)),
            // The last row is for typing, where a number is text.
            (vec![Char('4')], None),
            (vec![Up, Enter], None),
            (vec![Up, Char('2'), Enter], Some("2")),
            (
                vec![Char('4'), Char('U'), Char('T'), Char('C'), Enter],
                Some("UTC"),
            ),
            // Typing on a choice goes there too, with the first letter.
            (vec![Char('U'), Char('T'), Char('C'), Enter], Some("UTC")),
            (vec![Char('U'), Up, Enter], Some("Leave it")),
            (vec![Char('9'), Char('h'), Enter], Some("9h")),
            (vec![Char('0')], None),
        ] {
            let mut menu = menu();
            let mut got = None;
            for key in &keys {
                assert_eq!(got, None, "{keys:?} answered early");
                got = press(&mut menu, *key);
            }
            assert_eq!(got.as_deref(), answer, "{keys:?}");
        }
    }

    /// A question cut off says so inside the screen, in wide characters too.
    #[test]
    fn a_cut_question_ends_with_an_ellipsis() {
        for word in ["why ", "\u{4e3a}\u{4ec0}\u{4e48}"] {
            let mut menu = menu();
            menu.question = word.repeat(100);
            let rows = shown(&menu, 40, 8);
            let cut = rows.iter().find(|row| row.ends_with('\u{2026}'));
            assert!(cut.is_some_and(|row| row.width() <= 40), "{rows:#?}");
        }
    }

    /// An answer longer than its rows shows its end, where the cursor is.
    #[test]
    fn a_long_answer_scrolls_to_the_cursor() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut menu = menu();
        menu.paste("L1\nL2\nL3\nL4\nL5\nL6\nL7\nL8 ends");
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal
            .draw(|frame| menu.draw(frame, frame.area()))
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("L8 ends"), "{screen}");
        assert!(!screen.contains("L1"), "{screen}");
    }

    /// `↑` and `↓` move inside a typed answer of several rows, whether its
    /// lines or the screen's width break it, and leave it from its ends.
    #[test]
    fn arrows_move_inside_a_long_answer_first() {
        use ratatui::{Terminal, backend::TestBackend};
        for typed in ["one\ntwo", "a line that wraps once here"] {
            let mut menu = menu();
            menu.paste(typed);
            let mut terminal = Terminal::new(TestBackend::new(30, 20)).unwrap();
            terminal
                .draw(|frame| menu.draw(frame, frame.area()))
                .unwrap();
            press(&mut menu, KeyCode::Up);
            assert_eq!(press(&mut menu, KeyCode::Enter).as_deref(), Some(typed));
            press(&mut menu, KeyCode::Down);
            assert!(menu.typing(), "{typed:?}: left from its first row");
            press(&mut menu, KeyCode::Up);
            press(&mut menu, KeyCode::Up);
            assert_eq!(
                press(&mut menu, KeyCode::Enter).as_deref(),
                Some("Leave it"),
                "{typed:?}"
            );
        }
    }
}
