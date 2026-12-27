//! Scheduled jobs: a prompt that runs by itself, on a repeating schedule or
//! once.
//!
//! A job says what to do, when, and what its runs work with: the folder, the
//! mode and the model of the thread it was made in. Each run is a new thread,
//! or a turn in one thread the job comes back to.
//!
//! This is only the store. When a job is next due is worked out by the
//! server, which knows the clock and the time zone, and kept here in
//! `next_run_at`: a job that isn't active has none.
//!
//! **Runs** are rows of their own. A server claims a due run by writing it and
//! moving the job on in one transaction ([`Database::claim_run`]), so that of
//! two servers on one file only one runs it.

use anyhow::{Context as _, Result, bail};

use super::Database;
use crate::busy_retry::{PoolWriteExt as _, WriteQueryExt as _};

/// When a job runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobSchedule {
    /// Again and again, by a five-field cron expression in local time.
    Cron(String),
    /// Once, in Unix seconds.
    Once(i64),
}

/// Where a job stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    /// It runs when it is due.
    Active,
    /// It doesn't run until it is resumed.
    Paused,
    /// A job that ran once and has nothing left to run.
    Finished,
}

/// How a run went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// It goes on, or waits for the user in the middle.
    Running,
    /// It came to its end.
    Completed,
    /// It couldn't start, or ended in an error.
    Failed,
    /// The user stopped it, or the server went away under it.
    Stopped,
    /// It never started, for `reason`.
    Skipped,
}

impl RunStatus {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Skipped => "skipped",
        }
    }

    /// The status a stored name stands for.
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Running,
            Self::Completed,
            Self::Failed,
            Self::Stopped,
            Self::Skipped,
        ]
        .into_iter()
        .find(|status| status.as_str() == name)
    }
}

/// One run of a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRun {
    /// Its id.
    pub id: String,
    /// The job.
    pub job_id: String,
    /// When it was due, in Unix seconds: for one the user asked for, when
    /// they did.
    pub due_at: i64,
    /// How it went.
    pub status: RunStatus,
    /// Why it didn't start, failed or stopped, in words for the user.
    pub reason: Option<String>,
    /// The thread it ran in, once it has one; `None` too when that was
    /// deleted since.
    pub thread_id: Option<String>,
    /// How it ended, in a few words.
    pub summary: Option<String>,
    /// A command was held back in it that the user can still allow.
    pub needs_user: bool,
    /// The tokens it used: input not read from the cache, plus output.
    pub tokens: i64,
    /// When it started, in Unix seconds.
    pub started_at: Option<i64>,
    /// When it ended, in Unix seconds.
    pub ended_at: Option<i64>,
    /// It said that there is nothing for the user to look at.
    pub quiet: bool,
}

/// How a run ended ([`Database::end_run`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    /// How it went.
    pub status: RunStatus,
    /// Why, unless it came to its end.
    pub reason: Option<String>,
    /// How it ended, in a few words.
    pub summary: Option<String>,
    /// The tokens it used.
    pub tokens: i64,
    /// It left a command out that the user can still allow.
    pub needs_user: bool,
    /// It said that there is nothing for the user to look at.
    pub quiet: bool,
}

/// A due run, to claim or to skip.
#[derive(Debug, Clone, Copy)]
pub struct DueRun<'a> {
    /// The job.
    pub job_id: &'a str,
    /// The job's `next_run_at` as it was read: the claim is lost when another
    /// server has moved it on, or the user changed the job.
    pub seen: i64,
    /// When the run was due: `seen`, or a later time of the job's that was
    /// missed too.
    pub due_at: i64,
    /// When the job is due next; `None` finishes it.
    pub next: Option<i64>,
}

impl JobStatus {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Finished => "finished",
        }
    }

    /// The status a stored name stands for.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "active" => Self::Active,
            "paused" => Self::Paused,
            "finished" => Self::Finished,
            _ => return None,
        })
    }
}

/// What a job is made of, but for what the store and its runs give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJob {
    /// What it is called.
    pub name: String,
    /// What each run is told to do.
    pub prompt: String,
    /// What it does, in a few words for a list.
    pub description: Option<String>,
    /// What it goes on until, as in "until the build passes": for the user to
    /// read. A run that finds it so ends the job.
    pub until: Option<String>,
    /// The user's own words that asked for it, when they did.
    pub request: Option<String>,
    /// When it runs.
    pub schedule: JobSchedule,
    /// When it is next due, in Unix seconds.
    pub next_run_at: Option<i64>,
    /// The thread each run comes back to; `None` for a new thread each time.
    pub thread_id: Option<String>,
    /// The thread it was made in, which may be gone since.
    pub created_by: Option<String>,
    /// The folder its runs work in.
    pub folder: String,
    /// The provider.
    pub provider: String,
    /// The provider's endpoint.
    pub base_url: Option<String>,
    /// The model, by the alias it was chosen by if there is one.
    pub model: String,
    /// The reasoning effort, if any.
    pub effort: Option<String>,
}

