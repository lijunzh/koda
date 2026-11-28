//! Extraction, the first phase of the background memory pipeline: what
//! one past session becomes before a model is asked to summarize it, what
//! the model is asked, and what is kept of its answer. Codex's memories
//! v2 is the model (`codex-rs/memories/write`: `rollout_input.rs`,
//! `phase1_output.rs` and its `stage_one_*_v2.md` templates), and Koda
//! follows it with "session" where Codex says "rollout".
//!
//! Nothing here reads a session, calls a model or stores anything: the
//! host does (`koda-server`'s `host/memories.rs`), over the state in
//! `koda_state::memories`. This module is the text in between:
//!
//! - **[`select_input`]** takes the session as labelled rows
//!   ([`Evidence`]) and chooses what fits the model's window by whose
//!   words they are: the user's first, then the assistant's final
//!   answers, then other agents, the assistant's notes on the way, and
//!   tool calls and output last; within each, the newest first. What was
//!   chosen is given in the order it happened, with a line where rows
//!   were left out. Secrets are redacted on the way
//!   ([`crate::redact::redact_secrets`]).
//! - **[`SYSTEM_PROMPT`] and [`input_message`]** are the request: the
//!   rules, and the session as material that is not to be followed.
//! - **[`StageOneOutput::parse`]** reads the answer, a JSON object of a
//!   summary and a slug, redacts it again and cuts the summary to
//!   [`MAX_SUMMARY_BYTES`].
//!
//! The prompts are Koda's own text for the rules of Codex's
//! `stage_one_system_v2.md` and `stage_one_input_v2.md`, and the
//! selection follows Codex's `serialize_tiered_input` (both at
//! 065e18b040, Apache-2.0; see NOTICE).

use serde::Deserialize;

use crate::redact::redact_secrets;

/// What the extraction model is told to do, and not to do.
pub const SYSTEM_PROMPT: &str = include_str!("extraction/stage_one_system.md");

const INPUT_TEMPLATE: &str = include_str!("extraction/stage_one_input.md");

/// The share of the extraction model's context window the session's rows
/// may fill, in percent: Codex's. The rest is for the prompt and the
/// answer.
pub const CONTEXT_WINDOW_PERCENT: usize = 70;

/// The rows' budget in tokens when the model's window isn't known:
/// Codex's.
pub const DEFAULT_INPUT_TOKEN_LIMIT: usize = 150_000;

/// How many tokens of one tool output are kept, about: Codex's.
pub const TOOL_OUTPUT_TOKENS: usize = 2_000;

/// The most bytes one row may take: Codex's.
pub const MAX_ROW_BYTES: usize = 10_000;

/// The most bytes of a summary that are stored: Codex's.
pub const MAX_SUMMARY_BYTES: usize = 9_000;

/// What marks a place where rows were left out.
pub const OMITTED: &str = "[... rows omitted ...]\n";

/// Room kept for the note a cut leaves behind.
const TRUNCATION_RESERVE_BYTES: usize = 96;

/// The least of a row's text worth giving when the row doesn't fit whole:
/// under it the row is left out.
const MIN_CUT_ROW_BYTES: usize = 2 * TRUNCATION_RESERVE_BYTES;

/// Bytes per token, as an estimate: Codex's.
const BYTES_PER_TOKEN: usize = 4;

/// Whose words a row is, in the order rows are chosen: Codex's tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EvidenceKind {
    /// What the user typed, or answered when the assistant asked.
    Human,
    /// The assistant's answer at the end of a turn.
    AssistantFinal,
    /// What a sub-agent was told or said.
    OtherAgent,
    /// What the assistant said on the way, before more tool calls.
    AssistantCommentary,
    /// A tool call: its name and arguments.
    ToolCall,
    /// What a tool returned.
    ToolOutput,
}

impl EvidenceKind {
    /// The label a row of this kind starts with.
    pub fn label(self) -> &'static str {
        match self {
            Self::Human => "human user",
            Self::AssistantFinal => "assistant final",
            Self::OtherAgent => "other agent",
            Self::AssistantCommentary => "assistant commentary",
            Self::ToolCall => "tool call",
            Self::ToolOutput => "tool output",
        }
    }

    /// Where the kind stands when rows are chosen: a tool's call and its
    /// output are chosen together, last.
    fn tier(self) -> u8 {
        match self {
            Self::Human => 0,
            Self::AssistantFinal => 1,
            Self::OtherAgent => 2,
            Self::AssistantCommentary => 3,
            Self::ToolCall | Self::ToolOutput => 4,
        }
    }
}

const TIERS: u8 = 5;

/// One row of a session: whose it is, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// Whose words.
    pub kind: EvidenceKind,
    /// The text.
    pub text: String,
}

/// How many tokens of rows a model with a window of `context_window`
/// tokens is given: [`CONTEXT_WINDOW_PERCENT`] of it, or
/// [`DEFAULT_INPUT_TOKEN_LIMIT`] for a window of zero.
pub fn input_token_limit(context_window: usize) -> usize {
    if context_window == 0 {
        return DEFAULT_INPUT_TOKEN_LIMIT;
    }
    (context_window.saturating_mul(CONTEXT_WINDOW_PERCENT) / 100).max(1)
}

