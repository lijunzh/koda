//! LLM inference loop with streaming, tool execution, and sub-agent delegation.
//!
//! Runs the streaming inference → tool execution → re-inference loop
//! until the LLM produces a final text response.
//!
//! ## Loop flow
//!
//! ```text
//! User message
//!   → Build messages array (history + system prompt)
//!   → Stream response from provider
//!   → If tool calls:
//!       → Normalize tool names (handle model quirks)
//!       → Check approval (auto/confirm based on effect)
//!       → Execute tools (parallel when safe)
//!       → Append results to conversation
//!       → Loop (re-inference with tool results)
//!   → If text response:
//!       → Done — the turn ends
//! ```
//!
//! ## Key behaviors
//!
//! - **Streaming**: tokens are emitted as they arrive via `EngineSink`
//! - **Loop guard**: detects repeated identical tool calls, tells the model, and
//!   stops the turn if they go on
//! - **Auto-compact**: triggers compaction when context usage exceeds threshold
//! - **Sub-agents**: `InvokeAgent` calls spawn a nested inference loop
//! - **Cancellation**: `Ctrl+C` cancels the current inference gracefully
//!
//! ## Design
//!
//! - **Let the model drive**: The engine is a mechanical loop. It does
//!   not plan, verify, or make decisions — the model does. This loop streams
//!   the response, dispatches tool calls, and feeds results back.
//! - **Rate Limit Retry**: Exponential backoff for 429 errors. Long
//!   sessions with Opus hit rate limits regularly.

use crate::approval_flow::CommandInbox;
use crate::config::KodaConfig;
use crate::engine::{
    CompactionStatus, CompactionTrigger, EngineCommand, EngineEvent, EngineSink, LoopGuardAction,
    Notice, RetryReason,
};
use crate::inference_helpers::{
    CONTEXT_WARN_THRESHOLD, ContextShape, MAX_SERVER_DELAY, MIN_COMPACTABLE_DIVISOR, ModelCall,
    auto_compact_at, ends_with_question, estimate_subagent_preflight, estimate_tokens,
    estimate_tool_defs, is_failed_stop, rate_limit_backoff, refusal_message, short_hash,
};
use crate::loop_guard::{
    LoopAction, LoopDetector, MAX_REPEATED_REPLIES, MAX_TRUNCATED_REPLIES, ReplyRepetition,
};
use crate::providers::{
    ChatMessage, ImageData, LlmProvider, StreamChunk, TokenUsage, ToolCall, ToolDefinition,
    error::{ProviderError, ProviderErrorKind, stream_error_is_final},
    stream_collector::SseCollector,
};
use crate::skill_scope::SkillToolScope;
use crate::tool_dispatch::{
    can_parallelize, execute_tools_parallel, execute_tools_sequential, execute_tools_split_batch,
    has_file_conflict,
};
use crate::tools::ToolRegistry;
use crate::trust::TrustMode;
use koda_state::db::{Database, Role};
use koda_state::session_store::SessionStore;

use anyhow::{Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// Inference loop helpers (tightly coupled to inference_loop — live here)
// ---------------------------------------------------------------------------

/// Per-iteration immutable context shared across inference helpers.
///
/// Bundles the parameters that `assemble_context`, `preflight_compact_if_needed`,
/// and `try_overflow_recovery` all share. Built at the top of each loop iteration
/// (since `system_message` and `iteration` change per turn).
struct TurnState<'a> {
    db: &'a Database,
    session_id: &'a str,
    system_message: &'a ChatMessage,
    /// Project memory that opens the first user message, if there is any.
    memory_context: Option<&'a str>,
    /// What [`InferenceContext::context_notes`] holds.
    context_notes: Option<&'a crate::context_notes::Expected>,
    iteration: u32,
    config: &'a KodaConfig,
    /// Context window for this iteration: `config.max_context_tokens`, or
    /// the server's real limit once an overflow error has stated it.
    max_context_tokens: usize,
    /// How far the provider's last count ran above our estimate of that
    /// request. Zero until a provider reports, and again after a compaction,
    /// when the count describes a context that is gone.
    context_correction: &'a AtomicUsize,
    provider: &'a dyn LlmProvider,
    tool_defs: &'a [ToolDefinition],
    /// The MCP tools found through tool search.
    deferred_tools: &'a [String],
    /// The turn's token budget when this loop is the turn's own
    /// ([`LoopEnv::own_budget`]).
    own_budget: Option<&'a crate::budget::TurnBudget>,
    /// A Claude model that takes the API's task budget.
    paces_itself: bool,
    /// What [`InferenceContext::prompt_parts`] holds.
    prompt_parts: Option<&'a crate::context_usage::PromptParts>,
    sink: &'a dyn EngineSink,
    cancel: &'a CancellationToken,
}

impl TurnState<'_> {
    /// The settings every call of the turn goes with, its summaries and an
    /// overflow's retry included, as Codex compacts and retries on the
    /// turn's context: the config's, the MCP tools a model with tool search
    /// finds on demand, and the turn's budget for a Claude model that paces
    /// itself. Built at each call: a compaction restarts the countdown.
    fn call_settings(&self) -> std::borrow::Cow<'_, crate::config::ModelSettings> {
        let budget = self.own_budget.filter(|_| self.paces_itself);
        if budget.is_none() && self.deferred_tools.is_empty() {
            return std::borrow::Cow::Borrowed(&self.config.model_settings);
        }
        std::borrow::Cow::Owned(crate::config::ModelSettings {
            task_budget: budget.map(crate::budget::TurnBudget::task_budget),
            deferred_tools: self.deferred_tools.to_vec(),
            ..self.config.model_settings.clone()
        })
    }

    /// A compaction replaced this loop's history: the server counted what
    /// it removed, and won't again ([`crate::budget::TurnBudget::compacted`]).
    fn compacted(&self) {
        if let Some(budget) = self.own_budget {
            budget.compacted();
        }
    }
}

/// Result of collecting a streamed LLM response.
/// A tool run during streaming: its call id, output, success, full output
/// and images.
type EagerResult = (
    String,
    String,
    bool,
    Option<String>,
    Vec<crate::providers::ImageData>,
    crate::tool_dispatch::Ran,
);

struct StreamResult {
    /// Accumulated text content from the response.
    text: String,
    /// When the first chunk arrived, if any did.
    first_chunk_at: Option<Instant>,
    /// All thinking/reasoning content produced during the stream, in order.
    ///
    /// Empty string when the model produced no thinking blocks (non-Claude
    /// providers, or Claude with thinking disabled). Persisted to the DB so
    /// it can be re-rendered on session resume.
    thinking_content: String,
    /// Tool calls requested by the model.
    tool_calls: Vec<ToolCall>,
    /// Results from tools executed eagerly during streaming.
    ///
    /// Contains `(tool_call_id, output, success, full_output)` for each
    /// read-only auto-approved tool that finished before the stream ended.
    /// These tools are skipped during normal dispatch.
    eager_results: Vec<EagerResult>,
    /// Signed thinking blocks to send back on later requests.
    thinking_blocks: Vec<serde_json::Value>,
    /// Token usage statistics.
    usage: TokenUsage,
    /// Whether the stream was interrupted by user cancellation (Ctrl+C).
    interrupted: bool,
    /// Whether the stream ended due to a network error.
    ///
    /// When `true` the partial response MUST be discarded — it is incomplete
    /// and storing it would corrupt the session history on resume.
    network_error: Option<String>,
    /// The reply was stopped for repeating itself: an excerpt of the repeat.
    /// The partial reply is discarded, as for a network error.
    repeated: Option<String>,
}

/// Load conversation history, assemble messages with the system prompt,
/// attach pending images (first iteration only), and update context tracking.
///
/// This is the single source of truth for context assembly — called on initial
/// build, after pre-flight compaction, and after overflow recovery.
///
/// Returns the messages and their token count: our estimate, raised by what the
/// provider's last count showed the estimate misses. It never comes in below
/// the estimate, so one bad report can't delay a compaction. The count is also
/// published to `crate::context` for the TUI status bar, but decisions use the
/// returned value: the atomics are process-wide, so another turn may have
/// overwritten them by the time they are read back.
async fn assemble_context(turn: &TurnState<'_>) -> Result<(Vec<ChatMessage>, usize)> {
    let mut history = turn.db.load_context(turn.session_id).await?;
    // Tell the model what changed since the start of the conversation (the
    // mode, the instruction files) in messages after it, never by editing
    // what was sent. Checked against the history on every assembly, so a
    // note lost to a compaction or a rewind is sent again.
    if let Some(expected) = turn.context_notes {
        let notes = crate::context_notes::pending(&history, expected);
        if !notes.is_empty() {
            for note in &notes {
                turn.db
                    .insert_message(turn.session_id, &Role::User, Some(note), None, None, None)
                    .await?;
            }
            history = turn.db.load_context(turn.session_id).await?;
        }
    }

    // Run per-tool context analysis for smarter compaction decisions.
    // Logged at debug level.
    let analysis = crate::context_analysis::analyze_context(&history);
    if analysis.total > 0 {
        tracing::debug!(
            "Context analysis: {} total, {}% tool results, {}% duplicate reads",
            analysis.total,
            analysis.tool_result_percent(),
            analysis.duplicate_read_percent(),
        );
        for (tool, tokens) in analysis.top_tool_results(3) {
            tracing::debug!("  {tool}: ~{tokens} tokens");
        }
    }

    let messages = request_messages(turn, &history);

    let correction = turn.context_correction.load(Ordering::Relaxed);
    let context_used = estimate_tokens(&messages) + estimate_tool_defs(turn.tool_defs) + correction;
    let shape = ContextShape::of(&messages);
    let (largest_index, largest_role, largest_chars) = shape.largest.unwrap_or_default();
    tracing::info!(
        iteration = turn.iteration,
        estimated_tokens = context_used,
        correction,
        window = turn.max_context_tokens,
        percent = crate::context::percent_of(context_used, turn.max_context_tokens),
        messages = messages.len(),
        system_chars = shape.system_chars,
        user_chars = shape.user_chars,
        assistant_chars = shape.assistant_chars,
        tool_chars = shape.tool_chars,
        tool_calls_chars = shape.tool_calls_chars,
        reasoning_chars = shape.reasoning_chars,
        images = shape.images,
        summary_chars = history
            .iter()
            .filter(|m| m.role == Role::System)
            .filter_map(|m| m.content.as_deref())
            .map(str::len)
            .sum::<usize>(),
        largest_index,
        largest_role = %largest_role,
        largest_chars,
        duplicate_read_files = analysis.duplicate_reads.len(),
        duplicate_read_tokens = analysis.total_duplicate_waste(),
        "context assembled"
    );
    turn.sink.emit(EngineEvent::ContextUsage {
        used: context_used,
        max: turn.max_context_tokens,
    });
    if let Some(parts) = turn.prompt_parts {
        let breakdown = crate::context_usage::measure(&crate::context_usage::Request {
            system_prompt: turn.system_message.content.as_deref().unwrap_or_default(),
            parts,
            tool_defs: turn.tool_defs,
            deferred_tools: turn.deferred_tools,
            memory_context: turn.memory_context,
            messages: messages.get(1..).unwrap_or_default(),
            context_window: turn.max_context_tokens,
            auto_compact_limit: turn.config.auto_compact_token_limit,
        });
        turn.sink.emit(EngineEvent::ContextBreakdown { breakdown });
    }

    // Warn users when approaching the context limit (headless mode silently
    // drops ContextUsage events, so this Warn is the only signal they get).
    let ctx_pct = crate::context::percent_of(context_used, turn.max_context_tokens);
    let compact_at = auto_compact_at(
        turn.max_context_tokens,
        turn.config.auto_compact_token_limit,
    );
    if ctx_pct >= CONTEXT_WARN_THRESHOLD && context_used < compact_at {
        // Include analysis hints so the user knows *why* context is high.
        let mut warning = format!("Context at {ctx_pct}% — approaching limit.");
        let top = analysis.top_tool_results(2);
        if !top.is_empty() {
            let hogs: Vec<String> = top
                .iter()
                .map(|(name, tokens)| format!("{name} (~{tokens} tok)"))
                .collect();
            warning.push_str(&format!(" Top consumers: {}.", hogs.join(", ")));
        }
        let waste = analysis.total_duplicate_waste();
        if waste > 500 {
            warning.push_str(&format!(" ~{waste} tokens wasted on duplicate file reads."));
        }
        warning.push_str(" Run /compact to free up space.");
        turn.sink.emit(EngineEvent::Warn { message: warning });
    }

    Ok((messages, context_used))
}

/// The messages a call of this turn sends for `history`: the system message,
/// the memory block, and the history with its images cut to what the model
/// takes. One place, so a summary sent as the conversation
/// ([`crate::compact::ConversationRequest`]) matches the loop's own requests.
fn request_messages(turn: &TurnState<'_>, history: &[koda_state::db::Message]) -> Vec<ChatMessage> {
    crate::inference_helpers::request_messages(
        turn.system_message,
        history,
        turn.memory_context,
        turn.config,
    )
}

/// Pre-flight budget check: if context usage exceeds the threshold, compact
/// before sending to the provider. Re-assembles context after successful compaction.
/// `context_used` is the token estimate `assemble_context` returned for `messages`.
///
/// Returns the (possibly updated) message vec, or [`Step::Stop`] when the
/// turn was cancelled during the compaction.
async fn preflight_compact_if_needed(
    turn: &TurnState<'_>,
    messages: Vec<ChatMessage>,
    context_used: usize,
) -> Result<Step<Vec<ChatMessage>>> {
    let ctx_pct = crate::context::percent_of(context_used, turn.max_context_tokens);
    let compact_at = auto_compact_at(
        turn.max_context_tokens,
        turn.config.auto_compact_token_limit,
    );
    if context_used < compact_at {
        return Ok(Step::Go(messages));
    }

    // The system prompt and tools can't be compacted. On a window they nearly
    // fill, a compaction would free nothing and fire again on the next call.
    let history_tokens = estimate_tokens(messages.get(1..).unwrap_or_default());
    // With a limit set, it is the room in use: a history small beside it
    // isn't worth compacting.
    let room = if turn.config.auto_compact_token_limit.is_some() {
        compact_at
    } else {
        turn.max_context_tokens
    };
    if history_tokens < room / MIN_COMPACTABLE_DIVISOR {
        tracing::info!("Pre-flight: context at {ctx_pct}% but the history is too small to compact");
        return shrink_if_over_window(turn, messages, context_used)
            .await
            .map(Step::Go);
    }

    // Circuit breaker: stop wasting API calls after repeated failures. It only
    // stops the summary call; a context past the window is still shrunk below.
    if crate::compact::is_compact_circuit_broken(turn.session_id) {
        tracing::warn!("Pre-flight: context at {ctx_pct}% but circuit breaker tripped — skipping");
        return shrink_if_over_window(turn, messages, context_used)
            .await
            .map(Step::Go);
    }

    tracing::warn!("Pre-flight: context at {ctx_pct}%, attempting auto-compact");
    turn.sink.emit(EngineEvent::Compaction {
        trigger: CompactionTrigger::Threshold,
        status: CompactionStatus::Started {
            context_percent: Some(ctx_pct),
        },
        notice: Some(Notice::Info(format!(
            "\u{1f4e6} Context at {ctx_pct}% \u{2014} compacting before sending..."
        ))),
    });

    // The summary is asked for after the request about to be sent, so it
    // reuses that request's prompt cache.
    let request = crate::compact::ConversationRequest {
        messages: &messages,
        tool_defs: turn.tool_defs,
    };
    // Esc stops the compaction, as Codex's compaction samples on the turn's
    // cancellation: dropping it closes the summary's stream and rolls back
    // its transaction, if it got that far, so the history is as it was.
    let settings = turn.call_settings();
    let compacted = crate::inference_helpers::finish_unless_cancelled(
        crate::compact::compact_session_with_provider(
            turn.db,
            turn.session_id,
            turn.max_context_tokens,
            &settings,
            turn.provider,
            Some(request),
        ),
        turn.cancel,
    )
    .await;
    let Some(compacted) = compacted else {
        turn.sink.emit(EngineEvent::Warn {
            message: "Interrupted".into(),
        });
        return Ok(Step::Stop);
    };
    let messages = finish_preflight_compaction(turn, compacted, messages, context_used).await?;
    Ok(Step::Go(messages))
}

