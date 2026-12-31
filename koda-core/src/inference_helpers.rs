//! Helper functions for inference — context estimation, message assembly,
//! error classification.
//!
//! These are pure functions extracted from [`crate::inference`] to keep the
//! main inference loop readable. They handle:
//!
//! - **Context estimation** — count tokens in the conversation to decide
//!   when to compact or truncate
//! - **Message assembly** — convert tool results and progress into the
//!   format expected by each provider

use crate::providers::{ChatMessage, TokenUsage, ToolCall};

/// Context usage % at which a pre-flight auto-compact fires when no limit is
/// set ("Auto" in the app's Context card). Matches CC's default (~85%).
pub const AUTO_COMPACT_THRESHOLD: usize = 85;

/// The tokens at which a turn compacts its conversation: with no
/// `model_auto_compact_token_limit`, [`AUTO_COMPACT_THRESHOLD`] percent of
/// the window; with one, that limit, but never past 90% of the window, as
/// Codex's `ModelInfo::auto_compact_token_limit` caps it.
pub fn auto_compact_at(window: usize, limit: Option<usize>) -> usize {
    match limit {
        None => window * AUTO_COMPACT_THRESHOLD / 100,
        Some(limit) => limit.min(window * 9 / 10),
    }
}

/// A history under a window divided by this isn't worth a compaction: most of
/// the context is then the system prompt and tools, which can't shrink.
pub const MIN_COMPACTABLE_DIVISOR: usize = 5;

/// Context usage % at which a user-visible warning is emitted.
/// Sits below `AUTO_COMPACT_THRESHOLD` so users see the warning
/// 1–2 turns before compaction fires.
pub const CONTEXT_WARN_THRESHOLD: usize = 80;

/// Characters-per-token ratio for heuristic estimation.
/// 3.5 aligns better with provider-reported counts for code-heavy threads
/// than the naive 4.0 estimate.
pub const CHARS_PER_TOKEN: f64 = 3.5;

/// Per-message overhead in tokens (accounts for role, separators, etc.).
pub const PER_MESSAGE_OVERHEAD: usize = 10;

/// Overhead for the system prompt beyond its character content
/// (tool schemas, message framing, etc.).
pub const SYSTEM_PROMPT_OVERHEAD: usize = 100;

/// Tokens one image is counted as: about what Anthropic charges for an
/// image once its API has scaled it to fit (`width × height / 750`, at most
/// about 1,600). The estimate errs high for small images.
pub const IMAGE_TOKENS: usize = 1_600;

/// The most images one request carries, Anthropic's limit per request.
/// Older ones beyond it are sent as [`IMAGE_OMITTED`].
pub const MAX_IMAGES_PER_REQUEST: usize = 100;

/// What the model is sent in place of an image it can't take, or one
/// beyond [`MAX_IMAGES_PER_REQUEST`], as Codex replaces media a model
/// doesn't support with a short note.
pub const IMAGE_OMITTED: &str = "[An image was attached here; it isn't sent to this model.]";

/// Tokens one PDF is counted as: the most a whole-PDF read sends, 10 pages
/// at about 2,500 tokens each (Anthropic: 1,500 to 3,000 a page). The
/// estimate errs high; Koda corrects it from the usage the API reports.
pub const PDF_TOKENS: usize = 25_000;

/// The most PDFs one request carries: 10 of at most 10 pages keep it within
/// Anthropic's 100 pages per request. Older ones become [`PDF_OMITTED`].
pub const MAX_PDFS_PER_REQUEST: usize = 10;

/// What the model is sent in place of a PDF it can't take, or one beyond
/// [`MAX_PDFS_PER_REQUEST`].
pub const PDF_OMITTED: &str =
    "[A PDF was attached here; it isn't sent to this model. Read it again to see its pages.]";

/// The images stored with `msg`, if any.
fn stored_images(msg: &koda_state::db::Message) -> Option<Vec<crate::providers::ImageData>> {
    let images: Vec<crate::providers::ImageData> = msg
        .images
        .as_deref()
        .and_then(|json| serde_json::from_str(json).ok())?;
    (!images.is_empty()).then_some(images)
}

/// The text of the user message that carries tool results' images to a
/// server that won't take them inside the results, as pi and qwen-code
/// send them.
pub const TOOL_IMAGES_FOLLOW: &str = "The images from the tool results above:";

/// Move the images out of each run of tool results into one user message
/// after it, for a server that takes images only from the user (the OpenAI
/// chat format leaves a tool result to text). Each result keeps its text.
pub fn lift_tool_images(messages: &mut Vec<ChatMessage>) {
    let mut i = 0;
    while i < messages.len() {
        if messages[i].role != "tool" {
            i += 1;
            continue;
        }
        let start = i;
        while i < messages.len() && messages[i].role == "tool" {
            i += 1;
        }
        let images: Vec<_> = messages[start..i]
            .iter_mut()
            .filter_map(|m| m.images.take())
            .flatten()
            .collect();
        if !images.is_empty() {
            let mut follow = ChatMessage::text("user", TOOL_IMAGES_FOLLOW);
            follow.images = Some(images);
            messages.insert(i, follow);
            i += 1;
        }
    }
}

/// Cut the media in `messages` to what the model `takes`: images become
/// [`IMAGE_OMITTED`] for a model that takes no images, and PDFs
/// [`PDF_OMITTED`] for one that takes no PDFs; beyond
/// [`MAX_IMAGES_PER_REQUEST`] and [`MAX_PDFS_PER_REQUEST`] the oldest do.
/// The stored history keeps them, so a later model that takes them gets
/// them back.
pub fn fit_media(messages: &mut [ChatMessage], takes: &[koda_config::InputModality]) {
    use koda_config::InputModality;
    let mut image_room = if takes.contains(&InputModality::Image) {
        MAX_IMAGES_PER_REQUEST
    } else {
        0
    };
    let mut pdf_room = if takes.contains(&InputModality::Pdf) {
        MAX_PDFS_PER_REQUEST
    } else {
        0
    };
    for message in messages.iter_mut().rev() {
        let Some(media) = message.images.take() else {
            continue;
        };
        // The newest media in a message are the ones kept.
        let mut kept = Vec::with_capacity(media.len());
        let mut notes = Vec::new();
        for item in media.into_iter().rev() {
            let (room, note) = if item.media_type == crate::providers::PDF_MEDIA_TYPE {
                (&mut pdf_room, PDF_OMITTED)
            } else {
                (&mut image_room, IMAGE_OMITTED)
            };
            if *room > 0 {
                *room -= 1;
                kept.push(item);
            } else {
                notes.push(note);
            }
        }
        kept.reverse();
        notes.reverse();
        if !kept.is_empty() {
            message.images = Some(kept);
        }
        if !notes.is_empty() {
            let notes = notes.join("\n");
            message.content = Some(match message.content.take() {
                Some(text) if !text.is_empty() => format!("{text}\n\n{notes}"),
                _ => notes,
            });
        }
    }
}

/// The messages a model call sends for `history`: the system message, the
/// memory block, and the history with its images cut to what the model
/// takes. The main loop's calls and a summary sent as the conversation
/// ([`crate::compact::ConversationRequest`]) both build them here, so they
/// match.
pub fn request_messages(
    system_message: &ChatMessage,
    history: &[koda_state::db::Message],
    memory_context: Option<&str>,
    config: &crate::config::KodaConfig,
) -> Vec<ChatMessage> {
    let mut messages = assemble_messages(system_message, history, &config.model);
    prepend_project_memory(&mut messages, memory_context);
    // Images live in the history, so every call of the turn and every
    // later turn sends them; cut them to what this model takes.
    fit_media(&mut messages, &config.input_modalities());
    // A server that won't take images inside a tool result gets them after.
    if !config.tool_result_images() {
        lift_tool_images(&mut messages);
    }
    messages
}

