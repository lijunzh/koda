//! What the model is told when something it was told at the start of a
//! conversation changes: the session's mode, and the instruction files.
//!
//! A prompt cache reuses only an identical start of a request: the tools,
//! the system prompt, then the messages in order. So neither change may
//! edit what an earlier request already sent. Each is said in a message
//! appended to the history instead, as both peers do: Codex appends the
//! section of its context that changed (its collaboration mode, and
//! `AGENTS.md` after "These AGENTS.md instructions replace all previously
//! provided AGENTS.md instructions."), and Claude Code appends a message
//! when plan mode starts, when it ends, and when a `CLAUDE.md` has
//! changed. Before, Plan's note went in and out of the system prompt and
//! an edited instruction file rewrote the first user message; either way
//! the provider read the whole conversation again.
//!
//! What the model has been told is read from the history itself, so a
//! rewind, a fork and a restart need no bookkeeping: a note that is no
//! longer there is sent again. A compaction folds the notes into its
//! summary, so the next step sends them again, and the instruction files
//! open the first message afresh ([`crate::context_notes::forget_window`]).

use koda_state::db::{Message, Role};
use koda_state::session_store::SessionStore;

/// Opens the note that the session is in Plan, in either wording.
const PLAN_OPEN: &str = "<system-reminder>\n## Read-only session";

/// Told when a session leaves Plan, as Claude Code tells its model
/// ("You have exited plan mode. You can now make edits, run tools, and take
/// actions.").
const PLAN_ENDED: &str = "<system-reminder>\n\
     ## Plan mode ended\n\n\
     The session is no longer read-only. You can change files, run commands and act \
     again, as far as the session's mode allows.\n\
     </system-reminder>";

/// Opens every note about changed instruction files.
const INSTRUCTIONS_OPEN: &str = "<system-reminder>\n## Project Memory (updated)\n";

/// The session metadata that keeps what opened the first user message when
/// the context window began.
const WINDOW_KEY: &str = "instructions_window";

/// What a turn's model must have been told by the time a step runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expected {
    /// Plan's note when the turn runs in Plan, as
    /// [`crate::agent::KodaAgent::plan_note`] words it.
    pub plan_note: Option<String>,
    /// The instructions' block that opens the first user message for this
    /// context window ([`crate::prompt::memory_context_with_vault`]).
    pub window: Option<String>,
    /// The same block as the files are now.
    pub current: Option<String>,
}

/// Plan's `note`, as the message that carries it.
pub fn plan_message(note: &str) -> String {
    format!("<system-reminder>\n{}\n</system-reminder>", note.trim())
}

/// The message that replaces the instructions given earlier with `current`,
/// or says they are gone, as Codex's replacement and removal notices do.
fn instructions_message(current: Option<&str>) -> String {
    match current {
        Some(block) => format!(
            "{INSTRUCTIONS_OPEN}\
             The project's memory files changed. What follows replaces the project memory \
             and notes-vault information given earlier in this conversation.\n\
             </system-reminder>\n\n{block}"
        ),
        None => format!(
            "{INSTRUCTIONS_OPEN}\
             The project's memory files are gone. The project memory and notes-vault \
             information given earlier in this conversation no longer apply.\n\
             </system-reminder>"
        ),
    }
}

/// Whether `text` is one of this module's notes. Such a message rides on
/// the user's message before it when a request is assembled
/// ([`crate::inference_helpers::assemble_messages`]), as Claude Code's
/// reminders ride on a user message: sent as a turn of its own, it would
/// need a made-up reply between the two.
pub fn is_note(text: &str) -> bool {
    [PLAN_OPEN, PLAN_ENDED, INSTRUCTIONS_OPEN]
        .iter()
        .any(|open| text.starts_with(open))
}

/// The last message in `history` that Koda wrote and that opens with one of
/// `opens`.
fn last_note<'a>(history: &'a [Message], opens: &[&str]) -> Option<&'a str> {
    history
        .iter()
        .rev()
        .filter(|message| message.role == Role::User)
        .filter_map(|message| message.content.as_deref())
        .find(|text| opens.iter().any(|open| text.starts_with(open)))
}

