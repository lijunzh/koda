//! `ListProjects`, `StartThread` and `MessageThread`: the model's way to hand
//! something to another of the user's threads, in the same project or another.
//!
//! What goes is a short text, the user's own words that asked for it, which Koda
//! copies and not the model, and the paths of files. Never the conversation, a
//! tool's output or an earlier yes.
//!
//! **To another project the user is asked each time,** and only they can
//! answer, in Auto as well: this is where something can leave the project it
//! belongs to, and they see all of it first. Codex asks before each of its
//! `create_thread` and `send_message_to_thread` too. Within a project it goes
//! without a question when the user asked for it, as a scheduled job is made
//! ([`crate::tools::jobs`]).
//!
//! **A call sends only what was let through.** Letting it through leaves the
//! message, resolved and whole, with the thread's [`Outbox`]; the call takes it
//! from there and nowhere else, so what goes is what the user saw.
//!
//! A turn that a message started can answer the thread that sent it and no
//! other, so that no message travels on by itself.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use koda_protocol::message::{SentThreadMessage, ThreadMessageRequest};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::providers::ToolDefinition;
use crate::tools::jobs::one_line;
use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult, wrap_result};

/// The tools' names.
pub const LIST_PROJECTS: &str = "ListProjects";
/// Starts a thread.
pub const START_THREAD: &str = "StartThread";
/// Writes to one that exists.
pub const MESSAGE_THREAD: &str = "MessageThread";
/// All three.
pub const NAMES: [&str; 3] = [LIST_PROJECTS, START_THREAD, MESSAGE_THREAD];

/// The longest text a message has, in characters: the user reads all of it
/// before it goes.
pub const MAX_TEXT: usize = 2_000;
/// The longest words of the user's that go along; longer ones stay, whole.
pub const MAX_REQUEST: usize = 4_000;
/// The most files a message points to.
pub const MAX_FILES: usize = 10;
/// The longest name of a new thread, in characters: any thread's.
const MAX_TITLE: usize = 100;

/// What the user puts beside something that mustn't be passed on, in any case.
pub const CONFIDENTIAL: &str = "[confidential]";

/// What a call answers where threads can't reach each other.
const NO_POST: &str = "Other threads can't be reached from here: that needs Koda's shared server and a top-level \
     thread.";

/// Whether `text` holds something that mustn't be passed on.
pub fn is_marked(text: &str) -> bool {
    text.to_lowercase().contains(CONFIDENTIAL)
}

/// Whether `name` is a tool that sends a message.
pub fn sends(name: &str) -> bool {
    matches!(name, START_THREAD | MESSAGE_THREAD)
}

/// A call's arguments.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MessageAsk {
    /// The project it goes to, by its id or name; the caller's own without one.
    pub project: Option<String>,
    /// The thread it goes to, by its id or name, for `MessageThread`.
    pub thread: Option<String>,
    /// What a new thread is called, for `StartThread`.
    pub title: Option<String>,
    /// The text.
    #[serde(default)]
    pub message: String,
    /// The user's words that ask for this, as the model quotes them.
    pub request: Option<String>,
    /// The files it points to.
    #[serde(default)]
    pub files: Vec<String>,
}

/// Reaches the other threads for one thread's tools: the shared server's host.
#[async_trait]
pub trait ThreadPost: Send + Sync {
    /// The projects and their threads, as this thread may see them.
    async fn projects(&self) -> Result<String, String>;

    /// What a call would send and where to, with nothing done yet; or why it
    /// can't. `words` are the user's own that asked for it, `answers` the only
    /// thread it may go to, if there is one, and `folder` the turn's.
    async fn plan(
        &self,
        ask: &MessageAsk,
        words: Option<String>,
        answers: Option<&str>,
        folder: &Path,
    ) -> Result<ThreadMessageRequest, String>;

    /// Send `message`, if where it goes is still as it says: what the model
    /// reads, and where it went.
    async fn send(
        &self,
        message: ThreadMessageRequest,
    ) -> Result<(String, SentThreadMessage), String>;
}