/// Carry on after the pre-flight compaction: announce its outcome and hand
/// back the messages to send, shrunk if still over the window.
async fn finish_preflight_compaction(
    turn: &TurnState<'_>,
    compacted: Result<
        std::result::Result<crate::compact::CompactResult, crate::compact::CompactSkip>,
    >,
    messages: Vec<ChatMessage>,
    context_used: usize,
) -> Result<Vec<ChatMessage>> {
    match compacted {
        Ok(Ok(result)) => {
            let notice = if result.no_summary {
                Notice::Warn(format!(
                    "\u{26a0}\u{fe0f} The model returned no summary; dropped {} older messages",
                    result.deleted
                ))
            } else {
                Notice::Info(format!(
                    "\u{2705} Compacted {} messages (~{} token summary)",
                    result.deleted, result.summary_tokens
                ))
            };
            turn.sink.emit(EngineEvent::ModelUsage {
                usage: result.usage.clone(),
            });
            turn.sink.emit(EngineEvent::Compaction {
                trigger: CompactionTrigger::Threshold,
                status: compaction_completed(&result),
                notice: Some(notice),
            });
            if result.no_summary {
                compacted_without_summary(turn.session_id, turn.sink);
            }
            turn.compacted();
            turn.context_correction.store(0, Ordering::Relaxed);
            let (messages, context_used) = assemble_context(turn).await?;
            shrink_if_over_window(turn, messages, context_used).await
        }
        Ok(Err(skip)) => {
            tracing::info!("Pre-flight compact skipped: {skip:?}");
            let too_large = matches!(skip, crate::compact::CompactSkip::HistoryTooLarge);
            turn.sink.emit(EngineEvent::Compaction {
                trigger: CompactionTrigger::Threshold,
                status: CompactionStatus::Skipped {
                    reason: skip.reason().to_string(),
                },
                notice: too_large.then(|| {
                    Notice::Warn(
                        "\u{26a0}\u{fe0f} Context is full but history is too large for \
                         this model to summarize. Start a new session (/session) or \
                         switch to a model with a larger context window."
                            .to_string(),
                    )
                }),
            });
            if too_large {
                compaction_failed(turn.session_id, turn.sink);
            }
            shrink_if_over_window(turn, messages, context_used).await
        }
        Err(e) => {
            tracing::warn!("Pre-flight compact failed: {e:#}");
            let tripped = crate::compact::record_compact_failure(turn.session_id);
            let suffix = if tripped {
                " Auto-compact disabled after repeated failures."
            } else {
                " Continuing anyway..."
            };
            turn.sink.emit(EngineEvent::Compaction {
                trigger: CompactionTrigger::Threshold,
                status: CompactionStatus::Failed {
                    error: format!("{e:#}"),
                },
                notice: Some(Notice::Warn(format!("Compact failed: {e:#}.{suffix}"))),
            });
            shrink_if_over_window(turn, messages, context_used).await
        }
    }
}

/// The status for a compaction that replaced history.
fn compaction_completed(result: &crate::compact::CompactResult) -> CompactionStatus {
    CompactionStatus::Completed {
        messages_removed: result.deleted,
        summary_tokens: (!result.no_summary).then_some(result.summary_tokens),
    }
}

/// How a compaction outside a model call ended.
pub(crate) enum CompactOutcome {
    /// History was replaced, or a precondition left it as it was.
    Done,
    /// The turn was cancelled first; nothing changed.
    Cancelled,
    /// The summary call failed; nothing changed.
    Failed(String),
}

/// Compact now, outside a model call: for `/compact` (`manual`) and after a
/// turn's final reply (`post_turn`), with `settings`, those the turn's calls
/// go with. Says how it went with [`EngineEvent::Compaction`] events, and
/// stops if `cancel` fires.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn compact_now(
    db: &Database,
    session_id: &str,
    settings: &crate::config::ModelSettings,
    max_context_tokens: usize,
    provider: &dyn LlmProvider,
    sink: &dyn EngineSink,
    trigger: CompactionTrigger,
    context_percent: Option<usize>,
    cancel: &CancellationToken,
    request: Option<crate::compact::ConversationRequest<'_>>,
) -> CompactOutcome {
    let manual = trigger == CompactionTrigger::Manual;
    let started = match context_percent {
        Some(pct) => format!("\u{1f4e6} Context at {pct}% \u{2014} compacting..."),
        None => "\u{1f4e6} Compacting...".to_string(),
    };
    sink.emit(EngineEvent::Compaction {
        trigger,
        status: CompactionStatus::Started { context_percent },
        notice: Some(Notice::Info(started)),
    });
    // Dropping the compaction rolls back its transaction, if it got that
    // far: the history stays as it was. One that has committed is kept and
    // reported, cancel or not.
    let compacted = match crate::inference_helpers::finish_unless_cancelled(
        crate::compact::compact_session_with_provider(
            db,
            session_id,
            max_context_tokens,
            settings,
            provider,
            request,
        ),
        cancel,
    )
    .await
    {
        Some(result) => result,
        None => {
            sink.emit(EngineEvent::Warn {
                message: "Interrupted".into(),
            });
            return CompactOutcome::Cancelled;
        }
    };
    match compacted {
        // The compaction has counted itself: a summary reset the session's
        // failures and a marker added one. Resetting here too undid the
        // marker's, so a model that never summarized never tripped the
        // breaker.
        Ok(Ok(result)) => {
            let notice = if result.no_summary {
                Notice::Warn(format!(
                    "\u{26a0}\u{fe0f} The model returned no summary; dropped {} older messages",
                    result.deleted
                ))
            } else {
                Notice::Info(format!(
                    "\u{2705} Compacted {} messages (~{} token summary)",
                    result.deleted, result.summary_tokens
                ))
            };
            sink.emit(EngineEvent::ModelUsage {
                usage: result.usage.clone(),
            });
            sink.emit(EngineEvent::Compaction {
                trigger,
                status: compaction_completed(&result),
                notice: Some(notice),
            });
            if result.no_summary {
                compacted_without_summary(session_id, sink);
            }
            CompactOutcome::Done
        }
        Ok(Err(skip)) => {
            use crate::compact::CompactSkip;
            tracing::info!("{trigger:?} compact skipped: {skip:?}");
            // Only what the user asked for says why it did nothing.
            let notice = match &skip {
                _ if !manual => None,
                CompactSkip::PendingToolCalls => Some(Notice::Warn(
                    "Tool calls are still pending \u{2014} not compacting.".into(),
                )),
                CompactSkip::TooShort(n) => Some(Notice::Info(format!(
                    "Conversation is too short to compact ({n} messages)."
                ))),
                CompactSkip::HistoryTooLarge => Some(Notice::Warn(
                    "History is too large for this model to summarize without data loss. \
                     Switch to a model with a larger context window, or start a new session."
                        .into(),
                )),
            };
            sink.emit(EngineEvent::Compaction {
                trigger,
                status: CompactionStatus::Skipped {
                    reason: skip.reason().to_string(),
                },
                notice,
            });
            CompactOutcome::Done
        }
        Err(e) => {
            tracing::warn!("{trigger:?} compact failed: {e:#}");
            let error = format!("{e:#}");
            sink.emit(EngineEvent::Compaction {
                trigger,
                status: CompactionStatus::Failed {
                    error: error.clone(),
                },
                // A manual one fails its turn, which says why.
                notice: (!manual).then(|| {
                    Notice::Warn(format!(
                        "Compact failed: {error}. The turn's reply is kept."
                    ))
                }),
            });
            CompactOutcome::Failed(format!("Compact failed: {error}"))
        }
    }
}

/// Last line of defence before a send: if the estimate is at or past the
/// window, drop the oldest history without a summary until it is back under
/// the auto-compact threshold (at most a few rounds, each halving the history).
///
/// Past the window the server trims the prompt itself, so the model loses
/// history it cannot see. A marker in its place is the lesser loss. Does
/// nothing below the window, or when nothing can be dropped (pending tool
/// calls, a short session): overflow recovery then takes over.
async fn shrink_if_over_window(
    turn: &TurnState<'_>,
    mut messages: Vec<ChatMessage>,
    mut context_used: usize,
) -> Result<Vec<ChatMessage>> {
    if crate::context::percent_of(context_used, turn.max_context_tokens) < 100 {
        return Ok(messages);
    }
    for _ in 0..3 {
        match crate::compact::compact_without_summary(turn.db, turn.session_id).await {
            Ok(Ok(result)) if result.deleted > 0 => {
                turn.sink.emit(EngineEvent::Compaction {
                    trigger: CompactionTrigger::Window,
                    status: compaction_completed(&result),
                    notice: Some(Notice::Warn(format!(
                        "\u{26a0}\u{fe0f} Context was past the window; dropped {} older \
                         messages without a summary.",
                        result.deleted
                    ))),
                });
                turn.compacted();
                turn.context_correction.store(0, Ordering::Relaxed);
                (messages, context_used) = assemble_context(turn).await?;
                if context_used
                    < auto_compact_at(
                        turn.max_context_tokens,
                        turn.config.auto_compact_token_limit,
                    )
                {
                    break;
                }
            }
            other => {
                tracing::warn!("Pre-flight: could not shrink the history: {other:?}");
                break;
            }
        }
    }
    Ok(messages)
}

/// How long to wait before retrying `err`, or `None` if the server asked for
/// longer than Koda will wait.
fn retry_delay(err: &anyhow::Error, attempt: u32) -> Option<std::time::Duration> {
    match ProviderError::of(err).and_then(|e| e.retry_after) {
        Some(delay) => (delay <= MAX_SERVER_DELAY).then_some(delay),
        None => Some(rate_limit_backoff(attempt)),
    }
}

