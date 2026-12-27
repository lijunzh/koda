//! A thread in one line, for a list ([`Summary`]): the question it asks, the
//! step of its plan it is at, or how its last turn ended.
//!
//! Claude Code's agent view has a small model write such a line. Koda's has it
//! already: the model ends a turn's work with a `WrapUp` call, a recap and, when
//! the user has to decide something, one question. A turn without the call is
//! told by the beginning of its last message.

use std::collections::VecDeque;

use koda_protocol::goal::GoalStatus;
use koda_protocol::item::{Item, ToolCallStatus};
use koda_protocol::rpc::RequestId;
use koda_protocol::thread::ThreadSummary;
use koda_protocol::turn::{PlanStepStatus, Turn, TurnStatus, UserInput};
use koda_protocol::{ServerNotification, ServerRequest};

use crate::events::Outgoing;

/// The longest line, in characters.
const LONGEST: usize = 300;

/// What the line is made of, as the thread's messages have it so far.
#[derive(Default)]
pub(crate) struct Summary {
    /// The questions open now, the oldest first.
    questions: VecDeque<(RequestId, String)>,
    /// Without a question: the plan's step, or how the last turn ended.
    line: Option<ThreadSummary>,
    /// A turn is running: `line` is its plan's step.
    running: bool,
    /// The line the thread is stored with.
    stored: Option<ThreadSummary>,
    /// `line` as the running turn began: a turn in which nobody says anything,
    /// such as a compaction, leaves it.
    before: Option<ThreadSummary>,
    /// The question or the plan a turn ended with, which the user hasn't
    /// answered. A turn Koda starts itself, such as when a background command
    /// ends or a scheduled job comes back, leaves it open; a goal goes past it.
    unanswered: Option<ThreadSummary>,
    /// The running turn's last `WrapUp`, unless the user has said something
    /// since: the recap and the question.
    wrap_up: Option<koda_core::tools::wrap_up::NextStep>,
    /// The running turn's last message.
    said: Option<String>,
    /// The user has said something in the running turn.
    spoken: bool,
}

impl Summary {
    /// Take note of a message about thread `thread_id`. The line, when that
    /// changed it.
    pub(crate) fn observe(
        &mut self,
        thread_id: &str,
        out: &[Outgoing],
    ) -> Option<Option<ThreadSummary>> {
        let before = self.line();
        for message in out {
            match message {
                Outgoing::Request(ServerRequest::UserInput { id, params }) => {
                    if let Some(question) = beginning(&params.question) {
                        self.questions.push_back((id.clone(), question));
                    }
                }
                Outgoing::Notification(notice) => self.hear(thread_id, notice),
                _ => {}
            }
        }
        let after = self.line();
        (before != after).then_some(after)
    }

    /// The line of a thread with these turns, none of them running: one that is
    /// opened, stored with the line `told`, or whose later turns were taken out.
    /// The line now, if that isn't `told`, or without that, the line so far.
    pub(crate) fn recall(
        &mut self,
        turns: &[Turn],
        told: Option<Option<ThreadSummary>>,
    ) -> Option<Option<ThreadSummary>> {
        // Stored as its last turn ended, which knew more than the turns say: that
        // a goal went past a question. One cut off left none.
        if let Some(Some(line)) = told {
            let failed = turns.last().is_some_and(|t| t.status == TurnStatus::Failed);
            *self = Self {
                unanswered: Some(line.clone()).filter(|line| line.needs_user && !failed),
                line: Some(line.clone()),
                stored: Some(line),
                ..Self::default()
            };
            return None;
        }
        let stored = told.clone().unwrap_or_else(|| self.stored.take());
        let told = told.unwrap_or_else(|| self.line());
        *self = Self {
            stored,
            ..Self::default()
        };
        for turn in turns {
            self.begin();
            for item in &turn.items {
                self.item(&item.item);
            }
            self.line = self.ended(turn);
        }
        let line = self.line();
        (line != told).then_some(line)
    }