/// Estimate token count for a set of messages.
///
/// Uses a calibrated heuristic: `chars / CHARS_PER_TOKEN + PER_MESSAGE_OVERHEAD`.
///
/// # Examples
///
/// ```
/// use koda_core::inference_helpers::estimate_tokens;
/// use koda_core::providers::ChatMessage;
///
/// let messages = vec![
///     ChatMessage::text("system", "You are helpful."),
///     ChatMessage::text("user", "Hello world"),
/// ];
/// let tokens = estimate_tokens(&messages);
/// assert!(tokens > 20 && tokens < 40);
/// ```
pub fn estimate_tokens(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .map(|m| {
            let content_len = m.content.as_deref().map_or(0, |c| c.len());
            let tc_len = m
                .tool_calls
                .as_ref()
                .map_or(0, |tc| serde_json::to_string(tc).map_or(0, |s| s.len()));
            // Reasoning is replayed on assistant turns (OpenAI-compatible
            // providers), so it fills the window like any other content. The
            // Anthropic and Gemini paths don't send it; counting it there
            // errs on the safe, over-estimating side.
            let reasoning_len = m.reasoning.as_deref().map_or(0, |r| r.len());
            let media: usize = m.images.as_ref().map_or(0, |media| {
                media
                    .iter()
                    .map(|item| {
                        if item.media_type == crate::providers::PDF_MEDIA_TYPE {
                            PDF_TOKENS
                        } else {
                            IMAGE_TOKENS
                        }
                    })
                    .sum()
            });
            ((content_len + tc_len + reasoning_len) as f64 / CHARS_PER_TOKEN) as usize
                + PER_MESSAGE_OVERHEAD
                + media
        })
        .sum()
}

/// Tokens a request spends on tool definitions, which travel as JSON beside the
/// messages and fill the window like them.
///
/// `serde_json::to_string` failures are vanishingly unlikely for our owned
/// types, but treat any failure as zero rather than panicking: an estimate that
/// crashes is strictly worse than one that runs a few k tokens low.
pub fn estimate_tool_defs(tool_defs: &[crate::providers::ToolDefinition]) -> usize {
    let chars = serde_json::to_string(tool_defs).map_or(0, |s| s.len());
    (chars as f64 / CHARS_PER_TOKEN) as usize
}

/// What a request is made of, in characters. `estimate_tokens` gives the
/// total; this says which part of it moved.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ContextShape {
    pub system_chars: usize,
    pub user_chars: usize,
    pub assistant_chars: usize,
    pub tool_chars: usize,
    /// `tool_calls` as JSON. Gemini's thought signatures live here.
    pub tool_calls_chars: usize,
    pub reasoning_chars: usize,
    pub images: usize,
    /// Index, role and size of the message with the most characters.
    pub largest: Option<(usize, String, usize)>,
}

impl ContextShape {
    pub(crate) fn of(messages: &[ChatMessage]) -> Self {
        let mut shape = Self::default();
        for (index, message) in messages.iter().enumerate() {
            let content = message.content.as_deref().map_or(0, str::len);
            let calls = message
                .tool_calls
                .as_ref()
                .map_or(0, |tc| serde_json::to_string(tc).map_or(0, |s| s.len()));
            let reasoning = message.reasoning.as_deref().map_or(0, str::len);
            match message.role.as_str() {
                "system" => shape.system_chars += content,
                "user" => shape.user_chars += content,
                "tool" => shape.tool_chars += content,
                _ => shape.assistant_chars += content,
            }
            shape.tool_calls_chars += calls;
            shape.reasoning_chars += reasoning;
            shape.images += message.images.as_ref().map_or(0, Vec::len);
            let chars = content + calls + reasoning;
            if shape.largest.as_ref().is_none_or(|l| chars > l.2) {
                shape.largest = Some((index, message.role.clone(), chars));
            }
        }
        shape
    }
}

/// Pre-flight context-budget breakdown for a single sub-agent invocation.
///
/// **#1232 §3a**: prior to this check, sub-agent dispatch could fire an
/// LLM call that the model rejected with a raw `400 "Context size has been
/// exceeded"` from upstream — leaving the user with no actionable hint.
/// This pre-flight estimate runs *before* the first provider call and lets
/// the dispatcher bail with a useful breakdown instead.
///
/// Token counts are heuristic estimates using the same `chars / 3.5 + overhead`
/// model the live token gauge uses (see [`estimate_tokens`]); calibrated to
/// over-estimate slightly, which is the safe direction for a pre-flight gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreflightTokenBudget {
    /// Estimated tokens for the rendered system prompt.
    pub system_prompt_tokens: usize,
    /// Estimated tokens for the serialized tool definitions array.
    pub tool_defs_tokens: usize,
    /// Estimated tokens for the user-supplied prompt (the body of the
    /// `InvokeAgent` call).
    pub user_prompt_tokens: usize,
    /// `system + tools + user`. Rough lower bound on what the first turn
    /// will send to the provider.
    pub total_tokens: usize,
    /// `max_context_tokens` from the sub-agent's resolved config.
    pub limit_tokens: usize,
}

impl PreflightTokenBudget {
    /// Whether the estimated total exceeds the configured budget.
    pub fn is_over_budget(&self) -> bool {
        self.total_tokens > self.limit_tokens
    }

    /// Render the breakdown as a single-line, human-readable summary
    /// suitable for both error messages and debug logging. Numbers are
    /// rounded to 0.1k for readability — the underlying estimates are
    /// heuristic, so additional precision would be false confidence.
    pub fn summary(&self) -> String {
        format!(
            "system={}k + tools={}k + prompt={}k = {}k / limit {}k",
            (self.system_prompt_tokens as f64 / 1000.0).round() as usize,
            (self.tool_defs_tokens as f64 / 1000.0).round() as usize,
            (self.user_prompt_tokens as f64 / 1000.0).round() as usize,
            (self.total_tokens as f64 / 1000.0).round() as usize,
            (self.limit_tokens as f64 / 1000.0).round() as usize,
        )
    }
}

/// Estimate the first-turn token cost of dispatching a sub-agent before
/// the LLM call is made.
///
/// Inputs mirror what `sub_agent_dispatch::execute_sub_agent` already has
/// in scope:
///   * `system_prompt` — the result of `build_system_prompt(...)`.
///   * `tool_defs` — the filtered tool list from `tools.get_definitions(...)`.
///   * `user_prompt` — the `prompt` argument from the `InvokeAgent` call.
///   * `limit_tokens` — `sub_config.max_context_tokens`.
///
/// The breakdown intentionally does NOT account for the (empty) initial
/// transcript, persisted history (sub-agents start fresh), or the response
/// budget. The goal is a fast, conservative pre-flight signal — not a
/// perfect simulation of the wire payload.
pub fn estimate_subagent_preflight(
    system_prompt: &str,
    tool_defs: &[crate::providers::ToolDefinition],
    user_prompt: &str,
    limit_tokens: usize,
) -> PreflightTokenBudget {
    let system_prompt_tokens = (system_prompt.len() as f64 / CHARS_PER_TOKEN) as usize
        + PER_MESSAGE_OVERHEAD
        + SYSTEM_PROMPT_OVERHEAD;

    let tool_defs_tokens = estimate_tool_defs(tool_defs);

    let user_prompt_tokens =
        (user_prompt.len() as f64 / CHARS_PER_TOKEN) as usize + PER_MESSAGE_OVERHEAD;

    let total_tokens = system_prompt_tokens + tool_defs_tokens + user_prompt_tokens;

    PreflightTokenBudget {
        system_prompt_tokens,
        tool_defs_tokens,
        user_prompt_tokens,
        total_tokens,
        limit_tokens,
    }
}

