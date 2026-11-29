//! SQLite persistence layer.
//!
//! Implements the [`crate::session_store::SessionStore`] trait for SQLite via sqlx.
//! Uses WAL mode for concurrent read/write access.
//!
//! ## Database location
//!
//! - **Default**: `~/.config/koda/db/koda.db`
//! - Schema is auto-migrated on startup
//! - WAL mode enables concurrent reads (main session + sub-agents)
//!
//! ## What's stored
//!
//! - **Conversation history** — all messages, tool calls, and results
//! - **Sessions** — session metadata, timestamps, model info
//! - **File ownership** — which files Koda created (for auto-approve Delete)
//! - **Progress entries** — survive compaction for persistent tracking
//! - **KV store** — settings (last provider) and API keys (#693)
//! - **Input history** — REPL command history (#693)
//!
//! ## Module layout
//!
//! - **mod.rs** — `Database` struct, init/open, schema migrations, row types
//! - **queries.rs** — `SessionStore` trait implementation (all SQL queries)
//! - **goals.rs** — a session's goal
//!
//! Generated memory is a domain of its own, with a file of its own:
//! [`crate::memories`].

mod context_cache;
pub mod goals;
pub mod queries;
use crate::busy_retry::WriteQueryExt as _;
use crate::sqlite;
#[cfg(test)]
mod tests;

pub(crate) use context_cache::{ContextCache, ContextCacheEntry};

use anyhow::Result;
use sqlx::sqlite::SqlitePool;
use std::path::Path;

/// Re-export the session store types for backward compatibility.
pub use crate::session_store::{
    Message, Role, SessionEvent, SessionInfo, SessionStore, SessionUsage,
};

/// Wrapper around the SQLite connection pool.
///
/// `Clone` is cheap — `SqlitePool` is internally `Arc`-shared, so a
/// clone bumps a refcount, not a real connection. This matters for
/// the engine's `PersistingSink`, which needs an owned
/// handle to spawn fire-and-forget DB writes from sink emissions.
///
/// `context_cache` and `compaction_gen` are shared via `Arc` so cloned
/// handles observe the same per-session cache state
/// (#1166 audit item A).
#[derive(Debug, Clone)]
pub struct Database {
    pub(crate) pool: SqlitePool,
    /// Per-session sanitized-context cache. See `context_cache` module.
    pub(crate) context_cache: std::sync::Arc<ContextCache>,
    /// Monotonic counter bumped on every `compact_session` call.
    /// Snapshot mismatch invalidates a `ContextCacheEntry`.
    pub(crate) compaction_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Which process writes each session, beside the database file
    /// ([`crate::writer_lock`]).
    writer_locks: std::sync::Arc<crate::writer_lock::WriterLocks>,
    /// Generated memory, in a file of its own beside this one, opened
    /// when first needed ([`crate::memories`]).
    pub(crate) memories: crate::memories::MemoryStore,
}

/// The folder holding the database file at `path`.
fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// The schema's version, kept in SQLite's `user_version`, as Codex's
/// migrator keeps a ledger. Each version's changes run once, in one
/// transaction. They only add: an older Koda that opens a newer file runs
/// its own checks, finds what it needs, and leaves the rest alone, as
/// Codex's migrator ignores migrations it doesn't know. So a column that
/// is no longer used is emptied and left in the file, not dropped
/// (version 6).
const SCHEMA_VERSION: i64 = 6;
/// Sets [`SCHEMA_VERSION`]; a pragma takes no bound value.
const SET_SCHEMA_VERSION: &str = "PRAGMA user_version = 6";

impl Database {
    /// Access the underlying connection pool (for tests and raw queries).
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// What the memory pipeline extracted from this database's sessions,
    /// and its jobs: a file of its own beside this one, which exists only
    /// once a pass has had a session to claim.
    pub fn memories(&self) -> &crate::memories::MemoryStore {
        &self.memories
    }

    /// Drop the cached `load_context` snapshot for `session_id`, if any.
    ///
    /// (#1166) Production code never needs to call this — the cache
    /// invalidates itself on compaction and session deletion. Tests
    /// that mutate the `messages` table out-of-band (e.g. raw SQL,
    /// retroactive completion) can call this to ensure the next
    /// `load_context` does a full reload.
    pub fn clear_context_cache_for(&self, session_id: &str) {
        self.context_cache.invalidate(session_id);
    }

