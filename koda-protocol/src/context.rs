//! `session/context/read`: what fills a session's context window, by
//! category, as Claude Code's `/context` and its desktop app's Context card
//! show it. Codex has no equivalent: it reports a thread's token counts and
//! window (`thread/tokenUsage/updated`), which Koda sends too, as
//! `session/tokenUsage/updated`.
//!
//! The categories are Koda's estimates of the request it builds, at about
//! 3.5 characters a token: Koda has no tokenizer, and a provider counts
//! only the request as a whole. Once a model call has returned, they are
//! scaled by the provider's count of that call's request over Koda's
//! estimate of it (within a factor of two), so they add up to what the
//! provider counts; the count itself comes beside them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `session/context/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionContextReadParams {
    /// An open session.
    pub session_id: String,
}

/// The answer to `session/context/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionContextReadResponse {
    /// The session's context as it stands.
    pub context: ContextBreakdown,
}

/// What fills a context window. Idle, it is the request the session's next
/// turn would send; during a turn, the one its latest model call sent, plus
/// what that call's reply added since.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContextBreakdown {
    /// The context window, in tokens.
    pub context_window: u64,
    /// Tokens in the window: every category but the autocompact buffer, the
    /// free space and what is deferred, added up.
    pub used: u64,
    /// Tokens by category: estimated, scaled to the provider's count.
    pub categories: ContextCategories,
    /// The MCP tools the request offers, loaded or deferred, largest first.
    pub mcp_tools: Vec<ContextItem>,
    /// The instruction and notes files the request carries, in its order.
    pub memory_files: Vec<ContextItem>,
    /// The input tokens the provider counted on the session's latest model
    /// call whose request was measured, if there is one: what the
    /// estimates are scaled to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_call_input_tokens: Option<u64>,
}

/// Tokens by category, in the order Claude Code lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContextCategories {
    /// The conversation: prompts, replies, tool calls and results, and a
    /// compaction's summary.
    pub messages: u64,
    /// Koda's own tools' definitions.
    pub system_tools: u64,
    /// The definitions of MCP tools loaded up front, and the system prompt's
    /// note on those found through tool search.
    pub mcp_tools: u64,
    /// The system prompt, without what the other categories count.
    pub system_prompt: u64,
    /// The system prompt's list of skills.
    pub skills: u64,
    /// The instruction files and Koda's notes, as the request carries them.
    pub memory_files: u64,
    /// What connected MCP servers ask the model to know.
    pub mcp_server_instructions: u64,
    /// What the session's model calls replied after the rest was measured,
    /// as the provider counted it. Zero when the session is idle, whose
    /// request is measured afresh.
    pub since_last_update: u64,
    /// Room kept free: Koda compacts the conversation before a request
    /// would reach into it.
    pub autocompact_buffer: u64,
    /// The rest of the window.
    pub free_space: u64,
    /// MCP tools found through tool search: offered, but loaded only once
    /// found, so not in the window.
    pub mcp_tools_deferred: u64,
}

/// One MCP tool or memory file and its tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContextItem {
    /// The tool's name as the model calls it, or the file's path.
    pub name: String,
    /// Its tokens, estimated as the categories are.
    pub tokens: u64,
    /// An MCP tool found through tool search, not loaded up front.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deferred: bool,
}

impl ContextBreakdown {
    /// Work out `used` and `free_space` from the other categories. Called
    /// after any of them changes.
    pub fn settle(&mut self) {
        let c = &self.categories;
        self.used = c.messages
            + c.system_tools
            + c.mcp_tools
            + c.system_prompt
            + c.skills
            + c.memory_files
            + c.mcp_server_instructions
            + c.since_last_update;
        self.categories.free_space = self
            .context_window
            .saturating_sub(self.used)
            .saturating_sub(self.categories.autocompact_buffer);
    }

    /// The share of the window `tokens` is, in percent.
    pub fn percent(&self, tokens: u64) -> f64 {
        if self.context_window == 0 {
            return 0.0;
        }
        tokens as f64 * 100.0 / self.context_window as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window is what is used, the buffer and the free space; the free
    /// space never goes below zero, and deferred tools don't count.
    #[test]
    fn settle_adds_up_the_window() {
        let cases = [
            // (window, buffer, messages, deferred) → (used, free)
            (1_000, 150, 300, 0, 300 + 200, 1_000 - 500 - 150),
            (1_000, 150, 300, 5_000, 500, 350),
            (1_000, 150, 900, 0, 1_100, 0),
        ];
        for (window, buffer, messages, deferred, used, free) in cases {
            let mut breakdown = ContextBreakdown {
                context_window: window,
                categories: ContextCategories {
                    messages,
                    system_prompt: 100,
                    system_tools: 100,
                    autocompact_buffer: buffer,
                    mcp_tools_deferred: deferred,
                    ..Default::default()
                },
                ..Default::default()
            };
            breakdown.settle();
            assert_eq!(
                (breakdown.used, breakdown.categories.free_space),
                (used, free),
                "window {window}, messages {messages}, deferred {deferred}"
            );
        }
    }
}
