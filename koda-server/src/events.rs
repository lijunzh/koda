//! What a thread's engine events become on the protocol.
//!
//! The engine's [`EngineEvent`] stays internal and can change freely; this
//! is where each one gets its protocol form, or none. Engine events are
//! flat (a text chunk, a tool call starting); the protocol has items that
//! start, stream and complete, so [`EventProjector`] keeps the state that
//! takes: the turn in progress, the open message and reasoning items, the
//! open tool calls, and the server requests waiting for an answer.
//!
//! Not on the protocol: spinners, the status bar and the footer are
//! presentation; the thread's own `Info` lines (tools run in parallel,
//! steering text injected) say what the items already show. A sub-agent's
//! own turn events are folded into its parent's tool call, and its notices are
//! that call's progress.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use koda_core::engine::event::{
    CompactionStatus as EngineCompactionStatus, Notice, ToolOutcome, UsageTotals,
};
use koda_core::engine::{EngineEvent, TurnEndReason};
use koda_core::preview::DiffPreview;
use koda_core::turn_diff::TurnDiff;
use koda_protocol::context::ContextBreakdown;
use koda_protocol::item::{
    CommandAction, CompactionStatus, CompactionTrigger, FileUpdateChange, Item,
    ItemCompletedNotification, ItemStartedNotification, MessagePhase, OutputStream,
    PatchChangeKind, TextDeltaNotification, ToolCallApprovalParams,
    ToolCallOutputDeltaNotification, ToolCallProgressNotification, ToolCallStatus, ToolEffect,
    ToolKind, UserInputParams,
};
use koda_protocol::rpc::RequestId;
use koda_protocol::server::{
    ErrorNotification, Retry, RetryReason, ServerRequestResolvedNotification, WarningNotification,
};
use koda_protocol::thread::{ThreadTokenUsageUpdatedNotification, TokenUsage, TokenUsageBreakdown};
use koda_protocol::turn::{
    LoopCapParams, PlanStep, PlanStepStatus, Turn, TurnCompletedNotification,
    TurnDiffUpdatedNotification, TurnError, TurnLoopGuardNotification, TurnPlanUpdatedNotification,
    TurnStartedNotification, TurnStatus, Usage,
};
use koda_protocol::{ServerNotification, ServerRequest};
use serde_json::Value;

/// One message for the client. Not exhaustive: a client ignores a kind it
/// doesn't know, as it ignores a notification it doesn't know.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Outgoing {
    /// Something happened.
    Notification(ServerNotification),
    /// Koda needs an answer.
    Request(ServerRequest),
    /// Koda's own, never sent to a client: a sub-agent's thread is about
    /// to send its turn, which goes to the clients of the thread that
    /// started it, as Codex subscribes a parent's connections to a new
    /// child thread. Sent before the child's first message.
    #[doc(hidden)]
    ChildThread {
        /// The sub-agent's thread.
        thread_id: String,
        /// The thread that started it.
        parent_thread_id: String,
    },
    /// Koda's own, never sent to a client: a thread's answer to a client
    /// that asked to join it while it was open. It travels with the
    /// thread's messages, so the client is subscribed at exactly this
    /// point: what came before is in `thread`, what comes after it hears.
    #[doc(hidden)]
    Joined {
        /// The join it answers.
        token: u64,
        /// The thread as it stands, its running turn included.
        thread: Box<koda_protocol::thread::Thread>,
        /// What the joiner is sent after the answer, since it wasn't there
        /// to hear it: the thread's token counts, its plan and its turn's
        /// diff as last sent, as Codex replays a thread's usage to a client
        /// that rejoins.
        replay: Vec<Outgoing>,
    },
}

impl Outgoing {
    /// The message as one JSON-RPC line.
    pub fn to_json(&self) -> serde_json::Result<String> {
        match self {
            Self::Notification(n) => serde_json::to_string(&n.to_rpc()?),
            Self::Request(r) => serde_json::to_string(&r.to_rpc()?),
            Self::Joined { .. } => Err(serde::ser::Error::custom(
                "a join's answer isn't a message for a client",
            )),
            Self::ChildThread { .. } => Err(serde::ser::Error::custom(
                "a sub-agent's thread's parent isn't a message for a client",
            )),
        }
    }

    /// Whether this is a delta: more text or output for an item already
    /// started. `koda exec --json` leaves them out unless asked.
    pub fn is_delta(&self) -> bool {
        matches!(
            self,
            Self::Notification(
                ServerNotification::AgentMessageDelta(_)
                    | ServerNotification::ReasoningTextDelta(_)
                    | ServerNotification::ToolCallOutputDelta(_)
            )
        )
    }
}

/// A tool call that started and hasn't completed.
#[derive(Debug)]
struct OpenCall {
    tool: String,
    arguments: Value,
    effect: ToolEffect,
    parent: Option<String>,
    /// Set when Koda asked about the call or blocked it.
    detail: Option<String>,
    /// The file changes Koda showed when it asked or blocked.
    changes: Vec<FileUpdateChange>,
    /// The notices sent about it.
    progress: Vec<String>,
    /// The file change it makes, for the turn's diff: set for the thread's
    /// own `Edit` and `Write` calls when Koda could preview them.
    applied: Option<AppliedEdit>,
    /// What it did to a scheduled job.
    job_change: Option<Box<koda_protocol::job::JobChange>>,
    /// Where the message it sent went.
    sent_message: Option<Box<koda_protocol::message::SentThreadMessage>>,
    /// What it read from one of the Mac's own apps.
    mac_app_reading: Option<Box<koda_protocol::mac_apps::MacAppReading>>,
    /// How many output lines it has sent.
    deltas: usize,
}

/// The most output lines one call sends, as Codex's
/// `MAX_EXEC_OUTPUT_DELTAS_PER_CALL`.
const MAX_OUTPUT_DELTAS: usize = 10_000;
/// The most bytes one output line sends, as Codex's
/// `UNIFIED_EXEC_OUTPUT_DELTA_MAX_BYTES`; a longer one is cut with `…`.
const MAX_DELTA_BYTES: usize = 8192;

/// An edit's file before and after, from its preview.
#[derive(Debug)]
struct AppliedEdit {
    path: String,
    /// `None` if the file didn't exist.
    before: Option<String>,
    after: String,
}

/// What a `Bash` call's command does, as Codex's `commandActions`: one
/// entry per command in it, read with Codex's `parse_command`. Empty for
/// other tools.
pub(crate) fn command_actions(tool: &str, arguments: &Value) -> Vec<CommandAction> {
    use koda_command::parse_command::{ParsedCommand, parse_command};
    let Some(command) = arguments["command"].as_str().filter(|_| tool == "Bash") else {
        return Vec::new();
    };
    let argv = ["bash".to_string(), "-lc".to_string(), command.to_string()];
    parse_command(&argv)
        .into_iter()
        .map(|parsed| match parsed {
            ParsedCommand::Read { cmd, name, path } => CommandAction::Read {
                command: cmd,
                name,
                path: path.to_string_lossy().into_owned(),
            },
            ParsedCommand::ListFiles { cmd, path } => {
                CommandAction::ListFiles { command: cmd, path }
            }
            ParsedCommand::Search { cmd, query, path } => CommandAction::Search {
                command: cmd,
                query,
                path,
            },
            ParsedCommand::Unknown { cmd } => CommandAction::Unknown { command: cmd },
        })
        .collect()
}

/// Whether a tool's calls change files the turn's diff tracks.
fn edits_files(tool: &str) -> bool {
    matches!(tool, "Edit" | "Write")
}

/// An open message or reasoning item.
#[derive(Debug)]
struct OpenText {
    id: String,
    text: String,
}

/// An open compaction.
#[derive(Debug)]
struct OpenCompaction {
    id: String,
    trigger: CompactionTrigger,
    context_percent: Option<u64>,
}

/// Turns one thread's engine events into protocol messages.
#[derive(Debug)]
pub struct EventProjector {
    thread_id: String,
    turn_id: Option<String>,
    /// When the running turn started, in Unix seconds.
    turn_started_at: Option<i64>,
    usage: Option<(Usage, u64)>,
    message: HashMap<Option<String>, OpenText>,
    reasoning: HashMap<Option<String>, OpenText>,
    calls: HashMap<String, OpenCall>,
    compaction: Option<OpenCompaction>,
    /// Engine request id to protocol request id, until answered.
    requests: HashMap<String, RequestId>,
    next_item: u64,
    /// What sets this projector's item ids apart from those of the
    /// thread's earlier openings, whose stored items a client still
    /// holds: the count alone starts over each time a thread is opened.
    item_scope: String,
    next_request: i64,
    /// Request ids shared with the host's other threads, so a response
    /// names one thread's request. `None` numbers them per projector.
    shared_request_ids: Option<Arc<AtomicI64>>,
    /// The thread's token counts since it was created.
    tokens: TokenUsage,
    /// Each running sub-agent's name, by the `InvokeAgent` call it runs
    /// under, from its `SubAgentStart`: parallel calls start after their
    /// sub-agents have run, so the call can't say whose usage it is.
    agent_names: HashMap<String, String>,
    /// The threads of the sub-agents each `InvokeAgent` call ran, for
    /// its item's `receiverThreadIds` once it completes.
    agent_threads: HashMap<String, Vec<String>>,
    /// The thread's agent, whose tools (MCP ones included) classify each
    /// call's effect; without one, the built-in tools'.
    agent: Option<ThreadAgent>,
    /// The turn's edits so far, for `turn/diff/updated`.
    turn_diff: TurnDiff,
    /// The thread's context as last measured: by its latest model call,
    /// or by `thread/context/read` while idle, uncalibrated. Its
    /// `since_last_update` grows by what each later call of the thread's
    /// own replied.
    context: Option<ContextBreakdown>,
    /// What scales the estimates to the provider's count: from the latest
    /// call whose request was measured ([`EngineEvent::ContextCounted`]).
    calibration: Option<f64>,
    /// The provider's input count of that call.
    last_counted: Option<u64>,
}

/// The thread's agent, for classifying its calls. Shown by name only.
#[derive(Clone)]
struct ThreadAgent(Arc<koda_core::agent::KodaAgent>);

impl std::fmt::Debug for ThreadAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThreadAgent")
    }
}

impl EventProjector {
    /// A projector for this thread.
    pub fn new(thread_id: &str) -> Self {
        Self {
            thread_id: thread_id.to_string(),
            turn_id: None,
            turn_started_at: None,
            usage: None,
            message: HashMap::new(),
            reasoning: HashMap::new(),
            calls: HashMap::new(),
            compaction: None,
            requests: HashMap::new(),
            next_item: 0,
            item_scope: String::new(),
            next_request: 0,
            shared_request_ids: None,
            tokens: TokenUsage::default(),
            agent_names: HashMap::new(),
            agent_threads: HashMap::new(),
            agent: None,
            turn_diff: TurnDiff::new(),
            context: None,
            calibration: None,
            last_counted: None,
        }
    }

    /// The thread's context for `thread/context/read`: `measured` if the
    /// thread has just measured it, else as its latest model call measured
    /// it plus what replies have added since; its estimates scaled to the
    /// provider's count of the latest call. `None` if neither has measured.
    pub fn context(&mut self, measured: Option<ContextBreakdown>) -> Option<ContextBreakdown> {
        if measured.is_some() {
            self.context = measured;
        }
        let mut context = self.context.clone()?;
        context.settle();
        let estimated = context.used;
        if let Some(ratio) = self.calibration {
            koda_core::context_usage::calibrate(&mut context, ratio);
        }
        context.last_call_input_tokens = self.last_counted;
        // The estimate, the factor and the provider's count, for debugging
        // the numbers: the clients don't show them.
        tracing::debug!(
            thread_id = %self.thread_id,
            estimated_used = estimated,
            calibration = ?self.calibration,
            used = context.used,
            since_last_update = context.categories.since_last_update,
            provider_last_call_input = ?self.last_counted,
            "thread/context/read"
        );
        Some(context)
    }

