//! `ThreadStore` — how threads are stored: their messages, turns,
//! events and metadata. Codex calls the same boundary `ThreadStore`.
//!
//! Types and trait definition for the storage layer. The engine
//! depends on this trait, not the concrete SQLite implementation.
//!
//! The default implementation is [`crate::db::Database`], over SQLite.
//!
//! ## Design
//!
//! - **SQLite behind a store trait**: the trait exists so that the storage
//!   backend can change. There is only one real implementation because a
//!   second isn't needed yet.

use anyhow::Result;
use std::path::Path;

/// Message roles in the conversation.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum Role {
    /// System prompt.
    System,
    /// User message.
    User,
    /// Assistant (LLM) response.
    Assistant,
    /// Tool result.
    Tool,
}

impl Role {
    /// String representation for database storage.
    ///
    /// # Examples
    ///
    /// ```
    /// use koda_state::thread_store::Role;
    ///
    /// assert_eq!(Role::User.as_str(), "user");
    /// assert_eq!(Role::Assistant.as_str(), "assistant");
    /// ```
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl std::str::FromStr for Role {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "system" => Ok(Self::System),
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            "tool" => Ok(Self::Tool),
            other => Err(format!("unknown role: {other}")),
        }
    }
}

/// A stored message row.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Message {
    /// Database row ID.
    pub id: i64,
    /// Thread this message belongs to.
    pub thread_id: String,
    /// Message role (system, user, assistant, tool).
    pub role: Role,
    /// Text content (may be a summary for Bash results).
    pub content: Option<String>,
    /// Full untruncated output (only set for Bash tool results).
    pub full_content: Option<String>,
    /// Serialized tool calls JSON.
    pub tool_calls: Option<String>,
    /// ID of the tool call this responds to.
    pub tool_call_id: Option<String>,
    /// Input tokens for this message.
    pub prompt_tokens: Option<i64>,
    /// Output tokens for this message.
    pub completion_tokens: Option<i64>,
    /// Cached input tokens.
    pub cache_read_tokens: Option<i64>,
    /// Tokens written to cache.
    pub cache_creation_tokens: Option<i64>,
    /// Reasoning/thinking tokens.
    pub thinking_tokens: Option<i64>,
    /// Full thinking/reasoning text produced by Claude extended thinking.
    ///
    /// `None` for non-Claude models, or when thinking was disabled.
    /// Persisted so the content can be re-rendered on thread resume.
    pub thinking_content: Option<String>,
    /// The model that wrote [`Self::thinking_content`]: reasoning text goes
    /// back only to that model. `None` on rows from before Koda recorded it.
    pub thinking_model: Option<String>,
    /// Signed thinking blocks, as JSON naming the model that wrote them; the
    /// provider decides which models get them back.
    pub thinking_blocks: Option<String>,
    /// Images sent with the message, as JSON (`[{media_type, base64}]`):
    /// replayed on every model call and after a resume. `None` for none.
    pub images: Option<String>,
    /// ISO 8601 creation timestamp.
    pub created_at: Option<String>,
}

/// Kind of [`ThreadEvent`] payload.
///
/// Stored as a string in the `kind` column — the renderer dispatches
/// on it and parses `payload` accordingly. Keeping it open-ended (string)
/// rather than an enum at the DB layer means future event kinds don't
/// require a schema change.
pub mod thread_event_kind {
    /// `EngineEvent::Info` — payload is the message text.
    pub const INFO: &str = "info";
    /// `EngineEvent::ChildTaskUpdate` — payload is JSON
    /// `{"task_id": u32, "spawner": Option<u32>, "status": AgentStatus}`.
    pub const BG_TASK_UPDATE: &str = "bg_task_update";
    /// One line of a sub-agent's `BufferingSink` trace — payload is
    /// the rendered line. `parent_tool_call_id` correlates back to the
    /// `InvokeAgent` tool call in the parent thread.
    pub const SUB_AGENT_EVENT: &str = "sub_agent_event";
}

