//! `ScheduleJob`: the model makes, lists, changes and removes scheduled jobs,
//! as the user asks for them in a thread, and says at the end of a job's run
//! whether there is something for them to look at.
//!
//! One tool with an action, as Codex's desktop app gives its model one
//! (`automation_update`). Offered only where a scheduler runs, in a thread of
//! the shared server, which gives the thread's tools a [`JobKeeper`].
//!
//! **A job the user asked for needs no yes; any other does.** The model quotes
//! their words, Koda looks for the quote among what they said in the thread, and
//! the second model judges whether those words ask for this job. If they don't,
//! where there is no second model, or in a run that Koda started by itself, the
//! user is asked. The desktop app shows what was done as a card that can take it
//! back.

use crate::providers::ToolDefinition;
use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult};
use async_trait::async_trait;
use koda_protocol::job::JobChange;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

/// The tool's name.
pub const NAME: &str = "ScheduleJob";

/// The longest words of the user's that a job keeps, in characters.
pub const MAX_REQUEST: usize = 20_000;

/// What a call answers where no scheduler runs.
pub(crate) const NO_KEEPER: &str =
    "Scheduled jobs need Koda's shared server, which this thread isn't on.";

/// What a call does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    /// Every job.
    List,
    /// A new job.
    Create,
    /// Another name, time or wording.
    Change,
    /// No more runs until it is resumed.
    Pause,
    /// Runs again.
    Resume,
    /// A run now.
    Run,
    /// Gone.
    Remove,
    /// How the scheduled run going on in this thread ended.
    Report,
}

/// What a run found, for whether the user is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    /// Nothing to look at.
    Nothing,
    /// Something worth a look.
    Something,
    /// Something only the user can decide or do.
    NeedsUser,
}

/// A call's arguments.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JobAsk {
    /// What to do.
    pub action: JobAction,
    /// The job's id, for all but a list, a new job and a report.
    pub job: Option<String>,
    /// What it is called.
    pub name: Option<String>,
    /// What each run is told to do.
    pub instructions: Option<String>,
    /// What it does, for a list.
    pub description: Option<String>,
    /// When, again and again.
    pub cron: Option<String>,
    /// When, once.
    pub at: Option<String>,
    /// What it goes on until.
    pub until: Option<String>,
    /// Each run comes back to this thread.
    pub in_this_thread: Option<bool>,
    /// The user's words that ask for this.
    pub request: Option<String>,
    /// What the run found.
    pub found: Option<Found>,
    /// The same in words.
    pub summary: Option<String>,
    /// The job is done and doesn't run again.
    pub finished: Option<bool>,
}

/// Where a call comes from.
#[derive(Debug)]
pub struct Asking<'a> {
    /// The call's id, by which what it does can be taken back.
    pub call_id: Option<&'a str>,
    /// The user's own words that ask for it, whole, when they typed them and
    /// weren't asked.
    pub words: Option<String>,
    /// Whether a scheduled job's run is what goes on, and not a turn of the
    /// user's.
    pub in_run: bool,
    /// The folder the turn works in: a new job's.
    pub folder: &'a Path,
}

/// Keeps the jobs for a thread's `ScheduleJob`: the shared server's host.
#[async_trait]
pub trait JobKeeper: Send + Sync {
    /// What a call would do, for the user to say yes or no to; an error for one
    /// that can't be done, which they aren't asked about.
    /// `folder` is the turn's, which a new job takes.
    async fn describe(&self, ask: &JobAsk, folder: &Path) -> Result<Described, String>;

    /// Do it: what the model reads, and what changed.
    async fn act(
        &self,
        ask: JobAsk,
        asking: Asking<'_>,
    ) -> Result<(String, Option<JobChange>), String>;
}

/// What a call would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    /// In words, the first line the question itself.
    pub text: String,
    /// Whether a job then runs in Auto that it is done to, or may.
    pub in_auto: bool,
}

