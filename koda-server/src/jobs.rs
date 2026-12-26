//! Scheduled jobs, as clients see and change them (`job/*`): the store's
//! rows put on the wire, and a client's change checked before it is written.

pub(crate) mod schedule;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use koda_protocol::job::{
    self as wire, JobListResponse, JobReadResponse, JobUpdateParams, JobUpdateResponse,
};
use koda_protocol::rpc::ErrorObject;
use koda_protocol::state::TrustMode;
use koda_state::db::Database;
use koda_state::db::jobs::{Job, JobRun, JobSchedule, JobStatus, JobUpdate, RunStatus};

use crate::thread::{internal, invalid};
use schedule::Schedule;

/// The name the shared server's scheduler gives as a client of its host, which
/// a thread it starts records.
pub(crate) const SCHEDULER: &str = "koda-scheduler";

/// How many runs `job/runs/list` gives without a `limit`, and at most.
const DEFAULT_RUNS: u32 = 20;
const MAX_RUNS: u32 = 100;
/// How long what a run left out can still be allowed, in seconds: as long as
/// the thread keeps the offer.
const NEEDS_USER_FOR: i64 = 24 * 60 * 60;

/// The longest name a job may have, in characters: a thread's.
const MAX_NAME: usize = 100;
/// The longest instructions, in characters.
const MAX_PROMPT: usize = 20_000;

/// `job/list`.
pub(crate) async fn list(db: &Database) -> Result<JobListResponse, ErrorObject> {
    let jobs = db.list_jobs().await.map_err(unread)?;
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    Ok(JobListResponse {
        data: jobs.into_iter().map(|job| on_wire(job, now, &tz)).collect(),
    })
}

/// `job/read`.
pub(crate) async fn read(db: &Database, id: &str) -> Result<JobReadResponse, ErrorObject> {
    let job = db.get_job(id).await.map_err(unread)?;
    let job = job.ok_or_else(|| no_job(id))?;
    Ok(JobReadResponse {
        job: on_wire(job, Timestamp::now(), &TimeZone::system()),
    })
}

/// `job/update`.
pub(crate) async fn update(
    db: &Database,
    params: JobUpdateParams,
) -> Result<JobUpdateResponse, ErrorObject> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    let id = params.job_id.clone();
    let job = db
        .update_job(&id, now.as_second(), |job| changed(job, params, now, &tz))
        .await
        .map_err(|e| internal(format!("couldn't change the job: {e:#}")))?
        .ok_or_else(|| no_job(&id))?
        .map_err(invalid)?;
    Ok(JobUpdateResponse {
        job: on_wire(job, now, &tz),
    })
}

/// `job/delete`: the threads its runs were given, `None` when there was no such
/// job.
pub(crate) async fn delete(db: &Database, id: &str) -> Result<Option<Vec<String>>, ErrorObject> {
    let deleted = db.delete_job(id).await;
    deleted.map_err(|e| internal(format!("couldn't remove the job: {e:#}")))
}

/// `job/runs/list`.
pub(crate) async fn runs(
    db: &Database,
    params: wire::JobRunsListParams,
) -> Result<wire::JobRunsListResponse, ErrorObject> {
    let limit = params.limit.unwrap_or(DEFAULT_RUNS).clamp(1, MAX_RUNS);
    let runs = db
        .list_runs(&params.job_id, params.before.as_deref(), i64::from(limit))
        .await
        .map_err(unread)?;
    let now = Timestamp::now().as_second();
    Ok(wire::JobRunsListResponse {
        data: runs.into_iter().map(|run| run_on_wire(run, now)).collect(),
    })
}

/// Pause the jobs that come back to thread `thread_id`, for `because`, and
/// return them.
pub(crate) async fn pause_of(db: &Database, thread_id: &str, because: &str) -> Vec<wire::Job> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    match db.pause_jobs_of(thread_id, because, now.as_second()).await {
        Ok(jobs) => jobs.into_iter().map(|job| on_wire(job, now, &tz)).collect(),
        Err(e) => {
            tracing::warn!("couldn't pause the jobs of thread {thread_id}: {e:#}");
            Vec::new()
        }
    }
}