/// A non-message engine event persisted for transcript debuggability.
///
/// See [`thread_event_kind`] for the supported kinds. Pre-#1108 these
/// were sink-only; the transcript export couldn't tell what a bg
/// sub-agent did during its wait window.
#[derive(Debug, Clone)]
pub struct ThreadEvent {
    /// Auto-incremented row id (also acts as a per-thread sort key
    /// since events are appended in emission order).
    pub id: i64,
    /// Owning thread.
    pub thread_id: String,
    /// One of the constants in [`thread_event_kind`].
    pub kind: String,
    /// Kind-specific payload (see [`thread_event_kind`] doc).
    pub payload: String,
    /// For `SUB_AGENT_EVENT`: the `tool_call_id` of the `InvokeAgent`
    /// call that spawned the sub-agent. `None` for top-level events.
    pub parent_tool_call_id: Option<String>,
    /// ISO 8601 creation timestamp.
    pub created_at: Option<String>,
}

/// Metadata key on a sub-agent's thread, holding the id of the thread that
/// started it. The thread's row holds it too ([`ThreadInfo::parent_thread_id`]);
/// the key stays for a Koda from before the column.
pub const PARENT_THREAD_KEY: &str = "parent_session";

/// Metadata key a thread's reasoning effort is kept under, "" for none, as
/// Codex keeps a thread's effort with its model.
pub const EFFORT_KEY: &str = "reasoning_effort";

/// Metadata key on a thread whose background agents and commands were
/// still running when the process that had it open stopped: what they were,
/// for the thread's next process to take up, as Codex's daemon snapshots
/// the turns its shutdown interrupts for the next daemon. The value is the
/// host's to read and write; it is taken ([`ThreadStore::take_metadata`])
/// when the thread next opens.
pub const INTERRUPTED_BACKGROUND_KEY: &str = "interrupted_background";

/// Metadata key on a thread with commands that the second model held back and
/// the user can still allow, so that the offer outlives the thread's close.
pub const HELD_BACK_KEY: &str = "held_back";

/// What the metadata keys start with under which a thread keeps what its
/// `ScheduleJob` calls did, to take it back; the call's id follows.
pub const JOB_CHANGE_KEYS: &str = "job_change:";

/// How a thread came to be, as Codex's `SessionSource` says of a thread.
/// Stored as text; a thread from before it was recorded has none.
pub mod source {
    /// Started in the terminal UI.
    pub const CLI: &str = "cli";
    /// Started by `koda exec`.
    pub const EXEC: &str = "exec";
    /// Started by another client of the server, such as a desktop app.
    pub const APP_SERVER: &str = "appServer";
    /// Started by a thread, for one of its sub-agents.
    pub const SUB_AGENT: &str = "subAgent";
    /// Started by Koda itself, for a run of a scheduled job.
    pub const SCHEDULED: &str = "scheduled";
}

/// Which threads to list, in what order, and from where, as Codex's
/// `thread/list` filters, sorts and pages. Ephemeral threads are never
/// listed, and archived ones only when asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadListQuery {
    /// Only threads of these folders, and those from before folders were
    /// recorded; `None` lists every folder's.
    pub project_roots: Option<Vec<String>>,
    /// Only threads of these [`source`]s; `None` lists every source's.
    pub sources: Option<Vec<String>>,
    /// With [`Self::sources`]: also threads whose source was never
    /// recorded.
    pub unknown_source: bool,
    /// Only threads of these providers; `None` lists every provider's.
    pub providers: Option<Vec<String>>,
    /// Only archived threads, not only the ones that aren't, as Codex's
    /// `thread/list` takes `archived`.
    pub archived: bool,
    /// Only threads whose title or preview contains this text, as Codex's
    /// `thread/list` takes `searchTerm`. ASCII letters match in either
    /// case; other letters only as written.
    pub search_term: Option<String>,
    /// Order by when each was last written, not when it was created.
    pub by_updated: bool,
    /// Oldest first, not newest first.
    pub ascending: bool,
    /// Go on after the thread with this sort time (Unix seconds) and
    /// [`ThreadInfo::sequence`]: the last of the page before.
    pub after: Option<(i64, i64)>,
    /// How many at most.
    pub limit: i64,
    /// Only the sub-agents' threads this thread started, as Codex's
    /// `thread/list` takes `parentThreadId`.
    pub parent_thread_id: Option<String>,
    /// Only the threads of this project, or with `Some(None)` those in none,
    /// as Codex's `thread/list` takes `projectId`.
    pub project_id: Option<Option<String>>,
}

/// How many terms at most narrow a search's candidates
/// ([`ThreadStore::search_candidates_page`]): each is a pass over a
/// thread's stored text, and the longest say the most.
pub const MAX_NARROWING_TERMS: usize = 8;

