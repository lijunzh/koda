//! Thread compaction — summarize old messages to reclaim context.
//!
//! When the conversation grows long, compaction replaces older messages with
//! a concise summary, freeing context window space for new work.
//!
//! ## How it works
//!
//! 1. **Trigger**: user types `/compact`, or auto-compact fires at 85% context usage
//! 2. **Summarization**: the thread's model writes a summary, sent as the conversation itself with the summary instruction after it
//! 3. **Replacement**: old messages are archived in the DB, replaced by the summary
//! 4. **Result**: context usage drops, conversation continues with full history awareness
//!
//! ## Auto-compaction
//!
//! When context usage exceeds the threshold (85%, or the config file's
//! `model_auto_compact_token_limit`), compaction runs automatically before
//! the next inference call.
//!
//! ## What's preserved
//!
//! - The newest part of the conversation, as it is
//! - The user's own messages from the older part, word for word
//! - The model's summary of the rest
//! - The instruction files, which open the first message again
//!
//! Pure logic, zero UI dependencies. Returns structured results
//! for the caller (TUI or headless) to render however it likes.
//!
//! The summary request is the request the main loop would send next, with
//! the summary instruction after it, at the thread's effort, as Codex sends
//! its summary (`codex-rs/core/src/compact.rs`: the history with
//! `SUMMARIZATION_PROMPT` appended; `thread/reasoning_effort.rs`: "Sampling
//! and compaction share the original request effort"). It starts exactly as
//! the conversation's requests do, so a prompt cache, a local server's or
//! the provider's, reuses the conversation instead of reading it again.
//!
//! **One deviation from Codex (2026-12-03):** Codex sends
//! no tools with its summary; Koda sends the conversation's own. The tools
//! sit at the start of a request (Anthropic renders `tools` → `system` →
//! `messages`; local chat templates put them in the system block), so
//! leaving them out would change the request from its first tokens and lose
//! the cache on any provider. The instruction says not to call them, as
//! Qwen Code's does, and so does `tool_choice` where the provider's cache
//! survives it
//! ([`LlmProvider::no_tool_calls_keeps_cache`]).
//! A reply with no summary, a tool call in its place or anything else, is
//! asked for once more as text before the marker.
//!
//! When there is no such request (a context overflow, where the request is
//! what didn't fit), the older part of the history is sent as text in one
//! message, cut to fit.

use crate::config::ModelSettings;
use crate::providers::{ChatMessage, LlmProvider};
use anyhow::Result;
use koda_state::db::{Database, Role};
use koda_state::thread_store::ThreadStore;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use tokio::sync::RwLock;

/// Minimum number of recent messages to keep verbatim during compaction.
pub const COMPACT_PRESERVE_COUNT: usize = 4;

/// Share of the history, by size, kept verbatim. Gemini CLI keeps the same 30%.
const TAIL_SHARE: f64 = 0.3;

/// Stop auto-compacting after this many consecutive failures.
/// Prevents wasting an API call every turn when compaction is stuck
/// (e.g. history too large for the model, persistent API errors).
const MAX_CONSECUTIVE_FAILURES: u32 = 3;

/// Consecutive failures by thread. One thread's failures never stop
/// another's compaction, as Gemini CLI keeps its failed-compression flag on
/// the client that owns one chat. A thread with none has no entry.
static CONSECUTIVE_FAILURES: LazyLock<Mutex<HashMap<String, u32>>> =
    LazyLock::new(Default::default);

fn failures() -> MutexGuard<'static, HashMap<String, u32>> {
    CONSECUTIVE_FAILURES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The thread's consecutive failures so far.
fn consecutive_failures(thread_id: &str) -> u32 {
    failures().get(thread_id).copied().unwrap_or(0)
}

/// Reset the thread's failure counter.
pub fn reset_compact_failures(thread_id: &str) {
    failures().remove(thread_id);
}

/// Check if the thread's circuit breaker is tripped.
pub fn is_compact_circuit_broken(thread_id: &str) -> bool {
    consecutive_failures(thread_id) >= MAX_CONSECUTIVE_FAILURES
}

/// Record a compaction failure for the thread. Returns true if this one
/// tripped its circuit breaker, so that is said once.
pub fn record_compact_failure(thread_id: &str) -> bool {
    let mut failures = failures();
    let count = failures.entry(thread_id.to_owned()).or_default();
    *count += 1;
    *count == MAX_CONSECUTIVE_FAILURES
}

/// Whether the latest failure is the one that tripped the breaker: said
/// for a compaction that counted itself, as one with no summary does.
pub(crate) fn just_tripped(thread_id: &str) -> bool {
    consecutive_failures(thread_id) == MAX_CONSECUTIVE_FAILURES
}

/// Record a compaction success — resets the thread's failure counter.
fn record_compact_success(thread_id: &str) {
    reset_compact_failures(thread_id);
}

/// Most output tokens the summary call may use, thinking included.
///
/// `max_tokens` caps the whole reply, and a reasoning model spends part of it
/// thinking before it writes the summary. A fixed 4096 let Flint think for
/// 4,087 tokens and return nothing; at 16,384 it still ran out on three of
/// eleven summary calls (16,339 reasoning tokens before a word of summary),
/// and each miss cost a retry of several minutes. Flint's card asks for a
/// 32K output budget on hard problems, so that is the first cap when the
/// window has the room.
const COMPACT_MAX_OUTPUT_TOKENS: usize = 32_768;

/// Smallest output cap worth sending, however full the window is.
const COMPACT_MIN_OUTPUT_TOKENS: usize = 1_024;

/// Least room the conversation-shaped summary request must leave for the
/// reply, thinking included; with less it goes as text. Measured on
/// Flash-Next (2026-12-03): summaries took 2.5-4.6K tokens, and with
/// 1.2-2.5K of room every conversation attempt was cut off, 40-70 s each
/// before the text fallback. At the 85% trigger a window of about 55K or
/// more still leaves this much.
const COMPACT_MIN_CONVERSATION_ROOM: usize = 8_192;

/// Stored in place of a summary the model could not produce, so the replaced
/// messages still leave the context. Same fallback as Codex.
const NO_SUMMARY_MARKER: &str = "(no summary available)";

/// Heading on a stored compaction summary.
const SUMMARY_HEADING: &str = "[Compacted conversation summary]";

/// Heading on the user's own words, carried past a compaction verbatim.
const CARRIED_HEADING: &str = "Carried over from the earlier conversation:";

/// Most text carried from the messages a compaction replaces. A compaction has
/// to shrink the context, so this stays well under a small window.
const MAX_CARRIED_CHARS: usize = 4_000;

/// Maximum number of head-truncation retries when history is too large.
const MAX_TRUNCATION_RETRIES: usize = 3;

/// Characters of a tool result the summarizer sees. User and assistant
/// messages, and an earlier summary, it sees whole.
const MAX_SUMMARIZED_TOOL_RESULT_CHARS: usize = 2000;

/// Characters of a message's tool calls the summarizer sees.
const MAX_SUMMARIZED_TOOL_CALL_CHARS: usize = 500;

/// A reply shorter than this can't describe a conversation. Storing it would
/// lose the task the way an empty summary would, so it counts as none.
const MIN_SUMMARY_CHARS: usize = 8;

/// Fraction of messages to drop on each truncation attempt.
const TRUNCATION_DROP_FRACTION: f64 = 0.2;

/// Result of a successful compaction.
#[derive(Debug)]
pub struct CompactResult {
    /// Number of messages deleted from the database.
    pub deleted: usize,
    /// Estimated tokens in the summary.
    pub summary_tokens: usize,
    /// The model returned no summary, so the messages were replaced by a
    /// "(no summary available)" marker and their content is gone from context.
    pub no_summary: bool,
    /// Of the messages deleted, the oldest that didn't fit in the request for
    /// the summary, which doesn't cover them.
    pub uncovered: usize,
    /// The model calls this compaction made.
    pub usage: crate::engine::UsageTotals,
}

/// Why compaction was skipped (not an error, just a precondition).
#[derive(Debug)]
pub enum CompactSkip {
    /// Thread has unresolved tool calls — can't compact safely.
    PendingToolCalls,
    /// Thread is too short to compact (contains N messages).
    TooShort(usize),
    /// History is too large for the current model to summarize without data loss.
    /// The user should switch to a model with a larger context window or start a new thread.
    HistoryTooLarge,
}

impl CompactSkip {
    /// Stable name for this reason, as it appears on the wire.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::PendingToolCalls => "pending_tool_calls",
            Self::TooShort(_) => "too_short",
            Self::HistoryTooLarge => "history_too_large",
        }
    }
}

/// The request the main loop would send next: its messages, system prompt
/// first, and the tools it offers. A summary sent as this request plus the
/// instruction reuses the conversation's prompt cache.
#[derive(Clone, Copy)]
pub struct ConversationRequest<'a> {
    /// The messages as the main loop sends them, system message first.
    pub messages: &'a [ChatMessage],
    /// The tools it offers.
    pub tool_defs: &'a [crate::providers::ToolDefinition],
}