/// Synthetic assistant message injected between consecutive user-side messages.
///
/// Inserted in-memory by [`assemble_messages`] — never written to the DB.
/// When Ctrl+C interrupts an inference turn the assistant message never lands,
/// leaving the history ending on a user or tool message. The next user message
/// (e.g. "continue") then produces back-to-back user-side turns that all three
/// providers reject as invalid role alternation. The sentinel bridges the gap
/// so the provider sees `user → assistant → user` regardless of where the
/// interruption occurred. Self-correcting: once the model replies for real,
/// the sentinel is no longer needed and disappears on the next load.
pub const INTERRUPTED_TURN_SENTINEL: &str = "[Turn interrupted — pick up from where you left off.]";

/// Follows the compaction summary, which reaches the model as a user message.
const COMPACTION_CONTINUATION_HINT: &str = "Your context was compacted. The text above summarizes \
    our earlier conversation. Do not mention the summary or that compaction occurred. Continue \
    the conversation naturally based on the summarized context, with all your tools still \
    available.";

/// The user message that carries a thread's compaction summaries, if any.
///
/// Summaries are the only `system` rows in the history.
fn compaction_message(history: &[koda_state::db::Message]) -> Option<String> {
    let summaries: Vec<&str> = history
        .iter()
        .filter(|m| m.role == koda_state::thread_store::Role::System)
        .filter_map(|m| m.content.as_deref())
        .collect();
    (!summaries.is_empty()).then(|| {
        format!(
            "{}\n\n{COMPACTION_CONTINUATION_HINT}",
            summaries.join("\n\n")
        )
    })
}

/// Assemble messages from DB history into ChatMessage vec.
///
/// A compaction summary goes first, as a `user` message: it covers everything
/// older than the preserved tail, and only the leading system prompt reaches
/// the model as `system`. Anthropic would drop a later one and Gemini would let
/// it replace the system prompt (#1444). When the tail opens with a user
/// message the two are joined, because no reply sits between them.
///
/// A note about the mode or the instruction files
/// ([`crate::context_notes`]) that follows a user message is joined to it.
///
/// Injects a synthetic `assistant` sentinel between any other consecutive
/// user-side messages (`user` or `tool` followed by a plain `user`). This repairs broken
/// role alternation caused by an interrupted turn without touching the DB.
/// All three providers (Anthropic, Gemini, OpenAI-compat) require alternating
/// roles; Anthropic and Gemini remap `tool` → user-role internally, so the
/// `tool → user` case is equally broken without the sentinel (#875).
///
/// A reply's reasoning text goes back only to `model`, the one that wrote it.
/// Another model would read it as its own thinking, so pi drops it too (its
/// `transform-messages.ts`), and a strict server such as OpenAI's rejects the
/// field. Signed thinking blocks are left to the provider, which knows which
/// models read whose ([`crate::providers::anthropic`]).
pub fn assemble_messages(
    system_message: &ChatMessage,
    history: &[koda_state::db::Message],
    model: &str,
) -> Vec<ChatMessage> {
    let mut messages = vec![system_message.clone()];
    let mut summary = compaction_message(history);
    // Calls of the last reply still waiting for their results.
    let mut unanswered: Vec<String> = Vec::new();

    for msg in history
        .iter()
        .filter(|m| m.role != koda_state::thread_store::Role::System)
    {
        let role = msg.role.as_str();
        let is_plain_user = role == "user" && msg.tool_call_id.is_none();
        match &msg.tool_call_id {
            Some(id) => unanswered.retain(|waiting| waiting != id),
            None => answer_unanswered(&mut messages, &mut unanswered),
        }

        if let Some(text) = summary.take() {
            if is_plain_user {
                let prompt = msg.content.as_deref().unwrap_or_default();
                messages.push(ChatMessage {
                    images: stored_images(msg),
                    ..ChatMessage::text("user", &format!("{text}\n\n{prompt}"))
                });
                continue;
            }
            messages.push(ChatMessage::text("user", &text));
        }

        // Koda's note about the mode or the instruction files joins the
        // user's message before it; after anything else it is a message of
        // its own, as any other user message is.
        if is_plain_user
            && let Some(note) = msg.content.as_deref()
            && crate::context_notes::is_note(note)
            && let Some(last) = messages.last_mut().filter(|last| last.role == "user")
        {
            last.content = Some(match last.content.take() {
                Some(text) if !text.is_empty() => format!("{text}\n\n{note}"),
                _ => note.to_string(),
            });
            continue;
        }

        if is_plain_user {
            repair_alternation(&mut messages, INTERRUPTED_TURN_SENTINEL);
        }

        let tool_calls: Option<Vec<ToolCall>> = msg
            .tool_calls
            .as_deref()
            .and_then(|tc| serde_json::from_str(tc).ok());
        if let Some(calls) = &tool_calls {
            unanswered = calls.iter().map(|call| call.id.clone()).collect();
        }
        messages.push(ChatMessage {
            role: role.to_string(),
            content: msg.content.clone(),
            tool_calls,
            tool_call_id: msg.tool_call_id.clone(),
            images: stored_images(msg),
            reasoning: msg
                .thinking_content
                .clone()
                .filter(|_| msg.thinking_model.as_deref() == Some(model)),
            thinking_blocks: msg.thinking_blocks.clone(),
        });
    }

    answer_unanswered(&mut messages, &mut unanswered);

    // Nothing but the summary in the history.
    if let Some(text) = summary {
        messages.push(ChatMessage::text("user", &text));
    }

    messages
}

/// What a call that never got a result gets, as Codex's
/// `ensure_call_outputs_present` gives it.
pub const ABORTED_TOOL_RESULT: &str = "aborted";

/// Give each call in `unanswered` a result, `aborted`, as Codex does for a
/// fork or a recovered thread that has a call but not its output: a
/// thread forked while a tool ran, or a host that stopped mid-turn.
/// Providers refuse a call with no result.
fn answer_unanswered(messages: &mut Vec<ChatMessage>, unanswered: &mut Vec<String>) {
    for id in unanswered.drain(..) {
        messages.push(ChatMessage {
            role: "tool".to_string(),
            content: Some(ABORTED_TOOL_RESULT.to_string()),
            tool_calls: None,
            tool_call_id: Some(id),
            images: None,
            reasoning: None,
            thinking_blocks: None,
        });
    }
}

/// Open the first user message with `context`, the project memory.
///
/// Done per request, not stored, so the memory read at startup stays out of
/// the history. It sits at the front of every request, after the system
/// prompt, so it doesn't break the prompt cache.
pub fn prepend_project_memory(messages: &mut [ChatMessage], context: Option<&str>) {
    let Some(context) = context else { return };
    let Some(first) = messages.iter_mut().find(|m| m.role == "user") else {
        return;
    };
    first.content = Some(match first.content.take() {
        Some(text) if !text.is_empty() => format!("{context}\n\n{text}"),
        _ => context.to_string(),
    });
}

/// Make room for a plain `user` message at the end of `messages`.
///
/// If a plain user message would immediately follow another user-side message,
/// the provider will reject the request. Insert `bridge` as an assistant message
/// to restore valid alternation (#875).
pub(crate) fn repair_alternation(messages: &mut Vec<ChatMessage>, bridge: &str) {
    let prev_is_user_side = messages
        .last()
        .is_some_and(|p| p.role == "user" || p.role == "tool");
    if prev_is_user_side {
        messages.push(ChatMessage::text("assistant", bridge));
    }
}