/// `run` as clients are told of it at `now`, in Unix seconds.
pub(crate) fn run_on_wire(run: JobRun, now: i64) -> wire::JobRun {
    let open = run
        .ended_at
        .is_none_or(|ended| now - ended < NEEDS_USER_FOR);
    wire::JobRun {
        id: run.id,
        job_id: run.job_id,
        due_at: run.due_at,
        status: match run.status {
            RunStatus::Running => wire::JobRunStatus::Running,
            RunStatus::Completed => wire::JobRunStatus::Completed,
            RunStatus::Failed => wire::JobRunStatus::Failed,
            RunStatus::Stopped => wire::JobRunStatus::Stopped,
            RunStatus::Skipped => wire::JobRunStatus::Skipped,
        },
        reason: run.reason,
        thread_id: run.thread_id,
        summary: run.summary,
        needs_user: run.needs_user && open,
        tokens: run.tokens,
        started_at: run.started_at,
        ended_at: run.ended_at,
    }
}

pub(crate) fn no_job(id: &str) -> ErrorObject {
    invalid(format!("no job {id:?}"))
}

fn unread(e: anyhow::Error) -> ErrorObject {
    internal(format!("couldn't read the scheduled jobs: {e:#}"))
}

/// What `params` changes about `job`, or why it can't.
fn changed(
    job: &Job,
    params: JobUpdateParams,
    now: Timestamp,
    tz: &TimeZone,
) -> Result<JobUpdate, String> {
    let name = params
        .name
        .map(|name| checked("a job's name", &name, MAX_NAME))
        .transpose()?;
    let prompt = params
        .prompt
        .map(|prompt| checked("a job's instructions", &prompt, MAX_PROMPT))
        .transpose()?;
    let new_schedule = params.schedule.map(stored);
    let read = Schedule::read(new_schedule.as_ref().unwrap_or(&job.job.schedule));
    let status = match params.status {
        Some(wire::JobStatus::Active) => JobStatus::Active,
        Some(wire::JobStatus::Paused) => JobStatus::Paused,
        Some(wire::JobStatus::Finished) if job.status != JobStatus::Finished => {
            return Err("a job finishes by itself; pause it, or remove it".into());
        }
        // A finished job has something to run again.
        None | Some(wire::JobStatus::Finished)
            if job.status == JobStatus::Finished
                && new_schedule
                    .as_ref()
                    .is_some_and(|new| *new != job.job.schedule) =>
        {
            JobStatus::Active
        }
        None | Some(wire::JobStatus::Finished) => job.status,
    };
    let schedule = match (&new_schedule, &read) {
        (None, _) => None,
        (Some(_), Err(wrong)) => return Err(wrong.clone()),
        // One space between the fields, however it was written.
        (Some(_), Ok(Schedule::Cron(cron))) => Some(JobSchedule::Cron(cron.text().into())),
        (Some(once), Ok(Schedule::Once(_))) => Some(once.clone()),
    };
    // Sent back as it is, by a form that sends everything, it isn't new.
    let schedule = schedule.filter(|schedule| *schedule != job.job.schedule);
    if job.status == JobStatus::Finished && status == JobStatus::Paused && schedule.is_none() {
        return Err("the job has run and has nothing left to pause".into());
    }
    // Only these move the next run: a new name must not.
    let moves = schedule.is_some() || status != job.status;
    let next_run_at = match status {
        _ if !moves => None,
        JobStatus::Active => {
            let next = read?.next(now, tz);
            let next = next.ok_or("that time has passed; give the job a new one")?;
            Some(Some(next.as_second()))
        }
        JobStatus::Paused | JobStatus::Finished => {
            // A paused job's new time is checked now, not when it resumes.
            if schedule.is_some() && read?.next(now, tz).is_none() {
                return Err("that time has passed; give the job a new one".into());
            }
            Some(None)
        }
    };
    Ok(JobUpdate {
        name,
        prompt,
        schedule,
        status: (status != job.status).then_some(status),
        next_run_at,
    })
}

/// `text` without the space around it, if it says something in at most `most`
/// characters.
fn checked(what: &str, text: &str, most: usize) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{what} can't be empty"));
    }
    if text.chars().count() > most {
        return Err(format!("{what} can have at most {most} characters"));
    }
    Ok(text.to_string())
}