    /// A sub-agent's thread's projector, for one run: its items' ids are
    /// scoped to the run, as its thread's other runs count from one too.
    pub fn for_sub_agent(thread_id: &str) -> Self {
        let run = uuid::Uuid::new_v4().simple().to_string();
        #[expect(
            clippy::string_slice,
            reason = "a simple UUID is 32 ASCII hex digits, so byte 8 is a character boundary"
        )]
        let item_scope = run[..8].to_string();
        Self {
            item_scope,
            ..Self::new(thread_id)
        }
    }

    /// The `InvokeAgent` call `call` ran its sub-agent in thread `thread`.
    pub fn agent_thread(&mut self, call: &str, thread: &str) {
        self.agent_threads
            .entry(call.to_string())
            .or_default()
            .push(thread.to_string());
    }

    /// A projector whose server requests take their ids from `ids`, which
    /// the host's other threads share.
    pub fn with_request_ids(thread_id: &str, ids: Arc<AtomicI64>) -> Self {
        let opening = uuid::Uuid::new_v4().simple().to_string();
        #[expect(
            clippy::string_slice,
            reason = "a simple UUID is 32 ASCII hex digits, so byte 8 is a character boundary"
        )]
        let item_scope = opening[..8].to_string();
        Self {
            shared_request_ids: Some(ids),
            item_scope,
            ..Self::new(thread_id)
        }
    }

    /// Start the thread's counts from what its stored calls used, by
    /// agent, as Codex restores a resumed thread's: `by_agent` as the
    /// protocol counts it, and the context window it runs with. Returns the
    /// counts, for the client that resumed it.
    pub fn restore_usage(
        &mut self,
        by_agent: std::collections::BTreeMap<String, Usage>,
        context_window: Option<u64>,
        last: Option<TokenUsageBreakdown>,
    ) -> TokenUsage {
        let mut total = TokenUsageBreakdown::default();
        for usage in by_agent.values() {
            add(
                &mut total,
                &TokenUsageBreakdown {
                    total_tokens: usage.input_tokens + usage.output_tokens,
                    input_tokens: usage.input_tokens,
                    cached_input_tokens: usage.cached_input_tokens,
                    cache_write_input_tokens: usage.cache_write_input_tokens,
                    output_tokens: usage.output_tokens,
                    reasoning_output_tokens: usage.reasoning_output_tokens,
                },
            );
        }
        self.tokens = TokenUsage {
            total,
            // The thread's latest call, as stored: how full its context
            // was, so a meter is right before the next call, as Codex
            // restores a thread's last token count.
            last: last.unwrap_or_default(),
            model_context_window: context_window,
            by_agent,
        };
        self.tokens.clone()
    }

    /// The thread's token counts so far.
    pub fn token_usage(&self) -> &TokenUsage {
        &self.tokens
    }

    /// Whose model call this is: `main` for the thread's own, else the
    /// name of the sub-agent whose `InvokeAgent` call `parent` is.
    fn agent_of(&self, parent: Option<&str>) -> String {
        let Some(parent) = parent else {
            return "main".to_string();
        };
        self.agent_names
            .get(parent)
            .map(String::as_str)
            .or_else(|| {
                self.calls
                    .get(parent)
                    .and_then(|call| call.arguments.get("agent_name"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("main")
            .to_string()
    }

    /// This projector, classifying tool calls with `agent`'s tools, as its
    /// approvals are.
    pub fn with_agent(self, agent: Arc<koda_core::agent::KodaAgent>) -> Self {
        Self {
            agent: Some(ThreadAgent(agent)),
            ..self
        }
    }

    /// What a call of `name` with `arguments` does.
    fn effect_of_call(&self, name: &str, arguments: &Value) -> ToolEffect {
        let effect = match &self.agent {
            Some(ThreadAgent(agent)) => agent.tools.catalog().classify_call(name, arguments),
            None => koda_core::tools::ToolCatalog::default_static().classify_call(name, arguments),
        };
        effect_of(effect)
    }

    /// The engine's id for the open request `request_id`, if this
    /// projector sent it and it is unanswered.
    pub fn engine_request(&self, request_id: &RequestId) -> Option<String> {
        self.requests
            .iter()
            .find(|(_, id)| *id == request_id)
            .map(|(engine_id, _)| engine_id.clone())
    }

    /// `serverRequest/resolved` for every request still open, which then
    /// needs no answer: the turn they belonged to is over.
    pub fn resolve_all(&mut self) -> Vec<Outgoing> {
        let mut open: Vec<_> = self.requests.keys().cloned().collect();
        open.sort();
        open.iter()
            .filter_map(|engine_id| self.resolved(engine_id))
            .collect()
    }

    /// A `userMessage` item, started and completed: what the user sent, as
    /// sent.
    pub fn user_message(
        &mut self,
        content: Vec<koda_protocol::turn::UserInput>,
        client_user_message_ids: Vec<String>,
    ) -> Vec<Outgoing> {
        let item = Item::UserMessage {
            id: self.new_item_id("user"),
            content,
            client_user_message_ids,
        };
        vec![self.item_started(item.clone()), self.item_completed(item)]
    }

    /// The thread's id.
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// `serverRequest/resolved` for the engine request `engine_id`, once it
    /// is answered. `None` for one this projector never sent.
    pub fn resolved(&mut self, engine_id: &str) -> Option<Outgoing> {
        let request_id = self.requests.remove(engine_id)?;
        Some(Outgoing::Notification(
            ServerNotification::ServerRequestResolved(ServerRequestResolvedNotification {
                thread_id: self.thread_id.clone(),
                request_id,
            }),
        ))
    }

    /// The messages one engine event becomes. `parent` is the tool call
    /// that started the sub-agent the event came from, if one did.
    pub fn project(&mut self, parent: Option<&str>, event: EngineEvent) -> Vec<Outgoing> {
        let parent = parent.map(str::to_string);
        let mut out = Vec::new();
        match event {
            // A sub-agent's turn is its parent's tool call.
            EngineEvent::TurnStart { .. }
            | EngineEvent::TurnSummary { .. }
            | EngineEvent::TurnEnd { .. }
                if parent.is_some() => {}
            EngineEvent::TurnStart { turn_id } => self.turn_started(&mut out, turn_id),
            EngineEvent::TurnSummary {
                usage, elapsed_ms, ..
            } => self.usage = Some((usage_of(&usage), elapsed_ms)),
            EngineEvent::TurnEnd { turn_id, reason } => self.turn_ended(&mut out, turn_id, reason),

            EngineEvent::TextDelta { text } => self.message_delta(&mut out, &parent, text),
            EngineEvent::TextDone { tools_follow } => {
                self.text_done(&mut out, &parent, tools_follow)
            }
            EngineEvent::ThinkingStart => {
                self.open_text(&mut out, &parent, TextKind::Reasoning);
            }
            EngineEvent::ThinkingDelta { text } => self.reasoning_delta(&mut out, &parent, text),
            EngineEvent::ThinkingDone => {
                self.close_text(&mut out, &parent, TextKind::Reasoning, None)
            }

            EngineEvent::ToolCallStart {
                id,
                name,
                args,
                preview,
                ..
            } => self.tool_call_started(&mut out, &parent, id, name, args, preview),
            EngineEvent::ToolOutputLine {
                id,
                line,
                is_stderr,
            } => self.tool_output_line(&mut out, id, line, is_stderr),
            EngineEvent::ToolCallResult { .. } => self.tool_call_result(&mut out, &parent, event),
            EngineEvent::ActionBlocked {
                tool_call_id,
                detail,
                preview,
                ..
            } => self.note_detail(&tool_call_id, detail, preview.as_ref()),
            EngineEvent::ApprovalRequest { .. } => self.approval_requested(&mut out, event),
            EngineEvent::AskUserRequest {
                id,
                tool_call_id,
                question,
                options,
            } => self.ask_user_requested(&mut out, id, tool_call_id, question, options),
            EngineEvent::LoopCapReached {
                id,
                cap,
                recent_tools,
            } => self.loop_cap_reached(&mut out, id, cap, recent_tools),

            EngineEvent::GoalUpdated { goal } => self.goal_updated(&mut out, goal),
            EngineEvent::BackgroundExited { exits } => self.background_exited(&mut out, exits),
            EngineEvent::GoalJudged { verdict, reason } => {
                self.goal_judged(&mut out, verdict, reason)
            }
            EngineEvent::TodoUpdate { items, .. } => self.plan_updated(&mut out, items),
            EngineEvent::Compaction {
                trigger, status, ..
            } => self.compaction(&mut out, trigger, status),
            EngineEvent::Retry { .. } => self.retrying(&mut out, &parent, event),
            EngineEvent::LoopGuard { action, detail, .. } => {
                self.loop_guard(&mut out, action, detail)
            }
            EngineEvent::Info { message } => self.info(&mut out, parent, message),
            EngineEvent::ModelUsage { usage } => self.model_usage(&mut out, parent, usage),
            // Koda's own count before a call isn't sent; the window is.
            EngineEvent::ContextUsage { max, .. } if parent.is_none() => {
                self.tokens.model_context_window = Some(max as u64);
            }
            EngineEvent::JobChanged { id, change } => {
                if let Some(call) = self.calls.get_mut(&id) {
                    call.job_change = Some(change);
                }
            }
            EngineEvent::MessageSent { id, sent } => {
                if let Some(call) = self.calls.get_mut(&id) {
                    call.sent_message = Some(sent);
                }
            }
            EngineEvent::MacAppRead { id, reading } => {
                if let Some(call) = self.calls.get_mut(&id) {
                    call.mac_app_reading = Some(reading);
                }
            }
            EngineEvent::HeldBack { commands } if parent.is_none() => {
                out.push(notification(ServerNotification::ThreadHeldBack(
                    koda_protocol::turn::ThreadHeldBackNotification {
                        thread_id: self.thread_id.clone(),
                        commands,
                    },
                )));
            }
            // Kept for `thread/context/read`, not sent.
            EngineEvent::ContextBreakdown { breakdown } if parent.is_none() => {
                self.context = Some(breakdown);
            }
            EngineEvent::ContextCounted {
                input_tokens,
                output_tokens,
            } if parent.is_none() => self.context_counted(input_tokens, output_tokens),
            EngineEvent::Warn { message } => self.warning(&mut out, message),
            EngineEvent::Error { message } => self.error_reported(&mut out, message),

            EngineEvent::ReviewEntered { id, review } => {
                self.review_item(&mut out, Item::EnteredReviewMode { id, review })
            }
            EngineEvent::ReviewExited { id, review } => {
                self.review_item(&mut out, Item::ExitedReviewMode { id, review })
            }

            // Not sent: whose usage a sub-agent's model calls are.
            EngineEvent::SubAgentStart { agent_name } => {
                if let Some(call) = parent {
                    self.agent_names.insert(call, agent_name);
                }
            }

            // Presentation, state a client reads, and the TUI's own feeds.
            // A new engine event lands here until it is given a form.
            _ => {}
        }
        out
    }

    fn turn_started(&mut self, out: &mut Vec<Outgoing>, turn_id: String) {
        self.turn_id = Some(turn_id.clone());
        let started_at = now_ms() / 1000;
        self.turn_started_at = Some(started_at);
        self.usage = None;
        self.turn_diff = TurnDiff::new();
        out.push(notification(ServerNotification::TurnStarted(
            TurnStartedNotification {
                thread_id: self.thread_id.clone(),
                turn: Turn {
                    id: turn_id,
                    status: TurnStatus::InProgress,
                    error: None,
                    usage: None,
                    duration_ms: None,
                    started_at: Some(started_at),
                    completed_at: None,
                    items: Vec::new(),
                },
            },
        )));
    }

    fn turn_ended(&mut self, out: &mut Vec<Outgoing>, turn_id: String, reason: TurnEndReason) {
        self.close_all(out);
        let (status, error) = match reason {
            TurnEndReason::Complete => (TurnStatus::Completed, None),
            TurnEndReason::Cancelled => (TurnStatus::Interrupted, None),
            TurnEndReason::Error { message } => (
                TurnStatus::Failed,
                Some(TurnError {
                    message,
                    code: None,
                }),
            ),
            TurnEndReason::BudgetSpent { message } => (
                TurnStatus::Failed,
                Some(TurnError {
                    message,
                    code: Some(koda_protocol::turn::TurnErrorCode::TokenBudgetSpent),
                }),
            ),
            // Codex's codes for the two policy areas it names; the others
            // say theirs in the message.
            TurnEndReason::Declined { message, category } => (
                TurnStatus::Failed,
                Some(TurnError {
                    message,
                    code: match category.as_deref() {
                        Some("cyber") => Some(koda_protocol::turn::TurnErrorCode::CyberPolicy),
                        Some("bio") => Some(koda_protocol::turn::TurnErrorCode::BioPolicy),
                        _ => None,
                    },
                }),
            ),
            // A reason added later reads as a failure until mapped.
            _ => (TurnStatus::Failed, None),
        };
        let (usage, duration_ms) = match self.usage.take() {
            Some((usage, ms)) => (Some(usage), Some(ms)),
            None => (None, None),
        };
        // The turn's whole diff once more as it completes, as Codex.
        if status == TurnStatus::Completed
            && let Some(diff) = self.turn_diff.diff()
        {
            out.push(self.turn_diff_updated(diff.to_string()));
        }
        out.push(notification(ServerNotification::TurnCompleted(
            TurnCompletedNotification {
                thread_id: self.thread_id.clone(),
                turn: Turn {
                    id: turn_id,
                    status,
                    error,
                    usage,
                    duration_ms,
                    started_at: self.turn_started_at.take(),
                    completed_at: Some(now_ms() / 1000),
                    items: Vec::new(),
                },
            },
        )));
        self.turn_id = None;
    }

    fn message_delta(&mut self, out: &mut Vec<Outgoing>, parent: &Option<String>, text: String) {
        if text.is_empty() {
            return;
        }
        let item_id = self.open_text(out, parent, TextKind::Message);
        let open = self.message.get_mut(parent).expect("just opened");
        open.text.push_str(&text);
        out.push(notification(ServerNotification::AgentMessageDelta(
            self.text_delta(item_id, text),
        )));
    }

    // Text in a response that also asked for tools was a note on the
    // way; in one that didn't, the answer.
    fn text_done(
        &mut self,
        out: &mut Vec<Outgoing>,
        parent: &Option<String>,
        tools_follow: Option<bool>,
    ) {
        let phase = tools_follow.map(|tools| {
            if tools {
                MessagePhase::Commentary
            } else {
                MessagePhase::FinalAnswer
            }
        });
        self.close_text(out, parent, TextKind::Message, phase)
    }

    fn reasoning_delta(&mut self, out: &mut Vec<Outgoing>, parent: &Option<String>, text: String) {
        let item_id = self.open_text(out, parent, TextKind::Reasoning);
        let open = self.reasoning.get_mut(parent).expect("just opened");
        open.text.push_str(&text);
        out.push(notification(ServerNotification::ReasoningTextDelta(
            self.text_delta(item_id, text),
        )));
    }

    fn tool_call_started(
        &mut self,
        out: &mut Vec<Outgoing>,
        parent: &Option<String>,
        id: String,
        name: String,
        args: Value,
        preview: Option<DiffPreview>,
    ) {
        // Text before a call is finished when the call starts: a note
        // on the way.
        self.close_text(out, parent, TextKind::Reasoning, None);
        let commentary = Some(MessagePhase::Commentary);
        self.close_text(out, parent, TextKind::Message, commentary);
        let effect = self.effect_of_call(&name, &args);
        // An edit's changes from its start, asked about or not, as
        // Codex's `fileChange` item carries them.
        let changes = changes_of(preview.as_ref());
        // A sub-agent's edits are its own, as a Codex sub-agent's
        // are its thread's.
        let applied = if parent.is_none() && edits_files(&name) {
            self.applied_of(preview.as_ref())
        } else {
            None
        };
        let item = Item::ToolCall {
            id: id.clone(),
            command_actions: command_actions(&name, &args),
            title: crate::tool_summary::title(&name, &args),
            tool: name.clone(),
            arguments: args.clone(),
            effect: Some(effect),
            kind: Some(ToolKind::of(&name)),
            status: ToolCallStatus::InProgress,
            output: None,
            exit_code: None,
            duration_ms: None,
            detail: None,
            changes: changes.clone(),
            progress: Vec::new(),
            receiver_thread_ids: Vec::new(),
            job_change: None,
            sent_message: None,
            mac_app_reading: None,
        };
        self.calls.insert(
            id,
            OpenCall {
                tool: name,
                arguments: args,
                effect,
                parent: parent.clone(),
                detail: None,
                changes,
                progress: Vec::new(),
                applied,
                job_change: None,
                sent_message: None,
                mac_app_reading: None,
                deltas: 0,
            },
        );
        out.push(self.item_started(item));
    }

    fn tool_output_line(
        &mut self,
        out: &mut Vec<Outgoing>,
        id: String,
        line: String,
        is_stderr: bool,
    ) {
        // As much as Codex sends of a call's output: the model reads
        // its own copy, and a client drawing a flood of lines falls
        // behind and is dropped.
        if let Some(call) = self.calls.get_mut(&id) {
            call.deltas += 1;
            if call.deltas > MAX_OUTPUT_DELTAS {
                return;
            }
        }
        let mut line = line;
        if line.len() > MAX_DELTA_BYTES {
            let mut end = MAX_DELTA_BYTES;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push('\u{2026}');
        }
        out.push(notification(ServerNotification::ToolCallOutputDelta(
            ToolCallOutputDeltaNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                item_id: id,
                delta: format!("{line}\n"),
                stream: if is_stderr {
                    OutputStream::Stderr
                } else {
                    OutputStream::Stdout
                },
            },
        )));
    }

    /// `event` is an [`EngineEvent::ToolCallResult`].
    fn tool_call_result(
        &mut self,
        out: &mut Vec<Outgoing>,
        parent: &Option<String>,
        event: EngineEvent,
    ) {
        let EngineEvent::ToolCallResult {
            id,
            name,
            output,
            outcome,
            exit_code,
            duration_ms,
        } = event
        else {
            return;
        };
        self.agent_names.remove(&id);
        let receiver_thread_ids = self.agent_threads.remove(&id).unwrap_or_default();
        let mut call = self.calls.remove(&id);
        let job_change = call.as_mut().and_then(|call| call.job_change.take());
        let sent_message = call.as_mut().and_then(|call| call.sent_message.take());
        let mac_app_reading = call.as_mut().and_then(|call| call.mac_app_reading.take());
        let (tool, arguments, effect, call_parent, detail, changes, progress, applied) = match call
        {
            Some(c) => (
                c.tool,
                c.arguments,
                Some(c.effect),
                c.parent,
                c.detail,
                c.changes,
                c.progress,
                c.applied,
            ),
            None => (
                name,
                Value::Null,
                None,
                parent.clone(),
                None,
                Vec::new(),
                Vec::new(),
                None,
            ),
        };
        let tracked =
            call_parent.is_none() && outcome == ToolOutcome::Success && edits_files(&tool);
        let item = Item::ToolCall {
            id,
            kind: Some(ToolKind::of(&tool)),
            command_actions: command_actions(&tool, &arguments),
            title: crate::tool_summary::title(&tool, &arguments),
            tool,
            arguments,
            effect,
            status: status_of(outcome),
            output: Some(output),
            exit_code,
            duration_ms,
            detail,
            changes,
            progress,
            receiver_thread_ids,
            job_change,
            sent_message,
            mac_app_reading,
        };
        out.push(self.item_completed(item));
        if tracked {
            self.track_edit(out, applied);
        }
    }

    /// `event` is an [`EngineEvent::ApprovalRequest`].
    fn approval_requested(&mut self, out: &mut Vec<Outgoing>, event: EngineEvent) {
        let EngineEvent::ApprovalRequest {
            id,
            tool_call_id,
            tool_name,
            detail,
            command,
            message,
            folders,
            mac_apps,
            preview,
            effect,
            allow_for_session,
            grant_root,
        } = event
        else {
            return;
        };
        let changes = changes_of(preview.as_ref());
        if let Some(call) = self.calls.get_mut(&tool_call_id) {
            call.detail = Some(detail.clone());
            call.changes = changes.clone();
        }
        let request_id = self.request_id(id);
        out.push(Outgoing::Request(ServerRequest::ToolCallApproval {
            id: request_id,
            params: with_command(
                ToolCallApprovalParams {
                    thread_id: self.thread_id.clone(),
                    turn_id: self.turn(),
                    item_id: tool_call_id,
                    tool: tool_name,
                    detail,
                    changes,
                    thread_message: message,
                    folder_access: folders,
                    mac_apps,
                    effect: effect_of(effect),
                    allow_for_session,
                    agent: None,
                    command: None,
                    question: None,
                    reading: None,
                    repository: None,
                    cwd: None,
                    reason: None,
                    outside_sandbox: false,
                    background: false,
                    session_commands: None,
                    grant_root: grant_root_of(allow_for_session, grant_root),
                    network_approval_context: None,
                    proposed_network_policy_amendments: Vec::new(),
                },
                command.map(|command| *command),
            ),
        }));
    }

    fn ask_user_requested(
        &mut self,
        out: &mut Vec<Outgoing>,
        id: String,
        tool_call_id: String,
        question: String,
        options: Vec<koda_protocol::item::UserInputOption>,
    ) {
        let request_id = self.request_id(id);
        out.push(Outgoing::Request(ServerRequest::UserInput {
            id: request_id,
            params: UserInputParams {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                item_id: tool_call_id,
                question,
                options,
            },
        }));
    }

    fn loop_cap_reached(
        &mut self,
        out: &mut Vec<Outgoing>,
        id: String,
        cap: u32,
        recent_tools: Vec<String>,
    ) {
        let request_id = self.request_id(id);
        out.push(Outgoing::Request(ServerRequest::LoopCap {
            id: request_id,
            params: LoopCapParams {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                cap,
                recent_tools,
            },
        }));
    }

    fn goal_updated(&self, out: &mut Vec<Outgoing>, goal: koda_core::goal::Goal) {
        out.push(notification(ServerNotification::ThreadGoalUpdated(
            koda_protocol::goal::ThreadGoalUpdatedNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn_id.clone(),
                goal: crate::goal::to_wire(&goal),
            },
        )));
    }

    fn background_exited(&self, out: &mut Vec<Outgoing>, exits: Vec<(u32, String, Option<i32>)>) {
        use koda_protocol::background::{
            BackgroundTerminalExit, BackgroundTerminalsExitedNotification,
        };
        out.push(notification(
            ServerNotification::ThreadBackgroundTerminalsExited(
                BackgroundTerminalsExitedNotification {
                    thread_id: self.thread_id.clone(),
                    turn_id: self.turn(),
                    data: exits
                        .into_iter()
                        .map(|(pid, command, exit_code)| BackgroundTerminalExit {
                            process_id: pid.to_string(),
                            command,
                            exit_code,
                        })
                        .collect(),
                },
            ),
        ));
    }

    fn goal_judged(
        &self,
        out: &mut Vec<Outgoing>,
        verdict: koda_protocol::goal::GoalVerdict,
        reason: Option<String>,
    ) {
        out.push(notification(ServerNotification::ThreadGoalJudged(
            koda_protocol::goal::ThreadGoalJudgedNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                verdict,
                reason,
            },
        )));
    }

    fn plan_updated(&self, out: &mut Vec<Outgoing>, items: Vec<koda_core::tools::todo::TodoItem>) {
        out.push(notification(ServerNotification::TurnPlanUpdated(
            TurnPlanUpdatedNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                plan: items
                    .into_iter()
                    .map(|item| PlanStep {
                        step: item.content,
                        status: match item.status {
                            koda_core::tools::todo::TodoStatus::Pending => PlanStepStatus::Pending,
                            koda_core::tools::todo::TodoStatus::InProgress => {
                                PlanStepStatus::InProgress
                            }
                            koda_core::tools::todo::TodoStatus::Completed => {
                                PlanStepStatus::Completed
                            }
                        },
                    })
                    .collect(),
            },
        )));
    }

    /// `event` is an [`EngineEvent::Retry`].
    fn retrying(&mut self, out: &mut Vec<Outgoing>, parent: &Option<String>, event: EngineEvent) {
        let EngineEvent::Retry {
            reason,
            attempt,
            max_attempts,
            delay_ms,
            notice,
        } = event
        else {
            return;
        };
        // What was shown of a failed reply is gone; its item ends.
        if reason == RetryReason::StreamFailed {
            self.close_text(out, parent, TextKind::Reasoning, None);
            self.close_text(out, parent, TextKind::Message, None);
        }
        let message = match notice {
            Some(Notice::Info(text) | Notice::Warn(text)) => text,
            None => format!("model call failed (attempt {attempt} of {max_attempts})"),
        };
        out.push(notification(ServerNotification::Error(ErrorNotification {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            error: TurnError {
                message,
                code: None,
            },
            will_retry: true,
            retry: Some(Retry {
                reason,
                attempt,
                max_attempts,
                delay_ms,
            }),
        })));
    }

    fn loop_guard(
        &self,
        out: &mut Vec<Outgoing>,
        action: koda_protocol::turn::LoopGuardAction,
        detail: String,
    ) {
        out.push(notification(ServerNotification::TurnLoopGuard(
            TurnLoopGuardNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                action,
                detail,
            },
        )));
    }

    // A notice about a call, from its sub-agent.
    fn info(&mut self, out: &mut Vec<Outgoing>, parent: Option<String>, message: String) {
        if let Some(item_id) = parent {
            let message = message.trim().to_string();
            if let Some(call) = self.calls.get_mut(&item_id) {
                call.progress.push(message.clone());
            }
            out.push(notification(ServerNotification::ToolCallProgress(
                ToolCallProgressNotification {
                    thread_id: self.thread_id.clone(),
                    turn_id: self.turn(),
                    item_id,
                    message,
                },
            )));
        }
    }

    // Sent once a call has returned, as Codex sends its token count:
    // only then does the provider say what it used.
    fn model_usage(&mut self, out: &mut Vec<Outgoing>, parent: Option<String>, usage: UsageTotals) {
        let call = breakdown_of(&usage);
        add(&mut self.tokens.total, &call);
        let agent = self.agent_of(parent.as_deref());
        add_usage(
            self.tokens.by_agent.entry(agent).or_default(),
            &usage_of(&UsageTotals {
                api_calls: 1,
                ..usage
            }),
        );
        if parent.is_none() {
            self.tokens.last = call;
        }
        out.push(notification(ServerNotification::ThreadTokenUsageUpdated(
            ThreadTokenUsageUpdatedNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                token_usage: self.tokens.clone(),
            },
        )));
    }

    // The first count after a measure is of the request measured:
    // it calibrates the estimates. Its reply is what came since.
    fn context_counted(&mut self, input_tokens: u64, output_tokens: u64) {
        if let Some(context) = &mut self.context {
            if context.categories.since_last_update == 0 {
                context.settle();
                if let Some(ratio) =
                    koda_core::context_usage::calibration(input_tokens, context.used)
                {
                    self.calibration = Some(ratio);
                }
            }
            context.categories.since_last_update += output_tokens;
        }
        self.last_counted = Some(input_tokens);
    }

    fn warning(&self, out: &mut Vec<Outgoing>, message: String) {
        out.push(notification(ServerNotification::Warning(
            WarningNotification {
                thread_id: Some(self.thread_id.clone()),
                message,
            },
        )));
    }

    fn error_reported(&self, out: &mut Vec<Outgoing>, message: String) {
        out.push(notification(ServerNotification::Error(ErrorNotification {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            error: TurnError {
                message,
                code: None,
            },
            will_retry: false,
            retry: None,
        })));
    }

    // A review's start and end: items that start and complete at
    // once, as Codex's do. The reviewer's items have the first as
    // their parent.
    fn review_item(&mut self, out: &mut Vec<Outgoing>, item: Item) {
        out.push(self.item_started(item.clone()));
        out.push(self.item_completed(item));
    }

    fn turn(&self) -> String {
        self.turn_id.clone().unwrap_or_default()
    }

    /// The file change an edit's preview shows, its path as the turn's diff
    /// names it.
    fn applied_of(&self, preview: Option<&DiffPreview>) -> Option<AppliedEdit> {
        match preview? {
            DiffPreview::UnifiedDiff(diff) => Some(AppliedEdit {
                path: self.diff_path(&diff.path),
                before: Some(diff.old_content.clone()),
                after: diff.new_content.clone(),
            }),
            DiffPreview::WriteNew(new) => Some(AppliedEdit {
                path: self.diff_path(&new.path),
                before: None,
                after: new.content.clone(),
            }),
            DiffPreview::FileNotYetExists => None,
        }
    }

    /// `path` relative to the thread's folder with `/` between parts, as
    /// git names it; a path outside the folder stays as given.
    fn diff_path(&self, path: &str) -> String {
        let path = std::path::Path::new(path);
        let relative = match &self.agent {
            Some(ThreadAgent(agent)) => path.strip_prefix(&agent.project_root).unwrap_or(path),
            None => path,
        };
        if relative.is_absolute() {
            return relative.to_string_lossy().replace('\\', "/");
        }
        relative
            .components()
            .filter(|part| !matches!(part, std::path::Component::CurDir))
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Adds an applied edit to the turn's diff and sends the diff when it
    /// changed, as Codex: an edit Koda couldn't preview ends the diff.
    fn track_edit(&mut self, out: &mut Vec<Outgoing>, applied: Option<AppliedEdit>) {
        let had_diff = self.turn_diff.diff().is_some();
        match applied {
            Some(edit) => {
                self.turn_diff
                    .record(&edit.path, edit.before.as_deref(), Some(&edit.after))
            }
            None => self.turn_diff.invalidate(),
        }
        let diff = self.turn_diff.diff().map(str::to_string);
        if had_diff || diff.is_some() {
            out.push(self.turn_diff_updated(diff.unwrap_or_default()));
        }
    }

    fn turn_diff_updated(&self, diff: String) -> Outgoing {
        notification(ServerNotification::TurnDiffUpdated(
            TurnDiffUpdatedNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                diff,
            },
        ))
    }

    /// What call `tool_call_id` would have done, and the changes it would
    /// have made, for its item: set when it is blocked or asked about.
    pub(crate) fn note_detail(
        &mut self,
        tool_call_id: &str,
        detail: String,
        preview: Option<&koda_core::preview::DiffPreview>,
    ) {
        if let Some(call) = self.calls.get_mut(tool_call_id) {
            call.detail = Some(detail);
            call.changes = changes_of(preview);
        }
    }

    /// A sub-agent's approval request, with an id of the host's own: it is
    /// answered on its own reply, not through the turn.
    pub(crate) fn agent_approval(
        &mut self,
        request: koda_core::approval_flow::AgentApproval,
    ) -> (RequestId, ToolCallApprovalParams) {
        let id = self.new_request_id();
        let params = ToolCallApprovalParams {
            command: None,
            question: None,
            reading: None,
            repository: None,
            cwd: None,
            reason: None,
            outside_sandbox: false,
            background: false,
            thread_id: self.thread_id.clone(),
            turn_id: self.turn(),
            item_id: request.tool_call_id,
            tool: request.tool_name,
            detail: request.detail,
            changes: changes_of(request.preview.as_ref()),
            thread_message: None,
            folder_access: None,
            mac_apps: None,
            effect: effect_of(request.effect),
            allow_for_session: request.allow_for_session,
            agent: Some(koda_protocol::item::ApprovalAgent {
                name: request.agent_name,
                id: request.agent_id,
                thread_id: request.thread_id,
            }),
            session_commands: None,
            grant_root: grant_root_of(request.allow_for_session, request.grant_root),
            network_approval_context: None,
            proposed_network_policy_amendments: Vec::new(),
        };
        (id, with_command(params, request.command))
    }

    /// A request to reach a host off the proxy's allow-list, on the command
    /// that reached for it, as Codex asks with `networkApprovalContext`.
    pub(crate) fn network_approval(
        &mut self,
        request: koda_core::network_approval::NetworkApproval,
    ) -> (RequestId, ToolCallApprovalParams) {
        use koda_protocol::item::{
            NetworkApprovalContext, NetworkApprovalProtocol, NetworkPolicyAmendment,
            NetworkPolicyRuleAction,
        };
        let id = self.new_request_id();
        let protocol = match request.protocol {
            koda_sandbox::NetworkProtocol::Https => NetworkApprovalProtocol::Https,
            koda_sandbox::NetworkProtocol::Socks5Tcp => NetworkApprovalProtocol::Socks5Tcp,
        };
        let params =
            ToolCallApprovalParams {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                // With no command running, the question names none, and its
                // command is Codex's `network-access <target>`.
                item_id: request.tool_call_id.unwrap_or_default(),
                tool: "Bash".to_string(),
                detail: format!(
                    "Network access to {}:{} (not on the allow-list)",
                    request.host, request.port
                ),
                changes: Vec::new(),
                question: None,
                reading: request
                    .command
                    .as_deref()
                    .map(|command| koda_core::tools::command_reading(command, false, "")),
                repository: None,
                command: Some(request.command.unwrap_or_else(|| {
                    format!("network-access {}:{}", request.host, request.port)
                })),
                cwd: None,
                reason: None,
                outside_sandbox: false,
                background: false,
                thread_message: None,
                folder_access: None,
                mac_apps: None,
                effect: effect_of(koda_core::tools::ToolEffect::RemoteAction),
                allow_for_session: true,
                session_commands: None,
                grant_root: None,
                // As Codex proposes: allow the host for good, or refuse it.
                proposed_network_policy_amendments: [
                    NetworkPolicyRuleAction::Allow,
                    NetworkPolicyRuleAction::Deny,
                ]
                .into_iter()
                .map(|action| NetworkPolicyAmendment {
                    host: request.host.clone(),
                    action,
                })
                .collect(),
                network_approval_context: Some(NetworkApprovalContext {
                    host: request.host,
                    protocol,
                }),
                agent: None,
            };
        (id, params)
    }

    /// A request id for a request of the host's own, not the engine's: an
    /// MCP server's elicitation.
    pub(crate) fn new_request_id(&mut self) -> RequestId {
        match &self.shared_request_ids {
            Some(ids) => RequestId::Integer(ids.fetch_add(1, Ordering::Relaxed) + 1),
            None => {
                self.next_request += 1;
                RequestId::Integer(self.next_request)
            }
        }
    }

    fn request_id(&mut self, engine_id: String) -> RequestId {
        let id = match &self.shared_request_ids {
            Some(ids) => RequestId::Integer(ids.fetch_add(1, Ordering::Relaxed) + 1),
            None => {
                self.next_request += 1;
                RequestId::Integer(self.next_request)
            }
        };
        self.requests.insert(engine_id, id.clone());
        id
    }

    /// An id no other item of the thread has, as Codex's item ids are
    /// unique in a thread: a host's projector adds its opening's scope,
    /// since a thread opened again counts from one again.
    fn new_item_id(&mut self, prefix: &str) -> String {
        self.next_item += 1;
        if self.item_scope.is_empty() {
            format!("{prefix}-{}", self.next_item)
        } else {
            format!("{prefix}-{}-{}", self.item_scope, self.next_item)
        }
    }

    fn text_delta(&self, item_id: String, delta: String) -> TextDeltaNotification {
        TextDeltaNotification {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn(),
            item_id,
            delta,
        }
    }

    fn item_started(&self, item: Item) -> Outgoing {
        notification(ServerNotification::ItemStarted(ItemStartedNotification {
            thread_id: self.thread_id.clone(),
            turn_id: self.turn(),
            item,
            started_at_ms: now_ms(),
        }))
    }

    fn item_completed(&self, item: Item) -> Outgoing {
        notification(ServerNotification::ItemCompleted(
            ItemCompletedNotification {
                thread_id: self.thread_id.clone(),
                turn_id: self.turn(),
                item,
                completed_at_ms: now_ms(),
            },
        ))
    }

    /// The open item of `kind` for `parent`, started if there is none.
    fn open_text(
        &mut self,
        out: &mut Vec<Outgoing>,
        parent: &Option<String>,
        kind: TextKind,
    ) -> String {
        if let Some(open) = self.texts(kind).get(parent) {
            return open.id.clone();
        }
        let id = self.new_item_id(kind.prefix());
        out.push(self.item_started(kind.item(id.clone(), String::new(), None)));
        self.texts(kind).insert(
            parent.clone(),
            OpenText {
                id: id.clone(),
                text: String::new(),
            },
        );
        id
    }

    /// End the open text of `kind`; a message says what it was to the
    /// turn, when that is known.
    fn close_text(
        &mut self,
        out: &mut Vec<Outgoing>,
        parent: &Option<String>,
        kind: TextKind,
        phase: Option<MessagePhase>,
    ) {
        if let Some(open) = self.texts(kind).remove(parent) {
            out.push(self.item_completed(kind.item(open.id, open.text, phase)));
        }
    }

    fn texts(&mut self, kind: TextKind) -> &mut HashMap<Option<String>, OpenText> {
        match kind {
            TextKind::Message => &mut self.message,
            TextKind::Reasoning => &mut self.reasoning,
        }
    }

    fn compaction(
        &mut self,
        out: &mut Vec<Outgoing>,
        trigger: CompactionTrigger,
        status: EngineCompactionStatus,
    ) {
        let item =
            |open: &OpenCompaction, status, removed, tokens, reason| Item::ContextCompaction {
                messages_uncovered: None,
                id: open.id.clone(),
                trigger: open.trigger,
                status,
                context_percent: open.context_percent,
                messages_removed: removed,
                summary_tokens: tokens,
                reason,
            };
        if let EngineCompactionStatus::Started { context_percent } = status {
            let open = OpenCompaction {
                id: self.new_item_id("compaction"),
                trigger,
                context_percent: context_percent.map(|p| p as u64),
            };
            out.push(self.item_started(item(
                &open,
                CompactionStatus::InProgress,
                None,
                None,
                None,
            )));
            self.compaction = Some(open);
            return;
        }
        // `window` and `idle` have no start: start and end together.
        let open = match self.compaction.take() {
            Some(open) => open,
            None => {
                let open = OpenCompaction {
                    id: self.new_item_id("compaction"),
                    trigger,
                    context_percent: None,
                };
                out.push(self.item_started(item(
                    &open,
                    CompactionStatus::InProgress,
                    None,
                    None,
                    None,
                )));
                open
            }
        };
        let done = match status {
            EngineCompactionStatus::Completed {
                messages_removed,
                summary_tokens,
                messages_uncovered,
            } => {
                let mut done = item(
                    &open,
                    CompactionStatus::Completed,
                    Some(messages_removed as u64),
                    summary_tokens.map(|t| t as u64),
                    None,
                );
                if let Item::ContextCompaction {
                    messages_uncovered: uncovered,
                    ..
                } = &mut done
                {
                    *uncovered = (messages_uncovered > 0).then_some(messages_uncovered as u64);
                }
                done
            }
            EngineCompactionStatus::Skipped { reason } => {
                item(&open, CompactionStatus::Skipped, None, None, Some(reason))
            }
            EngineCompactionStatus::Failed { error } => {
                item(&open, CompactionStatus::Failed, None, None, Some(error))
            }
            EngineCompactionStatus::Started { .. } => unreachable!("handled above"),
        };
        out.push(self.item_completed(done));
    }

    /// Complete every open item: the turn ended.
    fn close_all(&mut self, out: &mut Vec<Outgoing>) {
        let parents: Vec<Option<String>> = self
            .reasoning
            .keys()
            .chain(self.message.keys())
            .cloned()
            .collect();
        for parent in parents {
            self.close_text(out, &parent, TextKind::Reasoning, None);
            self.close_text(out, &parent, TextKind::Message, None);
        }
        let mut open: Vec<(String, OpenCall)> = self.calls.drain().collect();
        open.sort_by(|a, b| a.0.cmp(&b.0));
        for (id, call) in open {
            let item = Item::ToolCall {
                id,
                kind: Some(ToolKind::of(&call.tool)),
                command_actions: command_actions(&call.tool, &call.arguments),
                title: crate::tool_summary::title(&call.tool, &call.arguments),
                tool: call.tool,
                arguments: call.arguments,
                effect: Some(call.effect),
                status: ToolCallStatus::Cancelled,
                output: None,
                exit_code: None,
                duration_ms: None,
                detail: call.detail,
                changes: call.changes,
                progress: call.progress,
                receiver_thread_ids: Vec::new(),
                job_change: call.job_change,
                sent_message: call.sent_message,
                mac_app_reading: call.mac_app_reading,
            };
            out.push(self.item_completed(item));
        }
        if let Some(open) = self.compaction.take() {
            out.push(self.item_completed(Item::ContextCompaction {
                id: open.id,
                trigger: open.trigger,
                status: CompactionStatus::Failed,
                context_percent: open.context_percent,
                messages_removed: None,
                summary_tokens: None,
                messages_uncovered: None,
                reason: Some("the turn ended first".into()),
            }));
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TextKind {
    Message,
    Reasoning,
}

impl TextKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Message => "msg",
            Self::Reasoning => "reasoning",
        }
    }

    fn item(self, id: String, text: String, phase: Option<MessagePhase>) -> Item {
        match self {
            Self::Message => Item::AgentMessage { id, text, phase },
            Self::Reasoning => Item::Reasoning { id, text },
        }
    }
}

