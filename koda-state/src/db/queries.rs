//! `ThreadStore` trait implementation for `Database`.
//!
//! All SQL queries that fulfill the `ThreadStore` contract live here,
//! along with message sanitisation helpers that run on every `load_context`
//! call: orphan tool-result pruning, null-content cleanup, and whitespace-only
//! message removal.

use crate::busy_retry::{PoolWriteExt as _, WriteQueryExt as _};
use anyhow::Result;
use std::path::Path;

use super::{Database, MessageRow, ThreadEventRow, ThreadInfoRow};
use crate::thread_store::{Message, Role, ThreadEvent, ThreadInfo, ThreadStore, ThreadUsage};

// ── Private helpers ─────────────────────────────────────────────────────────

/// Remove tool results whose call isn't in the history (#428), as Codex's
/// `remove_orphan_outputs` does: a compaction that archived the call, or a
/// repeated id. Providers refuse a result with no call.
///
/// A call with no result stays, with the reply that made it and the results
/// of its other calls: the call may have run (an edit, a command) before
/// its turn was dropped or its host stopped, and the model has to know.
/// The request gives it `aborted` as its result, as Codex's
/// `ensure_call_outputs_present` does (`koda_core::inference_helpers`).
/// Dropping the reply instead hid what ran.
pub(crate) fn prune_orphan_tool_results(messages: &mut Vec<Message>) {
    let mut call_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for msg in messages.iter().filter(|m| m.role == Role::Assistant) {
        if let Some(ref tc_json) = msg.tool_calls
            && let Ok(calls) = serde_json::from_str::<Vec<serde_json::Value>>(tc_json)
        {
            call_ids.extend(
                calls
                    .iter()
                    .filter_map(|call| call.get("id").and_then(|v| v.as_str()))
                    .map(str::to_string),
            );
        }
    }
    messages.retain(|msg| {
        msg.role != Role::Tool
            || msg
                .tool_call_id
                .as_ref()
                .is_none_or(|id| call_ids.contains(id))
    });
}

/// One sanitization pass that removed rows from the model's view.
#[derive(Debug, PartialEq)]
pub(crate) struct HistoryEdit {
    /// The pass, named after its function.
    pub pass: &'static str,
    /// Removed row ids, oldest first.
    pub ids: Vec<i64>,
    /// How many removed rows were tool results.
    pub tool_rows: usize,
    /// Characters of text the model no longer sees.
    pub chars: usize,
}

impl HistoryEdit {
    /// The rows stay in the database, so without this line a pass that hides
    /// text from the model leaves no trace: repeated call ids once hid every
    /// tool result but the newest for whole runs (#1454).
    fn log(&self, thread_id: &str) {
        let Self {
            pass,
            ids,
            tool_rows,
            chars,
        } = self;
        let rows = ids.len();
        if *chars > 0 {
            tracing::warn!(
                thread_id,
                pass,
                rows,
                tool_rows,
                chars,
                ?ids,
                "history edited"
            );
        } else {
            tracing::info!(
                thread_id,
                pass,
                rows,
                tool_rows,
                chars,
                ?ids,
                "history edited"
            );
        }
    }
}

/// A sanitization pass and the name it reports under.
type SanitizePass = (&'static str, fn(&mut Vec<Message>));

/// Run every sanitization pass in order, each on the output of the previous,
/// and report what each one removed.
pub(crate) fn sanitize_history(messages: &mut Vec<Message>) -> Vec<HistoryEdit> {
    let passes: [SanitizePass; 5] = [
        ("prune_legacy_compaction_hint", prune_legacy_compaction_hint), // (#1444)
        ("prune_orphan_tool_results", prune_orphan_tool_results),       // (#428)
        ("prune_null_content_messages", prune_null_content_messages),   // (#594)
        (
            "prune_whitespace_only_messages",
            prune_whitespace_only_messages,
        ), // (#594)
        (
            "dedupe_tool_results_by_call_id",
            dedupe_tool_results_by_call_id,
        ), // (#1159)
    ];
    let mut edits = Vec::new();
    for (pass, run) in passes {
        let before: Vec<(i64, bool, usize)> = messages
            .iter()
            .map(|m| {
                let chars = m.content.as_deref().map_or(0, |c| c.trim().len());
                (m.id, m.role == Role::Tool, chars)
            })
            .collect();
        run(messages);
        if messages.len() == before.len() {
            continue;
        }
        let kept: std::collections::HashSet<i64> = messages.iter().map(|m| m.id).collect();
        let removed = before.iter().filter(|(id, ..)| !kept.contains(id));
        edits.push(HistoryEdit {
            pass,
            ids: removed.clone().map(|(id, ..)| *id).collect(),
            tool_rows: removed.clone().filter(|(_, tool, _)| *tool).count(),
            chars: removed.map(|(.., chars)| chars).sum(),
        });
    }
    edits
}

/// Which rows a compaction leaves in place.
enum KeepRows {
    /// The newest N rows.
    Last(usize),
    /// Every row from this id on, except earlier summaries: the new summary
    /// was written from them, whatever their ids.
    From(i64),
}

impl Database {
    /// Archive the rows `keep` leaves out and store `summary` in their place.
    async fn archive_into_summary(
        &self,
        thread_id: &str,
        summary: &str,
        keep: KeepRows,
        usage: Option<&crate::thread_store::MessageUsage>,
    ) -> Result<usize> {
        // `BEGIN IMMEDIATE`, not the default deferred `BEGIN`: this
        // transaction reads first and writes later. In WAL mode a
        // deferred read that is upgraded to a write after another
        // connection committed fails at once with SQLITE_BUSY
        // ("database is locked"); `busy_timeout` does not apply to
        // that upgrade. Taking the write lock up front makes the
        // wait honour the timeout, so concurrent event inserts
        // (`PersistingSink`) and sub-agent writes queue behind it.
        let mut tx = self.pool.begin_immediate().await?;

        // Get active (non-compacted) message IDs ordered oldest→newest
        let all_ids: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, role FROM messages WHERE session_id = ? AND compacted_at IS NULL ORDER BY id ASC",
        )
        .bind(thread_id)
        .fetch_all(&mut *tx)
        .await?;

        let total = all_ids.len();
        if total == 0 {
            tx.commit().await?;
            return Ok(0);
        }

        // Determine which messages to archive (everything except the tail)
        let ids_to_archive: Vec<i64> = all_ids
            .iter()
            .enumerate()
            .filter(|(index, (id, role))| match keep {
                KeepRows::Last(count) => *index < total.saturating_sub(count),
                KeepRows::From(keep_from) => *id < keep_from || role == "system",
            })
            .map(|(_, (id, _))| *id)
            .collect();
        let archived_count = ids_to_archive.len();

        if archived_count == 0 {
            tx.commit().await?;
            return Ok(0);
        }

        // Mark old messages as compacted (non-destructive — history preserved in DB)
        for chunk in ids_to_archive.chunks(500) {
            let placeholders: String = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!(
                "UPDATE messages SET compacted_at = datetime('now') \
                 WHERE session_id = ? AND id IN ({placeholders})"
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(thread_id);
            for id in chunk {
                query = query.bind(id);
            }
            query.execute(&mut *tx).await?;
        }

        // Insert the summary as a system message
        sqlx::query(
            "INSERT INTO messages (session_id, role, content, tool_calls, tool_call_id,
                 prompt_tokens, completion_tokens, cache_read_tokens, cache_creation_tokens,
                 thinking_tokens)
             VALUES (?, 'system', ?, NULL, NULL, ?, ?, ?, ?, ?)",
        )
        .bind(thread_id)
        .bind(summary)
        .bind(usage.map(|u| u.prompt_tokens))
        .bind(usage.map(|u| u.completion_tokens))
        .bind(usage.map(|u| u.cache_read_tokens))
        .bind(usage.map(|u| u.cache_creation_tokens))
        .bind(usage.map(|u| u.thinking_tokens))
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        // (#1166) Bump the global compaction generation: any cached
        // context entry whose snapshot predates this bump must do a
        // full reload on next `load_context`. Compaction is the only
        // mutation that retroactively changes the row set
        // (sets `compacted_at` on existing rows), so this is the only
        // path that needs to invalidate cached merges.
        //
        // We bump after `commit` (not before) so that any concurrent
        // `load_context` call still sees the pre-compaction state
        // consistently — either it caches with the old gen and gets
        // invalidated next call, or it caches with the new gen and
        // re-fetches the post-compaction set. Idempotent either way.
        self.compaction_gen
            .fetch_add(1, std::sync::atomic::Ordering::Release);

        Ok(archived_count)
    }
}

