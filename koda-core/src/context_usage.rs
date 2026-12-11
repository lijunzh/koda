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
    CHARS_PER_TOKEN, PER_MESSAGE_OVERHEAD, auto_compact_at, estimate_tokens,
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
    /// The instruction files, with their lengths in characters.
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
    /// `model_auto_compact_token_limit`, if set: where the autocompact
    /// buffer starts ([`crate::inference_helpers::auto_compact_at`]).
    pub auto_compact_limit: Option<usize>,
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
    #[expect(
        clippy::string_slice,
        reason = "`start` is a `find` match offset, so it is a char boundary"
    )]
    let rest = &prompt[start..];
    let end = rest.find(MEMORY_HEADING).unwrap_or(rest.len());
    #[expect(
        clippy::string_slice,
        reason = "`end` is a `find` match offset or `rest.len()`, so it is a char boundary"
    )]
    let section = &rest[..end];
    section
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
            autocompact_buffer: window
                .saturating_sub(
                    auto_compact_at(request.context_window, request.auto_compact_limit) as u64,
                ),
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

/// How far a calibration may scale the estimates, either way. A count far
/// outside it says more about the server (one that reports only uncached
/// tokens, or a stub) than about how text tokenizes.
const CALIBRATION_LIMIT: f64 = 2.0;

/// The factor that brings the estimate of a request, `estimated`, to the
/// provider's count of it, `counted`; `None` when either is zero. Kept
/// within a factor of two either way.
pub fn calibration(counted: u64, estimated: u64) -> Option<f64> {
    if counted == 0 || estimated == 0 {
        return None;
    }
    let ratio = counted as f64 / estimated as f64;
    Some(ratio.clamp(1.0 / CALIBRATION_LIMIT, CALIBRATION_LIMIT))
}

/// `breakdown`'s estimates scaled by `ratio`, so they add up to what the
/// provider would count: every category measured from the request, and
/// each MCP tool and memory file. What the reply added since is the
/// provider's own count and stays; the buffer is a share of the window.
pub fn calibrate(breakdown: &mut ContextBreakdown, ratio: f64) {
    let scale = |n: &mut u64| *n = (*n as f64 * ratio).round() as u64;
    let c = &mut breakdown.categories;
    for n in [
        &mut c.messages,
        &mut c.system_tools,
        &mut c.mcp_tools,
        &mut c.system_prompt,
        &mut c.skills,
        &mut c.memory_files,
        &mut c.mcp_server_instructions,
        &mut c.mcp_tools_deferred,
    ] {
        scale(n);
    }
    for item in breakdown
        .mcp_tools
        .iter_mut()
        .chain(breakdown.memory_files.iter_mut())
    {
        scale(&mut item.tokens);
    }
    breakdown.settle();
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
        let mcp_instructions =
            "\n\n# MCP Server Instructions\n\n## mail\nUse the mail tools politely.\n";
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
            auto_compact_limit: None,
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
        // A limit moves where the buffer starts: 5,000 of 10,000, or 90% at most.
        for (limit, buffer) in [(5_000, 5_000), (20_000, 1_000)] {
            let limited = measure(&Request {
                system_prompt: &system_prompt,
                parts: &parts,
                tool_defs: &defs,
                deferred_tools: &deferred,
                memory_context: Some(memory),
                messages: &messages,
                context_window: 10_000,
                auto_compact_limit: Some(limit),
            });
            assert_eq!(
                limited.categories.autocompact_buffer, buffer,
                "limit {limit}"
            );
        }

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

    /// The factor is the provider's count over the estimate, within a
    /// factor of two either way; none without both.
    #[test]
    fn calibration_is_the_count_over_the_estimate() {
        for (counted, estimated, ratio) in [
            (1_300, 1_000, Some(1.3)),
            (800, 1_000, Some(0.8)),
            (9_000, 1_000, Some(2.0)),
            (20, 1_000, Some(0.5)),
            (0, 1_000, None),
            (1_000, 0, None),
        ] {
            assert_eq!(
                calibration(counted, estimated),
                ratio,
                "{counted} counted, {estimated} estimated"
            );
        }
    }

    /// Calibrating scales what was estimated, items included, and leaves
    /// the reply since (counted) and the buffer (a share of the window).
    #[test]
    fn calibrating_scales_the_estimates_only() {
        let mut breakdown = ContextBreakdown {
            context_window: 10_000,
            categories: ContextCategories {
                messages: 1_000,
                system_prompt: 200,
                since_last_update: 50,
                autocompact_buffer: 1_500,
                mcp_tools_deferred: 400,
                ..Default::default()
            },
            mcp_tools: vec![ContextItem {
                name: "mail__send".into(),
                tokens: 100,
                deferred: true,
            }],
            ..Default::default()
        };
        calibrate(&mut breakdown, 1.5);
        let c = &breakdown.categories;
        assert_eq!(
            (c.messages, c.system_prompt, c.mcp_tools_deferred),
            (1_500, 300, 600)
        );
        assert_eq!((c.since_last_update, c.autocompact_buffer), (50, 1_500));
        assert_eq!(breakdown.mcp_tools[0].tokens, 150);
        assert_eq!(breakdown.used, 1_500 + 300 + 50);
        assert_eq!(c.free_space, 10_000 - 1_850 - 1_500);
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