/// One finished model call, for the log. Holds no conversation text.
pub(crate) struct ModelCall<'a> {
    /// What the call was for: `turn` or `compaction`.
    pub purpose: &'static str,
    /// Hash of the system prompt sent, and of the tool definitions. Compaction
    /// sends neither.
    pub system_hash: Option<&'a str>,
    pub tools_hash: Option<&'a str>,
    /// The provider's name.
    pub provider: &'a str,
    /// The model id as requested.
    pub model: &'a str,
    /// The reasoning effort the request carried, if any.
    pub effort: Option<String>,
    /// Messages sent.
    pub messages: usize,
    /// Koda's estimate of the prompt, to compare with `usage.prompt_tokens`.
    pub estimated_tokens: usize,
    /// Time to the first stream chunk, for streamed calls.
    pub first_chunk: Option<std::time::Duration>,
    /// Time for the whole call.
    pub elapsed: std::time::Duration,
    /// What the provider says the request put in the context window.
    pub context_tokens: i64,
    /// Usage as the provider reported it.
    pub usage: &'a crate::providers::TokenUsage,
    /// Tool calls in the reply.
    pub tool_calls: usize,
    /// Characters of text in the reply.
    pub text_chars: usize,
}

/// A short fingerprint of `text`, to tell in a log whether two calls sent the
/// same thing without saving it. Comparable within a build, not across them.
pub(crate) fn short_hash(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Whether a reply ends by asking something. A cheap heuristic for telling a
/// turn that finished from one that stopped to ask: a question mark at the end
/// of the text, past any closing markdown.
pub(crate) fn ends_with_question(text: &str) -> bool {
    text.trim_end_matches(|c: char| c.is_whitespace() || "*_`".contains(c))
        .ends_with('?')
}

impl ModelCall<'_> {
    /// Write the `model call` line every run gets, whatever its log level.
    pub(crate) fn log(&self) {
        tracing::info!(
            purpose = self.purpose,
            system_hash = self.system_hash,
            tools_hash = self.tools_hash,
            provider = self.provider,
            model = self.model,
            effort = self.effort.as_deref(),
            messages = self.messages,
            estimated_tokens = self.estimated_tokens,
            context_tokens = self.context_tokens,
            first_chunk_ms = self.first_chunk.map(|d| d.as_millis() as u64),
            elapsed_ms = self.elapsed.as_millis() as u64,
            prompt_tokens = self.usage.prompt_tokens,
            completion_tokens = self.usage.completion_tokens,
            cache_read_tokens = self.usage.cache_read_tokens,
            thinking_tokens = self.usage.thinking_tokens,
            stop_reason = %self.usage.stop_reason,
            failed_stop = is_failed_stop(&self.usage.stop_reason),
            tool_calls = self.tool_calls,
            text_chars = self.text_chars,
            "model call"
        );
    }
}

/// Whether a provider stop reason means the model failed to answer, rather
/// than finished or hit its token cap. Gemini reports these as a normal reply
/// with no content, so they need the reason to be told from a quiet model;
/// the Claude API's `refusal` comes the same way (`refusal_reason`).
pub fn is_failed_stop(stop_reason: &str) -> bool {
    matches!(
        stop_reason,
        "malformed_function_call"
            | "unexpected_tool_call"
            | "too_many_tool_calls"
            | "missing_thought_signature"
            | "malformed_response"
            | "safety"
            | "recitation"
            | "language"
            | "blocklist"
            | "prohibited_content"
            | "spii"
            | "image_safety"
            | "other"
            | "refusal"
    )
}

/// What to tell the user when the provider's safety checks declined the
/// call `usage` is of; `None` when they didn't. Asking the same model again
/// usually gets the same answer, so nothing retries it. The advice names no
/// slash command: `koda exec` and a sub-agent's caller read it too.
pub(crate) fn refusal_message(model: &str, usage: &TokenUsage) -> Option<String> {
    let reason = refusal_reason(model, usage)?;
    Some(format!(
        "{reason} Rephrase it, use another model, or start a new thread: while it \
         stays in this one, the next request may be declined too."
    ))
}

/// The same without the advice, for a call the user didn't write.
pub fn refusal_reason(model: &str, usage: &TokenUsage) -> Option<String> {
    let refusal = usage.refusal.as_ref()?;
    let given = |part: &Option<String>| {
        part.as_deref()
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_string)
    };
    let category = given(&refusal.category).map_or_else(String::new, |area| format!(" ({area})"));
    let explanation =
        given(&refusal.explanation).map_or_else(String::new, |why| format!(" It said: {why}"));
    Some(format!(
        "{model}'s safety checks declined this request{category}.{explanation}"
    ))
}

/// Retries a failed request gets after the first try, unless
/// `KodaConfig::request_max_retries` says otherwise. Codex's
/// `DEFAULT_REQUEST_MAX_RETRIES`.
pub const DEFAULT_REQUEST_MAX_RETRIES: u32 = 4;

/// Retries for a reply whose stream failed partway, unless
/// `KodaConfig::stream_max_retries` says otherwise. Codex's
/// `DEFAULT_STREAM_MAX_RETRIES`.
pub const DEFAULT_STREAM_MAX_RETRIES: u32 = 5;

/// The most retries either setting can ask for, as in Codex.
pub const MAX_RETRIES_SETTING: u32 = 100;

/// The longest wait a server can ask for. Past it the limit won't lift
/// within a turn, so the request fails instead of sitting silent.
pub const MAX_SERVER_DELAY: std::time::Duration = std::time::Duration::from_secs(300);

/// Compute exponential backoff delay for a retry attempt (1-indexed).
/// Returns duration in seconds: 2, 4, 8, 16, 32 (capped at 32s).
///
/// # Examples
///
/// ```
/// use koda_core::inference_helpers::rate_limit_backoff;
/// use std::time::Duration;
///
/// assert_eq!(rate_limit_backoff(1), Duration::from_secs(2));
/// assert_eq!(rate_limit_backoff(3), Duration::from_secs(8));
/// assert_eq!(rate_limit_backoff(10), Duration::from_secs(32)); // capped
/// ```
pub fn rate_limit_backoff(attempt: u32) -> std::time::Duration {
    let secs = 2u64.saturating_pow(attempt).min(32);
    std::time::Duration::from_secs(secs)
}

/// The counts a message row stores for `usage`.
pub(crate) fn stored_usage(
    usage: &crate::providers::TokenUsage,
) -> koda_state::thread_store::MessageUsage {
    koda_state::thread_store::MessageUsage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_creation_tokens: usage.cache_creation_tokens,
        thinking_tokens: usage.thinking_tokens,
    }
}

