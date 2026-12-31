//! Protocol types for engine ↔ client communication.
//!
//! These types form the contract between the Koda engine and any client surface.
//! They are serde-serializable so they can be sent over in-process channels
//! (the TUI) or projected onto the client protocol by `koda-server`.
//!
//! ## Design
//!
//! - **Engine as a Library, Not a Process**: The engine communicates
//!   exclusively through these enums. Zero terminal IO in the engine crate.
//! - **Async Approval Flow**: `ApprovalRequest` / `ApprovalResponse` is
//!   async request/response, not a blocking call. Works identically over
//!   in-process channels or network transport.
//!
//! ### Principles
//!
//! - **Semantic, not presentational**: Events describe *what happened*, not
//!   *how to render it*. The client decides formatting.
//! - **Bidirectional**: The engine emits `EngineEvent`s and accepts `EngineCommand`s.
//!   Some commands (like approval) are request/response pairs.
//! - **Serde-first**: All types derive `Serialize`/`Deserialize` for future
//!   wire transport.

use koda_protocol::turn::UserInput;
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ── Engine → Client ──────────────────────────────────────────────────────

/// Events emitted by the engine to the client.
///
/// The client is responsible for rendering these events appropriately
/// for its medium (terminal, GUI, JSON stream, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EngineEvent {
    // ── Streaming LLM output ──────────────────────────────────────────
    /// A chunk of streaming text from the LLM response.
    TextDelta {
        /// The text chunk.
        text: String,
    },

    /// The LLM finished streaming text. Flush any buffered output.
    TextDone {
        /// Whether the same response asked for tool calls, when its stream
        /// ended as it should: the text was then a note on the way
        /// (Codex's `commentary`) rather than the answer (`final_answer`).
        /// `None` when the stream was cut short, or the provider declined
        /// the request partway.
        #[serde(default)]
        tools_follow: Option<bool>,
    },

    /// The LLM started a thinking/reasoning block.
    ThinkingStart,

    /// A chunk of thinking/reasoning content.
    ThinkingDelta {
        /// The thinking text chunk.
        text: String,
    },

    /// The thinking/reasoning block finished.
    ThinkingDone,

    /// The LLM response section is starting (shown after thinking ends).
    ResponseStart,

    // ── Tool execution ────────────────────────────────────────────────
    /// A tool call is about to be executed.
    ToolCallStart {
        /// Unique ID for this tool call (from the LLM).
        id: String,
        /// Tool name (e.g., "Bash", "Read", "Edit").
        name: String,
        /// Tool arguments as JSON.
        args: Value,
        /// Whether this is a sub-agent's tool call.
        is_sub_agent: bool,
        /// What an `Edit` or `Write` will change, worked out before it
        /// runs, whether or not anyone is asked about it, as Codex's
        /// `fileChange` item carries its changes from the start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<crate::preview::DiffPreview>,
    },

    /// A tool call ended, however it ended: every [`Self::ToolCallStart`]
    /// gets one, sub-agents' calls included.
    ToolCallResult {
        /// Matches the `id` from `ToolCallStart`.
        id: String,
        /// Tool name.
        name: String,
        /// What the model reads: the tool's output, or why it didn't run.
        output: String,
        /// How the call ended.
        outcome: ToolOutcome,
        /// The exit code of the command a `Bash` call ran, once
        /// it exited, as Codex's `commandExecution` item has its `exitCode`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// How long the tool ran, in milliseconds, not counting a wait for
        /// approval, as Codex's items have `durationMs`. `None` for a call
        /// that never ran.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },

    /// A line of streaming output from a tool (currently Bash only).
    ///
    /// Emitted as each line arrives from stdout/stderr, before `ToolCallResult`.
    /// Clients can render these in real-time for a "live terminal" feel.
    ToolOutputLine {
        /// Matches the `id` from `ToolCallStart`.
        id: String,
        /// The output line (no trailing newline).
        line: String,
        /// Whether this line came from stderr.
        is_stderr: bool,
    },

    // ── Sub-agent delegation ──────────────────────────────────────────
    /// A sub-agent is being invoked.
    SubAgentStart {
        /// Name of the sub-agent being invoked.
        agent_name: String,
    },
    /// A sub-agent's run has its thread, as a Codex child has its own
    /// thread: its events from here on are that thread's turn, which the
    /// server sends under the thread's own id. Sent once per run, after
    /// [`Self::SubAgentStart`]; a run answered from the cache has none.
    SubAgentThread {
        /// The sub-agent's own thread.
        thread_id: String,
        /// Its name (`explore`, `task`, ...).
        agent_name: String,
        /// What it was asked, its turn's prompt.
        prompt: String,
        /// The call that started a blocking run, whose id its turn has; a
        /// background run outlives its call and has none.
        call_id: Option<String>,
        /// The context window it runs with, which its thread's token usage
        /// reports, as each Codex thread's does: a client can see a
        /// sub-agent running on a smaller window than its thread.
        context_window: usize,
    },
    /// A sub-agent's run that had a thread ([`Self::SubAgentThread`])
    /// ended: its turn ends with it.
    SubAgentEnd {
        /// How it ended.
        reason: TurnEndReason,
    },

    // ── Review (`review/start`) ───────────────────────────────────────
    /// A review began, Codex's `EnteredReviewMode` item. The reviewer's
    /// events follow as a sub-agent's, with `id` as their parent.
    ReviewEntered {
        /// The item's id.
        id: String,
        /// What is reviewed, in a few words (Codex's `user_facing_hint`).
        review: String,
    },

    /// The review ended, Codex's `ExitedReviewMode` item.
    ReviewExited {
        /// The item's id.
        id: String,
        /// The review as text ([`crate::review::review_output_text`]).
        review: String,
    },

    /// A sub-agent finished.

    // ── Todo list lifecycle (#1077 Phase A) ───────────────────────
    /// The model called `TodoWrite` and the engine accepted the new
    /// list. Emitted exactly once per accepted call (skipped when the
    /// new list is byte-identical to the previous one — the
    /// dedup-nudge path returns the "unchanged" message to the model
    /// without surfacing a transition to clients).
    ///
    /// Carries the full new list AND a server-computed diff against
    /// the previously persisted list so every client renders the
    /// same animation primitives (added / changed / removed) without
    /// having to maintain its own previous-list snapshot.
    ///
    /// The model owns the list: the engine only surfaces transitions,
    /// the conversation history persists the list, and the system
    /// prompt does not re-inject it.
    TodoUpdate {
        /// The full todo list as written by the model on this call.
        items: Vec<crate::tools::todo::TodoItem>,
        /// Server-computed diff against the previously persisted list
        /// (matched by `content` string). On the first write of a
        /// thread, every item shows up in `added`.
        diff: crate::tools::todo::TodoDiff,
    },

    /// The model created or changed the thread's goal with `CreateGoal`
    /// or `UpdateGoal`.
    GoalUpdated {
        /// The goal now.
        goal: crate::goal::Goal,
    },

    /// Background commands the model started exited by themselves, and the
    /// model is told at this step.
    BackgroundExited {
        /// Each one's process id, command and exit code.
        exits: Vec<(u32, String, Option<i32>)>,
    },

    /// The goal evaluator judged the turn's active goal
    /// (`goal_judge = "evaluator"`). A met or impossible goal's new status
    /// follows as [`EngineEvent::GoalUpdated`].
    GoalJudged {
        /// What it found.
        verdict: crate::goal::GoalVerdict,
        /// Why, if it said.
        reason: Option<String>,
    },

    // ── Child sub-agent lifecycle ──────────────────────────────────
    /// A child sub-agent's status changed.
    ///
    /// Emitted on every transition through [`crate::child_agent::AgentStatus`]
    /// (`Pending` → `Running { iter }` → terminal). Forwarded from the
    /// registry's status queue to the active sink, so any client
    /// (CLI / TUI / headless) sees the same event stream without
    /// having to poll the registry directly.
    ///
    /// Closes the engine/UI boundary leak documented in #1076 — prior to
    /// this variant the TUI was the only client that could see live
    /// status because it shared the process and grabbed
    /// `Arc<ChildAgentRegistry>` straight out of `KodaThread`.
    ///
    /// **PR-A0.5 of #1232**: renamed from `BgTaskUpdate`. The wire tag
    /// (`"type":"bg_task_update"`) is preserved via `#[serde(rename)]`
    /// so headless clients keep parsing the same envelope. The
    /// new `is_background` field defaults to `true` on legacy payloads
    /// for the same reason.
    #[serde(rename = "bg_task_update")]
    ChildTaskUpdate {
        /// Monotonic id assigned at `reserve()` time, stable for the
        /// lifetime of the task.
        task_id: u32,
        /// The agent's name, such as `explore`, so a client can label the
        /// task from its events. Empty in events stored before it was
        /// added.
        #[serde(default)]
        agent_name: String,
        /// Sub-agent invocation id of the spawner, or `None` if the
        /// task was launched from the top-level loop. See
        /// [`crate::child_agent::ChildTaskSnapshot::spawner`].
        spawner: Option<u32>,
        /// `true` if this is a background sub-agent (auto-drains its
        /// result on a future iteration), `false` for foreground
        /// sub-agents (parent awaits inline). Wire-default is `true`
        /// so older clients that never received this field
        /// deserialize as the historical bg-only behavior.
        #[serde(default = "default_is_background_true")]
        is_background: bool,
        /// New status: `Pending`, `Running` once started, then how it
        /// ended. Its steps show as `ChildAgentActivity`.
        status: crate::child_agent::AgentStatus,
    },

    /// Live activity from inside a running child agent (foreground or
    /// background sub-agent).
    ///
    /// **#1201 B**: pre-this-event the parent's TUI had no live signal
    /// from inside a bg agent — only `ChildTaskUpdate` heartbeats
    /// (`Running { iter: N }`), which tell you "still going" but not
    /// "doing what". The narrative trace shipped via `BufferingSink`
    /// only surfaced at result-injection time.
    ///
    /// **PR-A0 of #1232 § 1**: renamed from `BgChildActivity`. The
    /// underlying mechanism is identical — pushed onto the registry's
    /// status-event queue and forwarded to the active sink — but the
    /// type name no longer pretends bg is the only valid source.
    /// Foreground sub-agent routing through this event is the actual
    /// behavior change in PR-A; PR-A0 is just the rename so the type
    /// stops lying. Today every emit site still passes
    /// `is_background: true`.
    ///
    /// Wire format (`"type":"bg_child_activity"`) is preserved via
    /// `#[serde(rename)]` so headless clients keep parsing the
    /// same envelope. PR-A will revisit the wire tag once fg actually
    /// flows through here.
    ///
    /// `ChildAgentActivity` is the live tap: each interesting event
    /// inside the child agent (tool start/end, info line) fans out
    /// to the parent's sink as soon as it happens, so the parent's
    /// TUI can render a Gemini-style activity feed under the child's
    /// spawn cell. The post-completion narrative trace via
    /// `BufferingSink` is still emitted (and is still authoritative
    /// for the persisted transcript) — this event is purely for
    /// real-time UX.
    #[serde(rename = "bg_child_activity")]
    ChildAgentActivity {
        /// Matches the `task_id` from `ChildTaskUpdate` for the same
        /// running task. For foreground sub-agents (PR-A) this will
        /// be a synthetic id assigned at dispatch time.
        task_id: u32,
        /// Sub-agent invocation id of the spawner, or `None` for
        /// top-level-spawned tasks. Mirrors `ChildTaskUpdate.spawner`.
        spawner: Option<u32>,
        /// `true` if the child runs as a background task (today: all
        /// emit sites). `false` reserved for foreground sub-agents
        /// in PR-A. Wire-default is `true` so older clients that
        /// never received this field deserialize as the historical
        /// behavior.
        #[serde(default = "default_is_background_true")]
        is_background: bool,
        /// What just happened inside the child agent.
        kind: ChildAgentActivityKind,
    },

    // ── Approval flow ─────────────────────────────────────────────────
    /// The engine needs user approval before executing a tool.
    ///
    /// The client must respond with `EngineCommand::ApprovalResponse`
    /// matching the same `id`.
    ApprovalRequest {
        /// Unique ID for this approval request.
        id: String,
        /// The tool call it is about.
        tool_call_id: String,
        /// Tool name requiring approval.
        tool_name: String,
        /// Human-readable description of the action.
        detail: String,
        /// The command it would run, for a `Bash` call.
        #[serde(default)]
        command: Option<Box<crate::tools::ApprovalCommand>>,
        /// The message it would send to another thread, for a call that does.
        #[serde(default)]
        message: Option<Box<koda_protocol::message::ThreadMessageRequest>>,
        /// The closed files or folder it would open to the thread, for a call
        /// that asks for one.
        #[serde(default)]
        folders: Option<Box<koda_protocol::folders::FolderAccessRequest>>,
        /// The Mac's own apps it would open to the thread, for a call that reads
        /// one.
        #[serde(default)]
        mac_apps: Option<Box<koda_protocol::mac_apps::MacAppsRequest>>,
        /// Structured diff preview (rendered by the client).
        preview: Option<crate::preview::DiffPreview>,
        /// The classified effect that triggered confirmation.
        effect: crate::tools::ToolEffect,
        /// Whether the client may answer
        /// [`ApprovalDecision::ApproveForSession`]: only for local changes
        /// inside the project (see [`crate::trust::thread_allow_keys`]).
        allow_for_session: bool,
        /// The folder a "for the thread" answer covers: the notes vault,
        /// for an edit there, as Codex's `grant_root`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant_root: Option<std::path::PathBuf>,
    },

    /// The model needs a clarifying answer from the user before proceeding.
    ///
    /// The client must respond with `EngineCommand::AskUserResponse`
    /// matching the same `id`. The answer is returned to the model as the
    /// tool result, so inference can continue.
    AskUserRequest {
        /// Unique ID for this request.
        id: String,
        /// The `AskUser` call that asks.
        tool_call_id: String,
        /// The question to ask.
        question: String,
        /// Optional answer choices (empty = freeform).
        options: Vec<koda_protocol::item::UserInputOption>,
    },

    /// An action was refused by the mode, Plan's read-only rule (shown but not executed).
    ActionBlocked {
        /// The tool call that was blocked.
        tool_call_id: String,
        /// Tool name that was blocked.
        tool_name: String,
        /// Description of the blocked action.
        detail: String,
        /// Diff preview (if applicable).
        preview: Option<crate::preview::DiffPreview>,
    },

    // ── Thread metadata ──────────────────────────────────────────────
    /// Context window usage updated after assembling messages.
    ///
    /// Emitted once per inference turn so the client can display
    /// context percentage and trigger auto-compaction without reading
    /// engine-internal global state.
    ContextUsage {
        /// Tokens used in the current context window.
        used: usize,
        /// Maximum context window size.
        max: usize,
    },

    /// What the `ScheduleJob` call `id` did to a job, for its card. Comes before
    /// the call's result.
    JobChanged {
        /// Matches the `id` from `ToolCallStart`.
        id: String,
        /// The job before and after.
        change: Box<koda_protocol::job::JobChange>,
    },

    /// Where the message that call `id` sent to another thread went. Comes
    /// before the call's result.
    MessageSent {
        /// Matches the `id` from `ToolCallStart`.
        id: String,
        /// Where it went.
        sent: Box<koda_protocol::message::SentThreadMessage>,
    },

    /// What call `id` read from one of the Mac's own apps. Comes before the
    /// call's result.
    MacAppRead {
        /// Matches the `id` from `ToolCallStart`.
        id: String,
        /// How much, from where, and which provider's model read it.
        reading: Box<koda_protocol::mac_apps::MacAppReading>,
    },

    /// The commands the second model held back that the user can still allow,
    /// whole ([`crate::auto_review::Reviews::held`]).
    HeldBack {
        /// The commands, the newest last.
        commands: Vec<koda_protocol::turn::HeldBackCommand>,
    },

    /// What the request about to be sent fills the window with, by
    /// category, measured as it was assembled: `thread/context/read`
    /// answers with the latest during a turn.
    ContextBreakdown {
        /// The request, broken down.
        breakdown: koda_protocol::context::ContextBreakdown,
    },

    /// The provider's count of the request the latest
    /// [`Self::ContextBreakdown`] measured, and of its reply, once the call
    /// has returned: what calibrates that breakdown's estimates, and what
    /// the reply added since.
    ContextCounted {
        /// Input tokens, cached ones included.
        input_tokens: u64,
        /// The reply's tokens.
        output_tokens: u64,
    },

    /// The server's real context window differs from the one Koda assumed,
    /// learned from a request it refused.
    ///
    /// The engine uses `tokens` for the rest of the turn. Clients that keep
    /// a config across turns (the TUI) adopt it too; the notice for the user
    /// arrives as a separate `Info` / `Warn`.
    ContextWindowChanged {
        /// The server's context window, in tokens.
        tokens: usize,
    },

    /// Progress/status update for the persistent status bar.
    StatusUpdate {
        /// Current model identifier.
        model: String,
        /// Current provider name.
        provider: String,
        /// Context window usage (0.0–1.0).
        context_pct: f64,
        /// Current approval mode label.
        approval_mode: String,
        /// Number of in-flight tool calls.
        active_tools: usize,
    },

    /// Context was compacted, or a compaction was tried.
    ///
    /// `notice` is the line a person reads, if the step has one.
    Compaction {
        /// What set it off.
        trigger: CompactionTrigger,
        /// How far it got.
        status: CompactionStatus,
        /// What a text client shows for this step.
        notice: Option<Notice>,
    },

    /// A model call failed or came back empty and will be tried again.
    Retry {
        /// Why the call is being retried.
        reason: RetryReason,
        /// The attempt that just failed, counting from 1.
        attempt: u32,
        /// How many attempts the call gets in total.
        max_attempts: u32,
        /// How long the engine waits before the next attempt.
        delay_ms: u64,
        /// What a text client shows for this step.
        notice: Option<Notice>,
    },

    /// The loop guard saw the model repeating itself.
    LoopGuard {
        /// What the guard did about it.
        action: LoopGuardAction,
        /// What the model repeated.
        detail: String,
        /// What a text client shows for this step.
        notice: Option<Notice>,
    },

    /// Tokens one model call used, for the turn's meter.
    ///
    /// Sent by the main loop, compaction and sub-agents. [`TurnMeter`] sums
    /// these into [`EngineEvent::TurnSummary`] and passes them on.
    ///
    /// [`TurnMeter`]: crate::engine::sink::TurnMeter
    ModelUsage {
        /// Tokens the provider reported for the call.
        usage: UsageTotals,
    },

    /// What a turn used, however it ended. Emitted just before `TurnEnd`.
    ///
    /// Counts this turn only, sub-agents and compaction included, so a
    /// resumed thread's earlier turns aren't in it. A call cut off before
    /// the provider reported usage counts for nothing.
    TurnSummary {
        /// Matches the `turn_id` from `TurnStart`.
        turn_id: String,
        /// Tokens and model calls.
        usage: UsageTotals,
        /// Wall-clock time of the turn in milliseconds.
        elapsed_ms: u64,
    },

    /// Spinner/progress indicator (presentational hint).
    ///
    /// Clients may render this as a terminal spinner, a status bar update,
    /// or ignore it entirely. The ratatui TUI uses the status bar instead.
    SpinnerStart {
        /// Status message to display.
        message: String,
    },

    /// Stop the spinner (presentational hint).
    ///
    /// See `SpinnerStart` — clients may ignore this.
    SpinnerStop,

    // ── Turn lifecycle ─────────────────────────────────────────────────
    /// An inference turn is starting.
    ///
    /// Emitted at the beginning of `inference_loop()`. Clients can use this
    /// to lock input, start timers, or update status indicators.
    TurnStart {
        /// Unique identifier for this turn.
        turn_id: String,
    },

    /// What was sent with [`EngineCommand::QueueNext`] reached the model:
    /// it was saved as one user message ahead of the next call. A message a
    /// turn ends without delivering gets no such event.
    SteerDelivered {
        /// Each message's parts, oldest first, as the client sent them. The
        /// model's message joins their texts with a blank line.
        inputs: Vec<Vec<UserInput>>,
    },

    /// An inference turn has ended.
    ///
    /// Emitted when `inference_loop()` completes. Clients can use this to
    /// unlock input, drain type-ahead queues, or update status.
    TurnEnd {
        /// Matches the `turn_id` from `TurnStart`.
        turn_id: String,
        /// Why the turn ended.
        reason: TurnEndReason,
    },

    /// The engine's iteration hard cap was reached.
    ///
    /// The client must respond with `EngineCommand::LoopDecision`.
    /// Until the client responds, the inference loop is paused.
    LoopCapReached {
        /// Unique ID for this request.
        id: String,
        /// The iteration cap that was hit.
        cap: u32,
        /// Recent tool names for context.
        recent_tools: Vec<String>,
    },

    // ── Messages ──────────────────────────────────────────────────────
    /// Informational message (not from the LLM).
    Info {
        /// The informational message.
        message: String,
    },

    /// Warning message.
    Warn {
        /// The warning message.
        message: String,
    },

    /// Error message.
    Error {
        /// The error message.
        message: String,
    },
}