/// Attempt to compact a thread.
///
/// Returns `Ok(Ok(result))` on success, `Ok(Err(skip))` if a
/// precondition prevented compaction, or `Err(e)` on failure.
pub async fn compact_thread(
    db: &Database,
    thread_id: &str,
    max_context_tokens: usize,
    model_settings: &crate::config::ModelSettings,
    provider: &Arc<RwLock<Box<dyn LlmProvider>>>,
) -> Result<std::result::Result<CompactResult, CompactSkip>> {
    let prov = provider.read().await;
    compact_thread_with_provider(
        db,
        thread_id,
        max_context_tokens,
        model_settings,
        &**prov,
        None,
    )
    .await
}

/// Core compaction logic — accepts `&dyn LlmProvider` directly.
///
/// Keeps the newest 30% of the history, by size, verbatim and summarizes the
/// rest. The user's own messages from that part are carried past
/// the summary word for word, so a poor summary can't lose or rewrite the task.
///
/// With `request`, the conversation as the main loop would send it, the
/// summary is asked for after it ([`ConversationRequest`]); without one, or
/// when it leaves too little room for the reply, the part being summarized
/// is sent as text.
///
/// Used by the inference loop for pre-flight compaction (where we already
/// have a `&dyn LlmProvider` and don't need the Arc<RwLock<>> wrapper).
///
/// Stop it by dropping the future, as Codex stops a compaction's sampling
/// on the turn's cancellation: the model call's connection closes, and
/// nothing is stored until the summary is complete, in one transaction, so
/// a compaction dropped part-way leaves the history as it was.
pub async fn compact_thread_with_provider(
    db: &Database,
    thread_id: &str,
    max_context_tokens: usize,
    model_settings: &crate::config::ModelSettings,
    provider: &dyn LlmProvider,
    request: Option<ConversationRequest<'_>>,
) -> Result<std::result::Result<CompactResult, CompactSkip>> {
    let (history, preserve_count) = match compaction_range(db, thread_id).await? {
        Ok(range) => range,
        Err(skip) => return Ok(Err(skip)),
    };
    let compact_count = history.len() - preserve_count;

    let to_compact = &history[..compact_count];
    let conversation_chars = build_conversation_text(to_compact).len();

    tracing::info!(
        "Compacting {compact_count}/{} messages (preserving {preserve_count})",
        history.len(),
    );

    // The conversation as the main loop sends it, with the instruction
    // after it, when that leaves the reply [`COMPACT_MIN_CONVERSATION_ROOM`].
    // Auto-compaction starts at 85% of the window, so that room is often
    // less than the text shape keeps ([`reply_reserve`]); a summary cut off
    // there goes as text.
    let instruction = format!(
        "{}{}",
        summary_instruction(),
        kept_note(&history[compact_count..])
    );
    let as_conversation = request.and_then(|request| {
        let mut messages = request.messages.to_vec();
        messages.push(ChatMessage::text("user", &instruction));
        let prompt_tokens = crate::inference_helpers::estimate_tokens(&messages)
            + crate::inference_helpers::estimate_tool_defs(request.tool_defs);
        let room = max_context_tokens.saturating_sub(prompt_tokens);
        (room >= COMPACT_MIN_CONVERSATION_ROOM).then_some((messages, request.tool_defs, room))
    });
    let request = match as_conversation {
        Some((messages, tool_defs, room)) => SummaryRequest::new(
            "conversation",
            (
                messages,
                tool_defs,
                room,
                instruction.len(),
                LeftOut::default(),
            ),
        ),
        None => match text_request(to_compact, max_context_tokens, conversation_chars) {
            Some(text) => SummaryRequest::new("text", text),
            None => return Ok(Err(CompactSkip::HistoryTooLarge)),
        },
    };
    let summarized = match summarize_with_retries(
        provider,
        model_settings,
        request,
        to_compact,
        max_context_tokens,
        conversation_chars,
    )
    .await?
    {
        Ok(summarized) => summarized,
        Err(skip) => return Ok(Err(skip)),
    };
    finish_compaction(
        db,
        thread_id,
        &history,
        preserve_count,
        conversation_chars,
        summarized,
    )
    .await
}

/// Store the summary in place of the compacted rows and log the outcome.
async fn finish_compaction(
    db: &Database,
    thread_id: &str,
    history: &[koda_state::db::Message],
    preserve_count: usize,
    conversation_chars: usize,
    summarized: Summarized,
) -> Result<std::result::Result<CompactResult, CompactSkip>> {
    let compact_count = history.len() - preserve_count;
    let to_compact = &history[..compact_count];
    let Summarized {
        summary,
        branch,
        reply_chars,
        stop_reason,
        attempts,
        usage,
        context_tokens,
        shape,
        prompt_chars,
        left_out,
    } = summarized;
    let LeftOut {
        truncated,
        uncovered,
    } = left_out;

    let no_summary = summary.is_none();
    let summary = match summary {
        Some(summary) => with_user_messages(summary, &history[..compact_count]),
        None => {
            tracing::warn!(
                "Compact summary is empty or too short; replacing {compact_count} messages \
                 with a \"{NO_SUMMARY_MARKER}\" marker"
            );
            no_summary_text(&history[..compact_count])
        }
    };
    let deleted = replace_with_summary(
        db,
        thread_id,
        &summary,
        history[compact_count].id,
        Some(&usage),
    )
    .await?;

    if no_summary {
        // The history is smaller, but the model is still not summarizing.
        record_compact_failure(thread_id);
    } else {
        record_compact_success(thread_id);
    }

    tracing::info!(
        branch,
        rows_summarized = compact_count,
        rows_kept = preserve_count,
        rows_archived = deleted,
        conversation_chars,
        shape,
        prompt_chars,
        truncated,
        rows_uncovered = uncovered,
        // The conversation goes whole; only the text is clipped.
        clipped_chars = if truncated || shape == "text" {
            clipped_chars(to_compact)
        } else {
            0
        },
        attempts,
        reply_chars,
        stop_reason = %stop_reason,
        summary_chars = summary.len(),
        consecutive_failures = consecutive_failures(thread_id),
        "compaction"
    );

    Ok(Ok(CompactResult {
        deleted,
        summary_tokens: summary.len() / 4,
        no_summary,
        // The marker for no summary says that all of them are gone.
        uncovered: if no_summary { 0 } else { uncovered },
        usage: crate::engine::UsageTotals {
            api_calls: i64::from(attempts),
            context_tokens,
            ..(&usage).into()
        },
    }))
}

/// What one compaction's summary request looks like right now: the shape it
/// is sent in, the room the reply has and the cap it asks for.
struct SummaryRequest<'a> {
    shape: &'static str,
    messages: Vec<ChatMessage>,
    tool_defs: &'a [crate::providers::ToolDefinition],
    prompt_chars: usize,
    left_out: LeftOut,
    /// A reply cut off before the summary is complete gets one retry with
    /// twice the room, as long as the window has it. The Claude API's
    /// compaction guidance is the same: a `max_tokens` stop means the summary
    /// was cut off, resend with a larger cap.
    retry_cap: usize,
    cap: usize,
}

impl<'a> SummaryRequest<'a> {
    fn new(
        shape: &'static str,
        (messages, tool_defs, room, prompt_chars, left_out): TextRequest<'a>,
    ) -> Self {
        let first_cap = room.min(COMPACT_MAX_OUTPUT_TOKENS);
        Self {
            shape,
            messages,
            tool_defs,
            prompt_chars,
            left_out,
            retry_cap: room.min(first_cap * 2),
            cap: first_cap,
        }
    }

    fn is_conversation(&self) -> bool {
        self.shape == "conversation"
    }
}

/// The outcome of the summary requests, before it is stored.
struct Summarized {
    summary: Option<String>,
    branch: &'static str,
    reply_chars: usize,
    stop_reason: String,
    attempts: u32,
    usage: crate::providers::TokenUsage,
    context_tokens: i64,
    shape: &'static str,
    prompt_chars: usize,
    left_out: LeftOut,
}

