//! What the TUI keeps about a turn the host is running.
//!
//! The messages sent during the turn, until the model receives them: the
//! host drops one a turn never delivers, so the TUI puts it back in the
//! input box itself, with its pastes and images, as Codex's TUI does. Each
//! goes with a client message id, and the `userMessage` item the model received carries the
//! ids it delivered, which is how Codex's TUI matches them too. And the
//! turn's `turn/completed`, once it arrives.

use std::collections::VecDeque;

use koda_client::ServerEvent;
use koda_client::protocol::ServerNotification;
use koda_client::protocol::item::Item;
use koda_client::protocol::turn::Turn;

use crate::queued::QueuedMessage;

/// One turn's undelivered steering text and how it ended.
#[derive(Debug, Default)]
pub(crate) struct TurnTracker {
    /// The turn's id, from `turn/start`.
    turn_id: String,
    /// Messages sent to the turn and not yet received by the model, oldest
    /// first, each with the client message id it went with.
    steers: VecDeque<(String, QueuedMessage)>,
    /// How many steers this turn has sent, for their ids.
    sent: usize,
    /// `turn/completed`, once it has arrived.
    completed: Option<Turn>,
    /// The model proposed a plan: one of its replies, not a sub-agent's,
    /// has a `<proposed_plan>` block.
    proposed_plan: bool,
    /// The model's last reply this turn, not a sub-agent's: the turn-ended
    /// notification shows its start.
    last_reply: Option<String>,
}

impl TurnTracker {
    pub(crate) fn new(turn_id: String) -> Self {
        Self {
            turn_id,
            ..Self::default()
        }
    }

    /// Take note of a protocol message. Messages about other turns don't
    /// touch this one.
    pub(crate) fn observe_message(&mut self, message: &ServerEvent) {
        match message {
            ServerEvent::Notification(ServerNotification::ItemCompleted(done))
                if done.turn_id == self.turn_id =>
            {
                if let Item::AgentMessage { text, .. } = &done.item {
                    if crate::widgets::plan_menu::proposes_plan(text) {
                        self.proposed_plan = true;
                    }
                    self.last_reply = Some(text.clone());
                }
                if let Item::UserMessage {
                    client_user_message_ids,
                    ..
                } = &done.item
                {
                    self.steers
                        .retain(|(id, _)| !client_user_message_ids.contains(id));
                }
            }
            ServerEvent::Notification(ServerNotification::TurnCompleted(done))
                if done.turn.id == self.turn_id =>
            {
                self.completed = Some(done.turn.clone());
            }
            _ => {}
        }
    }

    /// The turn's id.
    pub(crate) fn turn_id(&self) -> &str {
        &self.turn_id
    }

    /// The turn's `turn/completed`, once it has arrived.
    pub(crate) fn completed(&self) -> Option<&Turn> {
        self.completed.as_ref()
    }

    /// The model's last reply this turn.
    pub(crate) fn last_reply(&self) -> Option<&str> {
        self.last_reply.as_deref()
    }

    /// Whether the model proposed a plan this turn.
    pub(crate) fn proposed_plan(&self) -> bool {
        self.proposed_plan
    }

    /// Keep `message`, about to go with `turn/steer`, until the model
    /// receives it. Returns the client message id to send it with.
    pub(crate) fn steer_sent(&mut self, message: QueuedMessage) -> String {
        self.sent += 1;
        let id = format!("{}-steer-{}", self.turn_id, self.sent);
        self.keep(id.clone(), message);
        id
    }

    /// Keep `message`, sent to the turn with `id`, until the model receives
    /// it: the prompt that joined a turn Koda had started.
    pub(crate) fn keep(&mut self, id: String, message: QueuedMessage) {
        self.steers.push_back((id, message));
    }

