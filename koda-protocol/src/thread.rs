//! Threads: one conversation with its model, mode and tools.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::state::TrustMode;

/// What the shared server's refusal says of a thread that it is opening by
/// itself, by which a client knows to try again.
pub const REOPENING: &str = "Koda is opening this thread to go on with its background agents,";

/// A thread: one stored conversation. Codex's `Thread`. What it's running
/// with (`model` through `instruction_sources`) is there only while it is
/// open, as from `thread/start`; `thread/list` gives stored threads
/// without it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    /// The thread's id, for resuming it.
    pub id: String,
    /// Its title, set from the first prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The first user message; empty before there is one.
    #[serde(default)]
    pub preview: String,
    /// When it was created, in Unix seconds.
    pub created_at: i64,
    /// When its last message was stored, in Unix seconds.
    pub updated_at: i64,
    /// The project it works in; absent for threads too old to record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The model id, such as `claude-sonnet-5-5`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The provider, such as `lm-studio` or `anthropic`. Codex's
    /// `modelProvider`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    /// The context window in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// What Koda may do without asking: the mode an open thread runs in,
    /// and for a listed one the mode it last ran in, which resuming it
    /// keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<TrustMode>,
    /// The tools the model is offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Where its folder's repository stood when it opened: the commit, the
    /// branch and `origin`. Codex's `Thread.gitInfo`, which Codex takes when
    /// a thread starts and stores; Koda reads it again each time the
    /// thread opens (`thread/start`, `thread/resume`, `thread/fork`), so
    /// a resumed thread shows the branch it is on now. Absent outside a
    /// repository and for a thread that isn't open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_info: Option<GitInfo>,
    /// The instruction files (`AGENTS.md` and the like) its prompt carries,
    /// in that order: the global one, then the project's from the git root
    /// down. Codex's `instructionSources`, as of the thread's opening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_sources: Option<Vec<String>>,
    /// How it came to be, as Codex's `Thread.source`: started in the
    /// terminal UI, by `koda exec`, by another client of the server, or by a
    /// thread for a sub-agent. Absent for a thread from before this was
    /// recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ThreadSourceKind>,
    /// The client that started it, by the name it gave in `initialize`, as
    /// Codex's `originator`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub originator: Option<String>,
    /// The thread it was forked from, as Codex's `forkedFromId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from_id: Option<String>,
    /// The thread whose sub-agent it is, as Codex's `parentThreadId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<String>,
    /// The project it is in, as Codex's `projectId`; absent when it is in
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Which agent a sub-agent's thread runs (`explore`, `task`, ...), as
    /// Codex's `agentRole`. Absent for any other thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_role: Option<String>,
    /// A side conversation or a review, started with `ephemeral`: its
    /// client deletes it, and `thread/list` leaves it out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral: bool,
    /// What it is doing now, as Codex's `Thread.status`;
    /// `thread/status/changed` follows each change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ThreadStatus>,
    /// The thread in one line, for a list; absent before there is something
    /// to say of it. `thread/summary/updated` follows each change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<ThreadSummary>,
    /// What an open thread's turns run with: the model and the alias it
    /// was chosen by, the provider and its endpoint, the reasoning effort
    /// and the mode, as Codex's `thread/start` answers with them.
    /// `thread/settings/updated` follows each change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Box<ThreadSettings>>,
    /// Its turns, oldest first, each with its items. Filled only by
    /// `thread/resume` and by `thread/read` with
    /// `includeTurns`, as Codex's `Thread.turns` is.
    ///
    /// Each turn is the one the client saw: its id, status, usage and
    /// items. A running one is `inProgress`, with the items it has so far. A
    /// sub-agent's steps are turns of its own thread, not items here. A turn
    /// that never ended, Koda having stopped mid-way, reads as interrupted.
    ///
    /// Threads from before Koda stored turns (0.6.4 and earlier) are
    /// rebuilt from the messages the model read, which keep less: a turn's id
    /// is its first message's, an interrupted turn followed by a new prompt
    /// reads as one turn, a tool call's status is read from its output, its
    /// `detail` and `changes` are missing, a sub-agent's tool calls and
    /// compactions aren't listed, and turns have no usage or duration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<crate::turn::Turn>,
}

