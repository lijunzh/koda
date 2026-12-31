//! Turns: one request from the user and everything Koda does for it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A turn. `turn/started` sends it in progress, `turn/completed` finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    /// The turn's id.
    pub id: String,
    /// Where it stands.
    pub status: TurnStatus,
    /// Why it failed, when it did; and on an interrupted turn, why it
    /// didn't stop cleanly, when it was dropped where it stood.
    pub error: Option<TurnError>,
    /// What it used: tokens and model calls, sub-agents and compaction
    /// included. Set when the turn is over.
    pub usage: Option<Usage>,
    /// Wall-clock time, set when the turn is over.
    pub duration_ms: Option<u64>,
    /// When it started, in Unix seconds, as Codex's `Turn.startedAt`. Not
    /// on the `turn/start` response, whose `turn/started` carries it, nor
    /// on turns of threads stored before 0.8.0.
    #[serde(default)]
    pub started_at: Option<i64>,
    /// When it ended, in Unix seconds, as Codex's `Turn.completedAt`. Not
    /// on a turn that ended with the process running it.
    #[serde(default)]
    pub completed_at: Option<i64>,
    /// Its items, in order. Filled only when a stored thread's turns are
    /// returned, by `thread/resume`, `thread/read` or
    /// `thread/turns/list`, as Codex's `Turn.items` is; empty on `turn/started` and
    /// `turn/completed`, whose items come as notifications.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<crate::item::TurnItem>,
}

/// Where a turn stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TurnStatus {
    /// Running.
    InProgress,
    /// The model finished.
    Completed,
    /// The user or client stopped it.
    Interrupted,
    /// It failed, after any retries.
    Failed,
}

/// What went wrong.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnError {
    /// One sentence for a person.
    pub message: String,
    /// What kind of failure, for a client to act on, when Koda knows one,
    /// as Codex's turn errors carry `codexErrorInfo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<TurnErrorCode>,
}

/// What kind of failure a [`TurnError`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TurnErrorCode {
    /// The turn spent its token budget (`turn_token_budget`) and stopped
    /// before its next model call. What it did so far stays in the thread.
    TokenBudgetSpent,
    /// The provider's safety checks declined the request as cybersecurity
    /// work (the Claude API's `refusal` with category `cyber`), as Codex's
    /// `cyberPolicy`.
    CyberPolicy,
    /// The same for biology (`bio`), as Codex's `bioPolicy`.
    BioPolicy,
}

/// Tokens and model calls.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    /// Input tokens, cached ones included.
    pub input_tokens: u64,
    /// Input tokens read from the provider's cache.
    pub cached_input_tokens: u64,
    /// Input tokens written to the provider's cache. Codex's
    /// `cacheWriteInputTokens`.
    #[serde(alias = "cacheCreationTokens")]
    pub cache_write_input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Output tokens spent reasoning. Codex's `reasoningOutputTokens`.
    #[serde(alias = "reasoningTokens")]
    pub reasoning_output_tokens: u64,
    /// Model calls that finished.
    pub model_calls: u64,
    /// Web searches run on the provider's servers (a Claude model's
    /// `WebSearch`), which it bills apart from tokens, as Claude Code
    /// reports `webSearchRequests`. Koda's own.
    #[serde(default)]
    pub web_search_requests: u64,
}

/// `turn/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnStartParams {
    /// The thread.
    pub thread_id: String,
    /// What the user sent, in the order they composed it: text, images,
    /// mentioned files and picked skills, as Codex's `input`. A `$name` in
    /// a text part that names a skill counts as picking it.
    pub input: Vec<UserInput>,
    /// The client's id for the message, echoed on its `userMessage` item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_user_message_id: Option<String>,
    /// The trust mode from this turn on. Without one, the thread keeps
    /// its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<crate::state::TrustMode>,
    /// A JSON Schema the last reply of this turn, and of the turns Koda
    /// starts after it on its own (a goal's, a background command's), must
    /// match, as Codex's `outputSchema`. The prompt says so; a reply that
    /// doesn't match gets one more model call with the schema enforced by
    /// the API. A `turn/start` without one clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<serde_json::Value>,
}

