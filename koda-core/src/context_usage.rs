//! What fills the context window, by category: the numbers behind
//! `session/context/read`, the TUI's `/context` and the desktop app's
//! Context card, as Claude Code's `/context` breaks its window down.
//!
//! Every number is an estimate made the way Koda's context meter makes its
//! own before a call ([`crate::inference_helpers::estimate_tokens`]: about
//! 3.5 characters a token): Koda has no tokenizer (#1227 rejected one), and
//! a provider counts only a request as a whole. The categories are measured
//! from the request itself, so they add up to the estimate the engine
//! compacts by.

use koda_protocol::context::{ContextBreakdown, ContextCategories, ContextItem};

use crate::inference_helpers::{
    AUTO_COMPACT_THRESHOLD, CHARS_PER_TOKEN, PER_MESSAGE_OVERHEAD, estimate_tokens,
};
use crate::prompt::{MEMORY_HEADING, SKILLS_HEADING};
use crate::providers::{ChatMessage, ToolDefinition};

/// What a request is built from beyond its messages and tools, kept apart
/// so each can be counted: the MCP sections of the system prompt and the
/// files the memory block comes from.
#[derive(Debug, Clone, Default)]
pub struct PromptParts {
    /// The MCP servers' instructions, as the system prompt carries them.
    pub mcp_instructions: String,
    /// The system prompt's note on MCP tools found through tool search.
    pub deferred_note: String,
    /// The instruction and notes files, with their lengths in characters.
    pub memory_files: Vec<(String, usize)>,
}

/// One request's parts, as sent.
pub struct Request<'a> {
    /// The system prompt, its MCP sections included.
    pub system_prompt: &'a str,
    /// What [`PromptParts`] keeps apart.
    pub parts: &'a PromptParts,
    /// Every tool definition offered, deferred ones included.
    pub tool_defs: &'a [ToolDefinition],
    /// The MCP tools found through tool search.
    pub deferred_tools: &'a [String],
    /// The memory block that opens the first user message, if any.
    pub memory_context: Option<&'a str>,
    /// The messages after the system prompt, the memory block included.
    pub messages: &'a [ChatMessage],
    /// The context window, in tokens.
    pub context_window: usize,
}

/// Tokens in `chars` characters, as the context meter counts them.
fn tokens(chars: usize) -> u64 {
    (chars as f64 / CHARS_PER_TOKEN) as u64
}

/// The system prompt's list of skills, from its heading to the next
/// section's; empty if it has none.
fn skills_section(prompt: &str) -> &str {
    let Some(start) = prompt.find(SKILLS_HEADING) else {
        return "";
    };
    let rest = &prompt[start..];
    let end = rest.find(MEMORY_HEADING).unwrap_or(rest.len());
    &rest[..end]
}