    /// The line to store the thread with, if it isn't stored so already: how
    /// its last turn ended, and none while one runs.
    pub(crate) fn take_unstored(&mut self) -> Option<Option<ThreadSummary>> {
        let stays = self.line.as_ref().filter(|_| !self.running);
        if stays == self.stored.as_ref() {
            return None;
        }
        self.stored = stays.cloned();
        Some(self.stored.clone())
    }

    fn begin(&mut self) {
        self.before = self.line.take();
        self.wrap_up = None;
        self.said = None;
        self.spoken = false;
        self.running = true;
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::UserMessage { content, .. } => {
                self.wrap_up = None;
                let scheduled = |part: &UserInput| matches!(part, UserInput::ScheduledJob { .. });
                if !content.iter().any(scheduled) {
                    self.spoken = true;
                    self.unanswered = None;
                }
            }
            Item::AgentMessage { text, .. } => self.said = Some(text.clone()),
            Item::ToolCall {
                tool,
                arguments,
                status: ToolCallStatus::Completed,
                ..
            } if tool == koda_core::tools::wrap_up::NAME => {
                self.wrap_up = koda_core::tools::wrap_up::parse(arguments).ok();
            }
            // The user is there, and answered.
            Item::ToolCall {
                tool,
                status: ToolCallStatus::Completed,
                ..
            } if tool == "AskUser" => {
                self.spoken = true;
                self.unanswered = None;
            }
            _ => {}
        }
    }

    pub(crate) fn line(&self) -> Option<ThreadSummary> {
        match self.questions.front() {
            Some((_, question)) => Some(needs_user(question.clone())),
            None => self.line.clone(),
        }
    }

    fn hear(&mut self, thread_id: &str, notice: &ServerNotification) {
        match notice {
            ServerNotification::TurnStarted(started) if started.thread_id == thread_id => {
                self.begin();
            }
            ServerNotification::TurnPlanUpdated(updated) if updated.thread_id == thread_id => {
                let at = |step: &&koda_protocol::turn::PlanStep| {
                    step.status == PlanStepStatus::InProgress
                };
                self.line = updated
                    .plan
                    .iter()
                    .find(at)
                    .and_then(|step| beginning(&step.step))
                    .map(nothing_needed);
            }
            ServerNotification::ItemCompleted(done) if done.thread_id == thread_id => {
                self.item(&done.item);
            }
            ServerNotification::TurnCompleted(done) if done.thread_id == thread_id => {
                self.line = self.ended(&done.turn);
            }
            ServerNotification::ThreadGoalUpdated(updated)
                if updated.thread_id == thread_id && updated.goal.status == GoalStatus::Active =>
            {
                self.unanswered = None;
            }
            ServerNotification::ServerRequestResolved(resolved) => {
                self.questions.retain(|(id, _)| *id != resolved.request_id);
            }
            _ => {}
        }
    }

    /// The line now that `turn` is over: how it ended, unless a question from
    /// before still waits.
    fn ended(&mut self, turn: &Turn) -> Option<ThreadSummary> {
        // What the user has answered since is no longer the line.
        let before = self.before.take().filter(|_| !self.spoken);
        self.running = false;
        let line = self.end_of(turn);
        if line.as_ref().is_some_and(|line| line.needs_user) {
            if turn.status != TurnStatus::Failed {
                self.unanswered.clone_from(&line);
            }
            return line;
        }
        self.unanswered.clone().or(line).or(before)
    }

    /// How `turn` ended; `None` when nobody said anything in it.
    fn end_of(&mut self, turn: &Turn) -> Option<ThreadSummary> {
        let (wrap_up, said) = (self.wrap_up.take(), self.said.take());
        match turn.status {
            TurnStatus::Failed => {
                let why = turn.error.as_ref().and_then(|e| beginning(&e.message));
                return Some(needs_user(why.unwrap_or("It ended in an error.".into())));
            }
            TurnStatus::Interrupted => return Some(nothing_needed("Stopped.".into())),
            TurnStatus::Completed | TurnStatus::InProgress => {}
        }
        // A plan to approve, as Plan mode writes one.
        let proposes = |said: &str| said.lines().any(|line| line.trim() == PLAN);
        if said.as_deref().is_some_and(proposes) {
            return Some(needs_user("It has a plan for you to approve.".into()));
        }
        match wrap_up {
            Some(step) => match step.ask {
                Some((question, _)) => beginning(&question).map(needs_user),
                None => beginning(&step.recap).map(nothing_needed),
            },
            None => beginning(&said?).map(nothing_needed),
        }
    }
}

