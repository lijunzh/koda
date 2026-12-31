//! Messages from Koda to a client: notifications, and requests the client
//! answers (approvals, questions, the loop cap).
//!
//! Each is declared once, in `server_notifications!` or `server_requests!`,
//! as Codex declares its own.

use schemars::{JsonSchema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::rpc::{self, RequestId};
use crate::turn::{TurnError, Usage};

macro_rules! server_notifications {
    ($(
        $(#[doc = $doc:literal])*
        $variant:ident => $wire:literal ($params:ty)
    ),* $(,)?) => {
        /// A notification from Koda, decoded by method.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "method", content = "params")]
        pub enum ServerNotification {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $wire)]
                $variant($params),
            )*
        }

        impl ServerNotification {
            /// Every notification's wire name.
            pub const METHODS: &'static [&'static str] = &[$($wire),*];

            /// The method's wire name.
            pub const fn method(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $wire,)*
                }
            }
        }

        /// The schema's notification table: each one's parameters.
        pub(crate) fn notification_schemas(generator: &mut SchemaGenerator) -> Map<String, Value> {
            let mut table = Map::new();
            $(
                table.insert(
                    $wire.to_string(),
                    serde_json::json!({ "params": generator.subschema_for::<$params>() }),
                );
            )*
            table
        }
    };
}

macro_rules! server_requests {
    ($(
        $(#[doc = $doc:literal])*
        $variant:ident => $wire:literal {
            params: $params:ty,
            response: $response:ty $(,)?
        }
    ),* $(,)?) => {
        /// A request from Koda, decoded by method.
        // An approval's parameters are the largest by far; a request is
        // sent a few times a turn, so its size doesn't matter, and boxing
        // it would change every match on it.
        #[allow(clippy::large_enum_variant)]
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "method")]
        pub enum ServerRequest {
            $(
                $(#[doc = $doc])*
                #[serde(rename = $wire)]
                $variant {
                    /// The request's id.
                    id: RequestId,
                    /// The method's parameters.
                    params: $params,
                },
            )*
        }

        impl ServerRequest {
            /// Every request's wire name.
            pub const METHODS: &'static [&'static str] = &[$($wire),*];

            /// The request's id.
            pub fn id(&self) -> &RequestId {
                match self {
                    $(Self::$variant { id, .. } => id,)*
                }
            }

            /// The method's wire name.
            pub const fn method(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => $wire,)*
                }
            }
        }

        /// The schema's server-request table: each one's parameters and
        /// result.
        pub(crate) fn server_request_schemas(generator: &mut SchemaGenerator) -> Map<String, Value> {
            let mut table = Map::new();
            $(
                table.insert(
                    $wire.to_string(),
                    serde_json::json!({
                        "params": generator.subschema_for::<$params>(),
                        "result": generator.subschema_for::<$response>(),
                    }),
                );
            )*
            table
        }
    };
}