/// Where a search's terms have to be for a thread to be a candidate
/// ([`ThreadStore::search_candidates_page`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermsWithin {
    /// Each somewhere in the thread, in the same text or in others.
    Thread,
    /// All in the texts of one item: one message, or one tool call with
    /// its arguments and output. A thread from before turn records keeps
    /// no items, and is a candidate as for [`Self::Thread`].
    OneItem,
}

/// How many characters of its first prompt a thread keeps as its preview.
pub const PREVIEW_CHARS: usize = 1000;

/// How a search over threads' text compares one character: by its lower
/// case, so a term finds its text whichever case either is in.
///
/// One character always folds to one, and only an ASCII character folds to
/// an ASCII one, so a place in the folded text is the same place in the
/// text, and SQLite's `LIKE`, which ignores case for ASCII only, can stand
/// in for it there ([`ThreadStore::search_candidates_page`]). That leaves
/// two characters as they are: U+0130 (İ), whose lower case is two
/// characters, and U+212A (the Kelvin sign), whose lower case is `k`.
pub fn search_fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) if !one.is_ascii() => one,
        _ => c,
    }
}

/// Where a new thread came from, recorded on its row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadOrigin {
    /// One of [`source`]'s, when known.
    pub source: Option<String>,
    /// The client that started it, by the name it gave in `initialize`, as
    /// Codex records a thread's originator.
    pub originator: Option<String>,
    /// The thread whose sub-agent this is.
    pub parent_thread_id: Option<String>,
    /// The project it starts in ([`crate::db::projects`]); one that is gone
    /// by then counts as none.
    pub project_id: Option<String>,
    /// Not meant to be kept or listed: a side conversation or a review,
    /// which its client deletes, as Codex marks a thread ephemeral.
    pub ephemeral: bool,
}

/// One stored part of a turn: the turn as it started or ended, or an item
/// as it completed, which the client host writes as a client saw them, so
/// resuming a thread replays its turns exactly, as Codex's rollout file
/// does; or what the turn ran with, a [`TurnContextItem`], which core
/// writes. The payload is JSON; core reads none of it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRecord {
    /// The turn it belongs to.
    pub turn_id: String,
    /// What it is: `turn`, `item` or [`TURN_CONTEXT_KIND`].
    pub kind: String,
    /// The JSON.
    pub payload: String,
}

/// The [`TurnRecord::kind`] of a turn as it started or ended.
pub const TURN_KIND: &str = "turn";

/// The [`TurnRecord::kind`] of a completed item.
pub const ITEM_KIND: &str = "item";

/// The [`TurnRecord::kind`] of a [`TurnContextItem`].
pub const TURN_CONTEXT_KIND: &str = "context";

/// The [`TurnRecord::kind`] of a turn's [`MessageBoundary`], stored as the
/// turn starts so the thread can be rewound to before it.
pub const REWIND_KIND: &str = "rewind";

/// Where a thread's messages stood at a point: how many it held, and how
/// many of them were compacted. It is a place in the thread's own history,
/// as Codex's `thread/revert` finds a turn in the thread's own rollout, and
/// never a message id: a fork copies the turn records and gives the copied
/// messages new ids, so an id stored here named none of the fork's
/// messages and a rewind there took them all out (0.7.8 to 0.9.2, whose
/// records no longer read as a boundary). A compaction after the point
/// changes the count, and a rewind across it is refused: the summary that
/// replaced the history is gone with the turns after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBoundary {
    /// How many messages the thread held.
    pub messages: i64,
    /// How many of them were compacted.
    pub compacted: i64,
}