impl EngineEvent {
    /// The plain `Info` or `Warn` a typed state event reads as, for clients
    /// that show lines of text. `None` for every other event, and for a
    /// typed step with nothing to show.
    pub fn notice(&self) -> Option<EngineEvent> {
        let notice = match self {
            Self::Compaction { notice, .. }
            | Self::Retry { notice, .. }
            | Self::LoopGuard { notice, .. } => notice.as_ref()?,
            _ => return None,
        };
        Some(match notice {
            Notice::Info(message) => Self::Info {
                message: message.clone(),
            },
            Notice::Warn(message) => Self::Warn {
                message: message.clone(),
            },
        })
    }
}

/// A line of text that goes with a typed state event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// Shown like [`EngineEvent::Info`].
    Info(String),
    /// Shown like [`EngineEvent::Warn`].
    Warn(String),
}

/// How a tool call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    /// The tool did what was asked.
    Success,
    /// It failed: bad arguments, an execution error, a timeout, or a command
    /// that exited non-zero.
    Error,
    /// It never ran: refused at an approval, by plan mode or by a
    /// sub-agent's limits.
    Declined,
    /// The turn was stopped before or while it ran.
    Cancelled,
}

impl ToolOutcome {
    /// Whether the tool ran: [`Self::Success`] or [`Self::Error`].
    pub fn ran(self) -> bool {
        matches!(self, Self::Success | Self::Error)
    }
}

