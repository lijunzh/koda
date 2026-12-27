//! `SearchThreads` and `ReadThread`: the model's way to what was said in
//! the user's other threads, as Claude Code's desktop app gives its model
//! `search_session_transcripts` and Codex's TUI gives its model
//! `read_thread`.
//!
//! The tools hold no database handle. The host that opened the thread
//! gives its registry a
//! [`ThreadArchive`](crate::tools::thread_archive::ThreadArchive)
//! ([`crate::tools::ToolRegistry::set_thread_archive`]) with the calling
//! thread fixed inside it, and that decides which threads the caller may
//! see; this module asks, bounds what comes back and writes it as text.
//!
//! An old conversation can hold text from the web, so everything read from
//! one goes to the model as external content ([`crate::untrusted::wrap`]),
//! as a fetched page does.

use crate::providers::ToolDefinition;
use crate::tools::{Tool, ToolEffect, ToolExecCtx, ToolResult, wrap_result};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

/// How many threads a search returns without a `limit`, as Claude Code's
/// `search_session_transcripts`, and at most.
const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 50;

/// `ReadThread`'s bounds, Codex's for `read_thread`: how many turns a call
/// reads without a `turn_limit` and at most, how many of a turn's items,
/// and how much of each text.
const DEFAULT_TURN_LIMIT: usize = 1;
const MAX_TURN_LIMIT: usize = 10;
const MAX_ITEMS_PER_TURN: usize = 20;
const MAX_TEXT_CHARS: usize = 2_000;
/// How much conversation one `ReadThread` returns, in characters.
const MAX_READ_CHARS: usize = 20_000;

/// How much of a thread's title a line shows, in characters.
const MAX_TITLE_CHARS: usize = 80;

// ── What a host provides ────────────────────────────────────────────────

/// The other threads, as the calling thread may see them. A host
/// implements it for each thread it opens.
///
/// An error is a refusal in words the model can act on: it is the tool's
/// result.
#[async_trait]
pub trait ThreadArchive: Send + Sync {
    /// The threads that say `search.query`, the most recently active
    /// first, each with its first match.
    async fn search(&self, search: &ThreadSearch) -> Result<ThreadHits>;
    /// Some of one thread's turns, as text.
    async fn read(&self, read: &ThreadRead) -> Result<ThreadReading>;
}

/// Who said a piece of a thread's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    /// The user typed it.
    User,
    /// The model answered it.
    Assistant,
    /// A tool call's name and arguments.
    ToolCall,
    /// A tool call's output.
    ToolOutput,
}

impl Speaker {
    fn label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::ToolCall => "tool call",
            Self::ToolOutput => "tool output",
        }
    }
}

/// A stored thread, as the tools name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedThread {
    /// Its full id.
    pub id: String,
    /// Its name, or the start of its first prompt.
    pub title: Option<String>,
    /// The folder it works in.
    pub folder: Option<String>,
    /// When it was last written, in Unix seconds.
    pub last_active_unix: i64,
    /// Whether the user archived it.
    pub archived: bool,
}

/// What `SearchThreads` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSearch {
    /// The text to find: not empty.
    pub query: String,
    /// How many threads at most.
    pub limit: usize,
    /// Archived threads too.
    pub include_archived: bool,
    /// What tools printed too.
    pub include_tool_output: bool,
}

/// One thread that says the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadHit {
    /// The thread.
    pub thread: ArchivedThread,
    /// Who said the matched text.
    pub speaker: Speaker,
    /// The text around the match.
    pub snippet: String,
    /// The turn it is in.
    pub turn_id: String,
}

/// How a search's threads match its query. A search looks for the query
/// as written first and loosens only when no thread has it; the first
/// tier that finds any thread is the tier of all its hits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MatchTier {
    /// The query as written, in one text.
    #[default]
    Exact,
    /// The query's pieces in order in one text, with any run of white
    /// space, `_` and `-` between them.
    Separators,
    /// All of the query's words in one text, in any order.
    Words,
    /// All of the query's words somewhere in the thread.
    Scattered,
}

/// A search's answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadHits {
    /// The threads, the most recently active first.
    pub hits: Vec<ThreadHit>,
    /// Whether more threads match than `limit` let through.
    pub more: bool,
    /// Whether there are projects whose threads weren't searched, as they are
    /// closed to the caller.
    pub projects_closed: bool,
    /// Whether folders are closed to the caller: threads that could read them
    /// weren't searched.
    pub folders_closed: bool,
    /// How `hits` match the query; with none, the loosest way the search
    /// tried.
    pub tier: MatchTier,
    /// The words [`MatchTier::Words`] and [`MatchTier::Scattered`] looked
    /// for; empty for a search that didn't get to them.
    pub words: Vec<String>,
}

/// What `ReadThread` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRead {
    /// The thread's id, or the start of it.
    pub thread_id: String,
    /// The turn to start from; without one, the latest turns.
    pub turn_id: Option<String>,
    /// How many turns.
    pub turn_limit: usize,
    /// Tool output too.
    pub include_outputs: bool,
}

