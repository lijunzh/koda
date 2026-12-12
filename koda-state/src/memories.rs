//! Generated memory state: what the background memory pipeline has
//! extracted from each past session, and the jobs that do the extracting.
//! Codex keeps the same two tables (`stage1_outputs`, `jobs`) with the same
//! claim, lease, retry and watermark rules
//! (`codex-rs/state/src/runtime/memories.rs`, its memories v2), in a
//! SQLite file of their own, and so does Koda.
//!
//! - **`stage1_outputs`**: one row per session, Codex's with "session" for
//!   "thread" and "rollout": the summary a model wrote of the session, a
//!   slug for a file name, the session's updated time the summary was made
//!   from (`source_updated_at`), and how often and when it was last used.
//!   A session extracted again replaces its row.
//! - **`jobs`**: one row per session for extraction (kind
//!   [`JOB_KIND_STAGE1`], keyed by the session's id). A claim sets it
//!   `running` under a random ownership token with a lease; only the
//!   holder of the token may finish it. A failure waits out a retry delay
//!   and uses up one of three tries; the tries and the delay start afresh
//!   when the session has changed since. A success records the session's
//!   updated time as the job's watermark, so the session isn't looked at
//!   again until it changes.
//!
//! **The file** is `memories_1.db` beside the sessions' database
//! ([`crate::sqlite::MEMORIES_DB`]), opened as Koda's other files are and
//! readable by its owner only, with its own schema version. It can be
//! deleted, and its rows rebuilt from the sessions, without touching them.
//! It is made when a pass first has a session to claim: until then, and
//! always with memories off, it doesn't exist, and nothing here creates it
//! to read from it or to clean it.
//!
//! **Two files, so no transaction spans a session and its memory.** What
//! keeps a deleted session's text out of memory instead:
//!
//! - Deleting a session removes its rows here right after the sessions'
//!   write ([`MemoryStore::forget_sessions`]).
//! - A claim reads the session's row after it has written the job, inside
//!   the job's transaction, and gives up when the session is gone or
//!   archived. A result is stored the same way: the session's row is read
//!   inside the transaction that stores it, and a result for a session
//!   that is gone is dropped with its job. Either the deletion was written
//!   before that read, and is seen; or its cleanup comes after the
//!   transaction, and removes what it wrote.
//! - A crash between the sessions' write and the cleanup leaves rows
//!   behind; every pass starts by removing rows whose session is gone
//!   ([`MemoryStore::forget_stale_sessions`]).
//!
//! Times are Unix seconds.
//!
//! The claim's SQL is adapted from Codex's `try_claim_stage1_job`, and the
//! tables from its `0001_memories.sql` (at 065e18b040, Apache-2.0; see
//! NOTICE).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use sqlx::Row as _;
use sqlx::sqlite::SqlitePool;

use crate::busy_retry::{PoolWriteExt as _, WriteQueryExt as _};
use crate::sqlite::MEMORIES_DB;

/// The kind of a job that extracts one session: Codex's.
pub const JOB_KIND_STAGE1: &str = "memory_stage1";

/// How many times a session's extraction may fail before it is left alone
/// until the session changes: Codex's.
const DEFAULT_RETRY_REMAINING: i64 = 3;

/// The file's schema version, kept in its `user_version`.
const SCHEMA_VERSION: i64 = 1;
/// Sets [`SCHEMA_VERSION`]; a pragma takes no bound value.
const SET_SCHEMA_VERSION: &str = "PRAGMA user_version = 1";

/// How many sessions one statement asks the sessions' database about.
const SESSIONS_PER_QUERY: usize = 500;

/// A session's updated time in Unix seconds, as `session/list` gives it.
const UPDATED_UNIX: &str =
    "CAST(strftime('%s', COALESCE(s.last_accessed_at, s.created_at)) AS INTEGER)";

/// What was extracted from one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage1Output {
    /// The session.
    pub session_id: String,
    /// The session's updated time the summary was made from.
    pub source_updated_at: i64,
    /// The summary.
    pub session_summary: String,
    /// A short name for the summary's file, when the model gave one.
    pub session_slug: Option<String>,
    /// When it was generated.
    pub generated_at: i64,
    /// How many times it has been used; `None` for never.
    pub usage_count: Option<i64>,
    /// When it was last used.
    pub last_usage: Option<i64>,
}

