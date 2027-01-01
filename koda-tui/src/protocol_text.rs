//! The words a front end shows for protocol events that carry state but no
//! text of their own: a compaction, the loop guard, a plan's change. Shared
//! by `koda exec`'s text output and the TUI, so both say the same.

use koda_client::protocol::item::{CompactionStatus, CompactionTrigger, Item};
use koda_client::protocol::turn::{LoopGuardAction, PlanStep};

/// Whether a line is news or a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Something a person may want to know.
    Info,
    /// Something that went wrong or needs a look.
    Warn,
}

/// What a `contextCompaction` item says as it starts.
pub fn compaction_started(item: &Item) -> Option<(Tone, String)> {
    let Item::ContextCompaction {
        trigger,
        context_percent,
        ..
    } = item
    else {
        return None;
    };
    Some(match (trigger, context_percent) {
        (CompactionTrigger::Overflow, _) => (
            Tone::Warn,
            "\u{26a0}\u{fe0f} Provider rejected request (context overflow). Compacting and retrying..."
                .to_string(),
        ),
        (_, Some(pct)) => (
            Tone::Info,
            format!("\u{1f4e6} Context at {pct}% \u{2014} compacting..."),
        ),
        (_, None) => (Tone::Info, "\u{1f4e6} Compacting...".to_string()),
    })
}

/// What a `contextCompaction` item says once it is over. Nothing for a
/// failed one whose turn fails with it, `/compact`'s or one after a context
/// overflow: the turn's error says why.
pub fn compaction_done(item: &Item) -> Option<(Tone, String)> {
    let Item::ContextCompaction {
        trigger,
        status,
        messages_removed,
        summary_tokens,
        messages_uncovered,
        reason,
        ..
    } = item
    else {
        return None;
    };
    let removed = messages_removed.unwrap_or(0);
    let reason = reason.as_deref().unwrap_or("no reason given");
    Some(match status {
        CompactionStatus::InProgress => return None,
        CompactionStatus::Completed => match summary_tokens {
            Some(tokens) => {
                let done = format!("Compacted {removed} messages (~{tokens} token summary)");
                match messages_uncovered {
                    Some(oldest) => (
                        Tone::Warn,
                        format!(
                            "\u{26a0}\u{fe0f} {done}. The oldest {oldest} didn't fit: the \
                             summary was written without them."
                        ),
                    ),
                    None => (Tone::Info, format!("\u{2705} {done}")),
                }
            }
            None => (
                Tone::Warn,
                format!("\u{26a0}\u{fe0f} Dropped {removed} older messages without a summary"),
            ),
        },
        CompactionStatus::Skipped => (
            Tone::Info,
            format!("Not compacting: {}", skip_reason(reason)),
        ),
        CompactionStatus::Failed
            if matches!(
                trigger,
                CompactionTrigger::Manual | CompactionTrigger::Overflow
            ) =>
        {
            return None;
        }
        CompactionStatus::Failed => (Tone::Warn, format!("Compact failed: {reason}")),
    })
}

/// A skipped compaction's reason in words. One this version doesn't know is
/// shown as it came.
fn skip_reason(reason: &str) -> &str {
    match reason {
        "pending_tool_calls" => "tool calls are still pending.",
        "too_short" => "there is too little to summarize yet.",
        "history_too_large" => {
            "the history is too large for this model to summarize. Switch to a model with a \
             larger context window, or start a new thread."
        }
        other => other,
    }
}

/// What happened to a declined tool call, read from what the model was told
/// (its item's `output`), as Claude Code reads its stored tool result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declined<'a> {
    /// The user refused it at its approval, with feedback or without.
    Rejected { feedback: Option<&'a str> },
    /// Koda refused it with no one to ask, and why.
    AutoRejected { reason: &'a str },
    /// The mode blocked it, as plan mode blocks a write: it would have run.
    Blocked,
    /// Anything else, such as a sub-agent's limits.
    Other,
}

/// Which [`Declined`] a call's `output` says it was.
pub fn declined(output: &str) -> Declined<'_> {
    if let Some(feedback) = output.strip_prefix("User rejected this action with feedback: ") {
        return Declined::Rejected {
            feedback: Some(feedback),
        };
    }
    if output.starts_with("User rejected this action") {
        return Declined::Rejected { feedback: None };
    }
    if let Some(reason) = output
        .strip_prefix("[auto-rejected: ")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return Declined::AutoRejected { reason };
    }
    if output.starts_with("[plan mode]") {
        return Declined::Blocked;
    }
    Declined::Other
}