fn notification(n: ServerNotification) -> Outgoing {
    Outgoing::Notification(n)
}

/// Engine usage on the protocol.
pub fn usage_of(usage: &UsageTotals) -> Usage {
    let n = |v: i64| v.max(0) as u64;
    Usage {
        input_tokens: n(usage.input_tokens()),
        cached_input_tokens: n(usage.cache_read_tokens),
        cache_write_input_tokens: n(usage.cache_creation_tokens),
        output_tokens: n(usage.completion_tokens),
        reasoning_output_tokens: n(usage.thinking_tokens),
        model_calls: n(usage.api_calls),
        web_search_requests: n(usage.web_search_requests),
    }
}

fn status_of(outcome: ToolOutcome) -> ToolCallStatus {
    match outcome {
        ToolOutcome::Success => ToolCallStatus::Completed,
        ToolOutcome::Error => ToolCallStatus::Failed,
        ToolOutcome::Declined => ToolCallStatus::Declined,
        ToolOutcome::Cancelled => ToolCallStatus::Cancelled,
    }
}

fn effect_of(effect: koda_core::tools::ToolEffect) -> ToolEffect {
    use koda_core::tools::ToolEffect as E;
    match effect {
        E::ReadOnly => ToolEffect::ReadOnly,
        E::RemoteAction => ToolEffect::RemoteAction,
        E::LocalMutation => ToolEffect::LocalMutation,
        E::Destructive => ToolEffect::Destructive,
    }
}