/// The continuation hint compaction stored as an assistant row before #1444.
const LEGACY_COMPACTION_HINT: &str = "Your context was compacted. The previous message contains \
    a summary of our earlier conversation. Do not mention the summary or that compaction \
    occurred. Continue the conversation naturally based on the summarized context.";

/// Drop the old hint row from threads compacted before #1444. The model never
/// said it, and the summary now carries its own hint.
pub(crate) fn prune_legacy_compaction_hint(messages: &mut Vec<Message>) {
    messages.retain(|msg| {
        msg.role != Role::Assistant
            || msg.tool_calls.is_some()
            || msg.content.as_deref() != Some(LEGACY_COMPACTION_HINT)
    });
}

/// Drop assistant messages that have neither text content nor tool calls.
///
/// These are "ghost" messages: the stream was interrupted (network drop or
/// Ctrl+C) before the model produced any output — only thinking deltas
/// arrived, which are never persisted. Sending such a message to the
/// provider on resume triggers `invalid_request_error` (all-null content).
///
/// Note: this situation should no longer arise after the `NetworkError`
/// detection fix in #594, but the prune pass acts as a safety net for
/// any messages that slipped through before the fix was deployed.
pub(crate) fn prune_null_content_messages(messages: &mut Vec<Message>) {
    messages.retain(|msg| {
        if msg.role != Role::Assistant {
            return true; // keep non-assistant messages unchanged
        }
        let has_content = msg.content.as_deref().is_some_and(|c| !c.trim().is_empty());
        let has_tool_calls = msg.tool_calls.is_some();
        has_content || has_tool_calls
    });
}

/// Drop assistant messages whose text content is entirely whitespace.
///
/// These appear when the connection is lost just after the model emits a
/// `\n\n` prefix (common before a `<think>` block). The resulting message
/// is harmless but adds noise to the conversation and can confuse the model
/// into thinking it already replied to the previous user turn.
pub(crate) fn prune_whitespace_only_messages(messages: &mut Vec<Message>) {
    messages.retain(|msg| {
        if msg.role != Role::Assistant {
            return true;
        }
        // Keep if there are tool calls regardless of content.
        if msg.tool_calls.is_some() {
            return true;
        }
        // Drop if content is present but whitespace-only.
        !matches!(msg.content.as_deref(), Some(c) if c.trim().is_empty())
    });
}

/// Dedupe `Role::Tool` rows that share a `tool_call_id`, keeping only the
/// **latest** (highest `id` — our `created_at` proxy since both are
/// monotonic per thread) for each id.
///
/// # Why
///
/// (#1159) Background sub-agents now emit a `Role::Tool` row at completion
/// keyed on the parent `InvokeAgent`'s `tool_call_id`. The original
/// dispatch-turn write (the synchronous "Background agent X started
/// (agent:N)..." stub returned by `InvokeAgent`) is *also* a `Role::Tool`
/// row with the same `tool_call_id`. Sending both to a provider violates
/// the `tool_use_id` ↔ `tool_result_id` 1:1 invariant that Anthropic
/// enforces (and that OpenAI/Gemini handle via last-write-wins anyway).
///
/// This pass is a logical "update via append" — we keep every row in the
/// DB for transcript fidelity (debug bundles, `/copy`, etc. see the full
/// history via `load_all_messages`) but the model only sees the latest
/// status per call when its context is loaded for the next turn.
///
/// # Algorithm
///
/// O(n) two-pass. Pass 1 collects the max `id` per `tool_call_id` for
/// `Role::Tool` rows. Pass 2 retains a `Role::Tool` row only if it is the
/// max-id row for its id (or has no `tool_call_id`, which is impossible
/// for valid Tool rows but defended against). Non-Tool rows are untouched.
pub(crate) fn dedupe_tool_results_by_call_id(messages: &mut Vec<Message>) {
    if messages.is_empty() {
        return;
    }

    // Pass 1: max id per tool_call_id, restricted to Role::Tool rows.
    let mut latest_id_for: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    for msg in messages.iter() {
        if msg.role == Role::Tool
            && let Some(call_id) = msg.tool_call_id.as_deref()
        {
            latest_id_for
                .entry(call_id.to_string())
                .and_modify(|cur| {
                    if msg.id > *cur {
                        *cur = msg.id;
                    }
                })
                .or_insert(msg.id);
        }
    }

    // Early-out: every Role::Tool row was already unique-by-call_id.
    if latest_id_for.is_empty() {
        return;
    }

    // Pass 2: retain non-Tool rows + the latest Tool row per call_id.
    messages.retain(|msg| {
        if msg.role != Role::Tool {
            return true;
        }
        let Some(call_id) = msg.tool_call_id.as_deref() else {
            // Defensive: a Tool row with no tool_call_id is malformed but
            // we don't drop it here, and `prune_orphan_tool_results`
            // keeps it too.
            return true;
        };
        latest_id_for
            .get(call_id)
            .is_none_or(|&max_id| msg.id == max_id)
    });
}

/// The start of a prompt, as a thread's preview.
fn preview_of(text: &str) -> String {
    text.chars()
        .take(crate::thread_store::PREVIEW_CHARS)
        .collect()
}

impl Database {
    /// `text`, a prompt's, is the preview of thread `thread_id` if it has none
    /// yet: it began with only a picture.
    pub async fn preview_if_none(&self, thread_id: &str, text: &str) -> Result<()> {
        sqlx::query("UPDATE sessions SET preview = ? WHERE id = ? AND COALESCE(preview, '') = ''")
            .bind(preview_of(text))
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    /// Archive thread `thread_id` and its descendants, or bring them
    /// back, in one transaction: the ids it changed, `thread_id` first,
    /// then the descendants, the deepest first. Nothing when `thread_id`
    /// already is as asked, or names no thread; a descendant that already
    /// is stays as it was.
    async fn set_archived(&self, thread_id: &str, archived: bool) -> Result<Vec<String>> {
        let mut tx = self.pool.begin_immediate().await?;
        // The thread and the sub-agents' threads under it, each with how
        // far down it is. `UNION` and a depth limit, so rows that name each
        // other as parent (which nothing writes) can't loop for ever.
        let subtree: Vec<(String, i64, bool)> = sqlx::query_as(
            "WITH RECURSIVE subtree(id, depth) AS (
               SELECT id, 0 FROM sessions WHERE id = ?
               UNION
               SELECT s.id, t.depth + 1 FROM sessions s
                 JOIN subtree t ON s.parent_session_id = t.id
                WHERE t.depth < 64
             )
             SELECT t.id, MIN(t.depth) AS level, s.archived_at IS NOT NULL
               FROM subtree t JOIN sessions s ON s.id = t.id
              GROUP BY t.id
              ORDER BY (t.id = ?) DESC, level DESC, s.rowid",
        )
        .bind(thread_id)
        .bind(thread_id)
        .fetch_all(&mut *tx)
        .await?;
        let root_changes = subtree
            .first()
            .is_some_and(|(id, _, is)| id == thread_id && *is != archived);
        if !root_changes {
            return Ok(Vec::new());
        }
        let set = if archived {
            "UPDATE sessions SET archived_at = datetime('now') WHERE id = ?"
        } else {
            "UPDATE sessions SET archived_at = NULL WHERE id = ?"
        };
        let mut changed = Vec::new();
        for (id, _, is) in subtree {
            if is == archived {
                continue;
            }
            sqlx::query(set).bind(&id).execute(&mut *tx).await?;
            changed.push(id);
        }
        tx.commit().await?;
        Ok(changed)
    }
}

// ── Listing and searching threads ──────────────────────────────────────────────────