/// The messages that were let through and aren't sent yet, by their calls.
#[derive(Default)]
pub struct Outbox(Mutex<Vec<(String, ThreadMessageRequest)>>);

impl Outbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(String, ThreadMessageRequest)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call `id` may send `message`.
    pub(crate) fn put(&self, id: &str, message: ThreadMessageRequest) {
        let mut held = self.lock();
        held.retain(|(call, _)| call != id);
        held.push((id.to_string(), message));
    }

    /// What call `id` may send.
    pub(crate) fn held(&self, id: &str) -> Option<ThreadMessageRequest> {
        let held = self.lock();
        let found = held.iter().find(|(call, _)| call == id);
        found.map(|(_, message)| message.clone())
    }

    /// The same, which it then may no more.
    pub(crate) fn take(&self, id: &str) -> Option<ThreadMessageRequest> {
        let mut held = self.lock();
        let at = held.iter().position(|(call, _)| call == id)?;
        Some(held.swap_remove(at).1)
    }
}

/// Read a call's arguments, or say what is wrong with them.
pub(crate) fn parse(tool: &str, args: &Value) -> Result<MessageAsk, String> {
    let mut ask: MessageAsk =
        serde_json::from_value(args.clone()).map_err(|e| format!("{tool}: {e}"))?;
    let tidy = |text: &mut Option<String>| {
        *text = text
            .as_deref()
            .map(one_line)
            .filter(|text| !text.is_empty());
    };
    tidy(&mut ask.project);
    tidy(&mut ask.thread);
    tidy(&mut ask.title);
    match tool {
        START_THREAD => {
            ask.thread = None;
            let title = ask.title.as_deref().ok_or("`StartThread` needs `title`")?;
            if title.chars().count() > MAX_TITLE {
                return Err(format!("`title` can have at most {MAX_TITLE} characters"));
            }
        }
        _ => {
            ask.title = None;
            if ask.thread.is_none() {
                return Err("`MessageThread` needs `thread`".into());
            }
        }
    }
    check_text(&ask.message)?;
    if ask.files.len() > MAX_FILES {
        return Err(format!("`files` can have at most {MAX_FILES} paths"));
    }
    Ok(ask)
}

/// Whether `text` may be a message's.
fn check_text(text: &str) -> Result<(), String> {
    let length = text.chars().count();
    if text.trim().is_empty() {
        return Err("the message is empty".into());
    }
    if length > MAX_TEXT {
        return Err(format!(
            "the message has {length} characters, and {MAX_TEXT} is the most: the user reads all \
             of it before it goes. Say what matters, and put the rest in a file for `files`"
        ));
    }
    Ok(())
}

/// `text` as a person reads it: its lines, without what nobody sees in them,
/// which would go with a yes to something else.
fn as_read(text: &str) -> String {
    let kept = |c: &char| matches!(c, '\n' | '\t') || !crate::tools::jobs::unseen(*c);
    text.chars()
        .filter(kept)
        .collect::<String>()
        .trim()
        .to_string()
}

/// `message` as it is asked about and sent, if all of it may be passed on.
fn checked(mut message: ThreadMessageRequest) -> Result<ThreadMessageRequest, String> {
    message.text = as_read(&message.text);
    message.request = message
        .request
        .map(|request| as_read(&request))
        .filter(|request| !request.is_empty());
    if let Some(file) = message
        .files
        .iter()
        .find(|file| file.chars().any(crate::tools::jobs::unseen))
    {
        return Err(format!(
            "the path {file:?} has characters in it that nobody sees"
        ));
    }
    check_all(&message)?;
    Ok(message)
}

