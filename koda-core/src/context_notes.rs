//! What the model is told when something it was told at the start of a
//! conversation changes: the thread's mode, the instruction files, and
//! the MCP servers it can use.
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
//! the provider read the whole conversation again. An MCP server that
//! connected or went away rewrote two sections of the system prompt, with
//! the same cost; where the model finds MCP tools through tool search, those
//! sections now stay as the context window began with them and the change
//! is a note, as Codex appends its added and removed tool namespaces.
//!
//! One note isn't about a change: that the message it follows was dictated
//! ([`DICTATED`]). It is stored with that message.
//!
//! What the model has been told is read from the history itself, so a
//! rewind, a fork and a restart need no bookkeeping: a note that is no
//! longer there is sent again. A compaction folds the notes into its
//! summary, so the next step sends them again, and the instruction files
//! open the first message afresh ([`crate::context_notes::forget_window`]).

use koda_state::db::{Message, Role};
use koda_state::thread_store::ThreadStore;

/// Opens the note that the thread is in Plan, in either wording.
const PLAN_OPEN: &str = "<system-reminder>\n## Read-only thread";

/// Told when a thread leaves Plan, as Claude Code tells its model
/// ("You have exited plan mode. You can now make edits, run tools, and take
/// actions.").
const PLAN_ENDED: &str = "<system-reminder>\n\
     ## Plan mode ended\n\n\
     The thread is no longer read-only. You can change files, run commands and act \
     again, as far as the thread's mode allows.\n\
     </system-reminder>";

/// [`PLAN_OPEN`] and [`PLAN_ENDED`] as Koda wrote them before 0.10.0, when a
/// thread was a session. Notes are known by their words, and threads from
/// then have these: unknown, a thread that left Plan would never be told,
/// and each note would be sent as a turn of its own.
const OLDER_PLAN_OPEN: &str = "<system-reminder>\n## Read-only session";
const OLDER_PLAN_ENDED: &str = "<system-reminder>\n\
     ## Plan mode ended\n\n\
     The session is no longer read-only.";

/// Opens every note about changed instruction files.
const INSTRUCTIONS_OPEN: &str = "<system-reminder>\n## Project Memory (updated)\n";

/// Opens every note about changed MCP servers.
const MCP_OPEN: &str = "<system-reminder>\n## MCP servers (updated)\n";

/// Opens a note about the user's message it is stored behind. A thread keeps such notes,
/// so a Koda that no longer writes one, or doesn't yet, still sends it with its message.
const MESSAGE_OPEN: &str = "<system-reminder>\nThis message ";

/// Goes with a message that was dictated, for the model alone. Without it a name that was
/// written as another word, such as an abbreviation that sounds the same, is taken as
/// written or asked about. That it needn't ask about words that make sense keeps it from
/// doubting right ones.
pub const DICTATED: &str = "<system-reminder>\n\
     This message was dictated, so a word may be written as another that sounds the same. \
     Take the meaning that fits; don't ask to confirm words that make sense.\n\
     </system-reminder>";

/// The thread metadata that keeps what opened the first user message when
/// the context window began.
pub const INSTRUCTIONS_WINDOW: &str = "instructions_window";

/// The thread metadata that keeps the system prompt's MCP sections as the
/// context window began with them.
pub const MCP_WINDOW: &str = "mcp_window";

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
    /// The system prompt's MCP sections, where they are kept through a
    /// context window: a thread whose model finds MCP tools through tool
    /// search. `None` where the sections follow the servers turn by turn.
    pub mcp: Option<McpSections>,
}

/// The system prompt's sections on MCP servers: their instructions and the
/// note on tools found through tool search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpSections {
    /// As the system prompt carries them for this context window.
    pub window: String,
    /// As the servers are now.
    pub current: String,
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
    [
        PLAN_OPEN,
        PLAN_ENDED,
        OLDER_PLAN_OPEN,
        OLDER_PLAN_ENDED,
        INSTRUCTIONS_OPEN,
        MCP_OPEN,
        MESSAGE_OPEN,
    ]
    .iter()
    .any(|open| text.starts_with(open))
}