/// A thread's summary: [`ThreadInfoRow`]'s columns, before a filter, all
/// from the thread's own row, so listing reads no messages. A macro, so
/// queries are built with `concat!` and stay static SQL.
macro_rules! thread_info_select {
    () => {
        "SELECT s.id, s.agent_name, s.created_at,
        s.title, s.mode,
        CAST(strftime('%s', s.created_at) AS INTEGER) as created_unix,
        CAST(strftime('%s', COALESCE(s.last_accessed_at, s.created_at)) AS INTEGER)
            as updated_unix,
        s.preview,
        s.project_root, s.provider, s.base_url, s.model,
        s.source, s.originator, s.forked_from_id, s.parent_session_id, s.ephemeral,
        CAST(strftime('%s', s.archived_at) AS INTEGER) as archived_unix,
        s.project_id, s.summary, s.summary_needs_user, s.folder_rules,
        s.rowid as sequence
     FROM sessions s"
    };
}

impl Database {
    /// One page of threads for `query`, in its order, narrowed to those
    /// whose stored text matches every one of `texts`, `within` one item
    /// or anywhere in the thread.
    async fn threads_page(
        &self,
        query: &crate::thread_store::ThreadListQuery,
        texts: &[StoredTextPatterns],
        within: crate::thread_store::TermsWithin,
    ) -> Result<Vec<ThreadInfo>> {
        use crate::thread_store::TermsWithin;
        // The sort time as whole seconds, with the order threads were made
        // in for those of one second: what a cursor names.
        let at = if query.by_updated {
            "CAST(strftime('%s', COALESCE(s.last_accessed_at, s.created_at)) AS INTEGER)"
        } else {
            "CAST(strftime('%s', s.created_at) AS INTEGER)"
        };
        let mut sql = sqlx::QueryBuilder::<sqlx::Sqlite>::new(thread_info_select!());
        sql.push(" WHERE s.ephemeral = 0");
        sql.push(if query.archived {
            " AND s.archived_at IS NOT NULL"
        } else {
            " AND s.archived_at IS NULL"
        });
        if let Some(roots) = &query.project_roots {
            sql.push(" AND (s.project_root IS NULL OR s.project_root IN (");
            let mut list = sql.separated(", ");
            for root in roots {
                list.push_bind(root.clone());
            }
            sql.push("))");
        }
        if let Some(sources) = &query.sources {
            sql.push(" AND (");
            if query.unknown_source {
                sql.push("s.source IS NULL OR ");
            }
            sql.push("s.source IN (");
            let mut list = sql.separated(", ");
            for source in sources {
                list.push_bind(source.clone());
            }
            sql.push("))");
        }
        if let Some(parent) = &query.parent_thread_id {
            sql.push(" AND s.parent_session_id = ");
            sql.push_bind(parent.clone());
        }
        if let Some(project) = &query.project_id {
            sql.push(" AND s.project_id IS ");
            sql.push_bind(project.clone());
        }
        if let Some(providers) = &query.providers {
            sql.push(" AND s.provider IN (");
            let mut list = sql.separated(", ");
            for provider in providers {
                list.push_bind(provider.clone());
            }
            sql.push(")");
        }
        if let Some(term) = &query.search_term {
            let pattern = like_contains(term);
            sql.push(" AND (s.title LIKE ");
            sql.push_bind(pattern.clone());
            sql.push(" ESCAPE '\\' OR s.preview LIKE ");
            sql.push_bind(pattern);
            sql.push(" ESCAPE '\\')");
        }
        // A thread with turn records is read from them; one without,
        // from its messages, where the system prompt is no part of the
        // conversation.
        const NO_RECORDS: &str = "NOT EXISTS (SELECT 1 FROM turn_records t \
             WHERE t.session_id = s.id AND t.kind IN ('turn', 'item'))";
        const AN_ITEM: &str = "EXISTS (SELECT 1 FROM turn_records t \
             WHERE t.session_id = s.id AND t.kind = 'item'";
        let in_the_item = |sql: &mut sqlx::QueryBuilder<sqlx::Sqlite>,
                           text: &StoredTextPatterns| {
            sql.push(" AND t.payload LIKE ");
            sql.push_bind(text.records.clone());
            sql.push(" ESCAPE '\\'");
        };
        let in_a_message = |sql: &mut sqlx::QueryBuilder<sqlx::Sqlite>,
                            text: &StoredTextPatterns| {
            sql.push(
                "EXISTS (SELECT 1 FROM messages m \
                   WHERE m.session_id = s.id AND m.role != 'system' AND (m.content LIKE ",
            );
            sql.push_bind(text.messages.clone());
            sql.push(" ESCAPE '\\' OR ");
            match &text.tool_calls {
                // Some providers write `/` as `\/`.
                Some(pattern) => {
                    sql.push("REPLACE(m.tool_calls, '\\\\/', '/') LIKE ");
                    sql.push_bind(pattern.clone());
                    sql.push(" ESCAPE '\\'");
                }
                None => {
                    sql.push("m.tool_calls IS NOT NULL");
                }
            }
            sql.push("))");
        };
        match within {
            TermsWithin::Thread => {
                for text in texts {
                    sql.push(format!(" AND ({AN_ITEM}"));
                    in_the_item(&mut sql, text);
                    sql.push(format!(") OR ({NO_RECORDS} AND "));
                    in_a_message(&mut sql, text);
                    sql.push("))");
                }
            }
            TermsWithin::OneItem if !texts.is_empty() => {
                sql.push(format!(" AND ({AN_ITEM}"));
                for text in texts {
                    in_the_item(&mut sql, text);
                }
                sql.push(format!(") OR ({NO_RECORDS}"));
                for text in texts {
                    sql.push(" AND ");
                    in_a_message(&mut sql, text);
                }
                sql.push("))");
            }
            TermsWithin::OneItem => {}
        }
        let (before, order) = if query.ascending {
            (">", "ASC")
        } else {
            ("<", "DESC")
        };
        if let Some((time, sequence)) = query.after {
            sql.push(format!(" AND ({at}, s.rowid) {before} ("));
            sql.push_bind(time);
            sql.push(", ");
            sql.push_bind(sequence);
            sql.push(")");
        }
        sql.push(format!(" ORDER BY {at} {order}, s.rowid {order} LIMIT "));
        sql.push_bind(query.limit);
        let rows: Vec<ThreadInfoRow> = sql.build_query_as().fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }
}

/// `term` as a `LIKE` pattern that finds it anywhere in a text, for
/// `ESCAPE '\'`.
fn like_contains(term: &str) -> String {
    let mut pattern = String::with_capacity(term.len() + 2);
    pattern.push('%');
    for c in term.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

/// What [`ThreadStore::search_candidates_page`] looks for, as `LIKE`
/// patterns.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StoredTextPatterns {
    /// In an item's record, which is JSON that Koda wrote: the term as a
    /// JSON string holds it, as Codex looks for the escaped term in a
    /// rollout's lines.
    records: String,
    /// In a message's text, stored as it is.
    messages: String,
    /// In a message's tool calls; `None` when any thread with a tool call
    /// may hold the term.
    tool_calls: Option<String>,
}

/// The patterns that find every stored text `term` occurs in, compared with
/// [`search_fold`](crate::thread_store::search_fold); `None` when `LIKE`
/// can't promise that, and the caller is to read every thread.
///
/// `LIKE` ignores case for ASCII letters only, so a letter outside ASCII
/// that has another case rules it out. So does a control character: a line
/// break or a tab may stand between two stored texts in what the caller
/// reads, where no stored text has it.
///
/// A thread from before turn records keeps its tool calls as the provider
/// sent them, the arguments as the model's own JSON text, which may escape
/// a character Koda wouldn't (`\u00e9`, Go's `\u003c`) or write a number
/// another way (`1e3`). There the term is looked for only when no JSON
/// writer escapes any of its characters (ASCII letters, digits, spaces and
/// `-_.:/`, with `\/` read as `/`) and it isn't all digits and number
/// signs.
pub(super) fn stored_text_patterns(term: &str) -> Option<StoredTextPatterns> {
    use crate::thread_store::search_fold;
    let like_agrees = |c: char| {
        !c.is_control()
            && (c.is_ascii() || !(c.is_lowercase() || c.is_uppercase() || search_fold(c) != c))
    };
    if !term.chars().all(like_agrees) {
        return None;
    }
    let json = serde_json::to_string(term).ok()?;
    #[expect(
        clippy::string_slice,
        reason = "serde_json always quotes a string with one ASCII '\"' at each end, so both offsets are char boundaries"
    )]
    let escaped = &json[1..json.len() - 1];
    let as_written =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | ':' | '/');
    let in_a_number = |c: char| matches!(c, '0'..='9' | '.' | '-' | '+' | 'e' | 'E');
    let plain = term.chars().all(as_written) && !term.chars().all(in_a_number);
    Some(StoredTextPatterns {
        records: like_contains(escaped),
        messages: like_contains(term),
        tool_calls: plain.then(|| like_contains(term)),
    })
}