/// Attempt to start a chat stream with exponential backoff on retryable errors.
///
/// Retries what `ProviderErrorKind::is_retryable` allows:
/// - Rate limits and overload.
/// - Server errors. Every peer retries these, on local servers too.
/// - Network failures — idle read timeouts, connection resets, broken pipes,
///   DNS hiccups, etc. These are the dominant failure mode on long reasoning
///   turns where the model server goes silent past the read timeout
///   (`stream_idle_timeout_ms`; 5 minutes, or 30 for a server with no API
///   key). On a local server a retry starts the prompt's reading over, so
///   the long default is what keeps a slow first answer from costing five
///   tries. See #1119.
///
/// A wait the server names replaces the backoff, unless it's past
/// [`MAX_SERVER_DELAY`].
///
/// Returns `Ok(Some(rx))` on success, `Ok(None)` if cancelled during retries,
/// or `Err` for non-retriable failures. `max_retries` counts retries after
/// the first try (`KodaConfig::request_max_retries`).
pub(crate) async fn try_with_rate_limit(
    provider: &dyn LlmProvider,
    messages: &[ChatMessage],
    tool_defs: &[ToolDefinition],
    model_settings: &crate::config::ModelSettings,
    max_retries: u32,
    cancel: &CancellationToken,
    sink: &dyn EngineSink,
) -> Result<Option<SseCollector>> {
    let max_attempts = max_retries + 1;
    let mut last_err = None;
    for attempt in 0..max_attempts {
        let result = tokio::select! {
            result = provider.chat_stream(messages, tool_defs, model_settings) => result,
            _ = cancel.cancelled() => return Ok(None),
        };
        match result {
            Ok(collector) => return Ok(Some(collector)),
            Err(e)
                if ProviderError::kind_of(&e).is_retryable()
                    && attempt + 1 < max_attempts
                    && retry_delay(&e, attempt).is_some() =>
            {
                let delay = retry_delay(&e, attempt).unwrap_or_default();
                let (reason, kind) = match ProviderError::kind_of(&e) {
                    ProviderErrorKind::RateLimited => (RetryReason::RateLimit, "Rate limited"),
                    ProviderErrorKind::ServerError => (RetryReason::ServerError, "Server error"),
                    _ => (RetryReason::Network, "Network glitch"),
                };
                sink.emit(EngineEvent::SpinnerStop);
                sink.emit(EngineEvent::Retry {
                    reason,
                    attempt: attempt + 1,
                    max_attempts,
                    delay_ms: delay.as_millis() as u64,
                    notice: Some(Notice::Warn(format!(
                        "\u{23f3} {kind}. Retrying in {}s (attempt {}/{})...",
                        delay.as_secs_f64().ceil(),
                        attempt + 1,
                        max_attempts
                    ))),
                });
                tracing::warn!("{} (attempt {}/{}): {e:#}", kind, attempt + 1, max_attempts);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = cancel.cancelled() => return Ok(None),
                }
                sink.emit(EngineEvent::SpinnerStart {
                    message: format!("Retrying (attempt {})...", attempt + 2),
                });
                last_err = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Retries exhausted")))
}

/// Count a compaction that failed, saying so if that turns automatic
/// compaction off.
fn compaction_failed(session_id: &str, sink: &dyn EngineSink) {
    if crate::compact::record_compact_failure(session_id) {
        say_auto_compact_is_off(sink);
    }
}

/// As [`compaction_failed`], for one that replaced history with no summary,
/// which has counted itself.
fn compacted_without_summary(session_id: &str, sink: &dyn EngineSink) {
    if crate::compact::just_tripped(session_id) {
        say_auto_compact_is_off(sink);
    }
}

fn say_auto_compact_is_off(sink: &dyn EngineSink) {
    sink.emit(EngineEvent::Warn {
        message: "Auto-compact disabled after repeated failures.".into(),
    });
}

/// Recover from a context overflow error: compact the session, re-assemble
/// context, and retry the provider call once.
///
/// Returns `Ok(Some((rx, messages)))` on success (receiver + updated messages),
/// `Ok(None)` if cancelled during the compaction or the retry, or `Err` if
/// compaction/retry fails.
async fn try_overflow_recovery(
    turn: &TurnState<'_>,
    original_err: anyhow::Error,
    learned_context: Option<usize>,
) -> Result<Option<(SseCollector, Vec<ChatMessage>)>> {
    // One Warn, not a Warn plus an Info: the persisting sink writes each
    // one to the DB fire-and-forget, and a second write raced the
    // compaction transaction below ("database is locked").
    let learned_note = learned_context
        .map(|n| {
            format!(
                " The server's context window is {n} tokens, not the {} Koda assumed; \
                 using {n} from now on.",
                turn.max_context_tokens
            )
        })
        .unwrap_or_default();
    // Compact and re-measure against the limit the server stated, if any.
    let turn = &TurnState {
        max_context_tokens: learned_context.unwrap_or(turn.max_context_tokens),
        ..*turn
    };
    turn.sink.emit(EngineEvent::SpinnerStop);
    turn.sink.emit(EngineEvent::Compaction {
        trigger: CompactionTrigger::Overflow,
        status: CompactionStatus::Started {
            context_percent: None,
        },
        notice: Some(Notice::Warn(format!(
            "\u{26a0}\u{fe0f} Provider rejected request (context overflow).{learned_note} \
             Compacting and retrying..."
        ))),
    });
    tracing::warn!("Context overflow from provider: {original_err:#}");

    // The request is what didn't fit: the older history goes as text. Esc
    // stops it, leaving the history as it was (see the pre-flight's).
    let Some(compacted) = crate::inference_helpers::finish_unless_cancelled(
        crate::compact::compact_session_with_provider(
            turn.db,
            turn.session_id,
            turn.max_context_tokens,
            &turn.call_settings(),
            turn.provider,
            None,
        ),
        turn.cancel,
    )
    .await
    else {
        return Ok(None);
    };
    let status = match compacted {
        Ok(Ok(result)) => {
            turn.context_correction.store(0, Ordering::Relaxed);
            turn.sink.emit(EngineEvent::ModelUsage {
                usage: result.usage.clone(),
            });
            turn.sink.emit(EngineEvent::Compaction {
                trigger: CompactionTrigger::Overflow,
                status: compaction_completed(&result),
                notice: Some(Notice::Info(format!(
                    "\u{2705} Compacted {} messages. Retrying...",
                    result.deleted
                ))),
            });
            if result.no_summary {
                compacted_without_summary(turn.session_id, turn.sink);
            }
            turn.compacted();
            None
        }
        Ok(Err(skip)) => {
            // As the pre-flight counts them: a history too large to
            // summarize fails every time.
            if matches!(skip, crate::compact::CompactSkip::HistoryTooLarge) {
                compaction_failed(turn.session_id, turn.sink);
            }
            Some(CompactionStatus::Skipped {
                reason: skip.reason().to_string(),
            })
        }
        Err(e) => {
            compaction_failed(turn.session_id, turn.sink);
            Some(CompactionStatus::Failed {
                error: format!("{e:#}"),
            })
        }
    };
    if let Some(status) = status {
        let why = match &status {
            CompactionStatus::Failed { error } => format!(": {error}"),
            _ => String::new(),
        };
        turn.sink.emit(EngineEvent::Compaction {
            trigger: CompactionTrigger::Overflow,
            status,
            notice: None,
        });
        return Err(original_err).context(format!(
            "LLM inference failed (context overflow, compaction unsuccessful{why})"
        ));
    }

    let (messages, _) = assemble_context(turn).await?;

    turn.sink.emit(EngineEvent::Retry {
        reason: RetryReason::ContextOverflow,
        attempt: 1,
        max_attempts: 2,
        delay_ms: 0,
        notice: None,
    });
    turn.sink.emit(EngineEvent::SpinnerStart {
        message: "Retrying...".into(),
    });
    // The turn's request again, as Codex's next request after a compaction
    // is: the same settings, the countdown read after the compaction.
    let settings = turn.call_settings();
    let collector = tokio::select! {
        result = turn.provider.chat_stream(&messages, turn.tool_defs, &settings) => {
            result.context("LLM inference failed after compaction retry")?
        }
        _ = turn.cancel.cancelled() => return Ok(None),
    };
    Ok(Some((collector, messages)))
}

/// The notice when the server's window can't hold Koda's own prompt.
fn context_too_small_message(limit: usize, needed: usize) -> String {
    format!(
        "The server's context window is {limit} tokens, but Koda's system prompt and \
         tools alone need about {needed}. Restart the server with a larger context \
         (for llama-server, -c 16384 or more)."
    )
}

/// Collect a streamed LLM response, executing read-only tools eagerly.
///
/// When a `ToolCallReady` event arrives (Anthropic `content_block_stop`),
/// and the tool is read-only + auto-approved, it executes immediately while
/// subsequent tool call arguments are still being streamed. This overlaps
/// tool execution with LLM generation time — the key latency optimization
/// from Claude Code's `StreamingToolExecutor` pattern. A call after a question
/// for the user waits for the normal dispatch, and so for the answer.
///
/// Handles thinking → response state transitions, cancellation via `CancellationToken`,
/// and spinner lifecycle. Returns a `StreamResult` — the caller is responsible for
/// persistence and early-return on interruption.
///
/// With `watch_repetition`, a reply whose text or reasoning starts repeating
/// itself is stopped there ([`ReplyRepetition`]). `mode` gives the mode a
/// call let through now runs in, read again for each call. `offered` is the
/// request's tools, and `skill_scope` the active skill's: a call outside
/// either waits for [`run_tools`] to refuse it.
#[allow(clippy::too_many_arguments)]
async fn collect_stream(
    rx: &mut mpsc::Receiver<StreamChunk>,
    sink: &dyn EngineSink,
    cancel: &CancellationToken,
    tools: &ToolRegistry,
    offered: &[ToolDefinition],
    skill_scope: &SkillToolScope,
    mode: impl Fn() -> TrustMode,
    project_root: &Path,
    watch_repetition: bool,
) -> StreamResult {
    let mut collector = StreamCollector::new(watch_repetition);
    let mut interrupted = false;

    loop {
        let chunk = tokio::select! {
            c = rx.recv() => c,
            _ = cancel.cancelled() => {
                interrupted = true;
                None
            }
        };

        if interrupted || cancel.is_cancelled() {
            return collector.interrupted(sink);
        }

        let Some(chunk) = chunk else { break };
        collector.first_chunk_at.get_or_insert_with(Instant::now);

        match chunk {
            StreamChunk::TextDelta(delta) => collector.on_text_delta(sink, delta),
            StreamChunk::ThinkingBlock(block) => collector.thinking_blocks.push(block),
            StreamChunk::ThinkingDelta(delta) => collector.on_thinking_delta(sink, delta),
            StreamChunk::ToolCallReady(tc) => {
                collector
                    .on_tool_call_ready(sink, tools, offered, skill_scope, &mode, project_root, tc)
                    .await;
            }
            StreamChunk::ToolCalls(tcs) => collector.on_tool_calls(sink, tcs),
            StreamChunk::Done(u) => {
                collector.on_done(sink, u);
                break;
            }
            StreamChunk::NetworkError(err) => return collector.network_error(sink, err),
        }

        if collector.repeated.is_some() {
            return collector.stopped_for_repetition(sink);
        }
    }

    collector.finished(sink)
}

/// What [`collect_stream`] has gathered from the stream so far, and the
/// banners and spinner state it has shown for it.
struct StreamCollector {
    full_text: String,
    tool_calls: Vec<ToolCall>,
    eager_results: Vec<EagerResult>,
    usage: TokenUsage,
    first_token: bool,
    first_chunk_at: Option<Instant>,
    /// Permanent accumulator — never cleared, flows into StreamResult.
    thinking_content: String,
    thinking_blocks: Vec<serde_json::Value>,
    /// True while we are inside a thinking block (between ThinkingStart and ThinkingDone).
    in_thinking_block: bool,
    response_banner_shown: bool,
    thinking_banner_shown: bool,
    repetition: Option<ReplyRepetition>,
    repeated: Option<String>,
}

impl StreamCollector {
    fn new(watch_repetition: bool) -> Self {
        Self {
            full_text: String::new(),
            tool_calls: Vec::new(),
            eager_results: Vec::new(),
            usage: TokenUsage::default(),
            first_token: true,
            first_chunk_at: None,
            thinking_content: String::new(),
            thinking_blocks: Vec::new(),
            in_thinking_block: false,
            response_banner_shown: false,
            thinking_banner_shown: false,
            repetition: watch_repetition.then(ReplyRepetition::new),
            repeated: None,
        }
    }

    fn into_result(
        self,
        interrupted: bool,
        network_error: Option<String>,
        repeated: Option<String>,
    ) -> StreamResult {
        StreamResult {
            text: self.full_text,
            first_chunk_at: self.first_chunk_at,
            thinking_content: self.thinking_content,
            thinking_blocks: self.thinking_blocks,
            tool_calls: self.tool_calls,
            eager_results: self.eager_results,
            usage: self.usage,
            interrupted,
            network_error,
            repeated,
        }
    }

    /// The turn was cancelled: close what is showing and hand back the partial reply.
    fn interrupted(self, sink: &dyn EngineSink) -> StreamResult {
        sink.emit(EngineEvent::SpinnerStop);
        if !self.full_text.is_empty() {
            sink.emit(EngineEvent::TextDone { tools_follow: None });
        }
        sink.emit(EngineEvent::Warn {
            message: "Interrupted".into(),
        });
        self.into_result(true, None, None)
    }

    /// Close the thinking block if one is open.
    fn end_thinking_block(&mut self, sink: &dyn EngineSink) {
        if self.in_thinking_block {
            sink.emit(EngineEvent::SpinnerStop);
            sink.emit(EngineEvent::ThinkingDone);
            self.in_thinking_block = false;
        }
    }

    fn on_text_delta(&mut self, sink: &dyn EngineSink, delta: String) {
        if self.first_token {
            if self.in_thinking_block {
                sink.emit(EngineEvent::SpinnerStop);
                sink.emit(EngineEvent::ThinkingDone);
                self.in_thinking_block = false;
                self.thinking_banner_shown = true;
            }
            sink.emit(EngineEvent::SpinnerStop);
            self.first_token = false;
        }

        if !self.response_banner_shown && !delta.trim().is_empty() {
            sink.emit(EngineEvent::ResponseStart);
            self.response_banner_shown = true;
        }

        self.full_text.push_str(&delta);
        sink.emit(EngineEvent::TextDelta {
            text: delta.clone(),
        });
        self.repeated = self.repetition.as_mut().and_then(|r| r.push_text(&delta));
    }

    fn on_thinking_delta(&mut self, sink: &dyn EngineSink, delta: String) {
        if !self.thinking_banner_shown {
            sink.emit(EngineEvent::SpinnerStop);
            sink.emit(EngineEvent::ThinkingStart);
            self.thinking_banner_shown = true;
        }
        self.in_thinking_block = true;
        sink.emit(EngineEvent::ThinkingDelta {
            text: delta.clone(),
        });
        self.thinking_content.push_str(&delta);
        self.repeated = self
            .repetition
            .as_mut()
            .and_then(|r| r.push_reasoning(&delta));
    }

    /// A single tool call finished streaming (Anthropic content_block_stop).
    /// If it's offered, in the active skill's scope, read-only and
    /// auto-approved, execute it now while subsequent tool calls are still
    /// being streamed.
    #[allow(clippy::too_many_arguments)]
    async fn on_tool_call_ready(
        &mut self,
        sink: &dyn EngineSink,
        tools: &ToolRegistry,
        offered: &[ToolDefinition],
        skill_scope: &SkillToolScope,
        mode: &impl Fn() -> TrustMode,
        project_root: &Path,
        tc: ToolCall,
    ) {
        self.end_thinking_block(sink);
        let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
        // A background agent's call runs in its session's mode as it
        // is now, if that is stricter ([`crate::trust::FollowedMode`]).
        let mode = mode();
        let is_read_only = !tools.catalog().is_mutating_call(&tc.function_name, &args);
        let is_auto_approved = !matches!(
            crate::trust::check_tool(&tc.function_name, &args, mode, Some(project_root),),
            crate::trust::ToolApproval::NeedsConfirmation | crate::trust::ToolApproval::Blocked
        );

        // A call after a question waits for the answer, as it does in
        // [`run_batch`]: a file the user is asked to change first would be
        // read too soon. Names are made canonical only once the reply is
        // whole.
        let after_question = self
            .tool_calls
            .iter()
            .any(|tc| crate::tool_normalize::normalize_tool_name(&tc.function_name) == "AskUser");

        // Tools the dispatcher handles itself (sub-agents, `SendMessage`,
        // `AskUser`) have only a stub in the registry, so they wait
        // for the normal dispatch.
        if !after_question
            && is_read_only
            && is_auto_approved
            && crate::tool_dispatch::is_offered(&tc.function_name, offered)
            && skill_scope.check_tool_call(&tc.function_name).is_none()
            && !crate::tool_dispatch::handled_by_dispatch(&tc.function_name)
        {
            // Execute eagerly — read-only tools are fast (10–50ms),
            // the channel buffers incoming chunks while we run.
            tracing::debug!("Eager dispatch: {} (id={})", tc.function_name, tc.id);
            // Eager dispatch only fires for read-only tools (filtered
            // above). Bash is never read-only, so `caller_spawner=None`
            // is correct here — there is no Bash path to mis-tag.
            // With the sink, so `WebSearch` and `WebFetch` report
            // what their model requests used, as when dispatched
            // later.
            let started = std::time::Instant::now();
            // In the mode it was let through in, under that mode's
            // sandbox, as a call dispatched later runs.
            let r = tools
                .execute_in(
                    &tc.function_name,
                    &tc.arguments,
                    Some((sink, &tc.id)),
                    None,
                    mode,
                    crate::tools::CallApproval::default(),
                )
                .await;
            let ran = crate::tool_dispatch::Ran {
                exit_code: r.exit_code,
                duration_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
            };
            self.eager_results.push((
                tc.id.clone(),
                r.output,
                r.success,
                r.full_output,
                r.images,
                ran,
            ));
        }
        // Always add to tool_calls for persistence and normal flow
        self.tool_calls.push(tc);
        if let Some(r) = self.repetition.as_mut() {
            r.reset();
        }
    }

    fn on_tool_calls(&mut self, sink: &dyn EngineSink, tcs: Vec<ToolCall>) {
        self.end_thinking_block(sink);
        sink.emit(EngineEvent::SpinnerStop);
        // Append — some tool calls may already be in the list from ToolCallReady
        self.tool_calls.extend(tcs);
    }

    fn on_done(&mut self, sink: &dyn EngineSink, usage: TokenUsage) {
        if self.in_thinking_block {
            sink.emit(EngineEvent::SpinnerStop);
            sink.emit(EngineEvent::ThinkingDone);
            // `in_thinking_block` not cleared — the loop breaks immediately.
        }
        self.usage = usage;
    }

    /// The stream failed partway. Stop rendering; the caller
    /// discards the partial response and retries or ends the turn.
    fn network_error(self, sink: &dyn EngineSink, err: String) -> StreamResult {
        sink.emit(EngineEvent::SpinnerStop);
        if !self.full_text.is_empty() {
            sink.emit(EngineEvent::TextDone { tools_follow: None });
        }
        self.into_result(false, Some(err), None)
    }

    /// Stop reading: the caller aborts the request, so a local server
    /// stops generating, and discards the reply.
    fn stopped_for_repetition(mut self, sink: &dyn EngineSink) -> StreamResult {
        sink.emit(EngineEvent::SpinnerStop);
        if self.in_thinking_block {
            sink.emit(EngineEvent::ThinkingDone);
        }
        if !self.full_text.is_empty() {
            sink.emit(EngineEvent::TextDone { tools_follow: None });
        }
        let repeated = self.repeated.take();
        self.into_result(false, None, repeated)
    }

    fn finished(self, sink: &dyn EngineSink) -> StreamResult {
        // A declined request's reply stops short, and the caller discards
        // it: not the turn's answer, whatever it says.
        let tools_follow = match self.usage.refusal {
            Some(_) => None,
            None => Some(!self.tool_calls.is_empty()),
        };
        sink.emit(EngineEvent::TextDone { tools_follow });

        if self.first_token {
            sink.emit(EngineEvent::SpinnerStop);
        }

        self.into_result(false, None, None)
    }
}

// ---------------------------------------------------------------------------
// Inference loop
// ---------------------------------------------------------------------------

/// All parameters for the inference loop, bundled into a single struct.
pub struct InferenceContext<'a> {
    /// Project root directory.
    pub project_root: &'a Path,
    /// Global configuration.
    pub config: &'a KodaConfig,
    /// Database handle for message persistence.
    pub db: &'a Database,
    /// Current session identifier.
    pub session_id: &'a str,
    /// System prompt for this session.
    pub system_prompt: &'a str,
    /// What opens the first user message: the instruction files' block, as
    /// [`crate::prompt::memory_context`] made it. `None` when there are none.
    pub memory_context: Option<&'a str>,
    /// What the model must be told in appended messages: Plan's note and
    /// instruction files that changed since the context window began
    /// ([`crate::context_notes`]). `None` for a sub-agent, whose mode and
    /// instructions are fixed for its one run.
    pub context_notes: Option<&'a crate::context_notes::Expected>,
    /// Git context taken once per session, so the prompt prefix stays stable.
    pub git_snapshot: &'a crate::git::GitSnapshot,
    /// LLM provider to use.
    pub provider: &'a dyn LlmProvider,
    /// Tool registry with all available tools.
    pub tools: &'a ToolRegistry,
    /// Pre-computed tool definitions sent to the LLM.
    pub tool_defs: &'a [ToolDefinition],
    /// The MCP tools a model with tool search may find on demand
    /// ([`crate::providers::ModelSettings::deferred_tools`]).
    pub deferred_tools: &'a [String],
    /// The system prompt's MCP sections and the memory files, kept apart so
    /// each model call's request can be broken down by category
    /// ([`EngineEvent::ContextBreakdown`]). `None` sends no breakdown.
    pub prompt_parts: Option<&'a crate::context_usage::PromptParts>,
    /// Images sent with the prompt: stored on its message as the turn
    /// starts, then sent from the history like the rest of it.
    pub pending_images: Option<Vec<ImageData>>,
    /// The mode the turn runs in.
    pub mode: TrustMode,
    /// A background agent's mode as its session's changes: its calls run in
    /// the stricter of `mode` and the session's mode at each call
    /// ([`crate::trust::FollowedMode`]). `None` for every other turn.
    pub follows: Option<crate::trust::FollowedMode>,
    /// Event sink for streaming output to the client.
    pub sink: &'a dyn EngineSink,
    /// Cancellation token for graceful interruption.
    pub cancel: CancellationToken,
    /// Channel for receiving client commands (approval responses, etc.).
    pub cmd_rx: &'a mut mpsc::Receiver<EngineCommand>,
    /// Steering text read from `cmd_rx` and not yet in the conversation.
    /// Owned by [`crate::session::KodaSession`], so what a turn doesn't use
    /// survives it, even if the turn is dropped.
    pub queued_steers: &'a mut Vec<String>,
    /// What the user allowed for the rest of the session at a prompt.
    /// Owned by [`crate::session::KodaSession`].
    pub session_allows: &'a crate::trust::SessionAllows,
    /// Background sub-agent registry (#1022 B12). Owned by [`crate::session::KodaSession`]
    /// so bg agents survive across turns; this is just a borrow into
    /// the loop. Drained at the top of every iteration to inject
    /// completed bg results into the conversation.
    pub bg_agents: &'a std::sync::Arc<crate::child_agent::ChildAgentRegistry>,
    /// Cross-turn sub-agent result cache (#1022 B12). Owned by [`crate::session::KodaSession`].
    /// Generation-based invalidation on mutating tool calls is
    /// honored uniformly via `crate::tool_dispatch::execute_one_tool`.
    pub sub_agent_cache: &'a crate::sub_agent_cache::SubAgentCache,
    /// A JSON Schema the turn's last reply must match
    /// ([`crate::output_schema`]); `None` for a free reply.
    pub output_schema: Option<&'a serde_json::Value>,
    /// The sub-agent invocation this loop runs for, if any: its tool calls'
    /// background work is tagged with it, and reaped when it ends. `None`
    /// for a main turn.
    pub caller_spawner: Option<u32>,
    /// Where the turn's last request is kept as it ends with a reply, for
    /// the suggested next prompt ([`crate::prompt_suggestion`]). `None`
    /// keeps nothing.
    pub suggestion: Option<&'a std::sync::Mutex<Option<crate::prompt_suggestion::Request>>>,
}

/// Run the inference loop: send messages, stream responses, dispatch tool calls.
#[tracing::instrument(skip_all, fields(session_id = %ctx.session_id, agent = %ctx.config.agent_name))]
pub async fn inference_loop(ctx: InferenceContext<'_>) -> Result<()> {
    inference_loop_outcome(ctx).await.map(|_| ())
}

/// How a turn that didn't return `Err` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    /// The loop ran to its normal end (or was cancelled by the user).
    Finished {
        /// What stopped it before the model was done, if anything: its step
        /// limit (`iteration_cap`), the loop guard (`loop_guard`) or replies
        /// cut off at the output limit (`max_tokens`). A sub-agent's answer
        /// is then partial, or missing.
        stopped: Option<&'static str>,
    },
    /// The turn stopped early after a warning the user can read (provider
    /// server error, image rejection, dropped connection). No reply was
    /// produced. The TUI shows the warning and carries on; headless
    /// reports the turn as failed with this message.
    Aborted(String),
    /// Cancelled, but it hadn't stopped after [`CANCEL_GRACE`], so it was
    /// dropped wherever it was.
    Abandoned,
    /// The turn spent its token budget and stopped before its next model
    /// call, with this message ([`crate::budget`]).
    BudgetSpent(String),
    /// The provider's safety checks declined the request: what the user is
    /// told, and the policy area the provider named, if any.
    Declined {
        /// What the user is told.
        message: String,
        /// The policy area, such as `cyber` or `bio`.
        category: Option<String>,
    },
}

/// How long a cancelled turn gets to stop before it's dropped. Not everything
/// a turn awaits listens for the cancel: a running Bash command doesn't.
pub const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// What the `turn end` line reports, gathered as the loop runs.
#[derive(Debug, Default)]
struct TurnStats {
    /// Model calls that returned.
    model_calls: u32,
    /// Tool calls the model asked for.
    tool_calls: usize,
    /// The turn stopped on a limit instead of a final reply.
    limit: Option<&'static str>,
    /// The final reply's length and whether it ended on a question.
    final_reply: Option<(usize, bool)>,
}

impl TurnStats {
    /// Write the `turn end` line every run gets, whatever its log level.
    fn log(&self, session_id: &str, outcome: &str) {
        let (text_chars, question) = self.final_reply.unwrap_or_default();
        tracing::info!(
            session_id,
            outcome,
            model_calls = self.model_calls,
            tool_calls = self.tool_calls,
            final_text_chars = text_chars,
            ends_with_question = question,
            "turn end"
        );
    }