impl From<bool> for ToolOutcome {
    fn from(success: bool) -> Self {
        if success { Self::Success } else { Self::Error }
    }
}

/// The protocol's own enum (`koda_protocol::item::CompactionTrigger`), as [`TrustMode`](crate::trust::TrustMode) is:
/// core and the wire use one type where the two were the same.
pub use koda_protocol::item::CompactionTrigger;

/// How far a compaction got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CompactionStatus {
    /// Summarizing has begun. One of the other statuses follows.
    Started {
        /// Context used when it began, where the trigger measured it.
        context_percent: Option<usize>,
    },
    /// History was replaced.
    Completed {
        /// Rows taken out of the context (tool results, for `idle`).
        messages_removed: usize,
        /// Estimated size of the summary. `None` when there is no summary.
        summary_tokens: Option<usize>,
        /// Of those rows, the oldest that the summary was written without.
        messages_uncovered: usize,
    },
    /// A precondition stopped it, and nothing changed.
    Skipped {
        /// `pending_tool_calls`, `too_short` or `history_too_large`.
        reason: String,
    },
    /// The summary call failed, and nothing changed.
    Failed {
        /// What went wrong.
        error: String,
    },
}

/// The protocol's own enum (`koda_protocol::server::RetryReason`), as [`TrustMode`](crate::trust::TrustMode) is:
/// core and the wire use one type where the two were the same.
pub use koda_protocol::server::RetryReason;