/// A thread in one line: the question it asks, the step of its plan it is at,
/// or how its last turn ended. Koda's own, as the rows of Claude Code's agent
/// view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    /// The line, as the model wrote it, Markdown included.
    pub text: String,
    /// Whether it waits for the user: a question, a plan to approve, or a turn
    /// that failed. An approval that is open shows in the thread's `status`
    /// alone.
    pub needs_user: bool,
}

/// `thread/summary/updated`: a thread's line changed, for every client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummaryUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// The line now; `null` for none.
    #[serde(default)]
    pub summary: Option<ThreadSummary>,
}

/// A thread's repository, as Codex's `GitInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GitInfo {
    /// The commit `HEAD` is at; absent before the first commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    /// The branch checked out; absent when `HEAD` is detached, as in the
    /// worktrees Koda makes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `origin`'s URL without a user name or password; absent without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_url: Option<String>,
}

/// `thread/start`: a new thread, as Codex's `thread/start`. An earlier
/// one is opened with `thread/resume`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadStartParams {
    /// Who answers the thread's requests. Without one, the client does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<ApprovalPolicy>,
    /// The provider, by id (`anthropic`, `lm-studio`, …, as
    /// `modelProvider/list` gives them). A new thread without one uses the
    /// host's; a resumed one keeps the provider it was started with, as
    /// Codex's `thread/resume` does. A thread's provider never changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    /// The provider's endpoint, for a local server or a gateway. Without
    /// one, the provider's default, or a resumed thread's own. Given
    /// without `modelProvider` for a new thread, it names the provider
    /// too, as `koda --base-url` does: by its host, else by its port, as a
    /// server of the user's own, which gets no provider's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The model: an id, or an alias such as `claude-opus`, which follows
    /// its line's newest model. Without one, the provider's default, or a
    /// resumed thread's own choice, an alias resolved again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The folder the thread works in, as Codex's `thread/start` takes a
    /// `cwd`: an absolute path to an existing folder. Without one, the
    /// host's. One shared server serves every project this way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Config values for this thread only, over the config file and the
    /// host's own, as `-c key=value` gives them and as Codex's
    /// `thread/start` takes a `config` map: dotted keys, JSON values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// A thread not meant to be kept, such as a review: `thread/list`
    /// leaves it out and its client deletes it when done. Codex's
    /// `ephemeral` thread isn't written to disk at all; Koda's is stored
    /// like any other while it lasts, so it can be resumed after a restart.
    /// Ignored when resuming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral: Option<bool>,
    /// Work in a new worktree of `cwd`'s repository, as `koda --worktree`
    /// does: a detached checkout of its `HEAD` in Koda's worktrees folder,
    /// as Codex's worktrees are, the thread recorded as its owner. Codex
    /// makes its worktrees in its clients; Koda's app has its server make
    /// them. Refused outside a git repository and in one with no commit.
    /// Ignored when resuming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<bool>,
    /// The project it starts in, as Codex's `projectId`. It doesn't choose the
    /// folder: a client gives the project's as `cwd`. Ignored when resuming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// `thread/settings/update`: what the thread's next turns run with, as
/// Codex's `thread/settings/update`. Only what's given changes. A running
/// turn keeps its own; `thread/settings/updated` follows once applied.
/// The provider can't change: a model of another provider is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadSettingsUpdateParams {
    /// The thread.
    pub thread_id: String,
    /// The model: an id, or an alias of the thread's provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The reasoning effort, such as `high`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The trust mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<TrustMode>,
}