/// Ask for the summary, falling back from the conversation to the text and
/// retrying a cut-off reply with a larger cap.
async fn summarize_with_retries(
    provider: &dyn LlmProvider,
    model_settings: &ModelSettings,
    mut request: SummaryRequest<'_>,
    to_compact: &[koda_state::db::Message],
    max_context_tokens: usize,
    conversation_chars: usize,
) -> Result<std::result::Result<Summarized, CompactSkip>> {
    let mut attempts = 0u32;
    let mut usage = crate::providers::TokenUsage::default();
    let mut context_tokens = 0;
    let (summary, reply) = loop {
        attempts += 1;
        let Some(response) = call_summary_model(
            provider,
            model_settings,
            &request,
            &mut usage,
            &mut context_tokens,
        )
        .await?
        else {
            // The estimate let through a conversation the server finds too
            // long. Codex drops its oldest item and resends; Koda's text shape
            // already drops the oldest messages until the text fits, and keeps
            // each tool call with its result, so it goes to that instead of
            // cutting the conversation itself.
            let Some(text) = text_request(to_compact, max_context_tokens, conversation_chars)
            else {
                return Ok(Err(CompactSkip::HistoryTooLarge));
            };
            request = SummaryRequest::new("text", text);
            continue;
        };
        // Declined by the provider's safety checks: what came back stops
        // anywhere, so none of it may stand for the history, which stays.
        if let Some(reason) =
            crate::inference_helpers::refusal_reason(&model_settings.model, &response.usage)
        {
            anyhow::bail!(
                "{reason} It asked for the conversation's summary: use another model, \
                 or start a new thread."
            );
        }
        let content = response.content.as_deref().unwrap_or("");
        tracing::debug!(attempt = attempts, "Compaction reply:\n{content}");
        let (summary, branch, cut_off) = interpret_reply(content, &response);
        let stop_reason = response.usage.stop_reason.clone();
        let reply = |branch| (branch, content.len(), stop_reason);
        if !cut_off && !summary.is_empty() {
            break (Some(summary), reply(branch));
        }
        let cap = request.cap;
        // Cut off with no more room in the conversation's window: the
        // text shape keeps a quarter of the window for the reply.
        if cut_off
            && request.retry_cap <= cap
            && request.is_conversation()
            && let Some(text) = text_request(to_compact, max_context_tokens, conversation_chars)
            && text.2 > cap
        {
            tracing::warn!(
                "Compact summary was cut off at the {cap}-token cap, all the room the \
                 conversation left; summarizing the older history as text instead"
            );
            request = SummaryRequest::new("text", text);
            continue;
        }
        if cut_off && request.retry_cap > cap {
            tracing::warn!(
                "Compact summary was cut off at the {cap}-token cap ({} chars of text, \
                 reasoning used the rest); retrying with {}",
                content.len(),
                request.retry_cap
            );
            request.cap = request.retry_cap;
            continue;
        }
        // Whatever left the conversation's reply without a summary (a tool
        // call in its place, an empty or too-short answer, a cut-off one
        // with no room to ask again), the text is a different request with
        // no tools to call: it gets one try before the marker.
        if summary.is_empty()
            && request.is_conversation()
            && let Some(text) = text_request(to_compact, max_context_tokens, conversation_chars)
        {
            tracing::warn!(
                "Compact reply to the conversation has no usable summary ({} chars, {} tool \
                 calls, stop reason {:?}); summarizing the older history as text instead",
                content.len(),
                response.tool_calls.len(),
                response.usage.stop_reason
            );
            request = SummaryRequest::new("text", text);
            continue;
        }
        if summary.is_empty() {
            tracing::warn!(
                "Compact reply has no usable summary: {} chars, stop reason {:?}",
                content.len(),
                response.usage.stop_reason
            );
            break (None, reply(no_summary_branch(cut_off, content)));
        }
        // Still cut off with no room left to retry: a partial summary beats
        // the marker, but say so.
        tracing::warn!(
            "Compact summary is still cut off at the {cap}-token cap; keeping the \
             {} chars that came back",
            summary.len()
        );
        break (Some(summary), reply("partial"));
    };
    let (branch, reply_chars, stop_reason) = reply;
    Ok(Ok(Summarized {
        summary,
        branch,
        reply_chars,
        stop_reason,
        attempts,
        usage,
        context_tokens,
        shape: request.shape,
        prompt_chars: request.prompt_chars,
        left_out: request.left_out,
    }))
}

/// Which branch a reply with no usable summary goes under.
fn no_summary_branch(cut_off: bool, content: &str) -> &'static str {
    match (cut_off, content.trim().is_empty()) {
        (true, _) => "cut_off",
        (false, true) => "empty",
        (false, false) => "too_short",
    }
}

/// The summary a reply holds (empty when it has none), which branch it came
/// from, and whether the reply was cut off.
fn interpret_reply(
    content: &str,
    response: &crate::providers::LlmResponse,
) -> (String, &'static str, bool) {
    let (mut summary, mut complete) = summary_from_reply(content);
    let mut branch = if content.contains("<summary>") {
        "summary"
    } else {
        "untagged"
    };
    // A reply that called a tool instead of writing <summary> holds a
    // preamble to the call ("Let me read the file first"), not a summary.
    let called_a_tool = !response.tool_calls.is_empty() && branch == "untagged";
    if called_a_tool {
        summary.clear();
        branch = "tool_call";
    }
    // A finished reply that never opened <summary> still holds what the
    // model worked out: Gemini sent 6-9K of analysis like this. It beats
    // the marker.
    if summary.is_empty() && response.usage.stop_reason != "max_tokens" && !called_a_tool {
        tracing::warn!(
            "Compact reply has no usable <summary> block; keeping its {} chars of text",
            content.len()
        );
        summary = analysis_text(content);
        complete = true;
        branch = "analysis";
    }
    if summary.chars().count() < MIN_SUMMARY_CHARS {
        summary.clear();
    }
    // More room to write doesn't help a reply that called a tool.
    let cut_off = !called_a_tool && (response.usage.stop_reason == "max_tokens" || !complete);
    (summary, branch, cut_off)
}

/// Retries of a summary call after the first try, as many as a turn's own call
/// has by default (`request_max_retries`).
const SUMMARY_RETRIES: u32 = 4;
/// The longest wait before one. Nothing on screen tells of it, so a provider
/// that asks for more has the compaction fail, which does.
const LONGEST_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// [`ask_for_summary`], tried again after a rate limit, an overload or a
/// network failure, as every other call is.
async fn call_summary_model(
    provider: &dyn LlmProvider,
    model_settings: &ModelSettings,
    request: &SummaryRequest<'_>,
    usage: &mut crate::providers::TokenUsage,
    context_tokens: &mut i64,
) -> Result<Option<crate::providers::LlmResponse>> {
    let mut attempt = 0;
    loop {
        let answer =
            ask_for_summary(provider, model_settings, request, usage, context_tokens).await;
        let error = match answer {
            Err(e)
                if attempt < SUMMARY_RETRIES
                    && (crate::providers::error::ProviderError::kind_of(&e).is_retryable()
                        || crate::inference_helpers::broke_off(&e)) =>
            {
                e
            }
            answer => return answer,
        };
        let delay = crate::inference::retry_delay(&error, attempt);
        let Some(delay) = delay.filter(|delay| *delay <= LONGEST_WAIT) else {
            return Err(error);
        };
        attempt += 1;
        tracing::warn!("The summary call failed, try {attempt}, again in {delay:?}: {error:#}");
        // A stop drops the whole compaction, this wait included.
        tokio::time::sleep(delay).await;
    }
}