/// The notes `history` still lacks, in the order to append them.
pub fn pending(history: &[Message], expected: &Expected) -> Vec<String> {
    let mut notes = Vec::new();

    // The instruction files: the first message carries `window`; a note, if
    // there is one, says what replaced it since.
    let now = instructions_message(expected.current.as_deref());
    let told = match last_note(history, &[INSTRUCTIONS_OPEN]) {
        Some(last) => last == now,
        None => expected.current == expected.window,
    };
    if !told {
        notes.push(now);
    }

    // The mode: Plan's note while in Plan, and that it ended once out.
    let in_plan = last_note(history, &[PLAN_OPEN, PLAN_ENDED])
        .is_some_and(|last| !last.starts_with(PLAN_ENDED));
    match (&expected.plan_note, in_plan) {
        (Some(note), false) => notes.push(plan_message(note)),
        (None, true) => notes.push(PLAN_ENDED.to_string()),
        _ => {}
    }
    notes
}

/// What opens the first user message in this context window: `current`
/// when the window begins, and the same text from then on, whatever the
/// files become. `begin` is a turn about to run: only that starts a window,
/// so measuring the context before the first turn doesn't pin files the
/// user is still editing. A store that fails is the files as they are.
pub async fn window(
    db: &dyn SessionStore,
    session_id: &str,
    current: Option<&str>,
    begin: bool,
) -> Option<String> {
    match db.get_metadata(session_id, WINDOW_KEY).await {
        // Kept as an empty string when there were no files.
        Ok(Some(kept)) => (!kept.is_empty()).then_some(kept),
        Ok(None) => {
            if begin
                && let Err(e) = db
                    .set_metadata(session_id, WINDOW_KEY, current.unwrap_or_default())
                    .await
            {
                tracing::warn!(
                    "Couldn't keep the instructions this context window opened with: {e:#}"
                );
            }
            current.map(str::to_string)
        }
        Err(e) => {
            tracing::warn!("Couldn't read the instructions this context window opened with: {e:#}");
            current.map(str::to_string)
        }
    }
}