/// One text of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedRow {
    /// Who said it.
    pub speaker: Speaker,
    /// The item it is from: a tool call's two rows share one.
    pub item_id: String,
    /// The text.
    pub text: String,
}

/// One turn's texts, in the order they were said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedTurn {
    /// The turn's id.
    pub id: String,
    /// Its texts.
    pub rows: Vec<ArchivedRow>,
}

/// A read's answer: the turns asked for, and where they stand in the
/// thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadReading {
    /// The thread.
    pub thread: ArchivedThread,
    /// The turns, oldest first.
    pub turns: Vec<ArchivedTurn>,
    /// The place of the first of `turns` among the thread's, from 1.
    pub first_turn: usize,
    /// How many turns the thread has.
    pub total_turns: usize,
    /// The turn before `turns`, if there is one.
    pub previous_turn_id: Option<String>,
    /// The turn after `turns`, if there is one.
    pub next_turn_id: Option<String>,
}

// ── The tools ───────────────────────────────────────────────────────────

/// `SearchThreads` and `ReadThread`, as the model is told of them. The
/// descriptions are prompt, paid on every call: when to use each, and that
/// what they return is old.
pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "SearchThreads".to_string(),
            description: "Search the user's other Koda threads, in every folder, for a word \
                or phrase; other projects' only if the user opened them. Use when the user refers to earlier work, a past decision or an \
                error seen before. Returns one match per thread, newest first; old threads \
                may be out of date."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "A distinctive word or two, in either case"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Threads to return (default 20, max 50)"
                    },
                    "include_archived": {
                        "type": "boolean",
                        "description": "Also search archived threads"
                    },
                    "include_tool_output": {
                        "type": "boolean",
                        "description": "Also search tool output"
                    }
                },
                "required": ["query"]
            }),
        },
        ToolDefinition {
            name: "ReadThread".to_string(),
            description: "Read another Koda thread's conversation: the turn `turn_id` and \
                those after it, or its latest turns. Use after SearchThreads to see what was \
                said or decided; an old thread may be out of date."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "The thread's id, or its first characters"
                    },
                    "turn_id": {
                        "type": "string",
                        "description": "Turn to start from (default: the latest turns)"
                    },
                    "turn_limit": {
                        "type": "integer",
                        "description": "Turns to read (default 1, max 10)"
                    },
                    "include_outputs": {
                        "type": "boolean",
                        "description": "Also show tool output"
                    }
                },
                "required": ["thread_id"]
            }),
        },
    ]
}

/// `SearchThreads`: the other threads that say a term.
pub struct SearchThreadsTool;

#[async_trait]
impl Tool for SearchThreadsTool {
    fn name(&self) -> &'static str {
        "SearchThreads"
    }
    fn definition(&self) -> ToolDefinition {
        definition_of(self.name())
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        wrap_result(search_threads(ctx.thread_archive.as_deref(), args).await)
    }
}

/// `ReadThread`: some of another thread's turns.
pub struct ReadThreadTool;

#[async_trait]
impl Tool for ReadThreadTool {
    fn name(&self) -> &'static str {
        "ReadThread"
    }
    fn definition(&self) -> ToolDefinition {
        definition_of(self.name())
    }
    fn classify(&self, _args: &Value) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    async fn execute(&self, ctx: &ToolExecCtx<'_>, args: &Value) -> ToolResult {
        wrap_result(read_thread(ctx.thread_archive.as_deref(), args).await)
    }
}

fn definition_of(name: &str) -> ToolDefinition {
    definitions()
        .into_iter()
        .find(|definition| definition.name == name)
        .expect("both tools are defined above")
}

/// The archive, or why there is none: a sub-agent's registry and a thread
/// no host opened have no other threads to reach.
fn archive_for<'a>(
    archive: Option<&'a dyn ThreadArchive>,
    tool: &str,
) -> Result<&'a dyn ThreadArchive> {
    match archive {
        Some(archive) => Ok(archive),
        None => bail!(
            "{tool} works only in a top-level thread; other threads can't be reached from here."
        ),
    }
}

/// A count the model gave, within `1..=max`; `default` without one.
fn count_arg(args: &Value, name: &str, default: usize, max: usize) -> usize {
    args[name]
        .as_u64()
        .map_or(default, |asked| (asked as usize).clamp(1, max))
}

async fn search_threads(archive: Option<&dyn ThreadArchive>, args: &Value) -> Result<String> {
    let archive = archive_for(archive, "SearchThreads")?;
    let query = args["query"].as_str().map(str::trim).unwrap_or_default();
    if query.is_empty() {
        bail!("SearchThreads needs a `query`: the text to find.");
    }
    let search = ThreadSearch {
        query: query.to_string(),
        limit: count_arg(args, "limit", DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT),
        include_archived: args["include_archived"].as_bool().unwrap_or(false),
        include_tool_output: args["include_tool_output"].as_bool().unwrap_or(false),
    };
    let found = archive.search(&search).await?;
    if found.hits.is_empty() {
        return Ok(nothing_found(&search, &found));
    }
    Ok(crate::untrusted::wrap(
        "SearchThreads",
        &hits_text(&search, &found),
    ))
}