    /// Initialize the database, run migrations, and enable WAL mode.
    ///
    /// `koda_config_dir` is the koda configuration directory (e.g. `~/.config/koda`).
    /// The database lives in `<koda_config_dir>/db/koda.db`.
    ///
    /// Production callers pass `koda_config::config_dir()?`; tests pass a temp dir.
    pub async fn init(koda_config_dir: &Path) -> Result<Self> {
        // Owner-only: it holds API keys and conversations that may include
        // secrets (#693).
        let pool = sqlite::SESSIONS_DB.open_in(koda_config_dir).await?;
        let path = sqlite::SESSIONS_DB.path(koda_config_dir);
        Self::with_pool(pool, folder_of(&path)).await
    }

    /// Open a database at a specific path (used by tests and init).
    pub async fn open(db_path: &Path) -> Result<Self> {
        let pool = sqlite::SESSIONS_DB.open(db_path).await?;
        Self::with_pool(pool, folder_of(db_path)).await
    }

    /// Apply the schema to `pool` and wrap it; `folder` holds the file.
    async fn with_pool(pool: SqlitePool, folder: &Path) -> Result<Self> {
        crate::busy_retry::retry_on_busy(|| Self::migrate(&pool)).await?;
        Ok(Self {
            memories: crate::memories::MemoryStore::beside(folder, pool.clone()),
            pool,
            context_cache: std::sync::Arc::new(ContextCache::new()),
            compaction_gen: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            writer_locks: std::sync::Arc::new(crate::writer_lock::WriterLocks::new(folder)),
        })
    }

    /// Take session `session_id` for this process until the guard drops,
    /// as Codex takes a thread's writer lock: another process holding it
    /// gives "session {id} already has an active writer". Runs off the
    /// async runtime's threads, since file locks block.
    pub async fn acquire_writer(
        &self,
        session_id: &str,
    ) -> std::io::Result<crate::writer_lock::WriterLockGuard> {
        let locks = std::sync::Arc::clone(&self.writer_locks);
        let id = session_id.to_string();
        let guard = tokio::task::spawn_blocking(move || locks.acquire(&id))
            .await
            .map_err(std::io::Error::other)??;
        // Another process may have written the session since this one last
        // held it (a `koda exec` that compacted or rewound it): what this
        // process cached of its context is no longer the session's.
        self.context_cache.invalidate(session_id);
        Ok(guard)
    }