/// A session claimed for extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage1JobClaim {
    /// The session.
    pub session_id: String,
    /// Its updated time when it was claimed: what a result is stored as
    /// made from.
    pub source_updated_at: i64,
    /// What finishing the job takes.
    pub ownership_token: String,
}

/// A session's extraction job, as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage1Job {
    /// `running`, `done`, `error`, or `pending` for one given back.
    pub status: String,
    /// The tries it has left.
    pub retry_remaining: i64,
    /// Why it last failed.
    pub last_error: Option<String>,
    /// The session's updated time it last succeeded at.
    pub last_success_watermark: Option<i64>,
}

/// What came of trying to claim one session's extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage1JobClaimOutcome {
    /// Claimed, under this token.
    Claimed {
        /// What finishing the job takes.
        ownership_token: String,
    },
    /// What is stored is at least as new as the session.
    SkippedUpToDate,
    /// Another claim holds it, or as many jobs are running as may.
    SkippedRunning,
    /// It failed and its retry time hasn't come.
    SkippedRetryBackoff,
    /// It failed as often as it may; it waits for the session to change.
    SkippedRetryExhausted,
    /// The session may not be extracted from: it is gone or archived.
    SkippedIneligible,
}

/// Which sessions a pass may claim.
#[derive(Debug, Clone, Copy)]
pub struct Stage1ClaimParams<'a> {
    /// The most sessions to look at.
    pub scan_limit: usize,
    /// The most to claim in this call.
    pub max_claimed: usize,
    /// The most jobs that may run at once across every Koda on this
    /// store: Codex's is the number a pass claims.
    pub max_running: usize,
    /// How many days back a session may have last changed.
    pub max_age_days: i64,
    /// How many hours a session must have been left alone.
    pub min_idle_hours: i64,
    /// The [`crate::session_store::source`]s extracted from.
    pub allowed_sources: &'a [&'a str],
    /// How long a claim holds.
    pub lease_seconds: i64,
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Generated memory: the store of what was extracted, and of its jobs,
/// beside a sessions' database. Cheap to clone; the clones share the
/// file's connections.
#[derive(Debug, Clone)]
pub struct MemoryStore {
    /// The folder the file is in: the sessions' database's.
    folder: Arc<PathBuf>,
    /// The file's connections, once it has been opened.
    pool: Arc<tokio::sync::OnceCell<SqlitePool>>,
    /// The sessions' database, read to see which sessions are due and
    /// what has become of one.
    sessions: SqlitePool,
}

impl MemoryStore {
    /// The store whose file is in `folder`, for the sessions in
    /// `sessions`. Opens nothing.
    pub(crate) fn beside(folder: &Path, sessions: SqlitePool) -> Self {
        Self {
            folder: Arc::new(folder.to_path_buf()),
            pool: Arc::default(),
            sessions,
        }
    }

    /// Where the file is, or will be.
    pub fn path(&self) -> PathBuf {
        self.folder.join(MEMORIES_DB.filename)
    }

    /// The file's connections, making the file if there is none: for a
    /// pass that has a session to claim.
    async fn open(&self) -> Result<&SqlitePool> {
        self.pool
            .get_or_try_init(|| async {
                let pool = MEMORIES_DB.open_beside(&self.folder).await?;
                crate::busy_retry::retry_on_busy(|| migrate(&pool)).await?;
                Ok(pool)
            })
            .await
    }

    /// The file's connections if the file exists, and `None`, with
    /// nothing made, if it doesn't: for reading and for cleaning up.
    async fn existing(&self) -> Result<Option<&SqlitePool>> {
        if !self.pool.initialized() && !self.path().exists() {
            return Ok(None);
        }
        self.open().await.map(Some)
    }

