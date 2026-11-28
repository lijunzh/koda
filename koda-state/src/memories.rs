//! Generated memory state: what the background memory pipeline has
//! extracted from each past session, and the jobs that do the extracting.
//! Codex keeps the same two tables (`stage1_outputs`, `jobs`) with the same
//! claim, lease, retry and watermark rules
//! (`codex-rs/state/src/runtime/memories.rs`, its memories v2).
//!
//! - **`memory_stage1_outputs`**: one row per session, Codex's
//!   `stage1_outputs` with "session" for "thread" and "rollout": the
//!   summary a model wrote of the session, a slug for a file name, the
//!   session's updated time the summary was made from
//!   (`source_updated_at`), and how often and when it was last used. A
//!   session extracted again replaces its row.
//! - **`memory_jobs`**: Codex's `jobs`. One row per session for extraction
//!   (kind [`JOB_KIND_STAGE1`], keyed by the session's id). A claim sets it
//!   `running` under a random ownership token with a lease; only the
//!   holder of the token may finish it. A failure waits out a retry delay
//!   and uses up one of three tries; the tries and the delay start afresh
//!   when the session has changed since. A success records the session's
//!   updated time as the job's watermark, so the session isn't looked at
//!   again until it changes.
//!
//! Koda keeps both tables in the sessions' database, where Codex gives
//! memory a file of its own (`memories_v2_1.sqlite`): which sessions are
//! due is then one query over `sessions`, and deleting a session or
//! marking it confidential takes its rows in the same transaction. The
//! tables carry a `memory_` prefix for it.
//!
//! Times are Unix seconds.
//!
//! The claim's SQL is adapted from Codex's `try_claim_stage1_job` (at
//! 065e18b040, Apache-2.0; see NOTICE).

use anyhow::Result;
use sqlx::Row as _;

use crate::busy_retry::{PoolWriteExt as _, WriteQueryExt as _};
use crate::db::Database;
use crate::session_store::{SessionInfo, SessionStore as _};

/// The kind of a job that extracts one session: Codex's.
pub const JOB_KIND_STAGE1: &str = "memory_stage1";

/// How many times a session's extraction may fail before it is left alone
/// until the session changes: Codex's.
const DEFAULT_RETRY_REMAINING: i64 = 3;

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
#[derive(Debug, Clone)]
pub struct Stage1JobClaim {
    /// The session, as it was when claimed.
    pub session: SessionInfo,
    /// What finishing the job takes.
    pub ownership_token: String,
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
    /// The session may not be extracted from any more: it was deleted,
    /// archived or marked confidential since it was listed.
    SkippedIneligible,
}

/// Which sessions a pass may claim.
#[derive(Debug, Clone, Copy)]
pub struct Stage1ClaimParams<'a> {
    /// The most sessions to look at.
    pub scan_limit: usize,
    /// The most to claim, and the most jobs that may run at once across
    /// every Koda on this database.
    pub max_claimed: usize,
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