/// The answer to `thread/settings/update`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSettingsUpdateResponse {}

/// What a thread's turns run with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSettings {
    /// The model's id.
    pub model: String,
    /// The alias the model was chosen by, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// The provider's id.
    pub model_provider: String,
    /// The provider's endpoint.
    pub base_url: String,
    /// The context window, in tokens.
    pub context_window: u64,
    /// The reasoning effort sent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The trust mode.
    pub mode: TrustMode,
}

/// `thread/settings/updated`: a thread's settings changed. Codex's
/// `thread/settings/updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSettingsUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// All of its settings, as they are now. Codex's `threadSettings`.
    pub thread_settings: ThreadSettings,
}

/// Who answers a thread's approvals, questions and loop-cap decisions.
/// Codex's `approvalPolicy` names the same choice, spelled as Codex's
/// `AskForApproval` (`on-request`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalPolicy {
    /// The client answers each request.
    #[default]
    OnRequest,
    /// Nobody is there to ask, as in `koda exec`: Koda approves what the
    /// mode allows, refuses destructive actions and anything outside the
    /// sandbox, answers a question with nothing and goes on at the loop
    /// cap. Each request is still sent, followed at once by
    /// `serverRequest/resolved`, so a reader sees what was decided.
    Never,
}

/// The answer to `thread/start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStartResponse {
    /// The thread, ready for a turn.
    pub thread: Thread,
}

/// `thread/resume`: open an earlier thread, as Codex's `thread/resume`,
/// answered with it and its turns. One this server has open is joined: the
/// answer has its running turn as it stands, and its notifications follow
/// from there. A thread another Koda process has open is refused
/// (`-32600`, "thread … already has an active writer"), as Codex refuses a
/// thread with another writer. So is an archived one, and a sub-agent's while
/// the thread that started it is open, since its run goes on there. A thread
/// whose goal is active goes on with it once this is answered, outside Plan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadResumeParams {
    /// The thread, by its full id; a client matches a shorter one over
    /// `thread/list`.
    pub thread_id: String,
    /// Who answers the thread's requests. Without one, the client does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<ApprovalPolicy>,
    /// The provider, by id. Without one, the thread's own, which Koda's
    /// clients keep to, as Codex's `thread/resume` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    /// The provider's endpoint. Without one, the thread's own. Another
    /// server than that needs `modelProvider` with it when the thread's
    /// provider has a key and the address isn't that provider's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The model: an id, or an alias. Without one, the thread's own
    /// choice, an alias resolved again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The folder to open it in. Without one, the folder it was started in,
    /// as Codex's `thread/resume` keeps the thread's (the host's for a thread
    /// too old to have recorded one); a recorded folder that no longer exists
    /// is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Config values for this thread only, as on `thread/start`. A `mode`
    /// among them is the thread's from then on, instead of its own. Ignored
    /// for a thread already open, which the client joins as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<std::collections::BTreeMap<String, serde_json::Value>>,
}

/// The answer to `thread/resume`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResumeResponse {
    /// The thread, with its turns, ready for a turn.
    pub thread: Thread,
}

/// `thread/started`: a thread is ready for its first turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStartedNotification {
    /// The thread.
    pub thread: Thread,
    /// The Koda release, such as `0.8.0`, which says which protocol the
    /// stream speaks: a reader that can't read it should stop.
    pub koda_version: String,
}

/// `thread/unsubscribe`: the client is done with a thread, as Codex's
/// `thread/unsubscribe`. On the shared server (`koda serve`) only this
/// client stops hearing it: a running turn goes on, and the thread closes
/// after a minute (`thread_unload_delay_secs`) with no client and nothing
/// going on: no turn, no request waiting, no background agent or command. On a host of one client
/// (`koda serve --stdio`, in-process) it is the last client, so the thread
/// closes now and its running turn stops. `thread/resume` with its id opens
/// it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadUnsubscribeParams {
    /// The thread.
    pub thread_id: String,
}