/// What a turn ran with, stored once per turn as a [`TURN_CONTEXT_KIND`]
/// record, as Codex stores a `TurnContextItem` in its rollout once per
/// user turn: so a thread can be debugged with what each turn actually
/// used, not only the thread's latest settings. Like Codex's, it is
/// storage only; the protocol's turns don't carry it.
///
/// Written by core from the turn it is about to run
/// (`koda_core::turn_context::context_item`), so it holds what the turn
/// used: a settings change made during a turn applies to the next.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnContextItem {
    /// The turn it belongs to; a sub-agent's is its `InvokeAgent` call.
    pub turn_id: String,
    /// Koda's version. Codex keeps its version once per thread; a Koda
    /// thread can be resumed after an upgrade, so each turn says.
    pub koda_version: String,
    /// The directory the turn worked in: the project, or a sub-agent's
    /// worktree.
    pub cwd: String,
    /// The agent running the turn.
    pub agent_name: String,
    /// The provider's type, such as `anthropic`.
    pub provider: String,
    /// The provider's endpoint.
    pub base_url: String,
    /// The model the turn called.
    pub model: String,
    /// The output limit sent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// The temperature sent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// The thinking budget sent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_budget: Option<u32>,
    /// The reasoning effort sent, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// The context window the turn compacted against, in tokens.
    pub context_window: usize,
    /// The trust mode the turn ran in: `plan`, `safe` or `auto`.
    pub trust_mode: String,
    /// The tools offered to the model, built-in and MCP, by name.
    pub tools: Vec<String>,
    /// SHA-256 of the system prompt, so a change to it shows without
    /// storing it every turn. `None` for a compaction, whose prompt is
    /// Koda's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_sha256: Option<String>,
    /// SHA-256 of the memory sent with it, as sent: the instruction files'
    /// block after its cap (of an empty string when there was none). `None` for a compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_memory_sha256: Option<String>,
}

impl TurnContextItem {
    /// Store it for `thread_id`. A failure is logged and the turn goes on:
    /// the record is for debugging, and a turn shouldn't fail over it.
    pub async fn store(&self, db: &dyn ThreadStore, thread_id: &str) {
        let payload = match serde_json::to_string(self) {
            Ok(payload) => payload,
            Err(e) => {
                tracing::warn!("couldn't encode turn {}'s context: {e}", self.turn_id);
                return;
            }
        };
        let record = TurnRecord {
            turn_id: self.turn_id.clone(),
            kind: TURN_CONTEXT_KIND.to_string(),
            payload,
        };
        if let Err(e) = db.append_turn_records(thread_id, &[record]).await {
            tracing::warn!("couldn't store turn {}'s context: {e:#}", self.turn_id);
        }
    }
}

/// The tokens one model call used, as a message row stores them. The
/// engine converts its provider's usage into this when it writes a reply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MessageUsage {
    /// Input tokens.
    pub prompt_tokens: i64,
    /// Output tokens.
    pub completion_tokens: i64,
    /// Input tokens read from the provider's cache.
    pub cache_read_tokens: i64,
    /// Input tokens written to the provider's cache.
    pub cache_creation_tokens: i64,
    /// Output tokens spent reasoning.
    pub thinking_tokens: i64,
}

/// Token usage totals for a thread.
#[derive(Debug, Clone, Default)]
pub struct ThreadUsage {
    /// Total input tokens.
    pub prompt_tokens: i64,
    /// Total output tokens.
    pub completion_tokens: i64,
    /// Total cached input tokens.
    pub cache_read_tokens: i64,
    /// Total tokens written to cache.
    pub cache_creation_tokens: i64,
    /// Total reasoning/thinking tokens.
    pub thinking_tokens: i64,
    /// Number of API calls made.
    pub api_calls: i64,
}

/// A thread in one line, for a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLine {
    /// What it asks, does or did.
    pub text: String,
    /// Whether it waits for the user.
    pub needs_user: bool,
}

/// Summary info for a stored thread.
#[derive(Debug, Clone)]
pub struct ThreadInfo {
    /// Thread identifier.
    pub id: String,
    /// Agent name for this thread.
    pub agent_name: String,
    /// ISO 8601 creation timestamp.
    pub created_at: String,
    /// Auto-generated title from first user message.
    pub title: Option<String>,
    /// Last active approval mode (for restore on resume).
    pub mode: Option<String>,
    /// Creation time, in Unix seconds.
    pub created_unix: i64,
    /// When it was last written (its creation before that), in Unix seconds.
    pub updated_unix: i64,
    /// The start of the thread's first user message, if it has one
    /// ([`PREVIEW_CHARS`] of it).
    pub preview: Option<String>,
    /// The project it was started in; `None` for threads older than the column.
    pub project_root: Option<String>,
    /// The provider's id, when the thread recorded it.
    pub provider: Option<String>,
    /// The provider's endpoint, when recorded.
    pub base_url: Option<String>,
    /// The model choice as made, an alias or an id, when recorded.
    pub model: Option<String>,
    /// How it came to be, one of [`source`]'s; `None` from before it was
    /// recorded.
    pub source: Option<String>,
    /// The client that started it, by its `initialize` name, when recorded.
    pub originator: Option<String>,
    /// The thread it was forked from.
    pub forked_from_id: Option<String>,
    /// The thread whose sub-agent it is.
    pub parent_thread_id: Option<String>,
    /// A side conversation or a review, not meant to be listed.
    pub ephemeral: bool,
    /// When it was archived, in Unix seconds; `None` for one that isn't.
    pub archived_unix: Option<i64>,
    /// The project it is in ([`crate::db::projects`]).
    pub project_id: Option<String>,
    /// The thread in one line. A fork starts without its source's.
    pub summary: Option<ThreadLine>,
    /// The folders that were closed to it in all its turns, as
    /// [`crate::db::Database::set_folder_rules`] was given them. `None` when that
    /// isn't known, as for a thread from before it was kept. A fork has its
    /// source's.
    pub folder_rules: Option<String>,
    /// Its place in the order threads were made, which orders the
    /// threads of one second in a list.
    pub sequence: i64,
}