/// Version 6 of the schema: the two tables. Called by the migration.
pub(crate) async fn migrate(conn: &mut sqlx::SqliteConnection) -> Result<()> {
    for statement in [
        "CREATE TABLE IF NOT EXISTS memory_stage1_outputs (
            session_id TEXT PRIMARY KEY NOT NULL,
            source_updated_at INTEGER NOT NULL,
            session_summary TEXT NOT NULL,
            session_slug TEXT,
            generated_at INTEGER NOT NULL,
            usage_count INTEGER,
            last_usage INTEGER
        )",
        "CREATE INDEX IF NOT EXISTS idx_memory_stage1_outputs_source_updated_at
            ON memory_stage1_outputs(source_updated_at DESC, session_id DESC)",
        "CREATE TABLE IF NOT EXISTS memory_jobs (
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
        "CREATE INDEX IF NOT EXISTS idx_memory_jobs_kind_status_retry_lease
            ON memory_jobs(kind, status, retry_at, lease_until)",
    ] {
        sqlx::query(statement).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Remove what was extracted from session `session_id`, and its job, so a
/// claim on it that is still running stores nothing. For a session being
/// deleted or marked confidential, inside that change's transaction.
pub(crate) async fn forget_session(
    conn: &mut sqlx::SqliteConnection,
    session_id: &str,
) -> Result<()> {
    sqlx::query("DELETE FROM memory_stage1_outputs WHERE session_id = ?")
        .bind(session_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM memory_jobs WHERE kind = ? AND job_key = ?")
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

impl Database {
    /// Claim the sessions a pass extracts from, the most recently updated
    /// first, `max_claimed` at most.
    ///
    /// A session is due when it is a person's own and kept: its source is
    /// one of `allowed_sources`, and it is not ephemeral, not a sub-agent's,
    /// not archived and not confidential; it has a preview (someone said
    /// something in it); it isn't `current`, the session whose turn started
    /// the pass; it was last updated within `max_age_days` and at least
    /// `min_idle_hours` ago; and neither what is stored for it nor its
    /// job's watermark is as new as it is. Each one due is then claimed
    /// ([`Self::try_claim_stage1_job`]), which another Koda may win.
    /// `worker` names the claimant in the job's row.
    pub async fn claim_stage1_jobs(
        &self,
        current: Option<&str>,
        worker: &str,
        params: Stage1ClaimParams<'_>,
    ) -> Result<Vec<Stage1JobClaim>> {
        let Stage1ClaimParams {
            scan_limit,
            max_claimed,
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
               LEFT JOIN memory_stage1_outputs o ON o.session_id = s.id
               LEFT JOIN memory_jobs j ON j.job_key = s.id AND j.kind = "
        ));
        sql.push_bind(JOB_KIND_STAGE1);
        sql.push(
            " WHERE s.archived_at IS NULL
                AND s.ephemeral = 0
                AND s.parent_session_id IS NULL
                AND s.confidential = 0
                AND s.preview <> ''
                AND s.source IN (",
        );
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
        sql.push(format!(
            " AND (o.source_updated_at IS NULL OR o.source_updated_at < {UPDATED_UNIX})
              AND (j.last_success_watermark IS NULL
                   OR j.last_success_watermark < {UPDATED_UNIX})
              ORDER BY updated_unix DESC, s.rowid DESC LIMIT "
        ));
        sql.push_bind(i64::try_from(scan_limit).unwrap_or(i64::MAX));
        let due: Vec<(String, i64)> = sql.build_query_as().fetch_all(&self.pool).await?;

        let mut claimed = Vec::new();
        for (id, updated_unix) in due {
            if claimed.len() >= max_claimed {
                break;
            }
            let outcome = self
                .try_claim_stage1_job(&id, worker, updated_unix, lease_seconds, max_claimed)
                .await?;
            let Stage1JobClaimOutcome::Claimed { ownership_token } = outcome else {
                continue;
            };
            match self.get_session(&id).await? {
                Some(session) => claimed.push(Stage1JobClaim {
                    session,
                    ownership_token,
                }),
                // Deleted since, and its job with it.
                None => continue,
            }
        }
        Ok(claimed)
    }

    /// Try to claim session `session_id`'s extraction as it stood at
    /// `source_updated_at`, for `lease_seconds`.
    ///
    /// One transaction. Nothing is claimed for a session that is gone,
    /// archived or confidential, or when what is stored, or the job's
    /// watermark, is at least as new as `source_updated_at`. Otherwise the
    /// job's row is made or taken over as `running`, unless:
    ///
    /// - `max_running_jobs` extraction jobs already run under a live lease;
    /// - this one runs under a live lease;
    /// - it failed and its retry time hasn't come, or it has no tries
    ///   left. Either is waived when `source_updated_at` is newer than the
    ///   job's last input, and the tries start again at three.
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

        let mut tx = self.pool.begin_immediate().await?;

        // Koda's own check: the session's mark may have changed since it
        // was listed, and a confidential session's text goes to no model
        // for this.
        let extractable: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM sessions
              WHERE id = ? AND confidential = 0 AND archived_at IS NULL",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?;
        if extractable.is_none() {
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::SkippedIneligible);
        }

        let stored: Option<(i64,)> = sqlx::query_as(
            "SELECT source_updated_at FROM memory_stage1_outputs WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?;
        if stored.is_some_and(|(stored,)| stored >= source_updated_at) {
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::SkippedUpToDate);
        }
        let watermark: Option<(Option<i64>,)> = sqlx::query_as(
            "SELECT last_success_watermark FROM memory_jobs WHERE kind = ? AND job_key = ?",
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
            "INSERT INTO memory_jobs (
                 kind, job_key, status, worker_id, ownership_token, started_at,
                 finished_at, lease_until, retry_at, retry_remaining, last_error,
                 input_watermark, last_success_watermark
             )
             SELECT ?, ?, 'running', ?, ?, ?, NULL, ?, NULL, ?, NULL, ?, NULL
              WHERE (
                  SELECT COUNT(*) FROM memory_jobs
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
                     WHEN excluded.input_watermark > COALESCE(memory_jobs.input_watermark, -1)
                         THEN ?
                     ELSE memory_jobs.retry_remaining
                 END,
                 last_error = NULL,
                 input_watermark = excluded.input_watermark
              WHERE (memory_jobs.status != 'running'
                     OR memory_jobs.lease_until IS NULL
                     OR memory_jobs.lease_until <= excluded.started_at)
                AND (memory_jobs.retry_at IS NULL
                     OR memory_jobs.retry_at <= excluded.started_at
                     OR excluded.input_watermark > COALESCE(memory_jobs.input_watermark, -1))
                AND (memory_jobs.retry_remaining > 0
                     OR excluded.input_watermark > COALESCE(memory_jobs.input_watermark, -1))
                AND (
                    SELECT COUNT(*) FROM memory_jobs AS running_jobs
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
            tx.commit().await?;
            return Ok(Stage1JobClaimOutcome::Claimed { ownership_token });
        }

        // Why not, from the row as it stands.
        let job = sqlx::query(
            "SELECT retry_at, retry_remaining FROM memory_jobs WHERE kind = ? AND job_key = ?",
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
    /// `ownership_token` no longer holds the job: another claim took it
    /// over after its lease ran out, or the session was deleted or marked
    /// confidential meanwhile.
    pub async fn mark_stage1_job_succeeded(
        &self,
        session_id: &str,
        ownership_token: &str,
        source_updated_at: i64,
        session_summary: &str,
        session_slug: Option<&str>,
    ) -> Result<bool> {
        let now = now();
        let mut tx = self.pool.begin_immediate().await?;
        if !finish_owned(&mut tx, session_id, ownership_token, now).await? {
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO memory_stage1_outputs (
                 session_id, source_updated_at, session_summary, session_slug, generated_at
             ) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET
                 source_updated_at = excluded.source_updated_at,
                 session_summary = excluded.session_summary,
                 session_slug = excluded.session_slug,
                 generated_at = excluded.generated_at
              WHERE excluded.source_updated_at >= memory_stage1_outputs.source_updated_at",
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
        let mut tx = self.pool.begin_immediate().await?;
        if !finish_owned(&mut tx, session_id, ownership_token, now()).await? {
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM memory_stage1_outputs WHERE session_id = ?")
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
            "UPDATE memory_jobs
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
        .execute_write(&self.pool)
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
            "UPDATE memory_jobs
                SET status = 'pending', finished_at = ?, lease_until = NULL
              WHERE kind = ? AND job_key = ?
                AND status = 'running' AND ownership_token = ?",
        )
        .bind(now())
        .bind(JOB_KIND_STAGE1)
        .bind(session_id)
        .bind(ownership_token)
        .execute_write(&self.pool)
        .await?
        .rows_affected();
        Ok(released > 0)
    }

    /// What was extracted from session `session_id`, if anything is
    /// stored.
    pub async fn stage1_output(&self, session_id: &str) -> Result<Option<Stage1Output>> {
        let row = sqlx::query(
            "SELECT session_id, source_updated_at, session_summary, session_slug,
                    generated_at, usage_count, last_usage
               FROM memory_stage1_outputs WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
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

    /// Remove up to `limit` stored rows not used for `max_unused_days`,
    /// the stalest first: by when each was last used, or by its session's
    /// updated time when it never was. The jobs' watermarks stay, so a
    /// pruned session isn't extracted again until it changes. Returns how
    /// many went.
    pub async fn prune_stage1_outputs_for_retention(
        &self,
        max_unused_days: i64,
        limit: usize,
    ) -> Result<usize> {
        if limit == 0 {
            return Ok(0);
        }
        let cutoff = now().saturating_sub(max_unused_days.max(0).saturating_mul(86_400));
        let pruned = sqlx::query(
            "DELETE FROM memory_stage1_outputs
              WHERE session_id IN (
                  SELECT session_id FROM memory_stage1_outputs
                   WHERE COALESCE(last_usage, source_updated_at) < ?
                   ORDER BY COALESCE(last_usage, source_updated_at) ASC,
                            source_updated_at ASC, session_id ASC
                   LIMIT ?
              )",
        )
        .bind(cutoff)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .execute_write(&self.pool)
        .await?
        .rows_affected();
        Ok(usize::try_from(pruned).unwrap_or(usize::MAX))
    }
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
        "UPDATE memory_jobs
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