/// One model call for the summary, with its usage added to the totals.
/// `None` when the conversation overflowed the window.
async fn ask_for_summary(
    provider: &dyn LlmProvider,
    model_settings: &ModelSettings,
    request: &SummaryRequest<'_>,
    usage: &mut crate::providers::TokenUsage,
    context_tokens: &mut i64,
) -> Result<Option<crate::providers::LlmResponse>> {
    // With the thread's settings but the cap, as Codex's: a sampling setting
    // the loop doesn't send could be refused (current Claude models and
    // OpenAI's reasoning models take no temperature).
    let compact_settings = ModelSettings {
        max_tokens: Some(request.cap as u32),
        // The conversation keeps its tools so it reads as the turn's own
        // request, but its reply may not call one: a summary answered
        // with a tool call (Qwen through LM Studio does) has no summary.
        // Where barring them would itself lose the cache (Anthropic's
        // messages cache keys on `tool_choice`; LM Studio and oMLX then
        // leave the tools out of the prompt), the instruction alone asks.
        // A call is never run, and a reply with no summary goes as text
        // below.
        no_tool_calls: request.is_conversation() && provider.no_tool_calls_keeps_cache().await,
        ..model_settings.clone()
    };
    let call_started = std::time::Instant::now();
    // The conversation goes through the call the main loop makes, so
    // the request is built the same way: on Anthropic `chat` leaves out
    // the earlier thinking blocks that `chat_stream` replays, and the
    // request would part from the cached one at the first of them.
    let response = if request.is_conversation() {
        // No cancel of its own: the caller stops a compaction by
        // dropping it (`finish_unless_cancelled` on the turn's), which
        // drops this stream and so closes its connection.
        let reply = match crate::inference_helpers::read_whole_reply(
            provider.chat_stream(&request.messages, request.tool_defs, &compact_settings),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        {
            Ok(reply) => reply.unwrap_or_default(),
            Err(e)
                if crate::providers::error::ProviderError::kind_of(&e)
                    == crate::providers::error::ProviderErrorKind::ContextOverflow =>
            {
                tracing::warn!(
                    "The summary request overflowed the window; summarizing the older \
                     history as text instead: {e:#}"
                );
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        crate::providers::LlmResponse {
            content: Some(reply.text),
            tool_calls: reply.tool_calls,
            reasoning: None,
            usage: reply.usage,
        }
    } else {
        provider
            .chat(&request.messages, request.tool_defs, &compact_settings)
            .await?
    };
    usage.prompt_tokens += response.usage.prompt_tokens;
    usage.completion_tokens += response.usage.completion_tokens;
    usage.cache_read_tokens += response.usage.cache_read_tokens;
    usage.cache_creation_tokens += response.usage.cache_creation_tokens;
    usage.thinking_tokens += response.usage.thinking_tokens;
    *context_tokens += provider.context_tokens(&response.usage);
    crate::inference_helpers::ModelCall {
        purpose: "compaction",
        system_hash: None,
        tools_hash: None,
        provider: provider.provider_name(),
        model: &model_settings.model,
        effort: crate::model_effort::sent(
            provider.provider_name(),
            &compact_settings.model,
            compact_settings.reasoning_effort.as_deref(),
        ),
        messages: request.messages.len(),
        estimated_tokens: crate::inference_helpers::estimate_tokens(&request.messages),
        context_tokens: provider.context_tokens(&response.usage),
        first_chunk: None,
        elapsed: call_started.elapsed(),
        usage: &response.usage,
        tool_calls: response.tool_calls.len(),
        text_chars: response.content.as_deref().map_or(0, str::len),
    }
    .log();
    Ok(Some(response))
}

/// Drop the compactable messages for a marker, with no model call.
///
/// The last resort when summarizing keeps failing and the context is already
/// past the window: sending it as-is would only have the server trim the
/// prompt where the model can't see what went missing.
pub async fn compact_without_summary(
    db: &Database,
    thread_id: &str,
) -> Result<std::result::Result<CompactResult, CompactSkip>> {
    let (history, preserve_count) = match compaction_range(db, thread_id).await? {
        Ok(range) => range,
        Err(skip) => return Ok(Err(skip)),
    };
    tracing::warn!(
        "Dropping {} messages without a summary to fit the window",
        history.len() - preserve_count
    );
    let compact_count = history.len() - preserve_count;
    let text = no_summary_text(&history[..compact_count]);
    let deleted =
        replace_with_summary(db, thread_id, &text, history[compact_count].id, None).await?;
    tracing::info!(
        branch = "dropped",
        rows_summarized = compact_count,
        rows_kept = preserve_count,
        rows_archived = deleted,
        summary_chars = text.len(),
        consecutive_failures = consecutive_failures(thread_id),
        "compaction"
    );
    Ok(Ok(CompactResult {
        deleted,
        summary_tokens: text.len() / 4,
        no_summary: true,
        uncovered: 0,
        usage: crate::engine::UsageTotals::default(),
    }))
}

/// The marker, plus what the model can't work without: the user's messages and
/// any earlier summary from the part being replaced (#1452).
fn no_summary_text(replaced: &[koda_state::db::Message]) -> String {
    let carried = carried_text(replaced, true);
    if carried.is_empty() {
        return NO_SUMMARY_MARKER.to_string();
    }
    format!("{NO_SUMMARY_MARKER}\n\n{CARRIED_HEADING}\n\n{carried}")
}

/// A model's summary, plus the user's own words from the part being replaced.
fn with_user_messages(summary: String, replaced: &[koda_state::db::Message]) -> String {
    let carried = carried_text(replaced, false);
    if carried.is_empty() {
        return summary;
    }
    format!("{summary}\n\n{CARRIED_HEADING}\n\n{carried}")
}

/// What to keep word for word from `replaced`: its user messages, and from an
/// earlier summary either all of it or only what that summary already carried.
///
/// Newest first until [`MAX_CARRIED_CHARS`] runs out, the same order Codex
/// keeps user messages through compaction, then back in conversation order.
fn carried_text(replaced: &[koda_state::db::Message], whole_summaries: bool) -> String {
    let mut budget = MAX_CARRIED_CHARS;
    let mut carried = Vec::new();
    for msg in replaced.iter().rev() {
        let Some(text) = msg.content.as_deref().map(str::trim) else {
            continue;
        };
        let text = match msg.role {
            Role::User if msg.tool_call_id.is_none() => Some(text),
            Role::System if text.starts_with(SUMMARY_HEADING) && whole_summaries => {
                // An earlier marker carries its text forward; don't nest the marker.
                let prefixes = [SUMMARY_HEADING, NO_SUMMARY_MARKER, CARRIED_HEADING];
                Some(prefixes.iter().fold(text, |text, prefix| {
                    text.strip_prefix(prefix).unwrap_or(text).trim()
                }))
            }
            Role::System if text.starts_with(SUMMARY_HEADING) => text
                .rsplit_once(CARRIED_HEADING)
                .map(|(_, carried)| carried.trim()),
            _ => None,
        };
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            continue;
        };
        if budget == 0 {
            break;
        }
        let end = text
            .char_indices()
            .map(|(i, c)| i + c.len_utf8())
            .take_while(|end| *end <= budget)
            .last()
            .unwrap_or(0);
        budget -= end;
        #[expect(
            clippy::string_slice,
            reason = "end is 0 or the end of a char_indices entry, so it is a char boundary"
        )]
        carried.push(&text[..end]);
    }
    carried.reverse();
    carried.join("\n\n")
}

/// Load the history and decide how many trailing messages stay verbatim.
async fn compaction_range(
    db: &Database,
    thread_id: &str,
) -> Result<std::result::Result<(Vec<koda_state::db::Message>, usize), CompactSkip>> {
    if db.has_pending_tool_calls(thread_id).await.unwrap_or(false) {
        return Ok(Err(CompactSkip::PendingToolCalls));
    }

    let mut history = db.load_context(thread_id).await?;

    if history.len() < 4 {
        return Ok(Err(CompactSkip::TooShort(history.len())));
    }

    // A summary's row comes after the tail it was stored with, but it covers
    // what came before that tail, and the model reads it first. Compact in
    // that order, or the next summary is written without the first one and
    // the user's request.
    history.sort_by_key(|msg| msg.role != Role::System);
    let summaries = history.partition_point(|msg| msg.role == Role::System);

    let preserve_count = preserve_count(&history);
    if history.len() <= preserve_count {
        return Ok(Err(CompactSkip::TooShort(history.len())));
    }
    // Replacing a summary with itself would free nothing, so take a real row.
    let split = (history.len() - preserve_count)
        .max(summaries + 1)
        .min(history.len());
    let split = tail_start(&history, split);
    if split == 0 {
        return Ok(Err(CompactSkip::TooShort(history.len())));
    }
    let preserve_count = history.len() - split;
    Ok(Ok((history, preserve_count)))
}

async fn replace_with_summary(
    db: &Database,
    thread_id: &str,
    summary: &str,
    keep_from_id: i64,
    usage: Option<&crate::providers::TokenUsage>,
) -> Result<usize> {
    let compact_message = format!("{SUMMARY_HEADING}\n\n{summary}");
    // Debug only: this is conversation text, which the default logs leave out.
    tracing::debug!("Stored compaction summary:\n{summary}");
    let replaced = db
        .compact_thread_before(
            thread_id,
            &compact_message,
            keep_from_id,
            usage.map(crate::inference_helpers::stored_usage).as_ref(),
        )
        .await?;
    // The history starts over, so the instruction files may open it as they
    // are now: the provider reads it from the start whatever it says.
    crate::context_notes::forget_window(db, thread_id).await;
    Ok(replaced)
}

/// Move a split off any tool result, so a call and its results stay together.
///
/// A result cut off from its call is dropped at load, which would leave it in
/// neither the summary nor the tail. The batch goes to the summary, unless it
/// runs to the end of the history: then it stays, whole.
fn tail_start(history: &[koda_state::db::Message], split: usize) -> usize {
    let is_result = |i: &usize| history[*i].role == Role::Tool;
    match (split..history.len()).find(|i| !is_result(i)) {
        Some(start) => start,
        None => (0..split).rev().find(|i| !is_result(i)).unwrap_or(0),
    }
}

/// How many of the newest messages stay verbatim: enough for [`TAIL_SHARE`] of
/// the history by size, and at least [`COMPACT_PRESERVE_COUNT`].
///
/// By size and not by row, because rows vary by orders of magnitude: a count
/// keeps a few huge tool results and frees almost nothing, or keeps nothing.
fn preserve_count(history: &[koda_state::db::Message]) -> usize {
    let size = |msg: &koda_state::db::Message| {
        msg.content.as_deref().map_or(0, str::len) + msg.tool_calls.as_deref().map_or(0, str::len)
    };
    let total: usize = history.iter().map(size).sum();
    let budget = (total as f64 * TAIL_SHARE) as usize;
    let mut kept = 0;
    let rows = history
        .iter()
        .rev()
        .take_while(|msg| {
            kept += size(msg);
            kept <= budget
        })
        .count();
    rows.max(COMPACT_PRESERVE_COUNT).min(history.len())
}

/// What the conversation-shaped summary request adds to the instruction:
/// which of the messages it sees stay as they are after it, so the summary
/// needn't repeat them. On a local model, writing the summary is most of
/// what compaction costs. (The text shape sends only the older messages.)
fn kept_note(kept: &[koda_state::db::Message]) -> String {
    let Some(first) = kept.first() else {
        return String::new();
    };
    let words: Vec<&str> = first
        .content
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .take(12)
        .collect();
    let from = if words.is_empty() {
        String::new()
    } else {
        format!(", from the one that begins \"{}\",", words.join(" "))
    };
    let (which, stay, them) = match kept.len() {
        1 => ("last message".to_string(), "stays", "it"),
        n => (format!("last {n} messages"), "stay", "them"),
    };
    format!(
        "\n\nThe {which} of the conversation{from} {stay} in it word for word after your \
         summary. Summarize what comes before in full; mention {them} only as far as the \
         summary needs to make sense."
    )
}

