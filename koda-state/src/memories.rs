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
//! **Consolidation** is one more job in `jobs`, a single row for the whole
//! store (kind [`JOB_KIND_CONSOLIDATE_GLOBAL`]): claimed under a token with
//! a lease its holder keeps alive, not claimed again for six hours after a
//! success or for its retry delay after a failure. What it takes is chosen
//! from `stage1_outputs` ([`MemoryStore::consolidation_selection`]), and a
//! success records which rows it took (`selected_for_phase2`, with the
//! `source_updated_at` each had), as Codex does: a row in the last
//! selection isn't pruned. Storing or removing a summary enqueues the job,
//! which ends a failure's wait and leaves a cooldown, as in Codex; Koda's
//! own is that removing a session's row the last consolidation took ends
//! the cooldown too, so what was made from it isn't kept six hours more.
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
//! keeps a deleted or confidential session's text out of memory instead:
//!
//! - Deleting a session, or marking it confidential, removes its rows
//!   here right after the sessions' write ([`MemoryStore::forget_sessions`]).
//! - A claim reads the session's row after it has written the job, inside
//!   the job's transaction, and gives up when the session is gone, archived
//!   or confidential. A result is stored the same way: the session's row is
//!   read inside the transaction that stores it, and a result for a
//!   session that is gone or confidential is dropped with its job. Either
//!   the mark was written before that read, and is seen; or its cleanup
//!   comes after the transaction, and removes what it wrote.
//! - A crash between the sessions' write and the cleanup leaves rows
//!   behind; every pass starts by removing rows whose session is gone or
//!   confidential ([`MemoryStore::forget_stale_sessions`]).
//! - The selection for a consolidation reads each chosen session's row
//!   again and drops and removes one that is gone or confidential, as
//!   Codex's selection checks a thread's memory mode: this file alone
//!   can't say. Whatever reads summaries later (the read path) must too.
//!
//! Times are Unix seconds.
//!
//! The claims' SQL is adapted from Codex's `try_claim_stage1_job` and
//! `try_claim_global_phase2_job`, the selection from its
//! `get_phase2_input_selection`, and the tables from its
//! `0001_memories.sql` (at 065e18b040, Apache-2.0; see NOTICE).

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
const SCHEMA_VERSION: i64 = 2;
/// Sets [`SCHEMA_VERSION`]; a pragma takes no bound value.
const SET_SCHEMA_VERSION: &str = "PRAGMA user_version = 2";

/// The kind of the one job that consolidates the whole store: Codex's.
pub const JOB_KIND_CONSOLIDATE_GLOBAL: &str = "memory_consolidate_global";

/// The key of that job's row: Codex's.
const CONSOLIDATION_JOB_KEY: &str = "global";

/// How long after a consolidation that succeeded, with or without
/// changes, the next may start: Codex's six hours.
pub const CONSOLIDATION_COOLDOWN_SECONDS: i64 = 6 * 60 * 60;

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

/// A summary a consolidation takes, with what its session's row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedOutput {
    /// The summary.
    pub output: Stage1Output,
    /// The folder the session ran in, when recorded.
    pub cwd: Option<String>,
    /// When the session was made.
    pub created_at: i64,
}