/// The answer to `thread/unsubscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnsubscribeResponse {
    /// What happened.
    pub status: ThreadUnsubscribeStatus,
}

/// What `thread/unsubscribe` did. Codex also has `notSubscribed`, for a
/// thread other clients still hold; a Koda host has one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ThreadUnsubscribeStatus {
    /// The thread was open, and now isn't.
    Unsubscribed,
    /// No thread with that id was open.
    NotLoaded,
}

/// `thread/list`: stored threads, newest first. Codex's `thread/list`.
/// A thread started with `ephemeral` is never listed, and an archived one
/// only with `archived`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadListParams {
    /// Only the threads of this folder, or of these; without one, every
    /// folder's, as Codex's `thread/list` takes `cwd`. `~` is the home
    /// folder, a relative path is taken from the host's folder, and `.` and
    /// `..` are resolved by the path's text, as Codex's does; symlinks are
    /// not followed, so list a folder by the `cwd` its threads report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<ThreadListCwd>,
    /// How many at most; without one, 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Where to go on from: an earlier answer's `nextCursor`, as Codex's
    /// `thread/list` pages. It names the last thread of that page, so a
    /// thread made meanwhile doesn't shift the next; send the same
    /// filters and order with it. Without one, the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// What to order by; without one, when each was created, as Codex's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_key: Option<ThreadSortKey>,
    /// Which way; without one, newest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_direction: Option<SortDirection>,
    /// Only threads that came to be one of these ways. Without any, as in
    /// Codex's `thread/list`, the ones a person started: `cli`, `appServer`
    /// and `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kinds: Option<Vec<ThreadSourceKind>>,
    /// Only threads of these providers, by id; without any, every
    /// provider's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_providers: Option<Vec<String>>,
    /// Optional archived filter; when set to true, only archived threads
    /// are returned. If false or null, only non-archived threads are
    /// returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// Only threads whose name or preview contains this text, as Codex's
    /// `thread/list` takes `searchTerm`. ASCII letters match in either
    /// case, other letters only as written (Codex's match case exactly).
    /// Spaces around it are dropped; empty is as without one. What was
    /// said in a thread is searched with `thread/search`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_term: Option<String>,
    /// Only the sub-agent threads this thread started, as Codex's
    /// `parentThreadId`. They are listed whatever `sourceKinds` says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_thread_id: Option<String>,
    /// Only the threads of this project, or, given as `null`, those in none.
    /// Codex's `projectId`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Option<String>")]
    pub project_id: Option<Option<String>>,
}

/// Tell a field given as `null` (`Some(None)`) from one left out (`None`).
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// `thread/list`'s `cwd`: one folder or several. Codex's
/// `ThreadListCwdFilter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ThreadListCwd {
    /// One folder.
    One(String),
    /// Several.
    Many(Vec<String>),
}

impl From<String> for ThreadListCwd {
    fn from(folder: String) -> Self {
        Self::One(folder)
    }
}

impl From<&str> for ThreadListCwd {
    fn from(folder: &str) -> Self {
        Self::One(folder.to_string())
    }
}

/// What `thread/list` orders by. Codex's `ThreadSortKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ThreadSortKey {
    /// When the thread was created.
    CreatedAt,
    /// When it was last written.
    UpdatedAt,
}

/// How a thread came to be. Codex's `ThreadSourceKind`, without its
/// editor and its kinds of sub-agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ThreadSourceKind {
    /// Started in the terminal UI.
    Cli,
    /// Started by `koda exec`.
    Exec,
    /// Started by another client of the server, such as a desktop app.
    AppServer,
    /// Started by a thread, for one of its sub-agents.
    SubAgent,
    /// Started by Koda itself, for a run of a scheduled job. Koda's own.
    Scheduled,
    /// From before a thread's source was recorded.
    Unknown,
}