/// The text shape of the summary request ([`text_request`]): its messages,
/// no tools, the room for the reply, the prompt's length and what was left out.
type TextRequest<'a> = (
    Vec<ChatMessage>,
    &'a [crate::providers::ToolDefinition],
    usize,
    usize,
    LeftOut,
);

/// What the request for a summary doesn't have of the messages it is about.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LeftOut {
    /// Something was cut or dropped.
    truncated: bool,
    /// The oldest messages, this many, are missing altogether.
    uncovered: usize,
}

/// What the summary's reply keeps of the window, thinking included: a
/// quarter of it, 4K to 32K.
fn reply_reserve(max_context_tokens: usize) -> usize {
    (max_context_tokens / 4).clamp(4096, COMPACT_MAX_OUTPUT_TOKENS)
}

/// The text shape of the summary request: the older history as one block
/// of text, its oldest messages dropped until it fits beside the reply's
/// [`reply_reserve`]. The messages, no tools, the room for the reply, the
/// prompt's length and what was left out; `None` when even the
/// newest of them doesn't fit.
fn text_request<'a>(
    to_compact: &[koda_state::db::Message],
    max_context_tokens: usize,
    conversation_chars: usize,
) -> Option<TextRequest<'a>> {
    let conversation_text = build_conversation_text(to_compact);
    let text_tokens = (conversation_text.len() as f64 / crate::inference_helpers::CHARS_PER_TOKEN)
        as usize
        + crate::inference_helpers::SYSTEM_PROMPT_OVERHEAD;
    let available = max_context_tokens.saturating_sub(reply_reserve(max_context_tokens));
    // If history fits, use it as-is. Otherwise, progressively truncate the
    // oldest messages until it fits.
    let (final_text, uncovered) = if text_tokens <= available {
        (conversation_text, 0)
    } else {
        truncate_until_fits(to_compact, available)?
    };
    let truncated = final_text.len() < conversation_chars;
    let summary_prompt = build_summary_prompt(&final_text);
    let prompt_tokens = (summary_prompt.len() as f64 / crate::inference_helpers::CHARS_PER_TOKEN)
        as usize
        + crate::inference_helpers::SYSTEM_PROMPT_OVERHEAD;
    // What the window has left for the reply: thinking plus the summary.
    let room = max_context_tokens
        .saturating_sub(prompt_tokens)
        .max(COMPACT_MIN_OUTPUT_TOKENS);
    // Debug only, like the stored summary: this is conversation text.
    tracing::debug!("Compaction prompt:\n{summary_prompt}");
    let len = summary_prompt.len();
    Some((
        vec![ChatMessage::text("user", &summary_prompt)],
        &[],
        room,
        len,
        LeftOut {
            truncated,
            uncovered,
        },
    ))
}

/// The summary prompt with `conversation_text`, the older history as text,
/// after it: for a summary sent without the conversation's own request.
fn build_summary_prompt(conversation_text: &str) -> String {
    format!("{}\n---\n\n{conversation_text}", summary_instruction())
}

/// The 9-section summary instruction, sent after the conversation or before
/// it as text.
///
/// Adapted from CC's compaction prompt. Uses an `<analysis>` scratchpad block
/// (stripped before storing) that demonstrably improves summary quality.
fn summary_instruction() -> String {
    String::from(
        "CRITICAL: Respond with TEXT ONLY. Do NOT call any tools.\n\
         Tool calls will be REJECTED and will waste your only turn.\n\
         Your entire response must be plain text: an <analysis> block followed by a <summary> block.\n\
         \n\
         Your task is to create a detailed summary of the conversation so far, paying close \n\
         attention to the user's explicit requests and your previous actions.\n\
         This summary should be thorough in capturing technical details, code patterns, and \n\
         architectural decisions that would be essential for continuing development work \n\
         without losing context.\n\
         \n\
         Before providing your final summary, wrap your analysis in <analysis> tags to \n\
         organize your thoughts and ensure you've covered all necessary points. In your analysis:\n\
         \n\
         1. Chronologically analyze each message. For each section thoroughly identify:\n\
            - The user's explicit requests and intents\n\
            - Your approach to addressing them\n\
            - Key decisions, technical concepts and code patterns\n\
            - Specific details: file names, code snippets, function signatures, file edits\n\
            - Errors encountered and how they were fixed\n\
            - Specific user feedback, especially corrections\n\
         2. Double-check for technical accuracy and completeness.\n\
         \n\
         Your summary should include these sections:\n\
         \n\
         1. **Primary Request and Intent**: Capture ALL of the user's explicit requests in detail.\n\
         2. **Key Technical Concepts**: List all important technologies and frameworks discussed.\n\
         3. **Files and Code Sections**: Enumerate specific files examined, modified, or created. \n\
            Include code snippets where applicable and a summary of why each file matters.\n\
            **Be exhaustive about file paths** — once compaction runs, the only record of\n\
            files touched in the compacted range is this summary, so missing a path means\n\
            losing it for the rest of the thread. Group as: created / modified / deleted.\n\
         4. **Errors and Fixes**: List all errors and how they were resolved. Note user feedback.\n\
         5. **Problem Solving**: Document problems solved and ongoing troubleshooting.\n\
         6. **User Feedback**: Corrections and changes of intent. The user's own messages \n\
            are kept word for word beside this summary, so don't copy them out.\n\
         7. **Pending Tasks**: Outline anything unfinished or deferred.\n\
            **Preserve every outstanding TodoWrite item verbatim** with its current status\n\
            (pending / in_progress). Compaction is the only mechanism that defends plan\n\
            continuity across context-window pressure — the system prompt does NOT\n\
            re-inject the todo list, so anything dropped here is gone.\n\
         8. **Current Work**: Describe precisely what was being worked on immediately before \n\
            this summary. Include file names and code snippets.\n\
         9. **Optional Next Step**: Only if directly in line with the user's most recent \n\
            explicit request. Include direct quotes from the conversation to prevent drift.\n\
         \n\
         This summary hands the work over; it does not change the task. Add no instruction \n\
         or restriction the user did not give: reading code first does not mean edits are \n\
         off the table. If the conversation opens with an earlier summary, carry its \n\
         Primary Request into yours; what it carries over is kept for you.\n\
         \n\
         Format your response as:\n\
         \n\
         <analysis>\n\
         [Your thought process ensuring all points are covered]\n\
         </analysis>\n\
         \n\
         <summary>\n\
         1. Primary Request and Intent:\n\
            [Detailed description]\n\
         ...\n\
         </summary>\n\
         \n\
         REMINDER: Do NOT call any tools. Respond with plain text only.\n",
    )
}

/// The summary text in a reply, and whether the reply was complete.
///
/// The prompt asks for an `<analysis>` block followed by a `<summary>` block.
/// A reply that opens `<analysis>` and never reaches `<summary>` is the
/// model's preamble, cut off before the summary: it carries no summary at
/// all, so it comes back empty and incomplete. A `<summary>` that is never
/// closed is a summary cut off part-way: its text is kept, flagged
/// incomplete, so the caller can retry with more room and keep the partial
/// text only when it can't. Plain text with no tags, from a model that
/// ignores the format, is accepted as it is.
fn summary_from_reply(content: &str) -> (String, bool) {
    let has_analysis = content.contains("<analysis>");
    let has_summary = content.contains("<summary>");
    if has_analysis && !has_summary {
        return (String::new(), false);
    }
    if has_summary && !content.contains("</summary>") {
        // `strip_analysis_block` leaves an unclosed `<summary>` tag in place;
        // take what follows it.
        let stripped = strip_analysis_block(content);
        let text = stripped
            .split_once("<summary>")
            .map_or(stripped.as_str(), |(_, rest)| rest)
            .trim()
            .to_string();
        return (text, false);
    }
    (strip_analysis_block(content), true)
}

/// A reply's text with the summary prompt's tags removed.
fn analysis_text(content: &str) -> String {
    ["<analysis>", "</analysis>", "<summary>", "</summary>"]
        .iter()
        .fold(content.to_string(), |text, tag| text.replace(tag, ""))
        .trim()
        .to_string()
}

