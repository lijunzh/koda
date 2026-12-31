//! Items: the parts of a turn. Each starts and completes, with deltas in
//! between for those that stream.
//!
//! Koda has one item for every tool call, named by its tool, where Codex has
//! one per kind (`commandExecution`, `fileChange`, `mcpToolCall`…): Koda's
//! tools share one shape, and typed fields such as a command or a diff are
//! added when a client needs them, as `changes` was for a file edit's diff.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A tool call's `output` when Plan mode refused it, with status
/// `declined`: what the model reads in place of the tool's result. It says
/// why and what to do instead, and nothing about switching modes: a
/// headless run can't, and in a thread a person answers, leaving Plan is
/// theirs to do.
/// Clients read its `[plan mode]` start as "refused by the mode".
pub const PLAN_BLOCKED_MESSAGE: &str = "[plan mode] Not run: this thread is read-only, so \
     only tools that read are allowed. Don't retry it or try another way to make the change; \
     say in your answer what you would do instead.";

/// Opens a `Bash` approval's `detail` when the call asks to run outside
/// the sandbox, so a client can tell it from an ordinary destructive
/// command.
pub const OUTSIDE_SANDBOX_TAG: &str = "[outside the sandbox]";

/// A part of a turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Item {
    /// What the user said: a turn's prompt, or steering text added while it
    /// ran. Steering texts that reached the model together are one item.
    #[serde(rename_all = "camelCase")]
    UserMessage {
        /// The item's id.
        id: String,
        /// What the user sent, as `turn/start` or `turn/steer` took it, in
        /// order, as Codex's `userMessage` keeps its `content`. Images read
        /// from mentioned files aren't here: the mention names them.
        content: Vec<crate::turn::UserInput>,
        /// The client's ids for the messages it carries, where it gave them
        /// (`clientUserMessageId` on `turn/start` and `turn/steer`). Codex's
        /// item carries one, `clientId`; Koda's can carry several, since
        /// steering texts that reach the model together are one item.
        #[serde(alias = "clientMessageIds")]
        client_user_message_ids: Vec<String>,
    },
    /// Text from the model. Complete text on `item/completed`.
    #[serde(rename_all = "camelCase")]
    AgentMessage {
        /// The item's id.
        id: String,
        /// The text so far: empty when it starts.
        text: String,
        /// What the text is to the turn, as Codex's agent message says:
        /// a note on the way (`commentary`), as when tool calls follow it,
        /// or the turn's answer (`final_answer`). Codex's model says so
        /// itself; Koda's server sets it on completion from whether the
        /// same response asked for tools. Absent while it streams, and
        /// when the response was cut short.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<MessagePhase>,
    },
    /// The model's reasoning, where the provider shows it.
    #[serde(rename_all = "camelCase")]
    Reasoning {
        /// The item's id.
        id: String,
        /// The text so far: empty when it starts.
        text: String,
    },
    /// A tool call.
    #[serde(rename_all = "camelCase")]
    ToolCall {
        /// The call's id, from the model.
        id: String,
        /// The tool, such as `Bash` or `Edit`.
        tool: String,
        /// The call's heading on one line, the tool and what it was given,
        /// such as `Read(src/main.rs)` or `Grep("TODO" in src)`: ACP's
        /// `ToolCall.title`, which its agent sets. The server reads the
        /// arguments once for every client.
        title: String,
        /// The arguments the model gave.
        arguments: Value,
        /// What it does, as Koda classifies the call, the effect an approval
        /// names, so a client can colour or group it. Absent in turns stored
        /// before Koda sent it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effect: Option<ToolEffect>,
        /// What sort of tool it is, from ACP's list, so a client can pick
        /// a card or an icon without knowing every tool's name. Absent in
        /// turns stored before Koda sent it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ToolKind>,
        /// Where it stands.
        status: ToolCallStatus,
        /// What the model reads: the tool's output, or why it didn't run.
        /// Set on completion.
        output: Option<String>,
        /// The exit code of the command a `Bash` call ran, on
        /// completion, as Codex's `commandExecution` item has its
        /// `exitCode`. Absent for other tools and for a command that never
        /// exited (it was stopped or went to the background).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        /// How long the tool ran, in milliseconds, on completion, not
        /// counting a wait for approval, as Codex's items have
        /// `durationMs`. Absent for a call that never ran.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        /// What the call would do, in a line, when Koda asked about it or
        /// blocked it.
        detail: Option<String>,
        /// The file changes an `Edit` or `Write` makes, from its start,
        /// whether or not anyone was asked about it: Codex's `fileChange`
        /// item's `changes`, carried on Koda's one tool-call item.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changes: Vec<FileUpdateChange>,
        /// What a `Bash` call's command does, as far as its words show,
        /// one entry per command in it: reads a file, lists files, searches,
        /// or something else. Codex's `commandExecution` item's
        /// `commandActions`, carried on Koda's one tool-call item, from its
        /// start. Best effort, for a client to show; empty for other tools.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        command_actions: Vec<CommandAction>,
        /// The notices sent about it as `item/toolCall/progress` while it
        /// ran, in order: a sub-agent's, for an `InvokeAgent` call. Set on
        /// completion.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        progress: Vec<String>,
        /// The threads of the sub-agents the call ran, as Codex's
        /// `collabAgentToolCall` item's `receiverThreadIds`: an
        /// `InvokeAgent` call's, set once it completes. While it runs, the
        /// sub-agent's turn in its thread has the call's id. The alias is
        /// what items were stored with before 0.10.0.
        #[serde(
            default,
            alias = "receiverSessionIds",
            skip_serializing_if = "Vec::is_empty"
        )]
        receiver_thread_ids: Vec<String>,
        /// What a `ScheduleJob` call did to a job, on completion, for the
        /// client's card. Absent when it changed none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job_change: Option<Box<crate::job::JobChange>>,
        /// Where a `StartThread` or `MessageThread` call's message went, on
        /// completion, for the client's link. Absent when none was sent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent_message: Option<Box<crate::message::SentThreadMessage>>,
        /// What the call read from one of the Mac's own apps, on completion.
        /// Absent when it read none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mac_app_reading: Option<Box<crate::mac_apps::MacAppReading>>,
    },
    /// A review (`review/start`) began: the reviewer's tool calls follow in
    /// the turn, but not its own text. Codex's.
    #[serde(rename_all = "camelCase")]
    EnteredReviewMode {
        /// The item's id.
        id: String,
        /// What is reviewed, in a few words (`current changes`, `commit
        /// 1a2b3c4: Fix the parser`), as Codex's `user_facing_hint`.
        review: String,
    },
    /// The review ended. Codex's.
    #[serde(rename_all = "camelCase")]
    ExitedReviewMode {
        /// The item's id.
        id: String,
        /// The review as text, in Codex's words: the reviewer's verdict,
        /// then each finding as `- [P1] Title — /path/file.rs:10-12` with
        /// its explanation indented below; "Reviewer failed to output a
        /// response." when it was interrupted or failed. The turn's
        /// `agentMessage` that follows says the same.
        review: String,
    },
    /// Context compaction: old history summarized or dropped to make room.
    #[serde(rename_all = "camelCase")]
    ContextCompaction {
        /// The item's id.
        id: String,
        /// What set it off.
        trigger: CompactionTrigger,
        /// Where it stands.
        status: CompactionStatus,
        /// Context used when it began, in percent, where it was measured.
        context_percent: Option<u64>,
        /// Rows taken out of the context, when completed.
        messages_removed: Option<u64>,
        /// Estimated size of the summary, when there is one.
        summary_tokens: Option<u64>,
        /// Of `messagesRemoved`, the oldest that didn't fit in the request for
        /// the summary, which was written without them; none when they all did.
        messages_uncovered: Option<u64>,
        /// Why it was skipped or failed.
        reason: Option<String>,
    },
}