    /// Bring the file to [`SCHEMA_VERSION`], if it isn't there or past it.
    ///
    /// The version is checked again inside the write transaction, so two
    /// Kodas opening an old file at once take turns and the second finds
    /// the work done; a failure leaves the file as it was.
    async fn migrate(pool: &SqlitePool) -> Result<()> {
        let version = |row: (i64,)| row.0;
        if version(
            sqlx::query_as("PRAGMA user_version")
                .fetch_one(pool)
                .await?,
        ) >= SCHEMA_VERSION
        {
            return Ok(());
        }
        use crate::busy_retry::PoolWriteExt;
        let mut tx = pool.begin_immediate().await?;
        let found = version(
            sqlx::query_as("PRAGMA user_version")
                .fetch_one(&mut *tx)
                .await?,
        );
        if found < 1 {
            Self::baseline(&mut tx).await?;
        }
        if found < 2 {
            Self::session_origins(&mut tx).await?;
        }
        if found < 3 {
            Self::session_archive(&mut tx).await?;
        }
        if found < 4 {
            Self::session_confidential(&mut tx).await?;
        }
        if found < 5 {
            Self::session_confidential_brief(&mut tx).await?;
        }
        if found < 6 {
            Self::end_session_confidential(&mut tx).await?;
        }
        if found < SCHEMA_VERSION {
            sqlx::query(SET_SCHEMA_VERSION).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Version 6: the end of the confidential mark of versions 4 and 5,
    /// which Koda 0.8.3 had and no later one does. The mark, the brief and
    /// the brief's draft are emptied for every session, so a session that
    /// was marked is a session like any other. The three columns stay in
    /// the file, unread: dropping them would stop an older Koda from
    /// opening it.
    async fn end_session_confidential(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        sqlx::query(
            "UPDATE sessions
                SET confidential = 0, confidential_brief = NULL, confidential_brief_draft = NULL
              WHERE confidential != 0
                 OR confidential_brief IS NOT NULL
                 OR confidential_brief_draft IS NOT NULL",
        )
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Version 5: two columns for the confidential mark's brief
    /// (`confidential_brief`, `confidential_brief_draft`). Nothing reads
    /// them since version 6, which emptied them; they are still added, so
    /// every file has the same columns whichever version it started at.
    async fn session_confidential_brief(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        // Checked, like version 4's: a file whose version was lost may
        // have them already.
        for (column, add) in [
            (
                "confidential_brief",
                "ALTER TABLE sessions ADD COLUMN confidential_brief TEXT",
            ),
            (
                "confidential_brief_draft",
                "ALTER TABLE sessions ADD COLUMN confidential_brief_draft TEXT",
            ),
        ] {
            let present: Option<(String,)> =
                sqlx::query_as("SELECT name FROM pragma_table_info('sessions') WHERE name = ?")
                    .bind(column)
                    .fetch_optional(&mut *conn)
                    .await?;
            if present.is_none() {
                sqlx::query(add).execute(&mut *conn).await?;
            }
        }
        Ok(())
    }

    /// Version 4: a column for the confidential mark Koda 0.8.3 had
    /// (`confidential`). Nothing reads it since version 6, which set it
    /// back to 0 for every session; it is still added, like version 5's.
    async fn session_confidential(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        // Checked, like version 3's: a file whose version was lost may
        // have it already.
        let present: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('sessions') WHERE name = 'confidential'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if present.is_none() {
            sqlx::query("ALTER TABLE sessions ADD COLUMN confidential INTEGER NOT NULL DEFAULT 0")
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    /// Version 3: when a session was archived, as Codex's `threads` table
    /// keeps `archived_at`; `NULL` for one that isn't, which is every
    /// session from before it.
    async fn session_archive(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        // Checked, like version 2's: a file whose version was lost may
        // have it already.
        let present: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('sessions') WHERE name = 'archived_at'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if present.is_none() {
            sqlx::query("ALTER TABLE sessions ADD COLUMN archived_at TEXT")
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    /// Version 2: where a session came from, and its preview, on its own
    /// row, as Codex's `threads` table keeps them, so a list of sessions
    /// reads no messages. Sessions made before it have no origin recorded,
    /// which nothing later can tell; their previews and last-used times are
    /// filled in from their messages.
    async fn session_origins(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        // Checked, like the baseline's: a file whose version was lost
        // (copied by hand, say) may have them already.
        for (column, add) in [
            ("source", "ALTER TABLE sessions ADD COLUMN source TEXT"),
            (
                "originator",
                "ALTER TABLE sessions ADD COLUMN originator TEXT",
            ),
            (
                "koda_version",
                "ALTER TABLE sessions ADD COLUMN koda_version TEXT",
            ),
            (
                "forked_from_id",
                "ALTER TABLE sessions ADD COLUMN forked_from_id TEXT",
            ),
            (
                "parent_session_id",
                "ALTER TABLE sessions ADD COLUMN parent_session_id TEXT",
            ),
            (
                "ephemeral",
                "ALTER TABLE sessions ADD COLUMN ephemeral INTEGER NOT NULL DEFAULT 0",
            ),
            ("preview", "ALTER TABLE sessions ADD COLUMN preview TEXT"),
        ] {
            let present: Option<(String,)> =
                sqlx::query_as("SELECT name FROM pragma_table_info('sessions') WHERE name = ?")
                    .bind(column)
                    .fetch_optional(&mut *conn)
                    .await?;
            if present.is_none() {
                sqlx::query(add).execute(&mut *conn).await?;
            }
        }
        // A sub-agent's session already named its parent, in its metadata.
        sqlx::query(
            "UPDATE sessions SET
               parent_session_id = COALESCE(parent_session_id,
                 (SELECT p.value FROM session_metadata p
                   WHERE p.session_id = sessions.id AND p.key = 'parent_session')),
               source = COALESCE(source,
                 (SELECT 'subAgent' FROM session_metadata p
                   WHERE p.session_id = sessions.id AND p.key = 'parent_session'))",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE sessions SET
               preview = COALESCE(preview,
                 (SELECT substr(u.content, 1, 1000) FROM messages u
                   WHERE u.session_id = sessions.id AND u.role = 'user'
                   ORDER BY u.id LIMIT 1)),
               last_accessed_at = COALESCE(
                 last_accessed_at,
                 (SELECT MAX(m.created_at) FROM messages m WHERE m.session_id = sessions.id),
                 created_at)",
        )
        .execute(&mut *conn)
        .await?;
        // A folder's sessions, latest first, and every folder's.
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_sessions_root_recent \
             ON sessions(project_root, last_accessed_at DESC, id)",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_sessions_recent \
             ON sessions(last_accessed_at DESC, id)",
        )
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Version 1: everything up to Koda 0.7.12, as statements that check
    /// before they add, since a file from before versions were kept may be
    /// at any point along the way.
    async fn baseline(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                agent_name TEXT NOT NULL,
                project_root TEXT,
                last_accessed_at TEXT,
                title TEXT,
                mode TEXT,
                provider TEXT,
                base_url TEXT,
                model TEXT
            );",
        )
        .execute(&mut *conn)
        .await?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT,
                full_content TEXT,
                tool_calls TEXT,
                tool_call_id TEXT,
                prompt_tokens INTEGER,
                completion_tokens INTEGER,
                cache_read_tokens INTEGER,
                cache_creation_tokens INTEGER,
                thinking_tokens INTEGER,
                thinking_content TEXT,
                thinking_model TEXT,
                thinking_blocks TEXT,
                agent_name TEXT,
                compacted_at TEXT,
                completed_at DATETIME,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY(session_id) REFERENCES sessions(id)
            );",
        )
        .execute(&mut *conn)
        .await?;

        // Older databases predate this column.
        let has_thinking_blocks: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('messages') WHERE name = 'thinking_blocks'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if has_thinking_blocks.is_none() {
            sqlx::query("ALTER TABLE messages ADD COLUMN thinking_blocks TEXT")
                .execute(&mut *conn)
                .await?;
        }
        // A session's provider, endpoint and model choice, restored on
        // resume. Older sessions have none and resume on today's choice.
        for (column, add) in [
            ("provider", "ALTER TABLE sessions ADD COLUMN provider TEXT"),
            ("base_url", "ALTER TABLE sessions ADD COLUMN base_url TEXT"),
            ("model", "ALTER TABLE sessions ADD COLUMN model TEXT"),
        ] {
            let present: Option<(String,)> =
                sqlx::query_as("SELECT name FROM pragma_table_info('sessions') WHERE name = ?")
                    .bind(column)
                    .fetch_optional(&mut *conn)
                    .await?;
            if present.is_none() {
                sqlx::query(add).execute(&mut *conn).await?;
            }
        }
        // The model that wrote `thinking_content`, so it goes back to that
        // model only. Older rows have none and their reasoning isn't resent.
        let has_thinking_model: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('messages') WHERE name = 'thinking_model'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if has_thinking_model.is_none() {
            sqlx::query("ALTER TABLE messages ADD COLUMN thinking_model TEXT")
                .execute(&mut *conn)
                .await?;
        }

        // Images sent with a message (Read v2): JSON, `[{media_type,
        // base64}]`, replayed on every model call and after a resume. Older
        // rows have none; older Koda ignores the column.
        let has_images: Option<(String,)> =
            sqlx::query_as("SELECT name FROM pragma_table_info('messages') WHERE name = 'images'")
                .fetch_optional(&mut *conn)
                .await?;
        if has_images.is_none() {
            sqlx::query("ALTER TABLE messages ADD COLUMN images TEXT")
                .execute(&mut *conn)
                .await?;
        }

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_messages_session_id ON messages(session_id);")
            .execute(&mut *conn)
            .await?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_messages_role_id ON messages(role, id DESC);")
            .execute(&mut *conn)
            .await?;

        // Session-scoped key-value metadata (e.g. todo list).
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS session_metadata (
                session_id TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT NOT NULL,
                updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY(session_id, key),
                FOREIGN KEY(session_id) REFERENCES sessions(id)
            );",
        )
        .execute(&mut *conn)
        .await?;

        // `owned_files` fed the file tracker (#465), removed with the
        // `Delete` tool. Its rows only said which files `Delete` could remove
        // without asking. An older Koda recreates it empty if it needs it.
        sqlx::query("DROP TABLE IF EXISTS owned_files")
            .execute(&mut *conn)
            .await?;

        // Global key-value store (#693): replaces settings.toml and keys.toml.
        // Keys are namespaced by convention:
        //   - `setting:*`  — last-used provider, etc.
        //   - `apikey:*`   — API keys (GEMINI_API_KEY, etc.)
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS kv_store (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );",
        )
        .execute(&mut *conn)
        .await?;

        // Input history until the TUI kept its own `history.jsonl`; read once
        // to bring it over (`history_load`).
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS input_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                input TEXT NOT NULL,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP
            );",
        )
        .execute(&mut *conn)
        .await?;

