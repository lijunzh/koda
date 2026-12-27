//! Scheduled jobs, as clients see and change them (`job/*`): the store's
//! rows put on the wire, and a client's change checked before it is written.

pub(crate) mod schedule;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use koda_core::tools::jobs::{MAX_REQUEST, one_line};
use koda_protocol::job::{
    self as wire, JobListResponse, JobReadResponse, JobUpdateParams, JobUpdateResponse,
};
use koda_protocol::rpc::ErrorObject;
use koda_protocol::state::TrustMode;
use koda_state::db::Database;
use koda_state::db::jobs::{
    Job, JobRun, JobSchedule, JobStatus, JobUpdate, NewJob, RunStatus, RunsWith,
};
use koda_state::thread_store::{JOB_CHANGE_KEYS, ThreadStore};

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
/// The longest description, and end, in characters.
const MAX_WORDS: usize = 200;
/// How many jobs may be active at once: Claude Code's 50 in a session.
const MAX_ACTIVE: usize = 50;

/// `job/list`.
pub(crate) async fn list(db: &Database) -> Result<JobListResponse, ErrorObject> {
    let jobs = db.list_jobs().await.map_err(unread)?;
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    let seconds = now.as_second();
    let runs = db.runs_to_show(seconds - NEEDS_USER_FOR).await;
    let runs = runs.map_err(unread)?.into_iter();
    Ok(JobListResponse {
        data: jobs.into_iter().map(|job| on_wire(job, now, &tz)).collect(),
        runs: runs.map(|run| run_on_wire(run, seconds)).collect(),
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

/// `job/create`, in `folder`. `made_in` is the thread whose model makes it and
/// the endpoint of its provider; a client's own takes the config's.
pub(crate) async fn create(
    db: &Database,
    params: wire::JobCreateParams,
    folder: &std::path::Path,
    made_in: Option<(String, String)>,
) -> Result<wire::JobCreateResponse, ErrorObject> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    if is_full(db).await? {
        return Err(invalid(full()));
    }
    let schedule = stored(params.schedule);
    let read = Schedule::read(&schedule).map_err(invalid)?;
    let next = read.next(now, &tz);
    let next = next.ok_or_else(|| invalid("that time has passed; give the job a new one"))?;
    let (created_by, base_url) = made_in.unzip();
    let new = NewJob {
        name: checked("a job's name", &one_line(&params.name), MAX_NAME).map_err(invalid)?,
        prompt: checked("a job's instructions", &params.prompt, MAX_PROMPT).map_err(invalid)?,
        description: words("a job's description", line(params.description), MAX_WORDS)?,
        until: words("a job's end", line(params.until), MAX_WORDS)?,
        request: words("the request", params.request, MAX_REQUEST)?,
        schedule: match read {
            // One space between the fields, however it was written.
            Schedule::Cron(cron) => JobSchedule::Cron(cron.text().into()),
            Schedule::Once(_) => schedule,
        },
        next_run_at: Some(next.as_second()),
        thread_id: params.thread_id,
        created_by,
        folder: folder.to_string_lossy().into_owned(),
        mode: params.mode.as_str().into(),
        provider: params.model_provider,
        base_url,
        model: params.model,
        effort: params.effort,
    };
    let job = db.create_job(new, now.as_second()).await;
    let job = job.map_err(|e| internal(format!("couldn't make the job: {e:#}")))?;
    Ok(wire::JobCreateResponse {
        job: on_wire(job, now, &tz),
    })
}

/// [`one_line`] of a text there may be.
fn line(text: Option<String>) -> Option<String> {
    text.as_deref().map(one_line)
}

/// Whether as many jobs are active as may be.
async fn is_full(db: &Database) -> Result<bool, ErrorObject> {
    let jobs = db.list_jobs().await.map_err(unread)?;
    let active = jobs.iter().filter(|job| job.status == JobStatus::Active);
    Ok(active.count() >= MAX_ACTIVE)
}

fn full() -> String {
    format!("there are {MAX_ACTIVE} scheduled jobs already; pause or remove one first")
}

/// Why a new job can't have these, which a client would be told.
pub(crate) fn check_new(
    name: &str,
    prompt: &str,
    description: &Option<String>,
    until: &Option<String>,
) -> Result<(), String> {
    checked("a job's name", name, MAX_NAME)?;
    checked("a job's instructions", prompt, MAX_PROMPT)?;
    for (what, text) in [("a job's description", description), ("a job's end", until)] {
        words(what, text.clone(), MAX_WORDS).map_err(|e| e.message)?;
    }
    Ok(())
}

/// `text` without the space around it, `None` when there is none, if it has at
/// most `most` characters.
fn words(what: &str, text: Option<String>, most: usize) -> Result<Option<String>, ErrorObject> {
    match text.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => checked(what, text, most).map(Some).map_err(invalid),
    }
}

/// `job/update`.
pub(crate) async fn update(
    db: &Database,
    params: JobUpdateParams,
) -> Result<JobUpdateResponse, ErrorObject> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    let id = params.job_id.clone();
    let is_full = is_full(db).await?;
    let job = db
        .update_job(&id, now.as_second(), |job| {
            allowed(job, params, is_full, now, &tz)
        })
        .await
        .map_err(|e| internal(format!("couldn't change the job: {e:#}")))?
        .ok_or_else(|| no_job(&id))?
        .map_err(invalid)?;
    Ok(JobUpdateResponse {
        job: on_wire(job, now, &tz),
    })
}

