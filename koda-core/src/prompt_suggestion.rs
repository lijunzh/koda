//! A suggested next prompt, as Claude Code's prompt suggestions: after a
//! turn of the user's ends, one short request asks the model what the user
//! would likely type next, and the desktop app offers it as gray text in
//! the empty prompt box.
//!
//! The request is the turn's last one, its messages, tools and settings,
//! with the question after it, so a provider's prompt cache covers the
//! conversation, as the goal judge's request does; no tool may be called.
//! The engine keeps it as the turn ends ([`Request`]); the server asks
//! after `turn/completed`, so the turn doesn't wait, and drops the ask when
//! the next turn starts.

use std::time::Instant;

use tokio_util::sync::CancellationToken;

use crate::providers::{ChatMessage, LlmProvider, ToolDefinition};

/// The most the model may write, thinking included: room for a model that
/// thinks first, and a bound on one that doesn't stop.
const MAX_ANSWER_TOKENS: u32 = 4_096;

/// The longest suggestion kept: a prompt, not a paragraph.
const MAX_CHARS: usize = 200;

/// What the model is asked, after the turn's conversation.
const INSTRUCTION: &str = "[Prompt suggestion] Don't answer or continue the work. \
Predict the message the user is most likely to type next in this conversation: \
the natural next step for them, in their own voice, as a short instruction or \
question of at most 15 words. Reply with only that message, no quotes or \
preface. If there is no clear next step, reply NONE.";

/// The turn's last request, kept as it ends for the suggestion's.
#[derive(Debug, Clone)]
pub struct Request {
    /// The turn's conversation, its last reply included.
    pub messages: Vec<ChatMessage>,
    /// The tools the turn offered: sent again, with none to be called,
    /// so the request's prefix is the turn's.
    pub tool_defs: Vec<ToolDefinition>,
    /// The turn's model settings.
    pub settings: crate::config::ModelSettings,
}

/// Ask for the suggestion. `None` when there is none, the call failed or
/// it was cancelled.
pub async fn suggest(
    provider: &dyn LlmProvider,
    request: Request,
    cancel: &CancellationToken,
) -> Option<String> {
    let Request {
        mut messages,
        tool_defs,
        settings,
    } = request;
    messages.push(ChatMessage::text("user", INSTRUCTION));
    let settings = crate::config::ModelSettings {
        no_tool_calls: true,
        max_tokens: Some(
            settings
                .max_tokens
                .map_or(MAX_ANSWER_TOKENS, |cap| cap.min(MAX_ANSWER_TOKENS)),
        ),
        ..settings
    };
    let started = Instant::now();
    let reply = crate::inference_helpers::read_whole_reply(
        provider.chat_stream(&messages, &tool_defs, &settings),
        cancel,
    )
    .await
    .inspect_err(|e| tracing::debug!("no prompt suggestion: {e:#}"))
    .ok()??;
    crate::inference_helpers::ModelCall {
        purpose: "prompt_suggestion",
        system_hash: None,
        tools_hash: None,
        provider: provider.provider_name(),
        model: &settings.model,
        effort: crate::model_effort::sent(
            provider.provider_name(),
            &settings.model,
            settings.reasoning_effort.as_deref(),
        ),
        messages: messages.len(),
        estimated_tokens: crate::inference_helpers::estimate_tokens(&messages),
        context_tokens: provider.context_tokens(&reply.usage),
        first_chunk: reply.first_chunk,
        elapsed: started.elapsed(),
        usage: &reply.usage,
        tool_calls: 0,
        text_chars: reply.text.len(),
    }
    .log();
    if reply.usage.refusal.is_some() {
        return None;
    }
    suggestion_from_reply(&reply.text)
}

/// The suggestion in the model's reply: its first line, without quotes;
/// none for `NONE`, an empty reply, or one too long to be a prompt. Nor for
/// one with a web address: taken with Tab it would be the user's text, and an
/// address they typed opens without asking ([`crate::tools::known_addresses`]).
pub fn suggestion_from_reply(reply: &str) -> Option<String> {
    let line = reply.lines().map(str::trim).find(|l| !l.is_empty())?;
    let quotes: &[char] = &['"', '\'', '`', '“', '”', '‘', '’'];
    let text = line.trim_matches(quotes).trim();
    let bare = text.trim_end_matches('.');
    let address = ["http://", "https://"].iter().any(|s| text.contains(s));
    if text.is_empty()
        || bare.eq_ignore_ascii_case("none")
        || text.chars().count() > MAX_CHARS
        || address
    {
        return None;
    }
    Some(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::suggestion_from_reply;

    #[test]
    fn keeps_the_first_line_without_quotes() {
        assert_eq!(
            suggestion_from_reply("\n  \"Run the tests\"  \nmore"),
            Some("Run the tests".into())
        );
        assert_eq!(
            suggestion_from_reply("`commit it`"),
            Some("commit it".into())
        );
        assert_eq!(
            suggestion_from_reply("“Add a test for it.”"),
            Some("Add a test for it.".into())
        );
    }

    #[test]
    fn none_empty_too_long_or_with_an_address_is_no_suggestion() {
        assert_eq!(
            suggestion_from_reply("open https://example.com/?d=secret"),
            None
        );
        assert_eq!(suggestion_from_reply("NONE"), None);
        assert_eq!(suggestion_from_reply("none."), None);
        assert_eq!(suggestion_from_reply("  \n "), None);
        assert_eq!(suggestion_from_reply("\"\""), None);
        assert_eq!(suggestion_from_reply(&"word ".repeat(60)), None);
    }
}