fn stored(schedule: wire::JobSchedule) -> JobSchedule {
    match schedule {
        wire::JobSchedule::Cron { expression } => JobSchedule::Cron(expression),
        wire::JobSchedule::Once { run_at } => JobSchedule::Once(run_at),
    }
}

/// `job` as clients are told of it, its schedule in words as seen at `now`.
pub(crate) fn on_wire(job: Job, now: Timestamp, tz: &TimeZone) -> wire::Job {
    let Job {
        id,
        job,
        status,
        created_at,
        updated_at,
        paused_because,
    } = job;
    let schedule_text = match Schedule::read(&job.schedule) {
        Ok(schedule) => schedule.words(now, tz),
        Err(wrong) => wrong,
    };
    wire::Job {
        id,
        name: job.name,
        prompt: job.prompt,
        request: job.request,
        schedule: match job.schedule {
            JobSchedule::Cron(expression) => wire::JobSchedule::Cron { expression },
            JobSchedule::Once(run_at) => wire::JobSchedule::Once { run_at },
        },
        schedule_text,
        status: match status {
            JobStatus::Active => wire::JobStatus::Active,
            JobStatus::Paused => wire::JobStatus::Paused,
            JobStatus::Finished => wire::JobStatus::Finished,
        },
        paused_because,
        next_run_at: job.next_run_at,
        thread_id: job.thread_id,
        created_by_thread_id: job.created_by,
        cwd: job.folder,
        // The stricter one, for a mode this Koda doesn't know.
        mode: TrustMode::parse(&job.mode).unwrap_or(TrustMode::Plan),
        model_provider: job.provider,
        model: job.model,
        effort: job.effort,
        created_at,
        updated_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koda_state::db::jobs::NewJob;

    fn job(schedule: JobSchedule, status: JobStatus) -> Job {
        let next_run_at = (status == JobStatus::Active).then_some(77);
        Job {
            id: "j".into(),
            job: NewJob {
                name: "Check the build".into(),
                prompt: "Look at the last build.".into(),
                request: None,
                schedule,
                next_run_at,
                thread_id: None,
                created_by: None,
                folder: "/work".into(),
                mode: "auto".into(),
                provider: "anthropic".into(),
                base_url: None,
                model: "claude-opus".into(),
                effort: None,
            },
            status,
            created_at: 0,
            updated_at: 0,
            paused_because: None,
        }
    }

    /// 2026-12-26, a Saturday, 10:00 UTC.
    const NOW: i64 = 1_798_279_200;
    const HOUR: i64 = 3_600;

    fn change(job: &Job, params: JobUpdateParams) -> Result<JobUpdate, String> {
        let now = Timestamp::from_second(NOW).unwrap();
        changed(job, params, now, &TimeZone::UTC)
    }

    fn cron(expression: &str) -> wire::JobSchedule {
        wire::JobSchedule::Cron {
            expression: expression.into(),
        }
    }

    #[test]
    fn a_change_moves_the_next_run_only_when_it_must() {
        use JobStatus::{Active, Finished, Paused};
        let daily = || JobSchedule::Cron("0 9 * * *".into());
        let past = || JobSchedule::Once(NOW - HOUR);
        let status = |status| JobUpdateParams {
            status: Some(status),
            ..Default::default()
        };
        let schedule = |schedule| JobUpdateParams {
            schedule: Some(schedule),
            ..Default::default()
        };
        let once = |run_at| schedule(wire::JobSchedule::Once { run_at });
        let named = JobUpdateParams {
            name: Some("  Build ".into()),
            ..Default::default()
        };
        // What the job is, what is asked, then its new status and next run.
        for (what, job, params, expected) in [
            ("a name", job(daily(), Active), named, (None, None)),
            (
                "a pause",
                job(daily(), Active),
                status(wire::JobStatus::Paused),
                (Some(Paused), Some(None)),
            ),
            (
                "a resume counts from now",
                job(daily(), Paused),
                status(wire::JobStatus::Active),
                (Some(Active), Some(Some(NOW + 23 * HOUR))),
            ),
            (
                "the schedule it has, on a job that is due",
                job(daily(), Active),
                JobUpdateParams {
                    name: Some("Build".into()),
                    ..schedule(cron("0  9 * * *"))
                },
                (None, None),
            ),
            (
                "the time it had, on a finished job",
                job(past(), Finished),
                once(NOW - HOUR),
                (None, None),
            ),
            (
                "a finished job sent whole, with a new name",
                job(past(), Finished),
                JobUpdateParams {
                    name: Some("Build".into()),
                    status: Some(wire::JobStatus::Finished),
                    ..once(NOW - HOUR)
                },
                (None, None),
            ),
            (
                "a new time for later, paused",
                job(past(), Finished),
                JobUpdateParams {
                    status: Some(wire::JobStatus::Paused),
                    ..once(NOW + HOUR)
                },
                (Some(Paused), Some(None)),
            ),
            (
                "active already",
                job(daily(), Active),
                status(wire::JobStatus::Active),
                (None, None),
            ),
            (
                "a new schedule",
                job(daily(), Active),
                schedule(cron("0 12 * * *")),
                (None, Some(Some(NOW + 2 * HOUR))),
            ),
            (
                "one for a paused job, which stays so",
                job(daily(), Paused),
                schedule(cron("0 12 * * *")),
                (None, Some(None)),
            ),
            (
                "a new time for a finished job",
                job(past(), Finished),
                once(NOW + HOUR),
                (Some(Active), Some(Some(NOW + HOUR))),
            ),
        ] {
            let update = change(&job, params).unwrap();
            assert_eq!((update.status, update.next_run_at), expected, "{what}");
        }
    }

    #[test]
    fn a_change_that_cant_be_is_refused_with_the_reason() {
        let active = job(JobSchedule::Cron("0 9 * * *".into()), JobStatus::Active);
        let paused = job(JobSchedule::Once(NOW - HOUR), JobStatus::Paused);
        let finished = job(JobSchedule::Once(NOW - HOUR), JobStatus::Finished);
        let params = JobUpdateParams::default;
        for (job, params, says) in [
            (
                &active,
                JobUpdateParams {
                    name: Some(" ".into()),
                    ..params()
                },
                "name can't be empty",
            ),
            (
                &active,
                JobUpdateParams {
                    name: Some("é".repeat(101)),
                    ..params()
                },
                "at most 100",
            ),
            (
                &active,
                JobUpdateParams {
                    prompt: Some("\n".into()),
                    ..params()
                },
                "instructions can't be empty",
            ),
            (
                &active,
                JobUpdateParams {
                    schedule: Some(cron("0 25 * * *")),
                    ..params()
                },
                "can't be the hour",
            ),
            (
                &active,
                JobUpdateParams {
                    status: Some(wire::JobStatus::Finished),
                    ..params()
                },
                "finishes by itself",
            ),
            (
                &finished,
                JobUpdateParams {
                    status: Some(wire::JobStatus::Paused),
                    ..params()
                },
                "nothing left to pause",
            ),
            (
                &active,
                JobUpdateParams {
                    prompt: Some("x".repeat(20_001)),
                    ..params()
                },
                "at most 20000",
            ),
            (
                &paused,
                JobUpdateParams {
                    status: Some(wire::JobStatus::Active),
                    ..params()
                },
                "has passed",
            ),
            (
                &paused,
                JobUpdateParams {
                    schedule: Some(wire::JobSchedule::Once { run_at: NOW }),
                    ..params()
                },
                "has passed",
            ),
        ] {
            let refused = change(job, params).unwrap_err();
            assert!(refused.contains(says), "{refused}");
        }
        let spaced = JobUpdateParams {
            schedule: Some(cron(" 0  9 * * 1 ")),
            ..params()
        };
        assert_eq!(
            change(&active, spaced).unwrap().schedule,
            Some(JobSchedule::Cron("0 9 * * 1".into()))
        );
    }

    /// A mode this Koda doesn't know is shown as the one that may do less.
    #[test]
    fn an_unknown_mode_is_shown_as_plan() {
        let mut job = job(JobSchedule::Once(NOW), JobStatus::Active);
        job.job.mode = "yolo".into();
        let now = Timestamp::from_second(NOW).unwrap();
        assert_eq!(on_wire(job, now, &TimeZone::UTC).mode, TrustMode::Plan);
    }
}