        // Session events (#1108 P1b/P2a): non-message engine events that
        // matter for debugging — `EngineEvent::Info`, `ChildTaskUpdate`, and
        // sub-agent inner-trace lines. Pre-#1108 these were sink-only and
        // never reached the transcript export, leaving the reader unable
        // to tell what a bg sub-agent was doing during its wait window.
        //
        // `parent_tool_call_id` is set for sub-agent-emitted events so the
        // renderer can fold them under the parent's `InvokeAgent` tool
        // result. NULL for top-level events.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS session_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                payload TEXT NOT NULL,
                parent_tool_call_id TEXT,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY(session_id) REFERENCES sessions(id)
            );",
        )
        .execute(&mut *conn)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_session_events_session_id \
             ON session_events(session_id, id);",
        )
        .execute(&mut *conn)
        .await?;

        // Turn records (6h): each turn as a client saw it, written by the
        // client host and replayed when the session is resumed or read.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS turn_records (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                turn_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                payload TEXT NOT NULL,
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY(session_id) REFERENCES sessions(id)
            );",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_turn_records_session_id \
             ON turn_records(session_id, id);",
        )
        .execute(&mut *conn)
        .await?;

        // A session's goal (Codex's `thread_goals`).
        Self::migrate_goals(conn).await?;

        Ok(())
    }
}