async fn read_thread(archive: Option<&dyn ThreadArchive>, args: &Value) -> Result<String> {
    let archive = archive_for(archive, "ReadThread")?;
    // `session_id` before 0.10.0: a model may copy a call from its history.
    let thread_id = args["thread_id"]
        .as_str()
        .or(args["session_id"].as_str())
        .map(str::trim)
        .unwrap_or_default();
    if thread_id.is_empty() {
        bail!("ReadThread needs a `thread_id`; SearchThreads gives them.");
    }
    let read = ThreadRead {
        thread_id: thread_id.to_string(),
        turn_id: args["turn_id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
        turn_limit: count_arg(args, "turn_limit", DEFAULT_TURN_LIMIT, MAX_TURN_LIMIT),
        include_outputs: args["include_outputs"].as_bool().unwrap_or(false),
    };
    let reading = archive.read(&read).await?;
    Ok(crate::untrusted::wrap(
        "ReadThread",
        &reading_text(&reading, read.turn_id.is_some()),
    ))
}

// ── As text ─────────────────────────────────────────────────────────────

/// What a search that found nothing says: how far it loosened the query,
/// what to try next, and what it left unsearched.
fn nothing_found(search: &ThreadSearch, found: &ThreadHits) -> String {
    let query = &search.query;
    let mut text = match found.tier {
        MatchTier::Exact => format!("No other thread mentions {query:?}."),
        MatchTier::Separators => format!(
            "No other thread has {query:?}, whatever separates its parts; try one distinctive \
             word."
        ),
        MatchTier::Words | MatchTier::Scattered => format!(
            "No other thread has all of these words ({}); try one distinctive word.",
            found.words.join(", ")
        ),
    };
    let unsearched: Vec<&str> = [
        (!search.include_archived).then_some("archived threads (include_archived)"),
        (!search.include_tool_output).then_some("tool output (include_tool_output)"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !unsearched.is_empty() {
        text.push_str(&format!(" Not searched: {}.", unsearched.join(", ")));
    }
    if found.projects_closed {
        text.push_str(
            " Threads in other projects aren't searched, unless the user opens a project to the \
             others in its settings.",
        );
    }
    if found.folders_closed {
        text.push_str(" Nor are threads that could read folders which are closed to this one.");
    }
    text
}

/// A thread on one line: its title, folder and when it was last active.
fn thread_line(thread: &ArchivedThread) -> String {
    let title = thread.title.as_deref().unwrap_or_default();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    #[expect(
        clippy::string_slice,
        reason = "the offset comes from char_indices, so it is a char boundary"
    )]
    let title = match title.char_indices().nth(MAX_TITLE_CHARS) {
        Some((cut, _)) => format!("{}…", &title[..cut]),
        None if title.is_empty() => "(untitled)".to_string(),
        None => title,
    };
    let folder = thread.folder.as_deref().unwrap_or("an unknown folder");
    let day = time::OffsetDateTime::from_unix_timestamp(thread.last_active_unix)
        .map_or_else(|_| "?".to_string(), |at| at.date().to_string());
    let archived = if thread.archived { ", archived" } else { "" };
    format!("\"{title}\" in {folder}, last active {day}{archived}")
}

/// A search's hits: three lines each, a blank line between them. A match
/// looser than the query as written says so first, so the model doesn't
/// take the line under it for a quote of what it asked for.
fn hits_text(search: &ThreadSearch, found: &ThreadHits) -> String {
    let count = found.hits.len();
    let query = &search.query;
    let (threads, mention, have) = if count == 1 {
        ("thread", "mentions", "has")
    } else {
        ("threads", "mention", "have")
    };
    let words = found.words.join(", ");
    let mut text = match found.tier {
        MatchTier::Exact => {
            format!("{count} other {threads} {mention} {query:?}, newest first.")
        }
        MatchTier::Separators => format!(
            "No other thread has the exact text {query:?}. {count} {have} it with other \
             separators between its parts (spaces, \"_\" or \"-\"), newest first."
        ),
        MatchTier::Words => format!(
            "No other thread has the exact text {query:?}. {count} {have} all its words \
             ({words}) in one message, in any order, newest first."
        ),
        MatchTier::Scattered => format!(
            "No other thread has the exact text {query:?}, or all its words in one message. \
             {count} {have} all its words ({words}) in different messages, newest first; each \
             line shown is the first with one of them."
        ),
    };
    text.push_str(" ReadThread with a thread_id and its turn_id reads the conversation there.\n");
    for hit in &found.hits {
        text.push_str(&format!(
            "\nthread_id: {}  turn_id: {}\n{}\n{}: {}\n",
            hit.thread.id,
            hit.turn_id,
            thread_line(&hit.thread),
            hit.speaker.label(),
            hit.snippet,
        ));
    }
    if found.more {
        text.push_str(&format!(
            "\n[More threads match: narrow the query, or raise limit (max {MAX_SEARCH_LIMIT}).]\n"
        ));
    }
    text
}

/// A turn's rows by item, in order: a tool call and its output are one.
fn items_of(turn: &ArchivedTurn) -> Vec<&[ArchivedRow]> {
    turn.rows.chunk_by(|a, b| a.item_id == b.item_id).collect()
}

/// One turn as text: its heading, a note if its first `skipped` items are
/// left out, then each row under who said it, cut at [`MAX_TEXT_CHARS`].
fn turn_text(
    number: usize,
    turn: &ArchivedTurn,
    items: &[&[ArchivedRow]],
    skipped: usize,
) -> String {
    let mut text = format!("--- turn {number} (turn_id {}) ---\n", turn.id);
    if skipped > 0 {
        text.push_str(&format!(
            "[The turn's first {skipped} item{} not shown.]\n",
            if skipped == 1 { " is" } else { "s are" }
        ));
    }
    if items.is_empty() {
        text.push_str("(nothing said)\n");
    }
    for row in items.iter().flat_map(|item| item.iter()) {
        text.push_str(&format!("[{}]\n", row.speaker.label()));
        match row.text.char_indices().nth(MAX_TEXT_CHARS) {
            Some((cut, _)) => {
                #[expect(
                    clippy::string_slice,
                    reason = "the offset comes from char_indices, so it is a char boundary"
                )]
                let rest = row.text[cut..].chars().count();
                #[expect(
                    clippy::string_slice,
                    reason = "the offset comes from char_indices, so it is a char boundary"
                )]
                text.push_str(row.text[..cut].trim_end());
                text.push_str(&format!("\n[cut: {rest} more characters]\n"));
            }
            None => {
                text.push_str(row.text.trim_end());
                text.push('\n');
            }
        }
    }
    text
}

