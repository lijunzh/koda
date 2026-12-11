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
//!   ([`crate::redact::redact_secrets`]). A row is its label on a line of
//!   its own and then its text as one JSON string on one line, as Codex
//!   gives each item as JSON under its label: whatever a row's text
//!   holds, a page a tool fetched say, it can't start a line, so it can't
//!   pass for another row or for the user's words.
//! - **[`SYSTEM_PROMPT`] and [`input_message`]** are the request: the
//!   rules, and the session as material that is not to be followed.
//! - **[`StageOneOutput::parse`]** reads the answer, a JSON object of a
//!   summary and a slug, redacts it again, cuts the summary to
//!   [`MAX_SUMMARY_BYTES`] and makes the slug safe as part of a file's
//!   name.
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

/// The most bytes of a slug that are stored: what Codex cuts one to when
/// it names a file after it.
pub const MAX_SLUG_BYTES: usize = 60;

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
    #[expect(
        clippy::string_slice,
        reason = "head_end is a char boundary from floor_char_boundary"
    )]
    let head = &text[..head_end];
    #[expect(
        clippy::string_slice,
        reason = "tail_start is a char boundary from ceil_char_boundary"
    )]
    let tail = &text[tail_start..];
    format!("{head}\n[... {omitted} bytes omitted ...]\n{tail}")
}

/// `text` as one line, a JSON string, in `max_bytes` at most: whole when
/// it fits, else cut in the middle ([`truncate_middle`]) until its
/// encoding fits, since escapes make it longer than the text. `None` when
/// less than [`MIN_CUT_ROW_BYTES`] of the text would be left.
fn encode_within(text: &str, max_bytes: usize) -> Option<String> {
    let encode = |text: &str| serde_json::Value::from(text).to_string();
    let whole = encode(text);
    if whole.len() <= max_bytes {
        return Some(whole);
    }
    // The share of the text that fits, by how much its encoding grew.
    let mut keep = text.len().min(max_bytes);
    for _ in 0..8 {
        if keep < MIN_CUT_ROW_BYTES {
            return None;
        }
        let encoded = encode(&truncate_middle(text, keep));
        if encoded.len() <= max_bytes {
            return Some(encoded);
        }
        keep = (keep * max_bytes / encoded.len()).saturating_sub(8);
    }
    None
}

/// The rows of a session as the extraction model reads them, within
/// `token_limit` tokens.
///
/// Each row is redacted, cut (a tool's output to about
/// [`TOOL_OUTPUT_TOKENS`] tokens, any row to [`MAX_ROW_BYTES`]) and
/// written as its label on one line and its text as a JSON string on the
/// next, so nothing in a row's text reads as a label or as another row.
/// Rows are then chosen while they fit: every kind in [`EvidenceKind`]'s
/// order, and within a kind the newest first. A row that only partly
/// fits is cut to what is left, or left out when that is too little to
/// say anything. The chosen rows are returned in the order they happened,
/// with [`OMITTED`] wherever one or more were left out. Empty when there
/// are no rows, or none fits.
pub fn select_input(rows: &[Evidence], token_limit: usize) -> String {
    let limit_bytes = token_limit.saturating_mul(BYTES_PER_TOKEN);
    let label = |kind: EvidenceKind| format!("[{}]\n", kind.label());
    // A row, when its text fits `most` bytes as a JSON string: the label,
    // the string and the line break that ends it.
    let render = |kind: EvidenceKind, text: &str, most: usize| {
        let room = most.checked_sub(label(kind).len() + 1)?;
        let text = encode_within(text, room)?;
        Some(format!("{}{text}\n", label(kind)))
    };
    let redacted: Vec<(EvidenceKind, String)> = rows
        .iter()
        .map(|row| {
            let mut text = redact_secrets(&row.text);
            if row.kind == EvidenceKind::ToolOutput {
                text = truncate_middle(&text, TOOL_OUTPUT_TOKENS * BYTES_PER_TOKEN);
            }
            (row.kind, text)
        })
        .collect();

    // Every chosen row leaves room for one line saying rows were left
    // out, as does the whole.
    let mut remaining = limit_bytes.saturating_sub(OMITTED.len());
    let mut selected: Vec<Option<String>> = vec![None; redacted.len()];
    for tier in 0..TIERS {
        for (index, (kind, text)) in redacted.iter().enumerate().rev() {
            if kind.tier() != tier || remaining <= OMITTED.len() {
                continue;
            }
            // Whole within a row's limit, or cut to what is left.
            let budget = (remaining - OMITTED.len()).min(MAX_ROW_BYTES);
            let Some(row) = render(*kind, text, budget) else {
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
/// and the reminders that go with them. Each is put where the template
/// names it and nowhere else: a folder whose name holds the rows'
/// placeholder doesn't receive the rows.
pub fn input_message(session_cwd: &str, session_contents: &str) -> String {
    const CWD: &str = "{{ session_cwd }}";
    const CONTENTS: &str = "{{ session_contents }}";
    // The folder is one line, whatever its name holds.
    let cwd: String = session_cwd
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    // One pass over the template, so nothing put in is read again.
    let mut message =
        String::with_capacity(INPUT_TEMPLATE.len() + cwd.len() + session_contents.len());
    let mut rest = INPUT_TEMPLATE;
    while let Some(at) = rest.find("{{ ") {
        #[expect(
            clippy::string_slice,
            reason = "at is the byte offset of a find match, a char boundary"
        )]
        let (before, from) = (&rest[..at], &rest[at..]);
        message.push_str(before);
        rest = from;
        if let Some(after) = rest.strip_prefix(CWD) {
            message.push_str(&cwd);
            rest = after;
        } else if let Some(after) = rest.strip_prefix(CONTENTS) {
            message.push_str(session_contents);
            rest = after;
        } else {
            message.push_str("{{ ");
            #[expect(
                clippy::string_slice,
                reason = "rest starts with the ASCII marker \"{{ \", so 3 is a char boundary"
            )]
            let after_marker = &rest[3..];
            rest = after_marker;
        }
    }
    message.push_str(rest);
    message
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
    /// A short name for it, redacted and safe as part of a file's name
    /// ([`MAX_SLUG_BYTES`] of lower-case ASCII letters, digits, `-` and
    /// `_`); empty when the model's had nothing of the kind.
    pub session_slug: String,
}