    fn outcome(&self, result: &Result<()>, cancelled: bool) -> &'static str {
        match result {
            Err(e) if e.is::<TurnAborted>() => "aborted",
            Err(e) if e.is::<TurnDeclined>() => "declined",
            Err(e) if e.is::<TurnAbandoned>() => "abandoned",
            Err(e) if e.is::<TurnBudgetSpent>() => "token_budget",
            Err(_) => "error",
            Ok(()) if cancelled => "cancelled",
            Ok(()) => self.limit.unwrap_or(if self.final_reply.is_some() {
                "complete"
            } else {
                "stopped"
            }),
        }
    }
}

/// Marker error for the early-stop paths: [`inference_loop_outcome`]
/// turns it back into [`TurnOutcome::Aborted`], so it never reaches callers.
#[derive(Debug)]
struct TurnAborted(String);

impl std::fmt::Display for TurnAborted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TurnAborted {}

/// Marker error for a turn that spent its token budget: like
/// [`TurnAborted`], [`inference_loop_outcome`] turns it back into
/// [`TurnOutcome::BudgetSpent`].
#[derive(Debug)]
struct TurnBudgetSpent(String);

impl std::fmt::Display for TurnBudgetSpent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TurnBudgetSpent {}

/// Marker error for a request the provider declined: like [`TurnAborted`],
/// [`inference_loop_outcome`] turns it back into [`TurnOutcome::Declined`].
#[derive(Debug)]
struct TurnDeclined {
    message: String,
    category: Option<String>,
}

impl std::fmt::Display for TurnDeclined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TurnDeclined {}

/// Marker error for a turn [`until_abandoned`] gave up on: like
/// [`TurnAborted`], it never reaches callers.
#[derive(Debug)]
struct TurnAbandoned;

impl std::fmt::Display for TurnAbandoned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the turn did not stop after being cancelled")
    }
}

impl std::error::Error for TurnAbandoned {}

/// Run `turn` to the end, or until [`CANCEL_GRACE`] after `cancel` fires.
async fn until_abandoned(
    turn: impl std::future::Future<Output = Result<()>>,
    cancel: &CancellationToken,
) -> Result<()> {
    tokio::pin!(turn);
    let expired = async {
        cancel.cancelled().await;
        tokio::time::sleep(CANCEL_GRACE).await;
    };
    tokio::select! {
        biased;
        result = &mut turn => result,
        () = expired => {
            tracing::warn!("turn still running {CANCEL_GRACE:?} after its cancel; dropping it");
            Err(TurnAbandoned.into())
        }
    }
}

/// Like [`inference_loop`], but says whether the turn stopped early on a
/// warning. `inference_loop` keeps returning `Ok(())` for those turns.
pub async fn inference_loop_outcome(ctx: InferenceContext<'_>) -> Result<TurnOutcome> {
    let session_id = ctx.session_id;
    let cancel = ctx.cancel.clone();
    let mut stats = TurnStats::default();
    let result = until_abandoned(inference_loop_inner(ctx, &mut stats), &cancel).await;
    stats.log(session_id, stats.outcome(&result, cancel.is_cancelled()));
    match result {
        Ok(()) => Ok(TurnOutcome::Finished {
            stopped: stats.limit,
        }),
        Err(e) if e.is::<TurnAbandoned>() => Ok(TurnOutcome::Abandoned),
        Err(e) if e.is::<TurnBudgetSpent>() => match e.downcast::<TurnBudgetSpent>() {
            Ok(TurnBudgetSpent(message)) => Ok(TurnOutcome::BudgetSpent(message)),
            Err(e) => Err(e),
        },
        Err(e) if e.is::<TurnDeclined>() => match e.downcast::<TurnDeclined>() {
            Ok(TurnDeclined { message, category }) => {
                Ok(TurnOutcome::Declined { message, category })
            }
            Err(e) => Err(e),
        },
        Err(e) => match e.downcast::<TurnAborted>() {
            Ok(TurnAborted(message)) => Ok(TurnOutcome::Aborted(message)),
            Err(e) => Err(e),
        },
    }
}

async fn inference_loop_inner(ctx: InferenceContext<'_>, stats: &mut TurnStats) -> Result<()> {
    let InferenceContext {
        project_root,
        config,
        db,
        session_id,
        system_prompt,
        memory_context,
        context_notes,
        git_snapshot,
        provider,
        tools,
        tool_defs,
        deferred_tools,
        prompt_parts,
        pending_images,
        mode,
        follows,
        sink,
        cancel,
        cmd_rx,
        queued_steers,
        session_allows,
        bg_agents,
        sub_agent_cache,
        output_schema,
        caller_spawner,
        suggestion,
    } = ctx;
    let mut cmd_rx = CommandInbox::new(cmd_rx, queued_steers);

    store_prompt_images(db, session_id, pending_images.as_deref()).await?;

    // #1108 P1b: wrap the user-facing sink with `PersistingSink` so
    // every `Info` / `ChildTaskUpdate` event lands in `session_events`
    // for the markdown transcript export. Pre-#1108 these were
    // sink-only and disappeared once the user closed the TUI.
    let _persisting_sink = crate::engine::sink::PersistingSink::new(
        sink,
        std::sync::Arc::new(db.clone())
            as std::sync::Arc<dyn koda_state::session_store::SessionStore>,
        session_id.to_string(),
        None,
    );
    let sink: &dyn EngineSink = &_persisting_sink;

    prepare_turn_model(config, tools, provider, sink);

    // #1265 item 4 PR-2: collect the per-turn ambient state into a
    // single `TurnContext` so the dispatch helpers don't each take
    // 11–13 explicit args. Reconstructed each turn (`mode` can change
    // between turns), but borrows the same long-lived locals from the
    // destructure above.
    let mut turn_ctx = crate::turn_context::TurnContext::new(
        project_root,
        config,
        db,
        session_id,
        sink,
        cancel.clone(),
        sub_agent_cache,
        bg_agents,
        mode,
        tools,
        session_allows,
    );
    turn_ctx.follows = follows.as_ref();
    // Phase E of #996: top-level inference has no spawner identity —
    // bg-task tools see the global scope. Sub-agents construct their
    // own `ToolExecutionContext` with `Some(parent_spawner)` inside
    // `sub_agent_dispatch`.
    let tool_ctx = crate::turn_context::ToolExecutionContext::new(&turn_ctx, caller_spawner);

    // A Claude model that takes the API's task budget sees it count down,
    // and needs no wrap-up message of Koda's.
    let paces_itself = config.provider_type == crate::config::ProviderType::Anthropic
        && crate::providers::model_effort::takes_task_budget(&config.model);
    // A loop that runs as a sub-agent is charged to the turn's budget and
    // stops when it is spent, but the countdown and the wrap-up are the
    // turn's own loop's: Codex charges a child's tokens to the root's goal
    // and steers only the root's thread.
    let own_budget = sink
        .turn_budget()
        .filter(|_| tools.asking_agent().is_none());
    let env = LoopEnv {
        project_root,
        config,
        db,
        session_id,
        git_snapshot,
        provider,
        tools,
        tool_defs,
        prompt_parts,
        mode,
        follows: follows.as_ref(),
        sink,
        cancel: &cancel,
        output_schema,
        bg_agents,
        paces_itself,
        own_budget,
        base_system_prompt: system_prompt,
        suggestion,
    };
    let mut st = LoopState::new(config.max_iterations);
    // How far the provider's last count ran above the estimate; read by
    // each step's `TurnState`.
    let context_correction = AtomicUsize::new(0);

    let step_env = StepEnv {
        env,
        memory_context,
        context_notes,
        deferred_tools,
        context_correction: &context_correction,
        turn_ctx: &turn_ctx,
        tool_ctx,
    };
    loop {
        if let Step::Stop = run_step(&step_env, &mut st, &mut cmd_rx, stats).await? {
            return Ok(());
        }
    }
}

/// Store the prompt's images on its message.
async fn store_prompt_images(
    db: &Database,
    session_id: &str,
    pending_images: Option<&[crate::providers::ImageData]>,
) -> Result<()> {
    // The prompt's images go on its stored message, so every call of this
    // turn, every later turn and a resumed session send them, as Claude
    // Code keeps an image in the conversation (Read v2).
    if let Some(images) = pending_images.filter(|images| !images.is_empty()) {
        db.set_last_user_message_images(session_id, &serde_json::to_string(images)?)
            .await
            .context("couldn't store the prompt's images")?;
    }
    Ok(())
}

/// Warn about an old Claude model, and point the tools that call a model at
/// this turn's model.
fn prepare_turn_model(
    config: &KodaConfig,
    tools: &ToolRegistry,
    provider: &dyn LlmProvider,
    sink: &dyn EngineSink,
) {
    // Koda is built for the current Claude models: an older one runs as if
    // it were current, once with a warning, however it was chosen.
    if config.provider_type == crate::config::ProviderType::Anthropic
        && let Some(message) = crate::model_effort::older_claude_notice(&config.model)
    {
        sink.emit(EngineEvent::Warn { message });
    }
    // `WebSearch` on a model with its own search (Claude) uses it, as
    // Claude Code's does; the model can change between turns.
    tools.set_web_searcher(provider.web_searcher(&config.model_settings));
    // `WebFetch`'s question goes to a model call of its own, as in Claude Code.
    tools.set_page_reader(Some(std::sync::Arc::new(
        crate::tools::web_fetch::ModelPageReader::new(config),
    )));
}

/// What one step of a turn's loop reads and never changes: [`LoopEnv`] and
/// the turn's ambient state.
struct StepEnv<'a> {
    env: LoopEnv<'a>,
    memory_context: Option<&'a str>,
    context_notes: Option<&'a crate::context_notes::Expected>,
    deferred_tools: &'a [String],
    context_correction: &'a AtomicUsize,
    turn_ctx: &'a crate::turn_context::TurnContext<'a>,
    tool_ctx: crate::turn_context::ToolExecutionContext<'a>,
}

/// One step: what comes before the model call, the call, its reply, and
/// the reply's tools. Each phase says whether the loop goes on, starts
/// its next step early, or ends the turn ([`Step`]), as Codex's
/// `run_turn` calls out to its compaction, prompt and sampling steps.
/// [`Step::Stop`] ends the turn; the other two start the next step.
async fn run_step(
    senv: &StepEnv<'_>,
    st: &mut LoopState,
    cmd_rx: &mut CommandInbox<'_>,
    stats: &mut TurnStats,
) -> Result<Step> {
    macro_rules! phase {
        ($phase:expr) => {
            match $phase {
                Step::Go(value) => value,
                Step::Again => return Ok(Step::Again),
                Step::Stop => return Ok(Step::Stop),
            }
        };
    }
    let env = &senv.env;
    let (db, session_id, config, sink) = (env.db, env.session_id, env.config, env.sink);
    phase!(before_step(env, st, cmd_rx, stats).await?);
    deliver_pending_input(env, cmd_rx).await?;
    let request = request_shape(env, st);

    // Build per-iteration immutable context for helpers
    let turn = TurnState {
        db,
        session_id,
        system_message: &request.system_message,
        memory_context: senv.memory_context,
        context_notes: senv.context_notes,
        iteration: st.iteration,
        config,
        max_context_tokens: st.learned_context.unwrap_or(config.max_context_tokens),
        context_correction: senv.context_correction,
        provider: env.provider,
        tool_defs: &request.tool_defs,
        deferred_tools: senv.deferred_tools,
        own_budget: env.own_budget,
        paces_itself: env.paces_itself,
        prompt_parts: env.prompt_parts,
        sink,
        cancel: env.cancel,
    };

    // Assemble context (load history, attach images, track usage)
    let (messages, context_used) = assemble_context(&turn).await?;

    // Pre-flight budget check: if context is critically high, compact first
    let messages = phase!(preflight_compact_if_needed(&turn, messages, context_used).await?);

    // Stream the response (with rate limit retry)
    sink.emit(EngineEvent::SpinnerStart {
        message: "Thinking...".into(),
    });

    let call_started = Instant::now();
    let call_settings = turn.call_settings();
    let model_settings: &crate::config::ModelSettings = &call_settings;
    let collector = phase!(
        open_stream(
            env,
            st,
            &turn,
            &messages,
            &request,
            model_settings,
            call_started
        )
        .await?
    );
    let mut reply = phase!(
        read_reply(
            env,
            st,
            stats,
            &turn,
            &messages,
            collector,
            &request,
            call_started
        )
        .await?
    );
    phase!(store_reply(env, st, &mut reply).await?);
    if reply.tool_calls.is_empty() {
        phase!(finish_turn(env, st, cmd_rx, stats, &turn, model_settings, &reply).await?);
        return Ok(Step::Stop);
    }
    phase!(run_tools(env, st, cmd_rx, stats, senv.turn_ctx, senv.tool_ctx, &reply).await?);
    Ok(Step::Go(()))
}

/// What a phase of a turn's step says to do next.
enum Step<T = ()> {
    /// Go on with the step, with what the phase made.
    Go(T),
    /// Start the loop's next step now (a retry, or a nudge to the model).
    Again,
    /// The turn is over: its own warning has been said, if any.
    Stop,
}

/// What a turn's loop reads and never changes.
#[derive(Clone, Copy)]
struct LoopEnv<'a> {
    project_root: &'a Path,
    config: &'a KodaConfig,
    db: &'a Database,
    session_id: &'a str,
    git_snapshot: &'a crate::git::GitSnapshot,
    provider: &'a dyn LlmProvider,
    tools: &'a ToolRegistry,
    tool_defs: &'a [ToolDefinition],
    prompt_parts: Option<&'a crate::context_usage::PromptParts>,
    mode: TrustMode,
    /// A background agent's mode as its session's changes
    /// ([`InferenceContext::follows`]).
    follows: Option<&'a crate::trust::FollowedMode>,
    sink: &'a dyn EngineSink,
    cancel: &'a CancellationToken,
    output_schema: Option<&'a serde_json::Value>,
    bg_agents: &'a std::sync::Arc<crate::child_agent::ChildAgentRegistry>,
    /// A Claude model that takes the API's task budget sees it count down,
    /// and needs no wrap-up message of Koda's.
    paces_itself: bool,
    /// The turn's token budget, when this loop is the turn's own and not a
    /// sub-agent's: what it is told to wrap up by, or counts down.
    own_budget: Option<&'a crate::budget::TurnBudget>,
    /// The system prompt, before each step adds the git line.
    base_system_prompt: &'a str,
    /// Where the turn's last request is kept for the suggested next prompt.
    suggestion: Option<&'a std::sync::Mutex<Option<crate::prompt_suggestion::Request>>>,
}

/// What a turn's loop counts and keeps from step to step.
struct LoopState {
    /// Hard cap is configurable per-agent; user can extend it interactively.
    hard_cap: u32,
    /// The server's real context window, once an overflow error states it
    /// (`context_limit_from_error`). Replaces `config.max_context_tokens`
    /// for the rest of the turn.
    learned_context: Option<usize>,
    iteration: u32,
    made_tool_calls: bool,
    last_system_hash: Option<String>,
    last_tools_hash: Option<String>,
    retried_empty: bool,
    truncated_replies: u32,
    repeated_replies: u32,
    stream_retries: u32,
    loop_detector: LoopDetector,
    skill_scope: SkillToolScope,
}

impl LoopState {
    fn new(hard_cap: u32) -> Self {
        Self {
            hard_cap,
            learned_context: None,
            iteration: 0,
            made_tool_calls: false,
            last_system_hash: None,
            last_tools_hash: None,
            retried_empty: false,
            truncated_replies: 0,
            repeated_replies: 0,
            stream_retries: 0,
            loop_detector: LoopDetector::new(),
            skill_scope: SkillToolScope::new(),
        }
    }
}

/// A step's request: its system message and the tools it offers.
struct Request {
    system_prompt_full: String,
    system_message: ChatMessage,
    tool_defs: Vec<ToolDefinition>,
    system_hash: String,
    tools_hash: String,
}

/// A step's reply, read from the stream.
struct Reply {
    text: String,
    thinking: String,
    thinking_blocks: Vec<serde_json::Value>,
    tool_calls: Vec<ToolCall>,
    usage: TokenUsage,
    eager_results: Vec<EagerResult>,
}