/// Read a call's arguments, or say what is wrong with them.
pub fn parse(args: &Value) -> Result<JobAsk, String> {
    let mut ask: JobAsk =
        serde_json::from_value(args.clone()).map_err(|e| format!("{NAME}: {e}"))?;
    for text in [&mut ask.name, &mut ask.description, &mut ask.until] {
        *text = text.as_deref().map(one_line);
    }
    Ok(ask)
}

/// `text` on one line, without characters that nobody sees: a job's name with
/// line breaks in it could pass for the rest of the question about it.
pub fn one_line(text: &str) -> String {
    let seen: String = text
        .chars()
        .map(|c| if unseen(c) { ' ' } else { c })
        .collect();
    seen.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether nobody sees `c`, or it changes the order in which the rest is read:
/// text that holds one isn't what it looks like.
pub(crate) fn unseen(c: char) -> bool {
    // Unicode's Default_Ignorable_Code_Point, with the line separators, the
    // annotation marks and the blank Braille pattern. Variation selectors are
    // among them: any number can follow a letter, and carry a text of their own.
    c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{2800}' | '\u{3164}'
        )
        || matches!(c, '\u{feff}' | '\u{ffa0}' | '\u{115f}'..='\u{1160}')
        || matches!(c, '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}')
        || matches!(c, '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}')
        || matches!(c, '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}')
        || matches!(c, '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Whether a call changes a job or starts a run, which needs the user's words
/// or their yes.
pub(crate) fn changes(args: &Value) -> bool {
    !matches!(args["action"].as_str(), Some("list" | "report"))
}

/// `ScheduleJob`.
pub struct ScheduleJobTool;

#[async_trait]
impl Tool for ScheduleJobTool {
    fn name(&self) -> &'static str {
        NAME
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: NAME.to_string(),
            description: "Make, list, change, pause, resume, run or remove the user's scheduled \
                jobs: instructions that Koda runs by itself at a time, once or again and again, \
                also with no window open. Use it when the user asks for something later, at a \
                time or regularly (\"every weekday at 9\", \"remind me on Friday\", \"check every \
                10 minutes until it passes\"), not for a wait within this turn.\n\
                - `list` first when the user means a job that exists: it gives the ids.\n\
                - Quote the user's own words that ask for it in `request`, exactly. Without \
                words of theirs, they are asked first. Don't make a job nobody asked for.\n\
                - Write `instructions` for a reader who has seen nothing of this thread: what to \
                do, where, and what is worth telling. With `in_this_thread` the runs do see it.\n\
                - A job runs in this thread's folder, with its model, and always in Auto. One \
                that comes back to this thread uses the thread's mode then. From a thread in \
                Plan, the user is asked before a job runs in Auto. The user can change the \
                folder and model on the job's page; you can't.\n\
                - The user sees the schedule and the next run by themselves: in the desktop app on \
                a card with an undo button, in a terminal in what this tool answers. So don't \
                repeat all of it, and mention no card, as you can't tell which they have.\n\
                - In a scheduled run, end with `report`: whether there is something to look at, \
                and in a few words what. With `finished`, when the instructions say the job ends \
                and it has, it doesn't run again."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "list", "create", "change", "pause", "resume", "run", "remove",
                            "report"
                        ],
                    },
                    "job": {
                        "type": "string",
                        "description": "The job's id, for `change`, `pause`, `resume`, `run` and \
                            `remove`."
                    },
                    "name": {
                        "type": "string",
                        "description": "What the job is called, as a short instruction: \"Check \
                            my pull requests\". For `create`; for `change` if it changes, as all \
                            below."
                    },
                    "instructions": {
                        "type": "string",
                        "description": "What each run is told to do, in full."
                    },
                    "description": {
                        "type": "string",
                        "description": "What it does for the user in under ten words, for a \
                            list: \"Tells you which pull requests need you\"."
                    },
                    "cron": {
                        "type": "string",
                        "description": "When it runs, again and again: minute, hour, day of the \
                            month, month and day of the week, in the computer's local time. \
                            \"30 8 * * 1-4\" is Monday to Thursday at 8:30. This or `at`."
                    },
                    "at": {
                        "type": "string",
                        "description": "When it runs, once, in the computer's local time: \
                            \"2026-12-29T15:00\". `date` in Bash tells the time now. This or \
                            `cron`."
                    },
                    "until": {
                        "type": "string",
                        "description": "What a repeating job goes on until, if anything, to be \
                            read after the word \"until\": \"the build passes\". Say it in \
                            `instructions` too."
                    },
                    "in_this_thread": {
                        "type": "boolean",
                        "description": "Whether each run comes back to this thread and knows \
                            what was said: for a follow-up, a reminder or a wait. Otherwise \
                            each run is a new thread. For `create` only."
                    },
                    "request": {
                        "type": "string",
                        "description": "The user's own words in this thread that ask for this, \
                            copied exactly. For all but `list` and `report`."
                    },
                    "found": {
                        "type": "string",
                        "enum": ["nothing", "something", "needs_user"],
                        "description": "For `report`: `nothing` keeps quiet, `something` is \
                            worth a look, `needs_user` is for what only the user can decide or \
                            do."
                    },
                    "summary": {
                        "type": "string",
                        "description": "For `report`: the result in one sentence, for a list of \
                            runs."
                    },
                    "finished": {
                        "type": "boolean",
                        "description": "For `report`: the job has reached its end and doesn't \
                            run again."
                    }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }

    fn classify(&self, args: &Value) -> ToolEffect {
        if changes(args) {
            ToolEffect::LocalMutation
        } else {
            ToolEffect::ReadOnly
        }
    }

    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        let (output, success) = match schedule(ctx, args).await {
            Ok(done) => (done, true),
            Err(why) => (why, false),
        };
        ToolResult {
            output,
            success,
            full_output: None,
            images: Vec::new(),
            exit_code: None,
        }
    }
}