/// The answer to `thread/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadListResponse {
    /// The threads, without what open ones are running with.
    pub data: Vec<Thread>,
    /// Opaque; pass it as `cursor` for the next page. Absent when there are
    /// no more, as Codex's `nextCursor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `thread/search`: the stored threads in which something was said, one
/// result per thread, in `thread/list`'s order. Codex's `thread/search`.
///
/// A thread matches when `searchTerm` occurs, letters in either case, in
/// one text of its conversation: what the user typed (not the files
/// attached to it), what the model answered, or a tool call's name and
/// arguments; and a tool's output when `includeToolOutput` asks. The
/// model's reasoning isn't searched. A thread started with `ephemeral` is
/// never found, and an archived one only with `archived`. Every provider's
/// threads are searched.
///
/// When no thread has the term as written, the search loosens it a step
/// at a time, and the first step that finds any thread gives the whole
/// answer, so one answer never mixes them: the term's parts in order in
/// one text, with any run of white space, `_` and `-` between them
/// (`duty_code` finds "duty code"); then all of its words in one text, in
/// any order; then all of its words somewhere in the thread's texts. The
/// parts are what those separators leave of the term, and the words its
/// parts of two characters or more. This is Koda's own: Codex's
/// `thread/search` looks for the term as written only. The answer has
/// Codex's shape and doesn't say which step it came from; `snippet` is the
/// thread's text at what matched.
///
/// A thread from before Koda stored turns (0.6.4 and earlier) is searched
/// as `thread/read` gives it: its user messages are the text the model
/// read, attached files included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadSearchParams {
    /// What to look for: text, with no wildcards, looked for as written
    /// first and then more loosely (above). Spaces around it are dropped;
    /// it can't be empty, or longer than 1000 characters.
    pub search_term: String,
    /// Where to go on from: an earlier answer's `nextCursor`, as on
    /// `thread/list`; send the same term, filters and order with it.
    /// Without one, the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// How many threads at most: 25 without one, at most 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// What to order by; without one, when each was created, as on
    /// `thread/list`. Results aren't ranked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_key: Option<ThreadSortKey>,
    /// Which way; without one, newest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_direction: Option<SortDirection>,
    /// Only threads that came to be one of these ways. Without any, as on
    /// `thread/list`, the ones a person started: `cli`, `appServer` and
    /// `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kinds: Option<Vec<ThreadSourceKind>>,
    /// Optional archived filter; when set to true, only archived threads
    /// are returned. If false or null, only non-archived threads are
    /// returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// Only the threads of this folder, or of these, as `thread/list`
    /// takes `cwd`; without one, every folder's. Koda's own: Codex's
    /// `thread/search` has no folder filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<ThreadListCwd>,
    /// Also search what tools returned: file contents, command output.
    /// Off without it, since a term found there is seldom what the thread
    /// was about. Koda's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_tool_output: bool,
}

/// The answer to `thread/search`. Codex's `ThreadSearchResponse`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSearchResponse {
    /// The threads found, one entry each.
    pub data: Vec<ThreadSearchResult>,
    /// Opaque; pass it as `cursor` for the next page. Absent when there are
    /// no more, as Codex's `nextCursor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// A thread `thread/search` found, with the first place in it the term
/// occurs. Codex's `ThreadSearchResult`, which has the thread and the
/// snippet; where the match is (`turnId`, `itemId`, `matched`) is Koda's
/// own, so a client can open the thread at it. For a looser match the
/// place is the first text that matches; for words spread over a thread,
/// the first text that has any of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSearchResult {
    /// The thread, as `thread/list` gives it.
    pub thread: Thread,
    /// The text around the match, as Codex cuts it: up to 48 characters
    /// before it and 96 after, runs of spaces and line breaks as one
    /// space, with `...` at an end that was cut. A looser match is cut
    /// around the term's parts where they are in order, and otherwise
    /// around the first of its words in the text, so the snippet needn't
    /// hold the term as it was sent.
    pub snippet: String,
    /// The turn the match is in, as `thread/turns/list` names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// The item the match is in: the message, or the tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// Which of the item's texts matched.
    pub matched: ThreadSearchMatch,
}