/// A stored job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Its id.
    pub id: String,
    /// What it is made of; `next_run_at` is `None` unless it is active.
    pub job: NewJob,
    /// Where it stands.
    pub status: JobStatus,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// When it last changed, in Unix seconds. A run isn't a change.
    pub updated_at: i64,
    /// Why Koda paused it, in words for the user; `None` when they did.
    pub paused_because: Option<String>,
}

/// What a job's runs work with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsWith {
    /// The folder.
    pub folder: String,
    /// The provider.
    pub provider: String,
    /// The provider's endpoint.
    pub base_url: Option<String>,
    /// The model.
    pub model: String,
    /// The reasoning effort, if any.
    pub effort: Option<String>,
}

/// A change to a job. What is `None` stays as it is.
#[derive(Debug, Clone, Default)]
pub struct JobUpdate {
    /// A new name.
    pub name: Option<String>,
    /// A new description, or none.
    pub description: Option<Option<String>>,
    /// Another end, or none.
    pub until: Option<Option<String>>,
    /// Other words of the user's.
    pub request: Option<Option<String>>,
    /// New instructions.
    pub prompt: Option<String>,
    /// A new schedule.
    pub schedule: Option<JobSchedule>,
    /// A new status.
    pub status: Option<JobStatus>,
    /// Another folder, mode and model.
    pub runs_with: Option<RunsWith>,
    /// When it is due next, if that changes with the rest.
    pub next_run_at: Option<Option<i64>>,
}

/// The columns of a [`JobRow`], named: a connection that was open when another
/// added a column still reads `*` as the old ones, and SQLite then hands it rows
/// with one more than it expects.
macro_rules! job_columns {
    () => {
        "id, name, prompt, request, cron, run_at, status, next_run_at, thread_id, created_by, \
         folder, provider, base_url, model, effort, created_at, updated_at, \
         paused_because, description, until_text"
    };
}

/// The columns of a [`RunRow`], named as [`job_columns`] are.
macro_rules! run_columns {
    () => {
        "id, job_id, due_at, status, reason, thread_id, summary, needs_user, tokens, started_at, \
         ended_at, quiet"
    };
}

/// A query for [`JobRow`]s.
macro_rules! select_jobs {
    ($rest:literal) => {
        concat!("SELECT ", job_columns!(), " FROM scheduled_jobs ", $rest)
    };
}

/// A query for [`RunRow`]s.
macro_rules! select_runs {
    ($rest:literal) => {
        concat!("SELECT ", run_columns!(), " FROM scheduled_runs ", $rest)
    };
}

#[derive(sqlx::FromRow)]
struct JobRow {
    id: String,
    name: String,
    prompt: String,
    request: Option<String>,
    cron: Option<String>,
    run_at: Option<i64>,
    status: String,
    next_run_at: Option<i64>,
    thread_id: Option<String>,
    created_by: Option<String>,
    folder: String,
    provider: String,
    base_url: Option<String>,
    model: String,
    effort: Option<String>,
    created_at: i64,
    updated_at: i64,
    paused_because: Option<String>,
    description: Option<String>,
    until_text: Option<String>,
}

#[derive(sqlx::FromRow)]
struct RunRow {
    id: String,
    job_id: String,
    due_at: i64,
    status: String,
    reason: Option<String>,
    thread_id: Option<String>,
    summary: Option<String>,
    needs_user: bool,
    tokens: i64,
    started_at: Option<i64>,
    ended_at: Option<i64>,
    quiet: bool,
}

impl TryFrom<RunRow> for JobRun {
    type Error = anyhow::Error;

    fn try_from(row: RunRow) -> Result<Self> {
        Ok(Self {
            status: RunStatus::parse(&row.status)
                .with_context(|| format!("unknown run status {:?}", row.status))?,
            id: row.id,
            job_id: row.job_id,
            due_at: row.due_at,
            reason: row.reason,
            thread_id: row.thread_id,
            summary: row.summary,
            needs_user: row.needs_user,
            tokens: row.tokens,
            started_at: row.started_at,
            ended_at: row.ended_at,
            quiet: row.quiet,
        })
    }
}

impl TryFrom<JobRow> for Job {
    type Error = anyhow::Error;

