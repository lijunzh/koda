//! `/rewind` alone, or Esc twice on an empty prompt: the prompts you sent
//! in this thread, newest first, as Claude Code's rewind menu lists them.
//! Enter takes the turn picked and every later one out of the conversation
//! (`thread/revert`) and puts its prompt back in the input box.

use super::dropdown::DropdownItem;
use crate::input::ImageData;
use koda_client::protocol::item::{CompactionStatus, Item};
use koda_client::protocol::slash_commands::INIT_PROMPT;
use koda_client::protocol::turn::{Turn, UserInput, text_of};

/// The line above the prompts.
pub const TITLE: &str = "Rewind the conversation to before…";

/// One prompt you sent: the turn it started, and what it said.
#[derive(Clone, Debug)]
pub struct RewindItem {
    /// The turn the prompt started, the first one taken out.
    pub turn_id: String,
    /// The prompt as you sent it, for the input box.
    pub prompt: String,
    /// The images it was sent with.
    pub images: Vec<ImageData>,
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

/// A prompt as you typed it: `/init`, not the prompt Koda sent for it.
pub fn typed(content: &[UserInput]) -> String {
    match text_of(content) {
        sent if sent.trim() == INIT_PROMPT.trim() => "/init".to_string(),
        sent => sent,
    }
}

/// The images among `content`, in their order.
pub fn images_of(content: &[UserInput]) -> Vec<ImageData> {
    content
        .iter()
        .filter_map(|part| {
            let UserInput::Image { url } = part else {
                return None;
            };
            let (media_type, base64) = url.strip_prefix("data:")?.split_once(";base64,")?;
            Some(ImageData {
                media_type: media_type.to_string(),
                base64: base64.to_string(),
            })
        })
        .collect()
}

/// The prompts to list, from the thread's turns newest first: each turn
/// that a prompt of yours started, as Codex's backtrack offers only a
/// turn's first message. A turn a scheduled job started, which is nobody's
/// prompt to send again, one the goal started (whose first message may
/// be text you added while it ran), a review (which starts with entering
/// review mode), and a prompt with nothing to show aren't listed, nor are
/// prompts from before a compaction, whose summary replaced them.
pub fn items(newest_first: &[Turn]) -> Vec<RewindItem> {
    // A compaction replaced what came before it with a summary, so the
    // turns up to the one it ran in can't be rewound to.
    let compacted = |turn: &&Turn| {
        turn.items.iter().any(|item| {
            matches!(
                item.item,
                Item::ContextCompaction {
                    status: CompactionStatus::Completed,
                    ..
                }
            )
        })
    };
    newest_first
        .iter()
        .take_while(|turn| !compacted(turn))
        .enumerate()
        .filter_map(|(after, turn)| {
            let Some(Item::UserMessage { content, .. }) = turn.items.first().map(|i| &i.item)
            else {
                return None;
            };
            let prompt = typed(content);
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
                images: images_of(content),
                after,
            })
        })
        .collect()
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

    fn job(text: &str) -> Item {
        Item::UserMessage {
            id: format!("j-{text}"),
            content: vec![UserInput::ScheduledJob {
                job_id: "j".into(),
                name: "Push".into(),
                text: text.into(),
                request: None,
                timing: None,
            }],
            client_user_message_ids: Vec::new(),
        }
    }

    fn compaction(status: CompactionStatus) -> Item {
        Item::ContextCompaction {
            id: "c".into(),
            trigger: koda_client::protocol::item::CompactionTrigger::Threshold,
            status,
            context_percent: None,
            messages_removed: None,
            summary_tokens: None,
            messages_uncovered: None,
            reason: None,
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
    /// ran, a scheduled job's and a blank prompt aren't, though they're counted
    /// as going. A
    /// failed compaction changed nothing; nothing from a completed one back
    /// is listed.
    #[test]
    fn lists_the_turns_your_prompts_started() {
        let turns = [
            turn("t5", vec![user("newest\nsecond line"), reply("ok")]),
            turn("t4", vec![reply("goal work"), user("added while it ran")]),
            turn("t3", vec![user("   "), reply("blank")]),
            turn("job", vec![job("Yes, push it"), reply("pushed")]),
            turn(
                "t2",
                vec![user("middle"), compaction(CompactionStatus::Failed)],
            ),
            turn("t1", vec![user("oldest"), reply("ok")]),
            turn(
                "t0",
                vec![user("compacted"), compaction(CompactionStatus::Completed)],
            ),
            turn("t-1", vec![user("before the compaction")]),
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
                    "and the 4 after it".into(),
                    "middle".into()
                ),
                (
                    "t1".into(),
                    "oldest".into(),
                    "and the 5 after it".into(),
                    "oldest".into()
                ),
            ]
        );
    }

    /// `/init`'s turn is listed as what you typed, and that is what comes
    /// back, not the prompt Koda sent for it.
    #[test]
    fn an_init_turn_is_listed_as_the_command() {
        let listed = items(&[turn("t1", vec![user(INIT_PROMPT.trim_end())])]);
        assert_eq!(listed[0].label, "/init");
        assert_eq!(listed[0].prompt, "/init");
        // `/rewind N` puts it back so too.
        assert_eq!(typed(&[UserInput::text(INIT_PROMPT.trim_end())]), "/init");
    }
}
