//! Post-turn cleanup: unsent steering text, dialogs, the learned window.
//!
//! Runs once per turn after the inner select loop in
//! [`super::select_loop::TuiContext::run_inference_turn`] breaks. Compacting
//! after a turn is the host's (`model_post_turn_compact_threshold_percent`), as in
//! Codex, and runs inside the turn.

use crate::queued::QueuedMessage;
use crate::tui_context::TuiContext;
use crate::tui_types::TuiState;

use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

impl TuiContext {
    /// After `turn/completed`, with the turn's events all shown: back to
    /// idle, any dialog closed, unsent steering text back in the input box.
    /// A turn that didn't complete (stopped, failed, or Koda quitting) puts
    /// the queued messages back there too, as Codex does; a completed one
    /// leaves them for the event loop to send.
    pub(super) fn post_turn_cleanup(&mut self, unsent: Vec<QueuedMessage>, completed: bool) {
        self.tui_state = TuiState::Idle;
        self.inference_start = None;

        // A dialog that reached the screen as the turn stopped has no one
        // waiting for its answer, except a background agent's request: the
        // agent outlives the turn and still waits.
        if !matches!(
            self.menu,
            crate::tui_types::MenuContent::Approval {
                background: true,
                ..
            }
        ) && self.provider_wizard.is_none()
        {
            super::crossterm_handler::close_dialog(
                &mut self.menu,
                &mut self.prompt_mode,
                &mut self.pending_approval_id,
                &mut self.textarea,
            );
        }

        // A message the turn didn't deliver goes back in the composer, with
        // its pastes and images, so it isn't lost and doesn't go out behind
        // the next prompt. Nothing runs until the user presses Enter: they
        // may have stopped the turn on purpose, and a new turn can block on
        // a single-slot local server that is still busy with the cancelled
        // one (#825).
        let mut returned = unsent;
        if !completed {
            returned.extend(self.queued.drain());
        }
        // Meant for a side conversation that Ctrl+C has just ended, not for the
        // main thread, whose box comes next. `↑` still has it.
        if self.leave_side_requested && !self.in_agent_view() {
            returned.clear();
        }
        if !returned.is_empty() {
            self.give_back(returned);
            self.scroll_buffer.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "\u{21a9} Not sent to the model. It's back in the input box.",
                    Style::default().fg(Color::Yellow),
                ),
            ]));
        }

        // Keep the server's real window for the rest of the thread, so
        // the meter and the next turns use it. Not saved:
        // the server may be restarted with another size.
        if let Some(tokens) = self.learned_context_window.take() {
            self.settings.context_window = tokens as u64;
        }
    }
}

impl TuiContext {
    /// Put `messages` that weren't sent, oldest first, in the input box ahead
    /// of what is in it, with their pastes and images behind their markers.
    pub(super) fn give_back(&mut self, messages: Vec<QueuedMessage>) {
        let mut texts = Vec::new();
        let mut pastes = Vec::new();
        let mut markers = Vec::new();
        for message in messages {
            texts.push(message.text);
            markers.extend(message.pastes.iter().map(|(marker, _)| marker.clone()));
            markers.extend(message.images.iter().map(|(marker, _)| marker.clone()));
            pastes.extend(message.pastes);
            self.pasted_images.extend(message.images);
        }
        self.pastes.put_back(pastes);
        let has_draft = !self.textarea.text().is_empty();
        let draft = unsent_steers_as_draft(&texts, has_draft);
        self.insert_marked(&draft, markers);
    }

    /// Put a message back in front of what is in the input box, the pastes and
    /// images behind its markers still there.
    pub(crate) fn put_in_front(&mut self, message: &str) {
        let has_draft = !self.textarea.text().is_empty();
        let draft = unsent_steers_as_draft(&[message.to_string()], has_draft);
        let markers = self.markers();
        self.insert_marked(&draft, markers);
    }

    /// The markers of the pastes and images the input box may hold.
    pub(crate) fn markers(&self) -> Vec<String> {
        let pastes = self.pastes.list.iter().map(|(marker, _)| marker);
        let images = self.pasted_images.iter().map(|(marker, _)| marker);
        pastes.chain(images).cloned().collect()
    }

    fn insert_marked(&mut self, draft: &str, markers: Vec<String>) {
        // The box is an API key's or an answer's: the message waits.
        if self.box_is_taken() {
            let later = self.set_aside.take();
            let both = [Some(draft.trim_end().to_string()), later];
            self.set_aside = Some(both.into_iter().flatten().collect::<Vec<_>>().join("\n\n"));
            return;
        }
        self.mark_in_box(draft, markers);
    }

    /// Put `draft` at the start of the input box, whoever has it.
    pub(crate) fn mark_in_box(&mut self, draft: &str, markers: Vec<String>) {
        self.textarea.insert_str_at(0, draft);
        // Markers again, not text: Backspace takes a whole one, with what
        // is behind it. One found twice is marked at its next place.
        for marker in markers {
            for (at, _) in draft.match_indices(marker.as_str()) {
                let marked = self.textarea.add_element_range(at..at + marker.len());
                if marked.is_some() {
                    break;
                }
            }
        }
    }

    /// `Alt+Up` during a turn: the message queued last back into the empty
    /// input box, to change it or send it now with `Enter`, as Codex's
    /// Alt+Up edits the last queued message.
    pub(super) fn unqueue_last(&mut self) {
        let Some(message) = self.queued.take_last() else {
            crate::tui_output::dim_msg(&mut self.scroll_buffer, "Nothing is queued.".into());
            return;
        };
        self.give_back(vec![message]);
        self.scroll_buffer.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                "\u{21a9} Taken off the queue. It's back in the input box.",
                Style::default().fg(Color::Yellow),
            ),
        ]));
    }
}

/// What to put in front of the composer when queued text comes back unsent.
///
/// `steers` is oldest first: those sent to the turn, then the queue. A draft
/// already in the composer stays after it, one blank line down.
fn unsent_steers_as_draft(steers: &[String], has_draft: bool) -> String {
    let joined = steers.join("\n\n");
    if has_draft {
        format!("{joined}\n\n")
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::unsent_steers_as_draft;

    #[test]
    fn unsent_steers_keep_their_order() {
        let steers = ["one".to_string(), "two".to_string()];
        assert_eq!(unsent_steers_as_draft(&steers, false), "one\n\ntwo");
    }

    #[test]
    fn unsent_steers_leave_room_for_the_draft() {
        let steers = ["one".to_string()];
        assert_eq!(unsent_steers_as_draft(&steers, true), "one\n\n");
    }
}