    fn try_from(row: JobRow) -> Result<Self> {
        let schedule = match (row.cron, row.run_at) {
            (Some(cron), None) => JobSchedule::Cron(cron),
            (None, Some(at)) => JobSchedule::Once(at),
            _ => bail!("job {} has no schedule, or two", row.id),
        };
        Ok(Self {
            status: JobStatus::parse(&row.status)
                .with_context(|| format!("unknown job status {:?}", row.status))?,
            id: row.id,
            job: NewJob {
                name: row.name,
                prompt: row.prompt,
                description: row.description,
                until: row.until_text,
                request: row.request,
                schedule,
                next_run_at: row.next_run_at,
                thread_id: row.thread_id,
                created_by: row.created_by,
                folder: row.folder,
                provider: row.provider,
                base_url: row.base_url,
                model: row.model,
                effort: row.effort,
            },
            created_at: row.created_at,
            updated_at: row.updated_at,
            paused_because: row.paused_because,
        })
    }
}

/// A schedule as its two columns, `cron` and `run_at`.
fn columns(schedule: &JobSchedule) -> (Option<&str>, Option<i64>) {
    match schedule {
        JobSchedule::Cron(cron) => (Some(cron), None),
        JobSchedule::Once(at) => (None, Some(*at)),
    }
}

impl Database {
    /// Create the jobs table. Called by the schema migration.
    pub(crate) async fn migrate_jobs(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        // `thread_id` and `created_by` aren't foreign keys: a job outlives
        // the thread it was made in.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS scheduled_jobs (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                prompt TEXT NOT NULL,
                request TEXT,
                cron TEXT,
                run_at INTEGER,
                status TEXT NOT NULL,
                next_run_at INTEGER,
                thread_id TEXT,
                created_by TEXT,
                folder TEXT NOT NULL,
                mode TEXT NOT NULL,
                provider TEXT NOT NULL,
                base_url TEXT,
                model TEXT NOT NULL,
                effort TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Add what the model says of a job when it makes one, and of a run when it
    /// ends. Called by the schema migration.
    pub(crate) async fn migrate_job_words(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        for (table, column, add) in [
            (
                "scheduled_jobs",
                "description",
                "ALTER TABLE scheduled_jobs ADD COLUMN description TEXT",
            ),
            (
                "scheduled_jobs",
                "until_text",
                "ALTER TABLE scheduled_jobs ADD COLUMN until_text TEXT",
            ),
            (
                "scheduled_runs",
                "quiet",
                "ALTER TABLE scheduled_runs ADD COLUMN quiet INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            let present: Option<(String,)> =
                sqlx::query_as("SELECT name FROM pragma_table_info(?) WHERE name = ?")
                    .bind(table)
                    .bind(column)
                    .fetch_optional(&mut *conn)
                    .await?;
            if present.is_none() {
                sqlx::query(add).execute(&mut *conn).await?;
            }
        }
        Ok(())
    }

    /// Every job with threads of its own runs in Auto. One made to run in Plan is
    /// paused: that it may do more now is the user's to say. The column stays, for
    /// an older server on the same file. Called by the schema migration.
    pub(crate) async fn leave_job_mode(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        for sql in [
            "UPDATE scheduled_jobs SET status = 'paused', next_run_at = NULL,
                 paused_because = 'It was made in Plan, and jobs now run in Auto. Resume it if that is right.'
             WHERE mode != 'auto' AND status = 'active' AND thread_id IS NULL",
            "UPDATE scheduled_jobs SET mode = 'auto'",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        Ok(())
    }

    /// Create the runs table, and what a job says of its pause. Called by the
    /// schema migration.
    pub(crate) async fn migrate_job_runs(conn: &mut sqlx::SqliteConnection) -> Result<()> {
        let present: Option<(String,)> = sqlx::query_as(
            "SELECT name FROM pragma_table_info('scheduled_jobs') WHERE name = 'paused_because'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if present.is_none() {
            sqlx::query("ALTER TABLE scheduled_jobs ADD COLUMN paused_because TEXT")
                .execute(&mut *conn)
                .await?;
        }
        // `asked` is 1 for a run the user asked for, which can come in the
        // very second another is due.
        for sql in [
            "CREATE TABLE IF NOT EXISTS scheduled_runs (
                id TEXT PRIMARY KEY NOT NULL,
                job_id TEXT NOT NULL,
                due_at INTEGER NOT NULL,
                asked INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                reason TEXT,
                thread_id TEXT,
                summary TEXT,
                needs_user INTEGER NOT NULL DEFAULT 0,
                tokens INTEGER NOT NULL DEFAULT 0,
                started_at INTEGER,
                ended_at INTEGER
            )",
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_scheduled_runs_due \
             ON scheduled_runs(job_id, due_at) WHERE asked = 0",
            "CREATE INDEX IF NOT EXISTS idx_scheduled_runs_job \
             ON scheduled_runs(job_id, due_at DESC)",
            "CREATE INDEX IF NOT EXISTS idx_scheduled_runs_thread ON scheduled_runs(thread_id)",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        Ok(())
    }

    /// Store a new job, active, made at `now`.
    pub async fn create_job(&self, new: NewJob, now: i64) -> Result<Job> {
        let id = uuid::Uuid::new_v4().to_string();
        let (cron, run_at) = columns(&new.schedule);
        sqlx::query(
            "INSERT INTO scheduled_jobs (id, name, prompt, request, cron, run_at, status,
                 next_run_at, thread_id, created_by, folder, mode, provider, base_url, model,
                 effort, created_at, updated_at, description, until_text)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'auto', ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&new.name)
        .bind(&new.prompt)
        .bind(&new.request)
        .bind(cron)
        .bind(run_at)
        .bind(JobStatus::Active.as_str())
        .bind(new.next_run_at)
        .bind(&new.thread_id)
        .bind(&new.created_by)
        .bind(&new.folder)
        .bind(&new.provider)
        .bind(&new.base_url)
        .bind(&new.model)
        .bind(&new.effort)
        .bind(now)
        .bind(now)
        .bind(&new.description)
        .bind(&new.until)
        .execute_write(&self.pool)
        .await?;
        Ok(Job {
            id,
            job: new,
            status: JobStatus::Active,
            created_at: now,
            updated_at: now,
            paused_because: None,
        })
    }

    /// Every job, oldest first. One whose row can't be read is left out, so
    /// that it doesn't take the others with it.
    pub async fn list_jobs(&self) -> Result<Vec<Job>> {
        let rows: Vec<JobRow> = sqlx::query_as(select_jobs!("ORDER BY created_at, id"))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| match Job::try_from(row) {
                Ok(job) => Some(job),
                Err(e) => {
                    tracing::warn!("a scheduled job couldn't be read: {e:#}");
                    None
                }
            })
            .collect())
    }