/// The protocol's own enum (`koda_protocol::turn::LoopGuardAction`), as [`TrustMode`](crate::trust::TrustMode) is:
/// core and the wire use one type where the two were the same.
pub use koda_protocol::turn::LoopGuardAction;

/// Token and call counts, for one model call or added up over a turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UsageTotals {
    /// Input tokens.
    pub prompt_tokens: i64,
    /// Output tokens.
    pub completion_tokens: i64,
    /// Input tokens read from the provider's cache.
    pub cache_read_tokens: i64,
    /// Input tokens written to the provider's cache.
    pub cache_creation_tokens: i64,
    /// Tokens used for reasoning.
    pub thinking_tokens: i64,
    /// Model calls that finished.
    pub api_calls: i64,
    /// Input tokens with the cached ones: what the calls put in the context
    /// window, as [`LlmProvider::context_tokens`] reads the provider's
    /// report. Anthropic leaves cached tokens out of `prompt_tokens`; the
    /// others count them in. Zero when unknown.
    ///
    /// [`LlmProvider::context_tokens`]: crate::providers::LlmProvider::context_tokens
    pub context_tokens: i64,
    /// Searches run on the provider's servers, which it bills apart from
    /// tokens: a `WebSearch` call's on a Claude model, as Claude Code
    /// counts `webSearchRequests`.
    #[serde(default)]
    pub web_search_requests: i64,
}