/// What stands on the line before a plan proposed in Plan mode.
const PLAN: &str = "<proposed_plan>";

fn needs_user(text: String) -> ThreadSummary {
    ThreadSummary {
        text,
        needs_user: true,
    }
}

fn nothing_needed(text: String) -> ThreadSummary {
    ThreadSummary {
        text,
        needs_user: false,
    }
}

/// The beginning of `text`, for a list: its first paragraph, on one line.
pub(crate) fn beginning(text: &str) -> Option<String> {
    let first = text.trim().split("\n\n").next()?.trim();
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= LONGEST {
        return Some(line);
    }
    let cut: String = line.chars().take(LONGEST - 1).collect();
    Some(format!("{}\u{2026}", cut.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn notice(method: &str, params: Value) -> Outgoing {
        let notice = json!({"method": method, "params": params});
        Outgoing::Notification(serde_json::from_value(notice).unwrap())
    }

    fn turn(status: &str, error: Option<&str>) -> Outgoing {
        let error = error.map(|message| json!({"message": message}));
        let turn = json!({"id": "t", "items": [], "status": status, "error": error});
        let method = match status {
            "inProgress" => "turn/started",
            _ => "turn/completed",
        };
        notice(method, json!({"threadId": "s", "turn": turn}))
    }

    fn item(thread: &str, item: Value) -> Outgoing {
        let params = json!({"threadId": thread, "turnId": "t", "completedAtMs": 1, "item": item});
        notice("item/completed", params)
    }

    fn said(text: &str) -> Outgoing {
        item(
            "s",
            json!({"type": "agentMessage", "id": "m", "text": text}),
        )
    }

    fn wrap_up(status: &str, arguments: Value) -> Outgoing {
        tool_call("WrapUp", status, arguments)
    }

    fn tool_call(tool: &str, status: &str, arguments: Value) -> Outgoing {
        let call = json!({
            "type": "toolCall", "id": "w", "tool": tool, "title": tool,
            "arguments": arguments, "status": status,
        });
        item("s", call)
    }

    fn user_message() -> Outgoing {
        item(
            "s",
            json!({"type": "userMessage", "id": "u", "content": [], "clientUserMessageIds": []}),
        )
    }

    fn scheduled_message() -> Outgoing {
        let job = json!({
            "type": "scheduledJob", "jobId": "j", "name": "Watch", "text": "Look.",
        });
        let message = json!({
            "type": "userMessage", "id": "u", "content": [job], "clientUserMessageIds": [],
        });
        item("s", message)
    }

    fn goal() -> Outgoing {
        let goal = json!({
            "threadId": "s", "objective": "All maps", "status": "active", "tokensUsed": 1,
            "timeUsedSeconds": 1, "createdAt": 1, "updatedAt": 1,
        });
        notice(
            "thread/goal/updated",
            json!({"threadId": "s", "goal": goal}),
        )
    }

    fn plan(steps: &[(&str, &str)]) -> Outgoing {
        let steps: Vec<_> = steps
            .iter()
            .map(|(step, status)| json!({"step": step, "status": status}))
            .collect();
        let params = json!({"threadId": "s", "turnId": "t", "plan": steps});
        notice("turn/plan/updated", params)
    }

    fn question(id: i64, question: &str) -> Outgoing {
        let params = json!({
            "threadId": "s", "turnId": "t", "itemId": "q", "question": question, "options": [],
        });
        Outgoing::Request(ServerRequest::UserInput {
            id: RequestId::Integer(id),
            params: serde_json::from_value(params).unwrap(),
        })
    }

    fn resolved(id: i64) -> Outgoing {
        let params = json!({"threadId": "s", "requestId": id});
        notice("serverRequest/resolved", params)
    }

    /// The line after each message, and whether it needs the user.
    #[test]
    fn the_line_follows_the_thread() {
        let recap = json!({"recap": "The map is fast.\n\nNot merged."});
        let asks = json!({
            "recap": "The plan has six steps.", "ask": "Start with the maps?", "answers": ["Yes"],
        });
        let next = json!({"recap": "Half is done.", "ask": "Go on?", "answers": ["Yes"]});
        let long = "x".repeat(400);
        let cut = format!("{}\u{2026}", "x".repeat(LONGEST - 1));
        let steps = [("Read", "completed"), ("Write", "inProgress")];
        let mut summary = Summary::default();
        for (message, line) in [
            (turn("inProgress", None), None),
            (plan(&steps), Some(("Write", false))),
            (question(1, "Which map?"), Some(("Which map?", true))),
            (question(2, "Which wind?"), Some(("Which map?", true))),
            (resolved(1), Some(("Which wind?", true))),
            (resolved(2), Some(("Write", false))),
            (said("Looking."), Some(("Write", false))),
            (wrap_up("completed", recap.clone()), Some(("Write", false))),
            (turn("completed", None), Some(("The map is fast.", false))),
            // The next turn starts anew.
            (turn("inProgress", None), None),
            (wrap_up("completed", asks.clone()), None),
            (said("Here is the plan."), None),
            (
                turn("completed", None),
                Some(("Start with the maps?", true)),
            ),
            // A call that failed says nothing.
            (turn("inProgress", None), None),
            (user_message(), None),
            (wrap_up("failed", asks), None),
            (said("Two\nlines.\n\nMore."), None),
            (turn("completed", None), Some(("Two lines.", false))),
            (turn("inProgress", None), None),
            (said(&long), None),
            (turn("completed", None), Some((&*cut, false))),
            (turn("inProgress", None), None),
            (said("It reads `<proposed_plan>` now."), None),
            (
                turn("completed", None),
                Some(("It reads `<proposed_plan>` now.", false)),
            ),
            (turn("inProgress", None), None),
            (said("<proposed_plan>\n# Maps\n</proposed_plan>"), None),
            (
                turn("completed", None),
                Some(("It has a plan for you to approve.", true)),
            ),
            // A compaction says nothing: the plan still waits.
            (turn("inProgress", None), None),
            (
                turn("completed", None),
                Some(("It has a plan for you to approve.", true)),
            ),
            // Koda went on by itself: nobody answered.
            (turn("inProgress", None), None),
            (said("The tests pass."), None),
            (
                turn("completed", None),
                Some(("It has a plan for you to approve.", true)),
            ),
            (turn("inProgress", None), None),
            (
                turn("interrupted", None),
                Some(("It has a plan for you to approve.", true)),
            ),
            (turn("inProgress", None), None),
            (scheduled_message(), None),
            (said("Still building."), None),
            (
                turn("completed", None),
                Some(("It has a plan for you to approve.", true)),
            ),
            // An error shows first, and the plan waits behind it.
            (turn("inProgress", None), None),
            (turn("failed", Some("Too many.")), Some(("Too many.", true))),
            (turn("inProgress", None), None),
            (said("On it."), None),
            (
                turn("completed", None),
                Some(("It has a plan for you to approve.", true)),
            ),
            // Answered as a turn of Koda's own asks the same.
            (turn("inProgress", None), None),
            (tool_call("AskUser", "completed", json!({})), None),
            (said("Merged."), None),
            (turn("completed", None), Some(("Merged.", false))),
            // The user went on, and the model said nothing.
            (turn("inProgress", None), None),
            (user_message(), None),
            (turn("completed", None), None),
            // The user answered while the turn went on.
            (turn("inProgress", None), None),
            (wrap_up("completed", recap), None),
            (user_message(), None),
            (said("Started."), None),
            (turn("completed", None), Some(("Started.", false))),
            (turn("failed", Some("No key.")), Some(("No key.", true))),
            // An error isn't a question: it goes once a turn says something.
            (turn("inProgress", None), None),
            (turn("completed", None), Some(("No key.", true))),
            (turn("inProgress", None), None),
            (said("Done."), None),
            (turn("completed", None), Some(("Done.", false))),
            // A goal goes past its own question.
            (turn("inProgress", None), None),
            (wrap_up("completed", next.clone()), None),
            (turn("completed", None), Some(("Go on?", true))),
            (goal(), Some(("Go on?", true))),
            (turn("inProgress", None), None),
            (said("All maps are in."), None),
            (turn("completed", None), Some(("All maps are in.", false))),
            (turn("interrupted", None), Some(("Stopped.", false))),
            // Another thread's, such as a sub-agent's.
            (
                item(
                    "other",
                    json!({"type": "agentMessage", "id": "m", "text": "Hi."}),
                ),
                Some(("Stopped.", false)),
            ),
        ] {
            let before = summary.line();
            let changed = summary.observe("s", std::slice::from_ref(&message));
            let now = summary.line();
            let told = now.as_ref().map(|line| (&*line.text, line.needs_user));
            assert_eq!(told, line, "{message:?}");
            assert_eq!(changed, (before != now).then_some(now), "{message:?}");
        }
    }

    /// A thread that is opened again has the line it was stored with, whatever
    /// its turns would say. A question in it still waits, and an error doesn't.
    #[test]
    fn an_opened_thread_keeps_its_line() {
        let ended = |status: &str| -> Turn {
            let turn = json!({"id": "t", "items": [], "status": status, "error": null});
            serde_json::from_value(turn).unwrap()
        };
        for (line, last, later) in [
            (needs_user("Merge it?".into()), "completed", "Merge it?"),
            (needs_user("No key.".into()), "failed", "Done."),
            (nothing_needed("All in.".into()), "completed", "Done."),
        ] {
            let mut summary = Summary::default();
            let told = Some(Some(line.clone()));
            assert_eq!(summary.recall(&[ended(last)], told), None);
            assert_eq!(
                (summary.line(), summary.take_unstored()),
                (Some(line), None)
            );
            for message in [
                turn("inProgress", None),
                said("Done."),
                turn("completed", None),
            ] {
                summary.observe("s", &[message]);
            }
            assert_eq!(summary.line().unwrap().text, later);
        }
    }

    /// What each message stores, and the line then: a step or a question is
    /// gone with the server that has it.
    #[test]
    fn a_line_is_stored_once_its_turn_is_over() {
        let mut summary = Summary::default();
        let text = |line: Option<ThreadSummary>| line.map(|line| line.text);
        for (message, stored, line) in [
            (turn("inProgress", None), None, None),
            (plan(&[("Write", "inProgress")]), None, Some("Write")),
            (question(1, "Which map?"), None, Some("Which map?")),
            (resolved(1), None, Some("Write")),
            (said("Write"), None, Some("Write")),
            // The same words, now to keep.
            (turn("completed", None), Some(Some("Write")), Some("Write")),
            (question(2, "Which wind?"), None, Some("Which wind?")),
            (resolved(2), None, Some("Write")),
            (turn("inProgress", None), Some(None), None),
        ] {
            summary.observe("s", std::slice::from_ref(&message));
            let kept = summary.take_unstored().map(text);
            let kept = kept.as_ref().map(Option::as_deref);
            assert_eq!(kept, stored, "{message:?}");
            assert_eq!(text(summary.line()).as_deref(), line, "{message:?}");
            assert_eq!(summary.take_unstored(), None);
        }
    }
}