/// Why `job/update` would refuse `params`, if it would.
pub(crate) async fn check_update(
    db: &Database,
    params: JobUpdateParams,
) -> Result<(), ErrorObject> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    let job = db.get_job(&params.job_id).await.map_err(unread)?;
    let job = job.ok_or_else(|| no_job(&params.job_id))?;
    let is_full = is_full(db).await?;
    allowed(&job, params, is_full, now, &tz).map_err(invalid)?;
    Ok(())
}

/// [`changed`], unless it makes one more job active than there may be.
fn allowed(
    job: &Job,
    params: JobUpdateParams,
    is_full: bool,
    now: Timestamp,
    tz: &TimeZone,
) -> Result<JobUpdate, String> {
    let update = changed(job, params, now, tz)?;
    match update.status {
        Some(JobStatus::Active) if is_full => Err(full()),
        _ => Ok(update),
    }
}

/// What a call did to a job, as the server keeps it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeptChange {
    pub change: wire::JobChange,
    /// The endpoint of a removed job's provider, which clients aren't shown.
    pub base_url: Option<String>,
}

impl From<wire::JobChange> for KeptChange {
    fn from(change: wire::JobChange) -> Self {
        Self {
            change,
            base_url: None,
        }
    }
}

/// The endpoint of job `id`'s provider, if it has one of its own.
pub(crate) async fn endpoint(db: &Database, id: &str) -> Option<String> {
    let job = db.get_job(id).await.ok().flatten();
    job.and_then(|job| job.job.base_url)
}

/// Where a thread keeps what call `item_id` did to a job, for `job/undo`: the
/// server's own record, so a client can't have a job made it was never shown.
fn change_key(item_id: &str) -> String {
    format!("{JOB_CHANGE_KEYS}{item_id}")
}

/// Keep what a call did to a job, to take it back.
pub(crate) async fn keep_change(
    db: &Database,
    thread_id: &str,
    item_id: &str,
    change: &KeptChange,
) {
    let change = serde_json::to_string(change).unwrap_or_default();
    let key = change_key(item_id);
    if let Err(e) = db.set_metadata(thread_id, &key, &change).await {
        tracing::warn!("couldn't keep a job's change to take it back: {e:#}");
    }
}

/// What call `item_id` did to a job, unless it was taken back.
pub(crate) async fn kept_change(
    db: &Database,
    thread_id: &str,
    item_id: &str,
) -> Result<KeptChange, ErrorObject> {
    let kept = db.get_metadata(thread_id, &change_key(item_id)).await;
    kept.map_err(unread)?
        .and_then(|kept| serde_json::from_str(&kept).ok())
        .ok_or_else(|| invalid("there is nothing to take back, or it was already"))
}

