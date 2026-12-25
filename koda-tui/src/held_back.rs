//! The commands the second model held back in Auto that the user can still
//! allow, once each (`session/heldBack`). The turn goes on without them, so
//! this is a line in the conversation and a key, and no dialog.

use std::time::{Duration, Instant};

use koda_client::protocol::item::CommandReadingTone;
use koda_client::protocol::methods::SessionHeldBackAnswer;
use koda_client::protocol::turn::{
    HeldBackCommand, SessionHeldBackAnswerParams, SessionHeldBackNotification,
};

use crate::scroll_buffer::ScrollBuffer;
use crate::tui_context::TuiContext;
use crate::tui_output;

/// What it is about, on one line: the model's question, else the command.
fn what(command: &HeldBackCommand) -> &str {
    let question = command.question.as_deref();
    question
        .or_else(|| command.command.lines().next())
        .unwrap_or_default()
        .trim()
}

/// Say that `command` was held back, with what Koda reads as a danger in it.
/// Why stands under the call already.
fn show(command: &HeldBackCommand, buffer: &mut ScrollBuffer) {
    tui_output::warn_msg(buffer, format!("Held back: {}", what(command)));
    for line in &command.reading.lines {
        if line.tone == CommandReadingTone::Warning {
            tui_output::dim_msg(buffer, format!("  \u{26a0} {}", line.text));
        }
    }
    tui_output::dim_msg(
        buffer,
        "  Koda goes on without it. Ctrl+X allows it, this once.".into(),
    );
}

/// How long a command has to be on screen before the key can mean it: the
/// conversation goes on, and one that has just come wasn't read yet.
const READ_TIME: Duration = Duration::from_millis(700);

/// The commands on offer in one session, the newest last, and when each was
/// shown.
#[derive(Default)]
pub(crate) struct Offered {
    session_id: String,
    commands: Vec<(HeldBackCommand, Instant)>,
}

impl Offered {
    /// Take the list the host reports; those that are new in it.
    fn update(&mut self, held: &SessionHeldBackNotification, now: Instant) -> Vec<HeldBackCommand> {
        let before = std::mem::take(&mut self.commands);
        let known = |item: &str| {
            let same_session = self.session_id == held.session_id;
            let known = before.iter().find(|(command, _)| command.item_id == item);
            known.filter(|_| same_session).map(|(_, shown)| *shown)
        };
        let mut new = Vec::new();
        let commands = held.commands.iter().map(|command| {
            let shown = known(&command.item_id).unwrap_or_else(|| {
                new.push(command.clone());
                now
            });
            (command.clone(), shown)
        });
        self.commands = commands.collect();
        self.session_id.clone_from(&held.session_id);
        new
    }

    /// The one the user means in `session_id`: the newest they had time to
    /// read.
    fn meant(&mut self, session_id: &str, now: Instant) -> Option<HeldBackCommand> {
        if self.session_id != session_id {
            return None;
        }
        let read = |shown: Instant| now.duration_since(shown) >= READ_TIME;
        let at = self.commands.iter().rposition(|(_, shown)| read(*shown))?;
        Some(self.commands.remove(at).0)
    }
}

impl TuiContext {
    /// Take the list the host reports, and show what is new in it.
    pub(crate) fn note_held_back(&mut self, held: &SessionHeldBackNotification) {
        for command in self.held_back.update(held, Instant::now()) {
            show(&command, &mut self.scroll_buffer);
        }
    }

    /// Ctrl+X: allow the command held back last. The host tells the model to
    /// run it again, in the running turn or a new one.
    pub(crate) async fn allow_held_back(&mut self) {
        let meant = self.held_back.meant(&self.session.id, Instant::now());
        let Some(command) = meant else {
            return;
        };
        let answered = self
            .client
            .request::<SessionHeldBackAnswer>(SessionHeldBackAnswerParams {
                session_id: self.session.id.clone(),
                item_id: command.item_id.clone(),
                allow: true,
            })
            .await;
        match answered {
            Ok(_) => tui_output::ok_msg(
                &mut self.scroll_buffer,
                format!("Allowed, this once: {}", what(&command)),
            ),
            Err(e) => tui_output::warn_msg(
                &mut self.scroll_buffer,
                format!("Not allowed: {} ({e})", what(&command)),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key means what was there to read, in the session on screen.
    #[test]
    fn the_key_means_the_newest_command_that_could_be_read() {
        let held = |session: &str, items: &[&str]| -> SessionHeldBackNotification {
            let commands = items.iter().map(|item| {
                serde_json::json!({
                    "itemId": item, "heldBecause": "x", "command": item, "cwd": "/",
                    "reading": {"lines": [], "steps": [], "yes": "Yes"},
                    "outsideSandbox": true, "background": false,
                })
            });
            let commands: Vec<_> = commands.collect();
            let all = serde_json::json!({"sessionId": session, "commands": commands});
            serde_json::from_value(all).expect("a notification")
        };
        let ids = |commands: Vec<HeldBackCommand>| -> Vec<String> {
            commands
                .into_iter()
                .map(|command| command.item_id)
                .collect()
        };
        let start = Instant::now();
        let later = |ms| start + Duration::from_millis(ms);
        let mut offered = Offered::default();
        assert_eq!(ids(offered.update(&held("s", &["a"]), start)), ["a"]);
        assert!(offered.meant("s", later(100)).is_none(), "not read yet");
        let new = offered.update(&held("s", &["a", "b"]), later(900));
        assert_eq!(ids(new), ["b"], "each is shown once");
        assert!(offered.meant("other", later(1_000)).is_none());
        let meant = offered.meant("s", later(1_000)).expect("a was read");
        assert_eq!(meant.item_id, "a");
        assert_eq!(offered.meant("s", later(5_000)).unwrap().item_id, "b");
        assert!(offered.meant("s", later(5_000)).is_none());
        // Another session's list takes the place of this one's.
        assert_eq!(ids(offered.update(&held("t", &["a"]), start)), ["a"]);
        assert!(offered.meant("s", later(5_000)).is_none());
    }
}