/// Core storage contract for threads, messages, and metadata.
#[async_trait::async_trait]
pub trait ThreadStore: Send + Sync {
    // ── Threads ──

    /// Create a new thread, returning its unique ID.
    async fn create_thread(&self, agent_name: &str, project_root: &Path) -> Result<String> {
        self.create_thread_from(agent_name, project_root, &ThreadOrigin::default())
            .await
    }
    /// [`Self::create_thread`], recording where it came from.
    async fn create_thread_from(
        &self,
        agent_name: &str,
        project_root: &Path,
        origin: &ThreadOrigin,
    ) -> Result<String>;
    /// List recent threads for the given project root; archived ones are
    /// left out.
    async fn list_threads(&self, limit: i64, project_root: &Path) -> Result<Vec<ThreadInfo>> {
        self.list_threads_from(limit, 0, project_root).await
    }
    /// [`Self::list_threads`] after skipping the `offset` most recent, for
    /// listing page by page.
    async fn list_threads_from(
        &self,
        limit: i64,
        offset: i64,
        project_root: &Path,
    ) -> Result<Vec<ThreadInfo>>;
    /// The threads `query` asks for: one page, in its order. A page ends
    /// at a thread, not a count, so threads made meanwhile don't shift it.
    async fn list_threads_page(&self, query: &ThreadListQuery) -> Result<Vec<ThreadInfo>>;
    /// [`Self::list_threads_page`], narrowed to the threads whose
    /// conversation may contain every one of `terms`, `within` one item
    /// or the whole thread: the candidates of a search, as Codex's finds
    /// the rollout files that mention a term before it reads any. The
    /// caller reads each one and decides.
    ///
    /// A page never leaves out a thread in which each of `terms` occurs,
    /// compared with [`search_fold`], inside one piece of text a turn
    /// keeps: a message, a tool's name, an argument's name or value, or a
    /// tool's output; for [`TermsWithin::OneItem`], all of them in the
    /// texts of one item. It may hold threads without them. Where the
    /// store can't tell cheaply and for certain about a term (a letter
    /// outside ASCII that has another case, a line break or another
    /// control character), that term narrows nothing; with no term it can
    /// tell about, the page is `query`'s own. Of many terms only the
    /// [`MAX_NARROWING_TERMS`] longest narrow.
    async fn search_candidates_page(
        &self,
        query: &ThreadListQuery,
        terms: &[&str],
        within: TermsWithin,
    ) -> Result<Vec<ThreadInfo>>;
    /// One thread by its full id, or `None` if there is none.
    async fn get_thread(&self, thread_id: &str) -> Result<Option<ThreadInfo>>;
    /// The threads whose id starts with `prefix`, `limit` of them at most
    /// in no order, of every kind: what a shortened id may name.
    async fn threads_with_id_prefix(&self, prefix: &str, limit: i64) -> Result<Vec<ThreadInfo>>;
    /// The threads recorded as working in `folder` or a folder inside it,
    /// of every kind, archived ones too, in no order: those a worktree's
    /// removal would take the folder from.
    async fn threads_in_folder(&self, folder: &str) -> Result<Vec<ThreadInfo>>;

    /// The threads of the sub-agents that ran in thread `thread_id`, and of
    /// theirs: what goes with it when it is deleted.
    async fn descendants(&self, thread_id: &str) -> Result<Vec<String>>;