/// It was taken back.
pub(crate) async fn forget_change(db: &Database, thread_id: &str, item_id: &str) {
    // Nothing reads as no change.
    if let Err(e) = db.set_metadata(thread_id, &change_key(item_id), "").await {
        tracing::warn!("couldn't note that a job's change was taken back: {e:#}");
    }
}

/// Whether two states of a job are the same to whoever made them: all but when
/// it runs next and was written last. By the time alone, a second change within
/// the second would pass for the first.
fn same(one: &wire::Job, other: &wire::Job) -> bool {
    let bare = |job: &wire::Job| wire::Job {
        next_run_at: None,
        updated_at: 0,
        schedule_text: String::new(),
        ..job.clone()
    };
    bare(one) == bare(other)
}

/// Make the job as it was `before`, where it still is as `after`; where there is
/// none after, make it again, with its provider at `base_url`.
pub(crate) async fn put_back(
    db: &Database,
    before: wire::Job,
    after: Option<wire::Job>,
    base_url: Option<String>,
) -> Result<wire::Job, ErrorObject> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    let schedule = stored(before.schedule);
    let next = Schedule::read(&schedule).map_err(invalid)?.next(now, &tz);
    // Its time may have come meanwhile.
    let (status, next_run_at) = match (before.status, next) {
        (wire::JobStatus::Active, Some(next)) => (JobStatus::Active, Some(next.as_second())),
        (wire::JobStatus::Paused, _) => (JobStatus::Paused, None),
        (wire::JobStatus::Active | wire::JobStatus::Finished, _) => (JobStatus::Finished, None),
    };
    let put = |e: anyhow::Error| internal(format!("couldn't put the job back: {e:#}"));
    let since = || invalid("the job was changed since; change it as you want it");
    let was_active = after
        .as_ref()
        .is_some_and(|after| after.status == wire::JobStatus::Active);
    if status == JobStatus::Active && !was_active && is_full(db).await? {
        return Err(invalid(full()));
    }
    let id = match after {
        Some(after) => {
            let stored = db.get_job(&after.id).await.map_err(unread)?;
            let stored = on_wire(stored.ok_or_else(since)?, now, &tz);
            if !same(&stored, &after) {
                return Err(since());
            }
            after.id
        }
        None => {
            let new = NewJob {
                name: before.name.clone(),
                prompt: before.prompt.clone(),
                description: before.description.clone(),
                until: before.until.clone(),
                request: before.request.clone(),
                schedule: schedule.clone(),
                next_run_at,
                thread_id: before.thread_id,
                created_by: before.created_by_thread_id,
                folder: before.cwd,
                mode: before.mode.as_str().into(),
                provider: before.model_provider,
                base_url,
                model: before.model,
                effort: before.effort,
            };
            db.create_job(new, now.as_second()).await.map_err(put)?.id
        }
    };
    let update = |_: &Job| {
        Ok::<_, std::convert::Infallible>(JobUpdate {
            name: Some(before.name),
            prompt: Some(before.prompt),
            description: Some(before.description),
            until: Some(before.until),
            request: Some(before.request),
            schedule: Some(schedule),
            status: Some(status),
            next_run_at: Some(next_run_at),
            runs_with: None,
        })
    };
    let job = db.update_job(&id, now.as_second(), update).await;
    let Ok(job) = job.map_err(put)?.ok_or_else(since)?;
    Ok(on_wire(job, now, &tz))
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
        quiet: run.quiet,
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
        .map(|name| checked("a job's name", &one_line(&name), MAX_NAME))
        .transpose()?;
    let prompt = params
        .prompt
        .map(|prompt| checked("a job's instructions", &prompt, MAX_PROMPT))
        .transpose()?;
    // Empty for none.
    let said = |what: &str, text: Option<String>, most: usize| match text {
        None => Ok(None),
        text => words(what, text, most).map(Some).map_err(|e| e.message),
    };
    let description = said("a job's description", line(params.description), MAX_WORDS)?;
    let until = said("a job's end", line(params.until), MAX_WORDS)?;
    let request = said("the request", params.request, MAX_REQUEST)?;
    if params.runs_with.is_some() && job.job.thread_id.is_some() {
        return Err("a job that comes back to a thread uses its folder, mode and model".into());
    }
    let runs_with = params.runs_with.map(|with| RunsWith {
        folder: with.cwd,
        mode: with.mode.as_str().into(),
        // The endpoint is the one the job was made with only for that provider.
        base_url: (with.model_provider == job.job.provider)
            .then(|| job.job.base_url.clone())
            .flatten(),
        provider: with.model_provider,
        model: with.model,
        effort: with.effort,
    });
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
        description,
        until,
        request,
        runs_with,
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