    /// Job `id`, if there is one.
    pub async fn get_job(&self, id: &str) -> Result<Option<Job>> {
        let row: Option<JobRow> = sqlx::query_as(select_jobs!("WHERE id = ?"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.map(Job::try_from).transpose()
    }

    /// Change job `id` at `now`, and return it as it is then; `None` when
    /// there is none. `change` sees the job as stored and is asked inside the
    /// write, so nothing comes between.
    pub async fn update_job<E>(
        &self,
        id: &str,
        now: i64,
        change: impl FnOnce(&Job) -> std::result::Result<JobUpdate, E>,
    ) -> Result<Option<std::result::Result<Job, E>>> {
        let mut tx = self.pool.begin_immediate().await?;
        let row: Option<JobRow> = sqlx::query_as(select_jobs!("WHERE id = ?"))
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(mut stored) = row.map(Job::try_from).transpose()? else {
            return Ok(None);
        };
        let update = match change(&stored) {
            Ok(update) => update,
            Err(refused) => return Ok(Some(Err(refused))),
        };
        if let Some(name) = update.name {
            stored.job.name = name;
        }
        if let Some(prompt) = update.prompt {
            stored.job.prompt = prompt;
        }
        if let Some(description) = update.description {
            stored.job.description = description;
        }
        if let Some(until) = update.until {
            stored.job.until = until;
        }
        if let Some(request) = update.request {
            stored.job.request = request;
        }
        if let Some(schedule) = update.schedule {
            stored.job.schedule = schedule;
        }
        if let Some(status) = update.status {
            stored.status = status;
            stored.paused_because = None;
        }
        if let Some(next_run_at) = update.next_run_at {
            stored.job.next_run_at = next_run_at;
        }
        if let Some(with) = update.runs_with {
            stored.job.folder = with.folder;
            stored.job.provider = with.provider;
            stored.job.base_url = with.base_url;
            stored.job.model = with.model;
            stored.job.effort = with.effort;
        }
        stored.updated_at = now;
        let (cron, run_at) = columns(&stored.job.schedule);
        sqlx::query(
            "UPDATE scheduled_jobs
             SET name = ?, prompt = ?, cron = ?, run_at = ?, status = ?, next_run_at = ?,
                 updated_at = ?, paused_because = ?, description = ?, until_text = ?, request = ?,
                 folder = ?, provider = ?, base_url = ?, model = ?, effort = ?
             WHERE id = ?",
        )
        .bind(&stored.job.name)
        .bind(&stored.job.prompt)
        .bind(cron)
        .bind(run_at)
        .bind(stored.status.as_str())
        .bind(stored.job.next_run_at)
        .bind(stored.updated_at)
        .bind(&stored.paused_because)
        .bind(&stored.job.description)
        .bind(&stored.job.until)
        .bind(&stored.job.request)
        .bind(&stored.job.folder)
        .bind(&stored.job.provider)
        .bind(&stored.job.base_url)
        .bind(&stored.job.model)
        .bind(&stored.job.effort)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Ok(stored)))
    }