/// The file changes a preview shows, in Codex's shape.
fn changes_of(preview: Option<&DiffPreview>) -> Vec<FileUpdateChange> {
    match preview {
        Some(DiffPreview::UnifiedDiff(diff)) => vec![FileUpdateChange {
            path: diff.path.clone(),
            kind: PatchChangeKind::Update { move_path: None },
            diff: diff.unified_text(),
        }],
        Some(DiffPreview::WriteNew(new)) => vec![FileUpdateChange {
            path: new.path.clone(),
            kind: PatchChangeKind::Add,
            diff: new.content.clone(),
        }],
        Some(DiffPreview::FileNotYetExists) | None => Vec::new(),
    }
}

/// One model call's tokens, in Codex's breakdown.
/// The folder `acceptForSession` covers, as the protocol sends it: only
/// when the request offers that answer.
fn grant_root_of(allow_for_session: bool, root: Option<std::path::PathBuf>) -> Option<String> {
    root.filter(|_| allow_for_session)
        .map(|root| root.to_string_lossy().into_owned())
}

/// `params` with the command it is about, when it is about one.
fn with_command(
    mut params: ToolCallApprovalParams,
    command: Option<koda_core::tools::ApprovalCommand>,
) -> ToolCallApprovalParams {
    if let Some(command) = command {
        params.command = Some(command.command);
        params.cwd = Some(command.cwd.to_string_lossy().into_owned());
        params.question = command.question;
        params.reading = command.reading;
        params.reason = command.reason;
        params.outside_sandbox = command.outside_sandbox;
        params.background = command.background;
        if params.allow_for_session {
            params.session_commands = command.session_commands;
            params.repository = command
                .repository
                .map(|at| at.to_string_lossy().into_owned());
        }
    }
    params
}