impl UsageTotals {
    /// One finished call, read with its provider's rule for cached tokens.
    pub fn of_call(
        provider: &dyn crate::providers::LlmProvider,
        usage: &crate::providers::TokenUsage,
    ) -> Self {
        Self {
            context_tokens: provider.context_tokens(usage),
            ..usage.into()
        }
    }

    /// Input tokens with the cached ones: `context_tokens` when the
    /// provider's rule gave it, `prompt_tokens` otherwise.
    pub fn input_tokens(&self) -> i64 {
        if self.context_tokens > 0 {
            self.context_tokens
        } else {
            self.prompt_tokens
        }
    }

    /// Add `other` to these totals.
    pub fn add(&mut self, other: &Self) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_creation_tokens += other.cache_creation_tokens;
        self.thinking_tokens += other.thinking_tokens;
        self.api_calls += other.api_calls;
        self.context_tokens += other.context_tokens;
        self.web_search_requests += other.web_search_requests;
    }
}

impl From<&crate::providers::TokenUsage> for UsageTotals {
    /// One finished call.
    fn from(usage: &crate::providers::TokenUsage) -> Self {
        Self {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_creation_tokens: usage.cache_creation_tokens,
            thinking_tokens: usage.thinking_tokens,
            api_calls: 1,
            context_tokens: 0,
            web_search_requests: 0,
        }
    }
}

impl From<&koda_state::thread_store::ThreadUsage> for UsageTotals {
    fn from(usage: &koda_state::thread_store::ThreadUsage) -> Self {
        Self {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_creation_tokens: usage.cache_creation_tokens,
            thinking_tokens: usage.thinking_tokens,
            api_calls: usage.api_calls,
            context_tokens: 0,
            web_search_requests: 0,
        }
    }
}

/// What kind of activity happened inside a running background sub-agent.
///
/// **#1201 B**: deliberately a small, fixed set rather than "forward
/// every `EngineEvent`". The parent's TUI is rendering a *summary*
/// of child activity, not replaying the child's full event stream;
/// most events (streaming text deltas, thinking deltas, status
/// updates) would be noise at this granularity.
///
/// Wire format is `snake_case` with an internal `kind` tag, matching
/// the convention for [`TurnEndReason`] and
/// [`crate::child_agent::AgentStatus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ChildAgentActivityKind {
    /// The child started a tool call.
    ///
    /// `summary` is a pre-truncated one-line description suitable
    /// for direct render (e.g. `"Read src/auth.rs"`, `"Bash cargo
    /// test"`). Computed at emit time so every client renders the
    /// same string without having to know the per-tool argument
    /// schema.
    ToolStart {
        /// Tool name (matches `EngineEvent::ToolCallStart.name`).
        tool_name: String,
        /// Pre-truncated one-line summary suitable for direct render.
        summary: String,
    },
    /// The child's tool call completed.
    ///
    /// Output is intentionally NOT included — it can be arbitrarily
    /// large and the parent's TUI is rendering a feed, not a
    /// transcript. The model's narrative trace via `BufferingSink`
    /// remains the authoritative record.
    ToolEnd {
        /// Tool name (matches `EngineEvent::ToolCallStart.name`).
        tool_name: String,
        /// Whether the tool succeeded. Best-effort classification
        /// at the emit site by inspecting the result string for an
        /// error-marker prefix; not load-bearing for correctness.
        success: bool,
    },
    /// An informational line from inside the child.
    ///
    /// These pass through verbatim from `EngineEvent::Info` so the
    /// child agent's own status messages (cache hit, rate limit,
    /// etc.) surface in the parent's feed.
    Info {
        /// The info line, rendered as-is.
        message: String,
    },
}

/// Serde default for the `is_background` field on
/// [`EngineEvent::ChildAgentActivity`]. Returns `true` so older wire
/// payloads that pre-date the field deserialize as the historical
/// behavior (every emit was from a bg agent before PR-A).
fn default_is_background_true() -> bool {
    true
}

/// Why an inference turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TurnEndReason {
    /// The LLM produced a final text response (no more tool calls).
    Complete,
    /// The user or system cancelled the turn.
    Cancelled,
    /// The turn failed with an error.
    Error {
        /// The error message.
        message: String,
    },
    /// The turn spent its token budget (`turn_token_budget`) and stopped
    /// before its next model call.
    BudgetSpent {
        /// What the user is told.
        message: String,
    },
    /// The provider's safety checks declined the turn's request (the
    /// Claude API's `refusal`).
    Declined {
        /// What the user is told.
        message: String,
        /// The policy area the provider named, such as `cyber` or `bio`.
        category: Option<String>,
    },
}

// ── Client → Engine ──────────────────────────────────────────────────────

/// A message for a running turn, read before its next model call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Steer {
    /// Its parts, as a turn's prompt has them.
    pub input: Vec<UserInput>,
    /// What of its text the user typed: a `$name` there picks a skill. One in
    /// the rest is only text, since picking a skill is the user's to do: what
    /// they quote or paste, a review's finding, another agent's message.
    #[serde(default)]
    pub typed: String,
}

impl Steer {
    /// A message none of which the user typed.
    pub fn untyped(input: Vec<UserInput>) -> Self {
        Self {
            input,
            typed: String::new(),
        }
    }
}

impl From<&str> for Steer {
    fn from(text: &str) -> Self {
        Self {
            input: vec![UserInput::text(text)],
            typed: text.to_string(),
        }
    }
}