/// What came of trying to claim the consolidation job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsolidationClaimOutcome {
    /// Claimed, under this token.
    Claimed {
        /// What finishing the job takes.
        ownership_token: String,
        /// The newest session time enqueued so far: bookkeeping, as in
        /// Codex.
        input_watermark: i64,
    },
    /// It failed and its retry time hasn't come.
    SkippedRetryUnavailable,
    /// It succeeded within the cooldown.
    SkippedCooldown,
    /// Another claim holds it.
    SkippedRunning,
    /// There is no store: nothing was ever extracted, so there is nothing
    /// to consolidate, and no file is made to say so. Koda's own.
    SkippedNothingStored,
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
    /// The session may not be extracted from: it is gone, archived or
    /// confidential.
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

    /// The folder the store's own folder is in: Koda's config folder,
    /// where the memory made from this store is kept, so every Koda on
    /// one store has one memory folder.
    pub fn home(&self) -> Option<PathBuf> {
        self.folder.parent().map(Path::to_path_buf)
    }

    /// The sessions a consolidation agent ran in that are still stored:
    /// each is deleted as its agent ends, so these were left by a Koda
    /// that stopped mid-run. For the next consolidation to delete.
    pub async fn consolidation_agent_sessions(&self) -> Result<Vec<String>> {
        let ids: Vec<(String,)> = sqlx::query_as("SELECT id FROM sessions WHERE source = ?")
            .bind(crate::session_store::source::MEMORY_CONSOLIDATION)
            .fetch_all(&self.sessions)
            .await?;
        Ok(ids.into_iter().map(|(id,)| id).collect())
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
    /// ephemeral, not a sub-agent's, not archived and not confidential; it
    /// has a preview (someone said something in it); it isn't `current`,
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
                AND s.confidential = 0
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
    /// the claim is given up for a session that is gone, archived or
    /// confidential (Koda's check; see the module's notes on two files).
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

        let stored: Option<(i64,)> =
            sqlx::query_as("SELECT source_updated_at FROM stage1_outputs WHERE session_id = ?")
                .bind(session_id)
                .fetch_optional(&mut *tx)
                .await?;
        if stored.is_some_and(|(stored,)| stored >= source_updated_at) {
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::SkippedUpToDate);
        }
        let watermark: Option<(Option<i64>,)> = sqlx::query_as(
            "SELECT last_success_watermark FROM jobs WHERE kind = ? AND job_key = ?",
        )
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?;
        if watermark.is_some_and(|(mark,)| mark.is_some_and(|mark| mark >= source_updated_at)) {
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::SkippedUpToDate);
        }

        let claimed = sqlx::query(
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
        .bind(&ownership_token)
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
        .rows_affected();
        if claimed > 0 {
            // After the job is written and before it is committed: a mark
            // set before this read is seen here, and the cleanup of one
            // set after it waits for this transaction and removes the job.
            if self.session_state(session_id).await? != SessionState::Extractable {
                tx.rollback().await?;
                return Ok(Stage1JobClaimOutcome::SkippedIneligible);
            }
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::Claimed { ownership_token });
        }

        // Why not, from the row as it stands.
        let job = sqlx::query(
            "SELECT retry_at, retry_remaining FROM jobs WHERE kind = ? AND job_key = ?",
        )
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

    /// Finish a claimed job with what was extracted: the job is `done`
    /// with its watermark at the claim's input, and the session's row is
    /// stored, replacing an older one. `false`, with nothing stored, when
    /// `ownership_token` no longer holds the job (another claim took it
    /// over after its lease ran out, or the session's cleanup removed
    /// it), or when the session is gone or confidential by now: its row is
    /// read before the result is committed, and then its job goes too.
    /// A session archived meanwhile keeps its result.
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
        if matches!(
            self.session_state(session_id).await?,
            SessionState::Gone | SessionState::Confidential
        ) {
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
        enqueue_consolidation(&mut tx, source_updated_at).await?;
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
        let removed = sqlx::query("DELETE FROM stage1_outputs WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if removed > 0 {
            enqueue_consolidation(&mut tx, now()).await?;
        }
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

    /// Remove up to `limit` stored rows not used for `max_unused_days`
    /// and not among those the last consolidation took (its files are
    /// made from them), the stalest first: by when each was last used, or
    /// by its session's updated time when it never was. The jobs'
    /// watermarks stay, so a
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
                   WHERE selected_for_phase2 = 0
                     AND COALESCE(last_usage, source_updated_at) < ?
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
    /// deleted or marked confidential. With no file there is nothing to
    /// remove, and none is made.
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

    /// Remove the rows of every session that is gone or confidential by
    /// now: what a crash between a session's deletion or mark and its
    /// cleanup left behind. Every pass starts with it. Returns how many
    /// sessions' rows went; none, with no file made, when there is no file.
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
            let mut sql = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT id FROM sessions WHERE confidential = 0 AND id IN (",
            );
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
        // Each read again as its rows go: a session may have been
        // unmarked since the list was made.
        let mut forgotten = 0;
        for session_id in stale {
            let mut tx = pool.begin_immediate().await?;
            if matches!(
                self.session_state(session_id).await?,
                SessionState::Gone | SessionState::Confidential
            ) {
                forget(&mut tx, session_id).await?;
                forgotten += 1;
            }
            tx.commit().await?;
        }
        Ok(forgotten)
    }

    /// Try to claim the store's one consolidation job for `lease_seconds`,
    /// as Codex claims its global phase 2 job. Not claimed while another
    /// claim's lease runs, before a failure's retry time, or within
    /// [`CONSOLIDATION_COOLDOWN_SECONDS`] of a success; `force` waives the
    /// last two, for a run asked for on demand. Whether there is work is
    /// not decided here: the memory folder's diff says, once claimed.
    /// With no file nothing is claimed and none is made.
    pub async fn try_claim_consolidation(
        &self,
        worker: &str,
        lease_seconds: i64,
        force: bool,
    ) -> Result<ConsolidationClaimOutcome> {
        let now = now();
        let lease_until = now.saturating_add(lease_seconds.max(0));
        let cooldown_cutoff = now.saturating_sub(CONSOLIDATION_COOLDOWN_SECONDS);
        let ownership_token = uuid::Uuid::new_v4().to_string();
        let Some(pool) = self.existing().await? else {
            return Ok(ConsolidationClaimOutcome::SkippedNothingStored);
        };
        let mut tx = pool.begin_immediate().await?;

        let job = sqlx::query(
            "SELECT status, lease_until, retry_at, input_watermark, finished_at, last_error
               FROM jobs WHERE kind = ? AND job_key = ?",
        )
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(job) = job else {
            sqlx::query(
                "INSERT INTO jobs (
                     kind, job_key, status, worker_id, ownership_token, started_at,
                     finished_at, lease_until, retry_at, retry_remaining, last_error,
                     input_watermark, last_success_watermark
                 ) VALUES (?, ?, 'running', ?, ?, ?, NULL, ?, NULL, ?, NULL, 0, 0)",
            )
            .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
            .bind(CONSOLIDATION_JOB_KEY)
            .bind(worker)
            .bind(&ownership_token)
            .bind(now)
            .bind(lease_until)
            .bind(DEFAULT_RETRY_REMAINING)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(ConsolidationClaimOutcome::Claimed {
                ownership_token,
                input_watermark: 0,
            });
        };
        let status: String = job.try_get("status")?;
        let lease: Option<i64> = job.try_get("lease_until")?;
        let retry_at: Option<i64> = job.try_get("retry_at")?;
        let finished_at: Option<i64> = job.try_get("finished_at")?;
        let last_error: Option<String> = job.try_get("last_error")?;
        let input_watermark: Option<i64> = job.try_get("input_watermark")?;
        let outcome = if status == "running" && lease.is_some_and(|lease| lease > now) {
            Some(ConsolidationClaimOutcome::SkippedRunning)
        } else if !force && retry_at.is_some_and(|retry_at| retry_at > now) {
            Some(ConsolidationClaimOutcome::SkippedRetryUnavailable)
        } else if !force
            && last_error.is_none()
            && finished_at.is_some_and(|finished| finished > cooldown_cutoff)
        {
            Some(ConsolidationClaimOutcome::SkippedCooldown)
        } else {
            None
        };
        if let Some(outcome) = outcome {
            tx.commit().await?;
            return Ok(outcome);
        }
        sqlx::query(
            "UPDATE jobs
                SET status = 'running', worker_id = ?, ownership_token = ?, started_at = ?,
                    finished_at = NULL, lease_until = ?, retry_at = NULL, last_error = NULL
              WHERE kind = ? AND job_key = ?",
        )
        .bind(worker)
        .bind(&ownership_token)
        .bind(now)
        .bind(lease_until)
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ConsolidationClaimOutcome::Claimed {
            ownership_token,
            input_watermark: input_watermark.unwrap_or(0),
        })
    }

    /// Keep a claimed consolidation's lease alive for another
    /// `lease_seconds`. `false` when `ownership_token` no longer holds the
    /// job: its holder must stop and publish nothing.
    pub async fn heartbeat_consolidation(
        &self,
        ownership_token: &str,
        lease_seconds: i64,
    ) -> Result<bool> {
        let kept = sqlx::query(
            "UPDATE jobs SET lease_until = ?
              WHERE kind = ? AND job_key = ? AND status = 'running' AND ownership_token = ?",
        )
        .bind(now().saturating_add(lease_seconds.max(0)))
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
        .bind(ownership_token)
        .execute_write(self.open().await?)
        .await?
        .rows_affected();
        Ok(kept > 0)
    }

    /// Finish a claimed consolidation that succeeded, with or without
    /// changes: the job is `done`, which starts its cooldown, its
    /// watermark is at least `completed_watermark`, and `selected` (each a
    /// session and the `source_updated_at` its row had) are recorded as
    /// the rows this consolidation took, in place of the last one's.
    /// `false`, with nothing recorded, when `ownership_token` no longer
    /// holds the job.
    pub async fn mark_consolidation_succeeded(
        &self,
        ownership_token: &str,
        completed_watermark: i64,
        selected: &[(String, i64)],
    ) -> Result<bool> {
        let pool = self.open().await?;
        let mut tx = pool.begin_immediate().await?;
        let finished = sqlx::query(
            "UPDATE jobs
                SET status = 'done', finished_at = ?, lease_until = NULL, last_error = NULL,
                    last_success_watermark = max(COALESCE(last_success_watermark, 0), ?)
              WHERE kind = ? AND job_key = ? AND status = 'running' AND ownership_token = ?",
        )
        .bind(now())
        .bind(completed_watermark)
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
        .bind(ownership_token)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if finished == 0 {
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::query(
            "UPDATE stage1_outputs
                SET selected_for_phase2 = 0, selected_for_phase2_source_updated_at = NULL
              WHERE selected_for_phase2 != 0
                 OR selected_for_phase2_source_updated_at IS NOT NULL",
        )
        .execute(&mut *tx)
        .await?;
        let mut removed = false;
        for (session_id, source_updated_at) in selected {
            let taken = sqlx::query(
                "UPDATE stage1_outputs
                    SET selected_for_phase2 = 1, selected_for_phase2_source_updated_at = ?
                  WHERE session_id = ? AND source_updated_at = ?",
            )
            .bind(source_updated_at)
            .bind(session_id)
            .bind(source_updated_at)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if taken == 0 {
                let still: Option<(i64,)> =
                    sqlx::query_as("SELECT 1 FROM stage1_outputs WHERE session_id = ?")
                        .bind(session_id)
                        .fetch_optional(&mut *tx)
                        .await?;
                removed |= still.is_none();
            }
        }
        // A row it took was removed while it ran (its session deleted or
        // marked confidential, most likely): what it wrote may hold what
        // must not be kept, so the next one doesn't wait.
        if removed {
            waive_consolidation_cooldown(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Fail a claimed consolidation: it is `error` with `failure_reason`
    /// and not claimed again for `retry_delay_seconds`, unless a session
    /// is extracted meanwhile. `false` when `ownership_token` no longer
    /// holds the job.
    pub async fn mark_consolidation_failed(
        &self,
        ownership_token: &str,
        failure_reason: &str,
        retry_delay_seconds: i64,
    ) -> Result<bool> {
        let now = now();
        let failed = sqlx::query(
            "UPDATE jobs
                SET status = 'error', finished_at = ?, lease_until = NULL, retry_at = ?,
                    retry_remaining = max(retry_remaining - 1, 0), last_error = ?
              WHERE kind = ? AND job_key = ? AND status = 'running' AND ownership_token = ?",
        )
        .bind(now)
        .bind(now.saturating_add(retry_delay_seconds.max(0)))
        .bind(failure_reason)
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
        .bind(ownership_token)
        .execute_write(self.open().await?)
        .await?
        .rows_affected();
        Ok(failed > 0)
    }

    /// Give a claimed consolidation back unfinished, for a run a turn
    /// stopped: the job is `pending`, with no retry delay and no cooldown,
    /// so the next quiet stretch may claim it at once. Koda's own. `false`
    /// when `ownership_token` no longer holds the job.
    pub async fn release_consolidation(&self, ownership_token: &str) -> Result<bool> {
        let released = sqlx::query(
            "UPDATE jobs SET status = 'pending', lease_until = NULL
              WHERE kind = ? AND job_key = ? AND status = 'running' AND ownership_token = ?",
        )
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
        .bind(ownership_token)
        .execute_write(self.open().await?)
        .await?
        .rows_affected();
        Ok(released > 0)
    }

    /// The consolidation job, as it stands, if there is one.
    pub async fn consolidation_job(&self) -> Result<Option<Stage1Job>> {
        let Some(pool) = self.existing().await? else {
            return Ok(None);
        };
        let row = sqlx::query(
            "SELECT status, retry_remaining, last_error, last_success_watermark
               FROM jobs WHERE kind = ? AND job_key = ?",
        )
        .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
        .bind(CONSOLIDATION_JOB_KEY)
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

    /// The summaries a consolidation takes, `limit` at most, as Codex
    /// selects its phase 2 input: those with something in them that were
    /// used within `max_unused_days`, or never used and made from a
    /// session updated within them; the most used first, then the most
    /// recently used (or updated, when never used), then the most recently
    /// updated; returned by session id, so the files made from them don't
    /// move as their rank does.
    ///
    /// Each one's session is read from the sessions' database as it is
    /// taken, for the folder it ran in and when it was made, and because
    /// this store can't say what has become of a session since (Koda's
    /// check, where Codex checks a thread's memory mode): a summary whose
    /// session is gone or confidential is not returned, and its rows are
    /// removed. An archived session's summary is kept, as in Codex.
    pub async fn consolidation_selection(
        &self,
        limit: usize,
        max_unused_days: i64,
    ) -> Result<Vec<SelectedOutput>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(pool) = self.existing().await? else {
            return Ok(Vec::new());
        };
        let cutoff = now().saturating_sub(max_unused_days.max(0).saturating_mul(86_400));
        let ranked: Vec<(String,)> = sqlx::query_as(
            "SELECT session_id FROM stage1_outputs
              WHERE length(trim(session_summary)) > 0
                AND ((last_usage IS NOT NULL AND last_usage >= ?)
                     OR (last_usage IS NULL AND source_updated_at >= ?))
              ORDER BY COALESCE(usage_count, 0) DESC,
                       COALESCE(last_usage, source_updated_at) DESC,
                       source_updated_at DESC,
                       session_id DESC",
        )
        .bind(cutoff)
        .bind(cutoff)
        .fetch_all(pool)
        .await?;
        let mut selected = Vec::new();
        let mut stale: Vec<String> = Vec::new();
        for (session_id,) in ranked {
            if selected.len() >= limit {
                break;
            }
            let session: Option<(bool, Option<String>, i64)> = sqlx::query_as(
                "SELECT confidential, project_root,
                        CAST(strftime('%s', created_at) AS INTEGER)
                   FROM sessions WHERE id = ?",
            )
            .bind(&session_id)
            .fetch_optional(&self.sessions)
            .await?;
            let Some((false, cwd, created_at)) = session else {
                stale.push(session_id);
                continue;
            };
            // Read after the session's row: a mark set before that read
            // was seen, and one set after it removes this row.
            if let Some(output) = self.stage1_output(&session_id).await? {
                selected.push(SelectedOutput {
                    output,
                    cwd,
                    created_at,
                });
            }
        }
        if !stale.is_empty() {
            let stale: Vec<&str> = stale.iter().map(String::as_str).collect();
            self.forget_sessions(&stale).await?;
        }
        selected.sort_by(|a, b| a.output.session_id.cmp(&b.output.session_id));
        Ok(selected)
    }

    /// Whether session `session_id` may still have its summary in memory:
    /// it exists and isn't confidential. For a consolidation to ask again
    /// just before it publishes.
    pub async fn session_keeps_memory(&self, session_id: &str) -> Result<bool> {
        Ok(!matches!(
            self.session_state(session_id).await?,
            SessionState::Gone | SessionState::Confidential
        ))
    }

    /// What has become of session `session_id`, by its own row.
    async fn session_state(&self, session_id: &str) -> Result<SessionState> {
        let row: Option<(bool, bool)> = sqlx::query_as(
            "SELECT confidential, archived_at IS NOT NULL FROM sessions WHERE id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.sessions)
        .await?;
        Ok(match row {
            None => SessionState::Gone,
            Some((true, _)) => SessionState::Confidential,
            Some((false, true)) => SessionState::Archived,
            Some((false, false)) => SessionState::Extractable,
        })
    }
}

/// What a session's own row says of it, for this store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionState {
    /// Deleted: nothing of it is kept.
    Gone,
    /// Confidential: nothing of it is kept, and it isn't claimed.
    Confidential,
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
    // Version 2: which rows the last successful consolidation took, as
    // Codex's `stage1_outputs` keeps it. Checked, since a file whose
    // version was lost may have the columns already.
    if found < 2 {
        for (column, add) in [
            (
                "selected_for_phase2",
                "ALTER TABLE stage1_outputs
                   ADD COLUMN selected_for_phase2 INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "selected_for_phase2_source_updated_at",
                "ALTER TABLE stage1_outputs
                   ADD COLUMN selected_for_phase2_source_updated_at INTEGER",
            ),
        ] {
            let present: Option<(String,)> = sqlx::query_as(
                "SELECT name FROM pragma_table_info('stage1_outputs') WHERE name = ?",
            )
            .bind(column)
            .fetch_optional(&mut *tx)
            .await?;
            if present.is_none() {
                sqlx::query(add).execute(&mut *tx).await?;
            }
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
    let selected: Option<(i64,)> =
        sqlx::query_as("SELECT selected_for_phase2 FROM stage1_outputs WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(&mut *conn)
            .await?;
    sqlx::query("DELETE FROM stage1_outputs WHERE session_id = ?")
        .bind(session_id)
        .execute(&mut *conn)
        .await?;
    // The last consolidation took it: the next has something to forget,
    // and doesn't wait out a cooldown to forget it (Koda's own: a session
    // is deleted or marked confidential so that nothing of it is kept).
    if selected.is_some_and(|(selected,)| selected != 0) {
        enqueue_consolidation(conn, now()).await?;
        waive_consolidation_cooldown(conn).await?;
    }
    sqlx::query("DELETE FROM jobs WHERE kind = ? AND job_key = ?")
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Note that consolidation has new input as of `input_watermark`, as
/// Codex enqueues its global job: the job's row is made if there is none,
/// and one that isn't running is `pending` again with no retry delay, so a
/// consolidation that failed is tried again once something has changed.
/// Its cooldown after a success stays. The watermark is bookkeeping: the
/// memory folder's diff decides whether there is work.
async fn enqueue_consolidation(
    conn: &mut sqlx::SqliteConnection,
    input_watermark: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO jobs (
             kind, job_key, status, worker_id, ownership_token, started_at, finished_at,
             lease_until, retry_at, retry_remaining, last_error, input_watermark,
             last_success_watermark
         ) VALUES (?, ?, 'pending', NULL, NULL, NULL, NULL, NULL, NULL, ?, NULL, ?, 0)
         ON CONFLICT(kind, job_key) DO UPDATE SET
             status = CASE WHEN jobs.status = 'running' THEN 'running' ELSE 'pending' END,
             retry_at = CASE WHEN jobs.status = 'running' THEN jobs.retry_at ELSE NULL END,
             retry_remaining = max(jobs.retry_remaining, excluded.retry_remaining),
             input_watermark = CASE
                 WHEN excluded.input_watermark > COALESCE(jobs.input_watermark, 0)
                     THEN excluded.input_watermark
                 ELSE COALESCE(jobs.input_watermark, 0) + 1
             END",
    )
    .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
    .bind(CONSOLIDATION_JOB_KEY)
    .bind(DEFAULT_RETRY_REMAINING)
    .bind(input_watermark)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Let the consolidation job be claimed without waiting out the cooldown
/// its last success started, unless it is running: it is `pending`, with
/// no finish time. A failure's retry time is the enqueue's to lift.
async fn waive_consolidation_cooldown(conn: &mut sqlx::SqliteConnection) -> Result<()> {
    sqlx::query(
        "UPDATE jobs SET status = 'pending', finished_at = NULL
          WHERE kind = ? AND job_key = ? AND status != 'running' AND last_error IS NULL",
    )
    .bind(JOB_KIND_CONSOLIDATE_GLOBAL)
    .bind(CONSOLIDATION_JOB_KEY)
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
