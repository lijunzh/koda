//! A session's background processes, the commands the model started with
//! `Bash {background: true}`, which outlive the turn. Codex's
//! `thread/backgroundTerminals/*`, under Koda's noun: `list`, `terminate`
//! and `clean`, and Koda's own `read` for what one printed. Stopping a turn leaves them running, as in Codex; a client
//! stops them with these, and Koda stops any left when it exits. When one
//! exits by itself, Koda tells the model, as Claude Code does, and reports
//! it with `session/backgroundTerminals/exited`.
//!
//! Clients needn't ask again to stay current: `changed` carries the whole
//! list each time it changes, as Claude Code's `background_tasks_changed`
//! carries its full live set, and `agentEnded` says how a background agent
//! ended, as its `task_notification` does. Codex has neither: its clients
//! list, and learn of a sub-agent from its thread's items.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `session/backgroundTerminals/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTerminalsListParams {
    /// An open session.
    pub session_id: String,
}

/// A background process that is still running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminal {
    /// Its id, for `terminate`: the process group's id, as a string.
    pub process_id: String,
    /// The command the model ran.
    pub command: String,
    /// What it does in a few words, when the model said: a name to list it
    /// by, as Claude Code lists its background commands. Koda's own; Codex
    /// has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The folder it started in.
    pub cwd: String,
    /// The operating system's id for the process leading its group.
    pub os_pid: u32,
    /// When it started, in Unix milliseconds. Koda's own; Codex has none.
    pub started_at: i64,
}

/// The answer to `session/backgroundTerminals/list`: the running ones,
/// oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalsListResponse {
    /// The running processes.
    pub data: Vec<BackgroundTerminal>,
    /// Whether the session will start a turn by itself for the model's
    /// background commands: one is still running, or has ended and the
    /// model hasn't been told yet. A sub-agent's commands don't count, nor
    /// do processes an ordinary command left running.
    /// Koda's own; `koda exec` waits while it's true, as `claude -p` waits
    /// for background work.
    #[serde(default)]
    pub waiting: bool,
    /// The model's background agents still running, oldest first. Koda's
    /// own; Claude Code lists its background agents beside its background
    /// commands. `terminate` stops one by its `agentId`, and `clean` stops
    /// them with the processes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<BackgroundAgent>,
}

/// A background agent that is still running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundAgent {
    /// Its id, as the model has it.
    pub agent_id: String,
    /// Which agent it is (`explore`, `task`, ...).
    pub agent_name: String,
    /// The task it was last given.
    pub prompt: String,
    /// When its latest run started, in Unix milliseconds.
    pub started_at: i64,
    /// Whether it waits for the person to approve one of its calls.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting_for_approval: bool,
    /// Its own session, where its runs are turns; absent until its first
    /// run has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The mode its next tool call runs in: its own trust (its declared
    /// trust, clamped to the mode it was started or continued in), or the
    /// session's mode when that is stricter. A session switched to Plan
    /// shows its agents in Plan; switched back, each returns to its own.
    pub mode: crate::state::TrustMode,
}

/// `session/backgroundTerminals/terminate`: stop one, and whatever it
/// started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTerminalsTerminateParams {
    /// An open session.
    pub session_id: String,
    /// From the list: a process's `processId`, or an agent's `agentId`.
    pub process_id: String,
}

/// The answer to `session/backgroundTerminals/terminate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalsTerminateResponse {
    /// Whether it was running and is now being stopped.
    pub terminated: bool,
}

/// `session/backgroundTerminals/read`: the end of what one printed. Reading
/// takes nothing from the model, which reads its output with `WriteStdin`.
/// Koda's own: Claude Code's clients open a background command's output;
/// Codex's have no way to ask for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTerminalsReadParams {
    /// An open session.
    pub session_id: String,
    /// The `processId` the list gave it. One that has exited can still be
    /// read while the session stays open.
    pub process_id: String,
}

/// The answer to `session/backgroundTerminals/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalsReadResponse {
    /// The end of its output, stdout and stderr as they came (a monitor's
    /// stderr after its stdout), as plain text; empty when it printed nothing. Absent when Koda kept none: an ordinary
    /// command left the process running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Whether it printed more before that.
    pub truncated: bool,
}

/// `session/backgroundTerminals/clean`: stop them all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTerminalsCleanParams {
    /// An open session.
    pub session_id: String,
}

/// The answer to `session/backgroundTerminals/clean`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalsCleanResponse {
    /// How many were running and are now being stopped. Koda's own; Codex
    /// answers with nothing.
    pub terminated: u32,
}

/// `session/backgroundTerminals/exited`: background processes the model
/// started have exited by themselves, and the model is being told, as
/// Claude Code tells Claude when a background task finishes. Its
/// `turnId` is the turn that tells it: a running one, or one Koda starts
/// for it when the session is idle. A process a client or Koda stopped
/// isn't reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalsExitedNotification {
    /// The session.
    pub session_id: String,
    /// The turn that tells the model.
    pub turn_id: String,
    /// The processes.
    pub data: Vec<BackgroundTerminalExit>,
}

/// A background process that exited by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalExit {
    /// Its id, as `list` gave it.
    pub process_id: String,
    /// The command the model ran.
    pub command: String,
    /// Its exit code; absent when a signal ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// `session/backgroundTerminals/changed`: what `list` would answer now, sent
/// whenever that changes: a process or agent starts or ends, an agent's
/// session, mode or wait for an approval changes, or `waiting` flips. A
/// burst of changes sends one. Also sent to a client right after it joins
/// an open session, so it learns what runs without waiting for the next
/// change. The whole set each time, to replace what the client had, as
/// Claude Code's `background_tasks_changed` does; Codex has no
/// notification for its background terminals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTerminalsChangedNotification {
    /// The session.
    pub session_id: String,
    /// The list as `session/backgroundTerminals/list` answers it.
    #[serde(flatten)]
    pub list: BackgroundTerminalsListResponse,
}

/// How a background agent ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundAgentStatus {
    /// It finished with an answer.
    Completed,
    /// It ended with an error.
    Failed,
    /// The model, a client or Koda stopped it.
    Stopped,
}

/// `session/backgroundTerminals/agentEnded`: a background agent's run ended,
/// sent as it ends, before the `changed` that drops it from the list, as
/// Claude Code's `task_notification` (completed, failed or stopped) comes
/// before its `background_tasks_changed`. The model is told of a finish at
/// its next step, or in a turn Koda starts for it; a stopped agent isn't
/// told. Not `exited`, which says the model is being told of a process and
/// names the turn telling it. Codex's nearest is a `subAgentActivity` item
/// in the parent thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundAgentEndedNotification {
    /// The session that started it.
    pub session_id: String,
    /// Its id, as `list` gave it.
    pub agent_id: String,
    /// Which agent it is (`explore`, `task`, ...).
    pub agent_name: String,
    /// Its own session, where the run's turn is; absent if it ended before
    /// it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// How it ended.
    pub status: BackgroundAgentStatus,
}