/// Whether all of `message` may be passed on.
fn check_all(message: &ThreadMessageRequest) -> Result<(), String> {
    check_text(&message.text)?;
    let request = message.request.as_deref().unwrap_or_default();
    let project = message.from_project_name.as_deref().unwrap_or_default();
    if request.chars().count() > MAX_REQUEST {
        return Err(format!(
            "the user's words can have at most {MAX_REQUEST} characters"
        ));
    }
    // The name of one that exists goes nowhere.
    let new_name = match message.to_thread_id {
        Some(_) => "",
        None => &message.to_thread_name,
    };
    let names = [&*message.from_thread_name, project, new_name];
    let marked = names
        .into_iter()
        .chain([message.text.as_str(), request])
        .chain(message.files.iter().map(String::as_str))
        .any(is_marked);
    if marked {
        return Err(format!(
            "something in it is marked {CONFIDENTIAL}, which stays in this thread. Leave it out, \
             without a hint that it exists"
        ));
    }
    Ok(())
}

/// `message` with what the user made of it, if that may go.
pub(crate) fn changed(
    mut message: ThreadMessageRequest,
    text: String,
    request: Option<String>,
) -> Result<ThreadMessageRequest, String> {
    message.text = text;
    message.request = request;
    checked(message)
}

/// `message` in words, the first line the question itself: all that goes, for
/// a client that has no form of its own for it.
pub(crate) fn in_words(message: &ThreadMessageRequest) -> String {
    let name = &message.to_thread_name;
    let place = match (&message.to_project_name, message.to_other_project) {
        (Some(project), true) => project.as_str(),
        (None, true) => "a thread outside this project",
        (Some(_), false) => "another thread of this project",
        (None, false) => "another thread",
    };
    let mode = match message.mode {
        koda_protocol::state::TrustMode::Plan => "Plan",
        koda_protocol::state::TrustMode::Auto => "Auto",
    };
    let model = match message.local_model {
        true => format!("{} (local)", message.model),
        false => format!("{} ({})", message.model, message.model_provider),
    };
    let mut lines = vec![format!("Send this to {place}?")];
    lines.push(match (&message.to_thread_id, &message.cwd) {
        (Some(_), _) => format!("Goes to \u{201c}{name}\u{201d}, on {model}, in {mode}"),
        (None, cwd) => {
            let folder = cwd.as_deref().map(|cwd| format!(", in {cwd}"));
            format!(
                "Starts a new thread there, \u{201c}{name}\u{201d}, on {model}, in {mode}{}",
                folder.unwrap_or_default()
            )
        }
    });
    if let Some(request) = &message.request {
        lines.push(format!("Your words: {request}"));
    }
    lines.push(format!("Written by Koda: {}", message.text));
    if !message.files.is_empty() {
        lines.push(format!("Goes along: {}", message.files.join(", ")));
    }
    let project = message.from_project_name.as_deref();
    let project = project.map_or(String::new(), |project| format!(", in {project}"));
    lines.push(format!(
        "Says it is from: \u{201c}{}\u{201d}{project}",
        message.from_thread_name
    ));
    if message.from_open_folders {
        lines.push(
            "This thread could read folders that are closed to that one: check that nothing from \
             them is in it."
                .into(),
        );
    }
    lines.push(match message.can_read_sender {
        true => "Stays here: the rest of this conversation. That thread can open it.".into(),
        false => "Stays here: the rest of this conversation. That thread can't open it.".into(),
    });
    lines.join("\n")
}

/// A `StartThread` or `MessageThread` call planned, for the question about it
/// and for the call itself, or why it can't be done.
pub(crate) async fn plan(
    registry: &crate::tools::ToolRegistry,
    tool: &str,
    args: &Value,
    folder: &Path,
) -> Result<(MessageAsk, ThreadMessageRequest), String> {
    let post = registry.thread_post().ok_or(NO_POST)?;
    let ask = parse(tool, args)?;
    let reviews = registry.reviews();
    let answers = reviews.message_from();
    if answers.is_some() && tool == START_THREAD {
        return Err(
            "another thread's message started this turn, so it can only answer that thread. \
             Tell the user what you would start; they can ask you for it here"
                .into(),
        );
    }
    let words = match reviews.asked_for(ask.request.as_deref()) {
        crate::auto_review::AskedFor::Typed(words) => Some(words),
        _ => None,
    };
    // Whole, or not at all: what was cut could be a limit.
    let words = words.filter(|words| words.chars().count() <= MAX_REQUEST);
    let message = post.plan(&ask, words, answers.as_deref(), folder).await?;
    Ok((ask, checked(message)?))
}