/// `request`, broken down by category, with `used` and the free space
/// worked out. `since_last_update` is zero: it is what the server adds for
/// a reply that came after this was measured.
pub fn measure(request: &Request<'_>) -> ContextBreakdown {
    let parts = request.parts;
    let skills = skills_section(request.system_prompt).len();
    let system_prompt = request
        .system_prompt
        .len()
        .saturating_sub(skills + parts.mcp_instructions.len() + parts.deferred_note.len());

    let mut system_tools = 0;
    let mut mcp_loaded = tokens(parts.deferred_note.len());
    let mut mcp_deferred = 0;
    let mut mcp_tools = Vec::new();
    for def in request.tool_defs {
        let size = tokens(serde_json::to_string(def).map_or(0, |json| json.len()));
        if !crate::mcp::is_mcp_tool_name(&def.name) {
            system_tools += size;
            continue;
        }
        let deferred = request.deferred_tools.contains(&def.name);
        if deferred {
            mcp_deferred += size;
        } else {
            mcp_loaded += size;
        }
        mcp_tools.push(ContextItem {
            name: def.name.clone(),
            tokens: size,
            deferred,
        });
    }
    mcp_tools.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));

    let memory = tokens(request.memory_context.map_or(0, str::len));
    let messages = (estimate_tokens(request.messages) as u64).saturating_sub(memory);
    let window = request.context_window as u64;

    let mut breakdown = ContextBreakdown {
        context_window: window,
        categories: ContextCategories {
            messages,
            system_tools,
            mcp_tools: mcp_loaded,
            system_prompt: tokens(system_prompt) + PER_MESSAGE_OVERHEAD as u64,
            skills: tokens(skills),
            memory_files: memory,
            mcp_server_instructions: tokens(parts.mcp_instructions.len()),
            autocompact_buffer: window * (100 - AUTO_COMPACT_THRESHOLD as u64) / 100,
            mcp_tools_deferred: mcp_deferred,
            ..Default::default()
        },
        mcp_tools,
        memory_files: parts
            .memory_files
            .iter()
            .map(|(path, chars)| ContextItem {
                name: path.clone(),
                tokens: tokens(*chars),
                deferred: false,
            })
            .collect(),
        ..Default::default()
    };
    breakdown.settle();
    let c = &breakdown.categories;
    tracing::debug!(
        estimated_used = breakdown.used,
        window = breakdown.context_window,
        chars_per_token = CHARS_PER_TOKEN,
        messages = c.messages,
        system_tools = c.system_tools,
        mcp_tools = c.mcp_tools,
        mcp_tools_deferred = c.mcp_tools_deferred,
        system_prompt = c.system_prompt,
        skills = c.skills,
        memory_files = c.memory_files,
        mcp_server_instructions = c.mcp_server_instructions,
        "context measured by category (estimates)"
    );
    breakdown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, description: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: description.into(),
            parameters: serde_json::json!({"type": "object"}),
        }
    }

    /// Each part of a request lands in its own category, and the loaded
    /// ones add up to the estimate the engine compacts by: the messages'
    /// estimate with the system prompt, plus the tools offered up front.
    #[test]
    fn each_part_is_counted_once() {
        let skills = format!("{SKILLS_HEADING}\n- **review** — reviews a diff\n");
        let mcp_instructions = "\n\n# MCP Server Instructions\nUse the mail tools politely.\n";
        let deferred_note = "\n\n## MCP tools on demand\nSearch for the calendar's.\n";
        let system_prompt = format!(
            "You are Koda.{skills}{MEMORY_HEADING}\nInstructions live in AGENTS.md.\n\
             {mcp_instructions}{deferred_note}"
        );
        let parts = PromptParts {
            mcp_instructions: mcp_instructions.into(),
            deferred_note: deferred_note.into(),
            memory_files: vec![("/p/AGENTS.md".into(), 700)],
        };
        let memory = "<system-reminder>\nUse tabs.\n</system-reminder>";
        let messages = [
            ChatMessage::text("user", &format!("{memory}\n\nFix the build.")),
            ChatMessage::text("assistant", "Done: the import was missing."),
        ];
        let defs = [
            tool("Read", "Read a file."),
            tool("mail__send", "Send an email."),
            tool("calendar__list", "List events, with a long description."),
        ];
        let deferred = ["calendar__list".to_string()];
        let breakdown = measure(&Request {
            system_prompt: &system_prompt,
            parts: &parts,
            tool_defs: &defs,
            deferred_tools: &deferred,
            memory_context: Some(memory),
            messages: &messages,
            context_window: 10_000,
        });

        let size = |def: &ToolDefinition| tokens(serde_json::to_string(def).unwrap().len());
        let c = &breakdown.categories;
        assert_eq!(c.skills, tokens(skills.len()));
        assert_eq!(c.mcp_server_instructions, tokens(mcp_instructions.len()));
        assert_eq!(c.system_tools, size(&defs[0]));
        assert_eq!(c.mcp_tools, size(&defs[1]) + tokens(deferred_note.len()));
        assert_eq!(c.mcp_tools_deferred, size(&defs[2]));
        assert_eq!(c.memory_files, tokens(memory.len()));
        assert_eq!(c.autocompact_buffer, 1_500);

        // Rounding each part down loses at most a token a part.
        let whole = estimate_tokens(&[ChatMessage::text("system", &system_prompt)])
            + estimate_tokens(&messages)
            + crate::inference_helpers::estimate_tool_defs(&defs[..2]);
        let loaded = breakdown.used as usize;
        assert!(
            loaded <= whole && whole - loaded <= 8,
            "the categories add up to {loaded}, the request's estimate is {whole}: {breakdown:#?}"
        );
        assert_eq!(c.free_space, 10_000 - breakdown.used - 1_500);

        assert_eq!(
            breakdown
                .mcp_tools
                .iter()
                .map(|t| (t.name.as_str(), t.deferred))
                .collect::<Vec<_>>(),
            [("calendar__list", true), ("mail__send", false)],
            "largest first, deferred ones marked"
        );
        assert_eq!(breakdown.memory_files[0].name, "/p/AGENTS.md");
        assert_eq!(breakdown.memory_files[0].tokens, 200);
    }

    /// A prompt without a skills list counts none, and the rest of the
    /// prompt stays the system prompt's.
    #[test]
    fn a_prompt_without_skills_counts_none() {
        assert_eq!(skills_section("You are Koda.\n## Memory\nfiles"), "");
        let prompt = format!("Koda{SKILLS_HEADING}- one{MEMORY_HEADING}files");
        assert_eq!(skills_section(&prompt), format!("{SKILLS_HEADING}- one"));
    }
}