/// Before a step's model call: background status, the iteration cap, a
/// cancel, the turn's token budget.
async fn before_step(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    cmd_rx: &mut CommandInbox<'_>,
    stats: &mut TurnStats,
) -> Result<Step> {
    let LoopEnv {
        db,
        session_id,
        tools,
        sink,
        cancel,
        bg_agents,
        paces_itself,
        own_budget,
        ..
    } = *env;
    // #1321: bg-task status events normally flow continuously
    // through the session-spawned forwarder (see
    // `KodaSession::attach_event_sink`). When that forwarder is
    // active, `drain_status_events()` is a benign empty-vec
    // no-op (the forwarder owns the receiver) and this loop
    // does nothing.
    //
    // For clients that don't / can't attach a session-lifetime
    // sink — headless mode (per-turn `HeadlessSink`), tests,
    // and any external embedder using `inference_loop`
    // directly — this drain is the only way bg-status events
    // reach the sink. It still incurs the pre-#1321 latency
    // bound (events visible only between iterations, parked
    // for the duration of any in-flight tool call) but that's
    // strictly no-worse than the pre-#1321 baseline for those
    // call sites. Migrate them later by exposing a session-
    // lifetime sink and calling `attach_event_sink`.
    for ev in bg_agents.drain_status_events() {
        sink.emit(ev);
    }

    // A sub-agent's loop stops at its limit: nobody is asked to extend
    // it, and its answer goes back marked partial, as Claude Code
    // returns a sub-agent cut off at its `maxTurns`.
    if st.iteration >= st.hard_cap && tools.asking_agent().is_some() {
        stats.limit = Some("iteration_cap");
        return Ok(Step::Stop);
    }
    if st.iteration >= st.hard_cap {
        let recent = st.loop_detector.recent_names();
        let request_id = uuid::Uuid::new_v4().to_string();
        sink.emit(EngineEvent::LoopCapReached {
            id: request_id.clone(),
            cap: st.hard_cap,
            recent_tools: recent,
        });

        // Wait for client decision via EngineCommand::LoopDecision
        let extra = loop {
            tokio::select! {
                cmd = cmd_rx.recv() => match cmd {
                    Some(EngineCommand::LoopDecision { id, action }) if id == request_id => {
                        break action.extra_iterations();
                    }
                    Some(EngineCommand::Interrupt) => {
                        cancel.cancel();
                        break 0;
                    }
                    None => break 0,
                    _ => continue,
                },
                _ = cancel.cancelled() => break 0,
            }
        };

        // A cancel falls through to the stop below, like any other wait.
        if extra == 0 && !cancel.is_cancelled() {
            stats.limit = Some("iteration_cap");
            return Ok(Step::Stop);
        }
        st.hard_cap += extra;
    }

    // A wait or a tool stopped by a cancel returns here. Stop before the
    // text below goes in, or it reaches the model behind the user's next
    // prompt.
    if cancel.is_cancelled() {
        sink.emit(EngineEvent::SpinnerStop);
        sink.emit(EngineEvent::Warn {
            message: "Interrupted".into(),
        });
        return Ok(Step::Stop);
    }

    // The turn's token budget (`turn_token_budget`, [`crate::budget`]):
    // spent, the turn makes no further model call, as Claude Code's
    // `--max-budget-usd` stops a run; near it, a model that doesn't see
    // the API's countdown is told once to wrap up, in Codex's words.
    if let Some(budget) = sink.turn_budget() {
        if budget.is_spent() {
            // Said once, by the failed turn's line.
            let message = budget.stop_message();
            sink.emit(EngineEvent::SpinnerStop);
            stats.limit = Some("token_budget");
            return Err(TurnBudgetSpent(message).into());
        }
        if !paces_itself && own_budget.is_some() && budget.take_wrap_up() {
            tracing::info!(
                spent = budget.spent(),
                limit = budget.limit(),
                "turn budget nearly spent; asking the model to wrap up"
            );
            db.insert_message(
                session_id,
                &Role::User,
                Some(&budget.wrap_up_message()),
                None,
                None,
                None,
            )
            .await?;
        }
    }
    Ok(Step::Go(()))
}

/// What reached the turn since its last model call, as user messages: Koda's
/// notices, background commands that exited, monitors' lines, background
/// agents that finished, and the client's steers.
async fn deliver_pending_input(env: &LoopEnv<'_>, cmd_rx: &mut CommandInbox<'_>) -> Result<()> {
    let LoopEnv {
        db,
        session_id,
        tools,
        sink,
        ..
    } = *env;
    // Inject the "mid-turn steer" lane: batch whatever the client sent
    // since the last model call into one user message. This comes after
    // the loop cap so a stop there leaves the text out of the history.
    // Text left over when a turn ends comes back to the client from
    // `KodaSession::take_queued_steers`.
    // Koda's own notices (a goal's budget used up, its objective
    // changed) go in the same way, unseen by the client.
    for notice in cmd_rx.take_notices() {
        db.insert_message(session_id, &Role::User, Some(&notice), None, None, None)
            .await?;
    }
    // Background commands that exited since the last step, as Claude
    // Code tells Claude: the model needn't poll for them. An idle
    // session starts a turn for them (the host), whose first step this
    // is.
    let exits = tools.bg_registry.take_exits();
    if !exits.is_empty() {
        let notice = crate::tools::bg_process::exit_notice(&exits);
        db.insert_message(session_id, &Role::User, Some(&notice), None, None, None)
            .await?;
        sink.emit(EngineEvent::BackgroundExited {
            exits: exits
                .into_iter()
                .map(|exit| (exit.pid, exit.command, exit.code))
                .collect(),
        });
    }
    // Monitors' events, and how each ended, as Claude Code streams a
    // monitor's lines into the conversation.
    let monitor_notices = tools.bg_registry.take_monitor_notices();
    if !monitor_notices.is_empty() {
        let lines: usize = monitor_notices.iter().map(|n| n.lines.len()).sum();
        let notice = crate::tools::monitor::notice_text(&monitor_notices);
        db.insert_message(session_id, &Role::User, Some(&notice), None, None, None)
            .await?;
        sink.emit(EngineEvent::Info {
            message: format!(
                "  Monitor: {lines} new line{} from {} monitor{}",
                if lines == 1 { "" } else { "s" },
                monitor_notices.len(),
                if monitor_notices.len() == 1 { "" } else { "s" },
            ),
        });
    }
    // Background agents that finished, as Claude Code tells Claude in
    // a later turn.
    let agent_notices = tools.bg_registry.agents().take_notices();
    if !agent_notices.is_empty() {
        let notice = crate::tools::bg_agents::notice_text(&agent_notices);
        db.insert_message(session_id, &Role::User, Some(&notice), None, None, None)
            .await?;
        for agent in &agent_notices {
            sink.emit(EngineEvent::Info {
                message: format!(
                    "  Agent {} ({}) {}",
                    agent.id,
                    agent.agent_name,
                    agent.state.as_str()
                ),
            });
        }
    }
    let next_texts = cmd_rx.take_steers();
    if !next_texts.is_empty() {
        let combined = next_texts.join("\n\n");
        sink.emit(EngineEvent::Info {
            message: format!(
                "  \u{1f4e5} Injecting {} steer{} into current turn",
                next_texts.len(),
                if next_texts.len() == 1 { "" } else { "s" },
            ),
        });
        db.insert_message(session_id, &Role::User, Some(&combined), None, None, None)
            .await?;
        sink.emit(EngineEvent::SteerDelivered { texts: next_texts });
    }
    Ok(())
}

/// The step's system message and offered tools.
fn request_shape(env: &LoopEnv<'_>, st: &mut LoopState) -> Request {
    let LoopEnv {
        project_root,
        git_snapshot,
        tool_defs,
        base_system_prompt,
        ..
    } = *env;
    // Build system prompt with git context.
    //
    // (#1077 Phase B) Progress and todo sections are no longer
    // injected here. The model owns its own plan via `TodoWrite`, the conversation history
    // persists it (the tool calls are themselves in the message
    // stream), and the engine surfaces transitions via
    // `EngineEvent::TodoUpdate`. Re-injecting either was the
    // anti-pattern this issue removes — every reference project
    // (claude_code_src / codex / zed / gemini-cli) abstains.
    // Compaction (`compact.rs`) preserves outstanding tasks and
    // file paths verbatim, which is the durable defense against
    // context-window forgetting.
    let git_line = git_snapshot.line(project_root);
    let system_prompt_full = format!("{base_system_prompt}{git_line}");
    let system_message = ChatMessage::text("system", &system_prompt_full);

    // Every step offers the turn's tools, a skill's scope or not: the tool
    // list leads the request, so a shorter one while a skill is active
    // would lose the prompt cache for the whole conversation, twice. Codex's
    // skills name no tools and Claude Code's `allowed-tools` leaves its list
    // alone. The scope is enforced where a call is dispatched (`run_tools`).
    let tool_defs = tool_defs.to_vec();

    let system_hash = short_hash(&system_prompt_full);
    let tools_json = serde_json::to_string(&tool_defs).unwrap_or_default();
    let tools_hash = short_hash(&tools_json);
    if st.last_system_hash.as_deref() != Some(&system_hash) {
        tracing::debug!(system_hash, "System prompt:\n{system_prompt_full}");
        st.last_system_hash = Some(system_hash.clone());
    }
    if st.last_tools_hash.as_deref() != Some(&tools_hash) {
        tracing::debug!(tools_hash, "Tool definitions:\n{tools_json}");
        st.last_tools_hash = Some(tools_hash.clone());
    }
    Request {
        system_prompt_full,
        system_message,
        tool_defs,
        system_hash,
        tools_hash,
    }
}

/// The model call, retried on rate limits, and recovered once from a
/// context overflow.
async fn open_stream(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    turn: &TurnState<'_>,
    messages: &[ChatMessage],
    request: &Request,
    model_settings: &crate::config::ModelSettings,
    call_started: Instant,
) -> Result<Step<SseCollector>> {
    let LoopEnv {
        config,
        provider,
        sink,
        cancel,
        ..
    } = *env;
    let active_tool_defs: &[ToolDefinition] = &request.tool_defs;
    // Whether this request carries images, so a rejection can say why.
    let had_images = messages
        .iter()
        .any(|m| m.images.as_ref().is_some_and(|i| !i.is_empty()));
    let stream_result = try_with_rate_limit(
        provider,
        messages,
        active_tool_defs,
        model_settings,
        config.request_max_retries,
        cancel,
        sink,
    )
    .await;
    if let Err(e) = &stream_result {
        tracing::warn!(
            purpose = "turn",
            provider = provider.provider_name(),
            model = %config.model,
            messages = messages.len(),
            elapsed_ms = call_started.elapsed().as_millis() as u64,
            error = %format!("{e:#}"),
            "model call failed"
        );
    }

    // Handle cancellation during rate limit retries
    match stream_result {
        Ok(Some(c)) => Ok(Step::Go(c)),
        Ok(None) => {
            sink.emit(EngineEvent::SpinnerStop);
            sink.emit(EngineEvent::Warn {
                message: "Interrupted".into(),
            });
            Ok(Step::Stop)
        }
        Err(e) => recover_from_stream_error(env, st, turn, request, had_images, e).await,
    }
}

/// A model call that failed: recovered once from a context overflow, else
/// the turn ends with the error.
async fn recover_from_stream_error(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    turn: &TurnState<'_>,
    request: &Request,
    had_images: bool,
    e: anyhow::Error,
) -> Result<Step<SseCollector>> {
    let sink = env.sink;
    let active_tool_defs: &[ToolDefinition] = &request.tool_defs;
    let system_prompt_full = &request.system_prompt_full;
    // Graceful recovery: if the provider returns a context-overflow error,
    // compact and retry once before giving up.
    match ProviderError::kind_of(&e) {
        ProviderErrorKind::ContextOverflow => {
            let stated = ProviderError::of(&e).and_then(|p| p.context_limit);
            if let Some(limit) = stated {
                let floor =
                    estimate_subagent_preflight(system_prompt_full, active_tool_defs, "", limit);
                if floor.is_over_budget() {
                    // Compaction only shortens history; it can't help
                    // when the system prompt and tools alone don't fit.
                    // Checked whether or not the limit is new: a probe
                    // may already have reported the same small window.
                    sink.emit(EngineEvent::SpinnerStop);
                    sink.emit(EngineEvent::Warn {
                        message: context_too_small_message(limit, floor.total_tokens),
                    });
                    return Ok(Step::Stop);
                }
            }
            let learned = stated.filter(|&n| n != turn.max_context_tokens);
            if let Some(limit) = learned {
                sink.emit(EngineEvent::ContextWindowChanged { tokens: limit });
                st.learned_context = Some(limit);
            }
            match try_overflow_recovery(turn, e, learned).await? {
                Some((rx, _updated)) => Ok(Step::Go(rx)),
                None => {
                    sink.emit(EngineEvent::SpinnerStop);
                    sink.emit(EngineEvent::Warn {
                        message: "Interrupted".into(),
                    });
                    Ok(Step::Stop)
                }
            }
        }
        ProviderErrorKind::ServerError => {
            sink.emit(EngineEvent::SpinnerStop);
            let message = format!(
                "Provider returned a server error: {e:#}. \
                 This often means the model can't handle the current \
                 conversation state. Try a different model or start a new session."
            );
            sink.emit(EngineEvent::Warn {
                message: message.clone(),
            });
            Err(TurnAborted(message).into())
        }
        ProviderErrorKind::ImageRejected if had_images => {
            sink.emit(EngineEvent::SpinnerStop);
            let message = format!(
                "⚠ This model rejected the image attachment — \
                 it likely does not support vision input. \
                 Switch to a vision-capable model such as \
                 claude-sonnet, gemini-flash, or gpt-6-astra. ({e})"
            );
            sink.emit(EngineEvent::Warn {
                message: message.clone(),
            });
            Err(TurnAborted(message).into())
        }
        _ => Err(e).context("LLM inference failed"),
    }
}

/// The streamed reply: its usage counted and logged, an interrupted reply
/// kept, a failed or repeating one discarded and retried.
#[allow(clippy::too_many_arguments)]
async fn read_reply(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    stats: &mut TurnStats,
    turn: &TurnState<'_>,
    messages: &[ChatMessage],
    collector: SseCollector,
    request: &Request,
    call_started: Instant,
) -> Result<Step<Reply>> {
    let LoopEnv {
        project_root,
        config,
        tools,
        mode,
        sink,
        cancel,
        ..
    } = *env;
    let SseCollector {
        mut rx,
        handle: sse_handle,
    } = collector;
    // Collect the streamed response
    // Only local models are watched for repeating replies: the peers
    // that serve Claude's and OpenAI's models don't, and Claude never
    // looped in Koda's evals.
    let watch_repetition = !config.provider_type.requires_api_key();
    let stream_result = collect_stream(
        &mut rx,
        sink,
        cancel,
        tools,
        &request.tool_defs,
        &st.skill_scope,
        || env.follows.map_or(mode, crate::trust::FollowedMode::now),
        project_root,
        watch_repetition,
    )
    .await;
    record_call(
        env,
        stats,
        turn,
        messages,
        request,
        call_started,
        &stream_result,
    );

    if stream_result.interrupted {
        // Kill the background HTTP reader immediately so the TCP
        // connection closes and the server (LM Studio, vLLM, or any single-slot
        // server) can accept the next request (#825).
        sse_handle.abort();
        keep_interrupted_reply(env, &stream_result).await?;
        return Ok(Step::Stop);
    }

    // Failed stream: discard the partial response — storing it would
    // corrupt the session. Only read-only tools run during streaming, so
    // nothing the retry repeats has changed anything. What was shown stays
    // on screen, with a line saying the reply starts over.
    if let Some(err) = stream_result.network_error {
        tracing::debug!("Discarded partial reply:\n{}", stream_result.text);
        sse_handle.abort();
        return retry_failed_stream(env, st, &err).await;
    }
    st.stream_retries = 0;

    // The provider declined the request. What came of the reply is
    // incomplete, so it is discarded like a failed stream's.
    if let Some(message) = refusal_message(&config.model, &stream_result.usage) {
        tracing::debug!("Discarded a declined reply:\n{}", stream_result.text);
        store_usage_alone(env.db, env.session_id, &stream_result.usage).await?;
        // Said once, by the failed turn's line.
        let category = stream_result
            .usage
            .refusal
            .as_ref()
            .and_then(|refusal| refusal.category.clone());
        return Err(TurnDeclined { message, category }.into());
    }

    // The reply was repeating itself. Discard it, as a failed stream's
    // reply is discarded, and ask the model to carry on without it. Read-
    // only tools that ran during the stream changed nothing.
    if let Some(excerpt) = stream_result.repeated {
        sse_handle.abort();
        tracing::debug!(
            "Discarded repeating reply:\n{}{}",
            stream_result.thinking_content,
            stream_result.text
        );
        return nudge_after_repetition(env, st, stats, &excerpt).await;
    }

    let text = stream_result.text;
    let thinking = stream_result.thinking_content;
    let thinking_blocks = stream_result.thinking_blocks;
    // Normalize tool names from model output to canonical PascalCase (#548).
    // Models may emit lowercase or snake_case names ("list", "read_file").
    // This runs for all providers — the canonical fast-path is a single
    // HashMap lookup — and must happen here (not in providers) so dispatch,
    // approval, loop guard, and persistence all see consistent
    // canonical names.
    let tool_calls = crate::tool_normalize::normalize_tool_calls(stream_result.tool_calls);
    Ok(Step::Go(Reply {
        text,
        thinking,
        thinking_blocks,
        tool_calls,
        usage: stream_result.usage,
        eager_results: stream_result.eager_results,
    }))
}

/// The usage of a reply that isn't kept. The row is never marked complete,
/// so `load_context` leaves it out of the conversation while the session's
/// usage totals still count it.
pub(crate) async fn store_usage_alone(
    db: &Database,
    session_id: &str,
    usage: &TokenUsage,
) -> Result<()> {
    db.insert_message(
        session_id,
        &Role::Assistant,
        None,
        None,
        None,
        Some(&crate::inference_helpers::stored_usage(usage)),
    )
    .await?;
    Ok(())
}

/// A call's usage counted and logged.
fn record_call(
    env: &LoopEnv<'_>,
    stats: &mut TurnStats,
    turn: &TurnState<'_>,
    messages: &[ChatMessage],
    request: &Request,
    call_started: Instant,
    stream_result: &StreamResult,
) {
    let LoopEnv {
        config,
        provider,
        prompt_parts,
        sink,
        ..
    } = *env;
    let system_hash = &request.system_hash;
    let tools_hash = &request.tools_hash;
    let estimated_tokens = estimate_tokens(messages) + estimate_tool_defs(turn.tool_defs);
    if !stream_result.interrupted
        && stream_result.network_error.is_none()
        && stream_result.repeated.is_none()
    {
        sink.emit(EngineEvent::ModelUsage {
            usage: crate::engine::UsageTotals::of_call(provider, &stream_result.usage),
        });
    }
    let context_tokens = provider.context_tokens(&stream_result.usage);
    if context_tokens > 0 {
        let correction = (context_tokens as usize).saturating_sub(estimated_tokens);
        turn.context_correction.store(correction, Ordering::Relaxed);
        if prompt_parts.is_some() {
            sink.emit(EngineEvent::ContextCounted {
                input_tokens: context_tokens as u64,
                output_tokens: stream_result.usage.completion_tokens.max(0) as u64,
            });
        }
    }
    ModelCall {
        purpose: "turn",
        system_hash: Some(system_hash),
        tools_hash: Some(tools_hash),
        provider: provider.provider_name(),
        model: &config.model,
        effort: crate::model_effort::sent(
            provider.provider_name(),
            &config.model_settings.model,
            config.model_settings.reasoning_effort.as_deref(),
        ),
        messages: messages.len(),
        estimated_tokens,
        context_tokens,
        first_chunk: stream_result
            .first_chunk_at
            .map(|at| at.duration_since(call_started)),
        elapsed: call_started.elapsed(),
        usage: &stream_result.usage,
        tool_calls: stream_result.tool_calls.len(),
        text_chars: stream_result.text.len(),
    }
    .log();
    stats.model_calls += 1;
    stats.tool_calls += stream_result.tool_calls.len();
}