/// Strip the `<analysis>` scratchpad block from the summary.
///
/// The analysis block improves summary quality (model "thinks" before writing)
/// but has no informational value once the summary is written. Stripping it
/// saves tokens in the ongoing context.
///
/// # Examples
///
/// ```
/// use koda_core::compact::strip_analysis_block;
///
/// let input = "<analysis>\nthinking...\n</analysis>\n\n<summary>\nThe result.\n</summary>";
/// let result = strip_analysis_block(input);
/// assert_eq!(result, "The result.");
///
/// // Plain text without tags passes through unchanged:
/// assert_eq!(strip_analysis_block("just text"), "just text");
/// ```
pub fn strip_analysis_block(summary: &str) -> String {
    // Find the block before touching the analysis: removing that first loses
    // a summary nested inside it, or cuts at a tag it only quotes.
    #[expect(
        clippy::string_slice,
        reason = "end and start are match offsets of ASCII tags, so they are char boundaries"
    )]
    if let Some(end) = summary.rfind("</summary>")
        && let Some(start) = summary_open_tag(&summary[..end])
    {
        let text = summary[start + SUMMARY_OPEN.len()..end].trim();
        if !text.is_empty() {
            return collapse_blank_lines(text);
        }
    }

    // Remove <analysis>...</analysis> including the tags
    #[expect(
        clippy::string_slice,
        reason = "start and after are find offsets of ASCII tags, so they are char boundaries"
    )]
    let stripped = if let Some(start) = summary.find("<analysis>") {
        if let Some(end) = summary.find("</analysis>") {
            let after = end + "</analysis>".len();
            format!("{}{}", &summary[..start], &summary[after..])
        } else {
            summary.to_string()
        }
    } else {
        summary.to_string()
    };

    // Extract content from <summary> tags if present
    #[expect(
        clippy::string_slice,
        reason = "content_start and end are find offsets of ASCII tags, so they are char boundaries"
    )]
    let stripped = if let Some(start) = stripped.find("<summary>") {
        if let Some(end) = stripped.find("</summary>") {
            let content_start = start + "<summary>".len();
            stripped[content_start..end].trim().to_string()
        } else {
            stripped
        }
    } else {
        stripped
    };

    collapse_blank_lines(&stripped)
}

const SUMMARY_OPEN: &str = "<summary>";

/// Where the real summary opens, in a reply cut at its last `</summary>`.
///
/// Models quote this tag, in the analysis and inside the summary (the prompt
/// names it, and section 6 repeats the user's messages), so neither the first
/// nor the last one can be trusted. The real one follows the analysis, and
/// usually starts a line.
fn summary_open_tag(reply: &str) -> Option<usize> {
    #[expect(
        clippy::string_slice,
        reason = "at is a match_indices offset and nl a rfind offset, so both are char boundaries"
    )]
    let starts_line = |at: usize| {
        reply[..at]
            .rfind('\n')
            .is_none_or(|nl| reply[nl + 1..at].trim().is_empty())
    };
    #[expect(
        clippy::string_slice,
        reason = "from is 0 or the end of an ASCII tag found by match_indices, so it is a char boundary"
    )]
    let opens_from = |from: usize| {
        reply[from..]
            .match_indices(SUMMARY_OPEN)
            .map(move |(at, _)| from + at)
    };
    let after_analysis = reply
        .match_indices("</analysis>")
        .find(|(at, _)| starts_line(*at))
        .or(reply.rmatch_indices("</analysis>").next())
        .map_or(0, |(at, tag)| at + tag.len());

    opens_from(after_analysis)
        .find(|at| starts_line(*at))
        .or_else(|| opens_from(after_analysis).next())
        .or_else(|| opens_from(0).find(|at| starts_line(*at)))
        .or_else(|| opens_from(0).next())
}