/// `text` in `max_bytes` at most: whole when it fits, else its start and
/// its end with a note between them saying how much went, the note
/// counted. Whole characters only.
fn truncate_middle(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let keep = max_bytes.saturating_sub(TRUNCATION_RESERVE_BYTES);
    let head_end = text.floor_char_boundary(keep / 2);
    let tail_start = text.ceil_char_boundary(text.len() - (keep - keep / 2));
    let omitted = tail_start - head_end;
    format!(
        "{}\n[... {omitted} bytes omitted ...]\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// The rows of a session as the extraction model reads them, within
/// `token_limit` tokens.
///
/// Each row is redacted, cut (a tool's output to about
/// [`TOOL_OUTPUT_TOKENS`] tokens, any row to [`MAX_ROW_BYTES`]) and
/// labelled. Rows are then chosen while they fit: every kind in
/// [`EvidenceKind`]'s order, and within a kind the newest first. A row
/// that only partly fits is cut to what is left, or left out when that is
/// too little to say anything. The chosen rows are returned in the order
/// they happened, with [`OMITTED`] wherever one or more were left out.
/// Empty when there are no rows, or none fits.
pub fn select_input(rows: &[Evidence], token_limit: usize) -> String {
    let limit_bytes = token_limit.saturating_mul(BYTES_PER_TOKEN);
    let labelled: Vec<(EvidenceKind, String)> = rows
        .iter()
        .map(|row| {
            let mut text = redact_secrets(&row.text);
            if row.kind == EvidenceKind::ToolOutput {
                text = truncate_middle(&text, TOOL_OUTPUT_TOKENS * BYTES_PER_TOKEN);
            }
            (row.kind, truncate_middle(&text, MAX_ROW_BYTES))
        })
        .collect();
    let render = |kind: EvidenceKind, text: &str| format!("[{}]\n{text}\n", kind.label());

    // Every chosen row leaves room for one line saying rows were left
    // out, as does the whole.
    let mut remaining = limit_bytes.saturating_sub(OMITTED.len());
    let mut selected: Vec<Option<String>> = vec![None; labelled.len()];
    for tier in 0..TIERS {
        for (index, (kind, text)) in labelled.iter().enumerate().rev() {
            if kind.tier() != tier || remaining <= OMITTED.len() {
                continue;
            }
            let budget = remaining - OMITTED.len();
            let label = render(*kind, "").len();
            let row = if label + text.len() <= budget {
                render(*kind, text)
            } else if budget >= label + MIN_CUT_ROW_BYTES {
                // Cut to what is left, under its whole label.
                render(*kind, &truncate_middle(text, budget - label))
            } else {
                continue;
            };
            remaining = remaining.saturating_sub(row.len() + OMITTED.len());
            selected[index] = Some(row);
        }
    }

    let mut rendered = String::new();
    let mut gap = false;
    for row in selected {
        match row {
            Some(text) => {
                rendered.push_str(&text);
                gap = false;
            }
            None if !gap => {
                rendered.push_str(OMITTED);
                gap = true;
            }
            None => {}
        }
    }
    // Nothing fit: a line saying rows were omitted is no evidence.
    if rendered == OMITTED || rendered.len() > limit_bytes {
        return String::new();
    }
    rendered
}

/// The request's user message: the session's rows, already marked as
/// untrusted content by the caller, with the folder the session ran in
/// and the reminders that go with them.
pub fn input_message(session_cwd: &str, session_contents: &str) -> String {
    // The folder is one line, whatever its name holds.
    let cwd: String = session_cwd
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    INPUT_TEMPLATE
        .replacen("{{ session_cwd }}", &cwd, 1)
        .replacen("{{ session_contents }}", session_contents, 1)
}

/// The JSON Schema of the answer: a summary and a slug, both strings, and
/// nothing else. Codex's, with Koda's field names.
pub fn output_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "session_summary": { "type": "string" },
            "session_slug": { "type": "string" }
        },
        "required": ["session_summary", "session_slug"],
        "additionalProperties": false
    })
}

/// What the extraction model answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOneOutput {
    /// The account of the session, redacted and cut to
    /// [`MAX_SUMMARY_BYTES`].
    pub session_summary: String,
    /// A short name for it, redacted.
    pub session_slug: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    session_summary: String,
    session_slug: String,
}

impl StageOneOutput {
    /// Read the model's `reply`: the JSON object alone, as the schema
    /// asks. Two things a local model adds are taken off first, thinking
    /// it wrote into its answer (`<think>…</think>`) and a code fence
    /// around the object. Anything else that isn't the object is an
    /// error, which fails the job.
    pub fn parse(reply: &str) -> Result<Self, serde_json::Error> {
        let answer = reply
            .rsplit_once("</think>")
            .map_or(reply, |(_, after)| after)
            .trim();
        let answer = answer
            .strip_prefix("```json")
            .or_else(|| answer.strip_prefix("```"))
            .and_then(|inner| inner.strip_suffix("```"))
            .map_or(answer, str::trim);
        let answer: Answer = serde_json::from_str(answer)?;
        Ok(Self {
            session_summary: truncate_middle(
                &redact_secrets(&answer.session_summary),
                MAX_SUMMARY_BYTES,
            ),
            session_slug: redact_secrets(&answer.session_slug),
        })
    }

    /// Whether the model found nothing worth keeping: an empty summary.
    pub fn is_empty(&self) -> bool {
        self.session_summary.trim().is_empty()
    }
}

#[cfg(test)]
mod tests;