/// The text of an item that `thread/search` matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ThreadSearchMatch {
    /// What the user typed.
    User,
    /// What the model answered.
    Assistant,
    /// A tool call's name or arguments.
    ToolCall,
    /// A tool call's output.
    ToolOutput,
}

/// `thread/delete`: delete a stored thread. An open one is closed first,
/// its running turn stopped, as Codex's `thread/delete` does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadDeleteParams {
    /// The thread, by its full id.
    pub thread_id: String,
}

/// The answer to `thread/delete`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDeleteResponse {}

/// `thread/archive`: put a stored thread away, as Codex's
/// `thread/archive` does. It stays stored and readable (`thread/read`,
/// `thread/fork`), but `thread/list` leaves it out unless asked for
/// archived ones, and `thread/resume` refuses it until
/// `thread/unarchive`. An open one is closed first, its running turn
/// stopped and its unanswered requests withdrawn. The threads of the
/// sub-agents it ran are archived with it. `thread/archived` follows, one
/// for each thread archived, to every client. A worktree Koda made for it is
/// removed, unless another thread still works there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadArchiveParams {
    /// The thread, by its full id.
    pub thread_id: String,
    /// Remove the thread's own worktree even though it has uncommitted
    /// changes or commits on no branch, discarding them, as Claude Code's
    /// desktop app's "Archive anyway" does. Without it, archiving such a
    /// thread is refused, the error's data saying so (`{"worktreeChanges":
    /// true, "worktree": path, "uncommittedChanges": bool,
    /// "commitsOnNoBranch": n, "submodule": bool}`, `submodule` saying that
    /// discarding also deletes a submodule's repository); a worktree with
    /// nothing to lose is removed either way. Without it, one whose only work
    /// is a submodule is archived and its worktree kept; with it, the worktree
    /// goes, and the submodule's repository with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discard_worktree_changes: Option<bool>,
}

/// The answer to `thread/archive`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchiveResponse {}

/// `thread/unarchive`: bring an archived thread back, as Codex's
/// `thread/unarchive` does, with the threads of the sub-agents it ran. It
/// is listed again and can be resumed; this doesn't open it.
/// `thread/unarchived` follows, one for each thread restored, to every
/// client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadUnarchiveParams {
    /// The thread, by its full id.
    pub thread_id: String,
}

/// The answer to `thread/unarchive`: the thread, as `thread/read` gives
/// it without its turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnarchiveResponse {
    /// The restored thread.
    pub thread: Thread,
}

/// `thread/compact/start`: compact an open thread's history now, as
/// Codex's `thread/compact/start`. Answered at once; the compaction runs as
/// a turn of its own (`turn/started`, a `contextCompaction` item with the
/// `manual` trigger, `turn/completed`). A running turn is stopped first and
/// ends interrupted. The compaction's turn can be interrupted, not steered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadCompactStartParams {
    /// The thread.
    pub thread_id: String,
}

/// The answer to `thread/compact/start`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCompactStartResponse {}

/// `thread/revert`: take a turn and every turn after it out of an open,
/// idle thread's history, as Codex's `thread/revert` replaces a thread's
/// history with the part before one turn. Files the turns changed stay as
/// they are. Refused while a turn runs, for a turn Koda 0.9.2 or earlier
/// ran, and across a compaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadRevertParams {
    /// The thread.
    pub thread_id: String,
    /// The first turn taken out, as `thread/turns/list` names it.
    pub before_turn_id: String,
}

/// The answer to `thread/revert`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRevertResponse {}