    /// Remove job `id` with its runs, and return the threads those were given of
    /// their own, which stay: none for a job that comes back to a thread. `None`
    /// when there was no such job.
    pub async fn delete_job(&self, id: &str) -> Result<Option<Vec<String>>> {
        // In one step: a run that starts now is among them, or finds itself
        // gone.
        let mut tx = self.pool.begin_immediate().await?;
        let threads: Vec<(String,)> = sqlx::query_as(
            "SELECT DISTINCT r.thread_id FROM scheduled_runs r
             JOIN scheduled_jobs j ON j.id = r.job_id
             WHERE r.job_id = ? AND j.thread_id IS NULL AND r.thread_id IS NOT NULL",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM scheduled_runs WHERE job_id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let result = sqlx::query("DELETE FROM scheduled_jobs WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let threads = threads.into_iter().map(|(id,)| id).collect();
        Ok((result.rows_affected() > 0).then_some(threads))
    }

    /// Pause the active jobs that come back to thread `thread_id`, which they
    /// can't any more, saying why, and return them.
    pub async fn pause_jobs_of(
        &self,
        thread_id: &str,
        because: &str,
        now: i64,
    ) -> Result<Vec<Job>> {
        let rows: Vec<JobRow> = sqlx::query_as(concat!(
            "UPDATE scheduled_jobs
             SET status = 'paused', next_run_at = NULL, paused_because = ?, updated_at = ?
             WHERE thread_id = ? AND status = 'active'
             RETURNING ",
            job_columns!()
        ))
        .bind(because)
        .bind(now)
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(Job::try_from).collect()
    }

    /// Take a due run: write it, `started` or skipped for a reason, and move
    /// its job on, in one step. `None` when it isn't to be had any more
    /// ([`DueRun::seen`]).
    pub async fn claim_run(
        &self,
        due: DueRun<'_>,
        skipped: Option<&str>,
        now: i64,
    ) -> Result<Option<JobRun>> {
        let mut tx = self.pool.begin_immediate().await?;
        let moved = sqlx::query(
            "UPDATE scheduled_jobs SET next_run_at = ?, status = ?
             WHERE id = ? AND status = 'active' AND next_run_at = ?",
        )
        .bind(due.next)
        .bind(match due.next {
            Some(_) => JobStatus::Active.as_str(),
            None => JobStatus::Finished.as_str(),
        })
        .bind(due.job_id)
        .bind(due.seen)
        .execute(&mut *tx)
        .await?;
        if moved.rows_affected() == 0 {
            return Ok(None);
        }
        // It ran at that time already, when the clock was set back since: the
        // job moves on all the same.
        let run = Self::insert_run(&mut tx, due.job_id, due.due_at, false, skipped, now).await?;
        tx.commit().await?;
        Ok(run)
    }

    /// Start a run of job `job_id` that the user asked for at `now`: its
    /// schedule stays as it is. `None` without such a job.
    pub async fn ask_for_run(&self, job_id: &str, now: i64) -> Result<Option<JobRun>> {
        let mut tx = self.pool.begin_immediate().await?;
        let job: Option<(String,)> = sqlx::query_as("SELECT id FROM scheduled_jobs WHERE id = ?")
            .bind(job_id)
            .fetch_optional(&mut *tx)
            .await?;
        if job.is_none() {
            return Ok(None);
        }
        let run = Self::insert_run(&mut tx, job_id, now, true, None, now).await?;
        tx.commit().await?;
        Ok(run)
    }

    async fn insert_run(
        conn: &mut sqlx::SqliteConnection,
        job_id: &str,
        due_at: i64,
        asked: bool,
        skipped: Option<&str>,
        now: i64,
    ) -> Result<Option<JobRun>> {
        let row: Option<RunRow> = sqlx::query_as(concat!(
            "INSERT INTO scheduled_runs
                 (id, job_id, due_at, asked, status, reason, started_at, ended_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT DO NOTHING
             RETURNING ",
            run_columns!()
        ))
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(job_id)
        .bind(due_at)
        .bind(asked)
        .bind(match skipped {
            Some(_) => RunStatus::Skipped.as_str(),
            None => RunStatus::Running.as_str(),
        })
        .bind(skipped)
        .bind(skipped.is_none().then_some(now))
        .bind(skipped.is_some().then_some(now))
        .fetch_optional(&mut *conn)
        .await?;
        row.map(JobRun::try_from).transpose()
    }

    /// Run `id` works in thread `thread_id`; whether there is such a run going on.
    pub async fn run_in_thread(&self, id: &str, thread_id: &str) -> Result<bool> {
        let noted = sqlx::query(
            "UPDATE scheduled_runs SET thread_id = ? WHERE id = ? AND status = 'running'",
        )
        .bind(thread_id)
        .bind(id)
        .execute_write(&self.pool)
        .await?;
        Ok(noted.rows_affected() > 0)
    }

    /// Run `id` is over, as `end` says, at `now`: the run as it is then, or
    /// `None` when it was over already, or is gone.
    pub async fn end_run(&self, id: &str, end: RunEnd, now: i64) -> Result<Option<JobRun>> {
        let row: Option<RunRow> = sqlx::query_as(concat!(
            "UPDATE scheduled_runs
             SET status = ?, reason = ?, summary = ?, tokens = ?, ended_at = ?,
                 needs_user = ?, quiet = ?
             WHERE id = ? AND status = 'running'
             RETURNING ",
            run_columns!()
        ))
        .bind(end.status.as_str())
        .bind(end.reason)
        .bind(end.summary)
        .bind(end.tokens)
        .bind(now)
        .bind(end.needs_user)
        .bind(end.quiet)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(JobRun::try_from).transpose()
    }

    /// Whether run `id`, which goes on, waits for the user. The run, if that
    /// changed.
    pub async fn run_needs_user(&self, id: &str, needs: bool) -> Result<Option<JobRun>> {
        let row: Option<RunRow> = sqlx::query_as(concat!(
            "UPDATE scheduled_runs SET needs_user = ?1 WHERE needs_user != ?1 AND id = ?2
             RETURNING ",
            run_columns!()
        ))
        .bind(needs)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(JobRun::try_from).transpose()
    }

    /// The runs that are over in thread `thread_id` need the user no more; those
    /// that did.
    pub async fn runs_need_no_one(&self, thread_id: &str) -> Result<Vec<JobRun>> {
        let rows: Vec<RunRow> = sqlx::query_as(concat!(
            "UPDATE scheduled_runs SET needs_user = 0
             WHERE needs_user = 1 AND status != 'running' AND thread_id = ?
             RETURNING ",
            run_columns!()
        ))
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(JobRun::try_from).collect()
    }

    /// Job `job_id`'s runs, the latest first, `limit` of them: those before run
    /// `before` if that is given.
    pub async fn list_runs(
        &self,
        job_id: &str,
        before: Option<&str>,
        limit: i64,
    ) -> Result<Vec<JobRun>> {
        // Two can be due in one second: one asked for, one by the schedule.
        let rows: Vec<RunRow> = sqlx::query_as(select_runs!(
            "WHERE job_id = ?1 AND (?2 IS NULL OR (due_at, rowid) <
                 (SELECT due_at, rowid FROM scheduled_runs WHERE id = ?2))
             ORDER BY due_at DESC, rowid DESC LIMIT ?3"
        ))
        .bind(job_id)
        .bind(before)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(JobRun::try_from).collect()
    }

    /// The runs a list of the jobs shows, however old: those that need the user
    /// and aren't over since before `since`, and each job's last that had a
    /// thread.
    pub async fn runs_to_show(&self, since: i64) -> Result<Vec<JobRun>> {
        let rows: Vec<RunRow> = sqlx::query_as(select_runs!(
            "WHERE needs_user = 1 AND (ended_at IS NULL OR ended_at > ?1)
                OR rowid IN (SELECT MAX(rowid) FROM scheduled_runs
                             WHERE thread_id IS NOT NULL GROUP BY job_id)
             ORDER BY due_at DESC, rowid DESC"
        ))
        .bind(since)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(JobRun::try_from).collect()
    }

    /// Move an active job's next run from `seen` to `next`, as when the
    /// computer's time zone changed; whether it was still at `seen`.
    pub async fn move_job(&self, id: &str, seen: i64, next: i64) -> Result<bool> {
        let moved = sqlx::query(
            "UPDATE scheduled_jobs SET next_run_at = ?
             WHERE id = ? AND status = 'active' AND next_run_at = ?",
        )
        .bind(next)
        .bind(id)
        .bind(seen)
        .execute_write(&self.pool)
        .await?;
        Ok(moved.rows_affected() > 0)
    }

    /// When job `job_id` last began a run before `before`, in Unix seconds.
    pub async fn last_began(&self, job_id: &str, before: i64) -> Result<Option<i64>> {
        let (at,): (Option<i64>,) = sqlx::query_as(
            "SELECT MAX(started_at) FROM scheduled_runs WHERE job_id = ? AND started_at < ?",
        )
        .bind(job_id)
        .bind(before)
        .fetch_one(&self.pool)
        .await?;
        Ok(at)
    }

    /// Every run that is said to go on: this server's, another's, or one's
    /// that is gone.
    pub async fn unfinished_runs(&self) -> Result<Vec<JobRun>> {
        let rows: Vec<RunRow> = sqlx::query_as(select_runs!("WHERE status = 'running'"))
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(JobRun::try_from).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    async fn db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("koda.db")).await.unwrap();
        (dir, db)
    }