fn text_param(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

/// The parameters both tools that send share.
fn shared() -> Value {
    json!({
        "message": text_param(
            "What the other thread needs to know and do, for a reader who has seen nothing of \
             this one: a few sentences, at most 2000 characters."
        ),
        "request": text_param(
            "The user's own words in this thread that ask for this, copied exactly. Koda sends \
             along the message they are from."
        ),
        "files": {
            "type": "array",
            "items": {"type": "string"},
            "description": "Paths of notes or files with the details. Only the paths are sent."
        }
    })
}

fn sending(name: &str, description: &str, own: Value, required: &[&str]) -> ToolDefinition {
    let mut properties = own;
    if let (Some(all), Value::Object(shared)) = (properties.as_object_mut(), shared()) {
        all.extend(shared);
    }
    ToolDefinition {
        name: name.to_string(),
        description: description.to_string(),
        parameters: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }),
    }
}

/// `ListProjects`.
pub struct ListProjectsTool;

#[async_trait]
impl Tool for ListProjectsTool {
    fn name(&self) -> &'static str {
        LIST_PROJECTS
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: LIST_PROJECTS.to_string(),
            description: "List the user's projects, and the threads of this one and of those open \
                to it with how each stands. Use before StartThread or MessageThread to find where \
                something belongs."
                .to_string(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        }
    }

    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn execute(&self, ctx: &ToolExecCtx<'_>, _args: &Value) -> ToolResult {
        let listed = match &ctx.thread_post {
            Some((post, ..)) => post.projects().await,
            None => Err(NO_POST.into()),
        };
        // The names and lines are what models wrote, of what they had read.
        wrap_result(
            listed
                .map(|listed| crate::untrusted::wrap(LIST_PROJECTS, &listed))
                .map_err(anyhow::Error::msg),
        )
    }
}

/// `StartThread`.
pub struct StartThreadTool;

#[async_trait]
impl Tool for StartThreadTool {
    fn name(&self) -> &'static str {
        START_THREAD
    }

    fn definition(&self) -> ToolDefinition {
        sending(
            START_THREAD,
            "Start a new thread with a message, in this project or another, when the user asks \
             to pass something on or to have something done in a thread of its own. It works by \
             itself, with this thread's model, and sees only what you send. To another project \
             the user sees the message and says yes first. Not for a part of your own task: that \
             is a sub-agent's.",
            json!({
                "title": text_param("What the thread is called, in a few words."),
                "project": text_param(
                    "The project, by its name or id. Without it, this thread's own."
                ),
            }),
            &["title", "message"],
        )
    }

    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::LocalMutation
    }

    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        wrap_result(send(ctx, args).await.map_err(anyhow::Error::msg))
    }
}

/// `MessageThread`.
pub struct MessageThreadTool;

#[async_trait]
impl Tool for MessageThreadTool {
    fn name(&self) -> &'static str {
        MESSAGE_THREAD
    }

    fn definition(&self) -> ToolDefinition {
        sending(
            MESSAGE_THREAD,
            "Send a message to another of the user's threads that exists, when they ask you to \
             tell it something, or to answer a thread whose message started this turn. It reads \
             it once it is idle, as a message from this thread, not from the user. In another \
             project the user sees the message and says yes first.",
            json!({
                "thread": text_param("The thread, by its id or its exact name."),
                "project": text_param(
                    "The project it is in, by its name or id, when you give the thread by name \
                     and it is in another."
                ),
            }),
            &["thread", "message"],
        )
    }

    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::LocalMutation
    }

    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        wrap_result(send(ctx, args).await.map_err(anyhow::Error::msg))
    }
}