server_notifications! {
    /// A thread is ready.
    ThreadStarted => "thread/started" (crate::thread::ThreadStartedNotification),
    /// A thread was deleted.
    ThreadDeleted => "thread/deleted" (crate::thread::ThreadDeletedNotification),
    /// A thread was archived.
    ThreadArchived => "thread/archived" (crate::thread::ThreadArchivedNotification),
    /// An archived thread was brought back.
    ThreadUnarchived => "thread/unarchived" (crate::thread::ThreadUnarchivedNotification),
    /// A thread was named.
    ThreadNameUpdated => "thread/name/updated" (crate::thread::ThreadNameUpdatedNotification),
    /// A thread was put in a project, or taken out of one. Codex's.
    ThreadProjectUpdated => "thread/project/updated" (crate::project::ThreadProjectUpdatedNotification),
    /// A thread's line for a list changed.
    ThreadSummaryUpdated => "thread/summary/updated" (crate::thread::ThreadSummaryUpdatedNotification),
    /// Turns were taken out of a thread's history.
    ThreadReverted => "thread/reverted" (crate::thread::ThreadRevertedNotification),
    /// What a thread is doing changed.
    ThreadStatusChanged => "thread/status/changed" (crate::thread::ThreadStatusChangedNotification),
    ThreadSettingsUpdated => "thread/settings/updated" (crate::thread::ThreadSettingsUpdatedNotification),
    /// A thread's goal was set or changed.
    ThreadGoalUpdated => "thread/goal/updated" (crate::goal::ThreadGoalUpdatedNotification),
    /// A thread's goal was removed.
    ThreadGoalCleared => "thread/goal/cleared" (crate::goal::ThreadGoalClearedNotification),
    ThreadGoalJudged => "thread/goal/judged" (crate::goal::ThreadGoalJudgedNotification),
    ThreadGoalHeld => "thread/goal/held" (crate::goal::ThreadGoalHeldNotification),
    /// What the user may type next, after a turn of theirs, as Claude
    /// Code's prompt suggestions.
    ThreadPromptSuggestion => "thread/promptSuggestion" (crate::turn::ThreadPromptSuggestionNotification),
    /// The commands the second model held back that the user can still allow.
    ThreadHeldBack => "thread/heldBack" (crate::turn::ThreadHeldBackNotification),
    ThreadBackgroundTerminalsExited => "thread/backgroundTerminals/exited" (crate::background::BackgroundTerminalsExitedNotification),
    /// The thread's background processes and agents, whole, after they
    /// changed, or for a client that has just joined.
    ThreadBackgroundTerminalsChanged => "thread/backgroundTerminals/changed" (crate::background::BackgroundTerminalsChangedNotification),
    /// A background agent ended: completed, failed or stopped.
    ThreadBackgroundTerminalsAgentEnded => "thread/backgroundTerminals/agentEnded" (crate::background::BackgroundAgentEndedNotification),
    CommandExecOutputDelta => "command/exec/outputDelta" (crate::command_exec::CommandExecOutputDeltaNotification),
    /// A scheduled job was made or changed.
    JobUpdated => "job/updated" (crate::job::JobUpdatedNotification),
    /// A run of a scheduled job began, waits, ended or was skipped.
    JobRunUpdated => "job/run/updated" (crate::job::JobRunUpdatedNotification),
    /// A scheduled job was removed.
    JobDeleted => "job/deleted" (crate::job::JobDeletedNotification),
    /// A project was made, changed or removed. Codex's.
    ProjectChanged => "project/changed" (crate::project::ProjectChangedNotification),
    /// What changed under an `fs/watch`. Codex's `fs/changed`.
    FsChanged => "fs/changed" (crate::fs::FsChangedNotification),
    /// A thread's MCP server started, failed or was stopped while starting.
    McpServerStatusUpdated => "mcpServer/startupStatus/updated" (crate::mcp::McpServerStatusUpdatedNotification),
    /// A sign-in started with `mcpServer/oauth/login` finished.
    McpServerOauthLoginCompleted => "mcpServer/oauthLogin/completed" (crate::mcp::McpServerOauthLoginCompletedNotification),
    /// A turn began.
    TurnStarted => "turn/started" (crate::turn::TurnStartedNotification),
    /// A turn is over, however it ended.
    TurnCompleted => "turn/completed" (crate::turn::TurnCompletedNotification),
    /// The model rewrote its plan.
    TurnPlanUpdated => "turn/plan/updated" (crate::turn::TurnPlanUpdatedNotification),
    /// What the turn's edits have changed so far, as one unified diff.
    TurnDiffUpdated => "turn/diff/updated" (crate::turn::TurnDiffUpdatedNotification),
    /// The model kept repeating itself.
    TurnLoopGuard => "turn/loopGuard" (crate::turn::TurnLoopGuardNotification),
    /// An item began.
    ItemStarted => "item/started" (crate::item::ItemStartedNotification),
    /// An item finished.
    ItemCompleted => "item/completed" (crate::item::ItemCompletedNotification),
    /// More of the model's reply.
    AgentMessageDelta => "item/agentMessage/delta" (crate::item::TextDeltaNotification),
    /// More of the model's reasoning.
    ReasoningTextDelta => "item/reasoning/textDelta" (crate::item::TextDeltaNotification),
    /// A line of a running command's output.
    ToolCallOutputDelta => "item/toolCall/outputDelta" (crate::item::ToolCallOutputDeltaNotification),
    /// A notice about a running tool call.
    ToolCallProgress => "item/toolCall/progress" (crate::item::ToolCallProgressNotification),
    /// What the thread's model calls have used, sent after each one.
    ThreadTokenUsageUpdated => "thread/tokenUsage/updated" (crate::thread::ThreadTokenUsageUpdatedNotification),
    /// A request was answered, by this client or another, or by Koda.
    ServerRequestResolved => "serverRequest/resolved" (ServerRequestResolvedNotification),
    /// Something failed. With `willRetry`, Koda tries again and the turn
    /// goes on.
    Error => "error" (ErrorNotification),
    /// Something a person should know.
    Warning => "warning" (WarningNotification),
    /// Something in the config file needs a look, such as a key Koda
    /// doesn't know. Sent after `initialize`, as Codex's is.
    ConfigWarning => "configWarning" (crate::config::ConfigWarningNotification),
    /// The server is stopping to make way for a newer Koda, now or once
    /// the turns running in it finish. Sent to every client; one of the
    /// server's version asks its user to start it again.
    ServeUpdating => "serve/updating" (crate::serve::ServeUpdatingNotification),
    /// The download of the model for speech recognition: how far it is, or how it
    /// ended.
    DictationModelUpdated => "dictation/model/updated" (crate::dictation::DictationModelUpdatedNotification),
    /// The words of a dictation so far.
    DictationUpdated => "dictation/updated" (crate::dictation::DictationUpdatedNotification),
    /// A dictation is over, with all of its text.
    DictationCompleted => "dictation/completed" (crate::dictation::DictationCompletedNotification),
    /// `koda exec`'s last line: the run as a whole.
    ExecSummary => "exec/summary" (ExecSummary),
}