impl Item {
    /// The item's id.
    pub fn id(&self) -> &str {
        match self {
            Self::UserMessage { id, .. }
            | Self::AgentMessage { id, .. }
            | Self::Reasoning { id, .. }
            | Self::ToolCall { id, .. }
            | Self::EnteredReviewMode { id, .. }
            | Self::ExitedReviewMode { id, .. }
            | Self::ContextCompaction { id, .. } => id,
        }
    }
}

/// What a command does, in Codex's `CommandAction` shape: a best-effort
/// reading of its words, for a client to show `Read Cargo.toml` rather
/// than the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CommandAction {
    /// It reads a file.
    Read {
        /// The command, or the part of it that reads.
        command: String,
        /// The file's name.
        name: String,
        /// The file, as the command names it.
        path: String,
    },
    /// It lists files.
    #[serde(rename_all = "camelCase")]
    ListFiles {
        /// The command, or the part of it that lists.
        command: String,
        /// The directory, when named.
        path: Option<String>,
    },
    /// It searches.
    Search {
        /// The command, or the part of it that searches.
        command: String,
        /// What it searches for, when it can be told.
        query: Option<String>,
        /// Where, when named.
        path: Option<String>,
    },
    /// Anything else.
    Unknown {
        /// The whole command.
        command: String,
    },
}