/// Send what the call was let through with.
async fn send(ctx: &ToolExecCtx<'_>, args: &Value) -> Result<String, String> {
    let Some((post, outbox, reviews)) = &ctx.thread_post else {
        return Err(NO_POST.into());
    };
    let call = ctx.sink.map(|(_, id)| id);
    let message = call.and_then(|id| outbox.take(id));
    let message = message.ok_or("nobody was asked about this message, so it wasn't sent")?;
    let by_user = (message.text != as_read(args["message"].as_str().unwrap_or_default()))
        .then(|| message.text.clone());
    let (mut told, sent) = post.send(message).await?;
    if let Some(text) = by_user {
        told.push_str(&format!(
            " The user changed the text first. What was sent:\n{text}"
        ));
    }
    let quote = args["request"].as_str();
    if let Some((db, thread_id)) = ctx.thread
        && reviews.asked_for(quote) != crate::auto_review::AskedFor::No
    {
        // Quoted again later, the same words would send it twice.
        // For the second model, which knows the thread by its name.
        let done = format!("Sent a message to thread {:?}", sent.thread_name);
        reviews.use_words(db, thread_id, quote, &done).await;
    }
    if let Some((sink, id)) = ctx.sink {
        sink.emit(crate::engine::EngineEvent::MessageSent {
            id: id.to_string(),
            sent: Box::new(sent),
        });
    }
    Ok(told)
}