    /// Messages the model never received, oldest first.
    pub(crate) fn take_unsent_steers(&mut self) -> Vec<QueuedMessage> {
        self.steers.drain(..).map(|(_, message)| message).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_client::protocol::item::ItemCompletedNotification;
    use koda_client::protocol::turn::{TurnCompletedNotification, TurnStatus};

    fn delivered(turn: &str, ids: &[&str]) -> ServerEvent {
        ServerEvent::Notification(ServerNotification::ItemCompleted(
            ItemCompletedNotification {
                session_id: "s".into(),
                turn_id: turn.into(),
                item: Item::UserMessage {
                    id: "user-2".into(),
                    content: vec![koda_client::protocol::turn::UserInput::text("joined")],
                    client_user_message_ids: ids.iter().map(|id| id.to_string()).collect(),
                },
                completed_at_ms: 0,
            },
        ))
    }

    fn message(text: &str) -> QueuedMessage {
        QueuedMessage {
            text: text.into(),
            ..Default::default()
        }
    }

    /// The text of each message the model never received.
    fn unsent(tracker: &mut TurnTracker) -> Vec<String> {
        let unsent = tracker.take_unsent_steers();
        unsent.into_iter().map(|message| message.text).collect()
    }

    fn reply(turn: &str, text: &str) -> ServerEvent {
        ServerEvent::Notification(ServerNotification::ItemCompleted(
            ItemCompletedNotification {
                session_id: "s".into(),
                turn_id: turn.into(),
                item: Item::AgentMessage {
                    id: "m".into(),
                    text: text.into(),
                    phase: None,
                },
                completed_at_ms: 0,
            },
        ))
    }

    #[test]
    fn a_plan_is_the_model_s_own_in_this_turn() {
        let plan = "<proposed_plan>\n# Plan\n</proposed_plan>";
        let mut tracker = TurnTracker::new("t1".into());
        tracker.observe_message(&reply("t1", "Which database?"));
        // A sub-agent's turn, in its own session, has its call's id.
        tracker.observe_message(&reply("agent-call", plan));
        tracker.observe_message(&reply("t0", plan));
        assert!(!tracker.proposed_plan());
        tracker.observe_message(&reply("t1", plan));
        assert!(tracker.proposed_plan());
    }

    #[test]
    fn steering_text_the_model_never_got_comes_back_in_order() {
        let mut tracker = TurnTracker::new("t1".into());
        let one = tracker.steer_sent(message("one"));
        tracker.steer_sent(message("two"));
        tracker.steer_sent(message("three"));
        tracker.observe_message(&delivered("t1", &[&one]));
        assert_eq!(unsent(&mut tracker), ["two", "three"]);
    }

    #[test]
    fn another_turns_delivery_is_not_this_ones() {
        let mut tracker = TurnTracker::new("t2".into());
        let one = tracker.steer_sent(message("one"));
        tracker.observe_message(&delivered("t1", &[&one]));
        assert_eq!(unsent(&mut tracker), ["one"]);
    }

    #[test]
    fn each_steer_has_its_own_id() {
        let mut tracker = TurnTracker::new("t1".into());
        let one = tracker.steer_sent(message("one"));
        let two = tracker.steer_sent(message("two"));
        assert_ne!(one, two);
        tracker.observe_message(&delivered("t1", &[&one, &two]));
        assert!(tracker.take_unsent_steers().is_empty());
    }

    #[test]
    fn turn_completed_is_kept_for_this_turn_only() {
        let mut tracker = TurnTracker::new("t1".into());
        let done = |id: &str| {
            ServerEvent::Notification(ServerNotification::TurnCompleted(
                TurnCompletedNotification {
                    session_id: "s".into(),
                    turn: Turn {
                        id: id.into(),
                        status: TurnStatus::Completed,
                        error: None,
                        usage: None,
                        duration_ms: None,
                        started_at: None,
                        completed_at: None,
                        items: Vec::new(),
                    },
                },
            ))
        };
        tracker.observe_message(&done("t0"));
        assert!(tracker.completed().is_none());
        tracker.observe_message(&done("t1"));
        assert_eq!(tracker.completed().unwrap().id, "t1");
    }
}