/// What an agent message is to its turn, Codex's `MessagePhase`, spelled as
/// Codex spells it on the wire (`final_answer`, unlike Koda's other enums).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MessagePhase {
    /// Text on the way: more tool calls or text may follow.
    Commentary,
    /// Answer text more may follow. Codex's; Koda doesn't send it.
    PartialAnswer,
    /// The turn's answer.
    FinalAnswer,
}

/// A change to one file, in Codex's `FileUpdateChange` shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileUpdateChange {
    /// The file, as the tool call names it.
    pub path: String,
    /// Added, deleted or changed.
    pub kind: PatchChangeKind,
    /// For a change, the unified diff; for a new file, its content.
    pub diff: String,
}

/// What happens to a file, as Codex's `PatchChangeKind` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PatchChangeKind {
    /// A new file.
    Add,
    /// A file removed.
    Delete,
    /// A file changed, and moved when `move_path` is set. Codex's spelling,
    /// in snake case as Codex's is.
    Update {
        /// Where it moves to. Koda's tools never move a file.
        #[serde(alias = "movePath")]
        move_path: Option<String>,
    },
}

/// Where a tool call stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ToolCallStatus {
    /// Waiting or running.
    InProgress,
    /// It ran and did what was asked.
    Completed,
    /// It ran and failed: bad arguments, an error, a timeout, or a command
    /// that exited non-zero.
    Failed,
    /// It never ran: refused at an approval, by plan mode or by a
    /// sub-agent's limits.
    Declined,
    /// The turn stopped before or while it ran.
    Cancelled,
}

/// What set off a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CompactionTrigger {
    /// Context passed the auto-compact threshold before a model call.
    Threshold,
    /// The provider rejected a request as too long.
    Overflow,
    /// The estimate was past the window, so history was dropped unsummarized.
    Window,
    /// The client asked for it with `thread/compact/start`.
    Manual,
    /// The turn's final reply left the context past the after-turn
    /// threshold; it ran before `turn/completed`.
    PostTurn,
}

/// Where a compaction stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CompactionStatus {
    /// Summarizing.
    InProgress,
    /// History was replaced.
    Completed,
    /// A precondition stopped it; nothing changed.
    Skipped,
    /// The summary call failed; nothing changed.
    Failed,
}

/// `item/started`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemStartedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The item as it starts.
    pub item: Item,
    /// When it started, in Unix milliseconds. Codex's `startedAtMs`.
    pub started_at_ms: i64,
}

/// `item/completed`. Every item that starts completes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemCompletedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The item, complete.
    pub item: Item,
    /// When it completed, in Unix milliseconds. Codex's `completedAtMs`.
    pub completed_at_ms: i64,
}

/// An item of a stored turn, as `thread/resume` and `thread/read`
/// return it: what `item/completed` sent, flat, with its times beside its
/// own fields, as Codex's `ThreadItem` keeps it ("the payload stays flat
/// on the wire"), and its parent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnItem {
    /// The item, its fields at this level.
    #[serde(flatten)]
    pub item: Item,
    /// When it started, in Unix milliseconds; absent when not recorded, as
    /// in threads stored before Koda recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// When it completed, in Unix milliseconds; absent when not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<i64>,
}

/// `item/toolCall/progress`: a notice about a running tool call, such as a
/// sub-agent reaching its turn limit. Codex's `item/mcpToolCall/progress`,
/// for Koda's one tool-call item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallProgressNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The tool call.
    pub item_id: String,
    /// The notice, in a line.
    pub message: String,
}

/// `item/agentMessage/delta` and `item/reasoning/textDelta`: more text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextDeltaNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The item it belongs to.
    pub item_id: String,
    /// The new text.
    pub delta: String,
}