/// Commands sent from the client to the engine.
///
/// Currently consumed variants:
/// - `ApprovalResponse` — during tool confirmation flow
/// - `Interrupt` — during approval waits and inference streaming
/// - `LoopDecision` — when iteration hard cap is reached
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineCommand {
    /// User requested interruption of the current operation.
    ///
    /// Consumed during approval waits. Also triggers `CancellationToken`
    /// for streaming interruption.
    Interrupt,

    /// Response to an `EngineEvent::AskUserRequest`.
    AskUserResponse {
        /// Must match the `id` from the `AskUserRequest`.
        id: String,
        /// The user's answer (empty string = cancelled).
        answer: String,
    },

    /// Response to an `EngineEvent::ApprovalRequest`.
    ApprovalResponse {
        /// Must match the `id` from the `ApprovalRequest`.
        id: String,
        /// The user's decision.
        decision: ApprovalDecision,
    },

    /// Response to an `EngineEvent::LoopCapReached`.
    ///
    /// Tells the engine whether to continue or stop after hitting
    /// the iteration hard cap.
    LoopDecision {
        /// Must match the `id` from the `LoopCapReached`.
        id: String,
        /// Whether to continue or stop.
        action: crate::loop_guard::LoopContinuation,
    },

    /// User typed a message during inference and wants it injected into the
    /// **current** turn before the next provider request.
    ///
    /// The engine batches pending `QueueNext` commands with `\n\n` and inserts
    /// one user message into thread history before each provider request,
    /// reading the files, images and skills they name then.
    /// Waits for approval, an answer or a loop decision keep them, and a final
    /// reply with one pending continues the turn.  One a turn can't deliver
    /// comes back from `KodaThread::take_queued_steers`.  This is the
    /// "mid-turn steer" lane — the TUI's `later_queue` handles the separate
    /// "after this turn" lane entirely on the client side.
    QueueNext {
        /// What the user submitted.
        steer: Steer,
    },

    /// Text from Koda itself for the model, delivered as steering text is,
    /// before the next model call, but not shown as the user's: a goal's
    /// budget is used up, or the user changed its objective. Text the turn
    /// ends without delivering is dropped.
    Notice {
        /// What the model is told.
        text: String,
    },
}

impl EngineCommand {
    /// Stable, payload-free name of this variant.
    ///
    /// **#1232 §6**: pre-fix, `inference.rs` logged unexpected commands
    /// as `Discriminant(2)`, forcing devs to grep the source to map the
    /// integer back to a variant. Naive `{:?}` on `Self` would surface
    /// the variant name but also dump payload fields like
    /// `AskUserResponse.answer` and `QueueNext.steer` — user-typed
    /// content that has no business in a structured log line. This
    /// accessor returns just the variant name so logs stay readable
    /// AND payload-safe.
    ///
    /// Returned strings are stable identifiers — treat them as a
    /// public API for downstream metric/log filters.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Interrupt => "Interrupt",
            Self::AskUserResponse { .. } => "AskUserResponse",
            Self::ApprovalResponse { .. } => "ApprovalResponse",
            Self::LoopDecision { .. } => "LoopDecision",
            Self::QueueNext { .. } => "QueueNext",
            Self::Notice { .. } => "Notice",
        }
    }
}