/// `thread/read`: a stored thread, without opening it. Codex's
/// `thread/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadReadParams {
    /// The thread, by its full id.
    pub thread_id: String,
    /// Whether to return its turns and their items.
    #[serde(default)]
    pub include_turns: bool,
}

/// The answer to `thread/read`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadReadResponse {
    /// The thread as `thread/list` gives it, with its turns when asked.
    pub thread: Thread,
}

/// `thread/turns/list`: a page of a thread's turns, with their items, as
/// Codex's `thread/turns/list` pages a thread's. A client that loads only a
/// thread's recent turns (a phone, a long thread) fetches older ones as it
/// needs them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadTurnsListParams {
    /// The thread, by its full id; open or not.
    pub thread_id: String,
    /// Where to go on from: an earlier answer's `nextCursor`, or its
    /// `backwardsCursor` with the other `sortDirection`. Without one, the
    /// newest turns (or the oldest, ascending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// How many turns at most: 25 without one, at most 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Newest first (`desc`, without one) or oldest first (`asc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_direction: Option<SortDirection>,
}

/// The order a page runs in. Codex's `SortDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SortDirection {
    /// Oldest first.
    Asc,
    /// Newest first.
    Desc,
}

/// The answer to `thread/turns/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTurnsListResponse {
    /// The turns, in the order asked for, each with its items. A turn still
    /// running is `inProgress`, with the items it has so far.
    pub data: Vec<crate::turn::Turn>,
    /// Opaque; pass it as `cursor` for the next page in the same order.
    /// Absent when there are no more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Opaque; pass it as `cursor` with the other `sortDirection` to read
    /// back from this page's first turn, that turn included, to catch what
    /// changed in it (a turn that was running). Absent on an empty page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backwards_cursor: Option<String>,
}

/// `thread/tokenUsage/updated`: what an open thread's model calls have
/// used, and how full its context is. Codex's `thread/tokenUsage/updated`,
/// sent before each model call and when a turn's last call is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTokenUsageUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The counts.
    pub token_usage: TokenUsage,
}

/// A thread's token counts. Codex's `ThreadTokenUsage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    /// Every model call since the thread was created: its turns,
    /// sub-agents and compactions. A resumed thread's count starts from
    /// what its stored calls used, as Codex restores a thread's.
    pub total: TokenUsageBreakdown,
    /// The latest model call of the thread's own: not a sub-agent's.
    pub last: TokenUsageBreakdown,
    /// The context window, in tokens. A sub-agent's thread reports the
    /// window its run has, as each Codex thread's token usage does, so a
    /// client can tell one running on a smaller window than its thread.
    pub model_context_window: Option<u64>,
    /// `total` by agent, with its model calls: the thread's own under
    /// `main`, each sub-agent's under its name. Koda's own: Codex sends a
    /// sub-agent's usage in its own thread alone; Koda does that in the
    /// sub-agent's thread, and counts it here too.
    #[serde(default)]
    pub by_agent: std::collections::BTreeMap<String, crate::turn::Usage>,
}

/// Tokens of one model call, or added up. Codex's `TokenUsageBreakdown`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsageBreakdown {
    /// Input and output tokens.
    pub total_tokens: u64,
    /// Input tokens, cached ones included.
    pub input_tokens: u64,
    /// Input tokens read from the provider's cache.
    pub cached_input_tokens: u64,
    /// Input tokens written to the provider's cache.
    pub cache_write_input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Output tokens spent reasoning.
    pub reasoning_output_tokens: u64,
}