/// Start a new context window: the next turn opens with the instruction
/// files as they are then. Called when a compaction has rewritten the
/// history, which the provider reads from its start anyway.
pub async fn forget_window(db: &dyn SessionStore, session_id: &str) {
    if let Err(e) = db.take_metadata(session_id, WINDOW_KEY).await {
        tracing::warn!("Couldn't forget the instructions the context window opened with: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: Role, text: &str) -> Message {
        Message {
            id: 0,
            session_id: String::new(),
            role,
            content: Some(text.to_string()),
            full_content: None,
            tool_calls: None,
            tool_call_id: None,
            prompt_tokens: None,
            completion_tokens: None,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            thinking_tokens: None,
            thinking_content: None,
            thinking_model: None,
            thinking_blocks: None,
            images: None,
            created_at: None,
        }
    }

    fn user(text: &str) -> Message {
        message(Role::User, text)
    }

    const BLOCK: &str = "<system-reminder>\n## Project Memory\nUse tabs.\n</system-reminder>";
    const EDITED: &str = "<system-reminder>\n## Project Memory\nUse spaces.\n</system-reminder>";

    fn files(window: Option<&str>, current: Option<&str>) -> Expected {
        Expected {
            plan_note: None,
            window: window.map(str::to_string),
            current: current.map(str::to_string),
        }
    }

    #[test]
    fn nothing_changed_needs_no_note() {
        let history = [user("hello")];
        assert!(pending(&history, &Expected::default()).is_empty());
        assert!(pending(&history, &files(Some(BLOCK), Some(BLOCK))).is_empty());
    }

    #[test]
    fn an_edited_instruction_file_is_appended_once_with_what_replaces_it() {
        let mut history = vec![user("hello")];
        let expected = files(Some(BLOCK), Some(EDITED));
        let notes = pending(&history, &expected);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].starts_with(INSTRUCTIONS_OPEN), "{}", notes[0]);
        assert!(
            notes[0].contains("replaces the project memory"),
            "{}",
            notes[0]
        );
        assert!(notes[0].ends_with(EDITED), "{}", notes[0]);

        // Once it is in the history, nothing more is owed.
        history.push(user(&notes[0]));
        assert!(pending(&history, &expected).is_empty());
    }

    #[test]
    fn a_second_edit_and_a_revert_are_each_appended() {
        let mut history = vec![user("hello")];
        history.extend(
            pending(&history, &files(Some(BLOCK), Some(EDITED)))
                .iter()
                .map(|n| user(n)),
        );

        // Back to what the window opened with: the last note says otherwise.
        let reverted = pending(&history, &files(Some(BLOCK), Some(BLOCK)));
        assert_eq!(reverted.len(), 1);
        assert!(reverted[0].ends_with(BLOCK), "{}", reverted[0]);
    }

    #[test]
    fn removed_and_new_instruction_files_are_said() {
        let history = [user("hello")];
        let removed = pending(&history, &files(Some(BLOCK), None));
        assert_eq!(removed.len(), 1);
        assert!(removed[0].contains("no longer apply"), "{}", removed[0]);

        let added = pending(&history, &files(None, Some(BLOCK)));
        assert_eq!(added.len(), 1);
        assert!(added[0].ends_with(BLOCK), "{}", added[0]);
    }

    #[test]
    fn plan_is_said_on_the_way_in_and_on_the_way_out() {
        let plan = Expected {
            plan_note: Some("\n## Read-only session (plan mode)\n\nPlan it.\n".to_string()),
            ..Expected::default()
        };
        let mut history = vec![user("hello")];

        // Auto from the start: nothing.
        assert!(pending(&history, &Expected::default()).is_empty());

        // Into Plan: its note, once.
        let entered = pending(&history, &plan);
        assert_eq!(
            entered,
            ["<system-reminder>\n## Read-only session (plan mode)\n\nPlan it.\n</system-reminder>"]
        );
        history.push(user(&entered[0]));
        assert!(pending(&history, &plan).is_empty());

        // Out of it: that it ended, once.
        let left = pending(&history, &Expected::default());
        assert_eq!(left, [PLAN_ENDED]);
        history.push(user(&left[0]));
        assert!(pending(&history, &Expected::default()).is_empty());

        // And in again.
        assert_eq!(pending(&history, &plan), entered);
    }

    #[test]
    fn a_note_the_history_lost_is_sent_again() {
        let plan = Expected {
            plan_note: Some("\n## Read-only session\n\nRead only.\n".to_string()),
            window: Some(BLOCK.to_string()),
            current: Some(EDITED.to_string()),
        };
        // After a compaction or a rewind neither note is there.
        let history = [message(Role::System, "a summary"), user("go on")];
        let notes = pending(&history, &plan);
        assert_eq!(notes.len(), 2);
        assert!(notes[0].starts_with(INSTRUCTIONS_OPEN));
        assert!(notes[1].starts_with(PLAN_OPEN));
    }

    /// The window opens with the files as a turn first finds them, keeps
    /// that text while they change, and starts over after a compaction.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_window_keeps_what_a_turn_first_opened_with() {
        let dir = tempfile::tempdir().unwrap();
        let db = koda_state::db::Database::open(&dir.path().join("notes.db"))
            .await
            .unwrap();
        let session = db.create_session("default", dir.path()).await.unwrap();

        // Measuring the context before a turn pins nothing.
        assert_eq!(
            window(&db, &session, Some(BLOCK), false).await.as_deref(),
            Some(BLOCK)
        );
        assert_eq!(
            window(&db, &session, Some(EDITED), false).await.as_deref(),
            Some(EDITED)
        );

        // A turn does, and an edit after it doesn't move the window.
        assert_eq!(
            window(&db, &session, Some(BLOCK), true).await.as_deref(),
            Some(BLOCK)
        );
        assert_eq!(
            window(&db, &session, Some(EDITED), true).await.as_deref(),
            Some(BLOCK)
        );
        assert_eq!(
            window(&db, &session, None, false).await.as_deref(),
            Some(BLOCK)
        );

        // A compaction starts a new one, here with no files left.
        forget_window(&db, &session).await;
        assert_eq!(window(&db, &session, None, true).await, None);
        assert_eq!(window(&db, &session, Some(BLOCK), true).await, None);
    }

    #[test]
    fn every_note_is_known_as_one() {
        assert!(is_note(&plan_message(
            "## Read-only session\n\nRead only.\n"
        )));
        assert!(is_note(PLAN_ENDED));
        assert!(is_note(&instructions_message(Some(BLOCK))));
        assert!(is_note(&instructions_message(None)));
        // The instructions' own block and a user's prompt are not.
        assert!(!is_note(BLOCK));
        assert!(!is_note("Read-only session, please"));
    }

    #[test]
    fn only_koda_s_own_messages_count_as_notes() {
        // The model quoting a note, or a tool printing one, tells it nothing.
        let history = [
            user("hello"),
            message(Role::Assistant, PLAN_OPEN),
            message(Role::Tool, PLAN_OPEN),
        ];
        assert!(pending(&history, &Expected::default()).is_empty());
    }
}