server_requests! {
    /// A tool call needs a yes before it runs.
    ToolCallApproval => "item/toolCall/requestApproval" {
        params: crate::item::ToolCallApprovalParams,
        response: crate::item::ToolCallApprovalResponse,
    },
    /// The model asked the user a question.
    UserInput => "item/tool/requestUserInput" {
        params: crate::item::UserInputParams,
        response: crate::item::UserInputResponse,
    },
    /// The turn reached its iteration cap.
    LoopCap => "turn/loopCap/requestDecision" {
        params: crate::turn::LoopCapParams,
        response: crate::turn::LoopCapResponse,
    },
    /// An MCP server asks the user for input during a tool call.
    McpServerElicitation => "mcpServer/elicitation/request" {
        params: crate::mcp::McpServerElicitationRequestParams,
        response: crate::mcp::McpServerElicitationRequestResponse,
    },
}

impl ServerNotification {
    /// The notification as it goes on the wire.
    pub fn to_rpc(&self) -> serde_json::Result<rpc::Notification> {
        let mut value = serde_json::to_value(self)?;
        let params = value.get_mut("params").map(Value::take);
        Ok(rpc::Notification {
            jsonrpc: rpc::Version,
            method: self.method().to_string(),
            params,
        })
    }
}

impl TryFrom<rpc::Notification> for ServerNotification {
    type Error = serde_json::Error;

    fn try_from(notification: rpc::Notification) -> Result<Self, serde_json::Error> {
        let rpc::Notification { method, params, .. } = notification;
        serde_json::from_value(serde_json::json!({ "method": method, "params": params }))
    }
}

impl ServerRequest {
    /// The request as it goes on the wire.
    pub fn to_rpc(&self) -> serde_json::Result<rpc::Request> {
        let mut value = serde_json::to_value(self)?;
        let params = value.get_mut("params").map(Value::take);
        Ok(rpc::Request::new(self.id().clone(), self.method(), params))
    }
}

impl TryFrom<rpc::Request> for ServerRequest {
    type Error = serde_json::Error;

    fn try_from(request: rpc::Request) -> Result<Self, Self::Error> {
        let rpc::Request {
            id, method, params, ..
        } = request;
        serde_json::from_value(serde_json::json!({ "id": id, "method": method, "params": params }))
    }
}

/// `serverRequest/resolved`: a request needs no answer any more. Other
/// clients dismiss their prompt. In `koda exec`, Koda answers its own
/// requests and sends this right after each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServerRequestResolvedNotification {
    /// The thread.
    pub thread_id: String,
    /// The request.
    pub request_id: RequestId,
}

/// `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ErrorNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn, when it happened in one.
    pub turn_id: Option<String>,
    /// What went wrong.
    pub error: TurnError,
    /// Whether Koda will try again. The turn goes on if so.
    pub will_retry: bool,
    /// The retry, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Retry>,
}

/// A model call that will be tried again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    /// Why.
    pub reason: RetryReason,
    /// The attempt that failed, counting from 1.
    pub attempt: u32,
    /// The attempts the call gets in all.
    pub max_attempts: u32,
    /// The wait before the next one.
    pub delay_ms: u64,
}