pub(crate) fn stored(schedule: wire::JobSchedule) -> JobSchedule {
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
        description: job.description,
        until: job.until,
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
pub(crate) mod tests {
    use super::*;

    /// A job as clients see it.
    pub(crate) fn on_the_wire() -> wire::Job {
        let job = job(JobSchedule::Cron("0 9 * * *".into()), JobStatus::Active);
        on_wire(job, Timestamp::from_second(NOW).unwrap(), &TimeZone::UTC)
    }

    /// Taken back once its time has passed, a one-time job's removal leaves it
    /// finished: it isn't made up for.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_time_that_passed_meanwhile_doesnt_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let removed = wire::Job {
            schedule: wire::JobSchedule::Once { run_at: 1_000 },
            ..on_the_wire()
        };
        let back = put_back(&db, removed, None, None).await.unwrap();
        assert_eq!(back.status, wire::JobStatus::Finished);
        assert_eq!(back.next_run_at, None);
    }

    /// What the runs work with changes as a whole. The endpoint stays with the
    /// provider it was made for, and a job that comes back to a thread has none
    /// of its own.
    #[test]
    fn another_provider_doesnt_get_the_endpoint_of_the_last() {
        let with = |provider: &str| JobUpdateParams {
            runs_with: Some(wire::JobRunsWith {
                cwd: "/work".into(),
                mode: TrustMode::Plan,
                model_provider: provider.into(),
                model: "m".into(),
                effort: None,
            }),
            ..Default::default()
        };
        let mut job = job(JobSchedule::Cron("0 9 * * *".into()), JobStatus::Active);
        job.job.base_url = Some("http://here".into());
        let url = |provider| {
            let update = change(&job, with(provider)).unwrap();
            update.runs_with.unwrap().base_url
        };
        assert_eq!(url("anthropic").as_deref(), Some("http://here"));
        assert_eq!(url("openai"), None);
        job.job.thread_id = Some("t".into());
        let refused = change(&job, with("anthropic")).unwrap_err();
        assert!(refused.contains("comes back to a thread"), "{refused}");
    }

    /// No more than fifty are active, however one becomes so.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_way_leads_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::init(dir.path()).await.unwrap();
        let mut ids = Vec::new();
        for _ in 0..=MAX_ACTIVE {
            let new = job(JobSchedule::Cron("0 9 * * *".into()), JobStatus::Active).job;
            ids.push(db.create_job(new, NOW).await.unwrap().id);
        }
        let set = |status| JobUpdateParams {
            job_id: ids[0].clone(),
            status: Some(status),
            ..Default::default()
        };
        update(&db, set(wire::JobStatus::Paused)).await.unwrap();
        let resumed = update(&db, set(wire::JobStatus::Active)).await;
        assert!(resumed.unwrap_err().message.contains("50 scheduled jobs"));
        // One that is active already may change.
        let rename = JobUpdateParams {
            job_id: ids[1].clone(),
            name: Some("Look".into()),
            ..Default::default()
        };
        update(&db, rename).await.unwrap();
        let removed = on_the_wire();
        let back = put_back(&db, removed, None, None).await;
        assert!(back.unwrap_err().message.contains("50 scheduled jobs"));
    }

    fn job(schedule: JobSchedule, status: JobStatus) -> Job {
        let next_run_at = (status == JobStatus::Active).then_some(77);
        Job {
            id: "j".into(),
            job: NewJob {
                name: "Check the build".into(),
                prompt: "Look at the last build.".into(),
                description: None,
                until: None,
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