/// The user's decision on an approval request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Approve and execute the action.
    Approve,
    /// Approve, and don't ask again this thread for the same command or
    /// file. Only valid when the request had `allow_for_session`; otherwise
    /// it counts as [`ApprovalDecision::Approve`].
    ApproveForSession,
    /// Approve, and never ask again for these commands in the repository the
    /// request names ([`crate::saved_commands`]). Where it names none, it
    /// counts as [`ApprovalDecision::ApproveForSession`].
    ApproveForRepository,
    /// Approve, and never ask again in any thread: only for a question about
    /// the Mac's own apps ([`crate::mac_apps`]). A no to any other.
    ApproveAlways,
    /// Reject, and turn the app off for every thread: only for that question, too.
    RejectAlways,
    /// Send the request's message to another thread as the user changed it. A
    /// no to any other request.
    ApproveMessage {
        /// What goes in place of its text.
        text: String,
        /// What goes in place of the user's words, if any do.
        request: Option<String>,
    },
    /// Reject the action (interactive: a human said no).
    Reject,
    /// Reject, and stop: the turn's own call interrupts the turn, and a
    /// sub-agent's stops that sub-agent. Codex's `cancel`.
    Cancel,
    /// Reject with feedback (tells the LLM what to change).
    RejectWithFeedback {
        /// Feedback explaining why the action was rejected.
        feedback: String,
    },
    /// Reject *automatically*, with no human in the loop. Distinct from
    /// [`ApprovalDecision::Reject`] because the model needs to know **why** it was
    /// rejected to act intelligently — a human "no" is a signal to
    /// re-plan or ask, but an auto-reject (e.g. headless mode
    /// refusing destructive ops by policy) is a structural constraint
    /// the model should adapt around for the rest of the thread.
    ///
    /// **#1022 B15**: pre-fix, headless mode emitted `Reject` for
    /// auto-blocked destructive tools, which the model saw as `"User
    /// rejected this action."` — indistinguishable from a real human
    /// reject. The model would then ask the (nonexistent) user how to
    /// proceed, then time out.
    RejectAuto {
        /// Why the action was auto-rejected (surfaced to the model).
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json;

    #[test]
    fn test_ask_user_request_roundtrip() {
        let event = EngineEvent::AskUserRequest {
            id: "ask-1".into(),
            tool_call_id: "call-1".into(),
            question: "Which database?".into(),
            options: vec!["SQLite".into(), "PostgreSQL".into()],
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("ask_user_request"));
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(deserialized, EngineEvent::AskUserRequest { ref question, .. } if question == "Which database?")
        );
    }

    #[test]
    fn test_ask_user_response_roundtrip() {
        let cmd = EngineCommand::AskUserResponse {
            id: "ask-1".into(),
            answer: "SQLite".into(),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(json.contains("ask_user_response"));
        let deserialized: EngineCommand = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(deserialized, EngineCommand::AskUserResponse { ref answer, .. } if answer == "SQLite")
        );
    }

    #[test]
    fn test_engine_event_text_delta_roundtrip() {
        let event = EngineEvent::TextDelta {
            text: "Hello world".into(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("\"type\":\"text_delta\""));
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(matches!(deserialized, EngineEvent::TextDelta { text } if text == "Hello world"));
    }

    #[test]
    fn test_engine_event_tool_call_roundtrip() {
        let event = EngineEvent::ToolCallStart {
            id: "call_123".into(),
            name: "Bash".into(),
            args: serde_json::json!({"command": "cargo test"}),
            is_sub_agent: false,
            preview: None,
        };
        let json = serde_json::to_string(&event).unwrap();
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(matches!(deserialized, EngineEvent::ToolCallStart { name, .. } if name == "Bash"));
    }

    #[test]
    fn test_engine_event_approval_request_roundtrip() {
        let event = EngineEvent::ApprovalRequest {
            id: "approval_1".into(),
            tool_call_id: "call-1".into(),
            tool_name: "Bash".into(),
            detail: "rm -rf node_modules".into(),
            command: None,
            message: None,
            folders: None,
            mac_apps: None,
            preview: None,
            effect: crate::tools::ToolEffect::Destructive,
            allow_for_session: false,
            grant_root: None,
        };
        let json = serde_json::to_string(&event).unwrap();
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            deserialized,
            EngineEvent::ApprovalRequest { tool_name, .. } if tool_name == "Bash"
        ));
    }

    #[test]
    fn test_engine_event_simple_variants_roundtrip() {
        let variants = vec![
            EngineEvent::TextDone { tools_follow: None },
            EngineEvent::ThinkingStart,
            EngineEvent::ThinkingDone,
            EngineEvent::ResponseStart,
            EngineEvent::SpinnerStop,
            EngineEvent::Info {
                message: "hello".into(),
            },
            EngineEvent::Warn {
                message: "careful".into(),
            },
            EngineEvent::Error {
                message: "oops".into(),
            },
        ];
        for event in variants {
            let json = serde_json::to_string(&event).unwrap();
            let _: EngineEvent = serde_json::from_str(&json).unwrap();
        }
    }

    #[test]
    fn test_engine_command_approval_roundtrip() {
        let cmd = EngineCommand::ApprovalResponse {
            id: "approval_1".into(),
            decision: ApprovalDecision::RejectWithFeedback {
                feedback: "use npm ci instead".into(),
            },
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let deserialized: EngineCommand = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            deserialized,
            EngineCommand::ApprovalResponse {
                decision: ApprovalDecision::RejectWithFeedback { .. },
                ..
            }
        ));
    }

    #[test]
    fn test_approval_decision_variants() {
        let decisions = vec![
            ApprovalDecision::Approve,
            ApprovalDecision::Reject,
            ApprovalDecision::RejectWithFeedback {
                feedback: "try again".into(),
            },
            // #1022 B15: new variant for headless / no-human-in-loop
            // auto-rejection. Distinct from `Reject` on the wire so
            // the model can adapt its plan instead of asking a
            // nonexistent user.
            ApprovalDecision::RejectAuto {
                reason: "destructive op blocked by headless policy".into(),
            },
        ];
        for d in decisions {
            let json = serde_json::to_string(&d).unwrap();
            let roundtripped: ApprovalDecision = serde_json::from_str(&json).unwrap();
            assert_eq!(d, roundtripped);
        }
    }

    /// #1022 B15: wire-format guard. The `decision` tag for the new
    /// `RejectAuto` variant must be `"reject_auto"` (snake_case via
    /// `#[serde(rename_all = "snake_case")]`). Renaming this would
    /// break clients silently — they'd see an unknown decision
    /// and fall through to `Reject`, re-introducing the bug.
    #[test]
    fn test_reject_auto_wire_tag_is_snake_case() {
        let d = ApprovalDecision::RejectAuto { reason: "r".into() };
        let json = serde_json::to_string(&d).unwrap();
        assert!(
            json.contains("\"decision\":\"reject_auto\""),
            "expected snake_case tag, got: {json}"
        );
    }

    #[test]
    fn test_turn_lifecycle_roundtrip() {
        let start = EngineEvent::TurnStart {
            turn_id: "turn-1".into(),
        };
        let json = serde_json::to_string(&start).unwrap();
        assert!(json.contains("turn_start"));
        let _: EngineEvent = serde_json::from_str(&json).unwrap();

        let end_complete = EngineEvent::TurnEnd {
            turn_id: "turn-1".into(),
            reason: TurnEndReason::Complete,
        };
        let json = serde_json::to_string(&end_complete).unwrap();
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            deserialized,
            EngineEvent::TurnEnd {
                reason: TurnEndReason::Complete,
                ..
            }
        ));

        let end_error = EngineEvent::TurnEnd {
            turn_id: "turn-2".into(),
            reason: TurnEndReason::Error {
                message: "oops".into(),
            },
        };
        let json = serde_json::to_string(&end_error).unwrap();
        let _: EngineEvent = serde_json::from_str(&json).unwrap();

        let end_cancelled = EngineEvent::TurnEnd {
            turn_id: "turn-3".into(),
            reason: TurnEndReason::Cancelled,
        };
        let json = serde_json::to_string(&end_cancelled).unwrap();
        let _: EngineEvent = serde_json::from_str(&json).unwrap();
    }

    #[test]
    fn test_loop_cap_reached_roundtrip() {
        let event = EngineEvent::LoopCapReached {
            id: "cap-1".into(),
            cap: 200,
            recent_tools: vec!["Bash".into(), "Edit".into()],
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains("loop_cap_reached"));
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            deserialized,
            EngineEvent::LoopCapReached { cap: 200, ref id, .. } if id == "cap-1"
        ));
    }

    #[test]
    fn test_loop_decision_roundtrip() {
        use crate::loop_guard::LoopContinuation;

        let cmd = EngineCommand::LoopDecision {
            id: "cap-1".into(),
            action: LoopContinuation::Continue50,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let deserialized: EngineCommand = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            deserialized,
            EngineCommand::LoopDecision {
                action: LoopContinuation::Continue50,
                ..
            }
        ));

        let cmd_stop = EngineCommand::LoopDecision {
            id: "cap-1".into(),
            action: LoopContinuation::Stop,
        };
        let json = serde_json::to_string(&cmd_stop).unwrap();
        let _: EngineCommand = serde_json::from_str(&json).unwrap();
    }

    #[test]
    fn test_queue_next_roundtrip() {
        let cmd = EngineCommand::QueueNext {
            steer: "also add tests".into(),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(json.contains("\"type\":\"queue_next\""));
        let deserialized: EngineCommand = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(deserialized, EngineCommand::QueueNext { ref steer } if *steer == Steer::from("also add tests"))
        );
    }

    #[test]
    fn test_turn_end_reason_variants() {
        let reasons = vec![
            TurnEndReason::Complete,
            TurnEndReason::Cancelled,
            TurnEndReason::Error {
                message: "failed".into(),
            },
        ];
        for reason in reasons {
            let json = serde_json::to_string(&reason).unwrap();
            let roundtripped: TurnEndReason = serde_json::from_str(&json).unwrap();
            assert_eq!(reason, roundtripped);
        }
    }

    /// #1201 B + PR-A0 of #1232: ChildAgentActivity must roundtrip
    /// cleanly so headless clients see the same wire shape as
    /// the in-process TUI. Tests all three kinds, the envelope, and
    /// the wire-tag preservation (still `bg_child_activity` for back
    /// compat).
    #[test]
    fn test_child_agent_activity_roundtrip() {
        let kinds = vec![
            ChildAgentActivityKind::ToolStart {
                tool_name: "Read".into(),
                summary: "Read src/auth.rs".into(),
            },
            ChildAgentActivityKind::ToolEnd {
                tool_name: "Bash".into(),
                success: true,
            },
            ChildAgentActivityKind::ToolEnd {
                tool_name: "Edit".into(),
                success: false,
            },
            ChildAgentActivityKind::Info {
                message: "  \u{26a1} cache hit".into(),
            },
        ];
        for kind in kinds {
            let json = serde_json::to_string(&kind).unwrap();
            let roundtripped: ChildAgentActivityKind = serde_json::from_str(&json).unwrap();
            assert_eq!(kind, roundtripped);
        }

        // Envelope event — tests the outer EngineEvent serialization
        // including the preserved snake_case type tag
        // ("bg_child_activity") and the new is_background field.
        let event = EngineEvent::ChildAgentActivity {
            task_id: 7,
            spawner: Some(3),
            is_background: true,
            kind: ChildAgentActivityKind::ToolStart {
                tool_name: "Grep".into(),
                summary: "Grep TODO src/".into(),
            },
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(
            json.contains("\"type\":\"bg_child_activity\""),
            "envelope must preserve historical wire tag for headless clients"
        );
        assert!(
            json.contains("\"kind\":\"tool_start\""),
            "inner kind must use snake_case tag"
        );
        assert!(
            json.contains("\"is_background\":true"),
            "is_background must serialize on the wire so future fg emits are distinguishable"
        );
        let deserialized: EngineEvent = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            deserialized,
            EngineEvent::ChildAgentActivity {
                task_id: 7,
                spawner: Some(3),
                is_background: true,
                ..
            }
        ));

        // Top-level-spawned task — spawner is None.
        let top_level = EngineEvent::ChildAgentActivity {
            task_id: 1,
            spawner: None,
            is_background: true,
            kind: ChildAgentActivityKind::Info {
                message: "hello".into(),
            },
        };
        let json = serde_json::to_string(&top_level).unwrap();
        let _: EngineEvent = serde_json::from_str(&json).unwrap();

        // Back-compat: a payload from before is_background existed
        // must still deserialize, defaulting is_background to true.
        let legacy_json = r#"{"type":"bg_child_activity","task_id":2,"spawner":null,"kind":{"kind":"info","message":"legacy"}}"#;
        let legacy: EngineEvent = serde_json::from_str(legacy_json).unwrap();
        assert!(matches!(
            legacy,
            EngineEvent::ChildAgentActivity {
                is_background: true,
                ..
            }
        ));
    }

    #[test]
    fn typed_state_reads_as_the_info_or_warn_it_replaced() {
        let event = EngineEvent::Compaction {
            trigger: CompactionTrigger::Threshold,
            status: CompactionStatus::Started {
                context_percent: Some(85),
            },
            notice: Some(Notice::Info("compacting".into())),
        };
        assert!(matches!(
            event.notice(),
            Some(EngineEvent::Info { message }) if message == "compacting"
        ));

        let event = EngineEvent::LoopGuard {
            action: LoopGuardAction::Stop,
            detail: "Bash repeated".into(),
            notice: Some(Notice::Warn("stopping".into())),
        };
        assert!(matches!(
            event.notice(),
            Some(EngineEvent::Warn { message }) if message == "stopping"
        ));

        // A step with no text shows nothing, and other events have no notice.
        let event = EngineEvent::Retry {
            reason: RetryReason::EmptyResponse,
            attempt: 1,
            max_attempts: 2,
            delay_ms: 0,
            notice: None,
        };
        assert!(event.notice().is_none());
        assert!(
            EngineEvent::Info {
                message: "hi".into()
            }
            .notice()
            .is_none()
        );
    }

    // ── EngineCommand::kind (#1232 §6) ──────────────────────────

    /// Pin every variant → stable name. If a future PR adds a new
    /// `EngineCommand` variant the `match` in `kind()` becomes
    /// non-exhaustive and the build breaks — but if someone *renames*
    /// an existing variant without updating `kind()`, only this test
    /// catches it. Treat the names as a stable API.
    #[test]
    fn engine_command_kind_names_every_variant() {
        let cases: &[(EngineCommand, &str)] = &[
            (EngineCommand::Interrupt, "Interrupt"),
            (
                EngineCommand::AskUserResponse {
                    id: "x".into(),
                    answer: "y".into(),
                },
                "AskUserResponse",
            ),
            (
                EngineCommand::ApprovalResponse {
                    id: "x".into(),
                    decision: ApprovalDecision::Approve,
                },
                "ApprovalResponse",
            ),
            (
                EngineCommand::LoopDecision {
                    id: "x".into(),
                    action: crate::loop_guard::LoopContinuation::Stop,
                },
                "LoopDecision",
            ),
            (EngineCommand::QueueNext { steer: "hi".into() }, "QueueNext"),
        ];
        for (cmd, expected) in cases {
            assert_eq!(
                cmd.kind(),
                *expected,
                "variant name mismatch — update kind() AND log/metric consumers if renaming"
            );
        }
    }

    /// Payload-safety guard: `kind()` must NOT leak user-typed text
    /// into the returned static string. The whole point of using
    /// `kind()` instead of `{:?}` in the WARN log is to keep
    /// `AskUserResponse.answer` and `QueueNext.steer` out of logs.
    #[test]
    fn engine_command_kind_does_not_leak_payload() {
        let secret = "P@SSW0RD-leaked-via-logs";
        let answer_cmd = EngineCommand::AskUserResponse {
            id: "x".into(),
            answer: secret.into(),
        };
        let queue_cmd = EngineCommand::QueueNext {
            steer: secret.into(),
        };
        assert!(
            !answer_cmd.kind().contains(secret),
            "AskUserResponse.kind() leaked the answer payload"
        );
        assert!(
            !queue_cmd.kind().contains(secret),
            "QueueNext.kind() leaked the text payload"
        );
    }
}