async fn schedule(ctx: &ToolExecCtx<'_>, args: &Value) -> Result<String, String> {
    let ask = parse(args)?;
    let Some((keeper, reviews)) = &ctx.jobs else {
        return Err(NO_KEEPER.into());
    };
    let call_id = ctx.sink.map(|(_, id)| id);
    let asking = Asking {
        call_id,
        words: call_id.and_then(|id| reviews.take_words(id)),
        in_run: reviews.in_run(),
        folder: ctx.project_root,
    };
    let quote = ask.request.clone();
    let (told, change) = keeper.act(ask, asking).await?;
    if changes(args)
        && let Some((db, thread_id)) = ctx.thread
    {
        reviews
            .use_words(db, thread_id, quote.as_deref(), &told)
            .await;
    }
    if let (Some(change), Some((sink, id))) = (change, ctx.sink) {
        sink.emit(crate::engine::EngineEvent::JobChanged {
            id: id.to_string(),
            change: Box::new(change),
        });
    }
    Ok(told)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_list_and_a_report_change_nothing() {
        for (args, expected) in [
            (json!({"action": "list"}), false),
            (json!({"action": "report"}), false),
            (json!({"action": "create"}), true),
            (json!({"action": "run"}), true),
            // Unread, it can't be let through.
            (json!({}), true),
        ] {
            assert_eq!(changes(&args), expected, "{args}");
        }
    }

    #[test]
    fn a_name_is_one_line_with_nothing_hidden() {
        let name = "Watch\u{201d}: Weekdays\n\n\nLook\u{202e}\u{200b} at\tit ";
        let ask = parse(&json!({"action": "create", "name": name, "instructions": "a\nb"}));
        let ask = ask.unwrap();
        assert_eq!(ask.name.unwrap(), "Watch\u{201d}: Weekdays Look at it");
        assert_eq!(ask.instructions.unwrap(), "a\nb");
    }

    #[test]
    fn a_call_that_cant_be_read_says_what_is_wrong() {
        for (args, wrong) in [
            (json!({}), "missing field `action`"),
            (json!({"action": "stop"}), "unknown variant `stop`"),
            (
                json!({"action": "report", "found": "x"}),
                "unknown variant `x`",
            ),
        ] {
            let error = parse(&args).unwrap_err();
            assert!(error.contains(wrong), "{error}");
        }
    }
}