/// The message that replaces what the system prompt says about MCP
/// servers with `current`, its sections as the servers are now.
fn mcp_message(current: &str) -> String {
    let current = current.trim();
    if current.is_empty() {
        format!(
            "{MCP_OPEN}\
             The MCP servers changed: none is available now. What the system prompt and \
             earlier notes say about MCP servers, their instructions and their tools no \
             longer applies.\n\
             </system-reminder>"
        )
    } else {
        format!(
            "{MCP_OPEN}\
             The MCP servers changed. What follows replaces what the system prompt and \
             earlier notes say about MCP servers, their instructions and their tools.\n\n\
             {current}\n\
             </system-reminder>"
        )
    }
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

    // The MCP servers: the system prompt carries their sections as the
    // window began; a note says what replaced them since.
    if let Some(mcp) = &expected.mcp {
        let now = mcp_message(&mcp.current);
        let told = match last_note(history, &[MCP_OPEN]) {
            Some(last) => last == now,
            None => mcp.current == mcp.window,
        };
        if !told {
            notes.push(now);
        }
    }

    // The mode: Plan's note while in Plan, and that it ended once out.
    let in_plan = last_note(
        history,
        &[PLAN_OPEN, OLDER_PLAN_OPEN, PLAN_ENDED, OLDER_PLAN_ENDED],
    )
    .is_some_and(|last| last.starts_with(PLAN_OPEN) || last.starts_with(OLDER_PLAN_OPEN));
    match (&expected.plan_note, in_plan) {
        (Some(note), false) => notes.push(plan_message(note)),
        (None, true) => notes.push(PLAN_ENDED.to_string()),
        _ => {}
    }
    notes
}

/// What a context window began with under `key`: `current` when the window
/// begins, and the same text from then on, whatever it becomes
/// ([`INSTRUCTIONS_WINDOW`] for what opens the first user message,
/// [`MCP_WINDOW`] for the system prompt's MCP sections). `begin` is a turn
/// about to run: only that starts a window, so measuring the context before
/// the first turn doesn't pin files the user is still editing or servers
/// still connecting. A store that fails is `current`.
pub async fn window(
    db: &dyn ThreadStore,
    thread_id: &str,
    key: &str,
    current: Option<&str>,
    begin: bool,
) -> Option<String> {
    match db.get_metadata(thread_id, key).await {
        // Kept as an empty string when there was nothing.
        Ok(Some(kept)) => (!kept.is_empty()).then_some(kept),
        Ok(None) => {
            if begin
                && let Err(e) = db
                    .set_metadata(thread_id, key, current.unwrap_or_default())
                    .await
            {
                tracing::warn!("Couldn't keep what this context window began with ({key}): {e:#}");
            }
            current.map(str::to_string)
        }
        Err(e) => {
            tracing::warn!("Couldn't read what this context window began with ({key}): {e:#}");
            current.map(str::to_string)
        }
    }
}