/// One part of what the user sends, Codex's `UserInput`, with its names
/// (`text_elements` in snake case, as Codex spells it). A prompt is a list
/// of these in the order the user composed it, as Codex's, the Agent Client
/// Protocol's and Claude's are.
///
/// Koda keeps the order on the `userMessage` item. The model is sent one
/// message as before the list: the text parts in order with each mention's
/// contents and each skill's instructions after them, and the images, which
/// go before the text for Claude (as Anthropic recommends) and after it for
/// an OpenAI-compatible model. Images aren't placed between text parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserInput {
    /// Text the user sent.
    Text {
        /// The text.
        text: String,
        /// Spans of `text` the client drew as something else (a pasted
        /// image's placeholder, say), kept on the item for the client to
        /// draw again; not sent to the model. Codex's.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_elements: Vec<TextElement>,
        /// Whether the user wrote this text into the client's prompt box, or
        /// gave it as the command's prompt. In Auto a web address in it opens
        /// without asking, so a client leaves this out of text the model or
        /// anyone else wrote, such as an answer the model offered or piped
        /// input. In `turn/steer`, a `$name` picks a skill only in text with
        /// this mark. Not kept on the item.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        typed: bool,
        /// Whether some of it was dictated: the model is told with this message that a
        /// word may be written as another that sounds the same. Kept on the item, for a
        /// client that puts the prompt back in its box.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dictated: bool,
    },
    /// An image, as a `data:` URL (`data:image/png;base64,...`). Codex's
    /// `image` also takes an `https` URL or an uploaded file's id; Koda
    /// takes data URLs only.
    Image {
        /// The image as a `data:` URL.
        url: String,
    },
    /// An image file on the host's machine, read under the Read tool's
    /// rules. Codex's `localImage`.
    LocalImage {
        /// Its path, relative to the thread's folder or absolute.
        path: String,
    },
    /// A skill the user picked, as `skills/list` gives it: the model is
    /// sent its instructions. Codex's.
    Skill {
        /// The skill's name, which decides.
        name: String,
        /// Its `SKILL.md`.
        path: String,
    },
    /// A file, folder or MCP resource the user mentioned with `@`: the
    /// model is sent a file's contents, a folder's listing, or a resource
    /// as `@server:uri` names it, as Claude Code includes an `@` file
    /// (unless `file_mentions` is off). Codex's `mention` part, with
    /// Koda's meaning: Codex's names an app, plugin or thread, and Codex
    /// leaves a file as a path in the text for the model to read.
    Mention {
        /// What the client shows for it, such as the file's name.
        name: String,
        /// Its path, relative to the thread's folder or absolute, or
        /// `server:uri` for an MCP resource.
        path: String,
    },
    /// The prompt of a scheduled job (`job/*`), which Koda sends by itself
    /// when the job is due, alone in `turn/start` and never in `turn/steer`.
    /// Nobody typed it, now or for this turn, and nobody may be there: it is
    /// never the answer to something the model asked, and a command that would
    /// ask is held back and offered to the user instead. Codex marks its
    /// desktop app's runs the same way, on `turn/start.toolOutput`
    /// (`kind: "automation"`).
    #[serde(rename_all = "camelCase")]
    ScheduledJob {
        /// The job.
        job_id: String,
        /// What it is called.
        name: String,
        /// Its instructions, as the model wrote them for the user or they
        /// did.
        text: String,
        /// The user's own words that asked for the job. In Auto a run may do
        /// what they plainly say; the instructions permit nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<String>,
        /// When this run was due and when the last one began, in words for
        /// the model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timing: Option<String>,
    },
    /// A message that another thread's model sent (its `StartThread` or
    /// `MessageThread`), which Koda delivers, alone in `turn/start` and never
    /// in `turn/steer`. Nobody typed it here: like a scheduled job's prompt it
    /// is never the answer to something the model asked. What needs a yes is
    /// asked as usual. Codex hands one over as a tool's output, never as a
    /// user's message.
    #[serde(rename_all = "camelCase")]
    ThreadMessage {
        /// The thread that sent it.
        from_thread_id: String,
        /// What that was called then.
        from_thread_name: String,
        /// Its project's name then, if it was in one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_project_name: Option<String>,
        /// What that thread's model wrote.
        text: String,
        /// The user's own words there that asked for it. In Auto the turn may
        /// do what they plainly say; the text permits nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<String>,
        /// The files it points to, by their absolute paths.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        /// When it was sent, in Unix seconds.
        sent_at: i64,
    },
}

/// A span of a text part that the client drew as something else. Codex's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TextElement {
    /// The span, in bytes of the text.
    pub byte_range: ByteRange,
    /// What the client shows in its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// A range of bytes, end exclusive. Codex's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ByteRange {
    /// The first byte.
    pub start: usize,
    /// The byte after the last.
    pub end: usize,
}