impl Database {
    /// Load a page of messages older than `before_id` (for virtual scroll).
    ///
    /// Returns up to `limit` messages with `id < before_id`, ordered
    /// newest-first so the caller can reverse them for display.
    /// Only non-compacted messages are returned.
    pub async fn load_messages_before(
        &self,
        session_id: &str,
        before_id: i64,
        limit: i64,
    ) -> Result<Vec<Message>> {
        let rows: Vec<MessageRow> = sqlx::query_as(
            "SELECT id, session_id, role, content, full_content, tool_calls, tool_call_id,
                    prompt_tokens, completion_tokens,
                    cache_read_tokens, cache_creation_tokens, thinking_tokens, thinking_content, thinking_model, thinking_blocks, images,
                    created_at
             FROM messages
             WHERE session_id = ? AND id < ? AND compacted_at IS NULL
             ORDER BY id DESC
             LIMIT ?",
        )
        .bind(session_id)
        .bind(before_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        // Reverse to chronological order
        let mut messages: Vec<Message> = rows.into_iter().map(|r| r.into()).collect();
        messages.reverse();
        Ok(messages)
    }
}

// ── Row types ───────────────────────────────────────────────────────────

/// Internal row type for sqlx deserialization.
#[derive(sqlx::FromRow)]
pub(crate) struct MessageRow {
    pub id: i64,
    pub session_id: String,
    pub role: String,
    pub content: Option<String>,
    pub full_content: Option<String>,
    pub tool_calls: Option<String>,
    pub tool_call_id: Option<String>,
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_creation_tokens: Option<i64>,
    pub thinking_tokens: Option<i64>,
    pub thinking_content: Option<String>,
    pub thinking_model: Option<String>,
    pub thinking_blocks: Option<String>,
    pub images: Option<String>,
    pub created_at: Option<String>,
}

/// Session metadata for listing.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct SessionInfoRow {
    pub id: String,
    pub agent_name: String,
    pub created_at: String,
    pub title: Option<String>,
    pub mode: Option<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub preview: Option<String>,
    pub project_root: Option<String>,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub source: Option<String>,
    pub originator: Option<String>,
    pub forked_from_id: Option<String>,
    pub parent_session_id: Option<String>,
    pub ephemeral: bool,
    pub archived_unix: Option<i64>,
    pub sequence: i64,
}