/// Now, in Unix milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub(crate) fn breakdown_of(usage: &UsageTotals) -> TokenUsageBreakdown {
    let count = |n: i64| n.max(0) as u64;
    let input = count(usage.input_tokens());
    let output = count(usage.completion_tokens);
    TokenUsageBreakdown {
        total_tokens: input + output,
        input_tokens: input,
        cached_input_tokens: count(usage.cache_read_tokens),
        cache_write_input_tokens: count(usage.cache_creation_tokens),
        output_tokens: output,
        reasoning_output_tokens: count(usage.thinking_tokens),
    }
}

fn add_usage(total: &mut Usage, call: &Usage) {
    total.input_tokens += call.input_tokens;
    total.cached_input_tokens += call.cached_input_tokens;
    total.cache_write_input_tokens += call.cache_write_input_tokens;
    total.output_tokens += call.output_tokens;
    total.reasoning_output_tokens += call.reasoning_output_tokens;
    total.model_calls += call.model_calls;
    total.web_search_requests += call.web_search_requests;
}

fn add(total: &mut TokenUsageBreakdown, call: &TokenUsageBreakdown) {
    total.total_tokens += call.total_tokens;
    total.input_tokens += call.input_tokens;
    total.cached_input_tokens += call.cached_input_tokens;
    total.cache_write_input_tokens += call.cache_write_input_tokens;
    total.output_tokens += call.output_tokens;
    total.reasoning_output_tokens += call.reasoning_output_tokens;
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_core::engine::event::{CompactionStatus as CS, CompactionTrigger as CT};
    use serde_json::json;

    /// A `Bash` call says what its command does, one action per command, as
    /// Codex's `commandActions`; other tools say nothing.
    #[test]
    fn a_command_says_what_it_does() {
        let actions = command_actions("Bash", &json!({"command": "cat Cargo.toml && rg GUI docs"}));
        assert_eq!(
            serde_json::to_value(&actions).unwrap(),
            json!([
                {"type": "read", "command": "cat Cargo.toml", "name": "Cargo.toml", "path": "Cargo.toml"},
                {"type": "search", "command": "rg GUI docs", "query": "GUI", "path": "docs"},
            ])
        );
        assert_eq!(
            serde_json::to_value(command_actions("Bash", &json!({"command": "cargo build"})))
                .unwrap(),
            json!([{"type": "unknown", "command": "cargo build"}])
        );
        assert!(command_actions("Read", &json!({"command": "ls"})).is_empty());
    }

    fn run(p: &mut EventProjector, events: Vec<(Option<&str>, EngineEvent)>) -> Vec<Value> {
        events
            .into_iter()
            .flat_map(|(parent, e)| p.project(parent, e))
            .map(|o| serde_json::from_str(&o.to_json().unwrap()).unwrap())
            .collect()
    }

    fn methods(lines: &[Value]) -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                let m = l["method"].as_str().unwrap();
                match l["params"]["item"]["type"].as_str() {
                    Some(t) => format!("{m} {t}"),
                    None => m.to_string(),
                }
            })
            .collect()
    }

    /// Every item that starts completes, once, after it starts.
    fn balanced(lines: &[Value]) {
        let mut open = std::collections::HashSet::new();
        for l in lines {
            let id = l["params"]["item"]["id"].as_str().map(str::to_string);
            match (l["method"].as_str().unwrap(), id) {
                ("item/started", Some(id)) => assert!(open.insert(id.clone()), "{id} twice"),
                ("item/completed", Some(id)) => assert!(open.remove(&id), "{id} not open"),
                _ => {}
            }
        }
        assert!(open.is_empty(), "never completed: {open:?}");
    }

    fn start(id: &str, name: &str) -> EngineEvent {
        EngineEvent::ToolCallStart {
            id: id.into(),
            name: name.into(),
            args: json!({"command": "cargo test"}),
            is_sub_agent: false,
            preview: None,
        }
    }

    fn result(id: &str, outcome: ToolOutcome) -> EngineEvent {
        EngineEvent::ToolCallResult {
            id: id.into(),
            name: "Bash".into(),
            output: "Exit code: 0".into(),
            outcome,
            exit_code: Some(0),
            duration_ms: Some(12),
        }
    }

    fn text(t: &str) -> EngineEvent {
        EngineEvent::TextDelta { text: t.into() }
    }

    fn turn_end(reason: TurnEndReason) -> EngineEvent {
        EngineEvent::TurnEnd {
            turn_id: "t1".into(),
            reason,
        }
    }

    /// A turn the provider declined fails with Codex's code for the two
    /// policy areas Codex names, and with none for the others.
    #[test]
    fn a_declined_turn_carries_codexs_policy_codes() {
        for (category, code) in [
            (Some("cyber"), Some("cyberPolicy")),
            (Some("bio"), Some("bioPolicy")),
            (Some("cryptanalysis"), None),
            (None, None),
        ] {
            let mut p = EventProjector::new("s1");
            let lines = run(
                &mut p,
                vec![
                    (
                        None,
                        EngineEvent::TurnStart {
                            turn_id: "t1".into(),
                        },
                    ),
                    (
                        None,
                        turn_end(TurnEndReason::Declined {
                            message: "declined".into(),
                            category: category.map(str::to_string),
                        }),
                    ),
                ],
            );
            let turn = &lines.last().unwrap()["params"]["turn"];
            assert_eq!(turn["status"], "failed", "{category:?}");
            assert_eq!(turn["error"]["message"], "declined");
            assert_eq!(turn["error"]["code"].as_str(), code, "{category:?}");
        }
    }

    #[test]
    fn a_turn_becomes_items_that_start_and_complete() {
        let mut p = EventProjector::new("s1");
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (None, EngineEvent::ThinkingStart),
                (None, EngineEvent::ThinkingDelta { text: "hmm".into() }),
                (None, EngineEvent::ThinkingDone),
                (None, text("Let me ")),
                (None, text("check.")),
                (
                    None,
                    EngineEvent::TextDone {
                        tools_follow: Some(true),
                    },
                ),
                (None, start("c1", "Bash")),
                (
                    None,
                    EngineEvent::ToolOutputLine {
                        id: "c1".into(),
                        line: "ok".into(),
                        is_stderr: false,
                    },
                ),
                (None, result("c1", ToolOutcome::Success)),
                (None, text("Done.")),
                (
                    None,
                    EngineEvent::TextDone {
                        tools_follow: Some(false),
                    },
                ),
                (
                    None,
                    EngineEvent::Info {
                        message: "not on the protocol".into(),
                    },
                ),
                (
                    None,
                    EngineEvent::TurnSummary {
                        turn_id: "t1".into(),
                        usage: UsageTotals {
                            prompt_tokens: 100,
                            completion_tokens: 20,
                            api_calls: 2,
                            ..Default::default()
                        },
                        elapsed_ms: 1500,
                    },
                ),
                (None, turn_end(TurnEndReason::Complete)),
            ],
        );
        assert_eq!(
            methods(&lines),
            [
                "turn/started",
                "item/started reasoning",
                "item/reasoning/textDelta",
                "item/completed reasoning",
                "item/started agentMessage",
                "item/agentMessage/delta",
                "item/agentMessage/delta",
                "item/completed agentMessage",
                "item/started toolCall",
                "item/toolCall/outputDelta",
                "item/completed toolCall",
                "item/started agentMessage",
                "item/agentMessage/delta",
                "item/completed agentMessage",
                "turn/completed",
            ]
        );
        balanced(&lines);
        assert_eq!(lines[7]["params"]["item"]["text"], "Let me check.");
        // A note before a call, then the answer, as Codex's `phase` says;
        // nothing while the text streams.
        assert_eq!(lines[7]["params"]["item"]["phase"], "commentary");
        assert_eq!(lines[13]["params"]["item"]["phase"], "final_answer");
        assert!(lines[4]["params"]["item"].get("phase").is_none());
        assert_eq!(lines[9]["params"]["delta"], "ok\n");
        let call = &lines[10]["params"]["item"];
        assert_eq!(call["status"], "completed");
        assert_eq!(call["arguments"]["command"], "cargo test");
        assert_eq!(call["output"], "Exit code: 0");
        assert_eq!(call["kind"], "execute");
        assert_eq!(call["exitCode"], 0);
        assert_eq!(call["durationMs"], 12);
        let turn = &lines[14]["params"]["turn"];
        assert_eq!(turn["status"], "completed");
        assert_eq!(turn["usage"]["inputTokens"], 100);
        assert_eq!(turn["usage"]["modelCalls"], 2);
        assert_eq!(turn["durationMs"], 1500);
        // Both ends in Unix seconds, as Codex's; the start as it started.
        let started = lines[0]["params"]["turn"]["startedAt"].as_i64().unwrap();
        assert!(started > 1_700_000_000);
        assert!(lines[0]["params"]["turn"]["completedAt"].is_null());
        assert_eq!(turn["startedAt"], started);
        assert!(turn["completedAt"].as_i64().unwrap() >= started);
        assert!(lines.iter().all(|l| l["params"]["threadId"] == "s1"));
    }

    /// An edit nobody was asked about carries its changes from its start
    /// to its end, as Codex's `fileChange` item does, and says it is an
    /// edit.
    #[test]
    fn an_edit_carries_its_changes_whether_or_not_anyone_was_asked() {
        use koda_core::preview::{DiffPreview, UnifiedDiffPreview};
        let mut p = EventProjector::new("s1");
        let preview = DiffPreview::UnifiedDiff(UnifiedDiffPreview {
            path: "notes.txt".into(),
            old_content: "one\ntwo\n".into(),
            new_content: "one\nthree\n".into(),
            hunks: Vec::new(),
            truncated: true,
        });
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (
                    None,
                    EngineEvent::ToolCallStart {
                        id: "e1".into(),
                        name: "Edit".into(),
                        args: json!({"file_path": "notes.txt"}),
                        is_sub_agent: false,
                        preview: Some(preview),
                    },
                ),
                (
                    None,
                    EngineEvent::ToolCallResult {
                        id: "e1".into(),
                        name: "Edit".into(),
                        output: "Edited notes.txt".into(),
                        outcome: ToolOutcome::Success,
                        exit_code: None,
                        duration_ms: None,
                    },
                ),
            ],
        );
        for line in &lines[1..3] {
            let call = &line["params"]["item"];
            assert_eq!(call["kind"], "edit", "{line}");
            let change = &call["changes"][0];
            assert_eq!(change["path"], "notes.txt");
            // The whole diff, not the preview's shortened hunks.
            let diff = change["diff"].as_str().unwrap();
            assert!(diff.contains("-two") && diff.contains("+three"), "{diff}");
        }
    }

    /// An edit's approval carries the diff, as Codex's file-change approval
    /// does: the person sees what would change before saying yes. In Auto
    /// with a sandbox only an edit of Koda's own settings asks, which a
    /// test can't arrange per process, so this is tested here.
    #[test]
    fn an_edits_approval_carries_its_diff() {
        use koda_core::preview::{DiffPreview, UnifiedDiffPreview};
        let mut p = EventProjector::new("s1");
        let preview = DiffPreview::UnifiedDiff(UnifiedDiffPreview {
            path: "config.toml".into(),
            old_content: "model = \"a\"\n".into(),
            new_content: "model = \"b\"\n".into(),
            hunks: Vec::new(),
            truncated: true,
        });
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (None, start("e1", "Edit")),
                (
                    None,
                    EngineEvent::ApprovalRequest {
                        id: "engine-a".into(),
                        tool_call_id: "e1".into(),
                        tool_name: "Edit".into(),
                        detail: "config.toml".into(),
                        command: None,
                        message: None,
                        folders: None,
                        mac_apps: None,
                        preview: Some(preview),
                        effect: koda_core::tools::ToolEffect::LocalMutation,
                        allow_for_session: true,
                        grant_root: None,
                    },
                ),
            ],
        );
        let request = &lines[2];
        assert_eq!(request["method"], "item/toolCall/requestApproval");
        assert_eq!(request["params"]["allowForSession"], true);
        let change = &request["params"]["changes"][0];
        assert_eq!(change["path"], "config.toml");
        let diff = change["diff"].as_str().unwrap();
        assert!(
            diff.contains("-model = \"a\"") && diff.contains("+model = \"b\""),
            "{diff}"
        );
    }

    /// An edit in the notes vault says which folder "for the thread"
    /// covers, as Codex's `grantRoot`; with no such answer offered, none.
    #[test]
    fn a_vault_edits_approval_names_the_folder_the_thread_answer_covers() {
        for (offered, want) in [(true, json!("/home/me/notes")), (false, Value::Null)] {
            let mut p = EventProjector::new("s1");
            let lines = run(
                &mut p,
                vec![
                    (
                        None,
                        EngineEvent::TurnStart {
                            turn_id: "t1".into(),
                        },
                    ),
                    (None, start("e1", "Write")),
                    (
                        None,
                        EngineEvent::ApprovalRequest {
                            id: "engine-a".into(),
                            tool_call_id: "e1".into(),
                            tool_name: "Write".into(),
                            detail: "/home/me/notes/a.md".into(),
                            command: None,
                            message: None,
                            folders: None,
                            mac_apps: None,
                            preview: None,
                            effect: koda_core::tools::ToolEffect::LocalMutation,
                            allow_for_session: offered,
                            grant_root: Some("/home/me/notes".into()),
                        },
                    ),
                ],
            );
            assert_eq!(lines[2]["params"]["grantRoot"], want, "offered: {offered}");
        }
    }

    #[test]
    fn an_approval_is_a_request_resolved_by_id_and_a_refusal_keeps_its_detail() {
        let mut p = EventProjector::new("s1");
        let mut lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (None, start("c1", "Bash")),
                (
                    None,
                    EngineEvent::ApprovalRequest {
                        id: "engine-a".into(),
                        tool_call_id: "c1".into(),
                        tool_name: "Bash".into(),
                        detail: "rm -rf build".into(),
                        command: koda_core::tools::approval_command(
                            "Bash",
                            &json!({"command": "rm -rf build", "reason": "stale"}),
                            std::path::Path::new("/work/app"),
                        )
                        .map(Box::new),
                        message: None,
                        folders: None,
                        mac_apps: None,
                        preview: None,
                        effect: koda_core::tools::ToolEffect::Destructive,
                        allow_for_session: false,
                        grant_root: None,
                    },
                ),
            ],
        );
        let resolved = p.resolved("engine-a").unwrap();
        lines.push(serde_json::from_str(&resolved.to_json().unwrap()).unwrap());
        assert!(p.resolved("engine-a").is_none(), "resolved once");
        lines.extend(run(
            &mut p,
            vec![(None, result("c1", ToolOutcome::Declined))],
        ));

        let request = &lines[2];
        assert_eq!(request["method"], "item/toolCall/requestApproval");
        assert_eq!(request["id"], 1);
        assert_eq!(request["params"]["itemId"], "c1");
        assert_eq!(request["params"]["effect"], "destructive");
        // The command as fields, as Codex's command approval has them.
        assert_eq!(request["params"]["command"], "rm -rf build");
        assert_eq!(request["params"]["cwd"], "/work/app");
        assert_eq!(request["params"]["reason"], "stale");
        assert!(
            request["params"].get("outsideSandbox").is_none(),
            "false is left out"
        );
        assert_eq!(lines[3]["method"], "serverRequest/resolved");
        assert_eq!(lines[3]["params"]["requestId"], 1);
        let call = &lines[4]["params"]["item"];
        assert_eq!(call["status"], "declined");
        assert_eq!(call["detail"], "rm -rf build");
    }

    /// What a yes for the thread covers reaches the client as the prompt
    /// shows it, and only when that answer is offered.
    #[test]
    fn a_joined_command_s_approval_lists_what_the_thread_answer_covers() {
        let repository = tempfile::tempdir().unwrap();
        std::fs::create_dir(repository.path().join(".git")).unwrap();
        for (allow_for_session, listed) in [
            (true, json!(["git add …", "git commit …"])),
            (false, serde_json::Value::Null),
        ] {
            let mut p = EventProjector::new("s1");
            let asked = EngineEvent::ApprovalRequest {
                id: "engine-a".into(),
                tool_call_id: "c1".into(),
                tool_name: "Bash".into(),
                detail: "git add a".into(),
                command: koda_core::tools::approval_command(
                    "Bash",
                    &json!({
                        "command": "git add a && git commit -m x", "outside_sandbox": true,
                        "prefix_rule": ["git", "commit"],
                    }),
                    repository.path(),
                )
                .map(Box::new),
                message: None,
                folders: None,
                mac_apps: None,
                preview: None,
                effect: koda_core::tools::ToolEffect::Destructive,
                allow_for_session,
                grant_root: None,
            };
            let turn = EngineEvent::TurnStart {
                turn_id: "t1".into(),
            };
            let lines = run(
                &mut p,
                vec![(None, turn), (None, start("c1", "Bash")), (None, asked)],
            );
            let sent = &lines[2]["params"];
            assert_eq!(sent["sessionCommands"], listed);
        }
    }

    #[test]
    /// A sub-agent's events with no thread of their own (a review's
    /// reviewer, a cached answer) go out in the thread's turn, flat, as
    /// Codex forwards its reviewer's: no turn of their own, no parent mark.
    /// A sub-agent with a thread has its own turn there (the host sink's).
    fn a_sub_agent_s_events_without_a_thread_are_the_turn_s_own_items() {
        let mut p = EventProjector::new("s1");
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (None, start("agent", "InvokeAgent")),
                (
                    Some("agent"),
                    EngineEvent::TurnStart {
                        turn_id: "sub".into(),
                    },
                ),
                (Some("agent"), start("c1", "Read")),
                (Some("agent"), text("found it")),
                (Some("agent"), result("c1", ToolOutcome::Success)),
                (Some("agent"), turn_end(TurnEndReason::Complete)),
                (None, result("agent", ToolOutcome::Success)),
                (None, turn_end(TurnEndReason::Complete)),
            ],
        );
        balanced(&lines);
        let turns = lines
            .iter()
            .filter(|l| l["method"] == "turn/started")
            .count();
        assert_eq!(turns, 1);
        assert!(lines.iter().any(|l| l["params"]["item"]["id"] == "c1"));
        assert!(
            lines
                .iter()
                .all(|l| l["params"].get("parentItemId").is_none()),
            "{lines:#?}"
        );
    }

    #[test]
    fn what_is_open_when_a_turn_stops_completes_with_it() {
        let mut p = EventProjector::new("s1");
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (None, text("partial")),
                (None, start("c1", "Bash")),
                (None, turn_end(TurnEndReason::Cancelled)),
            ],
        );
        balanced(&lines);
        let call = lines
            .iter()
            .find(|l| l["method"] == "item/completed" && l["params"]["item"]["id"] == "c1")
            .unwrap();
        assert_eq!(call["params"]["item"]["status"], "cancelled");
        assert_eq!(
            lines.last().unwrap()["params"]["turn"]["status"],
            "interrupted"
        );
    }

    #[test]
    fn compaction_is_an_item_and_a_retry_an_error_that_will_retry() {
        let mut p = EventProjector::new("s1");
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (
                    None,
                    EngineEvent::Compaction {
                        trigger: CT::Threshold,
                        status: CS::Started {
                            context_percent: Some(91),
                        },
                        notice: None,
                    },
                ),
                (
                    None,
                    EngineEvent::Compaction {
                        trigger: CT::Threshold,
                        status: CS::Completed {
                            messages_removed: 12,
                            summary_tokens: Some(300),
                            messages_uncovered: 5,
                        },
                        notice: None,
                    },
                ),
                (
                    None,
                    EngineEvent::Compaction {
                        trigger: CT::Window,
                        status: CS::Completed {
                            messages_removed: 3,
                            summary_tokens: None,
                            messages_uncovered: 0,
                        },
                        notice: None,
                    },
                ),
                (
                    None,
                    EngineEvent::Retry {
                        reason: RetryReason::RateLimit,
                        attempt: 1,
                        max_attempts: 5,
                        delay_ms: 1000,
                        notice: Some(Notice::Warn("Rate limited; retrying".into())),
                    },
                ),
                (
                    None,
                    turn_end(TurnEndReason::Error {
                        message: "gave up".into(),
                    }),
                ),
            ],
        );
        balanced(&lines);
        let done = &lines[2]["params"]["item"];
        assert_eq!(done["status"], "completed");
        assert_eq!(done["contextPercent"], 91);
        assert_eq!(done["summaryTokens"], 300);
        assert_eq!(done["messagesUncovered"], 5);
        assert_eq!(lines[3]["method"], "item/started");
        assert_eq!(lines[4]["params"]["item"]["trigger"], "window");
        let error = &lines[5];
        assert_eq!(error["method"], "error");
        assert_eq!(error["params"]["willRetry"], true);
        assert_eq!(error["params"]["retry"]["reason"], "rateLimit");
        let turn = &lines[6]["params"]["turn"];
        assert_eq!(turn["status"], "failed");
        assert_eq!(turn["error"]["message"], "gave up");
    }

    /// A sub-agent's notice is its call's progress: sent at once, and kept
    /// on the completed item. The thread's own `Info` lines aren't sent.
    #[test]
    fn a_notice_about_a_call_is_its_progress() {
        let mut p = EventProjector::new("s1");
        let info = |m: &str| EngineEvent::Info { message: m.into() };
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (None, start("call-1", "InvokeAgent")),
                (
                    Some("call-1"),
                    info("  \u{23f3} explore: reached max turns (3)"),
                ),
                (None, info("Running 2 tools in parallel...")),
                (None, result("call-1", ToolOutcome::Success)),
            ],
        );
        assert_eq!(
            methods(&lines),
            [
                "turn/started",
                "item/started toolCall",
                "item/toolCall/progress",
                "item/completed toolCall",
            ]
        );
        assert_eq!(lines[2]["params"]["itemId"], "call-1");
        assert_eq!(
            lines[2]["params"]["message"],
            "\u{23f3} explore: reached max turns (3)"
        );
        assert_eq!(
            lines[3]["params"]["item"]["progress"],
            json!(["\u{23f3} explore: reached max turns (3)"])
        );
    }

    /// A background agent's calls, sent after its turn has ended, count in
    /// the thread's total and under the agent's name.
    #[test]
    fn a_background_agents_usage_counts_under_its_name_outside_a_turn() {
        let mut p = EventProjector::new("s1");
        let usage = UsageTotals {
            prompt_tokens: 70,
            completion_tokens: 7,
            ..Default::default()
        };
        let lines = run(
            &mut p,
            vec![
                (
                    Some("agent-a1"),
                    EngineEvent::SubAgentStart {
                        agent_name: "explore".into(),
                    },
                ),
                (Some("agent-a1"), EngineEvent::ModelUsage { usage }),
            ],
        );
        assert_eq!(methods(&lines), ["thread/tokenUsage/updated"]);
        assert_eq!(p.tokens.total.input_tokens, 70);
        let explore = p.tokens.by_agent.get("explore").expect("under its name");
        assert_eq!(explore.input_tokens, 70);
        assert_eq!(explore.model_calls, 1);
        assert!(!p.tokens.by_agent.contains_key("main"));
    }

    /// `thread/context/read` during a turn: the breakdown of the thread's
    /// own latest request, scaled by the provider's count of it, plus the
    /// replies of its calls since. Another model call of the thread (a
    /// goal judge's, a web tool's) and a sub-agent's request don't count; a
    /// new measure starts the replies over and keeps the calibration.
    #[test]
    fn context_is_the_latest_measure_calibrated_plus_replies_since() {
        let mut p = EventProjector::new("s1");
        assert_eq!(p.context(None), None, "nothing measured yet");
        let measured = |messages: u64| EngineEvent::ContextBreakdown {
            breakdown: ContextBreakdown {
                context_window: 1_000,
                categories: koda_protocol::context::ContextCategories {
                    messages,
                    autocompact_buffer: 150,
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        let counted = |input_tokens: u64, output_tokens: u64| EngineEvent::ContextCounted {
            input_tokens,
            output_tokens,
        };
        let other_call = EngineEvent::ModelUsage {
            usage: UsageTotals {
                prompt_tokens: 5_000,
                completion_tokens: 70,
                api_calls: 1,
                ..Default::default()
            },
        };

        run(&mut p, vec![(None, measured(100))]);
        let before = p.context(None).unwrap();
        assert_eq!((before.used, before.last_call_input_tokens), (100, None));

        run(
            &mut p,
            vec![
                (Some("call-1"), measured(900)),
                (None, counted(150, 30)),
                (Some("call-1"), counted(50, 7)),
                (None, other_call),
            ],
        );
        let context = p.context(None).unwrap();
        assert_eq!(
            context.categories.messages, 150,
            "100 estimated, 150 counted"
        );
        assert_eq!(context.categories.since_last_update, 30);
        assert_eq!(context.used, 180);
        assert_eq!(context.categories.free_space, 1_000 - 180 - 150);
        assert_eq!(context.last_call_input_tokens, Some(150));

        // A second reply before the next measure adds to what came since,
        // and doesn't calibrate: its request isn't the one measured.
        run(&mut p, vec![(None, counted(900, 20))]);
        let context = p.context(None).unwrap();
        assert_eq!(context.categories.since_last_update, 50);
        assert_eq!(context.categories.messages, 150);

        run(&mut p, vec![(None, measured(160))]);
        let context = p.context(None).unwrap();
        assert_eq!(context.categories.since_last_update, 0);
        assert_eq!(context.used, 240, "160 at the same factor");
    }

    /// Token counts go out after each call: the thread's own calls as
    /// `last`, every call in `total`, a sub-agent's included.
    #[test]
    fn token_usage_goes_out_after_every_call() {
        let mut p = EventProjector::new("s1");
        let call = |prompt: i64, completion: i64| EngineEvent::ModelUsage {
            usage: UsageTotals {
                prompt_tokens: prompt,
                completion_tokens: completion,
                api_calls: 1,
                ..Default::default()
            },
        };
        let lines = run(
            &mut p,
            vec![
                (
                    None,
                    EngineEvent::TurnStart {
                        turn_id: "t1".into(),
                    },
                ),
                (
                    None,
                    EngineEvent::ContextUsage {
                        used: 90,
                        max: 1000,
                    },
                ),
                (None, call(100, 10)),
                (Some("call-1"), call(50, 5)),
                (
                    Some("call-1"),
                    EngineEvent::ContextUsage {
                        used: 40,
                        max: 1000,
                    },
                ),
                (
                    None,
                    EngineEvent::ContextUsage {
                        used: 120,
                        max: 1000,
                    },
                ),
            ],
        );
        assert_eq!(
            methods(&lines),
            [
                "turn/started",
                "thread/tokenUsage/updated",
                "thread/tokenUsage/updated"
            ]
        );
        assert_eq!(lines[1]["params"]["tokenUsage"]["last"]["totalTokens"], 110);
        let usage = &lines[2]["params"]["tokenUsage"];
        assert!(usage.get("contextTokens").is_none(), "{usage}");
        assert_eq!(usage["modelContextWindow"], 1000);
        assert_eq!(usage["last"]["inputTokens"], 100);
        assert_eq!(usage["last"]["totalTokens"], 110);
        assert_eq!(usage["total"]["inputTokens"], 150);
        assert_eq!(usage["total"]["outputTokens"], 15);
        assert_eq!(lines[2]["params"]["turnId"], "t1");
    }

    /// A thread opened twice doesn't give two items one id: a client
    /// holds the first opening's stored items beside the second's new ones.
    #[test]
    fn item_ids_dont_repeat_across_a_threads_openings() {
        let ids = Arc::new(AtomicI64::new(0));
        let mut seen = std::collections::HashSet::new();
        for _ in 0..2 {
            let mut p = EventProjector::with_request_ids("s1", Arc::clone(&ids));
            let lines = run(
                &mut p,
                vec![
                    (None, turn_start()),
                    (None, text("hello")),
                    (None, EngineEvent::TextDone { tools_follow: None }),
                ],
            );
            for line in lines.iter().filter(|l| l["method"] == "item/completed") {
                let id = line["params"]["item"]["id"].as_str().unwrap().to_string();
                assert!(seen.insert(id.clone()), "{id} was given twice");
            }
        }
        assert_eq!(seen.len(), 2);
    }

    /// A call sends at most Codex's share of its output: ten thousand lines,
    /// each at most 8 KiB, cut at a character.
    #[test]
    fn a_calls_output_is_capped_as_codexs_is() {
        let mut p = EventProjector::new("s1");
        let line = |text: String| EngineEvent::ToolOutputLine {
            id: "c1".into(),
            line: text,
            is_stderr: false,
        };
        let mut events = vec![(None, start("c1", "Bash"))];
        events.push((None, line("é".repeat(MAX_DELTA_BYTES))));
        for i in 0..MAX_OUTPUT_DELTAS + 5 {
            events.push((None, line(format!("line {i}"))));
        }
        let lines = run(&mut p, events);
        let deltas: Vec<&str> = lines
            .iter()
            .filter(|l| l["method"] == "item/toolCall/outputDelta")
            .map(|l| l["params"]["delta"].as_str().unwrap())
            .collect();
        assert_eq!(deltas.len(), MAX_OUTPUT_DELTAS);
        let long = deltas[0];
        assert!(long.len() <= MAX_DELTA_BYTES + 5, "{}", long.len());
        assert!(long.ends_with("\u{2026}\n"), "cut, and says so");
        assert_eq!(
            deltas.last().unwrap(),
            &format!("line {}\n", MAX_OUTPUT_DELTAS - 2)
        );
    }

    fn edit_start(id: &str, path: &str, before: Option<&str>, after: &str) -> EngineEvent {
        use koda_core::preview::{UnifiedDiffPreview, WriteNewPreview};
        let preview = match before {
            Some(before) => DiffPreview::UnifiedDiff(UnifiedDiffPreview {
                path: path.into(),
                old_content: before.into(),
                new_content: after.into(),
                hunks: Vec::new(),
                truncated: false,
            }),
            None => DiffPreview::WriteNew(WriteNewPreview {
                path: path.into(),
                line_count: after.lines().count(),
                byte_count: after.len(),
                first_lines: Vec::new(),
                truncated: false,
                content: after.into(),
            }),
        };
        EngineEvent::ToolCallStart {
            id: id.into(),
            name: if before.is_some() { "Edit" } else { "Write" }.into(),
            args: json!({"file_path": path}),
            is_sub_agent: false,
            preview: Some(preview),
        }
    }

    fn edit_result(id: &str, outcome: ToolOutcome) -> EngineEvent {
        EngineEvent::ToolCallResult {
            id: id.into(),
            name: "Edit".into(),
            output: String::new(),
            outcome,
            exit_code: None,
            duration_ms: None,
        }
    }

    fn turn_start() -> EngineEvent {
        EngineEvent::TurnStart {
            turn_id: "t1".into(),
        }
    }

    fn diffs(lines: &[Value]) -> Vec<String> {
        lines
            .iter()
            .filter(|l| l["method"] == "turn/diff/updated")
            .map(|l| {
                assert_eq!(l["params"]["threadId"], "s1");
                assert_eq!(l["params"]["turnId"], "t1");
                l["params"]["diff"].as_str().unwrap().to_string()
            })
            .collect()
    }

    /// Each applied edit sends the turn's whole diff, each file against its
    /// content when the turn first edited it, and the turn sends it once
    /// more before it completes, as Codex's `turn/diff/updated`.
    #[test]
    fn the_turns_edits_are_sent_as_one_diff() {
        let mut p = EventProjector::new("s1");
        let lines = run(
            &mut p,
            vec![
                (None, turn_start()),
                (None, edit_start("e1", "a.txt", Some("one\n"), "two\n")),
                (None, edit_result("e1", ToolOutcome::Success)),
                (None, edit_start("e2", "a.txt", Some("two\n"), "three\n")),
                (None, edit_result("e2", ToolOutcome::Success)),
                (None, edit_start("w1", "./new.txt", None, "hi\n")),
                (None, edit_result("w1", ToolOutcome::Success)),
                (
                    None,
                    EngineEvent::TurnEnd {
                        turn_id: "t1".into(),
                        reason: TurnEndReason::Complete,
                    },
                ),
            ],
        );
        let sent = diffs(&lines);
        assert_eq!(sent.len(), 4, "{sent:?}");
        let last = &sent[3];
        assert_eq!(last, &sent[2]);
        assert_eq!(last.matches("diff --git a/a.txt b/a.txt").count(), 1);
        assert!(last.contains("-one\n+three\n"), "{last}");
        assert!(last.contains("--- /dev/null\n+++ b/new.txt\n"), "{last}");
        let methods = methods(&lines);
        assert_eq!(methods[methods.len() - 2], "turn/diff/updated");
        assert_eq!(methods[methods.len() - 1], "turn/completed");
    }

    /// Edits that didn't apply, a sub-agent's edits and a new turn's start
    /// leave the diff alone; an edit that undoes the turn's change sends it
    /// empty.
    #[test]
    fn only_the_threads_applied_edits_are_in_the_diff() {
        let mut p = EventProjector::new("s1");
        let lines = run(
            &mut p,
            vec![
                (None, turn_start()),
                (None, edit_start("e1", "a.txt", Some("a\n"), "b\n")),
                (None, edit_result("e1", ToolOutcome::Error)),
                (None, edit_start("e2", "a.txt", Some("a\n"), "b\n")),
                (None, edit_result("e2", ToolOutcome::Declined)),
                (
                    Some("agent1"),
                    edit_start("e3", "a.txt", Some("a\n"), "b\n"),
                ),
                (Some("agent1"), edit_result("e3", ToolOutcome::Success)),
            ],
        );
        assert!(diffs(&lines).is_empty(), "{lines:?}");

        let lines = run(
            &mut p,
            vec![
                (None, edit_start("e4", "a.txt", Some("a\n"), "b\n")),
                (None, edit_result("e4", ToolOutcome::Success)),
                (None, edit_start("e5", "a.txt", Some("b\n"), "a\n")),
                (None, edit_result("e5", ToolOutcome::Success)),
            ],
        );
        let sent = diffs(&lines);
        assert_eq!(sent.len(), 2);
        assert!(sent[0].contains("-a\n+b\n"));
        assert_eq!(sent[1], "");
    }

    /// An applied edit Koda couldn't preview would make the diff wrong, so
    /// the turn has none from then on, as Codex's.
    #[test]
    fn an_edit_without_a_preview_ends_the_turns_diff() {
        let mut p = EventProjector::new("s1");
        let mut blind = start("e2", "Edit");
        if let EngineEvent::ToolCallStart { args, .. } = &mut blind {
            *args = json!({"file_path": "a.txt"});
        }
        let lines = run(
            &mut p,
            vec![
                (None, turn_start()),
                (None, edit_start("e1", "a.txt", Some("a\n"), "b\n")),
                (None, edit_result("e1", ToolOutcome::Success)),
                (None, blind),
                (None, edit_result("e2", ToolOutcome::Success)),
                (None, edit_start("e3", "b.txt", Some("a\n"), "b\n")),
                (None, edit_result("e3", ToolOutcome::Success)),
            ],
        );
        assert_eq!(diffs(&lines).len(), 2);
        assert_eq!(diffs(&lines)[1], "");
    }
}