    /// Copy `source` into a new thread named `title`, and return its id:
    /// the thread's provider, model and mode, its messages (token counts
    /// included), turn records, metadata and events, as Codex's
    /// `thread/fork` copies a thread's rollout. The copy belongs to
    /// `project_root`, where it opens, as a Codex fork takes the cwd it
    /// starts in (`koda fork --worktree` opens it in a new checkout). One
    /// transaction; `source` is left as it was. The copy records `source`
    /// as what it was forked from, and `origin` as who forked it.
    async fn fork_thread(
        &self,
        source: &str,
        title: &str,
        project_root: &Path,
        origin: &ThreadOrigin,
    ) -> Result<String>;
    /// Delete a thread by ID, with what the memory pipeline extracted
    /// from it. Returns `true` if it existed.
    async fn delete_thread(&self, thread_id: &str) -> Result<bool>;
    /// Archive a thread, and with it the threads of the sub-agents it
    /// ran, and theirs, as Codex's `thread/archive` archives a thread's
    /// spawned descendants. Nothing stored is changed but when each was
    /// archived. Returns the threads this archived: `thread_id` first,
    /// then its descendants, the deepest first; one already archived isn't
    /// among them, and an empty list means `thread_id` already was, or
    /// names no thread.
    async fn archive_thread(&self, thread_id: &str) -> Result<Vec<String>>;
    /// Bring an archived thread back, with its archived descendants.
    /// Returns the threads this restored, `thread_id` first; an empty
    /// list means it wasn't archived, or names no thread.
    async fn unarchive_thread(&self, thread_id: &str) -> Result<Vec<String>>;
    /// Set the auto-generated title for a thread.
    async fn set_thread_title(&self, thread_id: &str, title: &str) -> Result<()>;
    /// Move a thread to `project_root`: the folder it works in, as listed
    /// and opened again. A thread whose worktree was removed goes back to
    /// the repository the worktree came from.
    async fn set_thread_project_root(&self, thread_id: &str, project_root: &str) -> Result<()>;
    /// Persist the current approval mode for a thread (restored on resume).
    async fn set_thread_mode(&self, thread_id: &str, mode: &str) -> Result<()>;
    /// Record the thread's provider, endpoint and model choice (an alias
    /// or an id), restored on resume.
    async fn set_thread_model(
        &self,
        thread_id: &str,
        provider: &str,
        base_url: &str,
        model: &str,
    ) -> Result<()>;
    /// Get the stored approval mode for a thread.
    async fn get_thread_mode(&self, thread_id: &str) -> Result<Option<String>>;

    // ── Messages ──

    /// Insert a message into a thread.
    async fn insert_message(
        &self,
        thread_id: &str,
        role: &Role,
        content: Option<&str>,
        tool_calls: Option<&str>,
        tool_call_id: Option<&str>,
        usage: Option<&MessageUsage>,
    ) -> Result<i64>;

    /// Insert a message with an explicit agent name (for sub-agent tracking).
    #[allow(clippy::too_many_arguments)]
    async fn insert_message_with_agent(
        &self,
        thread_id: &str,
        role: &Role,
        content: Option<&str>,
        tool_calls: Option<&str>,
        tool_call_id: Option<&str>,
        usage: Option<&MessageUsage>,
        agent_name: Option<&str>,
    ) -> Result<i64>;

    /// Insert a tool message with full (untruncated) output stored separately.
    ///
    /// `content` holds the model-facing summary; `full_content` holds the
    /// complete output for later retrieval via RecallContext.
    #[allow(clippy::too_many_arguments)]
    async fn insert_tool_message_with_full(
        &self,
        thread_id: &str,
        content: &str,
        tool_call_id: &str,
        full_content: &str,
    ) -> Result<i64>;

    /// Load active (non-compacted) conversation context for a thread.
    async fn load_context(&self, thread_id: &str) -> Result<Vec<Message>>;
    /// Load all messages in a thread (no token limit).
    async fn load_all_messages(&self, thread_id: &str) -> Result<Vec<Message>>;
    /// The model's final text answer since the last user message, or empty.
    async fn last_assistant_message(&self, thread_id: &str) -> Result<String>;
    /// Check if the thread has unresolved tool calls.
    async fn has_pending_tool_calls(&self, thread_id: &str) -> Result<bool>;

    /// Mark an assistant message as fully delivered.
    ///
    /// Sets `completed_at = CURRENT_TIMESTAMP`. Only called after a legitimate
    /// `StreamChunk::Done` — not after user cancellation or a network error.
    /// A `NULL` `completed_at` means the message is in-progress or was interrupted.
    async fn mark_message_complete(&self, message_id: i64) -> Result<()>;