impl UserInput {
    /// A text part.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            text_elements: Vec::new(),
            typed: false,
            dictated: false,
        }
    }

    /// A text part that the user typed.
    pub fn typed(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            text_elements: Vec::new(),
            typed: true,
            dictated: false,
        }
    }

    /// A mention of `path`, shown by its last part.
    pub fn mention(path: impl Into<String>) -> Self {
        let path = path.into();
        let name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(&path)
            .to_string();
        Self::Mention { name, path }
    }

    /// An image given as `media_type` and base64 `data`.
    pub fn image(media_type: &str, data: &str) -> Self {
        Self::Image {
            url: format!("data:{media_type};base64,{data}"),
        }
    }
}

/// Whether a text of `input` is marked as dictated.
pub fn is_dictated(input: &[UserInput]) -> bool {
    let marked = |part: &UserInput| matches!(part, UserInput::Text { dictated: true, .. });
    input.iter().any(marked)
}

/// The text of `input`: its text parts, in order, a blank line between. A
/// scheduled job's instructions and another thread's message aren't in it: they
/// are nobody's words ([`shown_of`]).
pub fn text_of(input: &[UserInput]) -> String {
    input
        .iter()
        .filter_map(|part| match part {
            UserInput::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `input` as a list or a history shows it: its text, or what a scheduled job
/// was told to do or another thread sent, under its name.
pub fn shown_of(input: &[UserInput]) -> String {
    let untyped = input.iter().find_map(|part| match part {
        UserInput::ScheduledJob { name, text, .. } => {
            Some(format!("Scheduled job: {name}\n{text}"))
        }
        UserInput::ThreadMessage {
            from_thread_name,
            from_project_name,
            text,
            request,
            files,
            ..
        } => {
            let mut shown = format!("Message from thread: {from_thread_name}");
            if let Some(project) = from_project_name {
                shown.push_str(&format!(", in {project}"));
            }
            if let Some(request) = request {
                shown.push_str(&format!("\nYour words there: {request}"));
            }
            shown.push_str(&format!("\nWritten by Koda: {text}"));
            if !files.is_empty() {
                shown.push_str(&format!("\nWith it: {}", files.join(", ")));
            }
            Some(shown)
        }
        _ => None,
    });
    untyped.unwrap_or_else(|| text_of(input))
}

/// Whether `input` is a prompt that nobody typed: a scheduled job's, or another
/// thread's message.
pub fn is_untyped(input: &[UserInput]) -> bool {
    let untyped = |part: &UserInput| {
        matches!(
            part,
            UserInput::ScheduledJob { .. } | UserInput::ThreadMessage { .. }
        )
    };
    input.iter().any(untyped)
}

/// A `data:` URL's media type and base64 content, if it is one.
pub fn data_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (media_type, data) = rest.split_once(";base64,")?;
    (!media_type.is_empty()).then_some((media_type, data))
}

/// The answer to `turn/start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartResponse {
    /// The turn, in progress.
    pub turn: Turn,
}

/// `turn/interrupt`: stop a running turn. Named with a sub-agent's thread,
/// it stops that sub-agent alone. A goal stays active, but Koda starts no turn
/// on it until the next `turn/start` turn has ended or `thread/goal/set`
/// says to go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnInterruptParams {
    /// The thread.
    pub thread_id: String,
    /// The turn to stop. Refused when it isn't the one running.
    pub turn_id: String,
}

/// The answer to `turn/interrupt`, sent once the turn has stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnInterruptResponse {}

/// `turn/steer`: say something to a running turn, which reads it at its next
/// step. Named with a sub-agent's thread, it goes to that sub-agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnSteerParams {
    /// The thread.
    pub thread_id: String,
    /// The turn the message is for. Refused when it isn't the one running.
    pub expected_turn_id: String,
    /// What the user sent, as `turn/start` takes it. The files, images and
    /// skills it names are read as the turn takes the message; an image that
    /// can't be read by then is said to the model in its place. A `$name`
    /// picks a skill only in text marked as typed.
    pub input: Vec<UserInput>,
    /// The client's id for the message, echoed on the `userMessage` item that
    /// delivers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_user_message_id: Option<String>,
}

/// The answer to `turn/steer`: the message is queued for the turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnSteerResponse {
    /// The turn it was queued for.
    pub turn_id: String,
}