/// An interrupted reply's text and thinking, kept as a message.
async fn keep_interrupted_reply(env: &LoopEnv<'_>, stream_result: &StreamResult) -> Result<()> {
    let LoopEnv {
        config,
        db,
        session_id,
        ..
    } = *env;
    let has_text = !stream_result.text.is_empty();
    let has_thinking = !stream_result.thinking_content.is_empty();
    if has_text || has_thinking {
        let mid = db
            .insert_message(
                session_id,
                &Role::Assistant,
                if has_text {
                    Some(stream_result.text.as_str())
                } else {
                    None
                },
                None,
                None,
                None,
            )
            .await?;
        if has_thinking {
            db.update_message_thinking_content(mid, &config.model, &stream_result.thinking_content)
                .await?;
        }
    }
    Ok(())
}

/// The notice that a reply was cut off and starts over after `delay`.
pub(crate) fn reply_cut_off(
    attempt: u32,
    max_attempts: u32,
    delay: std::time::Duration,
) -> EngineEvent {
    EngineEvent::Retry {
        reason: RetryReason::StreamFailed,
        attempt,
        max_attempts,
        delay_ms: delay.as_millis() as u64,
        notice: Some(Notice::Warn(format!(
            "\u{23f3} Reply cut off, starting it over in {}s (retry {attempt}/{max_attempts})...",
            delay.as_secs(),
        ))),
    }
}

/// A failed stream's reply discarded and its call retried, or the turn
/// aborted once the retries are used up.
async fn retry_failed_stream(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    err: &str,
) -> Result<Step<Reply>> {
    let LoopEnv {
        config,
        sink,
        cancel,
        ..
    } = *env;
    if st.stream_retries < config.stream_max_retries && !stream_error_is_final(err) {
        let delay = rate_limit_backoff(st.stream_retries);
        st.stream_retries += 1;
        let stream_retries = st.stream_retries;
        sink.emit(reply_cut_off(
            stream_retries,
            config.stream_max_retries,
            delay,
        ));
        tracing::warn!(
            "Stream failed (retry {stream_retries}/{}): {err}",
            config.stream_max_retries
        );
        tokio::select! {
            _ = tokio::time::sleep(delay) => return Ok(Step::Again),
            _ = cancel.cancelled() => {
                sink.emit(EngineEvent::Warn {
                    message: "Interrupted".into(),
                });
                return Ok(Step::Stop);
            }
        }
    }
    let message = format!("Stream failed mid-reply — turn discarded ({err})");
    sink.emit(EngineEvent::Warn {
        message: message.clone(),
    });
    Err(TurnAborted(message).into())
}

/// A repeating reply answered with a nudge to the model, or the turn
/// stopped when replies keep repeating.
async fn nudge_after_repetition(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    stats: &mut TurnStats,
    excerpt: &str,
) -> Result<Step<Reply>> {
    let LoopEnv {
        db,
        session_id,
        sink,
        ..
    } = *env;
    st.repeated_replies += 1;
    let repeated_replies = st.repeated_replies;
    let detail = format!("the reply kept repeating \"{excerpt}\"");
    tracing::warn!(%detail, repeated_replies, "Reply repeating itself, stopped");
    if st.repeated_replies >= MAX_REPEATED_REPLIES {
        sink.emit(EngineEvent::LoopGuard {
            action: LoopGuardAction::Stop,
            notice: Some(Notice::Warn(format!(
                "Loop guard: {repeated_replies} replies in a row repeated \
                 themselves, stopping. The model may not be able to do this \
                 task; try a stronger model, or send a follow-up to continue."
            ))),
            detail,
        });
        stats.limit = Some("loop_guard");
        return Ok(Step::Stop);
    }
    sink.emit(EngineEvent::LoopGuard {
        action: LoopGuardAction::Feedback,
        notice: Some(Notice::Warn(format!(
            "Stopped a reply that was repeating itself (\"{excerpt}\"). \
             Asking the model to continue."
        ))),
        detail,
    });
    db.insert_message(
        session_id,
        &Role::User,
        Some(&repeated_reply_nudge(excerpt)),
        None,
        None,
        None,
    )
    .await?;
    st.iteration += 1;
    Ok(Step::Again)
}

/// The reply stored, unless it came back empty after tools, which is retried
/// once.
async fn store_reply(env: &LoopEnv<'_>, st: &mut LoopState, reply: &mut Reply) -> Result<Step> {
    let LoopEnv {
        config,
        db,
        session_id,
        sink,
        ..
    } = *env;
    let full_text = &reply.text;
    let stream_thinking = &reply.thinking;
    let stream_blocks = std::mem::take(&mut reply.thinking_blocks);
    let tool_calls = &reply.tool_calls;
    let usage = &reply.usage;
    // Empty response after tool use — retry once before giving up.
    if tool_calls.is_empty()
        && (st.made_tool_calls || is_failed_stop(&usage.stop_reason))
        && full_text.trim().is_empty()
        && usage.stop_reason != "max_tokens"
        && !st.retried_empty
    {
        st.retried_empty = true;
        store_usage_alone(db, session_id, usage).await?;
        sink.emit(EngineEvent::Retry {
            reason: RetryReason::EmptyResponse,
            attempt: 1,
            max_attempts: 2,
            delay_ms: 0,
            notice: None,
        });
        sink.emit(EngineEvent::SpinnerStart {
            message: "Empty response — retrying...".into(),
        });
        return Ok(Step::Again);
    }

    // Persist the assistant response
    let content = if full_text.is_empty() {
        None
    } else {
        Some(full_text.as_str())
    };
    let tool_calls_json = if tool_calls.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&tool_calls)?)
    };

    let msg_id = db
        .insert_message(
            session_id,
            &Role::Assistant,
            content,
            tool_calls_json.as_deref(),
            None,
            Some(&crate::inference_helpers::stored_usage(usage)),
        )
        .await?;

    if !stream_blocks.is_empty() {
        let stored = crate::providers::anthropic::stored_thinking(&config.model, stream_blocks)?;
        db.update_message_thinking_blocks(msg_id, &stored).await?;
    }

    // Mark the message as fully delivered. This distinguishes clean
    // completions from interrupted/in-progress turns on session resume.
    db.mark_message_complete(msg_id).await?;

    // Persist the reply's reasoning text, with the model that wrote it.
    // Providers that return none leave it empty and we skip the UPDATE.
    if !stream_thinking.is_empty() {
        db.update_message_thinking_content(msg_id, &config.model, stream_thinking)
            .await?;
    }
    Ok(Step::Go(()))
}

/// A reply without tool calls ends the turn: a cut-off reply is continued,
/// a steer typed meanwhile is answered, a goal is judged, a schema is
/// conformed to, the context is counted and maybe compacted.
async fn finish_turn(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    cmd_rx: &mut CommandInbox<'_>,
    stats: &mut TurnStats,
    turn: &TurnState<'_>,
    model_settings: &crate::config::ModelSettings,
    reply: &Reply,
) -> Result<Step> {
    let LoopEnv {
        config,
        provider,
        sink,
        cancel,
        ..
    } = *env;
    let full_text = &reply.text;
    let usage = &reply.usage;
    if let Step::Again = check_stop_reason(env, st, stats, reply).await? {
        return Ok(Step::Again);
    }

    // The user typed while this reply streamed. It answers them in
    // this turn: ending here would leave the text for their next
    // prompt, with nothing on screen to say so.
    if !cancel.is_cancelled() && cmd_rx.has_steers() {
        stats.limit = None;
        st.iteration += 1;
        return Ok(Step::Again);
    }

    judge_and_conform(env, turn, model_settings, reply).await?;

    stats.final_reply = Some((full_text.len(), ends_with_question(full_text)));

    // `last_prompt_tokens` (this iteration's prompt size) drives the
    // context-window % meter: it reflects current context occupancy.
    let last_prompt_tokens = provider.context_tokens(usage);

    // Correct the heuristic context estimate with the actual
    // prompt_tokens reported by the provider.  The estimate emitted
    // in assemble_context() was based on chars/3.5, which consistently
    // underreports for code, tool results, and JSON payloads.
    // This corrective event fires once per completed turn, after all
    // tool calls resolve, so the status bar reflects real usage.
    //
    // We use `last_prompt_tokens` (most recent iteration) rather than
    // the turn's cumulative prompt tokens because the
    // meter measures *current context-window occupancy*, not cumulative
    // billing. Summing iterations would double-count the shared history
    // and let the meter exceed 100% on multi-tool-call turns (#946).
    let max_context = st.learned_context.unwrap_or(config.max_context_tokens);
    sink.emit(EngineEvent::ContextUsage {
        used: last_prompt_tokens as usize,
        max: max_context,
    });

    keep_suggestion_request(env, cmd_rx, turn, model_settings, usage).await;

    compact_after_turn(
        env,
        cmd_rx,
        turn,
        model_settings,
        reply,
        last_prompt_tokens,
        max_context,
    )
    .await?;

    Ok(Step::Stop)
}

/// A reply that ran out of tokens is continued; one that came back empty is
/// warned about. [`Step::Again`] when the model is asked to continue.
async fn check_stop_reason(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    stats: &mut TurnStats,
    reply: &Reply,
) -> Result<Step> {
    let LoopEnv {
        config,
        db,
        session_id,
        sink,
        ..
    } = *env;
    let full_text = &reply.text;
    let usage = &reply.usage;
    if usage.stop_reason == "max_tokens" {
        // This path skips the iteration count, and headless extends
        // the cap anyway, so nothing else stops a model that always
        // hits its limit.
        st.truncated_replies += 1;
        if st.truncated_replies < MAX_TRUNCATED_REPLIES {
            sink.emit(EngineEvent::Warn {
                message: format!(
                    "Model {} hit its reply limit (max_tokens); asking it to continue.",
                    config.model,
                ),
            });
            // Say what happened, as Claude Code does, so the model
            // doesn't start the same long reply again.
            db.insert_message(
                session_id,
                &Role::User,
                Some(cut_off_reply_nudge(full_text.trim().is_empty())),
                None,
                None,
                None,
            )
            .await?;
            return Ok(Step::Again);
        }
        sink.emit(EngineEvent::Warn {
            message: format!(
                "Model {} hit its reply limit (max_tokens) {MAX_TRUNCATED_REPLIES} times in a row. \
                 Lower the effort, raise model_max_output_tokens, or split the task.",
                config.model,
            ),
        });
        stats.limit = Some("max_tokens");
    } else if is_failed_stop(&usage.stop_reason) && full_text.trim().is_empty() {
        sink.emit(EngineEvent::Warn {
            message: format!(
                "Model {} stopped without a reply ({}). \
                 Try rephrasing, run /compact, or switch models with /model.",
                config.model, usage.stop_reason,
            ),
        });
    } else if st.made_tool_calls && full_text.trim().is_empty() {
        sink.emit(EngineEvent::Warn {
            message: format!(
                "Model {} produced an empty response after tool use. \
                 Try rephrasing, run /compact, or switch models with /model.",
                config.model,
            ),
        });
    }
    Ok(Step::Go(()))
}

/// The goal judged and the reply held to its schema, when either applies.
async fn judge_and_conform(
    env: &LoopEnv<'_>,
    turn: &TurnState<'_>,
    model_settings: &crate::config::ModelSettings,
    reply: &Reply,
) -> Result<()> {
    let LoopEnv {
        config,
        db,
        session_id,
        provider,
        tools,
        mode,
        sink,
        cancel,
        output_schema,
        ..
    } = *env;
    let full_text = &reply.text;
    let usage = &reply.usage;
    let active_tool_defs = turn.tool_defs;
    // A goal under the evaluator is judged now, as Claude Code's
    // Stop hook judges one: the turn's own request, its last reply
    // included, then the question. Not while background work goes on or
    // its end is still to be told, as Claude Code waits for background
    // work: that starts a turn, judged when it ends.
    if config.goals
        && !tools.bg_registry.is_awaited()
        && config.judge_of_goals() == koda_config::GoalJudge::Evaluator
        && mode != crate::trust::TrustMode::Plan
        && usage.stop_reason != "max_tokens"
        && !is_failed_stop(&usage.stop_reason)
        && !cancel.is_cancelled()
    {
        let (messages, _) = assemble_context(turn).await?;
        crate::goal_judge::judge_turn(
            db,
            session_id,
            crate::goal_judge::TurnRequest {
                provider,
                messages,
                tool_defs: active_tool_defs,
                settings: model_settings,
            },
            sink,
            cancel,
        )
        .await;
    }

    // A reply held to a schema that doesn't match it gets one more
    // call, with the schema enforced (`output_schema`).
    if let Some(schema) = output_schema
        && usage.stop_reason != "max_tokens"
        && !is_failed_stop(&usage.stop_reason)
        && !cancel.is_cancelled()
    {
        let (messages, _) = assemble_context(turn).await?;
        crate::output_schema::conform(
            db,
            session_id,
            schema,
            full_text,
            crate::output_schema::TurnRequest {
                provider,
                messages,
                tool_defs: active_tool_defs,
                settings: model_settings,
                max_retries: config.request_max_retries,
                max_stream_retries: config.stream_max_retries,
            },
            sink,
            cancel,
        )
        .await?;
    }
    Ok(())
}

/// The turn's last request, kept for the suggested next prompt.
async fn keep_suggestion_request(
    env: &LoopEnv<'_>,
    cmd_rx: &mut CommandInbox<'_>,
    turn: &TurnState<'_>,
    model_settings: &crate::config::ModelSettings,
    usage: &TokenUsage,
) {
    let LoopEnv {
        db,
        session_id,
        cancel,
        output_schema,
        ..
    } = *env;
    // The turn's last request, kept for the suggested next prompt, when
    // the turn ends on a reply for the user: asked after the turn, from
    // the same messages, tools and settings, so the prompt cache covers it.
    if let Some(slot) = env.suggestion
        && output_schema.is_none()
        && usage.stop_reason != "max_tokens"
        && !is_failed_stop(&usage.stop_reason)
        && !cancel.is_cancelled()
        && !cmd_rx.has_steers()
    {
        // Best-effort, as the suggestion is: a failed read skips it and
        // leaves the turn, whose reply is done, as it is.
        match db.load_context(session_id).await {
            Ok(history) => {
                let request = crate::prompt_suggestion::Request {
                    messages: request_messages(turn, &history),
                    tool_defs: turn.tool_defs.to_vec(),
                    settings: model_settings.clone(),
                };
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            }
            Err(e) => tracing::debug!("no prompt suggestion: couldn't read the history: {e:#}"),
        }
    }
}

/// Compact now if the reply left the context past the after-turn threshold.
async fn compact_after_turn(
    env: &LoopEnv<'_>,
    cmd_rx: &mut CommandInbox<'_>,
    turn: &TurnState<'_>,
    model_settings: &crate::config::ModelSettings,
    reply: &Reply,
    last_prompt_tokens: i64,
    max_context: usize,
) -> Result<()> {
    let LoopEnv {
        config,
        db,
        session_id,
        provider,
        sink,
        cancel,
        ..
    } = *env;
    let usage = &reply.usage;
    // Compact now if the reply left the context past the after-turn
    // threshold, as Codex does (`model_post_turn_compact_threshold_percent`):
    // inside the turn, before it ends. Off by default. A failure
    // keeps the reply and the turn completes.
    let after_turn = usize::from(config.post_turn_compact_percent);
    if after_turn > 0 && !cancel.is_cancelled() && !cmd_rx.has_steers() {
        let used = last_prompt_tokens.max(0) as usize + usage.completion_tokens.max(0) as usize;
        let pct = crate::context::percent_of(used, max_context);
        if pct >= after_turn && !crate::compact::is_compact_circuit_broken(session_id) {
            // The summary is asked for after the turn's next request,
            // the reply included, so it reuses the turn's prompt cache.
            let history = db.load_context(session_id).await?;
            let messages = request_messages(turn, &history);
            let request = crate::compact::ConversationRequest {
                messages: &messages,
                tool_defs: turn.tool_defs,
            };
            let outcome = compact_now(
                db,
                session_id,
                model_settings,
                max_context,
                provider,
                sink,
                CompactionTrigger::PostTurn,
                Some(pct),
                cancel,
                Some(request),
            )
            .await;
            if let CompactOutcome::Failed(_) = outcome {
                compaction_failed(session_id, sink);
            }
        }
    }
    Ok(())
}