    fn job(schedule: JobSchedule) -> NewJob {
        NewJob {
            name: "Check the build".into(),
            prompt: "Look at the last build.".into(),
            description: Some("Says whether the build passes".into()),
            until: None,
            request: Some("check the build every morning".into()),
            schedule,
            next_run_at: Some(2_000),
            thread_id: None,
            created_by: Some("t1".into()),
            folder: "/work".into(),
            provider: "anthropic".into(),
            base_url: None,
            model: "claude-opus".into(),
            effort: Some("medium".into()),
        }
    }

    #[tokio::test]
    async fn a_job_reads_back_as_it_was_stored() {
        let (_dir, db) = db().await;
        let daily = db
            .create_job(job(JobSchedule::Cron("30 8 * * 1-4".into())), 1_000)
            .await
            .unwrap();
        let once = NewJob {
            thread_id: Some("t2".into()),
            request: None,
            effort: None,
            base_url: Some("http://localhost:1234/v1".into()),
            ..job(JobSchedule::Once(2_000))
        };
        let once = db.create_job(once, 1_001).await.unwrap();
        assert_eq!(
            db.list_jobs().await.unwrap(),
            [daily.clone(), once.clone()],
            "oldest first"
        );
        assert_eq!(db.get_job(&once.id).await.unwrap(), Some(once.clone()));
        assert_eq!(db.delete_job(&once.id).await.unwrap(), Some(vec![]));
        assert_eq!(db.delete_job(&once.id).await.unwrap(), None, "gone already");
        assert_eq!(db.list_jobs().await.unwrap(), [daily]);
    }