impl Database {
    /// Keep `rules` as the folders that were closed to thread `thread_id` in all
    /// its turns ([`crate::thread_store::ThreadInfo::folder_rules`]); `None` when
    /// that isn't known.
    pub async fn set_folder_rules(&self, thread_id: &str, rules: Option<&str>) -> Result<()> {
        sqlx::query("UPDATE sessions SET folder_rules = ? WHERE id = ?")
            .bind(rules)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    /// Keep `line` as thread `thread_id` in one line, or none.
    pub async fn set_thread_summary(
        &self,
        thread_id: &str,
        line: Option<crate::thread_store::ThreadLine>,
    ) -> Result<()> {
        let needs_user = line.as_ref().is_some_and(|line| line.needs_user);
        sqlx::query("UPDATE sessions SET summary = ?, summary_needs_user = ? WHERE id = ?")
            .bind(line.map(|line| line.text))
            .bind(needs_user)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }
}

// ── ThreadStore trait ──────────────────────────────────────────────────────────────

#[async_trait::async_trait]
impl ThreadStore for Database {
    /// Create a new thread, returning the generated thread ID.
    async fn create_thread_from(
        &self,
        agent_name: &str,
        project_root: &Path,
        origin: &crate::thread_store::ThreadOrigin,
    ) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let root = project_root.to_string_lossy().to_string();
        sqlx::query(
            "INSERT INTO sessions \
               (id, agent_name, project_root, last_accessed_at, \
                source, originator, koda_version, parent_session_id, ephemeral, project_id) \
             VALUES (?, ?, ?, datetime('now'), ?, ?, ?, ?, ?, \
                (SELECT id FROM projects WHERE id = ?))",
        )
        .bind(&id)
        .bind(agent_name)
        .bind(&root)
        .bind(origin.source.as_deref())
        .bind(origin.originator.as_deref())
        .bind(env!("CARGO_PKG_VERSION"))
        .bind(origin.parent_thread_id.as_deref())
        .bind(origin.ephemeral)
        .bind(origin.project_id.as_deref())
        .execute_write(&self.pool)
        .await?;
        tracing::info!("Created thread: {id} (project: {root})");
        Ok(id)
    }