/// The reply's tool calls run: those run while it streamed are recorded,
/// those to a tool that wasn't offered or that the skill scope blocks are
/// refused, the rest run in parallel or in order; then the skill scope and the
/// loop guard are updated.
async fn run_tools(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    cmd_rx: &mut CommandInbox<'_>,
    stats: &mut TurnStats,
    turn_ctx: &crate::turn_context::TurnContext<'_>,
    tool_ctx: crate::turn_context::ToolExecutionContext<'_>,
    reply: &Reply,
) -> Result<Step> {
    let LoopEnv {
        tools,
        tool_defs,
        sink,
        ..
    } = *env;
    let tool_calls = &reply.tool_calls;
    let eager_results = &reply.eager_results;
    st.made_tool_calls = true;

    let eager_ids = record_eager_results(sink, turn_ctx, tool_calls, eager_results).await?;

    // Filter out eagerly-executed tools from the remaining dispatch
    let remaining_tools: Vec<ToolCall> = tool_calls
        .iter()
        .filter(|tc| !eager_ids.contains(&tc.id))
        .cloned()
        .collect();

    // Refuse calls to tools the request didn't offer, and calls blocked by the
    // active skill scope. Each gets an error result recorded without execution.
    let remaining_tools = refuse_blocked_tools(
        turn_ctx,
        tool_defs,
        &st.skill_scope,
        remaining_tools,
        tool_ctx.caller_spawner,
    )
    .await?;

    run_batch(
        &remaining_tools,
        &st.skill_scope,
        turn_ctx,
        tool_ctx,
        cmd_rx,
    )
    .await?;

    // A refused call activated nothing.
    let offered: Vec<ToolCall> = tool_calls
        .iter()
        .filter(|tc| crate::tool_dispatch::is_offered(&tc.function_name, tool_defs))
        .cloned()
        .collect();
    update_skill_scope(sink, tools, &mut st.skill_scope, &offered);

    // Loop detection: consecutive identical tool calls → feedback or stop.
    // Modeled after Gemini CLI: first detection injects a nudge message,
    // second detection (model ignored feedback) hard-stops.
    if let Step::Stop = apply_loop_guard(env, st, stats, tool_calls).await? {
        return Ok(Step::Stop);
    }

    st.truncated_replies = 0;
    st.repeated_replies = 0;
    st.iteration += 1;
    Ok(Step::Go(()))
}

/// What the model ran while its reply streamed, recorded. The ids of those
/// calls.
async fn record_eager_results(
    sink: &dyn EngineSink,
    turn_ctx: &crate::turn_context::TurnContext<'_>,
    tool_calls: &[ToolCall],
    eager_results: &[EagerResult],
) -> Result<std::collections::HashSet<String>> {
    let eager_ids: std::collections::HashSet<String> =
        eager_results.iter().map(|(id, ..)| id.clone()).collect();

    if !eager_ids.is_empty() {
        tracing::info!(
            "{} tool(s) executed eagerly during streaming",
            eager_ids.len()
        );
        for (tc_id, result, success, full_output, images, ran) in eager_results {
            // Find the matching ToolCall for metadata
            if let Some(tc) = tool_calls.iter().find(|tc| tc.id == *tc_id) {
                sink.emit(EngineEvent::ToolCallStart {
                    id: tc_id.clone(),
                    name: tc.function_name.clone(),
                    args: serde_json::from_str(&tc.arguments).unwrap_or_default(),
                    is_sub_agent: false,
                    preview: None,
                });
                crate::tool_dispatch::record_tool_result(
                    tc,
                    result,
                    *success,
                    full_output.as_deref(),
                    images,
                    *ran,
                    turn_ctx,
                )
                .await?;
            }
        }
    }
    Ok(eager_ids)
}

/// Run `calls` in the turn's mode, in parallel or in order; but a command the
/// skill scope lets through only to read runs in Plan's read-only sandbox,
/// whatever that mode. The model's order holds between the two kinds. A
/// question for the user is a group of its own: the calls before it finish
/// first, and those after it wait for the answer, as Codex's
/// `request_user_input` takes the reply's tool lock exclusively. Only
/// [`execute_tools_sequential`] can ask it. Each group runs in the mode it
/// starts in: a background agent's session may have switched to a stricter one
/// since the last ([`crate::turn_context::TurnContext::now`]). Calls run one
/// at a time read it again, each as it starts. No group starts once the turn
/// is stopped: its calls are answered as stopped.
async fn run_batch(
    calls: &[ToolCall],
    skill_scope: &SkillToolScope,
    turn_ctx: &crate::turn_context::TurnContext<'_>,
    tool_ctx: crate::turn_context::ToolExecutionContext<'_>,
    cmd_rx: &mut CommandInbox<'_>,
) -> Result<()> {
    let reads_only = |tc: &ToolCall| skill_scope.runs_read_only(&tc.function_name);
    let asks = |tc: &ToolCall| tc.function_name == "AskUser";
    let mut done = 0;
    for group in calls.chunk_by(|a, b| reads_only(a) == reads_only(b) && !asks(a) && !asks(b)) {
        if done > 0 && turn_ctx.cancel.is_cancelled() {
            return crate::tool_dispatch::record_stopped_calls(&calls[done..], turn_ctx).await;
        }
        done += group.len();
        let mut turn = turn_ctx.now();
        if reads_only(&group[0]) {
            // Nothing is stricter, so it follows no other mode.
            turn.mode = TrustMode::Plan;
            turn.follows = None;
        }
        let tool_ctx = crate::turn_context::ToolExecutionContext {
            turn: &turn,
            ..tool_ctx
        };
        // Execute the calls — parallelize when possible.
        if group.len() > 1
            && can_parallelize(
                group,
                turn.mode,
                turn.project_root,
                turn.tools.notes_vault().as_deref(),
            )
        {
            execute_tools_parallel(group, tool_ctx).await?;
        } else if group.len() > 1 && !has_file_conflict(group) {
            execute_tools_split_batch(group, tool_ctx, cmd_rx).await?;
        } else {
            execute_tools_sequential(group, tool_ctx, cmd_rx).await?;
        }
    }
    Ok(())
}

/// The calls that may go on; one to a tool the request didn't offer, or that
/// the active skill scope blocks, gets an error result recorded without
/// running. So does a command the scope lets through only to read that Plan
/// refuses, which would otherwise be told the session is in Plan, or that
/// stops a background process, which Koda does itself, outside the sandbox.
async fn refuse_blocked_tools(
    turn_ctx: &crate::turn_context::TurnContext<'_>,
    offered: &[ToolDefinition],
    skill_scope: &SkillToolScope,
    remaining_tools: Vec<ToolCall>,
    caller_spawner: Option<u32>,
) -> Result<Vec<ToolCall>> {
    let mut allowed = Vec::with_capacity(remaining_tools.len());
    for tc in remaining_tools {
        let name = &tc.function_name;
        let parsed_args: serde_json::Value =
            serde_json::from_str(&tc.arguments).unwrap_or_default();
        // A skill's scope only narrows what the agent has: it can let `Bash`
        // through to search, but not for an agent that isn't offered it.
        let refusal = crate::tool_dispatch::refuse_unoffered(name, offered, turn_ctx.tools)
            .or_else(|| skill_scope.check_tool_call(name))
            .or_else(|| {
                // A call with no command to judge is left to the validation
                // every call gets, which takes `cmd` too.
                let has_command = ["command", "cmd"]
                    .iter()
                    .any(|key| parsed_args[key].is_string());
                let refused = skill_scope.runs_read_only(name)
                    && has_command
                    && (crate::tools::shell::stops_own_background(
                        &parsed_args,
                        &turn_ctx.tools.bg_registry,
                        caller_spawner,
                    ) || crate::trust::check_tool(
                        name,
                        &parsed_args,
                        TrustMode::Plan,
                        Some(turn_ctx.project_root),
                    ) == crate::trust::ToolApproval::Blocked);
                refused.then(|| crate::skill_scope::READ_ONLY_BASH_REFUSAL.to_string())
            });
        let Some(err_msg) = refusal else {
            allowed.push(tc);
            continue;
        };
        turn_ctx.sink.emit(EngineEvent::ToolCallStart {
            id: tc.id.clone(),
            name: tc.function_name.clone(),
            args: parsed_args,
            is_sub_agent: false,
            preview: None,
        });
        crate::tool_dispatch::record_tool_result(
            &tc,
            &err_msg,
            false,
            None,
            &[],
            crate::tool_dispatch::Ran::default(),
            turn_ctx,
        )
        .await?;
    }
    Ok(allowed)
}

// Update skill scope: if any ActivateSkill call was made, check whether
// the newly activated skill has allowed_tools.
fn update_skill_scope(
    sink: &dyn EngineSink,
    tools: &ToolRegistry,
    skill_scope: &mut SkillToolScope,
    tool_calls: &[ToolCall],
) {
    let scope_calls: Vec<(String, serde_json::Value)> = tool_calls
        .iter()
        .map(|tc| {
            let args: serde_json::Value = serde_json::from_str(&tc.arguments).unwrap_or_default();
            (tc.function_name.clone(), args)
        })
        .collect();
    let was_active = skill_scope.is_active();
    skill_scope.update_from_tool_calls(&scope_calls, &tools.skill_registry, tools.shell_search());
    // Say so on the `ActivateSkill` call that changed the scope, as
    // its progress.
    let skill_call = tool_calls
        .iter()
        .rev()
        .find(|tc| tc.function_name == "ActivateSkill")
        .map(|tc| tc.id.as_str());
    let notice = match (was_active, skill_scope.is_active()) {
        (false, true) => Some("\u{1f512} Skill tool scope activated — tool set restricted"),
        (true, false) => Some("\u{1f513} Skill tool scope cleared — full tool set restored"),
        _ => None,
    };
    if let Some(message) = notice {
        sink.emit_from(
            skill_call,
            EngineEvent::Info {
                message: message.into(),
            },
        );
    }
}

/// Loop detection: consecutive identical tool calls get feedback, then stop.
async fn apply_loop_guard(
    env: &LoopEnv<'_>,
    st: &mut LoopState,
    stats: &mut TurnStats,
    tool_calls: &[ToolCall],
) -> Result<Step> {
    let LoopEnv {
        db,
        session_id,
        sink,
        ..
    } = *env;
    match st.loop_detector.record(tool_calls) {
        LoopAction::Ok => {}
        LoopAction::InjectFeedback(detail) => {
            tracing::warn!(%detail, "Loop detected — injecting feedback");
            sink.emit(EngineEvent::LoopGuard {
                action: LoopGuardAction::Feedback,
                detail: detail.clone(),
                notice: Some(Notice::Warn(format!(
                    "Loop detected: {detail}. Injecting feedback to nudge the model."
                ))),
            });
            // Inject a system-style user message to redirect the model.
            db.insert_message(
                session_id,
                &Role::User,
                Some(&format!(
                    "System: Potential loop detected — {detail}. \
                     Please take a step back and confirm you're making forward progress. \
                     If not, analyze your previous actions and try a different approach. \
                     Avoid repeating the same tool calls without new results."
                )),
                None,
                None,
                None,
            )
            .await?;
            st.loop_detector.clear_after_feedback();
            // Continue the loop — give the model a chance to recover
        }
        LoopAction::HardStop(detail) => {
            sink.emit(EngineEvent::LoopGuard {
                action: LoopGuardAction::Stop,
                notice: Some(Notice::Warn(format!(
                    "Loop guard: {detail} — model ignored feedback, stopping. \
                     This often means the current model isn't capable enough for the \
                     task; consider switching to a stronger model. \
                     Send a follow-up message to continue."
                ))),
                detail,
            });
            stats.limit = Some("loop_guard");
            return Ok(Step::Stop);
        }
    }
    Ok(Step::Go(()))
}

/// What the model is told after its reply hit the reply limit. A reply cut
/// off in its reasoning had nothing to resume, so the model should reason
/// less; one cut off in its text continues where it stopped.
fn cut_off_reply_nudge(in_reasoning: bool) -> &'static str {
    if in_reasoning {
        "System: Your last reply hit the output limit while you were still reasoning, \
         before any answer or tool call. Reason much more briefly this time and make the \
         next tool call or give your answer well within the limit."
    } else {
        "System: Your last reply hit the output limit. Continue from where it stopped, \
         without apologising or repeating what you already wrote. Break the rest of the \
         work into smaller pieces."
    }
}