/// Why a model call is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RetryReason {
    /// The provider said to slow down.
    RateLimit,
    /// A connection failed or timed out.
    Network,
    /// The provider answered with a server error.
    ServerError,
    /// The reply's stream failed partway; what it had shown is discarded.
    StreamFailed,
    /// The context was too long; it was compacted first.
    ContextOverflow,
    /// The model returned nothing.
    EmptyResponse,
}

/// `warning`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WarningNotification {
    /// The thread, when it concerns one.
    pub thread_id: Option<String>,
    /// One sentence for a person.
    pub message: String,
}

/// `exec/summary`: the run as a whole. Only `koda exec` sends it, last.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecSummary {
    /// The thread.
    pub thread_id: String,
    /// Whether the run succeeded. An interrupted turn is not a failure.
    pub success: bool,
    /// Why it failed.
    pub error: Option<String>,
    /// The provider. Codex's `modelProvider`.
    pub model_provider: String,
    /// The model.
    pub model: String,
    /// The last reply.
    pub response: String,
    /// How the turn ended; `None` if it never did.
    pub turn_status: Option<crate::turn::TurnStatus>,
    /// Wall-clock time of the run.
    pub duration_ms: u64,
    /// Everything stored for the thread, sub-agents and the earlier turns
    /// of a resumed thread included.
    pub usage: Usage,
    /// `usage` by agent. The thread's own calls are under `main`.
    pub usage_by_agent: std::collections::BTreeMap<String, Usage>,
    /// The agent's own tool calls, by tool.
    pub tool_calls: std::collections::BTreeMap<String, u64>,
    /// Sub-agents' tool calls, by tool.
    pub sub_agent_tool_calls: std::collections::BTreeMap<String, u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{Item, ItemStartedNotification, ToolCallStatus};
    use serde_json::json;

    #[test]
    fn a_notification_goes_on_the_wire_as_method_and_params() {
        let n = ServerNotification::ItemStarted(ItemStartedNotification {
            thread_id: "s".into(),
            turn_id: "t".into(),
            item: Item::ToolCall {
                id: "c".into(),
                tool: "Read".into(),
                title: "Read(a)".into(),
                arguments: json!({"filePath": "a"}),
                effect: None,
                kind: None,
                status: ToolCallStatus::InProgress,
                output: None,
                detail: None,
                changes: Vec::new(),
                command_actions: Vec::new(),
                progress: Vec::new(),
                exit_code: None,
                duration_ms: None,
                receiver_thread_ids: Vec::new(),
                job_change: None,
                sent_message: None,
                mac_app_reading: None,
            },
            started_at_ms: 1_700_000_000_000,
        });
        let wire = serde_json::to_value(n.to_rpc().unwrap()).unwrap();
        assert_eq!(
            wire,
            json!({
                "jsonrpc": "2.0",
                "method": "item/started",
                "params": {
                    "threadId": "s",
                    "turnId": "t",
                    "item": {
                        "type": "toolCall", "id": "c", "title": "Read(a)",
                    "tool": "Read",
                        "arguments": {"filePath": "a"}, "status": "inProgress",
                        "output": null, "detail": null,
                    },
                    "startedAtMs": 1_700_000_000_000_i64,
                },
            })
        );
        let back: rpc::Notification = serde_json::from_value(wire).unwrap();
        assert_eq!(ServerNotification::try_from(back).unwrap(), n);
    }

    #[test]
    fn a_server_request_carries_its_id() {
        let r = ServerRequest::UserInput {
            id: RequestId::Integer(3),
            params: crate::item::UserInputParams {
                thread_id: "s".into(),
                turn_id: "t".into(),
                item_id: "c".into(),
                question: "Which?".into(),
                options: vec![],
            },
        };
        let wire = r.to_rpc().unwrap();
        assert_eq!(wire.id, RequestId::Integer(3));
        assert_eq!(wire.method, "item/tool/requestUserInput");
        assert_eq!(ServerRequest::try_from(wire).unwrap(), r);
    }

    #[test]
    fn every_name_is_listed_once() {
        let mut names: Vec<&str> = ServerNotification::METHODS
            .iter()
            .chain(ServerRequest::METHODS)
            .chain(crate::ClientRequest::METHODS)
            .copied()
            .collect();
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all);
    }
}