/// `slug` as part of a file's name, whatever the model wrote: ASCII
/// letters in lower case, digits, `-` and `_` are kept and anything else
/// becomes `_`, as Codex names its summary files; cut to
/// [`MAX_SLUG_BYTES`], with no `-` or `_` at either end. A later step
/// names a file after it, and `../../etc` must not be a path by then.
fn safe_slug(slug: &str) -> String {
    let safe: String = slug
        .trim()
        .chars()
        .take(MAX_SLUG_BYTES)
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '-' | '_' => c,
            'A'..='Z' => c.to_ascii_lowercase(),
            _ => '_',
        })
        .collect();
    safe.trim_matches(['-', '_']).to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    session_summary: String,
    session_slug: String,
}

impl StageOneOutput {
    /// Read the model's `reply`: the JSON object alone, as the schema
    /// asks, which is tried first. Failing that, two things a local model
    /// adds are taken off: thinking it wrote before its answer (a reply
    /// that starts with `<think>`, up to the first `</think>`) and a code
    /// fence around the object. Anything else that isn't the object is an
    /// error, which fails the job. A summary may say `</think>` itself.
    pub fn parse(reply: &str) -> Result<Self, serde_json::Error> {
        let unfenced = |text: &str| -> String {
            let text = text.trim();
            let inner = text
                .strip_prefix("```json")
                .or_else(|| text.strip_prefix("```"))
                .and_then(|inner| inner.strip_suffix("```"));
            inner.map_or(text, str::trim).to_string()
        };
        let whole = unfenced(reply);
        let answer: Answer = match serde_json::from_str(&whole) {
            Ok(answer) => answer,
            Err(not_json) => {
                let after_thinking = whole
                    .strip_prefix("<think>")
                    .and_then(|rest| rest.split_once("</think>"))
                    .map(|(_, after)| unfenced(after));
                match after_thinking {
                    Some(answer) => serde_json::from_str(&answer)?,
                    None => return Err(not_json),
                }
            }
        };
        Ok(Self {
            session_summary: truncate_middle(
                &redact_secrets(&answer.session_summary),
                MAX_SUMMARY_BYTES,
            ),
            session_slug: safe_slug(&redact_secrets(&answer.session_slug)),
        })
    }

    /// Whether the model found nothing worth keeping: an empty summary.
    pub fn is_empty(&self) -> bool {
        self.session_summary.trim().is_empty()
    }
}

#[cfg(test)]
mod tests;