    async fn fork_thread(
        &self,
        source: &str,
        title: &str,
        project_root: &Path,
        origin: &crate::thread_store::ThreadOrigin,
    ) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let root = project_root.to_string_lossy().to_string();
        let mut tx = self.pool.begin_immediate().await?;
        let copied = sqlx::query(
            "INSERT INTO sessions \
               (id, agent_name, project_root, last_accessed_at, title, mode, provider, base_url, model, \
                preview, forked_from_id, source, originator, koda_version, ephemeral, project_id, \
                folder_rules) \
             SELECT ?, agent_name, ?, datetime('now'), ?, mode, provider, base_url, model, \
                preview, id, ?, ?, ?, ?, project_id, folder_rules \
             FROM sessions WHERE id = ?",
        )
        .bind(&id)
        .bind(&root)
        .bind(title)
        .bind(origin.source.as_deref())
        .bind(origin.originator.as_deref())
        .bind(env!("CARGO_PKG_VERSION"))
        .bind(origin.ephemeral)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        anyhow::ensure!(copied.rows_affected() == 1, "no thread {source}");
        sqlx::query(
            "INSERT INTO messages \
               (session_id, role, content, full_content, tool_calls, tool_call_id, \
                prompt_tokens, completion_tokens, cache_read_tokens, cache_creation_tokens, \
                thinking_tokens, thinking_content, thinking_model, thinking_blocks, agent_name, \
                compacted_at, completed_at, created_at, images) \
             SELECT ?, role, content, full_content, tool_calls, tool_call_id, \
                prompt_tokens, completion_tokens, cache_read_tokens, cache_creation_tokens, \
                thinking_tokens, thinking_content, thinking_model, thinking_blocks, agent_name, \
                compacted_at, completed_at, created_at, images \
             FROM messages WHERE session_id = ? ORDER BY id",
        )
        .bind(&id)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO turn_records (session_id, turn_id, kind, payload, created_at) \
             SELECT ?, turn_id, kind, payload, created_at \
             FROM turn_records WHERE session_id = ? ORDER BY id",
        )
        .bind(&id)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        // Background work an earlier process left is the source's to take
        // up: a fork taking it too would run the same agents twice. So are
        // the commands it offers to allow.
        sqlx::query(
            "INSERT INTO session_metadata (session_id, key, value, updated_at) \
             SELECT ?, key, value, updated_at FROM session_metadata \
             WHERE session_id = ? AND key != ? AND key != ? AND key != ? \
               AND substr(key, 1, length(?)) != ?",
        )
        .bind(&id)
        .bind(source)
        .bind(crate::thread_store::PARENT_THREAD_KEY)
        .bind(crate::thread_store::INTERRUPTED_BACKGROUND_KEY)
        .bind(crate::thread_store::HELD_BACK_KEY)
        // Taken back in the thread that did it: in both, it would be twice.
        .bind(crate::thread_store::JOB_CHANGE_KEYS)
        .bind(crate::thread_store::JOB_CHANGE_KEYS)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO session_events (session_id, kind, payload, parent_tool_call_id, created_at) \
             SELECT ?, kind, payload, parent_tool_call_id, created_at \
             FROM session_events WHERE session_id = ? ORDER BY id",
        )
        .bind(&id)
        .bind(source)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::info!("Forked thread {source} as {id}");
        Ok(id)
    }

    /// Insert a message into the conversation log.
    async fn insert_message(
        &self,
        thread_id: &str,
        role: &Role,
        content: Option<&str>,
        tool_calls: Option<&str>,
        tool_call_id: Option<&str>,
        usage: Option<&crate::thread_store::MessageUsage>,
    ) -> Result<i64> {
        self.insert_message_with_agent(
            thread_id,
            role,
            content,
            tool_calls,
            tool_call_id,
            usage,
            None,
        )
        .await
    }

    /// Insert a message with an optional agent name for cost tracking.
    #[allow(clippy::too_many_arguments)]
    async fn insert_message_with_agent(
        &self,
        thread_id: &str,
        role: &Role,
        content: Option<&str>,
        tool_calls: Option<&str>,
        tool_call_id: Option<&str>,
        usage: Option<&crate::thread_store::MessageUsage>,
        agent_name: Option<&str>,
    ) -> Result<i64> {
        let result = sqlx::query(
            "INSERT INTO messages (session_id, role, content, tool_calls, tool_call_id, \
             prompt_tokens, completion_tokens, cache_read_tokens, cache_creation_tokens, \
             thinking_tokens, agent_name)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(thread_id)
        .bind(role.as_str())
        .bind(content)
        .bind(tool_calls)
        .bind(tool_call_id)
        .bind(usage.map(|u| u.prompt_tokens))
        .bind(usage.map(|u| u.completion_tokens))
        .bind(usage.map(|u| u.cache_read_tokens))
        .bind(usage.map(|u| u.cache_creation_tokens))
        .bind(usage.map(|u| u.thinking_tokens))
        .bind(agent_name)
        .execute_write(&self.pool)
        .await?;

        // The thread was written now, and its first prompt is its preview.
        let preview = (matches!(role, Role::User))
            .then(|| content.map(preview_of))
            .flatten();
        sqlx::query(
            "UPDATE sessions SET last_accessed_at = datetime('now'), \
             preview = COALESCE(preview, ?) WHERE id = ?",
        )
        .bind(preview)
        .bind(thread_id)
        .execute_write(&self.pool)
        .await?;

        Ok(result.last_insert_rowid())
    }

    async fn insert_tool_message_with_full(
        &self,
        thread_id: &str,
        content: &str,
        tool_call_id: &str,
        full_content: &str,
    ) -> Result<i64> {
        let result = sqlx::query(
            "INSERT INTO messages (session_id, role, content, full_content, tool_call_id) \
             VALUES (?, 'tool', ?, ?, ?)",
        )
        .bind(thread_id)
        .bind(content)
        .bind(full_content)
        .bind(tool_call_id)
        .execute_write(&self.pool)
        .await?;

        sqlx::query("UPDATE sessions SET last_accessed_at = datetime('now') WHERE id = ?")
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;

        Ok(result.last_insert_rowid())
    }

    async fn mark_message_complete(&self, message_id: i64) -> Result<()> {
        sqlx::query("UPDATE messages SET completed_at = datetime('now') WHERE id = ?")
            .bind(message_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    /// **#1022 B20**: atomic batch copy of messages into a thread.
    ///
    /// Replaces the pre-fix per-row loop (`insert_message` x N times,
    /// each a separate UPDATE-last_accessed_at + optional
    /// `mark_message_complete`). All inserts run inside a single sqlx
    /// transaction — one fsync at COMMIT instead of N — with
    /// `completed_at` written inline for assistant rows so no follow-up
    /// UPDATE is needed.
    ///
    /// Errors mid-loop bubble up via `?`; the transaction is dropped
    /// without `commit()`, so the destination thread sees no partial
    /// state. Sqlx rolls back on Drop.
    async fn copy_messages_into_thread(
        &self,
        dst_thread: &str,
        messages: &[Message],
    ) -> Result<()> {
        // Empty-input shortcut: skip the BEGIN/COMMIT roundtrip
        // entirely. Cheap branch; matches "do nothing if there's
        // nothing to do" intent and avoids touching the WAL for
        // a no-op fork (fresh thread has no history).
        if messages.is_empty() {
            return Ok(());
        }

        let mut tx = self.pool.begin_immediate().await?;

        for msg in messages {
            // Inline `completed_at`: assistant rows are born complete
            // (they've already been delivered to the parent thread),
            // everything else stays NULL. This eliminates the
            // per-row `mark_message_complete` round-trip from the
            // pre-fix loop. Mirrors the `completed_at = datetime('now')`
            // inline pattern already used by the compaction continuation
            // hint elsewhere in this file.
            sqlx::query(
                "INSERT INTO messages (session_id, role, content, tool_calls, tool_call_id, completed_at) \
                 VALUES (?, ?, ?, ?, ?, \
                   CASE WHEN ? = 'assistant' THEN datetime('now') ELSE NULL END)",
            )
            .bind(dst_thread)
            .bind(msg.role.as_str())
            .bind(msg.content.as_deref())
            .bind(msg.tool_calls.as_deref())
            .bind(msg.tool_call_id.as_deref())
            .bind(msg.role.as_str()) // bound twice for the CASE; sqlx has no positional reuse
            .execute(&mut *tx)
            .await?;
        }

        // Single last_accessed_at bump for the whole batch. Parent's
        // per-row pattern updated this N times; the value is
        // monotonic-by-second so collapsing to one update is
        // observationally identical.
        sqlx::query("UPDATE sessions SET last_accessed_at = datetime('now') WHERE id = ?")
            .bind(dst_thread)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(())
    }

    /// Persist signed thinking blocks. The row isn't complete yet, so no
    /// cached context holds it and the cache needs no bump.
    async fn update_message_thinking_blocks(&self, message_id: i64, blocks: &str) -> Result<()> {
        sqlx::query("UPDATE messages SET thinking_blocks = ? WHERE id = ?")
            .bind(blocks)
            .bind(message_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    /// Persist the images sent with a message. A user row is complete when
    /// it is inserted, so a cached context may already hold it: drop the
    /// thread's cache.
    async fn set_message_images(
        &self,
        thread_id: &str,
        message_id: i64,
        images: &str,
    ) -> Result<()> {
        sqlx::query("UPDATE messages SET images = ? WHERE id = ? AND session_id = ?")
            .bind(images)
            .bind(message_id)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        // A tool row is complete when inserted, so a cached context may
        // already hold it.
        self.context_cache.invalidate(thread_id);
        Ok(())
    }

    async fn set_last_user_message_images(&self, thread_id: &str, images: &str) -> Result<()> {
        sqlx::query(
            "UPDATE messages SET images = ? WHERE id = (
                SELECT MAX(id) FROM messages
                WHERE session_id = ? AND role = 'user' AND tool_call_id IS NULL)",
        )
        .bind(images)
        .bind(thread_id)
        .execute_write(&self.pool)
        .await?;
        self.context_cache.invalidate(thread_id);
        Ok(())
    }

    /// Persist the accumulated thinking/reasoning text for an assistant message.
    ///
    /// Called after `insert_message` so the INSERT signature stays lean —
    /// only assistant messages from Claude with extended thinking enabled will
    /// ever call this. All other callers of `insert_message` are unaffected.
    async fn update_message_thinking_content(
        &self,
        message_id: i64,
        model: &str,
        content: &str,
    ) -> Result<()> {
        sqlx::query("UPDATE messages SET thinking_content = ?, thinking_model = ? WHERE id = ?")
            .bind(content)
            .bind(model)
            .bind(message_id)
            .execute_write(&self.pool)
            .await?;
        // (#1166) Retroactive content mutation — bump gen so any cached
        // load_context snapshot containing this row's pre-update content
        // is forced to do a full reload.
        self.compaction_gen
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Load active (non-compacted) messages for a thread.
    ///
    /// Returns messages in chronological order. Compacted messages
    /// (archived by `/compact`) are excluded — their summary replaces them.
    /// Several sanitisation passes run before returning:
    /// - Incomplete assistant messages (interrupted/network-error) are excluded (#875, #877)
    /// - Mismatched tool_use / tool_result pairs are pruned (#428)
    /// - Null-content assistant messages with no tool calls are dropped (#594)
    /// - Whitespace-only assistant messages are dropped (#594)
    /// - Duplicate `Role::Tool` rows sharing a `tool_call_id` are deduped
    ///   to the latest write (#1159 — background sub-agent completion
    ///   updates the original `InvokeAgent` tool_result via append).
    async fn load_context(&self, thread_id: &str) -> Result<Vec<Message>> {
        // (#1166 audit item A) Per-thread delta-fetch cache.
        //
        // Fast path:
        //   - Snapshot cache + current compaction_gen.
        //   - If gen matches: SELECT only `id > max_id_returned` (delta).
        //     Append to cached messages, re-run sanitization, return.
        //   - Else: full reload (compaction is the only retroactive
        //     mutation against rows we may have cached).
        //
        // Cost vs. pre-cache:
        //   - Cache hit, k new rows: ~k SQL row deserializations + O(N)
        //     sanitization. SQL+deser was 93–96% of the cost at N=1000
        //     in the bench; this drops to O(k) for the SQL phase.
        //   - Cache miss / compaction: identical cost to today.
        //   - Concurrent callers: idempotent (last writer wins on the
        //     `store`); both compute the same merged result.
        let current_gen = self
            .compaction_gen
            .load(std::sync::atomic::Ordering::Acquire);
        let snapshot = self.context_cache.snapshot(thread_id);

        let (mut messages, full_reload) = match &snapshot {
            Some(entry) if entry.compaction_gen_snapshot == current_gen => {
                // Cache hit + no compaction since: delta-fetch.
                let after_id = entry.max_id_returned.unwrap_or(0);
                let new_rows: Vec<Message> = sqlx::query_as::<_, MessageRow>(
                    "SELECT id, session_id, role, content, full_content, tool_calls, tool_call_id,
                            prompt_tokens, completion_tokens,
                            cache_read_tokens, cache_creation_tokens, thinking_tokens, thinking_content, thinking_model, thinking_blocks, images,
                            created_at
                     FROM messages
                     WHERE session_id = ? AND id > ? AND compacted_at IS NULL
                       AND (role != 'assistant' OR completed_at IS NOT NULL)
                     ORDER BY id ASC",
                )
                .bind(thread_id)
                .bind(after_id)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|r| r.into())
                .collect();

                let mut merged = entry.messages.clone();
                merged.extend(new_rows);
                (merged, false)
            }
            _ => {
                // Cache miss or compaction-induced invalidation: full reload.
                let rows: Vec<Message> = sqlx::query_as::<_, MessageRow>(
                    "SELECT id, session_id, role, content, full_content, tool_calls, tool_call_id,
                            prompt_tokens, completion_tokens,
                            cache_read_tokens, cache_creation_tokens, thinking_tokens, thinking_content, thinking_model, thinking_blocks, images,
                            created_at
                     FROM messages
                     WHERE session_id = ? AND compacted_at IS NULL
                       AND (role != 'assistant' OR completed_at IS NOT NULL)
                     ORDER BY id ASC",
                )
                .bind(thread_id)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|r| r.into())
                .collect();
                (rows, true)
            }
        };
        let _ = full_reload; // currently unused; kept for future tracing/metrics

        // Sanitisation passes: run in order, each sees the output of the previous.
        for edit in sanitize_history(&mut messages) {
            edit.log(thread_id);
        }

        // Cache the freshly-sanitized snapshot.
        let max_id_returned = messages.iter().map(|m| m.id).max();
        self.context_cache.store(
            thread_id,
            crate::db::ContextCacheEntry {
                messages: messages.clone(),
                max_id_returned,
                compaction_gen_snapshot: current_gen,
            },
        );

        Ok(messages)
    }

    /// Load ALL messages for a thread (for RecallContext search).
    /// Returns messages in chronological order, no truncation.
    async fn load_all_messages(&self, thread_id: &str) -> Result<Vec<Message>> {
        let rows: Vec<Message> = sqlx::query_as::<_, MessageRow>(
            "SELECT id, session_id, role, content, full_content, tool_calls, tool_call_id,
                    prompt_tokens, completion_tokens,
                    cache_read_tokens, cache_creation_tokens, thinking_tokens, thinking_content, thinking_model, thinking_blocks, images,
                    created_at
             FROM messages
             WHERE session_id = ?
             ORDER BY id ASC",
        )
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|r| r.into())
        .collect();
        Ok(rows)
    }

    /// Get token usage totals for a thread.
    async fn last_call_usage(&self, thread_id: &str) -> Result<Option<ThreadUsage>> {
        let row: Option<(i64, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT COALESCE(prompt_tokens, 0), COALESCE(completion_tokens, 0),
                    COALESCE(cache_read_tokens, 0), COALESCE(cache_creation_tokens, 0),
                    COALESCE(thinking_tokens, 0)
             FROM messages
             WHERE session_id = ?
               AND (prompt_tokens IS NOT NULL OR completion_tokens IS NOT NULL)
             ORDER BY id DESC LIMIT 1",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| ThreadUsage {
            prompt_tokens: row.0,
            completion_tokens: row.1,
            cache_read_tokens: row.2,
            cache_creation_tokens: row.3,
            thinking_tokens: row.4,
            api_calls: 1,
        }))
    }

    async fn thread_token_usage(&self, thread_id: &str) -> Result<ThreadUsage> {
        let row: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT
                COALESCE(SUM(prompt_tokens), 0),
                COALESCE(SUM(completion_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0),
                COALESCE(SUM(cache_creation_tokens), 0),
                COALESCE(SUM(thinking_tokens), 0),
                COUNT(*)
             FROM messages
             WHERE (session_id = ?
                    OR session_id IN (SELECT session_id FROM session_metadata
                                      WHERE key = ? AND value = ?))
               AND (prompt_tokens IS NOT NULL OR completion_tokens IS NOT NULL)",
        )
        .bind(thread_id)
        .bind(crate::thread_store::PARENT_THREAD_KEY)
        .bind(thread_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(ThreadUsage {
            prompt_tokens: row.0,
            completion_tokens: row.1,
            cache_read_tokens: row.2,
            cache_creation_tokens: row.3,
            thinking_tokens: row.4,
            api_calls: row.5,
        })
    }

    /// Get token usage broken down by agent name. A sub-agent's calls are
    /// listed under its name; the thread's own are `main`.
    async fn thread_usage_by_agent(&self, thread_id: &str) -> Result<Vec<(String, ThreadUsage)>> {
        let rows: Vec<(String, i64, i64, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT
                CASE WHEN m.session_id = ? THEN COALESCE(m.agent_name, 'main')
                     ELSE s.agent_name END AS agent,
                COALESCE(SUM(m.prompt_tokens), 0),
                COALESCE(SUM(m.completion_tokens), 0),
                COALESCE(SUM(m.cache_read_tokens), 0),
                COALESCE(SUM(m.cache_creation_tokens), 0),
                COALESCE(SUM(m.thinking_tokens), 0),
                COUNT(*)
             FROM messages m
             JOIN sessions s ON s.id = m.session_id
             WHERE (m.session_id = ?
                    OR m.session_id IN (SELECT session_id FROM session_metadata
                                        WHERE key = ? AND value = ?))
               AND (m.prompt_tokens IS NOT NULL OR m.completion_tokens IS NOT NULL)
             GROUP BY agent
             ORDER BY COALESCE(SUM(m.prompt_tokens), 0) + COALESCE(SUM(m.completion_tokens), 0) DESC",
        )
        .bind(thread_id)
        .bind(thread_id)
        .bind(crate::thread_store::PARENT_THREAD_KEY)
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                (
                    r.0,
                    ThreadUsage {
                        prompt_tokens: r.1,
                        completion_tokens: r.2,
                        cache_read_tokens: r.3,
                        cache_creation_tokens: r.4,
                        thinking_tokens: r.5,
                        api_calls: r.6,
                    },
                )
            })
            .collect())
    }

    /// List recent threads for a specific project, from `offset` on.
    async fn list_threads_from(
        &self,
        limit: i64,
        offset: i64,
        project_root: &Path,
    ) -> Result<Vec<ThreadInfo>> {
        let root = project_root.to_string_lossy().to_string();
        let rows: Vec<ThreadInfoRow> = sqlx::query_as(concat!(
            thread_info_select!(),
            " WHERE (s.project_root = ? OR s.project_root IS NULL)
               AND s.archived_at IS NULL
             ORDER BY s.created_at DESC, s.rowid DESC
             LIMIT ? OFFSET ?"
        ))
        .bind(&root)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| r.into()).collect())
    }

    async fn list_threads_page(
        &self,
        query: &crate::thread_store::ThreadListQuery,
    ) -> Result<Vec<ThreadInfo>> {
        self.threads_page(query, &[], crate::thread_store::TermsWithin::Thread)
            .await
    }

    async fn search_candidates_page(
        &self,
        query: &crate::thread_store::ThreadListQuery,
        terms: &[&str],
        within: crate::thread_store::TermsWithin,
    ) -> Result<Vec<ThreadInfo>> {
        // The longest first: the term fewest threads hold is the one that
        // spares the others' passes.
        let mut texts: Vec<(usize, StoredTextPatterns)> = terms
            .iter()
            .filter_map(|term| Some((term.chars().count(), stored_text_patterns(term)?)))
            .collect();
        texts.sort_by_key(|(chars, _)| std::cmp::Reverse(*chars));
        texts.truncate(crate::thread_store::MAX_NARROWING_TERMS);
        let texts: Vec<StoredTextPatterns> = texts.into_iter().map(|(_, text)| text).collect();
        self.threads_page(query, &texts, within).await
    }

    async fn get_thread(&self, thread_id: &str) -> Result<Option<ThreadInfo>> {
        let row: Option<ThreadInfoRow> =
            sqlx::query_as(concat!(thread_info_select!(), " WHERE s.id = ?"))
                .bind(thread_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(Into::into))
    }

    async fn threads_with_id_prefix(&self, prefix: &str, limit: i64) -> Result<Vec<ThreadInfo>> {
        let rows: Vec<ThreadInfoRow> = sqlx::query_as(concat!(
            thread_info_select!(),
            " WHERE substr(s.id, 1, length(?)) = ? LIMIT ?"
        ))
        .bind(prefix)
        .bind(prefix)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn threads_in_folder(&self, folder: &str) -> Result<Vec<ThreadInfo>> {
        // A folder inside it starts with the folder and a separator, so
        // `/w/proj` doesn't take in `/w/project`. Compared by bytes, not
        // with LIKE, whose `_` and `%` a path may hold.
        let folder = folder.trim_end_matches('/');
        let inside = format!("{folder}/");
        let rows: Vec<ThreadInfoRow> = sqlx::query_as(concat!(
            thread_info_select!(),
            " WHERE s.project_root = ? OR substr(s.project_root, 1, length(?)) = ?"
        ))
        .bind(folder)
        .bind(&inside)
        .bind(&inside)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Get the model's final answer since the last user message (for headless
    /// JSON output).
    ///
    /// Only a row with text and no tool calls counts: text next to a tool call
    /// is narration, not the answer (#1444). Empty when the model finished
    /// without one, so a reader sees that instead of an older row.
    async fn last_assistant_message(&self, thread_id: &str) -> Result<String> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT content FROM messages
             WHERE session_id = ? AND role = 'assistant' AND tool_calls IS NULL
               AND TRIM(content, ' ' || char(9, 10, 13)) != ''
               AND id > COALESCE(
                   (SELECT MAX(id) FROM messages WHERE session_id = ? AND role = 'user'), 0)
             ORDER BY id DESC LIMIT 1",
        )
        .bind(thread_id)
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.0).unwrap_or_default())
    }

    async fn descendants(&self, thread_id: &str) -> Result<Vec<String>> {
        let ids: Vec<(String,)> = sqlx::query_as(
            "WITH RECURSIVE below(id) AS (
               SELECT id FROM sessions WHERE parent_session_id = ?
               UNION
               SELECT s.id FROM sessions s JOIN below b ON s.parent_session_id = b.id
             )
             SELECT id FROM below",
        )
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
    }

    /// Delete a thread and everything stored for it, and with it the
    /// threads of the sub-agents it ran, and theirs: nothing lists them once
    /// their parent is gone. One transaction.
    async fn delete_thread(&self, thread_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin_immediate().await?;

        let doomed: Vec<(String,)> = sqlx::query_as(
            "WITH RECURSIVE doomed(id) AS (
               SELECT ?
               UNION
               SELECT s.id FROM sessions s JOIN doomed d ON s.parent_session_id = d.id
             )
             SELECT id FROM doomed",
        )
        .bind(thread_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut existed = false;
        for (id,) in &doomed {
            // A thread's rows in the other tables hold a foreign key to
            // it: all of them go first, or the last delete is refused.
            for delete in [
                "DELETE FROM messages WHERE session_id = ?",
                "DELETE FROM session_metadata WHERE session_id = ?",
                "DELETE FROM turn_records WHERE session_id = ?",
                "DELETE FROM session_goals WHERE session_id = ?",
                "DELETE FROM session_events WHERE session_id = ?",
                "DELETE FROM waiting_messages WHERE thread_id = ?",
            ] {
                sqlx::query(delete).bind(id).execute(&mut *tx).await?;
            }
            // A run outlives its thread, as history: with nothing to allow.
            sqlx::query(
                "UPDATE scheduled_runs SET thread_id = NULL, needs_user = 0 WHERE thread_id = ?",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            let result = sqlx::query("DELETE FROM sessions WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            existed |= id == thread_id && result.rows_affected() > 0;
        }

        tx.commit().await?;

        // (#1166) Drop any cached context for these threads so a future
        // `load_context` call doesn't return stale data if the same
        // thread_id were ever to be re-created (defensive; threads
        // ids are UUIDs so collision is improbable).
        for (id,) in &doomed {
            self.context_cache.invalidate(id);
        }

        // What was extracted from them for memory goes too, as Codex's
        // thread deletion takes a thread's memory rows: after the
        // threads, since it is another file, and before anything that
        // can fail and return.
        let ids: Vec<&str> = doomed.iter().map(|(id,)| id.as_str()).collect();
        self.memories.forget_after_write(&ids).await;

        // Reclaim freed pages from the deletion.
        sqlx::query("PRAGMA incremental_vacuum")
            .execute_write(&self.pool)
            .await?;
        crate::sqlite::empty_write_ahead_log(&self.pool).await;

        Ok(existed)
    }

    async fn archive_thread(&self, thread_id: &str) -> Result<Vec<String>> {
        self.set_archived(thread_id, true).await
    }

    async fn unarchive_thread(&self, thread_id: &str) -> Result<Vec<String>> {
        self.set_archived(thread_id, false).await
    }

    async fn set_thread_title(&self, thread_id: &str, title: &str) -> Result<()> {
        sqlx::query("UPDATE sessions SET title = ? WHERE id = ?")
            .bind(title)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_thread_project_root(&self, thread_id: &str, project_root: &str) -> Result<()> {
        sqlx::query("UPDATE sessions SET project_root = ? WHERE id = ?")
            .bind(project_root)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_thread_mode(&self, thread_id: &str, mode: &str) -> Result<()> {
        sqlx::query("UPDATE sessions SET mode = ? WHERE id = ?")
            .bind(mode)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_thread_model(
        &self,
        thread_id: &str,
        provider: &str,
        base_url: &str,
        model: &str,
    ) -> Result<()> {
        sqlx::query("UPDATE sessions SET provider = ?, base_url = ?, model = ? WHERE id = ?")
            .bind(provider)
            .bind(base_url)
            .bind(model)
            .bind(thread_id)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    async fn get_thread_mode(&self, thread_id: &str) -> Result<Option<String>> {
        let row: Option<(Option<String>,)> =
            sqlx::query_as("SELECT mode FROM sessions WHERE id = ?")
                .bind(thread_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.and_then(|r| r.0))
    }

    /// Compact a thread: summarize old messages while preserving the most recent ones.
    ///
    /// Keeps the last `preserve_count` messages intact, archives the rest, and
    /// inserts `summary` as a `system` row. That row is engine bookkeeping, so
    /// it stays out of the user's history and of interruption detection;
    /// the engine's `assemble_messages` sends
    /// it to the model as a user message ahead of the preserved tail.
    ///
    /// Returns the number of messages that were deleted/replaced.
    async fn compact_thread(
        &self,
        thread_id: &str,
        summary: &str,
        preserve_count: usize,
    ) -> Result<usize> {
        self.archive_into_summary(thread_id, summary, KeepRows::Last(preserve_count), None)
            .await
    }

    async fn compact_thread_before(
        &self,
        thread_id: &str,
        summary: &str,
        keep_from_id: i64,
        usage: Option<&crate::thread_store::MessageUsage>,
    ) -> Result<usize> {
        self.archive_into_summary(thread_id, summary, KeepRows::From(keep_from_id), usage)
            .await
    }

    /// Check if the last message in a thread is a tool call awaiting a response.
    /// Used to defer compaction during active tool execution.
    async fn has_pending_tool_calls(&self, thread_id: &str) -> Result<bool> {
        let last_msg: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT role, tool_calls FROM messages
             WHERE session_id = ? AND compacted_at IS NULL
             ORDER BY id DESC LIMIT 1",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(matches!(last_msg, Some((role, Some(_))) if role == "assistant"))
    }

    /// Get a thread metadata value by key.
    async fn get_metadata(&self, thread_id: &str, key: &str) -> Result<Option<String>> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT value FROM session_metadata WHERE session_id = ? AND key = ?")
                .bind(thread_id)
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|r| r.0))
    }

    async fn threads_with_metadata(&self, key: &str) -> Result<Vec<String>> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT session_id FROM session_metadata WHERE key = ?")
                .bind(key)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    async fn take_metadata(&self, thread_id: &str, key: &str) -> Result<Option<String>> {
        let row: Option<(String,)> = sqlx::query_as(
            "DELETE FROM session_metadata WHERE session_id = ? AND key = ? RETURNING value",
        )
        .bind(thread_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| r.0))
    }

    async fn child_thread_ids(&self, parent: &str) -> Result<Vec<String>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT m.session_id FROM session_metadata m \
             JOIN sessions s ON s.id = m.session_id \
             WHERE m.key = ? AND m.value = ? ORDER BY s.created_at, s.id",
        )
        .bind(crate::thread_store::PARENT_THREAD_KEY)
        .bind(parent)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    async fn export_thread(&self, thread_id: &str) -> Result<serde_json::Value> {
        // The tables that hold a thread's own rows, by the column naming it.
        const TABLES: [(&str, &str); 5] = [
            ("sessions", "id"),
            ("session_metadata", "session_id"),
            ("messages", "session_id"),
            ("turn_records", "session_id"),
            ("session_events", "session_id"),
        ];
        let mut export = serde_json::Map::new();
        for (table, column) in TABLES {
            // Safe: the table and column names are the constants above.
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT * FROM {table} WHERE {column} = ? ORDER BY rowid"
            )))
            .bind(thread_id)
            .fetch_all(&self.pool)
            .await?;
            export.insert(
                table.to_string(),
                serde_json::Value::Array(rows.iter().map(row_to_json).collect()),
            );
        }
        Ok(serde_json::Value::Object(export))
    }

    async fn append_turn_records(
        &self,
        thread_id: &str,
        records: &[crate::thread_store::TurnRecord],
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin_immediate().await?;
        for record in records {
            sqlx::query(
                "INSERT INTO turn_records (session_id, turn_id, kind, payload) VALUES (?, ?, ?, ?)",
            )
            .bind(thread_id)
            .bind(&record.turn_id)
            .bind(&record.kind)
            .bind(&record.payload)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn message_boundary(
        &self,
        thread_id: &str,
    ) -> Result<crate::thread_store::MessageBoundary> {
        let (messages, compacted): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COUNT(compacted_at) FROM messages WHERE session_id = ?",
        )
        .bind(thread_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(crate::thread_store::MessageBoundary {
            messages,
            compacted,
        })
    }

    async fn rewind(
        &self,
        thread_id: &str,
        turn_id: &str,
        boundary: crate::thread_store::MessageBoundary,
    ) -> Result<()> {
        let mut tx = self.pool.begin_immediate().await?;
        // The last of the messages the thread held then, counted from its
        // first: 0 when it held none.
        let (last, compacted): (i64, i64) = sqlx::query_as(
            "SELECT COALESCE(MAX(id), 0), COUNT(compacted_at) FROM \
               (SELECT id, compacted_at FROM messages WHERE session_id = ? ORDER BY id LIMIT ?)",
        )
        .bind(thread_id)
        .bind(boundary.messages)
        .fetch_one(&mut *tx)
        .await?;
        anyhow::ensure!(
            compacted == boundary.compacted,
            "the history was compacted after that turn, so it can't be rewound to before it"
        );
        let first: Option<(i64,)> = sqlx::query_as(
            "SELECT MIN(id) FROM turn_records WHERE session_id = ? AND turn_id = ?              HAVING MIN(id) IS NOT NULL",
        )
        .bind(thread_id)
        .bind(turn_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((first,)) = first else {
            anyhow::bail!("no turn {turn_id} in thread {thread_id}");
        };
        sqlx::query("DELETE FROM messages WHERE session_id = ? AND id > ?")
            .bind(thread_id)
            .bind(last)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM turn_records WHERE session_id = ? AND id >= ?")
            .bind(thread_id)
            .bind(first)
            .execute(&mut *tx)
            .await?;
        // The thread was written now, as by any message: what reads
        // "changed since" from its updated time (the memory pipeline, a
        // list by last use) sees the rewind, as Codex's rollback changes
        // a thread.
        sqlx::query("UPDATE sessions SET last_accessed_at = datetime('now') WHERE id = ?")
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        crate::sqlite::empty_write_ahead_log(&self.pool).await;
        // Rows the cache returned are gone: it assumes an append-only log.
        self.context_cache.invalidate(thread_id);
        // A summary made before describes turns that are gone: it goes
        // now, and the thread is extracted afresh once it is idle again.
        self.memories.forget_after_write(&[thread_id]).await;
        Ok(())
    }

    async fn load_turn_records(
        &self,
        thread_id: &str,
    ) -> Result<Vec<crate::thread_store::TurnRecord>> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT turn_id, kind, payload FROM turn_records WHERE session_id = ? ORDER BY id ASC",
        )
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(turn_id, kind, payload)| crate::thread_store::TurnRecord {
                turn_id,
                kind,
                payload,
            })
            .collect())
    }

    /// Set a thread metadata value (upsert).
    async fn set_metadata(&self, thread_id: &str, key: &str, value: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO session_metadata (session_id, key, value, updated_at)
             VALUES (?, ?, ?, CURRENT_TIMESTAMP)
             ON CONFLICT(session_id, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(thread_id)
        .bind(key)
        .bind(value)
        .execute_write(&self.pool)
        .await?;
        Ok(())
    }

    /// Get the todo list for a thread (convenience wrapper).
    async fn get_todo(&self, thread_id: &str) -> Result<Option<String>> {
        self.get_metadata(thread_id, "todo").await
    }

    /// Set the todo list for a thread (convenience wrapper).
    async fn set_todo(&self, thread_id: &str, content: &str) -> Result<()> {
        self.set_metadata(thread_id, "todo", content).await
    }

    // ── Thread events (#1108 P1b/P2a) ─────────────────────────────

    async fn insert_thread_event(
        &self,
        thread_id: &str,
        kind: &str,
        payload: &str,
        parent_tool_call_id: Option<&str>,
    ) -> Result<i64> {
        let result = sqlx::query(
            "INSERT INTO session_events (session_id, kind, payload, parent_tool_call_id) \
             VALUES (?, ?, ?, ?)",
        )
        .bind(thread_id)
        .bind(kind)
        .bind(payload)
        .bind(parent_tool_call_id)
        .execute_write(&self.pool)
        .await?;
        Ok(result.last_insert_rowid())
    }

    async fn load_thread_events(&self, thread_id: &str) -> Result<Vec<ThreadEvent>> {
        // Order by id (auto-increment) gives append order, which is
        // semantically what we want — created_at has 1-second
        // resolution and a busy thread emits dozens of events per
        // second. Id is monotonic and gap-free per insert.
        let rows = sqlx::query_as::<_, ThreadEventRow>(
            "SELECT id, session_id, kind, payload, parent_tool_call_id, created_at \
             FROM session_events WHERE session_id = ? ORDER BY id ASC",
        )
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(ThreadEvent::from).collect())
    }
}