impl From<SessionInfoRow> for SessionInfo {
    fn from(r: SessionInfoRow) -> Self {
        Self {
            id: r.id,
            agent_name: r.agent_name,
            created_at: r.created_at,
            title: r.title,
            mode: r.mode,
            created_unix: r.created_unix,
            updated_unix: r.updated_unix,
            preview: r.preview,
            project_root: r.project_root,
            provider: r.provider,
            base_url: r.base_url,
            model: r.model,
            source: r.source,
            originator: r.originator,
            forked_from_id: r.forked_from_id,
            parent_session_id: r.parent_session_id,
            ephemeral: r.ephemeral,
            archived_unix: r.archived_unix,
            sequence: r.sequence,
        }
    }
}

impl From<MessageRow> for Message {
    fn from(r: MessageRow) -> Self {
        Self {
            id: r.id,
            session_id: r.session_id,
            role: r.role.parse().unwrap_or(Role::User),
            content: r.content,
            full_content: r.full_content,
            tool_calls: r.tool_calls,
            tool_call_id: r.tool_call_id,
            prompt_tokens: r.prompt_tokens,
            completion_tokens: r.completion_tokens,
            cache_read_tokens: r.cache_read_tokens,
            cache_creation_tokens: r.cache_creation_tokens,
            thinking_tokens: r.thinking_tokens,
            thinking_content: r.thinking_content,
            thinking_model: r.thinking_model,
            thinking_blocks: r.thinking_blocks,
            images: r.images,
            created_at: r.created_at,
        }
    }
}

/// Internal row type for the `session_events` table (#1108 P1b/P2a).
#[derive(sqlx::FromRow)]
pub(crate) struct SessionEventRow {
    pub id: i64,
    pub session_id: String,
    pub kind: String,
    pub payload: String,
    pub parent_tool_call_id: Option<String>,
    pub created_at: Option<String>,
}

impl From<SessionEventRow> for SessionEvent {
    fn from(r: SessionEventRow) -> Self {
        Self {
            id: r.id,
            session_id: r.session_id,
            kind: r.kind,
            payload: r.payload,
            parent_tool_call_id: r.parent_tool_call_id,
            created_at: r.created_at,
        }
    }
}

// ── Global KV store (#693) ─────────────────────────────────────────────────────────

impl Database {
    /// Get a value from the global KV store.
    pub async fn kv_get(&self, key: &str) -> Result<Option<String>> {
        let row: Option<(String,)> = sqlx::query_as("SELECT value FROM kv_store WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|(v,)| v))
    }

    /// Set a value in the global KV store (upsert).
    pub async fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO kv_store (key, value, updated_at) VALUES (?, ?, CURRENT_TIMESTAMP)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = CURRENT_TIMESTAMP",
        )
        .bind(key)
        .bind(value)
        .execute_write(&self.pool)
        .await?;
        Ok(())
    }

    /// Delete a key from the global KV store.
    pub async fn kv_delete(&self, key: &str) -> Result<()> {
        sqlx::query("DELETE FROM kv_store WHERE key = ?")
            .bind(key)
            .execute_write(&self.pool)
            .await?;
        Ok(())
    }

    /// Get all KV entries matching a prefix (e.g. `"apikey:"`).
    pub async fn kv_list_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let pattern = format!("{prefix}%");
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM kv_store WHERE key LIKE ?")
                .bind(&pattern)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows)
    }
}

impl Database {
    /// The input history Koda kept here before the TUI kept its own file
    /// (`history.jsonl`, as Codex's TUI does), oldest first. Read once, to
    /// bring it over; nothing writes it any more.
    pub async fn history_load(&self) -> Result<Vec<String>> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT input FROM input_history ORDER BY id ASC")
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|(s,)| s).collect())
    }
}