    #[tokio::test]
    async fn a_change_keeps_what_it_doesnt_name() {
        let (_dir, db) = db().await;
        let made = db
            .create_job(job(JobSchedule::Cron("0 9 * * *".into())), 1_000)
            .await
            .unwrap();
        let renamed = |_: &Job| {
            Ok::<_, Infallible>(JobUpdate {
                name: Some("Build".into()),
                prompt: Some("Look at it.".into()),
                description: Some(None),
                until: Some(Some("it passes".into())),
                request: Some(Some("until it passes".into())),
                runs_with: Some(RunsWith {
                    folder: "/other".into(),
                    provider: "openai".into(),
                    base_url: None,
                    model: "m".into(),
                    effort: None,
                }),
                ..Default::default()
            })
        };
        let Ok(made) = db
            .update_job(&made.id, 1_200, renamed)
            .await
            .unwrap()
            .unwrap();
        let stored = db.get_job(&made.id).await.unwrap().unwrap();
        assert_eq!(stored, made);
        assert_eq!(stored.job.name, "Build");
        assert_eq!(stored.job.prompt, "Look at it.");
        assert_eq!(stored.job.description, None);
        assert_eq!(stored.job.until.as_deref(), Some("it passes"));
        assert_eq!(stored.job.folder, "/other");
        assert_eq!((&*stored.job.provider, &*stored.job.model), ("openai", "m"));
        assert_eq!(stored.job.effort, None);
        assert_eq!(stored.job.request.as_deref(), Some("until it passes"));
        assert_eq!(stored.job.next_run_at, Some(2_000), "not moved");
        let update = |_: &Job| {
            Ok::<_, Infallible>(JobUpdate {
                schedule: Some(JobSchedule::Once(5_000)),
                next_run_at: Some(Some(5_000)),
                ..Default::default()
            })
        };
        let Ok(changed) = db
            .update_job(&made.id, 1_500, update)
            .await
            .unwrap()
            .unwrap();
        let expected = Job {
            job: NewJob {
                schedule: JobSchedule::Once(5_000),
                next_run_at: Some(5_000),
                ..made.job.clone()
            },
            updated_at: 1_500,
            ..made.clone()
        };
        assert_eq!(changed, expected);
        assert_eq!(db.get_job(&made.id).await.unwrap(), Some(expected));
    }