/// A turn within `budget` characters: its last [`MAX_ITEMS_PER_TURN`]
/// items, as Codex's `read_thread` keeps a turn's latest. A turn that
/// `must` be shown gives up more of its first items until it fits; any
/// other is `None` when it doesn't.
fn turn_within(number: usize, turn: &ArchivedTurn, budget: usize, must: bool) -> Option<String> {
    let items = items_of(turn);
    let mut skipped = items.len().saturating_sub(MAX_ITEMS_PER_TURN);
    loop {
        let text = turn_text(number, turn, &items[skipped..], skipped);
        if text.chars().count() <= budget {
            return Some(text);
        }
        if !must {
            return None;
        }
        // One item is at most two cut texts, well within a whole read.
        if skipped + 1 >= items.len() {
            return Some(text);
        }
        skipped += 1;
    }
}

/// A read as text: the thread, the turns that fit in [`MAX_READ_CHARS`],
/// and the turns to read on from. `forward` says the read began at a turn
/// the model named, which is then the one shown whatever its length, with
/// the turns after it while they fit; without one the latest turn is, with
/// the turns before it.
fn reading_text(reading: &ThreadReading, forward: bool) -> String {
    let ThreadReading { thread, turns, .. } = reading;
    let mut text = format!("Thread {} ({})", thread.id, thread_line(thread));
    if turns.is_empty() {
        text.push_str(" has no turns.\n");
        return text;
    }
    // The turns shown: `shown.0..shown.1` of `turns`, grown from the turn
    // that must be shown.
    let count = turns.len();
    let number = |at: usize| reading.first_turn + at;
    let mut blocks = std::collections::VecDeque::new();
    let mut budget = MAX_READ_CHARS;
    let mut shown = if forward { (0, 0) } else { (count, count) };
    while shown.1 - shown.0 < count {
        let at = if forward { shown.1 } else { shown.0 - 1 };
        let Some(block) = turn_within(number(at), &turns[at], budget, blocks.is_empty()) else {
            break;
        };
        budget = budget.saturating_sub(block.chars().count());
        if forward {
            blocks.push_back(block);
            shown.1 += 1;
        } else {
            blocks.push_front(block);
            shown.0 -= 1;
        }
    }

    let (first, last) = (number(shown.0), number(shown.1 - 1));
    let total = reading.total_turns;
    if first == last {
        text.push_str(&format!(": turn {first} of {total}.\n"));
    } else {
        text.push_str(&format!(": turns {first}-{last} of {total}.\n"));
    }
    for block in &blocks {
        text.push('\n');
        text.push_str(block);
    }
    text.push('\n');
    let unshown = count - blocks.len();
    if unshown > 0 {
        text.push_str(&format!(
            "[Stopped at {MAX_READ_CHARS} characters: {unshown} of the {count} turns asked for \
             {} not shown.]\n",
            if unshown == 1 { "is" } else { "are" }
        ));
    }
    let previous = match shown.0 {
        0 => reading.previous_turn_id.as_deref(),
        at => Some(turns[at - 1].id.as_str()),
    };
    let next = match turns.get(shown.1) {
        Some(turn) => Some(turn.id.as_str()),
        None => reading.next_turn_id.as_deref(),
    };
    match (previous, next) {
        (None, None) => text.push_str("These are all of the thread's turns.\n"),
        (previous, next) => {
            if let Some(id) = next {
                text.push_str(&format!("To read on: turn_id {id} (the next turn).\n"));
            }
            if let Some(id) = previous {
                text.push_str(&format!("To read back: turn_id {id} (the turn before).\n"));
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn thread(id: &str) -> ArchivedThread {
        ArchivedThread {
            id: id.to_string(),
            title: Some("Fix the\n parser".to_string()),
            folder: Some("/work/app".to_string()),
            // 2026-11-20 00:00:00 UTC.
            last_active_unix: 1_795_132_800,
            archived: false,
        }
    }

    fn row(speaker: Speaker, item_id: &str, text: &str) -> ArchivedRow {
        ArchivedRow {
            speaker,
            item_id: item_id.to_string(),
            text: text.to_string(),
        }
    }

    /// A turn of `items` messages, each `chars` long.
    fn turn(id: &str, items: usize, chars: usize) -> ArchivedTurn {
        ArchivedTurn {
            id: id.to_string(),
            rows: (1..=items)
                .map(|n| {
                    row(
                        Speaker::Assistant,
                        &format!("{id}-m{n}"),
                        &"x".repeat(chars),
                    )
                })
                .collect(),
        }
    }

    fn reading(turns: Vec<ArchivedTurn>) -> ThreadReading {
        ThreadReading {
            thread: thread("s1"),
            total_turns: turns.len(),
            turns,
            first_turn: 1,
            previous_turn_id: None,
            next_turn_id: None,
        }
    }

    /// An archive that answers with what it was given, and keeps what it
    /// was asked.
    #[derive(Default)]
    struct Canned {
        hits: ThreadHits,
        reading: Option<ThreadReading>,
        searches: Mutex<Vec<ThreadSearch>>,
        reads: Mutex<Vec<ThreadRead>>,
    }

    #[async_trait]
    impl ThreadArchive for Canned {
        async fn search(&self, search: &ThreadSearch) -> Result<ThreadHits> {
            self.searches.lock().unwrap().push(search.clone());
            Ok(self.hits.clone())
        }
        async fn read(&self, read: &ThreadRead) -> Result<ThreadReading> {
            self.reads.lock().unwrap().push(read.clone());
            match &self.reading {
                Some(reading) => Ok(reading.clone()),
                None => bail!("No thread has the id {:?}.", read.thread_id),
            }
        }
    }

    /// The wrapped content of a tool's result, which must be wrapped.
    fn unwrapped(output: &str) -> &str {
        assert!(output.starts_with(crate::untrusted::NOTE), "{output}");
        let (_, rest) = output.split_once(">>>\n").expect("a start marker");
        let (content, _) = rest
            .rsplit_once("\n<<<END_EXTERNAL_CONTENT")
            .expect("an end marker");
        content
    }

    /// A search's arguments reach the archive with the defaults and limits
    /// the tool gives them, and its hits come back as external content: a
    /// line of ids, a line for the thread and the snippet under who said
    /// it.
    #[tokio::test]
    async fn a_search_asks_within_its_limits_and_lists_its_hits() {
        let archive = Canned {
            hits: ThreadHits {
                hits: vec![
                    ThreadHit {
                        thread: thread("s1"),
                        speaker: Speaker::ToolOutput,
                        snippet: "... the okapi test failed".to_string(),
                        turn_id: "t7".to_string(),
                    },
                    ThreadHit {
                        thread: ArchivedThread {
                            title: None,
                            folder: None,
                            archived: true,
                            ..thread("s2")
                        },
                        speaker: Speaker::User,
                        snippet: "find the okapi".to_string(),
                        turn_id: "t1".to_string(),
                    },
                ],
                more: true,
                ..Default::default()
            },
            ..Default::default()
        };
        for (args, limit, archived, tool_output) in [
            (json!({"query": " okapi "}), 20, false, false),
            (json!({"query": "okapi", "limit": 0}), 1, false, false),
            (
                json!({"query": "okapi", "limit": 500, "include_archived": true,
                       "include_tool_output": true}),
                50,
                true,
                true,
            ),
        ] {
            let output = search_threads(Some(&archive), &args).await.unwrap();
            assert_eq!(
                archive.searches.lock().unwrap().pop(),
                Some(ThreadSearch {
                    query: "okapi".to_string(),
                    limit,
                    include_archived: archived,
                    include_tool_output: tool_output,
                }),
                "{args}"
            );
            assert_eq!(
                unwrapped(&output),
                "2 other threads mention \"okapi\", newest first. ReadThread with a \
                 thread_id and its turn_id reads the conversation there.\n\
                 \n\
                 thread_id: s1  turn_id: t7\n\
                 \"Fix the parser\" in /work/app, last active 2026-11-20\n\
                 tool output: ... the okapi test failed\n\
                 \n\
                 thread_id: s2  turn_id: t1\n\
                 \"(untitled)\" in an unknown folder, last active 2026-11-20, archived\n\
                 user: find the okapi\n\
                 \n\
                 [More threads match: narrow the query, or raise limit (max 50).]\n"
            );
        }
    }

    /// Hits that match more loosely than the query as written say so
    /// before the first of them, each tier in its own words, with the
    /// words that were looked for; the exact text's heading is unchanged.
    #[tokio::test]
    async fn a_looser_match_says_how_it_matched() {
        let hit = |id: &str| ThreadHit {
            thread: thread(id),
            speaker: Speaker::User,
            snippet: "the retry helper for the uploader".to_string(),
            turn_id: "t1".to_string(),
        };
        let words = || vec!["retry".to_string(), "uploader".to_string()];
        let read = " ReadThread with a thread_id and its turn_id reads the conversation there.";
        for (tier, words, hits, heading) in [
            (
                MatchTier::Exact,
                Vec::new(),
                1,
                "1 other thread mentions \"retry_uploader\", newest first.",
            ),
            (
                MatchTier::Separators,
                Vec::new(),
                1,
                "No other thread has the exact text \"retry_uploader\". 1 has it with other \
                 separators between its parts (spaces, \"_\" or \"-\"), newest first.",
            ),
            (
                MatchTier::Separators,
                Vec::new(),
                2,
                "No other thread has the exact text \"retry_uploader\". 2 have it with other \
                 separators between its parts (spaces, \"_\" or \"-\"), newest first.",
            ),
            (
                MatchTier::Words,
                words(),
                1,
                "No other thread has the exact text \"retry_uploader\". 1 has all its words \
                 (retry, uploader) in one message, in any order, newest first.",
            ),
            (
                MatchTier::Words,
                words(),
                2,
                "No other thread has the exact text \"retry_uploader\". 2 have all its words \
                 (retry, uploader) in one message, in any order, newest first.",
            ),
            (
                MatchTier::Scattered,
                words(),
                1,
                "No other thread has the exact text \"retry_uploader\", or all its words in \
                 one message. 1 has all its words (retry, uploader) in different messages, \
                 newest first; each line shown is the first with one of them.",
            ),
            (
                MatchTier::Scattered,
                words(),
                2,
                "No other thread has the exact text \"retry_uploader\", or all its words in \
                 one message. 2 have all its words (retry, uploader) in different messages, \
                 newest first; each line shown is the first with one of them.",
            ),
        ] {
            let archive = Canned {
                hits: ThreadHits {
                    hits: ["s1", "s2"][..hits].iter().map(|id| hit(id)).collect(),
                    tier,
                    words,
                    ..Default::default()
                },
                ..Default::default()
            };
            let output = search_threads(Some(&archive), &json!({"query": "retry_uploader"}))
                .await
                .unwrap();
            let content = unwrapped(&output);
            let (first, rest) = content.split_once('\n').unwrap();
            assert_eq!(first, format!("{heading}{read}"), "{tier:?}");
            assert!(
                rest.starts_with(
                    "\nthread_id: s1  turn_id: t1\n\"Fix the parser\" in /work/app, last \
                     active 2026-11-20\nuser: the retry helper for the uploader\n"
                ),
                "{tier:?}: {rest}"
            );
        }
    }

    /// A search that finds nothing says so plainly, with how far it
    /// loosened the query, what to try next and what it left unsearched;
    /// one without a query, or without an archive, is refused in words
    /// that say what to do.
    #[tokio::test]
    async fn a_search_with_nothing_to_show_says_why() {
        let archive = Canned::default();
        for (args, expected) in [
            (
                json!({"query": "okapi"}),
                "No other thread mentions \"okapi\". Not searched: archived threads \
                 (include_archived), tool output (include_tool_output).",
            ),
            (
                json!({"query": "okapi", "include_archived": true}),
                "No other thread mentions \"okapi\". Not searched: tool output \
                 (include_tool_output).",
            ),
            (
                json!({"query": "okapi", "include_archived": true, "include_tool_output": true}),
                "No other thread mentions \"okapi\".",
            ),
        ] {
            let output = search_threads(Some(&archive), &args).await.unwrap();
            assert_eq!(output, expected, "{args}");
        }
        // A query the search loosened says what it came to, in one
        // sentence, before the same note.
        let words = vec!["retry".to_string(), "helper".to_string()];
        for (query, tier, words, expected) in [
            (
                "plan B",
                MatchTier::Separators,
                Vec::new(),
                "No other thread has \"plan B\", whatever separates its parts; try one \
                 distinctive word. Not searched: archived threads (include_archived), tool \
                 output (include_tool_output).",
            ),
            (
                "retry_helper",
                MatchTier::Scattered,
                words.clone(),
                "No other thread has all of these words (retry, helper); try one distinctive \
                 word. Not searched: archived threads (include_archived), tool output \
                 (include_tool_output).",
            ),
            (
                "retry_helper",
                MatchTier::Words,
                words,
                "No other thread has all of these words (retry, helper); try one distinctive \
                 word. Not searched: archived threads (include_archived), tool output \
                 (include_tool_output).",
            ),
        ] {
            let loosened = Canned {
                hits: ThreadHits {
                    tier,
                    words,
                    ..Default::default()
                },
                ..Default::default()
            };
            let output = search_threads(Some(&loosened), &json!({"query": query}))
                .await
                .unwrap();
            assert_eq!(output, expected, "{query}");
        }
        for args in [json!({}), json!({"query": "  "}), json!({"query": 7})] {
            let refused = search_threads(Some(&archive), &args).await.unwrap_err();
            assert_eq!(
                refused.to_string(),
                "SearchThreads needs a `query`: the text to find.",
                "{args}"
            );
        }
        assert!(archive.searches.lock().unwrap().len() == 3);
        let refused = search_threads(None, &json!({"query": "okapi"}))
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "SearchThreads works only in a top-level thread; other threads can't be reached \
             from here."
        );
    }

    /// A read's arguments reach the archive within the tool's limits, and
    /// the turn comes back as external content: the thread, then each row
    /// under who said it, then where to read on. A refusal by the archive
    /// is the tool's error, as it was worded.
    #[tokio::test]
    async fn a_read_asks_within_its_limits_and_labels_each_row() {
        let archive = Canned {
            reading: Some(ThreadReading {
                thread: thread("s1"),
                turns: vec![ArchivedTurn {
                    id: "t2".to_string(),
                    rows: vec![
                        row(Speaker::User, "u1", "run the tests"),
                        row(Speaker::ToolCall, "c1", "Bash\ncommand\tcargo test"),
                        row(Speaker::ToolOutput, "c1", "1 failed\n"),
                        row(Speaker::Assistant, "m1", "The okapi test failed."),
                    ],
                }],
                first_turn: 2,
                total_turns: 3,
                previous_turn_id: Some("t1".to_string()),
                next_turn_id: Some("t3".to_string()),
            }),
            ..Default::default()
        };
        for (args, turn_id, turn_limit, outputs) in [
            (json!({"thread_id": " s1 "}), None, 1, false),
            // As a call in an older thread's history names it.
            (json!({"session_id": "s1"}), None, 1, false),
            (
                json!({"thread_id": "s1", "turn_id": "t2", "turn_limit": 99,
                       "include_outputs": true}),
                Some("t2"),
                10,
                true,
            ),
            (
                json!({"thread_id": "s1", "turn_id": "", "turn_limit": 0}),
                None,
                1,
                false,
            ),
        ] {
            let output = read_thread(Some(&archive), &args).await.unwrap();
            assert_eq!(
                archive.reads.lock().unwrap().pop(),
                Some(ThreadRead {
                    thread_id: "s1".to_string(),
                    turn_id: turn_id.map(str::to_string),
                    turn_limit,
                    include_outputs: outputs,
                }),
                "{args}"
            );
            assert_eq!(
                unwrapped(&output),
                "Thread s1 (\"Fix the parser\" in /work/app, last active 2026-11-20): \
                 turn 2 of 3.\n\
                 \n\
                 --- turn 2 (turn_id t2) ---\n\
                 [user]\n\
                 run the tests\n\
                 [tool call]\n\
                 Bash\n\
                 command\tcargo test\n\
                 [tool output]\n\
                 1 failed\n\
                 [assistant]\n\
                 The okapi test failed.\n\
                 \n\
                 To read on: turn_id t3 (the next turn).\n\
                 To read back: turn_id t1 (the turn before).\n"
            );
        }

        let nothing = Canned::default();
        let refused = read_thread(Some(&nothing), &json!({"thread_id": "nope"}))
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), "No thread has the id \"nope\".");
        let refused = read_thread(Some(&nothing), &json!({})).await.unwrap_err();
        assert_eq!(
            refused.to_string(),
            "ReadThread needs a `thread_id`; SearchThreads gives them."
        );
        let refused = read_thread(None, &json!({"thread_id": "s1"}))
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("ReadThread works only in a top-level thread"),
            "{refused}"
        );
    }

    /// A text longer than 2,000 characters is cut there, counted in
    /// characters, and says how much is left out.
    #[test]
    fn a_long_text_is_cut_and_says_how_much_is_left() {
        let long = ArchivedTurn {
            id: "t1".to_string(),
            rows: vec![
                row(Speaker::User, "u1", &"é".repeat(MAX_TEXT_CHARS)),
                row(Speaker::Assistant, "m1", &"界".repeat(MAX_TEXT_CHARS + 345)),
            ],
        };
        assert_eq!(
            reading_text(&reading(vec![long]), true),
            format!(
                "Thread s1 (\"Fix the parser\" in /work/app, last active 2026-11-20): \
                 turn 1 of 1.\n\
                 \n\
                 --- turn 1 (turn_id t1) ---\n\
                 [user]\n\
                 {}\n\
                 [assistant]\n\
                 {}\n\
                 [cut: 345 more characters]\n\
                 \n\
                 These are all of the thread's turns.\n",
                "é".repeat(MAX_TEXT_CHARS),
                "界".repeat(MAX_TEXT_CHARS),
            )
        );
    }

    /// A turn shows its last 20 items, a tool call and its output being
    /// one, and says how many came before them.
    #[test]
    fn a_turn_shows_its_last_twenty_items() {
        let mut rows = vec![row(Speaker::User, "u1", "go")];
        for n in 1..=25 {
            let id = format!("c{n}");
            rows.push(row(Speaker::ToolCall, &id, &format!("call {n}")));
            rows.push(row(Speaker::ToolOutput, &id, &format!("output {n}")));
        }
        let text = reading_text(
            &reading(vec![ArchivedTurn {
                id: "t1".to_string(),
                rows,
            }]),
            true,
        );
        // 26 items: the prompt and five calls are left out.
        assert!(
            text.contains(
                "--- turn 1 (turn_id t1) ---\n\
                 [The turn's first 6 items are not shown.]\n\
                 [tool call]\ncall 6\n[tool output]\noutput 6\n"
            ),
            "{text}"
        );
        assert!(!text.contains("call 5\n"), "{text}");
        assert!(text.contains("[tool output]\noutput 25\n"), "{text}");
        assert_eq!(text.matches("[tool call]").count(), MAX_ITEMS_PER_TURN);
    }

    /// The turns of a read fit in 20,000 characters. A read from a turn
    /// shows it and the turns after it that fit whole; a read of the
    /// latest turns shows the last and the turns before it that fit. Either
    /// says how many it left out and names the turns on each side.
    #[test]
    fn a_read_stops_at_its_size_and_says_where_to_read_on() {
        // Three turns of about 8,000 characters each.
        let turns = || {
            vec![
                turn("t4", 4, 2_000),
                turn("t5", 4, 2_000),
                turn("t6", 4, 2_000),
            ]
        };
        let window = ThreadReading {
            first_turn: 4,
            total_turns: 9,
            previous_turn_id: Some("t3".to_string()),
            next_turn_id: Some("t7".to_string()),
            ..reading(turns())
        };

        let forward = reading_text(&window, true);
        assert!(forward.contains("): turns 4-5 of 9.\n"), "{forward}");
        assert!(!forward.contains("turn_id t6) ---"), "{forward}");
        assert!(
            forward.ends_with(
                "[Stopped at 20000 characters: 1 of the 3 turns asked for is not shown.]\n\
                 To read on: turn_id t6 (the next turn).\n\
                 To read back: turn_id t3 (the turn before).\n"
            ),
            "{forward}"
        );

        let latest = reading_text(&window, false);
        assert!(latest.contains("): turns 5-6 of 9.\n"), "{latest}");
        assert!(!latest.contains("turn_id t4) ---"), "{latest}");
        assert!(
            latest.ends_with(
                "[Stopped at 20000 characters: 1 of the 3 turns asked for is not shown.]\n\
                 To read on: turn_id t7 (the next turn).\n\
                 To read back: turn_id t4 (the turn before).\n"
            ),
            "{latest}"
        );
        for text in [&forward, &latest] {
            let turns_chars = text
                .split("\n--- turn")
                .skip(1)
                .map(str::len)
                .sum::<usize>();
            assert!(turns_chars <= MAX_READ_CHARS, "{turns_chars}");
        }
    }

    /// One turn longer than a whole read is still shown: its latest items,
    /// as many as fit, with a note of how many were left out.
    #[test]
    fn a_turn_longer_than_a_read_keeps_its_latest_items() {
        let text = reading_text(&reading(vec![turn("t1", 15, 2_000)]), true);
        // Each item is its label, 2,000 characters and a line break.
        assert!(
            text.contains("[The turn's first 6 items are not shown.]\n"),
            "{text}"
        );
        assert_eq!(text.matches("[assistant]").count(), 9);
        assert!(text.contains("): turn 1 of 1.\n"), "{text}");
        assert!(
            text.ends_with("These are all of the thread's turns.\n"),
            "{text}"
        );
    }

    /// A thread without turns, and a turn in which nothing was said, read
    /// as that.
    #[test]
    fn empty_threads_and_turns_say_so() {
        assert_eq!(
            reading_text(&reading(Vec::new()), false),
            "Thread s1 (\"Fix the parser\" in /work/app, last active 2026-11-20) has no \
             turns.\n"
        );
        let text = reading_text(&reading(vec![turn("t1", 0, 0)]), false);
        assert!(
            text.contains("--- turn 1 (turn_id t1) ---\n(nothing said)\n"),
            "{text}"
        );
    }

    #[test]
    fn a_long_title_is_cut_on_one_line() {
        let long = ArchivedThread {
            title: Some("é".repeat(200)),
            ..thread("s1")
        };
        assert_eq!(
            thread_line(&long),
            format!(
                "\"{}…\" in /work/app, last active 2026-11-20",
                "é".repeat(MAX_TITLE_CHARS)
            )
        );
    }
}