    /// Claim the sessions a pass extracts from, the most recently updated
    /// first, `max_claimed` at most and none while `max_running` jobs run.
    ///
    /// As Codex does across its two files: the sessions' database gives
    /// the sessions that may be extracted from, newest first up to
    /// `scan_limit`, and each is then checked against this store and
    /// claimed ([`Self::try_claim_stage1_job`]), which another Koda may
    /// win. A session may be extracted from when it is a person's own and
    /// kept: its source is one of `allowed_sources`, and it is not
    /// ephemeral, not a sub-agent's and not archived; it has a preview
    /// (someone said something in it); it isn't `current`,
    /// the session whose turn started the pass; and it was last updated
    /// within `max_age_days` and at least `min_idle_hours` ago. `worker`
    /// names the claimant in the job's row.
    ///
    /// With no such session nothing is opened, so a store that was never
    /// needed has no file.
    pub async fn claim_stage1_jobs(
        &self,
        current: Option<&str>,
        worker: &str,
        params: Stage1ClaimParams<'_>,
    ) -> Result<Vec<Stage1JobClaim>> {
        let Stage1ClaimParams {
            scan_limit,
            max_claimed,
            max_running,
            max_age_days,
            min_idle_hours,
            allowed_sources,
            lease_seconds,
        } = params;
        if scan_limit == 0 || max_claimed == 0 || allowed_sources.is_empty() {
            return Ok(Vec::new());
        }
        let now = now();
        let max_age_cutoff = now.saturating_sub(max_age_days.max(0).saturating_mul(86_400));
        let idle_cutoff = now.saturating_sub(min_idle_hours.max(0).saturating_mul(3_600));

        let mut sql = sqlx::QueryBuilder::<sqlx::Sqlite>::new(format!(
            "SELECT s.id, {UPDATED_UNIX} AS updated_unix
               FROM sessions s
              WHERE s.archived_at IS NULL
                AND s.ephemeral = 0
                AND s.parent_session_id IS NULL
                AND s.preview <> ''
                AND s.source IN ("
        ));
        let mut sources = sql.separated(", ");
        for source in allowed_sources {
            sources.push_bind(*source);
        }
        sql.push(")");
        if let Some(current) = current {
            sql.push(" AND s.id != ").push_bind(current);
        }
        sql.push(format!(" AND {UPDATED_UNIX} >= "))
            .push_bind(max_age_cutoff);
        sql.push(format!(" AND {UPDATED_UNIX} <= "))
            .push_bind(idle_cutoff);
        sql.push(" ORDER BY updated_unix DESC, s.rowid DESC LIMIT ");
        sql.push_bind(i64::try_from(scan_limit).unwrap_or(i64::MAX));
        let listed: Vec<(String, i64)> = sql.build_query_as().fetch_all(&self.sessions).await?;
        if listed.is_empty() {
            return Ok(Vec::new());
        }

        let pool = self.open().await?;
        let mut claimed = Vec::new();
        for (session_id, updated_unix) in listed {
            if claimed.len() >= max_claimed {
                break;
            }
            // Read before the claim's write transaction: most sessions
            // listed are done already.
            if up_to_date(pool, &session_id, updated_unix).await? {
                continue;
            }
            let outcome = self
                .try_claim_stage1_job(
                    &session_id,
                    worker,
                    updated_unix,
                    lease_seconds,
                    max_running,
                )
                .await?;
            if let Stage1JobClaimOutcome::Claimed { ownership_token } = outcome {
                claimed.push(Stage1JobClaim {
                    session_id,
                    source_updated_at: updated_unix,
                    ownership_token,
                });
            }
        }
        Ok(claimed)
    }

    /// Try to claim session `session_id`'s extraction as it stood at
    /// `source_updated_at`, for `lease_seconds`.
    ///
    /// One transaction on this store. Nothing is claimed when what is
    /// stored, or the job's watermark, is at least as new as
    /// `source_updated_at`. Otherwise the job's row is made or taken over
    /// as `running`, unless:
    ///
    /// - `max_running_jobs` extraction jobs already run under a live lease;
    /// - this one runs under a live lease;
    /// - it failed and its retry time hasn't come, or it has no tries
    ///   left. Either is waived when `source_updated_at` is newer than the
    ///   job's last input, and the tries start again at three.
    ///
    /// Before the claim is committed the session's own row is read, and
    /// the claim is given up for a session that is gone or archived
    /// (Koda's check; see the module's notes on two files).
    pub async fn try_claim_stage1_job(
        &self,
        session_id: &str,
        worker: &str,
        source_updated_at: i64,
        lease_seconds: i64,
        max_running_jobs: usize,
    ) -> Result<Stage1JobClaimOutcome> {
        let now = now();
        let lease_until = now.saturating_add(lease_seconds.max(0));
        let max_running_jobs = i64::try_from(max_running_jobs).unwrap_or(i64::MAX);
        let ownership_token = uuid::Uuid::new_v4().to_string();

        let pool = self.open().await?;
        let mut tx = pool.begin_immediate().await?;

        if stage1_up_to_date(&mut tx, session_id, source_updated_at).await? {
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::SkippedUpToDate);
        }

        let claim = Stage1Claim {
            session_id,
            worker,
            ownership_token: &ownership_token,
            now,
            lease_until,
            source_updated_at,
            max_running_jobs,
        };
        if claim.insert(&mut tx).await? > 0 {
            // After the job is written and before it is committed: a
            // deletion written before this read is seen here, and the
            // cleanup of one written after it waits for this transaction
            // and removes the job.
            if self.session_state(session_id).await? != SessionState::Extractable {
                tx.rollback().await?;
                return Ok(Stage1JobClaimOutcome::SkippedIneligible);
            }
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::Claimed { ownership_token });
        }