/// Clean up extra whitespace.
fn collapse_blank_lines(stripped: &str) -> String {
    let mut result = String::new();
    let mut prev_empty = false;
    for line in stripped.lines() {
        let is_empty = line.trim().is_empty();
        if is_empty && prev_empty {
            continue;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(line);
        prev_empty = is_empty;
    }
    result.trim().to_string()
}

/// Progressively drop oldest messages until the conversation text fits
/// in the available token budget. Keeps at least `COMPACT_PRESERVE_COUNT`
/// recent messages, and any leading summary: it holds what was already
/// compacted, the user's request included, and has no other copy once this
/// compaction archives it. Returns `None` if it can't fit after max retries.
fn truncate_until_fits(
    history: &[koda_state::db::Message],
    available_tokens: usize,
) -> Option<(String, usize)> {
    let total = history.len();
    // Minimum messages to keep: the preserved tail + at least 1 to summarize
    let min_keep = COMPACT_PRESERVE_COUNT + 1;
    if total <= min_keep {
        return None;
    }

    let summaries = history.partition_point(|msg| msg.role == Role::System);
    let mut drop_count = 0usize;
    for attempt in 0..MAX_TRUNCATION_RETRIES {
        // Drop 20% of remaining summarizable messages each attempt
        let summarizable = total.saturating_sub(drop_count);
        let to_drop = (summarizable as f64 * TRUNCATION_DROP_FRACTION).ceil() as usize;
        drop_count += to_drop.max(1); // always drop at least 1

        // Never drop so many that we have fewer than min_keep
        if total.saturating_sub(drop_count) < min_keep {
            drop_count = total - min_keep;
        }

        let mut text = build_conversation_text(&history[..summaries]);
        text.push_str(&build_conversation_text(
            &history[drop_count.max(summaries)..],
        ));
        let text_tokens = (text.len() as f64 / crate::inference_helpers::CHARS_PER_TOKEN) as usize
            + crate::inference_helpers::SYSTEM_PROMPT_OVERHEAD;

        tracing::info!(
            "Truncation attempt {}: dropped {drop_count}/{total} messages, \
             ~{text_tokens} tokens (budget: {available_tokens})",
            attempt + 1,
        );

        if text_tokens <= available_tokens {
            // Earlier summaries come first and are never dropped.
            return Some((text, drop_count.saturating_sub(summaries)));
        }
    }

    None
}

/// Format conversation history into a single string for the summarizer.
///
/// A tool result is cut to 2,000 characters: it can be huge, and a preview
/// is enough to summarize it. The conversation's own words stay whole, as
/// Codex sends them: what the user asked, what the model answered, and an
/// earlier summary. A later question about an earlier answer needs the whole
/// answer in the summary, and a clipped one lost it. No total cap — the
/// capacity check in `compact_thread_with_provider` drops the oldest
/// messages until the result fits the model's context window.
fn build_conversation_text(history: &[koda_state::db::Message]) -> String {
    let mut text = String::new();
    for msg in history {
        let role = msg.role.as_str();
        if let Some(ref content) = msg.content {
            let limit = content_limit(msg);
            let truncated: String = content.chars().take(limit).collect();
            text.push_str(&format!("[{role}]: {truncated}\n\n"));
        }
        if let Some(ref tool_calls) = msg.tool_calls {
            let truncated: String = tool_calls
                .chars()
                .take(MAX_SUMMARIZED_TOOL_CALL_CHARS)
                .collect();
            text.push_str(&format!("[{role} tool_calls]: {truncated}\n\n"));
        }
    }
    text
}

/// How much of a message's content the summarizer sees.
fn content_limit(msg: &koda_state::db::Message) -> usize {
    match msg.role {
        Role::Tool => MAX_SUMMARIZED_TOOL_RESULT_CHARS,
        Role::System | Role::User | Role::Assistant => usize::MAX,
    }
}

/// Characters [`build_conversation_text`] cuts from these messages.
fn clipped_chars(history: &[koda_state::db::Message]) -> usize {
    let over = |text: &Option<String>, limit: usize| {
        let chars = text.as_deref().map_or(0, |t| t.chars().count());
        chars.saturating_sub(limit)
    };
    history
        .iter()
        .map(|msg| {
            over(&msg.content, content_limit(msg))
                + over(&msg.tool_calls, MAX_SUMMARIZED_TOOL_CALL_CHARS)
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::LlmResponse;
    use koda_state::db::Message;

    fn make_msg(role: &str, content: Option<&str>, tool_calls: Option<&str>) -> Message {
        Message {
            id: 0,
            thread_id: String::new(),
            role: role.parse().unwrap_or(Role::User),
            content: content.map(String::from),
            full_content: None,
            tool_calls: tool_calls.map(String::from),
            tool_call_id: None,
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

    #[test]
    fn test_circuit_breaker() {
        let id = "breaker-unit-test";
        reset_compact_failures(id);
        assert!(!is_compact_circuit_broken(id));

        assert!(!record_compact_failure(id)); // 1st
        assert!(!is_compact_circuit_broken(id));

        assert!(!record_compact_failure(id)); // 2nd
        assert!(!is_compact_circuit_broken(id));

        assert!(record_compact_failure(id)); // 3rd — trips
        assert!(is_compact_circuit_broken(id));

        // Reset should untrip
        reset_compact_failures(id);
        assert!(!is_compact_circuit_broken(id));
    }

    /// A tripped breaker is the thread's alone: another thread still
    /// compacts. Process-wide, one thread's failures (or a parallel test's)
    /// stopped every other thread's compaction, or a success reset theirs.
    #[test]
    fn a_tripped_breaker_stops_only_its_own_thread() {
        let (tripped, other) = ("breaker-tripped", "breaker-other");
        for _ in 0..MAX_CONSECUTIVE_FAILURES {
            record_compact_failure(tripped);
        }
        record_compact_failure(other);
        assert!(is_compact_circuit_broken(tripped));
        assert!(!is_compact_circuit_broken(other));

        record_compact_success(other);
        assert!(
            is_compact_circuit_broken(tripped),
            "another's success reset it"
        );
        reset_compact_failures(tripped);
    }

    #[test]
    fn the_note_says_which_messages_stay() {
        assert_eq!(kept_note(&[]), "");
        let kept = [
            make_msg(
                "user",
                Some("Now fix the parser in src/parse.rs please"),
                None,
            ),
            make_msg("assistant", Some("Done."), None),
        ];
        let note = kept_note(&kept);
        assert!(note.contains("The last 2 messages"), "{note}");
        assert!(
            note.contains("from the one that begins \"Now fix the parser in src/parse.rs please\""),
            "{note}"
        );
        let note = kept_note(&[make_msg("assistant", None, Some("[]"))]);
        assert!(
            note.contains("The last message of the conversation stays"),
            "{note}"
        );
    }

    #[test]
    fn test_empty_history() {
        assert_eq!(build_conversation_text(&[]), "");
    }

    #[test]
    fn test_basic_conversation() {
        let msgs = vec![
            make_msg("user", Some("hello"), None),
            make_msg("assistant", Some("hi"), None),
        ];
        let text = build_conversation_text(&msgs);
        assert!(text.contains("[user]: hello"));
        assert!(text.contains("[assistant]: hi"));
    }

    #[test]
    fn test_truncates_long_tool_results() {
        let long = "x".repeat(3000);
        let msgs = vec![make_msg("tool", Some(&long), None)];
        let text = build_conversation_text(&msgs);
        // A tool result is capped at 2000 chars
        assert!(text.len() < 2100);
    }

    #[test]
    fn the_summarizer_sees_whole_answers_and_requests() {
        // A long answer whose last point is what a later question asks
        // about: clipped at 2,000 characters, it never reached the summary.
        let answer = format!("{}3. v0.2.18, the egress proxy", "x".repeat(4_000));
        let request = format!("{}and the last instruction", "y".repeat(3_000));
        let msgs = vec![
            make_msg("user", Some(&request), None),
            make_msg("assistant", Some(&answer), None),
        ];
        let text = build_conversation_text(&msgs);
        assert!(text.contains("and the last instruction"));
        assert!(text.contains("3. v0.2.18, the egress proxy"));
        assert_eq!(clipped_chars(&msgs), 0);
    }

    #[test]
    fn clipped_chars_counts_what_the_summarizer_loses() {
        let long = "x".repeat(2_300);
        let calls = "y".repeat(600);
        let msgs = vec![
            make_msg("tool", Some(&long), None),
            make_msg("assistant", None, Some(&calls)),
            make_msg("system", Some(&long), None),
            make_msg("user", Some(&long), None),
            make_msg("tool", Some("short"), None),
        ];
        assert_eq!(clipped_chars(&msgs), 300 + 100);
    }

    #[test]
    fn test_no_total_cap() {
        // 50 messages × 500 chars each = 25K chars — no cap applied
        let content = "y".repeat(500);
        let msgs: Vec<_> = (0..50)
            .map(|_| make_msg("user", Some(&content), None))
            .collect();
        let text = build_conversation_text(&msgs);
        // All 50 messages should be included (no 20K cap)
        assert!(text.len() > 20_000);
        assert!(!text.contains("truncated"));
    }

    #[test]
    fn test_multibyte_boundary_safe() {
        // Put emoji right at the 2000-char boundary
        let mut content = "a".repeat(1999);
        content.push('\u{1f43b}'); // bear emoji (4 bytes)
        content.push_str("after");
        let msgs = vec![make_msg("tool", Some(&content), None)];
        let text = build_conversation_text(&msgs);
        // Should not panic on char boundary
        assert!(text.contains("\u{1f43b}") || !text.contains("after"));
    }

    #[test]
    fn test_tool_calls_included() {
        let msgs = vec![make_msg("assistant", None, Some("{\"name\": \"Read\"}"))];
        let text = build_conversation_text(&msgs);
        assert!(text.contains("tool_calls"));
        assert!(text.contains("Read"));
    }

    #[test]
    fn test_none_content_skipped() {
        let msgs = vec![make_msg("tool", None, None)];
        let text = build_conversation_text(&msgs);
        assert_eq!(text, "");
    }

    #[test]
    fn test_strip_analysis_block() {
        let input = "<analysis>\nthinking here\n</analysis>\n\n<summary>\n1. Primary Request:\n   Build a thing\n</summary>";
        let result = strip_analysis_block(input);
        assert!(result.contains("Primary Request"));
        assert!(!result.contains("<analysis>"));
        assert!(!result.contains("thinking here"));
        assert!(!result.contains("<summary>"));
    }

    #[test]
    fn test_strip_analysis_no_tags() {
        let input = "Just a plain summary";
        assert_eq!(strip_analysis_block(input), "Just a plain summary");
    }

    #[test]
    fn test_strip_analysis_only_summary_tags() {
        let input = "<summary>\nThe good stuff\n</summary>";
        let result = strip_analysis_block(input);
        assert_eq!(result, "The good stuff");
    }

    #[test]
    fn test_truncate_until_fits_drops_oldest() {
        // 20 messages, each ~50 chars
        let msgs: Vec<_> = (0..20)
            .map(|i| {
                make_msg(
                    "user",
                    Some(&format!("Message number {i} with some padding text here")),
                    None,
                )
            })
            .collect();

        // Budget: fits ~half the messages but not all 20
        // 20 msgs × ~50 chars / 3.5 ≈ 286 tokens + 100 overhead ≈ 386
        // Want to force truncation: set budget to ~250 tokens
        let result = truncate_until_fits(&msgs, 250);
        assert!(result.is_some(), "should succeed after truncation");
        let (text, dropped) = result.unwrap();
        // Should contain the last messages but not the first
        assert!(text.contains("Message number 19"));
        assert!(!text.contains("Message number 0"));
        // As many as it says, from the oldest on.
        assert!(!text.contains(&format!("Message number {} ", dropped - 1)));
        assert!(text.contains(&format!("Message number {dropped} ")));
    }

    #[test]
    fn test_truncate_until_fits_too_few_messages() {
        // Only COMPACT_PRESERVE_COUNT + 1 = 5 messages, can't drop any
        let msgs: Vec<_> = (0..5)
            .map(|_| make_msg("user", Some(&"x".repeat(10_000)), None))
            .collect();
        // Tiny budget that can't fit even 5 messages
        let result = truncate_until_fits(&msgs, 10);
        assert!(result.is_none());
    }

    #[test]
    fn test_truncate_until_fits_already_fits() {
        let msgs: Vec<_> = (0..10)
            .map(|i| make_msg("user", Some(&format!("Short {i}")), None))
            .collect();
        // Huge budget
        let result = truncate_until_fits(&msgs, 100_000);
        assert!(result.is_some());
        let (text, _) = result.unwrap();
        // First attempt drops 20% but still fits, so it drops
        // We just check it returns something valid
        assert!(text.contains("Short 9"));
    }

    #[test]
    fn the_tail_is_sized_by_content_not_by_row() {
        let big = "x".repeat(3_000);
        let mut msgs: Vec<_> = (0..20)
            .map(|_| make_msg("user", Some("short"), None))
            .collect();
        msgs.extend((0..7).map(|_| make_msg("user", Some(&big), None)));
        // 30% of the size is two of the seven big rows; the minimum wins.
        assert_eq!(preserve_count(&msgs), COMPACT_PRESERVE_COUNT);

        let even: Vec<_> = (0..100)
            .map(|_| make_msg("user", Some("same size"), None))
            .collect();
        assert_eq!(preserve_count(&even), 30);

        // A huge first prompt doesn't pull the whole history into the tail.
        let mut huge_first = vec![make_msg("user", Some(&big), None)];
        huge_first.extend((0..6).map(|_| make_msg("assistant", Some("short"), None)));
        assert_eq!(preserve_count(&huge_first), 6);
    }

    #[test]
    fn a_short_history_keeps_what_it_has() {
        let msgs: Vec<_> = (0..3)
            .map(|_| make_msg("user", Some("short"), None))
            .collect();
        assert_eq!(preserve_count(&msgs), 3);
    }

    // ── build_summary_prompt ────────────────────────────────────────────

    #[test]
    fn test_build_summary_prompt_embeds_conversation() {
        let text = build_summary_prompt("[user]: hello\n\n[assistant]: hi\n\n");
        assert!(
            text.contains("[user]: hello"),
            "prompt should embed the conversation text verbatim"
        );
        assert!(text.contains("[assistant]: hi"));
    }

    #[test]
    fn test_build_summary_prompt_instructs_no_tool_calls() {
        let text = build_summary_prompt("some conversation");
        assert!(
            text.contains("Do NOT call any tools"),
            "prompt must forbid tool calls"
        );
        assert!(text.contains("CRITICAL"));
    }

    #[test]
    fn test_build_summary_prompt_requests_analysis_and_summary_tags() {
        let text = build_summary_prompt("some conversation");
        assert!(
            text.contains("<analysis>"),
            "prompt should ask for <analysis> block"
        );
        assert!(
            text.contains("<summary>"),
            "prompt should ask for <summary> block"
        );
    }

    // ── build_conversation_text edge cases ────────────────────────────

    #[test]
    fn test_build_conversation_text_tool_calls_truncated_at_500() {
        let long_tc = "T".repeat(600);
        let msgs = vec![make_msg("assistant", None, Some(&long_tc))];
        let text = build_conversation_text(&msgs);
        // 500 char cap on tool_calls
        assert!(
            text.len() <= 550,
            "tool_calls should be capped at 500 chars"
        );
    }

    #[test]
    fn test_build_conversation_text_both_content_and_tool_calls() {
        let msgs = vec![make_msg(
            "assistant",
            Some("I will read the file"),
            Some("{\"name\": \"Read\"}"),
        )];
        let text = build_conversation_text(&msgs);
        assert!(text.contains("I will read the file"));
        assert!(text.contains("tool_calls"));
    }

    // ── strip_analysis_block edge cases ──────────────────────────────

    #[test]
    fn test_strip_analysis_unclosed_tag_passthrough() {
        // If <analysis> has no closing tag, leave the text alone.
        let input = "<analysis>\nthinking...\n1. Primary Request: build a thing";
        let result = strip_analysis_block(input);
        assert!(
            result.contains("thinking"),
            "unclosed analysis tag should leave text intact"
        );
    }

    #[test]
    fn test_strip_analysis_trims_extra_whitespace() {
        let input = "<analysis>\nthink\n</analysis>\n\n\n\n<summary>\nClean content\n</summary>";
        let result = strip_analysis_block(input);
        // Collapsed blank lines, no leading/trailing whitespace
        assert!(!result.starts_with('\n'));
        assert!(!result.ends_with('\n'));
        assert_eq!(result, "Clean content");
    }

    fn reply(stop_reason: &str, tool_calls: Vec<crate::providers::ToolCall>) -> LlmResponse {
        LlmResponse {
            content: None,
            tool_calls,
            reasoning: None,
            usage: crate::providers::TokenUsage {
                stop_reason: stop_reason.to_string(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn a_tagged_reply_gives_its_summary_without_the_analysis() {
        let content =
            "<analysis>thinking</analysis>\n<summary>\nThe user asked for a parser.\n</summary>";
        let (summary, branch, cut_off) = interpret_reply(content, &reply("end_turn", vec![]));
        assert_eq!(summary, "The user asked for a parser.");
        assert_eq!(branch, "summary");
        assert!(!cut_off);
    }

    #[test]
    fn a_reply_without_tags_is_taken_as_it_is() {
        let content = "The user asked for a parser and got one.";
        let (summary, branch, cut_off) = interpret_reply(content, &reply("end_turn", vec![]));
        assert_eq!(summary, content);
        assert_eq!(branch, "untagged");
        assert!(!cut_off);
    }

    /// The text beside a tool call is a preamble to the call, not a summary.
    #[test]
    fn a_reply_that_called_a_tool_holds_no_summary() {
        let call = crate::providers::ToolCall {
            id: "t1".to_string(),
            function_name: "Read".to_string(),
            arguments: "{}".to_string(),
            thought_signature: None,
        };
        let (summary, branch, cut_off) = interpret_reply(
            "Let me read the file first.",
            &reply("tool_use", vec![call]),
        );
        assert_eq!(summary, "");
        assert_eq!(branch, "tool_call");
        assert!(!cut_off);
        assert_eq!(
            no_summary_branch(cut_off, "Let me read the file first."),
            "too_short"
        );
    }

    /// A finished reply that never opened `<summary>` still holds what the
    /// model worked out; one cut off there holds only a preamble.
    #[test]
    fn analysis_alone_is_kept_only_from_a_finished_reply() {
        let content = "<analysis>The user wants a parser, and it is half written.</analysis>";

        let (summary, branch, cut_off) = interpret_reply(content, &reply("end_turn", vec![]));
        assert_eq!(summary, "The user wants a parser, and it is half written.");
        assert_eq!(branch, "analysis");
        assert!(!cut_off);

        let (summary, branch, cut_off) = interpret_reply(content, &reply("max_tokens", vec![]));
        assert_eq!(summary, "");
        assert_eq!(branch, "untagged");
        assert!(cut_off);
        assert_eq!(no_summary_branch(cut_off, content), "cut_off");
    }

    #[test]
    fn an_unclosed_summary_keeps_its_text_and_counts_as_cut_off() {
        let content = "<analysis>thinking</analysis>\n<summary>\nThe user asked for a parser";
        let (summary, branch, cut_off) = interpret_reply(content, &reply("end_turn", vec![]));
        assert_eq!(summary, "The user asked for a parser");
        assert_eq!(branch, "summary");
        assert!(cut_off);
    }

    #[test]
    fn a_summary_of_a_few_characters_is_no_summary() {
        let (summary, branch, cut_off) =
            interpret_reply("<summary>ok</summary>", &reply("end_turn", vec![]));
        assert_eq!(summary, "");
        assert_eq!(branch, "summary");
        assert!(!cut_off);
        assert_eq!(
            no_summary_branch(cut_off, "<summary>ok</summary>"),
            "too_short"
        );
        assert_eq!(no_summary_branch(false, " \n"), "empty");
    }

    #[test]
    fn the_users_words_are_carried_in_conversation_order() {
        let mut tool_result = make_msg("user", Some("a tool's output"), None);
        tool_result.tool_call_id = Some("t1".to_string());
        let replaced = vec![
            make_msg("user", Some("  first ask  "), None),
            make_msg("assistant", Some("an answer"), None),
            tool_result,
            make_msg("user", None, None),
            make_msg("user", Some("second ask"), None),
        ];
        assert_eq!(carried_text(&replaced, false), "first ask\n\nsecond ask");
    }

    /// An earlier summary goes whole into a compaction that has no new
    /// summary to replace it; otherwise only the user's words it carried do.
    #[test]
    fn an_earlier_summary_is_carried_whole_or_only_its_carried_part() {
        let earlier = format!(
            "{SUMMARY_HEADING}\n\nThe parser is half written.\n\n{CARRIED_HEADING}\n\nfirst ask"
        );
        let replaced = vec![
            make_msg("system", Some(&earlier), None),
            make_msg("user", Some("second ask"), None),
        ];
        assert_eq!(carried_text(&replaced, false), "first ask\n\nsecond ask");
        assert_eq!(
            carried_text(&replaced, true),
            format!("The parser is half written.\n\n{CARRIED_HEADING}\n\nfirst ask\n\nsecond ask")
        );

        // A marker that held no summary carries only the words under it.
        let marker =
            format!("{SUMMARY_HEADING}\n\n{NO_SUMMARY_MARKER}\n\n{CARRIED_HEADING}\n\nfirst ask");
        let replaced = vec![make_msg("system", Some(&marker), None)];
        assert_eq!(carried_text(&replaced, true), "first ask");
    }

    #[test]
    fn carried_text_keeps_the_newest_words_up_to_its_limit() {
        let replaced = vec![
            make_msg("user", Some("an old ask"), None),
            make_msg("user", Some(&"é".repeat(MAX_CARRIED_CHARS)), None),
        ];
        let carried = carried_text(&replaced, false);
        assert_eq!(carried.len(), MAX_CARRIED_CHARS);
        assert!(carried.chars().all(|c| c == 'é'), "the old ask is dropped");
    }

    #[test]
    fn a_history_that_fits_is_sent_whole_as_one_user_message() {
        let msgs: Vec<_> = (0..6)
            .map(|i| make_msg("user", Some(&format!("ask number {i}")), None))
            .collect();
        let chars = build_conversation_text(&msgs).len();
        let (messages, tools, room, prompt_chars, left_out) =
            text_request(&msgs, 100_000, chars).expect("it fits");

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, "user");
        let prompt = messages[0].content.as_deref().unwrap_or_default();
        assert!(prompt.contains("ask number 0") && prompt.contains("ask number 5"));
        assert_eq!(prompt_chars, prompt.len());
        assert!(tools.is_empty());
        assert_eq!(left_out, LeftOut::default());
        assert!(room > COMPACT_MIN_OUTPUT_TOKENS && room < 100_000, "{room}");
    }

    #[test]
    fn a_history_over_the_window_loses_its_oldest_messages() {
        let msgs: Vec<_> = (0..20)
            .map(|i| {
                make_msg(
                    "user",
                    Some(&format!("ask {i:02} {}", "x".repeat(2_000))),
                    None,
                )
            })
            .collect();
        let chars = build_conversation_text(&msgs).len();
        let (messages, _, room, _, left_out) =
            text_request(&msgs, 12_000, chars).expect("its newest messages fit");

        let prompt = messages[0].content.as_deref().unwrap_or_default();
        assert!(left_out.truncated && left_out.uncovered > 0, "{left_out:?}");
        assert!(prompt.contains("ask 19") && !prompt.contains("ask 00"));
        assert!(room >= COMPACT_MIN_OUTPUT_TOKENS, "{room}");
    }

    #[test]
    fn a_history_too_short_to_cut_has_no_text_request() {
        let msgs: Vec<_> = (0..=COMPACT_PRESERVE_COUNT)
            .map(|_| make_msg("user", Some(&"x".repeat(10_000)), None))
            .collect();
        let chars = build_conversation_text(&msgs).len();
        assert!(text_request(&msgs, 5_000, chars).is_none());
    }
}