/// `work`'s output, or `None` if `cancel` fires first. Work that has
/// finished when the cancel comes is kept (`biased`, work first): its
/// effects have happened, so its result is what the model and the user are
/// told, as Codex keeps a tool call that finished as the turn was cancelled
/// (`tools/parallel.rs`). Unbiased, the two were a coin toss when both were
/// ready; cancel-first reported finished work as never run.
pub(crate) async fn finish_unless_cancelled<F: std::future::Future>(
    work: F,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<F::Output> {
    tokio::select! {
        biased;
        output = work => Some(output),
        () = cancel.cancelled() => None,
    }
}

/// A whole reply to a call made without tools: its text, the usage its
/// last chunk reported and when its first chunk came.
#[derive(Debug, Default)]
pub(crate) struct WholeReply {
    pub text: String,
    /// Tool calls the model made anyway. Nothing runs them; a caller that
    /// wanted text alone can tell a reply that called a tool from one that
    /// had nothing to say.
    pub tool_calls: Vec<crate::providers::ToolCall>,
    pub usage: crate::providers::TokenUsage,
    pub first_chunk: Option<std::time::Duration>,
}

/// A reply that ended in an error, in the middle or in place of one.
#[derive(Debug)]
pub(crate) struct StreamBroke(String);

impl std::fmt::Display for StreamBroke {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StreamBroke {}

/// Whether `error` is a reply that broke off for no reason of the request's.
pub(crate) fn broke_off(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<StreamBroke>()
        .is_some_and(|broke| !crate::providers::error::stream_error_is_final(&broke.0))
}

/// Start a streamed call with `start` and read its reply to the end, for a
/// call whose reply is read only once whole (the goal check, the output
/// schema's retry). `None` when `cancel` fires first, even with chunks
/// still waiting: a cancelled call's reply must not be used.
///
/// The cancel is checked first at every step (`biased`). Unbiased, a
/// stream that had arrived whole was read to its end about half the time
/// after a cancel, and its reply used: a goal marked done, or a reply
/// stored, after the user stopped the turn.
pub(crate) async fn read_whole_reply(
    start: impl std::future::Future<
        Output = anyhow::Result<crate::providers::stream_collector::SseCollector>,
    >,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<Option<WholeReply>> {
    use crate::providers::StreamChunk;
    let started = std::time::Instant::now();
    let mut collector = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(None),
        collector = start => collector?,
    };
    let mut reply = WholeReply::default();
    loop {
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                collector.handle.abort();
                return Ok(None);
            }
            chunk = collector.rx.recv() => chunk,
        };
        reply.first_chunk.get_or_insert_with(|| started.elapsed());
        match chunk {
            Some(StreamChunk::TextDelta(delta)) => reply.text.push_str(&delta),
            Some(StreamChunk::ToolCallReady(call)) => reply.tool_calls.push(call),
            Some(StreamChunk::ToolCalls(calls)) => reply.tool_calls.extend(calls),
            Some(StreamChunk::Done(usage)) => reply.usage = usage,
            Some(StreamChunk::NetworkError(error)) => return Err(StreamBroke(error).into()),
            Some(_) => {}
            None => return Ok(Some(reply)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message names the model and gives what the provider gave: the
    /// area, its explanation, both or neither.
    #[test]
    fn a_refusal_says_what_the_provider_said() {
        let said = |category: Option<&str>, explanation: Option<&str>| {
            let usage = TokenUsage {
                refusal: Some(crate::providers::Refusal {
                    category: category.map(str::to_string),
                    explanation: explanation.map(str::to_string),
                }),
                ..Default::default()
            };
            refusal_reason("claude-x", &usage).unwrap()
        };
        let start = "claude-x's safety checks declined this request";
        for (category, explanation, expected) in [
            (None, None, format!("{start}.")),
            (Some("cyber"), None, format!("{start} (cyber).")),
            (None, Some("No. "), format!("{start}. It said: No.")),
            (Some(""), Some(" "), format!("{start}.")),
            (
                Some("bio"),
                Some("No."),
                format!("{start} (bio). It said: No."),
            ),
        ] {
            assert_eq!(said(category, explanation), expected);
        }
        assert_eq!(refusal_message("claude-x", &TokenUsage::default()), None);
    }

    /// Unset, Koda compacts at 85% of the window; a limit is taken as Codex
    /// takes `model_auto_compact_token_limit`, but never past 90%.
    #[test]
    fn the_auto_compact_point_is_85_percent_or_the_limit_up_to_90() {
        assert_eq!(auto_compact_at(1_000_000, None), 850_000);
        assert_eq!(auto_compact_at(1_000_000, Some(500_000)), 500_000);
        assert_eq!(auto_compact_at(1_000_000, Some(1_000_000)), 900_000);
        assert_eq!(auto_compact_at(262_144, Some(200_000)), 200_000);
    }

    /// Finished work beats a cancel that has fired with it; work still
    /// running loses to the cancel.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finished_work_beats_a_cancel_and_running_work_loses() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        for run in 0..200 {
            let kept = finish_unless_cancelled(std::future::ready(run), &cancel).await;
            assert_eq!(kept, Some(run), "run {run}: finished work was dropped");
        }
        let running = finish_unless_cancelled(std::future::pending::<()>(), &cancel).await;
        assert_eq!(running, None);
    }

    /// A call cancelled once its reply has arrived whole, still unread, is
    /// read as cancelled every time: the reply isn't used.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancel_wins_over_a_reply_waiting_to_be_read() {
        use crate::providers::StreamChunk;
        use crate::providers::stream_collector::SseCollector;
        for run in 0..200 {
            let cancel = tokio_util::sync::CancellationToken::new();
            let start = async {
                let (tx, rx) = tokio::sync::mpsc::channel(8);
                for chunk in ["The goal ", "is ", "done."] {
                    tx.send(StreamChunk::TextDelta(chunk.into())).await.unwrap();
                }
                tx.send(StreamChunk::Done(Default::default()))
                    .await
                    .unwrap();
                drop(tx);
                // The user stops the turn as the reply comes in.
                cancel.cancel();
                Ok(SseCollector {
                    rx,
                    handle: tokio::spawn(async {}),
                })
            };
            let read = read_whole_reply(start, &cancel).await.unwrap();
            assert!(read.is_none(), "run {run}: the reply was used: {read:?}");
        }
    }

    /// Not cancelled, the reply is read whole.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reply_is_read_to_its_end() {
        use crate::providers::StreamChunk;
        use crate::providers::stream_collector::SseCollector;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        for chunk in ["The goal ", "is ", "done."] {
            tx.send(StreamChunk::TextDelta(chunk.into())).await.unwrap();
        }
        drop(tx);
        let start = async {
            Ok(SseCollector {
                rx,
                handle: tokio::spawn(async {}),
            })
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let reply = read_whole_reply(start, &cancel).await.unwrap().unwrap();
        assert_eq!(reply.text, "The goal is done.");
        assert!(reply.first_chunk.is_some());
    }

    fn image() -> ImageDataT {
        ImageDataT {
            media_type: "image/png".into(),
            base64: "AAAA".into(),
        }
    }
    type ImageDataT = crate::providers::ImageData;

    fn with_images(text: &str, n: usize) -> ChatMessage {
        let mut message = ChatMessage::text("user", text);
        message.images = Some(vec![image(); n]);
        message
    }

    fn pdf() -> crate::providers::ImageData {
        crate::providers::ImageData {
            media_type: crate::providers::PDF_MEDIA_TYPE.into(),
            base64: "JVBERi0=".into(),
        }
    }

    /// A model that takes images but not PDFs keeps the image and gets a
    /// placeholder for the PDF; one that takes both keeps both; a PDF
    /// counts as a PDF, not an image, toward the estimate.
    #[test]
    fn fit_media_cuts_pdfs_to_a_model_that_takes_them() {
        use koda_config::InputModality::{Image, Pdf, Text};
        let message = || {
            let mut m = ChatMessage::text("tool", "doc.pdf: a PDF, 2 pages.");
            m.images = Some(vec![image(), pdf()]);
            m
        };
        let mut images_only = vec![message()];
        fit_media(&mut images_only, &[Text, Image]);
        let kept = images_only[0].images.as_ref().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].media_type, "image/png");
        assert!(
            images_only[0]
                .content
                .as_deref()
                .unwrap()
                .contains(PDF_OMITTED)
        );

        let mut both = vec![message()];
        fit_media(&mut both, &[Text, Image, Pdf]);
        assert_eq!(both[0].images.as_ref().unwrap().len(), 2);
        assert!(!both[0].content.as_deref().unwrap().contains("isn't sent"));

        let plain = estimate_tokens(&[ChatMessage::text("tool", "doc.pdf: a PDF, 2 pages.")]);
        assert_eq!(estimate_tokens(&both), plain + IMAGE_TOKENS + PDF_TOKENS);
    }

    /// Past the per-request limit, the oldest PDFs become placeholders.
    #[test]
    fn fit_media_keeps_the_newest_pdfs_within_the_limit() {
        use koda_config::InputModality::{Pdf, Text};
        let mut messages: Vec<ChatMessage> = (0..MAX_PDFS_PER_REQUEST + 2)
            .map(|i| {
                let mut m = ChatMessage::text("tool", &format!("read {i}"));
                m.images = Some(vec![pdf()]);
                m
            })
            .collect();
        fit_media(&mut messages, &[Text, Pdf]);
        let sent = messages.iter().filter(|m| m.images.is_some()).count();
        assert_eq!(sent, MAX_PDFS_PER_REQUEST);
        assert!(messages[0].images.is_none() && messages[1].images.is_none());
        assert!(
            messages[0]
                .content
                .as_deref()
                .unwrap()
                .contains(PDF_OMITTED)
        );
    }

    /// A model that takes no images gets a placeholder for each, with the
    /// text kept.
    #[test]
    fn fit_media_replaces_images_for_a_text_only_model() {
        let mut messages = vec![with_images("look", 2)];
        fit_media(&mut messages, &[koda_config::InputModality::Text]);
        assert!(messages[0].images.is_none());
        let text = messages[0].content.as_deref().unwrap();
        assert!(text.starts_with("look\n\n"), "{text}");
        assert_eq!(text.matches(IMAGE_OMITTED).count(), 2);
    }

    /// Past the per-request limit, the oldest images become placeholders.
    #[test]
    fn fit_media_keeps_the_newest_images_within_the_limit() {
        let takes = [
            koda_config::InputModality::Text,
            koda_config::InputModality::Image,
        ];
        let mut messages = vec![
            with_images("old", 3),
            with_images("new", MAX_IMAGES_PER_REQUEST - 1),
        ];
        fit_media(&mut messages, &takes);
        assert_eq!(
            messages[1].images.as_ref().unwrap().len(),
            MAX_IMAGES_PER_REQUEST - 1
        );
        assert_eq!(messages[0].images.as_ref().unwrap().len(), 1);
        let old = messages[0].content.as_deref().unwrap();
        assert_eq!(old.matches(IMAGE_OMITTED).count(), 2, "{old}");
    }

    /// A run of tool results gives its images to one user message after it;
    /// each result keeps its text.
    #[test]
    fn tool_images_move_after_the_results() {
        let mut first = with_images("a.png: an image.", 1);
        first.role = "tool".into();
        let second = ChatMessage::text("tool", "notes.txt: text");
        let mut messages = vec![ChatMessage::text("user", "look"), first, second];
        lift_tool_images(&mut messages);
        assert_eq!(messages.len(), 4);
        assert!(messages[1].images.is_none());
        assert_eq!(messages[1].content.as_deref(), Some("a.png: an image."));
        assert_eq!(messages[3].role, "user");
        assert_eq!(messages[3].content.as_deref(), Some(TOOL_IMAGES_FOLLOW));
        assert_eq!(messages[3].images.as_ref().map(Vec::len), Some(1));

        let mut plain = vec![ChatMessage::text("tool", "no images")];
        lift_tool_images(&mut plain);
        assert_eq!(plain.len(), 1);
    }

    /// Images count toward the window, so compaction sees them.
    #[test]
    fn estimate_tokens_counts_images() {
        let plain = estimate_tokens(&[ChatMessage::text("user", "look")]);
        assert_eq!(
            estimate_tokens(&[with_images("look", 2)]),
            plain + 2 * IMAGE_TOKENS
        );
    }

    /// Stored images reach the assembled message.
    #[test]
    fn assemble_messages_sends_stored_images() {
        let mut stored = msg("user", Some("look"), None);
        stored.images = Some(serde_json::to_string(&vec![image()]).unwrap());
        let out = assemble_messages(&system(), &[stored], "m");
        assert_eq!(out[1].images.as_ref().map(Vec::len), Some(1));

        // Behind a compaction's summary, too: it is the prompt being worked on.
        let mut stored = msg("user", Some("look"), None);
        stored.images = Some(serde_json::to_string(&vec![image()]).unwrap());
        let history = [stored, msg("system", Some("SUMMARY"), None)];
        let out = assemble_messages(&system(), &history, "m");
        let text = out[1].content.as_deref().unwrap();
        assert!(
            text.starts_with("SUMMARY") && text.ends_with("look"),
            "{text}"
        );
        assert_eq!(out[1].images.as_ref().map(Vec::len), Some(1));
    }

    use koda_state::thread_store::{Message, Role};

    /// Every provider sees one `system` message and the summary ahead of the
    /// tail, whatever the tail opens with (#1444).
    #[test]
    fn compaction_summary_goes_first_as_user() {
        let history = vec![
            msg("assistant", Some("kept"), None),
            msg("user", Some("next"), None),
            msg("system", Some("SUMMARY"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        let roles: Vec<_> = out.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        let text = out[1].content.as_deref().unwrap();
        assert!(text.starts_with("SUMMARY"), "{text}");
        assert!(text.contains("Do not mention the summary"), "{text}");
    }

    /// Memory opens the first user message, ahead of a compaction summary too,
    /// and nothing else changes.
    #[test]
    fn project_memory_opens_the_first_user_message() {
        let history = vec![
            msg("user", Some("first"), None),
            msg("assistant", Some("reply"), None),
            msg("user", Some("second"), None),
        ];
        let mut out = assemble_messages(&system(), &history, "m");
        prepend_project_memory(&mut out, Some("MEMORY"));
        assert_eq!(out[1].content.as_deref(), Some("MEMORY\n\nfirst"));
        assert_eq!(out[3].content.as_deref(), Some("second"));

        let mut summarised =
            assemble_messages(&system(), &[msg("system", Some("SUMMARY"), None)], "m");
        prepend_project_memory(&mut summarised, Some("MEMORY"));
        let text = summarised[1].content.as_deref().unwrap();
        assert!(text.starts_with("MEMORY\n\nSUMMARY"), "{text}");

        let mut untouched = assemble_messages(&system(), &history, "m");
        prepend_project_memory(&mut untouched, None);
        assert_eq!(untouched[1].content.as_deref(), Some("first"));
    }

    /// No synthetic reply between the summary and a tail that opens with a
    /// user message: the sentinel would claim a turn was interrupted.
    #[test]
    fn compaction_summary_joins_a_leading_user_message() {
        let history = vec![
            msg("user", Some("the request"), None),
            msg("system", Some("SUMMARY"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        let roles: Vec<_> = out.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["system", "user"]);
        let text = out[1].content.as_deref().unwrap();
        assert!(text.starts_with("SUMMARY"), "{text}");
        assert!(text.ends_with("the request"), "{text}");
    }

    #[test]
    fn compaction_summary_alone_and_repeated_summaries() {
        let out = assemble_messages(&system(), &[msg("system", Some("ONLY"), None)], "m");
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].role, "user");

        let history = vec![
            msg("system", Some("OLDER"), None),
            msg("assistant", Some("kept"), None),
            msg("system", Some("NEWER"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        assert_eq!(out.len(), 3);
        let text = out[1].content.as_deref().unwrap();
        assert!(text.starts_with("OLDER\n\nNEWER"), "{text}");
    }

    /// A call with no result, as a thread forked while a tool ran or a host
    /// stopped mid-turn leaves, gets `aborted` before the next message, as
    /// Codex gives it; a call that has its result is left alone.
    #[test]
    fn a_call_with_no_result_gets_aborted() {
        let calls = |ids: &[&str]| {
            let calls: Vec<ToolCall> = ids
                .iter()
                .map(|id| ToolCall {
                    id: id.to_string(),
                    function_name: "Bash".into(),
                    arguments: "{}".into(),
                    thought_signature: None,
                })
                .collect();
            let mut reply = msg("assistant", None, None);
            reply.tool_calls = Some(serde_json::to_string(&calls).unwrap());
            reply
        };
        let history = vec![
            msg("user", Some("first"), None),
            calls(&["a", "b"]),
            msg("tool", Some("done"), Some("a")),
            msg("user", Some("side question"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        let shape: Vec<_> = out
            .iter()
            .map(|m| {
                (
                    m.role.as_str(),
                    m.tool_call_id.as_deref(),
                    m.content.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("system", None, Some("You are helpful.")),
                ("user", None, Some("first")),
                ("assistant", None, None),
                ("tool", Some("a"), Some("done")),
                ("tool", Some("b"), Some(ABORTED_TOOL_RESULT)),
                ("assistant", None, Some(INTERRUPTED_TURN_SENTINEL)),
                ("user", None, Some("side question")),
            ]
        );

        // At the end of the history too, and nothing for a call answered.
        let out = assemble_messages(&system(), &history[..2], "m");
        assert_eq!(out.last().unwrap().tool_call_id.as_deref(), Some("b"));
        let answered = [calls(&["a"]), msg("tool", Some("done"), Some("a"))];
        let out = assemble_messages(&system(), &answered, "m");
        assert_eq!(out.len(), 3);
    }

    /// Build a bare `Message` for unit tests — mirrors the helper in db/tests.rs.
    fn msg(role: &str, content: Option<&str>, tool_call_id: Option<&str>) -> Message {
        Message {
            id: 0,
            thread_id: String::new(),
            role: role.parse().unwrap_or(Role::User),
            content: content.map(Into::into),
            full_content: None,
            tool_calls: None,
            tool_call_id: tool_call_id.map(Into::into),
            prompt_tokens: None,
            completion_tokens: None,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            thinking_content: None,
            thinking_model: None,
            thinking_blocks: None,
            images: None,
            created_at: None,
        }
    }

    fn system() -> ChatMessage {
        ChatMessage::text("system", "You are helpful.")
    }

    /// The persisted reasoning of an assistant turn rides along on the rebuilt
    /// history, so the OpenAI-compatible path can send it back, but only to
    /// the model that wrote it: another model would take it as its own, and
    /// a row from before Koda recorded the model has no owner to send it to.
    #[test]
    fn reasoning_goes_back_only_to_the_model_that_wrote_it() {
        let mut assistant = msg("assistant", Some("hi!"), None);
        assistant.thinking_content = Some("greet the user".into());
        assistant.thinking_model = Some("qwen3".into());
        let history = vec![msg("user", Some("hello"), None), assistant.clone()];
        let out = assemble_messages(&system(), &history, "qwen3");
        assert_eq!(out[1].reasoning, None);
        assert_eq!(out[2].reasoning.as_deref(), Some("greet the user"));

        let out = assemble_messages(&system(), &history, "gpt-oss");
        assert_eq!(out[2].reasoning, None, "another model's reasoning");
        assert_eq!(
            out[2].content.as_deref(),
            Some("hi!"),
            "the reply still goes"
        );

        assistant.thinking_model = None;
        let history = vec![msg("user", Some("hello"), None), assistant];
        let out = assemble_messages(&system(), &history, "qwen3");
        assert_eq!(out[2].reasoning, None, "no recorded model");
    }

    /// Replayed reasoning takes up context, so the estimate must count it.
    #[test]
    fn context_shape_splits_by_role_and_names_the_largest() {
        let assistant = ChatMessage {
            reasoning: Some("r".repeat(5)),
            thinking_blocks: None,
            images: None,
            tool_calls: Some(vec![ToolCall {
                id: "1".into(),
                function_name: "Read".into(),
                arguments: "{}".into(),
                thought_signature: Some("s".repeat(500)),
            }]),
            ..ChatMessage::text("assistant", "ok")
        };
        let messages = [
            ChatMessage::text("system", "sys"),
            ChatMessage::text("user", "hello"),
            assistant.clone(),
            ChatMessage::text("tool", "result"),
        ];

        let shape = ContextShape::of(&messages);

        assert_eq!(shape.system_chars, 3);
        assert_eq!(shape.user_chars, 5);
        assert_eq!(shape.assistant_chars, 2);
        assert_eq!(shape.tool_chars, 6);
        assert_eq!(shape.reasoning_chars, 5);
        assert!(shape.tool_calls_chars > 500, "{shape:?}");
        let (index, role, chars) = shape.largest.unwrap();
        assert_eq!((index, role.as_str()), (2, "assistant"));
        assert_eq!(chars, 2 + 5 + shape.tool_calls_chars);
    }

    #[test]
    fn ends_with_question_sees_past_closing_markdown() {
        assert!(ends_with_question("Should I fix it?"));
        assert!(ends_with_question("**Should I fix it?**\n"));
        assert!(!ends_with_question("Fixed. Was it the lexer? Yes."));
        assert!(!ends_with_question(""));
    }

    #[test]
    fn estimate_tokens_counts_replayed_reasoning() {
        let plain = ChatMessage::text("assistant", "done");
        let with_reasoning = ChatMessage {
            reasoning: Some("x".repeat(3_500)),
            thinking_blocks: None,
            images: None,
            ..plain.clone()
        };
        let base = estimate_tokens(&[plain]);
        let more = estimate_tokens(&[with_reasoning]);
        assert!(more >= base + 900, "base {base}, with reasoning {more}");
    }

    // ── assemble_messages sentinel injection (#875) ───────────────────────────

    /// Clean conversation — no interruption, no sentinel ever injected.
    #[test]
    fn no_sentinel_for_clean_conversation() {
        let history = vec![
            msg("user", Some("hello"), None),
            msg("assistant", Some("hi!"), None),
            msg("user", Some("refactor X"), None),
            msg("assistant", Some("done"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        // system + 4 history messages — sentinel would make it 6
        assert_eq!(out.len(), 5, "no sentinel expected; got {out:?}");
        assert!(
            out.iter()
                .all(|m| m.content.as_deref() != Some(INTERRUPTED_TURN_SENTINEL)),
            "sentinel must not appear in clean conversation",
        );
    }

    /// Ctrl+C during streaming: last DB message is `user`, then user says
    /// "continue" — two consecutive `user` messages need the sentinel.
    #[test]
    fn sentinel_injected_for_user_after_user() {
        let history = vec![
            msg("user", Some("refactor X"), None),
            // no assistant reply (Ctrl+C filtered it out)
            msg("user", Some("continue"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        // system + user + sentinel + user(continue)
        assert_eq!(out.len(), 4, "expected sentinel; got {out:?}");
        assert_eq!(out[2].role, "assistant");
        assert_eq!(out[2].content.as_deref(), Some(INTERRUPTED_TURN_SENTINEL));
        assert_eq!(out[3].content.as_deref(), Some("continue"));
    }

    /// Koda's note about the mode or the instruction files rides on the
    /// user's message before it, so no reply has to be made up between
    /// them; after a tool result it is a message of its own.
    #[test]
    fn a_context_note_joins_the_user_message_before_it() {
        let note = crate::context_notes::plan_message("## Read-only thread\n\nRead only.\n");
        let history = vec![
            msg("user", Some("plan the change"), None),
            msg("user", Some(&note), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(
            out[1].content.as_deref(),
            Some(format!("plan the change\n\n{note}").as_str())
        );

        let history = vec![
            msg("user", Some("read the file"), None),
            msg("assistant", Some("sure"), None),
            msg("tool", Some("file contents"), Some("tc_1")),
            msg("user", Some(&note), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        assert_eq!(out.len(), 6, "{out:?}");
        assert_eq!(out[5].content.as_deref(), Some(note.as_str()));
    }

    /// That a message was dictated is told with it, and the reply to it stays the next
    /// message.
    #[test]
    fn what_was_dictated_is_told_with_its_message() {
        let note = crate::context_notes::DICTATED;
        let history = vec![
            msg("user", Some("push the kernel"), None),
            msg("user", Some(note), None),
            msg("assistant", Some("Pushed."), None),
            msg("user", Some("and the docs"), None),
            msg("user", Some(note), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        let texts: Vec<_> = out[1..].iter().filter_map(|m| m.content.clone()).collect();
        let told = |said: &str| format!("{said}\n\n{note}");
        let want = [
            told("push the kernel"),
            "Pushed.".into(),
            told("and the docs"),
        ];
        assert_eq!(texts, want);
    }

    /// Ctrl+C during tool execution: DB ends with a `tool` result, then user
    /// says "continue". Anthropic + Gemini both remap tool→user-side, so the
    /// sentinel is required for all three providers.
    #[test]
    fn sentinel_injected_for_user_after_tool_result() {
        let history = vec![
            msg("user", Some("read the file"), None),
            msg("assistant", Some("sure"), None),
            msg("tool", Some("file contents"), Some("tc_1")),
            // assistant never processed the result (Ctrl+C)
            msg("user", Some("continue"), None),
        ];
        let out = assemble_messages(&system(), &history, "m");
        // system + user + assistant + tool + sentinel + user(continue)
        assert_eq!(
            out.len(),
            6,
            "expected sentinel after tool result; got {out:?}"
        );
        assert_eq!(out[4].role, "assistant");
        assert_eq!(out[4].content.as_deref(), Some(INTERRUPTED_TURN_SENTINEL));
    }

    /// Tool result immediately following an assistant message is valid — no sentinel.
    #[test]
    fn no_sentinel_before_tool_result() {
        let history = vec![
            msg("user", Some("read it"), None),
            msg("assistant", Some("ok"), None),
            msg("tool", Some("contents"), Some("tc_1")),
        ];
        let out = assemble_messages(&system(), &history, "m");
        assert_eq!(out.len(), 4);
        assert!(
            out.iter().all(|m| m.role != "assistant"
                || m.content.as_deref() != Some(INTERRUPTED_TURN_SENTINEL))
        );
    }

    /// Multiple tool results back-to-back — no sentinel between them.
    #[test]
    fn no_sentinel_between_consecutive_tool_results() {
        let history = vec![
            msg("user", Some("do stuff"), None),
            msg("assistant", Some("calling tools"), None),
            msg("tool", Some("r1"), Some("tc_1")),
            msg("tool", Some("r2"), Some("tc_2")),
        ];
        let out = assemble_messages(&system(), &history, "m");
        assert_eq!(out.len(), 5); // system + 4 messages, no sentinel
    }

    /// First user message follows system — system is not user-side, so no sentinel.
    #[test]
    fn no_sentinel_for_first_user_message() {
        let history = vec![msg("user", Some("hello"), None)];
        let out = assemble_messages(&system(), &history, "m");
        assert_eq!(out.len(), 2); // system + user
        assert_eq!(out[1].role, "user");
    }

    #[test]
    fn test_rate_limit_backoff() {
        assert_eq!(rate_limit_backoff(0).as_secs(), 1);
        assert_eq!(rate_limit_backoff(1).as_secs(), 2);
        assert_eq!(rate_limit_backoff(2).as_secs(), 4);
        assert_eq!(rate_limit_backoff(3).as_secs(), 8);
        assert_eq!(rate_limit_backoff(10).as_secs(), 32); // capped
    }

    #[test]
    fn test_estimate_tokens() {
        let messages = vec![
            ChatMessage::text("system", "You are helpful."),
            ChatMessage::text("user", "Hello world"),
        ];
        let tokens = estimate_tokens(&messages);
        // "You are helpful." = 16 chars / 3.5 + 10 ≈ 14
        // "Hello world" = 11 chars / 3.5 + 10 ≈ 13
        assert!(tokens > 20 && tokens < 40, "tokens={tokens}");
    }

    // ── estimate_subagent_preflight (#1232 §3a) ─────────────────────

    fn fake_tool_def(name: &str, desc: &str) -> crate::providers::ToolDefinition {
        crate::providers::ToolDefinition {
            name: name.to_string(),
            description: desc.to_string(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }
    }

    /// Tiny payloads must always fit in any reasonable budget. Sanity
    /// floor: if a 50-char system prompt + 1 trivial tool + 10-char
    /// user prompt blows the gate, the heuristic itself is broken.
    #[test]
    fn preflight_under_budget_for_tiny_payloads() {
        let pf = estimate_subagent_preflight(
            "You are helpful.",
            &[fake_tool_def("Read", "Read a file")],
            "do the thing",
            100_000,
        );
        assert!(
            !pf.is_over_budget(),
            "tiny payload must fit in 100k budget; got {}",
            pf.summary()
        );
        assert!(pf.total_tokens > 0, "some tokens should be counted");
    }

    /// Pathological case: a giant system prompt blows the gate. Pre-PR
    /// the dispatcher would have plowed ahead and let upstream return a
    /// raw 400.
    #[test]
    fn preflight_over_budget_when_system_prompt_dwarfs_window() {
        let huge_prompt = "x".repeat(500_000); // ~143k tokens
        let pf = estimate_subagent_preflight(&huge_prompt, &[], "hi", 100_000);
        assert!(
            pf.is_over_budget(),
            "500k-char system prompt must exceed 100k budget; got {}",
            pf.summary()
        );
    }

    /// Tool definitions count toward the budget. The bug-review thread
    /// in #1232 specifically called out "~30 tools" as a non-trivial
    /// share of the baseline — if tools were free, we'd be lying about
    /// the cost.
    #[test]
    fn preflight_tool_defs_contribute_to_total() {
        let no_tools = estimate_subagent_preflight("sys", &[], "prompt", 100_000);
        let many_tools: Vec<_> = (0..30)
            .map(|i| fake_tool_def(&format!("Tool{i}"), &"description ".repeat(50)))
            .collect();
        let with_tools = estimate_subagent_preflight("sys", &many_tools, "prompt", 100_000);
        assert!(
            with_tools.total_tokens > no_tools.total_tokens,
            "30 tool defs must add to the total: {} vs {}",
            with_tools.summary(),
            no_tools.summary()
        );
        assert!(
            with_tools.tool_defs_tokens > 0,
            "tool_defs_tokens must be non-zero when tools are passed"
        );
    }

    /// Summary string is human-readable and surfaces every component so
    /// the caller's error message is actionable. Pin the format — the
    /// dispatcher quotes it directly into the bubbled-up error.
    #[test]
    fn preflight_summary_includes_all_components() {
        let pf = PreflightTokenBudget {
            system_prompt_tokens: 12_345,
            tool_defs_tokens: 6_789,
            user_prompt_tokens: 1_000,
            total_tokens: 20_134,
            limit_tokens: 100_000,
        };
        let s = pf.summary();
        assert!(
            s.contains("system="),
            "summary must name the system arm: {s}"
        );
        assert!(s.contains("tools="), "summary must name the tools arm: {s}");
        assert!(
            s.contains("prompt="),
            "summary must name the prompt arm: {s}"
        );
        assert!(s.contains("limit "), "summary must show the limit: {s}");
    }

    /// Boundary case: total exactly at the limit is NOT over budget
    /// (strict `>` keeps the gate tight; the heuristic is already
    /// conservative enough that we don't need extra slack).
    #[test]
    fn preflight_at_exact_limit_is_under_budget() {
        let pf = PreflightTokenBudget {
            system_prompt_tokens: 0,
            tool_defs_tokens: 0,
            user_prompt_tokens: 0,
            total_tokens: 100,
            limit_tokens: 100,
        };
        assert!(
            !pf.is_over_budget(),
            "exactly-at-limit must not trip the gate — over-budget should be strict >"
        );
    }
}