        stage1_skip_reason(tx, session_id, now).await
    }

    /// Finish a claimed job with what was extracted: the job is `done`
    /// with its watermark at the claim's input, and the session's row is
    /// stored, replacing an older one. `false`, with nothing stored, when
    /// `ownership_token` no longer holds the job (another claim took it
    /// over after its lease ran out, or the session's cleanup removed
    /// it), or when the session is gone by now: its row is read before the
    /// result is committed, and then its job goes too. A session archived
    /// meanwhile keeps its result.
    pub async fn mark_stage1_job_succeeded(
        &self,
        session_id: &str,
        ownership_token: &str,
        source_updated_at: i64,
        session_summary: &str,
        session_slug: Option<&str>,
    ) -> Result<bool> {
        let now = now();
        let pool = self.open().await?;
        let mut tx = pool.begin_immediate().await?;
        if !finish_owned(&mut tx, session_id, ownership_token, now).await? {
            tx.commit().await?;
            return Ok(false);
        }
        if self.session_state(session_id).await? == SessionState::Gone {
            forget(&mut tx, session_id).await?;
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO stage1_outputs (
                 session_id, source_updated_at, session_summary, session_slug, generated_at
             ) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET
                 source_updated_at = excluded.source_updated_at,
                 session_summary = excluded.session_summary,
                 session_slug = excluded.session_slug,
                 generated_at = excluded.generated_at
              WHERE excluded.source_updated_at >= stage1_outputs.source_updated_at",
        )
        .bind(session_id)
        .bind(source_updated_at)
        .bind(session_summary)
        .bind(session_slug)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Finish a claimed job that found nothing worth keeping: the job is
    /// `done` with its watermark at the claim's input, so the session
    /// isn't asked about again until it changes, and a row stored for it
    /// earlier is removed. `false` when `ownership_token` no longer holds
    /// the job.
    pub async fn mark_stage1_job_succeeded_no_output(
        &self,
        session_id: &str,
        ownership_token: &str,
    ) -> Result<bool> {
        let pool = self.open().await?;
        let mut tx = pool.begin_immediate().await?;
        if !finish_owned(&mut tx, session_id, ownership_token, now()).await? {
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM stage1_outputs WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Fail a claimed job: it is `error` with `failure_reason`, one try
    /// fewer, and not claimed again for `retry_delay_seconds`. `false`
    /// when `ownership_token` no longer holds the job.
    pub async fn mark_stage1_job_failed(
        &self,
        session_id: &str,
        ownership_token: &str,
        failure_reason: &str,
        retry_delay_seconds: i64,
    ) -> Result<bool> {
        let now = now();
        let failed = sqlx::query(
            "UPDATE jobs
                SET status = 'error',
                    finished_at = ?,
                    lease_until = NULL,
                    retry_at = ?,
                    retry_remaining = retry_remaining - 1,
                    last_error = ?
              WHERE kind = ? AND job_key = ?
                AND status = 'running' AND ownership_token = ?",
        )
        .bind(now)
        .bind(now.saturating_add(retry_delay_seconds.max(0)))
        .bind(failure_reason)
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .bind(ownership_token)
        .execute_write(self.open().await?)
        .await?
        .rows_affected();
        Ok(failed > 0)
    }

    /// Give a claimed job back unfinished, for a pass that was stopped
    /// before its model answered: the job is `pending`, with its tries
    /// and no retry delay, so the next pass may claim it at once. Koda's
    /// own; Codex leaves a stopped job's lease to run out. `false` when
    /// `ownership_token` no longer holds the job.
    pub async fn release_stage1_job(
        &self,
        session_id: &str,
        ownership_token: &str,
    ) -> Result<bool> {
        let released = sqlx::query(
            "UPDATE jobs
                SET status = 'pending', finished_at = ?, lease_until = NULL
              WHERE kind = ? AND job_key = ?
                AND status = 'running' AND ownership_token = ?",
        )
        .bind(now())
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .bind(ownership_token)
        .execute_write(self.open().await?)
        .await?
        .rows_affected();
        Ok(released > 0)
    }

    /// What was extracted from session `session_id`, if anything is
    /// stored. The caller checks the session's mark before it uses it.
    pub async fn stage1_output(&self, session_id: &str) -> Result<Option<Stage1Output>> {
        let Some(pool) = self.existing().await? else {
            return Ok(None);
        };
        let row = sqlx::query(
            "SELECT session_id, source_updated_at, session_summary, session_slug,
                    generated_at, usage_count, last_usage
               FROM stage1_outputs WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
        row.map(|row| {
            Ok(Stage1Output {
                session_id: row.try_get("session_id")?,
                source_updated_at: row.try_get("source_updated_at")?,
                session_summary: row.try_get("session_summary")?,
                session_slug: row.try_get("session_slug")?,
                generated_at: row.try_get("generated_at")?,
                usage_count: row.try_get("usage_count")?,
                last_usage: row.try_get("last_usage")?,
            })
        })
        .transpose()
    }

    /// Session `session_id`'s extraction job, if it has one.
    pub async fn stage1_job(&self, session_id: &str) -> Result<Option<Stage1Job>> {
        let Some(pool) = self.existing().await? else {
            return Ok(None);
        };
        let row = sqlx::query(
            "SELECT status, retry_remaining, last_error, last_success_watermark
               FROM jobs WHERE kind = ? AND job_key = ?",
        )
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
        row.map(|row| {
            Ok(Stage1Job {
                status: row.try_get("status")?,
                retry_remaining: row.try_get("retry_remaining")?,
                last_error: row.try_get("last_error")?,
                last_success_watermark: row.try_get("last_success_watermark")?,
            })
        })
        .transpose()
    }

    /// Remove up to `limit` stored rows not used for `max_unused_days`,
    /// the stalest first: by when each was last used, or by its session's
    /// updated time when it never was. The jobs' watermarks stay, so a
    /// pruned session isn't extracted again until it changes. Returns how
    /// many went; none, with no file made, when there is no file.
    pub async fn prune_stage1_outputs_for_retention(
        &self,
        max_unused_days: i64,
        limit: usize,
    ) -> Result<usize> {
        if limit == 0 {
            return Ok(0);
        }
        let Some(pool) = self.existing().await? else {
            return Ok(0);
        };
        let cutoff = now().saturating_sub(max_unused_days.max(0).saturating_mul(86_400));
        let pruned = sqlx::query(
            "DELETE FROM stage1_outputs
              WHERE session_id IN (
                  SELECT session_id FROM stage1_outputs
                   WHERE COALESCE(last_usage, source_updated_at) < ?
                   ORDER BY COALESCE(last_usage, source_updated_at) ASC,
                            source_updated_at ASC, session_id ASC
                   LIMIT ?
              )",
        )
        .bind(cutoff)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .execute_write(pool)
        .await?
        .rows_affected();
        Ok(usize::try_from(pruned).unwrap_or(usize::MAX))
    }

    /// Remove what was extracted from `sessions`, and their jobs, so a
    /// claim still running on one stores nothing: for sessions just
    /// deleted or rewound. With no file there is nothing to remove, and
    /// none is made.
    pub async fn forget_sessions(&self, sessions: &[&str]) -> Result<()> {
        if sessions.is_empty() {
            return Ok(());
        }
        let Some(pool) = self.existing().await? else {
            return Ok(());
        };
        let mut tx = pool.begin_immediate().await?;
        for session_id in sessions {
            forget(&mut tx, session_id).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// [`Self::forget_sessions`] after the sessions' own write has been
    /// committed. That write stands whatever happens here, so a failure is
    /// logged, not returned: the next pass's
    /// [`Self::forget_stale_sessions`] removes what is left.
    pub(crate) async fn forget_after_write(&self, sessions: &[&str]) {
        if let Err(e) = self.forget_sessions(sessions).await {
            tracing::warn!(
                "couldn't remove {} session(s)' memory rows; the next memory pass will: {e:#}",
                sessions.len()
            );
        }
    }

    /// Remove the rows of every session that is gone by now: what a crash
    /// between a session's deletion and its cleanup left behind. Every
    /// pass starts with it. Returns how many sessions' rows went; none,
    /// with no file made, when there is no file.
    pub async fn forget_stale_sessions(&self) -> Result<usize> {
        let Some(pool) = self.existing().await? else {
            return Ok(0);
        };
        let known: Vec<(String,)> = sqlx::query_as(
            "SELECT session_id FROM stage1_outputs
             UNION
             SELECT job_key FROM jobs WHERE kind = ?",
        )
        .bind(JOB_KIND_STAGE1)
        .fetch_all(pool)
        .await?;
        let mut stale: Vec<&str> = Vec::new();
        for ids in known.chunks(SESSIONS_PER_QUERY) {
            let mut sql =
                sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT id FROM sessions WHERE id IN (");
            let mut list = sql.separated(", ");
            for (id,) in ids {
                list.push_bind(id.as_str());
            }
            sql.push(")");
            let kept: Vec<(String,)> = sql.build_query_as().fetch_all(&self.sessions).await?;
            let kept: std::collections::HashSet<&str> =
                kept.iter().map(|(id,)| id.as_str()).collect();
            stale.extend(
                ids.iter()
                    .map(|(id,)| id.as_str())
                    .filter(|id| !kept.contains(id)),
            );
        }
        // Each read again as its rows go.
        let mut forgotten = 0;
        for session_id in stale {
            let mut tx = pool.begin_immediate().await?;
            if self.session_state(session_id).await? == SessionState::Gone {
                forget(&mut tx, session_id).await?;
                forgotten += 1;
            }
            tx.commit().await?;
        }
        Ok(forgotten)
    }

    /// What has become of session `session_id`, by its own row.
    async fn session_state(&self, session_id: &str) -> Result<SessionState> {
        let row: Option<(bool,)> =
            sqlx::query_as("SELECT archived_at IS NOT NULL FROM sessions WHERE id = ?")
                .bind(session_id)
                .fetch_optional(&self.sessions)
                .await?;
        Ok(match row {
            None => SessionState::Gone,
            Some((true,)) => SessionState::Archived,
            Some((false,)) => SessionState::Extractable,
        })
    }
}

/// What a stage-1 claim writes: the inputs of the `jobs` upsert.
struct Stage1Claim<'a> {
    session_id: &'a str,
    worker: &'a str,
    ownership_token: &'a str,
    now: i64,
    lease_until: i64,
    source_updated_at: i64,
    max_running_jobs: i64,
}

impl Stage1Claim<'_> {
    /// Upsert the job as running under this claim, unless a skip rule holds.
    /// Returns the rows written: none when the claim was refused.
    async fn insert(&self, tx: &mut sqlx::SqliteConnection) -> Result<u64> {
        let Self {
            session_id,
            worker,
            ownership_token,
            now,
            lease_until,
            source_updated_at,
            max_running_jobs,
        } = *self;
        Ok(sqlx::query(
            "INSERT INTO jobs (
             kind, job_key, status, worker_id, ownership_token, started_at,
             finished_at, lease_until, retry_at, retry_remaining, last_error,
             input_watermark, last_success_watermark
         )
         SELECT ?, ?, 'running', ?, ?, ?, NULL, ?, NULL, ?, NULL, ?, NULL
          WHERE (
              SELECT COUNT(*) FROM jobs
               WHERE kind = ?
                 AND status = 'running'
                 AND lease_until IS NOT NULL
                 AND lease_until > ?
          ) < ?
         ON CONFLICT(kind, job_key) DO UPDATE SET
             status = 'running',
             worker_id = excluded.worker_id,
             ownership_token = excluded.ownership_token,
             started_at = excluded.started_at,
             finished_at = NULL,
             lease_until = excluded.lease_until,
             retry_at = NULL,
             retry_remaining = CASE
                 WHEN excluded.input_watermark > COALESCE(jobs.input_watermark, -1)
                     THEN ?
                 ELSE jobs.retry_remaining
             END,
             last_error = NULL,
             input_watermark = excluded.input_watermark
          WHERE (jobs.status != 'running'
                 OR jobs.lease_until IS NULL
                 OR jobs.lease_until <= excluded.started_at)
            AND (jobs.retry_at IS NULL
                 OR jobs.retry_at <= excluded.started_at
                 OR excluded.input_watermark > COALESCE(jobs.input_watermark, -1))
            AND (jobs.retry_remaining > 0
                 OR excluded.input_watermark > COALESCE(jobs.input_watermark, -1))
            AND (
                SELECT COUNT(*) FROM jobs AS running_jobs
                 WHERE running_jobs.kind = excluded.kind
                   AND running_jobs.status = 'running'
                   AND running_jobs.lease_until IS NOT NULL
                   AND running_jobs.lease_until > excluded.started_at
                   AND running_jobs.job_key != excluded.job_key
            ) < ?",
        )
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .bind(worker)
        .bind(ownership_token)
        .bind(now)
        .bind(lease_until)
        .bind(DEFAULT_RETRY_REMAINING)
        .bind(source_updated_at)
        .bind(JOB_KIND_STAGE1)
        .bind(now)
        .bind(max_running_jobs)
        .bind(DEFAULT_RETRY_REMAINING)
        .bind(max_running_jobs)
        .execute(&mut *tx)
        .await?
        .rows_affected())
    }
}

/// A stage-1 result at or past `source_updated_at` is stored, or the job's
/// last success covered it.
async fn stage1_up_to_date(
    tx: &mut sqlx::SqliteConnection,
    session_id: &str,
    source_updated_at: i64,
) -> Result<bool> {
    let stored: Option<(i64,)> =
        sqlx::query_as("SELECT source_updated_at FROM stage1_outputs WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if stored.is_some_and(|(stored,)| stored >= source_updated_at) {
        return Ok(true);
    }
    let watermark: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT last_success_watermark FROM jobs WHERE kind = ? AND job_key = ?")
            .bind(JOB_KIND_STAGE1)
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    Ok(watermark.is_some_and(|(mark,)| mark.is_some_and(|mark| mark >= source_updated_at)))
}

/// Why no claim was made, from the job's row as it stands. Commits `tx`.
async fn stage1_skip_reason(
    mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
    session_id: &str,
    now: i64,
) -> Result<Stage1JobClaimOutcome> {
    let job =
        sqlx::query("SELECT retry_at, retry_remaining FROM jobs WHERE kind = ? AND job_key = ?")
            .bind(JOB_KIND_STAGE1)
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?;
    tx.commit().await?;
    if let Some(job) = job {
        let retry_at: Option<i64> = job.try_get("retry_at")?;
        let retry_remaining: i64 = job.try_get("retry_remaining")?;
        if retry_remaining <= 0 {
            return Ok(Stage1JobClaimOutcome::SkippedRetryExhausted);
        }
        if retry_at.is_some_and(|retry_at| retry_at > now) {
            return Ok(Stage1JobClaimOutcome::SkippedRetryBackoff);
        }
    }
    Ok(Stage1JobClaimOutcome::SkippedRunning)
}

/// What a session's own row says of it, for this store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionState {
    /// Deleted: nothing of it is kept.
    Gone,
    /// Archived: it isn't claimed, and what was extracted stays.
    Archived,
    /// None of those.
    Extractable,
}

/// Bring a new file to [`SCHEMA_VERSION`], as the sessions' database
/// brings itself to its own: checked again inside the write transaction,
/// so two Kodas making the file at once take turns.
async fn migrate(pool: &SqlitePool) -> Result<()> {
    let (version,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(pool)
        .await?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    let mut tx = pool.begin_immediate().await?;
    let (found,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(&mut *tx)
        .await?;
    if found < 1 {
        for statement in [
            "CREATE TABLE IF NOT EXISTS stage1_outputs (
                session_id TEXT PRIMARY KEY NOT NULL,
                source_updated_at INTEGER NOT NULL,
                session_summary TEXT NOT NULL,
                session_slug TEXT,
                generated_at INTEGER NOT NULL,
                usage_count INTEGER,
                last_usage INTEGER
            )",
            "CREATE INDEX IF NOT EXISTS idx_stage1_outputs_source_updated_at
                ON stage1_outputs(source_updated_at DESC, session_id DESC)",
            "CREATE TABLE IF NOT EXISTS jobs (
                kind TEXT NOT NULL,
                job_key TEXT NOT NULL,
                status TEXT NOT NULL,
                worker_id TEXT,
                ownership_token TEXT,
                started_at INTEGER,
                finished_at INTEGER,
                lease_until INTEGER,
                retry_at INTEGER,
                retry_remaining INTEGER NOT NULL,
                last_error TEXT,
                input_watermark INTEGER,
                last_success_watermark INTEGER,
                PRIMARY KEY (kind, job_key)
            )",
            "CREATE INDEX IF NOT EXISTS idx_jobs_kind_status_retry_lease
                ON jobs(kind, status, retry_at, lease_until)",
        ] {
            sqlx::query(statement).execute(&mut *tx).await?;
        }
    }
    if found < SCHEMA_VERSION {
        sqlx::query(SET_SCHEMA_VERSION).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Whether what is stored for session `session_id`, or its job's
/// watermark, is at least as new as `source_updated_at`.
async fn up_to_date(pool: &SqlitePool, session_id: &str, source_updated_at: i64) -> Result<bool> {
    let stored: Option<(i64,)> =
        sqlx::query_as("SELECT source_updated_at FROM stage1_outputs WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(pool)
            .await?;
    if stored.is_some_and(|(stored,)| stored >= source_updated_at) {
        return Ok(true);
    }
    let watermark: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT last_success_watermark FROM jobs WHERE kind = ? AND job_key = ?")
            .bind(JOB_KIND_STAGE1)
            .bind(session_id)
            .fetch_optional(pool)
            .await?;
    Ok(watermark.is_some_and(|(mark,)| mark.is_some_and(|mark| mark >= source_updated_at)))
}

/// Remove session `session_id`'s stored row and its job.
async fn forget(conn: &mut sqlx::SqliteConnection, session_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM stage1_outputs WHERE session_id = ?")
        .bind(session_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM jobs WHERE kind = ? AND job_key = ?")
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Mark session `session_id`'s running job `done`, with its watermark at
/// the claim's input, if `ownership_token` holds it. Whether it did.
async fn finish_owned(
    conn: &mut sqlx::SqliteConnection,
    session_id: &str,
    ownership_token: &str,
    now: i64,
) -> Result<bool> {
    let finished = sqlx::query(
        "UPDATE jobs
            SET status = 'done',
                finished_at = ?,
                lease_until = NULL,
                last_error = NULL,
                last_success_watermark = input_watermark
          WHERE kind = ? AND job_key = ?
            AND status = 'running' AND ownership_token = ?",
    )
    .bind(now)
    .bind(JOB_KIND_STAGE1)
    .bind(session_id)
    .bind(ownership_token)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(finished > 0)
}

#[cfg(test)]
mod tests;