/// What the model is told after a reply of its was stopped for repeating
/// itself. The reply isn't kept, so there's nothing to resume.
fn repeated_reply_nudge(excerpt: &str) -> String {
    format!(
        "System: Your last reply was stopped because it kept repeating the same text \
         (\"{excerpt}\"). It wasn't kept. Don't go over it again: say in a sentence or two \
         what you have established, then make the next tool call or give your answer. If \
         you are stuck, take a different approach."
    )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::sink::TestSink;
    use std::time::Duration;

    fn limited(retry_after: &str) -> anyhow::Error {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after", retry_after.parse().unwrap());
        ProviderError::from_response("LLM", 429, "429", &headers, "").into()
    }

    #[test]
    fn the_server_names_the_wait_up_to_a_limit() {
        assert_eq!(retry_delay(&limited("7"), 0), Some(Duration::from_secs(7)));
        assert_eq!(retry_delay(&limited("300"), 0), Some(MAX_SERVER_DELAY));
        assert_eq!(retry_delay(&limited("301"), 0), None);
    }

    #[test]
    fn without_a_named_wait_the_backoff_applies() {
        let err = anyhow::anyhow!("boom");
        assert_eq!(retry_delay(&err, 2), Some(Duration::from_secs(4)));
    }

    use crate::providers::{StreamChunk, TokenUsage, ToolCall};
    use crate::trust::TrustMode;
    use tokio::sync::mpsc;

    /// A turn that never finishes, the way a stuck model call looks.
    async fn stuck() -> Result<()> {
        std::future::pending().await
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_turn_is_dropped_after_the_grace() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let started = tokio::time::Instant::now();
        let result = until_abandoned(stuck(), &cancel).await;
        assert!(result.unwrap_err().is::<TurnAbandoned>());
        assert_eq!(started.elapsed(), CANCEL_GRACE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_turn_that_stops_in_time_keeps_its_result() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let turn = async {
            tokio::time::sleep(CANCEL_GRACE / 2).await;
            anyhow::bail!("its own error")
        };
        let result = until_abandoned(turn, &cancel).await;
        assert_eq!(result.unwrap_err().to_string(), "its own error");
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_cancel_starts_the_clock() {
        let cancel = CancellationToken::new();
        let waited = tokio::time::timeout(CANCEL_GRACE * 100, until_abandoned(stuck(), &cancel));
        assert!(waited.await.is_err(), "still running");
    }

    #[test]
    fn an_abandoned_turn_is_logged_as_one() {
        let result = Err(TurnAbandoned.into());
        let outcome = TurnStats::default().outcome(&result, true);
        assert_eq!(outcome, "abandoned");
    }

    /// Helper: create a ToolRegistry backed by a temp directory.
    fn test_tools(root: &Path) -> ToolRegistry {
        ToolRegistry::new(root.to_path_buf(), 100_000)
    }

    /// Helper: send chunks into a channel and collect_stream them.
    async fn run_collect(
        chunks: Vec<StreamChunk>,
        cancel: Option<CancellationToken>,
    ) -> StreamResult {
        let (tx, mut rx) = mpsc::channel(32);
        let sink = TestSink::new();
        let cancel = cancel.unwrap_or_default();
        let tmp = tempfile::tempdir().unwrap();
        let tools = test_tools(tmp.path());

        // Send all chunks in a background task.
        tokio::spawn(async move {
            for chunk in chunks {
                let _ = tx.send(chunk).await;
            }
            // tx drops here → stream ends
        });

        collect_stream(
            &mut rx,
            &sink,
            &cancel,
            &tools,
            &tools.get_definitions(&[], &[]),
            &SkillToolScope::new(),
            || TrustMode::Auto,
            tmp.path(),
            true,
        )
        .await
    }

    // ── Text streaming ───────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_accumulates_text_deltas() {
        let result = run_collect(
            vec![
                StreamChunk::TextDelta("Hello ".into()),
                StreamChunk::TextDelta("world!".into()),
                StreamChunk::Done(TokenUsage::default()),
            ],
            None,
        )
        .await;

        assert_eq!(result.text, "Hello world!");
        assert!(!result.interrupted);
        assert!(result.network_error.is_none());
        assert!(result.tool_calls.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_empty_stream_returns_empty() {
        let result = run_collect(vec![StreamChunk::Done(TokenUsage::default())], None).await;

        assert!(result.text.is_empty());
        assert!(!result.interrupted);
        assert!(result.tool_calls.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_preserves_usage_from_done() {
        let usage = TokenUsage {
            prompt_tokens: 42,
            completion_tokens: 17,
            stop_reason: "end_turn".into(),
            ..Default::default()
        };
        let result = run_collect(
            vec![
                StreamChunk::TextDelta("hi".into()),
                StreamChunk::Done(usage),
            ],
            None,
        )
        .await;

        assert_eq!(result.usage.prompt_tokens, 42);
        assert_eq!(result.usage.completion_tokens, 17);
        assert_eq!(result.usage.stop_reason, "end_turn");
    }

    // ── Thinking blocks ──────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_thinking_then_text() {
        let result = run_collect(
            vec![
                StreamChunk::ThinkingDelta("Let me think...".into()),
                StreamChunk::TextDelta("Answer!".into()),
                StreamChunk::Done(TokenUsage::default()),
            ],
            None,
        )
        .await;

        // Thinking content must be captured in the dedicated field.
        assert_eq!(result.thinking_content, "Let me think...");
        // Thinking deltas should NOT appear in the text output.
        assert_eq!(result.text, "Answer!");
    }

    // ── Tool calls ───────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_tool_calls_batch() {
        let tc = ToolCall {
            id: "tc_1".into(),
            function_name: "Bash".into(),
            arguments: r#"{"command":"echo hi"}"#.into(),
            thought_signature: None,
        };
        let result = run_collect(
            vec![
                StreamChunk::ToolCalls(vec![tc]),
                StreamChunk::Done(TokenUsage::default()),
            ],
            None,
        )
        .await;

        assert_eq!(result.tool_calls.len(), 1);
        assert_eq!(result.tool_calls[0].function_name, "Bash");
        assert!(result.text.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_eager_executes_read_only_tool() {
        // Read is read-only + auto-approved → should be eagerly executed.
        let tmp = tempfile::tempdir().unwrap();
        let test_file = tmp.path().join("hello.txt");
        std::fs::write(&test_file, "file content").unwrap();

        let tc = ToolCall {
            id: "tc_eager".into(),
            function_name: "Read".into(),
            arguments: serde_json::json!({"file_path": test_file.to_string_lossy()}).to_string(),
            thought_signature: None,
        };

        let (tx, mut rx) = mpsc::channel(32);
        let sink = TestSink::new();
        let cancel = CancellationToken::new();
        let tools = test_tools(tmp.path());

        tokio::spawn(async move {
            let _ = tx.send(StreamChunk::ToolCallReady(tc)).await;
            let _ = tx.send(StreamChunk::ToolCalls(vec![])).await;
            let _ = tx.send(StreamChunk::Done(TokenUsage::default())).await;
        });

        let result = collect_stream(
            &mut rx,
            &sink,
            &cancel,
            &tools,
            &tools.get_definitions(&[], &[]),
            &SkillToolScope::new(),
            || TrustMode::Auto,
            tmp.path(),
            true,
        )
        .await;

        assert_eq!(result.tool_calls.len(), 1, "tool call should be recorded");
        assert_eq!(result.eager_results.len(), 1, "should have 1 eager result");
        let (id, output, success, ..) = &result.eager_results[0];
        assert_eq!(id, "tc_eager");
        assert!(output.contains("file content"), "eager result: {output}");
        assert!(success);
    }

    /// Read-only tools the dispatcher handles itself would reach only their
    /// registry stub if run early: on Claude models a streamed `SendMessage`
    /// answered "SendMessage is handled by the inference loop."
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_leaves_dispatcher_tools_to_the_dispatcher() {
        for name in ["SendMessage", "SpawnAgent", "InvokeAgent", "AskUser"] {
            let tmp = tempfile::tempdir().unwrap();
            let tc = ToolCall {
                id: format!("tc_{name}"),
                function_name: name.into(),
                arguments: serde_json::json!({"to": "a1", "message": "hi"}).to_string(),
                thought_signature: None,
            };
            let (tx, mut rx) = mpsc::channel(32);
            let sink = TestSink::new();
            let cancel = CancellationToken::new();
            let tools = test_tools(tmp.path());
            tokio::spawn(async move {
                let _ = tx.send(StreamChunk::ToolCallReady(tc)).await;
                let _ = tx.send(StreamChunk::ToolCalls(vec![])).await;
                let _ = tx.send(StreamChunk::Done(TokenUsage::default())).await;
            });
            let result = collect_stream(
                &mut rx,
                &sink,
                &cancel,
                &tools,
                &tools.get_definitions(&[], &[]),
                &SkillToolScope::new(),
                || TrustMode::Auto,
                tmp.path(),
                true,
            )
            .await;
            assert_eq!(result.tool_calls.len(), 1, "{name} is recorded");
            assert!(result.eager_results.is_empty(), "{name} ran early");
        }
    }

    /// A call to a tool the request didn't offer, or that the active skill
    /// doesn't list, never runs early: it is left for [`run_tools`] to refuse.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_leaves_a_call_that_will_be_refused() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "file content").unwrap();
        let mut tools = tools_with_skills(tmp.path());
        // (the tool offered, the tool the active skill lists, whether `Read`
        // runs early)
        let cases = [
            ("Read", None, true),
            ("Glob", None, false),
            ("Read", Some("Read"), true),
            ("Read", Some("Glob"), false),
        ];
        for (offered, listed, runs) in cases {
            let case = format!("offered {offered}, the skill lists {listed:?}");
            let mut scope = SkillToolScope::new();
            if let Some(listed) = listed {
                let mut skill = tools.skill_registry.get("scoped").unwrap().clone();
                skill.meta.allowed_tools = vec![listed.into()];
                tools.skill_registry.insert(skill);
                update_skill_scope(
                    &TestSink::new(),
                    &tools,
                    &mut scope,
                    &[activate("t0", "scoped")],
                );
            }
            let tc = ToolCall {
                id: "tc_read".into(),
                function_name: "Read".into(),
                arguments: r#"{"file_path":"hello.txt"}"#.into(),
                thought_signature: None,
            };
            let (tx, mut rx) = mpsc::channel(32);
            tx.send(StreamChunk::ToolCallReady(tc)).await.unwrap();
            tx.send(StreamChunk::Done(TokenUsage::default()))
                .await
                .unwrap();
            let result = collect_stream(
                &mut rx,
                &TestSink::new(),
                &CancellationToken::new(),
                &tools,
                &tools.get_definitions(&[offered.to_string()], &[]),
                &scope,
                || TrustMode::Auto,
                tmp.path(),
                true,
            )
            .await;
            assert_eq!(result.tool_calls.len(), 1, "{case}");
            assert_eq!(result.eager_results.len(), usize::from(runs), "{case}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_does_not_eagerly_execute_mutating_tool() {
        // Write is mutating → should NOT be eagerly executed.
        let tc = ToolCall {
            id: "tc_write".into(),
            function_name: "Write".into(),
            arguments: r#"{"file_path":"/tmp/x","content":"y"}"#.into(),
            thought_signature: None,
        };
        let result = run_collect(
            vec![
                StreamChunk::ToolCallReady(tc),
                StreamChunk::ToolCalls(vec![]),
                StreamChunk::Done(TokenUsage::default()),
            ],
            None,
        )
        .await;

        assert_eq!(result.tool_calls.len(), 1);
        assert!(
            result.eager_results.is_empty(),
            "Write should NOT be eagerly executed"
        );
    }

    // ── Cancellation ─────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_cancellation_sets_interrupted() {
        use std::sync::Arc;
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();

        let (tx, mut rx) = mpsc::channel(32);
        // **#1109 F3**: Arc the sink so the spawned producer can
        // observe when the consumer has emitted the partial chunk.
        // Replaces the old `sleep(50ms)` polling pattern (the only
        // remaining wall-clock-budget test in this file) with the
        // signal-based `TestSink::wait_for` primitive added in F3.
        let sink = Arc::new(TestSink::new());
        let tmp = tempfile::tempdir().unwrap();
        let tools = test_tools(tmp.path());

        let sink_for_producer = Arc::clone(&sink);
        tokio::spawn(async move {
            // 1. Send the partial chunk.
            let _ = tx.send(StreamChunk::TextDelta("partial".into())).await;

            // 2. Wait until `collect_stream` has actually consumed it
            //    (signalled by the TextDelta event reaching the sink).
            //    Was: sleep(50ms) — fine on a laptop, racy on macOS CI.
            sink_for_producer
                .wait_for(std::time::Duration::from_secs(5), |ev| {
                    matches!(
                        ev,
                        crate::engine::EngineEvent::TextDelta { text } if text == "partial"
                    )
                })
                .await
                .expect("consumer should emit TextDelta within 5s");

            // 3. Now safe to cancel: we know `partial` is in the result.
            cancel_clone.cancel();

            // 4. Try to send another chunk after cancel — it should
            //    NOT appear in the final result. No sleep needed: the
            //    main task's `collect_stream.await` will have returned
            //    by the time we reach the assertions, so the post-
            //    cancel send races nothing.
            let _ = tx.send(StreamChunk::TextDelta(" ignored".into())).await;
        });

        let result = collect_stream(
            &mut rx,
            sink.as_ref(),
            &cancel,
            &tools,
            &tools.get_definitions(&[], &[]),
            &SkillToolScope::new(),
            || TrustMode::Auto,
            tmp.path(),
            true,
        )
        .await;

        assert!(result.interrupted);
        assert!(result.network_error.is_none());
        // Partial text should be captured up to cancellation.
        assert!(result.text.contains("partial"));
        // Defensive: the post-cancel send must not leak into result.text.
        assert!(
            !result.text.contains("ignored"),
            "post-cancel chunk leaked into result.text: {:?}",
            result.text
        );
    }

    // ── Network errors ───────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_network_error_preserves_partial() {
        let result = run_collect(
            vec![
                StreamChunk::TextDelta("partial response".into()),
                StreamChunk::NetworkError("connection reset".into()),
            ],
            None,
        )
        .await;

        assert!(!result.interrupted);
        assert_eq!(result.network_error.as_deref(), Some("connection reset"));
        assert_eq!(result.text, "partial response");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_network_error_with_no_text() {
        let result = run_collect(vec![StreamChunk::NetworkError("timeout".into())], None).await;

        assert!(result.text.is_empty());
        assert!(result.network_error.is_some());
    }

    // ── A reply that repeats itself ──────────────────────────────

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collect_stream_stops_a_reply_that_repeats_itself() {
        let sentence = "The parser reads one token and then it reads the next token. ";
        let chunks = (0..40)
            .map(|_| StreamChunk::TextDelta(sentence.to_string()))
            .chain([StreamChunk::Done(TokenUsage::default())])
            .collect();
        let result = run_collect(chunks, None).await;

        let excerpt = result.repeated.expect("the repeat is noticed");
        assert!(!excerpt.is_empty());
        assert!(sentence.repeat(40).contains(&excerpt), "{excerpt}");
        assert!(!result.interrupted);
        assert!(result.network_error.is_none());
        assert!(
            result.text.len() < sentence.len() * 40,
            "reading stops before the stream ends"
        );
    }

    #[test]
    fn a_reply_cut_off_in_its_reasoning_is_told_to_reason_less() {
        let in_reasoning = cut_off_reply_nudge(true);
        let in_text = cut_off_reply_nudge(false);
        assert!(
            in_reasoning.contains("Reason much more briefly"),
            "{in_reasoning}"
        );
        assert!(
            in_text.contains("Continue from where it stopped"),
            "{in_text}"
        );
        assert!(!in_text.contains("reasoning"), "{in_text}");
    }

    // ── Skill tool scope ─────────────────────────────────────────

    fn activate(id: &str, skill: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            function_name: "ActivateSkill".to_string(),
            arguments: serde_json::json!({ "skill_name": skill }).to_string(),
            thought_signature: None,
        }
    }

    /// A registry with one skill that limits the tools and one that doesn't.
    fn tools_with_skills(root: &Path) -> ToolRegistry {
        use crate::skills::{Skill, SkillMeta, SkillSource};
        let mut tools = test_tools(root);
        tools.skill_registry.insert(Skill {
            meta: SkillMeta {
                name: "scoped".to_string(),
                description: "Scoped".to_string(),
                tags: vec![],
                when_to_use: None,
                allowed_tools: vec!["Read".to_string()],
                user_invocable: true,
                argument_hint: None,
                source: SkillSource::BuiltIn,
                path: None,
            },
            content: "scoped content".to_string(),
        });
        tools
            .skill_registry
            .add_builtin("unscoped", "Unscoped", None, "unscoped content");
        tools
    }

    fn notices(sink: &TestSink) -> Vec<String> {
        sink.events()
            .into_iter()
            .filter_map(|event| match event {
                EngineEvent::Info { message } => Some(message),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn activating_a_scoped_skill_restricts_the_tools_and_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let tools = tools_with_skills(tmp.path());
        let sink = TestSink::new();
        let mut scope = SkillToolScope::new();

        update_skill_scope(&sink, &tools, &mut scope, &[activate("t1", "scoped")]);
        assert!(scope.is_active());
        assert!(scope.check_tool_call("Write").is_some());
        let said = notices(&sink);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("tool set restricted"), "{said:?}");

        // A skill without a tool list lifts it again.
        update_skill_scope(&sink, &tools, &mut scope, &[activate("t2", "unscoped")]);
        assert!(!scope.is_active());
        let said = notices(&sink);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[1].contains("full tool set restored"), "{said:?}");
    }

    #[test]
    fn calls_that_leave_the_scope_alone_say_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let tools = tools_with_skills(tmp.path());
        let sink = TestSink::new();
        let mut scope = SkillToolScope::new();
        let read = ToolCall {
            id: "t1".to_string(),
            function_name: "Read".to_string(),
            arguments: "not json".to_string(),
            thought_signature: None,
        };

        update_skill_scope(
            &sink,
            &tools,
            &mut scope,
            &[read, activate("t2", "no-such-skill")],
        );
        assert!(!scope.is_active());
        assert!(notices(&sink).is_empty());
    }

    // ── A batch under a skill that only reads through Bash ──

    /// A sink that acts on each event as it comes, in place of a person.
    struct OnEvent<F>(F);
    impl<F: Fn(&EngineEvent) + Send + Sync> EngineSink for OnEvent<F> {
        fn emit(&self, event: EngineEvent) {
            (self.0)(&event);
        }
    }

    /// Run `[Bash command, Write a.txt, Write b.txt]` under a skill that lists
    /// `Write` and `Grep`, and `on_event` with each event; gives the results
    /// as the model reads them, and the project.
    async fn run_mixed_batch(
        command: &str,
        cancel: CancellationToken,
        follows: Option<&crate::trust::FollowedMode>,
        on_event: impl Fn(&EngineEvent) + Send + Sync,
    ) -> (Vec<String>, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let config = KodaConfig::default_for_testing(crate::config::ProviderType::LMStudio);
        let db = Database::open(&home.path().join("koda.db")).await.unwrap();
        let session = db.create_session("koda", &root).await.unwrap();
        let mut tools = tools_with_skills(&root);
        tools.set_shell_search(true);
        let mut skill = tools.skill_registry.get("scoped").unwrap().clone();
        skill.meta.allowed_tools = vec!["Write".into(), "Grep".into()];
        tools.skill_registry.insert(skill);
        let mut scope = SkillToolScope::new();
        update_skill_scope(
            &TestSink::new(),
            &tools,
            &mut scope,
            &[activate("t0", "scoped")],
        );

        let sink = OnEvent(on_event);
        let cache = crate::sub_agent_cache::SubAgentCache::new();
        let bg_agents = std::sync::Arc::new(crate::child_agent::ChildAgentRegistry::new());
        let allows = crate::trust::SessionAllows::default();
        let mut turn = crate::turn_context::TurnContext::new(
            &root,
            &config,
            &db,
            &session,
            &sink,
            cancel,
            &cache,
            &bg_agents,
            TrustMode::Auto,
            &tools,
            &allows,
        );
        turn.follows = follows;
        let call = |id: &str, name: &str, args: serde_json::Value| ToolCall {
            id: id.into(),
            function_name: name.into(),
            arguments: args.to_string(),
            thought_signature: None,
        };
        let write = |id: &str, file: &str| {
            call(
                id,
                "Write",
                serde_json::json!({"file_path": file, "content": "x"}),
            )
        };
        let calls = [
            call("bash", "Bash", serde_json::json!({"command": command})),
            write("a", "a.txt"),
            write("b", "b.txt"),
        ];
        // The reply that made the calls, which their results are read with.
        let made = serde_json::to_string(&calls).unwrap();
        let reply = db
            .insert_message(&session, &Role::Assistant, None, Some(&made), None, None)
            .await
            .unwrap();
        db.mark_message_complete(reply).await.unwrap();
        let (_tx, mut commands) = mpsc::channel(1);
        let mut steers = Vec::new();
        run_batch(
            &calls,
            &scope,
            &turn,
            crate::turn_context::ToolExecutionContext::new(&turn, None),
            &mut CommandInbox::new(&mut commands, &mut steers),
        )
        .await
        .unwrap();
        let results = db.load_all_messages(&session).await.unwrap();
        let results = results
            .into_iter()
            .filter(|message| message.role == Role::Tool)
            .map(|message| message.content.unwrap_or_default())
            .collect();
        (results, project)
    }

    /// The user stops the turn while the command runs: the edits after it,
    /// a group of their own, don't start, and each call is answered once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_during_a_read_only_command_starts_no_edit_after_it() {
        if !crate::sandbox::is_available() {
            koda_sandbox::skip_test("no kernel sandbox to hold the command");
            return;
        }
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (results, project) = run_mixed_batch("sleep 600", cancel, None, move |event| {
            if matches!(event, EngineEvent::ToolCallStart { id, .. } if id == "bash") {
                stop.cancel();
            }
        })
        .await;
        for file in ["a.txt", "b.txt"] {
            assert!(!project.path().join(file).exists(), "{file} was written");
        }
        assert_eq!(results.len(), 3, "one result a call: {results:?}");
        for result in results {
            assert!(result.contains("stopped the turn"), "{result}");
        }
    }

    /// A background agent's session switches to Plan while the command runs:
    /// the edits after it are judged in Plan, as each call is in the mode it
    /// starts in.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_switch_to_plan_during_a_read_only_command_refuses_the_edits_after_it() {
        if !crate::sandbox::is_available() {
            koda_sandbox::skip_test("no kernel sandbox to hold the command");
            return;
        }
        let session = crate::trust::new_shared_trust(TrustMode::Auto);
        let follows = crate::trust::FollowedMode::new(TrustMode::Auto, Some(session.clone()));
        let (results, project) = run_mixed_batch(
            "echo read",
            CancellationToken::new(),
            Some(&follows),
            move |event| {
                if matches!(event, EngineEvent::ToolCallResult { id, .. } if id == "bash") {
                    crate::trust::set_trust(&session, TrustMode::Plan);
                }
            },
        )
        .await;
        for file in ["a.txt", "b.txt"] {
            assert!(!project.path().join(file).exists(), "{file} was written");
        }
        assert_eq!(results.len(), 3, "one result a call: {results:?}");
        assert!(results[0].contains("read"), "{results:?}");
        for result in &results[1..] {
            assert_eq!(result, crate::trust::PLAN_BLOCKED_MESSAGE);
        }
    }
}