/// `turn/started`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn, in progress.
    pub turn: Turn,
}

/// `turn/completed`: the turn is over, however it ended. Exactly one per
/// turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnCompletedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn, finished.
    pub turn: Turn,
}

/// `turn/diff/updated`: what the turn's edits have changed so far, as one
/// unified diff (git's format, paths relative to the thread's folder), as
/// Codex's. Sent after each edit that changes it and again when the turn
/// completes. Each file is compared with its content when the turn first
/// edited it, so a file edited twice shows once; changes made by commands
/// (`Bash`) and by sub-agents aren't in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnDiffUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The whole diff so far. Empty when the turn's edits have been undone,
    /// and from an edit Koda couldn't track on: the turn then has no diff.
    pub diff: String,
}

/// `turn/plan/updated`: the model rewrote its plan (its todo list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnPlanUpdatedNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The whole plan, in order.
    pub plan: Vec<PlanStep>,
}

/// One step of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    /// What the step is.
    pub step: String,
    /// How far it got.
    pub status: PlanStepStatus,
}

/// How far a plan step got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlanStepStatus {
    /// Not started.
    Pending,
    /// Being worked on.
    InProgress,
    /// Done.
    Completed,
}

/// `turn/loopGuard`: the model kept repeating itself. Koda's own; Codex has
/// none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TurnLoopGuardNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// What Koda did about it.
    pub action: LoopGuardAction,
    /// What was repeated.
    pub detail: String,
}

/// What the loop guard did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LoopGuardAction {
    /// Told the model to change course; the turn goes on.
    Feedback,
    /// The model didn't, so the turn stops.
    Stop,
}

/// `turn/loopCap/requestDecision`: the turn reached its iteration cap.
/// Until it is answered the turn waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoopCapParams {
    /// The thread.
    pub thread_id: String,
    /// The turn.
    pub turn_id: String,
    /// The cap.
    pub cap: u32,
    /// The tools called most recently.
    pub recent_tools: Vec<String>,
}

/// The answer to `turn/loopCap/requestDecision`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoopCapResponse {
    /// Go on or stop.
    pub decision: LoopCapDecision,
}

/// Whether a turn at its cap goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LoopCapDecision {
    /// 50 more iterations.
    Continue50,
    /// 200 more iterations.
    Continue200,
    /// Stop the turn.
    Stop,
}

/// A command the second model held back in Auto (`approvals_reviewer`): it
/// didn't run, and the working model was told why and goes on without it. The
/// user can still allow it once, as in Claude Code's desktop app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HeldBackCommand {
    /// The call's item.
    pub item_id: String,
    /// Why it was held back, in the second model's words.
    pub held_because: String,
    /// What the working model would have asked the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// Why the working model wanted it run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The command.
    pub command: String,
    /// The folder it runs in.
    pub cwd: String,
    /// What Koda reads in it.
    pub reading: crate::item::CommandReading,
    /// Whether it asked to leave the sandbox.
    pub outside_sandbox: bool,
    /// Whether it was to run in the background.
    pub background: bool,
}

/// `thread/heldBack`: the commands held back that the user can still allow,
/// whole, the newest last. Sent when the list changes, and to a client that
/// joins. The user's next prompt empties it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHeldBackNotification {
    /// The thread.
    pub thread_id: String,
    /// The commands.
    pub commands: Vec<HeldBackCommand>,
}

/// `thread/heldBack/answer`: allow a command held back, this once, or leave
/// it. Allowed, the working model is told to run it again, in the running turn
/// or a new one; that exact command then runs without another check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadHeldBackAnswerParams {
    /// The thread.
    pub thread_id: String,
    /// The command's item.
    pub item_id: String,
    /// Whether it may run once.
    pub allow: bool,
}

/// The answer to `thread/heldBack/answer`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHeldBackAnswerResponse {}

/// `thread/promptSuggestion`: what the user may type next, as Claude
/// Code's prompt suggestions. Sent after a user's turn ends with a reply,
/// in a thread a client of the server started (not a side chat or a
/// sub-agent's), unless `prompt_suggestions = false`. It comes after
/// `turn/completed`, from one short request on the turn's conversation;
/// a turn that starts before it arrives drops it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPromptSuggestionNotification {
    /// The thread.
    pub thread_id: String,
    /// The turn it follows.
    pub turn_id: String,
    /// The suggested prompt: one line.
    pub suggestion: String,
}
