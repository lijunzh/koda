//! `/rewind` alone, or Esc twice on an empty prompt: the prompts you sent
//! in this session, newest first, as Claude Code's rewind menu lists them.
//! Enter takes the turn picked and every later one out of the conversation
//! (`session/revert`) and puts its prompt back in the input box.

use super::dropdown::DropdownItem;
use koda_client::protocol::item::Item;
use koda_client::protocol::turn::{Turn, UserInput, text_of};

/// The line above the prompts.
pub const TITLE: &str = "Rewind the conversation to before…";

/// One prompt you sent: the turn it started, and what it said.
#[derive(Clone, Debug)]
pub struct RewindItem {
    /// The turn the prompt started, the first one taken out.
    pub turn_id: String,
    /// The prompt as sent, for the input box.
    pub prompt: String,
    /// Its first line, as listed.
    label: String,
    /// How many later turns go with it.
    pub after: usize,
}

impl DropdownItem for RewindItem {
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> String {
        match self.after {
            0 => String::new(),
            n => format!("and the {n} after it"),
        }
    }
    fn matches_filter(&self, filter: &str) -> bool {
        self.prompt.to_lowercase().contains(&filter.to_lowercase())
    }
}

/// The prompts to list, from the session's turns newest first: each turn
/// that a prompt of yours started, as Codex's backtrack offers only a
/// turn's first message. A turn the goal started (whose first message may
/// be text you added while it ran), a review, and a prompt with nothing to
/// show aren't listed.
pub fn items(newest_first: &[Turn]) -> Vec<RewindItem> {
    newest_first
        .iter()
        .enumerate()
        .filter_map(|(after, turn)| {
            if turn
                .items
                .iter()
                .any(|item| matches!(item.item, Item::EnteredReviewMode { .. }))
            {
                return None;
            }
            let Some(Item::UserMessage { content, .. }) = turn.items.first().map(|i| &i.item)
            else {
                return None;
            };
            let prompt = prompt_of(content);
            let images = content
                .iter()
                .filter(|part| !matches!(part, UserInput::Text { .. }))
                .count();
            let first_line = prompt.lines().find(|l| !l.trim().is_empty())?.trim();
            let label = match (prompt.trim().lines().count(), images) {
                (1, 0) => first_line.to_string(),
                _ => format!("{first_line} …"),
            };
            Some(RewindItem {
                turn_id: turn.id.clone(),
                label,
                prompt,
                after,
            })
        })
        .collect()
}

/// A prompt as you typed it: its text, without the boundary a side
/// conversation's first question carries.
pub fn prompt_of(content: &[UserInput]) -> String {
    let text = text_of(content);
    match text.strip_prefix(koda_client::protocol::side::SIDE_BOUNDARY) {
        Some(rest) => rest.trim_start().to_string(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_client::protocol::item::TurnItem;
    use koda_client::protocol::turn::TurnStatus;

    fn turn(id: &str, items: Vec<Item>) -> Turn {
        Turn {
            id: id.into(),
            status: TurnStatus::Completed,
            error: None,
            usage: None,
            duration_ms: None,
            started_at: None,
            completed_at: None,
            items: items
                .into_iter()
                .map(|item| TurnItem {
                    item,
                    started_at_ms: None,
                    completed_at_ms: None,
                })
                .collect(),
        }
    }

    fn user(text: &str) -> Item {
        Item::UserMessage {
            id: format!("u-{text}"),
            content: vec![UserInput::text(text)],
            client_user_message_ids: Vec::new(),
        }
    }

    fn reply(text: &str) -> Item {
        Item::AgentMessage {
            id: format!("a-{text}"),
            text: text.into(),
            phase: None,
        }
    }

    /// Each turn a prompt started is listed, newest first, with how many
    /// later turns go with it; a goal's turn, even with text added while it
    /// ran, and a blank prompt aren't, though they're counted as going. A
    /// side conversation's first question is listed as typed.
    #[test]
    fn lists_the_turns_your_prompts_started() {
        let turns = [
            turn("t5", vec![user("newest\nsecond line"), reply("ok")]),
            turn("t4", vec![reply("goal work"), user("added while it ran")]),
            turn("t3", vec![user("   "), reply("blank")]),
            turn("t2", vec![user("middle"), reply("ok")]),
            turn(
                "t1",
                vec![
                    user(&format!(
                        "{}\n\noldest",
                        koda_client::protocol::side::SIDE_BOUNDARY
                    )),
                    reply("ok"),
                ],
            ),
        ];
        let listed: Vec<_> = items(&turns)
            .iter()
            .map(|i| {
                (
                    i.turn_id.clone(),
                    i.label.clone(),
                    i.description(),
                    i.prompt.clone(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "t5".into(),
                    "newest …".into(),
                    String::new(),
                    "newest\nsecond line".into()
                ),
                (
                    "t2".into(),
                    "middle".into(),
                    "and the 3 after it".into(),
                    "middle".into()
                ),
                (
                    "t1".into(),
                    "oldest".into(),
                    "and the 4 after it".into(),
                    "oldest".into()
                ),
            ]
        );
    }
}