/// Start a new context window: the next turn opens with the instruction
/// files and the MCP servers as they are then. Called when a compaction
/// has rewritten the history, which the provider reads from its start
/// anyway.
pub async fn forget_window(db: &dyn ThreadStore, thread_id: &str) {
    for key in [INSTRUCTIONS_WINDOW, MCP_WINDOW] {
        if let Err(e) = db.take_metadata(thread_id, key).await {
            tracing::warn!("Couldn't forget what the context window began with ({key}): {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: Role, text: &str) -> Message {
        Message {
            id: 0,
            thread_id: String::new(),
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
            mcp: None,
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
            plan_note: Some("\n## Read-only thread (plan mode)\n\nPlan it.\n".to_string()),
            ..Expected::default()
        };
        let mut history = vec![user("hello")];

        // Auto from the start: nothing.
        assert!(pending(&history, &Expected::default()).is_empty());

        // Into Plan: its note, once.
        let entered = pending(&history, &plan);
        assert_eq!(
            entered,
            ["<system-reminder>\n## Read-only thread (plan mode)\n\nPlan it.\n</system-reminder>"]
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
            plan_note: Some("\n## Read-only thread\n\nRead only.\n".to_string()),
            window: Some(BLOCK.to_string()),
            current: Some(EDITED.to_string()),
            mcp: None,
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
        let thread = db.create_thread("default", dir.path()).await.unwrap();

        // Measuring the context before a turn pins nothing.
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, Some(BLOCK), false)
                .await
                .as_deref(),
            Some(BLOCK)
        );
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, Some(EDITED), false)
                .await
                .as_deref(),
            Some(EDITED)
        );

        // A turn does, and an edit after it doesn't move the window.
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, Some(BLOCK), true)
                .await
                .as_deref(),
            Some(BLOCK)
        );
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, Some(EDITED), true)
                .await
                .as_deref(),
            Some(BLOCK)
        );
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, None, false)
                .await
                .as_deref(),
            Some(BLOCK)
        );

        // A compaction starts a new one, here with no files left.
        forget_window(&db, &thread).await;
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, None, true).await,
            None
        );
        assert_eq!(
            window(&db, &thread, INSTRUCTIONS_WINDOW, Some(BLOCK), true).await,
            None
        );
    }

    #[test]
    fn changed_mcp_servers_are_said_where_their_sections_are_kept() {
        const MAIL: &str = "\n\n# MCP Server Instructions\n\n## mail\nAsk before sending.\n";
        let kept = |window: &str, current: &str| Expected {
            mcp: Some(McpSections {
                window: window.to_string(),
                current: current.to_string(),
            }),
            ..Expected::default()
        };
        let mut history = vec![user("hello")];

        // Nothing changed, and a thread whose sections aren't kept: no note.
        assert!(pending(&history, &kept(MAIL, MAIL)).is_empty());
        assert!(pending(&history, &Expected::default()).is_empty());

        // A server connected after the window began: its sections, once.
        let connected = pending(&history, &kept("", MAIL));
        assert_eq!(connected.len(), 1);
        assert!(connected[0].starts_with(MCP_OPEN), "{}", connected[0]);
        assert!(
            connected[0].contains("## mail\nAsk before sending."),
            "{}",
            connected[0]
        );
        history.push(user(&connected[0]));
        assert!(pending(&history, &kept("", MAIL)).is_empty());

        // It went away again: said, though the window began without it.
        let gone = pending(&history, &kept("", ""));
        assert_eq!(gone.len(), 1);
        assert!(gone[0].contains("none is available now"), "{}", gone[0]);
        assert!(is_note(&gone[0]));
    }

    #[test]
    fn every_note_is_known_as_one() {
        assert!(is_note(&plan_message(
            "## Read-only thread\n\nRead only.\n"
        )));
        assert!(is_note(PLAN_ENDED));
        assert!(is_note(&instructions_message(Some(BLOCK))));
        assert!(is_note(&instructions_message(None)));
        assert!(is_note(DICTATED));
        let of_another = "<system-reminder>\nThis message was sung.\n</system-reminder>";
        assert!(is_note(of_another));
        assert!(!is_note("This message was sung."));
        // The instructions' own block and a user's prompt are not.
        assert!(!is_note(BLOCK));
        assert!(!is_note("Read-only thread, please"));
    }

    /// Plan's notes word for word as Koda 0.9.14 stored them: a thread put in
    /// Plan by it is told when Plan ends, once, and isn't told twice that it
    /// began.
    #[test]
    fn an_older_koda_s_plan_notes_are_known() {
        let began = "<system-reminder>\n## Read-only session (plan mode)\n\n\
                     This session is read-only.\n</system-reminder>";
        let ended = "<system-reminder>\n## Plan mode ended\n\n\
                     The session is no longer read-only. You can change files, run commands \
                     and act again, as far as the session's mode allows.\n</system-reminder>";
        assert!(is_note(began) && is_note(ended));
        let plan = Expected {
            plan_note: Some("## Read-only thread\n\nPlan it.\n".to_string()),
            ..Expected::default()
        };
        let out = Expected::default();

        let mut history = vec![user("hello"), user(began)];
        assert!(pending(&history, &plan).is_empty(), "still in Plan");
        assert_eq!(pending(&history, &out), [PLAN_ENDED]);

        history.push(user(ended));
        assert!(pending(&history, &out).is_empty(), "told already");
        assert_eq!(pending(&history, &plan).len(), 1, "in Plan again");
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