    /// Atomically copy a slice of pre-loaded messages into a thread.
    ///
    /// Used by `fork` sub-agent dispatch (#1022 B20). Pre-fix, the fork
    /// path looped over `ThreadStore::insert_message` row-by-row — each
    /// iteration was 2 queries (INSERT + UPDATE last_accessed_at) plus,
    /// for assistant rows, a separate `mark_message_complete` (1 more
    /// query). For an N-message parent history that's ~3N round-trips
    /// to SQLite, each its own commit, on the synchronous fork hot path.
    ///
    /// This method:
    /// - Wraps every INSERT in a single transaction (one fsync at COMMIT
    ///   instead of N).
    /// - Sets `completed_at = datetime('now')` inline at INSERT time for
    ///   `Role::Assistant` rows, eliminating the separate
    ///   `mark_message_complete` round-trip per row.
    /// - Updates `last_accessed_at` on the destination thread exactly
    ///   once at the end (not per-row).
    ///
    /// Token usage stats are intentionally **not** copied: fork creates a
    /// new conversation perspective and cost-attributing parent tokens
    /// to the child would double-count thread usage. Same policy as the
    /// pre-fix loop, which passed `usage = None` for every copied row.
    async fn copy_messages_into_thread(&self, dst_thread: &str, messages: &[Message])
    -> Result<()>;

    /// Persist the reasoning text `model` wrote for an assistant message.
    /// Providers that return none leave `thinking_content` NULL.
    async fn update_message_thinking_content(
        &self,
        message_id: i64,
        model: &str,
        content: &str,
    ) -> Result<()>;

    /// Persist signed thinking blocks for an assistant message. Call it before
    /// `mark_message_complete`, so no cached context holds the row yet.
    async fn update_message_thinking_blocks(&self, message_id: i64, blocks: &str) -> Result<()>;

    /// Store `images` (JSON) on the latest user message of `thread_id`:
    /// the prompt a turn was started with.
    async fn set_last_user_message_images(&self, thread_id: &str, images: &str) -> Result<()>;

    /// Store `images` (JSON) on message `message_id` of `thread_id`: the
    /// images a tool returned with its result.
    async fn set_message_images(
        &self,
        thread_id: &str,
        message_id: i64,
        images: &str,
    ) -> Result<()>;

    // ── Token usage ──

    /// Token usage totals for a thread.
    ///
    /// Sub-agents keep their messages in threads of their own, linked by
    /// [`PARENT_THREAD_KEY`], and count toward the thread that started them.
    async fn thread_token_usage(&self, thread_id: &str) -> Result<ThreadUsage>;
    /// What the thread's own latest model call used, if it has made one:
    /// how full its context was then. Its sub-agents' calls are theirs.
    async fn last_call_usage(&self, thread_id: &str) -> Result<Option<ThreadUsage>>;
    /// Token usage broken down by agent name.
    async fn thread_usage_by_agent(&self, thread_id: &str) -> Result<Vec<(String, ThreadUsage)>>;

    // ── Compaction ──

    /// Compact old messages into a summary, preserving the last N messages.
    async fn compact_thread(
        &self,
        thread_id: &str,
        summary: &str,
        preserve_count: usize,
    ) -> Result<usize>;

    /// Compact every message older than `keep_from_id`, and any earlier
    /// summary, into a summary.
    ///
    /// Takes a row id because `preserve_count` counts raw rows, which include
    /// any that `load_context` prunes. `usage` is what the summary cost, stored
    /// on its row so thread totals include it.
    async fn compact_thread_before(
        &self,
        thread_id: &str,
        summary: &str,
        keep_from_id: i64,
        usage: Option<&MessageUsage>,
    ) -> Result<usize>;

    // ── Metadata ──