/// `item/toolCall/outputDelta`: a line of a running command's output. At
/// most 10,000 for a call, each at most 8 KiB; a longer line is cut and ends
/// with `…`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallOutputDeltaNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The tool call.
    pub item_id: String,
    /// The output, ending in a newline.
    pub delta: String,
    /// Which stream it came from.
    pub stream: OutputStream,
}

/// A command's output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum OutputStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// `item/toolCall/requestApproval`: a tool call needs a yes before it runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallApprovalParams {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The tool call.
    pub item_id: String,
    /// The tool.
    pub tool: String,
    /// What the call would do, in a line.
    pub detail: String,
    /// The file changes it would make, as on its item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FileUpdateChange>,
    /// The message a `StartThread` or `MessageThread` call would send, whole.
    /// `detail` says the same in lines; this is for a client that lays the
    /// question out itself. Only the user answers it: a client offers no answer
    /// that covers the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_message: Option<Box<crate::message::ThreadMessageRequest>>,
    /// The closed files or folder a `RequestFolderAccess` call would have opened
    /// to the thread. `detail` says the same in lines. Only the user answers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_access: Option<Box<crate::folders::FolderAccessRequest>>,
    /// The Mac's own apps a call would have opened to the thread. `detail` says
    /// the same in lines. Only the user answers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_apps: Option<Box<crate::mac_apps::MacAppsRequest>>,
    /// The command a `Bash` call would run, as Codex's command
    /// approval's `command`. `detail` says the same in a line; this is for
    /// a client that lays the dialog out itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The folder the command runs in, as Codex's `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Why the model wants the command run, when it said, as Codex's
    /// `reason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What the user is asked, in the model's words, for a command that asks
    /// to leave the sandbox: Codex's `justification`, a short question. Not
    /// checked against the command, which `reading` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// What Koda found by reading the command itself, to show beside the
    /// model's words. Koda's own: Claude Code shows a line of its checks'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<CommandReading>,
    /// Whether the command asks to run outside the sandbox, with the
    /// user's yes for this one call. Koda's own: Codex asks for more than
    /// the sandbox gives with `additionalPermissions`. `detail` then starts
    /// with [`OUTSIDE_SANDBOX_TAG`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside_sandbox: bool,
    /// Whether the command runs in the background.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// Why it needs a yes.
    pub effect: ToolEffect,
    /// Whether `acceptForSession` may be answered.
    pub allow_for_session: bool,
    /// What `acceptForSession` covers for a command leaving the sandbox, one
    /// entry for each command joined in it, ready to show: a prefix
    /// (`git commit …`) or one command word for word (`git status --short`).
    /// `acceptForRepository` covers the same. Koda's own: Codex proposes an
    /// exec-policy amendment for every project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_commands: Option<Vec<String>>,
    /// The repository `acceptForRepository` keeps the `sessionCommands` for,
    /// by its folder: later threads don't ask there either. Absent when
    /// that answer isn't offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// What `acceptForSession` covers for an edit in the user's notes vault:
    /// the vault's folder, every later Write and Edit under which (outside
    /// its `.git`) runs without asking for the rest of the thread. Codex's
    /// `grantRoot` on a file change's approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_root: Option<String>,
    /// Set when the command asks to reach a host that isn't on the egress
    /// proxy's allow-list, as Codex's `networkApprovalContext`: the
    /// request is about the host, not the command. `acceptForSession` then
    /// allows the host for the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_approval_context: Option<NetworkApprovalContext>,
    /// What "don't ask again" may save for the host, as Codex's
    /// `proposedNetworkPolicyAmendments`: allowing it, and refusing it,
    /// for good. Answered with `applyNetworkPolicyAmendment`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposed_network_policy_amendments: Vec<NetworkPolicyAmendment>,
    /// The sub-agent asking, when it isn't the main agent. Koda's own: Codex
    /// heads a sub-agent's request with its thread, and Claude Code names the
    /// sub-agent. A background agent may ask while no turn runs; `turnId` is
    /// then empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<ApprovalAgent>,
}

/// What Koda found by reading a command. Names stand in backticks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandReading {
    /// What it does, dangers first.
    pub lines: Vec<CommandReadingLine>,
    /// The command, a statement each.
    pub steps: Vec<String>,
    /// What the answer that runs it says: `Yes, delete`.
    pub yes: String,
    /// What it could be asked for again without: `sudo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave_out: Option<String>,
}

/// One line of a [`CommandReading`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandReadingLine {
    pub tone: CommandReadingTone,
    pub text: String,
}