/// What the tools need of a thread: the way to the others, what was let through
/// and what the user said.
pub type Post = (
    Arc<dyn ThreadPost>,
    Arc<Outbox>,
    crate::auto_review::Reviews,
);

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> ThreadMessageRequest {
        ThreadMessageRequest {
            from_thread_name: "Paper".into(),
            from_project_name: Some("Reading club".into()),
            to_thread_id: None,
            to_thread_name: "Earlier rain alerts".into(),
            to_project_id: Some("p".into()),
            to_project_name: Some("Weather app".into()),
            to_other_project: true,
            can_read_sender: false,
            from_open_folders: false,
            model: "claude-opus-5-6".into(),
            model_provider: "anthropic".into(),
            local_model: false,
            mode: koda_protocol::state::TrustMode::Auto,
            cwd: Some("/work/weather".into()),
            request: Some("Pass it on.".into()),
            text: "Phones warn 20 minutes earlier.\nCheck our alerts.".into(),
            files: vec!["/notes/Phones.md".into()],
        }
    }

    /// The question has everything that goes, where to, and what stays.
    #[test]
    fn the_question_says_all_that_goes() {
        assert_eq!(
            in_words(&message()),
            "Send this to Weather app?\n\
             Starts a new thread there, \u{201c}Earlier rain alerts\u{201d}, on claude-opus-5-6 \
             (anthropic), in Auto, in /work/weather\n\
             Your words: Pass it on.\n\
             Written by Koda: Phones warn 20 minutes earlier.\n\
             Check our alerts.\n\
             Goes along: /notes/Phones.md\n\
             Says it is from: \u{201c}Paper\u{201d}, in Reading club\n\
             Stays here: the rest of this conversation. That thread can't open it."
        );
        let own = ThreadMessageRequest {
            to_thread_id: Some("t".into()),
            to_other_project: false,
            can_read_sender: true,
            from_open_folders: false,
            local_model: true,
            request: None,
            files: Vec::new(),
            from_project_name: None,
            ..message()
        };
        assert_eq!(
            in_words(&own),
            "Send this to another thread of this project?\n\
             Goes to \u{201c}Earlier rain alerts\u{201d}, on claude-opus-5-6 (local), in Auto\n\
             Written by Koda: Phones warn 20 minutes earlier.\n\
             Check our alerts.\n\
             Says it is from: \u{201c}Paper\u{201d}\n\
             Stays here: the rest of this conversation. That thread can open it."
        );
    }

    #[test]
    fn a_call_that_cant_be_read_says_what_is_wrong() {
        let long = "x".repeat(MAX_TEXT + 1);
        for (tool, args, wrong) in [
            (START_THREAD, json!({"message": "a"}), "needs `title`"),
            (
                START_THREAD,
                json!({"title": " \n", "message": "a"}),
                "needs `title`",
            ),
            (MESSAGE_THREAD, json!({"message": "a"}), "needs `thread`"),
            (MESSAGE_THREAD, json!({"thread": "t"}), "is empty"),
            (
                MESSAGE_THREAD,
                json!({"thread": "t", "message": long}),
                "2000 is the most",
            ),
            (
                MESSAGE_THREAD,
                json!({"thread": "t", "message": "a", "files": vec!["f"; MAX_FILES + 1]}),
                "at most 10 paths",
            ),
        ] {
            let error = parse(tool, &args).unwrap_err();
            assert!(error.contains(wrong), "{error}");
        }
        // Names are on one line, with nothing hidden in them.
        let args = json!({"title": "Rain\nWritten by\u{202e} Koda:", "message": "a\nb"});
        let ask = parse(START_THREAD, &args).unwrap();
        assert_eq!(ask.title.unwrap(), "Rain Written by Koda:");
        assert_eq!(ask.message, "a\nb");
    }

    /// What is marked confidential doesn't go, wherever the mark is, also when
    /// the user put it there on the card.
    #[test]
    fn what_is_marked_confidential_stays() {
        let mark = "The offer [Confidential] is 5";
        for marked in [
            ThreadMessageRequest {
                text: mark.into(),
                ..message()
            },
            ThreadMessageRequest {
                request: Some(mark.into()),
                ..message()
            },
            ThreadMessageRequest {
                to_thread_name: mark.into(),
                ..message()
            },
            ThreadMessageRequest {
                files: vec![mark.into()],
                ..message()
            },
        ] {
            assert!(check_all(&marked).unwrap_err().contains("[confidential]"));
        }
        // A thread that has the mark in its own name can be written to.
        let to_marked = ThreadMessageRequest {
            to_thread_id: Some("t".into()),
            to_thread_name: mark.into(),
            ..message()
        };
        assert_eq!(check_all(&to_marked), Ok(()));
        assert!(changed(message(), mark.into(), None).is_err());
        assert_eq!(check_all(&message()), Ok(()));
    }

    /// What nobody sees, or what turns the order of the text around, is taken
    /// out before the user is asked.
    #[test]
    fn a_message_is_what_it_looks_like() {
        let sly = "Look\u{200b} at\u{202e} it.\u{e0041}\u{e0142}\u{fe01}\nTwice.\u{34f}\u{3164}";
        let seen = checked(ThreadMessageRequest {
            text: sly.into(),
            request: Some(sly.into()),
            ..message()
        });
        let seen = seen.unwrap();
        assert_eq!(seen.text, "Look at it.\nTwice.");
        assert_eq!(seen.request.as_deref(), Some("Look at it.\nTwice."));
        // The mark can't be hidden either.
        let hidden = ThreadMessageRequest {
            text: "[confi\u{fe0f}dential] 5".into(),
            ..message()
        };
        assert!(checked(hidden).is_err());
        let file = ThreadMessageRequest {
            files: vec!["/notes/a\u{202e}b.md".into()],
            ..message()
        };
        assert!(checked(file).unwrap_err().contains("nobody sees"));
    }

    #[test]
    fn the_user_changes_the_text_and_takes_their_words_out() {
        let new = changed(message(), " Shorter. ".into(), Some("  ".into())).unwrap();
        assert_eq!((new.text.as_str(), new.request), ("Shorter.", None));
        assert!(changed(message(), " ".into(), None).is_err());
    }

    /// A message goes once, for the call it was let through for.
    #[test]
    fn a_message_is_taken_once_by_its_call() {
        let outbox = Outbox::default();
        outbox.put("c1", message());
        assert_eq!(outbox.take("c2"), None);
        assert_eq!(outbox.take("c1"), Some(message()));
        assert_eq!(outbox.take("c1"), None);
    }
}