    /// Get a thread metadata value by key.
    async fn get_metadata(&self, thread_id: &str, key: &str) -> Result<Option<String>>;
    /// Set a thread metadata value.
    async fn set_metadata(&self, thread_id: &str, key: &str, value: &str) -> Result<()>;
    /// The threads whose [`PARENT_THREAD_KEY`] is `parent`: the
    /// sub-agents it ran, oldest first.
    async fn child_thread_ids(&self, parent: &str) -> Result<Vec<String>>;
    /// The threads that have metadata `key`, in no order.
    async fn threads_with_metadata(&self, key: &str) -> Result<Vec<String>>;
    /// Remove metadata `key` of a thread, returning its value: one step,
    /// so of two processes taking it only one gets it.
    async fn take_metadata(&self, thread_id: &str, key: &str) -> Result<Option<String>>;
    /// Everything stored for a thread, as the backend holds it, for a
    /// feedback report: its thread row, metadata, every message (compacted
    /// ones too), turn records and events, each a list of rows with every
    /// column. Never API keys or input history, which aren't a thread's.
    /// Koda's stand-in for the rollout file Codex attaches.
    async fn export_thread(&self, thread_id: &str) -> Result<serde_json::Value>;

    // ── Turn records (6h) ──

    /// Append `records` to the thread's turn records, in order.
    async fn append_turn_records(&self, thread_id: &str, records: &[TurnRecord]) -> Result<()>;
    /// The thread's turn records, in the order they were written.
    async fn load_turn_records(&self, thread_id: &str) -> Result<Vec<TurnRecord>>;
    /// Where the thread's messages stand: how many it holds, and how many
    /// of them are compacted. A turn stores it as it starts
    /// ([`REWIND_KIND`]), so it can be rewound.
    async fn message_boundary(&self, thread_id: &str) -> Result<MessageBoundary>;
    /// Take turn `turn_id` and everything after it out of the thread: its
    /// messages after `boundary` and its turn records from the turn's first
    /// on, as Codex's `thread/revert` replaces a thread's history with the
    /// part before one turn. Files are untouched. The thread counts as
    /// updated now, and what the memory pipeline extracted from it is
    /// removed: it described the turns taken out.
    async fn rewind(&self, thread_id: &str, turn_id: &str, boundary: MessageBoundary)
    -> Result<()>;
    /// Get the TODO list for a thread.
    async fn get_todo(&self, thread_id: &str) -> Result<Option<String>>;
    /// Set the TODO list for a thread.
    async fn set_todo(&self, thread_id: &str, content: &str) -> Result<()>;

    // ── Thread events (#1108 P1b/P2a) ─────────────────────────────

    /// Append a non-message engine event to the thread's debug trail.
    ///
    /// `kind` should be one of [`thread_event_kind`]. `payload` is
    /// kind-specific (see those constants). `parent_tool_call_id` is
    /// `Some(call_id)` only for sub-agent events so the renderer can
    /// fold them under the parent's `InvokeAgent` tool result.
    ///
    /// Hot-path: called from every `EngineEvent::Info`/`ChildTaskUpdate`
    /// emission via the engine's `PersistingSink`. Failures
    /// are logged but never propagated — a DB hiccup must not crash
    /// the inference loop.
    async fn insert_thread_event(
        &self,
        thread_id: &str,
        kind: &str,
        payload: &str,
        parent_tool_call_id: Option<&str>,
    ) -> Result<i64>;

    /// Load all thread events in append order (by `id`).
    ///
    /// Used by the transcript renderer to interleave events with
    /// messages. Returns an empty Vec for threads with no events.
    async fn load_thread_events(&self, thread_id: &str) -> Result<Vec<ThreadEvent>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Role::as_str ──────────────────────────────────────────────────────

    #[test]
    fn test_role_as_str_all_variants() {
        assert_eq!(Role::System.as_str(), "system");
        assert_eq!(Role::User.as_str(), "user");
        assert_eq!(Role::Assistant.as_str(), "assistant");
        assert_eq!(Role::Tool.as_str(), "tool");
    }

    // ── Role FromStr ──────────────────────────────────────────────────────

    #[test]
    fn test_role_from_str_round_trips() {
        for (s, expected) in [
            ("system", Role::System),
            ("user", Role::User),
            ("assistant", Role::Assistant),
            ("tool", Role::Tool),
        ] {
            let parsed: Role = s.parse().expect(s);
            assert_eq!(parsed.as_str(), expected.as_str());
        }
    }

    #[test]
    fn test_role_from_str_unknown_returns_error() {
        let result: Result<Role, _> = "unknown".parse();
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unknown role"));
    }

    // ── Role Display ──────────────────────────────────────────────────────

    #[test]
    fn test_role_display_matches_as_str() {
        for role in [Role::System, Role::User, Role::Assistant, Role::Tool] {
            assert_eq!(role.to_string(), role.as_str());
        }
    }
}