/// `thread/fork`: a new thread with a copy of a stored one's history,
/// opened and ready for a turn, as Codex's `thread/fork` does. The copy
/// is named "Fork of" the source's name and keeps its provider, endpoint,
/// model and mode unless others are named, as `thread/resume` opens a
/// thread; the source is left as it was. Whatever the source has stored
/// is copied, so a turn still running there is copied as far as it has
/// got.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadForkParams {
    /// The thread to fork, by its full id.
    pub thread_id: String,
    /// Who answers the fork's requests. Without one, the client does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<ApprovalPolicy>,
    /// The provider, by id, as `thread/start` takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    /// The provider's endpoint, as `thread/start` takes it with
    /// `modelProvider`, and as `thread/resume` does without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The model: an id or an alias, as `thread/start` takes it. Without
    /// one, the source's if `modelProvider` isn't given, or is the source's
    /// own and comes with a `baseUrl`; else the provider's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The folder the copy works in, as `thread/start` takes it; the copy
    /// belongs to it. Without one, the source's folder, a worktree included;
    /// refused when that folder is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Config values for the copy only, as `thread/start` takes them. A
    /// `mode` among them is the copy's, instead of the source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// A copy not meant to be kept, such as a side conversation: see
    /// `thread/start`'s `ephemeral`, and Codex's on `thread/fork`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral: bool,
}

/// The answer to `thread/fork`: the fork, opened, with its turns, as
/// `thread/resume` returns a resumed thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkResponse {
    /// The fork, ready for a turn.
    pub thread: Thread,
}

/// `thread/name/set`: name a stored thread, as Codex's `thread/name/set`
/// does. The name replaces the title Koda takes from the first prompt, and
/// a later prompt doesn't replace it. `thread/name/updated` follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadNameSetParams {
    /// The thread, by its full id.
    pub thread_id: String,
    /// The new name: not empty, at most 100 characters.
    pub name: String,
}

/// The answer to `thread/name/set`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadNameSetResponse {}

/// `thread/metadata/update`: change what is kept with a stored thread, open or
/// not. Codex's, of which Koda has the project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadMetadataUpdateParams {
    /// The thread.
    pub thread_id: String,
    /// The project to put it in; empty takes it out of the one it is in, and
    /// without one it stays. An open thread gets its project's instructions
    /// when it is next opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// The answer to `thread/metadata/update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMetadataUpdateResponse {
    /// The thread, as `thread/list` gives it.
    pub thread: Thread,
}

/// `thread/reverted`: turns were taken out of a thread's history
/// (`thread/revert`), sent to every client of it after the answer, so each
/// reads the thread again. Codex's `thread/reverted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRevertedNotification {
    /// The thread.
    pub thread_id: String,
}

/// `thread/name/updated`: a thread was named. Codex's
/// `thread/name/updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadNameUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// Its name now. Codex's `threadName`.
    pub thread_name: String,
}

/// What a thread is doing. Codex's `ThreadStatus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ThreadStatus {
    /// Stored, and not open on the host.
    NotLoaded,
    /// Open, with nothing running and nothing asked.
    Idle,
    /// A turn is running, or the thread is waiting on an answer.
    #[serde(rename_all = "camelCase")]
    Active {
        /// What it is waiting on, if anything.
        active_flags: Vec<ThreadActiveFlag>,
    },
}

/// What an active thread is waiting on. Codex's `ThreadActiveFlag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ThreadActiveFlag {
    /// A yes or no: a tool call's approval, the loop cap, or an MCP
    /// server's request.
    WaitingOnApproval,
    /// An answer to the model's question.
    WaitingOnUserInput,
}

/// `thread/status/changed`: what a thread is doing changed, for every
/// client, as Codex's `thread/status/changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStatusChangedNotification {
    /// The thread.
    pub thread_id: String,
    /// What it is doing now.
    pub status: ThreadStatus,
}

/// `thread/deleted`: a thread was deleted. Codex's `thread/deleted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDeletedNotification {
    /// The thread.
    pub thread_id: String,
}

/// `thread/archived`: a thread was archived, for every client. Codex's
/// `thread/archived`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchivedNotification {
    /// The thread.
    pub thread_id: String,
}

/// `thread/unarchived`: an archived thread was brought back, for every
/// client. Codex's `thread/unarchived`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnarchivedNotification {
    /// The thread.
    pub thread_id: String,
}