/// What `turn/loopGuard` says.
pub fn loop_guard(action: LoopGuardAction, detail: &str) -> String {
    match action {
        LoopGuardAction::Feedback => {
            format!("Loop detected: {detail}. Asking the model to change course.")
        }
        LoopGuardAction::Stop => format!(
            "Loop guard: {detail}. Stopping; the model may not be able to do this task. \
             Try a stronger model, or send a follow-up to continue."
        ),
    }
}

/// How a plan changed: steps added, changed (same text, new status) and
/// removed, against the plan before it.
pub fn plan_change(before: &[PlanStep], after: &[PlanStep]) -> (usize, usize, usize) {
    let find = |steps: &[PlanStep], text: &str| steps.iter().find(|s| s.step == text).cloned();
    let added = after
        .iter()
        .filter(|s| find(before, &s.step).is_none())
        .count();
    let changed = after
        .iter()
        .filter(|s| find(before, &s.step).is_some_and(|b| b.status != s.status))
        .count();
    let removed = before
        .iter()
        .filter(|s| find(after, &s.step).is_none())
        .count();
    (added, changed, removed)
}

/// What a call read from one of the Mac's own apps: how much and from where, and
/// whose servers it went to, if any.
pub fn mac_app_read(read: &koda_client::protocol::mac_apps::MacAppReading) -> String {
    use crate::widgets::question_menu::{company, what_of};
    use koda_client::protocol::mac_apps::{MacApp, ModelPlace};
    let one = |n: usize, one, many| format!("{n} {}", if n == 1 { one } else { many });
    let how_many = match (read.app, read.found) {
        (MacApp::Calendar, _) => one(read.count, "event", "events"),
        (MacApp::Mail, Some(found)) => format!("{} found", one(found, "email", "emails")),
        (MacApp::Mail, None) => one(read.count, "email", "emails"),
        (MacApp::Messages, _) => one(read.count, "conversation", "conversations"),
    };
    let mut said = match &read.with {
        Some(with) => format!("{how_many} \u{00b7} with \u{201c}{with}\u{201d}"),
        None => format!("{how_many} \u{00b7} {}", what_of(&read.names)),
    };
    match (&read.from, &read.to) {
        (Some(from), Some(to)) if from == to => said.push_str(&format!(", {from}")),
        (Some(from), Some(to)) => said.push_str(&format!(", {from} to {to}")),
        _ => {}
    }
    if let Some(search) = &read.search {
        said.push_str(&format!(", \u{201c}{search}\u{201d}"));
    }
    if read.unanswered {
        said.push_str(", not answered");
    }
    if read.unread {
        said.push_str(", unread");
    }
    if read.place == ModelPlace::Provider {
        let to = match &read.host {
            Some(host) => host.as_str(),
            None => company(&read.model_provider),
        };
        said.push_str(&format!("\nThis text went to {to}"));
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_client::protocol::turn::PlanStepStatus;

    fn compaction(status: CompactionStatus, tokens: Option<u64>) -> Item {
        Item::ContextCompaction {
            id: "c1".into(),
            trigger: CompactionTrigger::Threshold,
            status,
            context_percent: Some(91),
            messages_removed: Some(12),
            summary_tokens: tokens,
            messages_uncovered: None,
            reason: Some("Conversation is too short".into()),
        }
    }

    #[test]
    fn a_compaction_says_what_it_did() {
        let started = compaction(CompactionStatus::InProgress, None);
        assert_eq!(
            compaction_started(&started).unwrap().1,
            "\u{1f4e6} Context at 91% \u{2014} compacting..."
        );
        assert_eq!(compaction_done(&started), None);
        assert_eq!(
            compaction_done(&compaction(CompactionStatus::Completed, Some(800))),
            Some((
                Tone::Info,
                "\u{2705} Compacted 12 messages (~800 token summary)".into()
            ))
        );
        let mut partly = compaction(CompactionStatus::Completed, Some(800));
        if let Item::ContextCompaction {
            messages_uncovered, ..
        } = &mut partly
        {
            *messages_uncovered = Some(5);
        }
        let (tone, said) = compaction_done(&partly).unwrap();
        assert_eq!(tone, Tone::Warn);
        assert!(
            said.contains("Compacted 12 messages") && said.contains("The oldest 5 didn't fit"),
            "{said}"
        );
        assert_eq!(
            compaction_done(&compaction(CompactionStatus::Skipped, None))
                .unwrap()
                .1,
            "Not compacting: Conversation is too short"
        );
        assert_eq!(
            compaction_done(&compaction(CompactionStatus::Completed, None))
                .unwrap()
                .0,
            Tone::Warn
        );
    }

    #[test]
    fn a_skipped_compaction_says_why_in_words() {
        for (code, said) in [
            (
                "pending_tool_calls",
                "Not compacting: tool calls are still pending.",
            ),
            (
                "too_short",
                "Not compacting: there is too little to summarize yet.",
            ),
            (
                "history_too_large",
                "Not compacting: the history is too large for this model to summarize. Switch \
                 to a model with a larger context window, or start a new thread.",
            ),
        ] {
            let mut item = compaction(CompactionStatus::Skipped, None);
            if let Item::ContextCompaction { reason, .. } = &mut item {
                *reason = Some(code.into());
            }
            assert_eq!(compaction_done(&item), Some((Tone::Info, said.into())));
        }
    }

    /// A failed `/compact`, or one after a context overflow, is said once,
    /// by its turn's error; one a turn started before or after a request
    /// says so itself, as its turn goes on.
    #[test]
    fn a_failed_compaction_is_said_once() {
        for (trigger, said) in [
            (CompactionTrigger::Manual, false),
            (CompactionTrigger::Overflow, false),
            (CompactionTrigger::Threshold, true),
            (CompactionTrigger::PostTurn, true),
        ] {
            let mut item = compaction(CompactionStatus::Failed, None);
            if let Item::ContextCompaction { trigger: t, .. } = &mut item {
                *t = trigger;
            }
            assert_eq!(compaction_done(&item).is_some(), said, "{trigger:?}");
        }
    }

    #[test]
    fn a_declined_call_says_what_happened_to_it() {
        assert_eq!(
            declined("User rejected this action."),
            Declined::Rejected { feedback: None }
        );
        assert_eq!(
            declined("User rejected this action with feedback: not that file"),
            Declined::Rejected {
                feedback: Some("not that file")
            }
        );
        assert_eq!(
            declined("[auto-rejected: outside the sandbox]"),
            Declined::AutoRejected {
                reason: "outside the sandbox"
            }
        );
        assert_eq!(
            declined("[plan mode] Not run: this thread is read-only"),
            Declined::Blocked
        );
        // What Koda tells the model, read from where it is written.
        assert_eq!(
            declined(koda_client::protocol::item::PLAN_BLOCKED_MESSAGE),
            Declined::Blocked
        );
        assert_eq!(declined("[cancelled]"), Declined::Other);
    }

    #[test]
    fn a_plan_change_counts_added_changed_and_removed_steps() {
        let step = |s: &str, status| PlanStep {
            step: s.into(),
            status,
        };
        let before = [
            step("read", PlanStepStatus::InProgress),
            step("edit", PlanStepStatus::Pending),
        ];
        let after = [
            step("read", PlanStepStatus::Completed),
            step("test", PlanStepStatus::Pending),
        ];
        assert_eq!(plan_change(&before, &after), (1, 1, 1));
        assert_eq!(plan_change(&[], &after), (2, 0, 0));
    }
}