    #[tokio::test]
    async fn a_refused_change_leaves_the_job_and_the_store_free() {
        let (_dir, db) = db().await;
        let made = db
            .create_job(job(JobSchedule::Cron("0 9 * * *".into())), 1_000)
            .await
            .unwrap();
        let refused = db
            .update_job(&made.id, 1_500, |job| {
                Err::<JobUpdate, _>(job.job.name.clone())
            })
            .await
            .unwrap();
        assert_eq!(refused, Some(Err("Check the build".to_string())));
        assert_eq!(db.get_job(&made.id).await.unwrap(), Some(made.clone()));
        let none = db
            .update_job("nope", 1_500, |_| Ok::<_, Infallible>(JobUpdate::default()))
            .await
            .unwrap();
        assert!(none.is_none());
        let removed = db.delete_job(&made.id).await.unwrap();
        assert!(removed.is_some(), "nothing is locked");
    }

    /// One row written by something else mustn't hide every other job.
    #[tokio::test]
    async fn a_job_that_cant_be_read_doesnt_hide_the_others() {
        let (_dir, db) = db().await;
        let bad = db
            .create_job(job(JobSchedule::Once(2_000)), 1_000)
            .await
            .unwrap();
        let good = db
            .create_job(job(JobSchedule::Once(3_000)), 1_001)
            .await
            .unwrap();
        sqlx::query("UPDATE scheduled_jobs SET status = 'asleep' WHERE id = ?")
            .bind(&bad.id)
            .execute(db.pool())
            .await
            .unwrap();
        assert_eq!(db.list_jobs().await.unwrap(), [good]);
        let error = db.get_job(&bad.id).await.unwrap_err();
        assert!(error.to_string().contains("asleep"), "{error:#}");
    }

    /// A time that comes a second time, the clock having been set back, doesn't
    /// run again, and the job moves on.
    #[tokio::test]
    async fn a_time_that_comes_twice_runs_once() {
        let (_dir, db) = db().await;
        let made = job(JobSchedule::Cron("0 9 * * *".into()));
        let id = db.create_job(made, 1_000).await.unwrap().id;
        let due = |seen, next| DueRun {
            job_id: &id,
            seen,
            due_at: 2_000,
            next: Some(next),
        };
        let claimed = db.claim_run(due(2_000, 3_000), None, 2_000).await.unwrap();
        assert!(claimed.is_some());
        assert!(db.move_job(&id, 3_000, 2_000).await.unwrap());
        let again = db.claim_run(due(2_000, 4_000), None, 2_000).await.unwrap();
        assert_eq!(again, None);
        let job = db.get_job(&id).await.unwrap().unwrap();
        assert_eq!(job.job.next_run_at, Some(4_000));
        assert_eq!(db.list_runs(&id, None, 5).await.unwrap().len(), 1);
    }

    /// A run that needs the user shows however many came after it, for as long
    /// as it can be answered, and so does the last one that has a thread.
    #[tokio::test]
    async fn runs_that_matter_arent_lost_behind_newer_ones() {
        let (_dir, db) = db().await;
        let made = job(JobSchedule::Cron("* * * * *".into()));
        let id = db.create_job(made, 1_000).await.unwrap().id;
        let ended = |needs_user| RunEnd {
            status: RunStatus::Completed,
            reason: None,
            summary: None,
            needs_user,
            quiet: false,
            tokens: 0,
        };
        let mut ids = Vec::new();
        for at in [2_000, 3_000, 4_000, 5_000] {
            let due = DueRun {
                job_id: &id,
                seen: at,
                due_at: at,
                next: Some(at + 1_000),
            };
            db.move_job(
                &id,
                db.get_job(&id)
                    .await
                    .unwrap()
                    .unwrap()
                    .job
                    .next_run_at
                    .unwrap(),
                at,
            )
            .await
            .unwrap();
            let run = db.claim_run(due, None, at).await.unwrap().unwrap();
            if at == 4_000 {
                db.run_in_thread(&run.id, "t").await.unwrap();
            }
            db.end_run(&run.id, ended(at < 4_000), at).await.unwrap();
            ids.push(run.id);
        }
        let shown = db.runs_to_show(2_500).await.unwrap();
        let shown: Vec<_> = shown.iter().map(|run| &run.id).collect();
        assert_eq!(shown, [&ids[2], &ids[1]]);
    }
}