/// One row as JSON, every column by name, each value as SQLite stored it:
/// integers and reals as numbers, text as strings, a blob by its length.
fn row_to_json(row: &sqlx::sqlite::SqliteRow) -> serde_json::Value {
    use sqlx::{Column, Row, TypeInfo, ValueRef};
    let mut object = serde_json::Map::new();
    for column in row.columns() {
        let index = column.ordinal();
        let value = match row.try_get_raw(index) {
            Ok(raw) if raw.is_null() => serde_json::Value::Null,
            Ok(raw) => match raw.type_info().name() {
                "INTEGER" => row
                    .try_get::<i64, _>(index)
                    .map(serde_json::Value::from)
                    .unwrap_or_default(),
                "REAL" => row
                    .try_get::<f64, _>(index)
                    .map(serde_json::Value::from)
                    .unwrap_or_default(),
                "BLOB" => row
                    .try_get::<Vec<u8>, _>(index)
                    .map(|bytes| serde_json::Value::from(format!("<{} bytes>", bytes.len())))
                    .unwrap_or_default(),
                _ => row
                    .try_get::<String, _>(index)
                    .map(serde_json::Value::from)
                    .unwrap_or_default(),
            },
            Err(_) => serde_json::Value::Null,
        };
        object.insert(column.name().to_string(), value);
    }
    serde_json::Value::Object(object)
}