/// How a [`CommandReadingLine`] is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CommandReadingTone {
    /// A danger: shown so that nobody has to open anything to see it.
    Warning,
    /// What it does.
    Plain,
    /// Nothing was found that changes anything.
    Clear,
}

/// The host a command asks to reach, as Codex's `NetworkApprovalContext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NetworkApprovalContext {
    /// The host, without its port.
    pub host: String,
    /// How the connection came in.
    pub protocol: NetworkApprovalProtocol,
}

/// A host allowed or refused for good, as Codex's `NetworkPolicyAmendment`.
/// Koda saves it to `[sandbox.network.domains]` in `config.toml` (Codex
/// appends a `network_rule` to its rules file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPolicyAmendment {
    /// The host, without its port.
    pub host: String,
    pub action: NetworkPolicyRuleAction,
}

/// Allow or refuse, as Codex's `NetworkPolicyRuleAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum NetworkPolicyRuleAction {
    Allow,
    Deny,
}

/// How a connection to a host came in, as Codex names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum NetworkApprovalProtocol {
    /// An HTTPS tunnel (HTTP `CONNECT`).
    Https,
    /// A SOCKS5 TCP connection (git over ssh, raw TCP).
    Socks5Tcp,
}

/// The sub-agent behind an approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalAgent {
    /// Which agent it is (`explore`, `task`, ...).
    pub name: String,
    /// A background agent's id; absent for one a turn is waiting on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The sub-agent's own thread, where its turn runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

/// The answer to `item/toolCall/requestApproval`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallApprovalResponse {
    /// Yes or no.
    pub decision: ApprovalDecision,
}

/// Yes or no to a tool call, as Codex answers a command or file-change
/// approval: `"accept"`, `"acceptForSession"`, `"decline"`, `"cancel"`, or
/// Koda's own `{"declineWithFeedback": {"feedback": "..."}}`, or for a
/// network request Codex's `{"applyNetworkPolicyAmendment":
/// {"networkPolicyAmendment": {"host": "...", "action": "allow"}}}`, which
/// saves the host for good, or for a message to another thread
/// `{"acceptWithMessage": {"text": "..."}}`. In place of Codex's
/// `acceptWithExecpolicyAmendment`, which holds in every project, Koda's own
/// `"acceptForRepository"` keeps a command's yes for one repository, as
/// Claude Code does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalDecision {
    /// Run it.
    Accept,
    /// Run it, and the same command or file again this thread; only when
    /// the request says `allowForSession`.
    AcceptForSession,
    /// Run it, and never ask again for its `sessionCommands` in the
    /// request's `repository`; only when the request names one.
    AcceptForRepository,
    /// Yes, and never ask again in any thread; only for the request's `macApps`.
    /// Settings takes it back. Koda's own.
    AcceptAlways,
    /// No, in any thread: turns the app of the request's `macApps` off, until the user
    /// turns it on in Settings. Only for those. Koda's own.
    DeclineAlways,
    /// Save the host's rule for good, as Codex's
    /// `applyNetworkPolicyAmendment`: allowing it runs the command, refusing
    /// it declines. Only for a network request, with one of its
    /// `proposedNetworkPolicyAmendments`.
    #[serde(rename_all = "camelCase")]
    ApplyNetworkPolicyAmendment {
        network_policy_amendment: NetworkPolicyAmendment,
    },
    /// Send the request's `threadMessage` as the user changed it. Koda's own.
    #[serde(rename_all = "camelCase")]
    AcceptWithMessage {
        /// What goes in place of its `text`.
        text: String,
        /// What goes in place of its `request`; nothing of it, without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<String>,
    },
    /// Don't run it; the turn goes on.
    Decline,
    /// Don't run it, and stop: the turn is interrupted, or, for a
    /// sub-agent's request, that sub-agent stops.
    Cancel,
    /// Don't run it, and tell the model why. Koda's own.
    #[serde(rename_all = "camelCase")]
    DeclineWithFeedback {
        /// What the model is told.
        feedback: String,
    },
}

