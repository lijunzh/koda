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
    /// The mode they run in.
    pub mode: String,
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
}

/// A change to a job. What is `None` stays as it is.
#[derive(Debug, Clone, Default)]
pub struct JobUpdate {
    /// A new name.
    pub name: Option<String>,
    /// New instructions.
    pub prompt: Option<String>,
    /// A new schedule.
    pub schedule: Option<JobSchedule>,
    /// A new status.
    pub status: Option<JobStatus>,
    /// When it is due next, if that changes with the rest.
    pub next_run_at: Option<Option<i64>>,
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
    mode: String,
    provider: String,
    base_url: Option<String>,
    model: String,
    effort: Option<String>,
    created_at: i64,
    updated_at: i64,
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
                request: row.request,
                schedule,
                next_run_at: row.next_run_at,
                thread_id: row.thread_id,
                created_by: row.created_by,
                folder: row.folder,
                mode: row.mode,
                provider: row.provider,
                base_url: row.base_url,
                model: row.model,
                effort: row.effort,
            },
            created_at: row.created_at,
            updated_at: row.updated_at,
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

    /// Store a new job, active, made at `now`.
    pub async fn create_job(&self, new: NewJob, now: i64) -> Result<Job> {
        let id = uuid::Uuid::new_v4().to_string();
        let (cron, run_at) = columns(&new.schedule);
        sqlx::query(
            "INSERT INTO scheduled_jobs (id, name, prompt, request, cron, run_at, status,
                 next_run_at, thread_id, created_by, folder, mode, provider, base_url, model,
                 effort, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
        .bind(&new.mode)
        .bind(&new.provider)
        .bind(&new.base_url)
        .bind(&new.model)
        .bind(&new.effort)
        .bind(now)
        .bind(now)
        .execute_write(&self.pool)
        .await?;
        Ok(Job {
            id,
            job: new,
            status: JobStatus::Active,
            created_at: now,
            updated_at: now,
        })
    }

    /// Every job, oldest first. One whose row can't be read is left out, so
    /// that it doesn't take the others with it.
    pub async fn list_jobs(&self) -> Result<Vec<Job>> {
        let rows: Vec<JobRow> =
            sqlx::query_as("SELECT * FROM scheduled_jobs ORDER BY created_at, id")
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
        let row: Option<JobRow> = sqlx::query_as("SELECT * FROM scheduled_jobs WHERE id = ?")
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
        let row: Option<JobRow> = sqlx::query_as("SELECT * FROM scheduled_jobs WHERE id = ?")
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
        if let Some(schedule) = update.schedule {
            stored.job.schedule = schedule;
        }
        if let Some(status) = update.status {
            stored.status = status;
        }
        if let Some(next_run_at) = update.next_run_at {
            stored.job.next_run_at = next_run_at;
        }
        stored.updated_at = now;
        let (cron, run_at) = columns(&stored.job.schedule);
        sqlx::query(
            "UPDATE scheduled_jobs
             SET name = ?, prompt = ?, cron = ?, run_at = ?, status = ?, next_run_at = ?,
                 updated_at = ?
             WHERE id = ?",
        )
        .bind(&stored.job.name)
        .bind(&stored.job.prompt)
        .bind(cron)
        .bind(run_at)
        .bind(stored.status.as_str())
        .bind(stored.job.next_run_at)
        .bind(stored.updated_at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Ok(stored)))
    }

    /// Remove job `id`; whether there was one.
    pub async fn delete_job(&self, id: &str) -> Result<bool> {
        let result = sqlx::query("DELETE FROM scheduled_jobs WHERE id = ?")
            .bind(id)
            .execute_write(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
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
            request: Some("check the build every morning".into()),
            schedule,
            next_run_at: Some(2_000),
            thread_id: None,
            created_by: Some("t1".into()),
            folder: "/work".into(),
            mode: "auto".into(),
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
        assert!(db.delete_job(&once.id).await.unwrap());
        assert!(!db.delete_job(&once.id).await.unwrap(), "gone already");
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
        assert!(db.delete_job(&made.id).await.unwrap(), "nothing is locked");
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
}