/// What sort of tool a call is: the Agent Client Protocol's `ToolKind`,
/// whose values ACP clients such as Zed draw tool calls by. Codex has an
/// item type per kind instead; Koda keeps one tool-call item and says its
/// kind, which maps straight onto ACP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// Reads files or data.
    Read,
    /// Changes files or content.
    Edit,
    /// Removes files or data.
    Delete,
    /// Moves or renames files.
    Move,
    /// Searches for information.
    Search,
    /// Runs a command or code.
    Execute,
    /// Thinks or plans: a to-do list, a question to the user.
    Think,
    /// Fetches from the network.
    Fetch,
    /// Changes the thread's mode.
    SwitchMode,
    /// Anything else: sub-agents, MCP tools, skills.
    Other,
}

impl ToolKind {
    /// The kind of Koda's tool `name`, after the mapping Qwen Code gives
    /// its own tools onto ACP's kinds. A tool Koda doesn't know (an MCP
    /// server's) is `Other`, as ACP's MCP bridges send it.
    pub fn of(name: &str) -> Self {
        match name {
            "Read" | "List" | "ListAgents" | "ListSkills" | "ActivateSkill" | "ReadThread"
            | "ReadCalendar" | "ReadMail" | "ReadMessages" => Self::Read,
            "Edit" | "Write" => Self::Edit,
            "Grep" | "Glob" | "RecallContext" | "SearchThreads" | "SearchMail" | "WebSearch" => {
                Self::Search
            }
            "Bash" | "WriteStdin" | "Monitor" => Self::Execute,
            "TodoWrite" | "AskUser" | "WrapUp" | "RequestFolderAccess" => Self::Think,
            "WebFetch" => Self::Fetch,
            _ => Self::Other,
        }
    }
}

/// What a tool call does, and so whether it needs a yes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ToolEffect {
    /// Reads only.
    ReadOnly,
    /// Acts on a remote service.
    RemoteAction,
    /// Changes local files or state.
    LocalMutation,
    /// Irreversible or far-reaching: `rm -rf`, `git push --force`.
    Destructive,
}

/// `item/tool/requestUserInput`: the model asked the user a question.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserInputParams {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The `AskUser` call.
    pub item_id: String,
    /// The question.
    pub question: String,
    /// Answer choices; empty for a free answer.
    pub options: Vec<UserInputOption>,
}

/// One choice of a question, as Codex's `RequestUserInputQuestionOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserInputOption {
    /// The choice, which is the answer when picked.
    pub label: String,
    /// What picking it means, in a sentence; empty when the model gave none.
    pub description: String,
}

impl From<&str> for UserInputOption {
    /// A choice with nothing to explain.
    fn from(label: &str) -> Self {
        Self {
            label: label.to_string(),
            description: String::new(),
        }
    }
}

/// The answer to `item/tool/requestUserInput`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserInputResponse {
    /// The answer; empty for none.
    pub answer: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_kind_is_named_as_acp_names_it() {
        assert_eq!(ToolKind::of("Bash"), ToolKind::Execute);
        assert_eq!(ToolKind::of("Edit"), ToolKind::Edit);
        assert_eq!(ToolKind::of("WebFetch"), ToolKind::Fetch);
        assert_eq!(ToolKind::of("mcp__mail__send"), ToolKind::Other);
        assert_eq!(
            serde_json::to_value(ToolKind::SwitchMode).unwrap(),
            "switch_mode"
        );
        assert_eq!(serde_json::to_value(ToolKind::Execute).unwrap(), "execute");
    }

    /// Turns stored before the names followed Codex's still read, and are
    /// sent with Codex's names. (A `userMessage` stored before prompts were
    /// lists is read by the server's history; see `history::stored_item`.)
    #[test]
    fn turns_stored_under_the_old_names_still_read() {
        let moved: PatchChangeKind =
            serde_json::from_value(serde_json::json!({"type": "update", "movePath": "b.rs"}))
                .unwrap();
        assert_eq!(
            serde_json::to_value(&moved).unwrap(),
            serde_json::json!({"type": "update", "move_path": "b.rs"})
        );

        let turn: crate::turn::Turn = serde_json::from_value(serde_json::json!({
            "id": "t1", "status": "completed", "error": null, "durationMs": 5,
            "usage": {"inputTokens": 10, "cachedInputTokens": 0, "cacheCreationTokens": 3,
                      "outputTokens": 2, "reasoningTokens": 1, "modelCalls": 1},
        }))
        .unwrap();
        let usage = turn.usage.unwrap();
        assert_eq!(usage.cache_write_input_tokens, 3);
        assert_eq!(usage.reasoning_output_tokens, 1);
    }
}
