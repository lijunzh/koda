//! The scheduled jobs, as one thread's model reaches them: what the shared
//! server's host gives each thread's tools for `ScheduleJob`
//! ([`koda_core::tools::jobs`]). The changes are the clients' own (`job/*`),
//! made and told by the same code.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use koda_core::tools::jobs::{Asking, Described, Found, JobAction, JobAsk, JobKeeper};
use koda_protocol::job::{
    Job, JobChange, JobCreateParams, JobSchedule, JobStatus, JobUpdateParams,
};
use koda_state::thread_store::{ThreadInfo, ThreadStore as _};

use super::{ErrorObject, Host};
use crate::jobs::KeptChange;
use crate::jobs::schedule::{Schedule, local_time, moment};
use crate::scheduler::Report;
use crate::thread::HostSink;

/// [`JobKeeper`] for one thread: the host, asked as that thread.
pub(super) struct HostJobs {
    host: Weak<Host>,
    /// The thread whose tools hold this.
    thread_id: String,
    /// Where its settings are, which a new job takes.
    sink: Weak<HostSink>,
}

impl HostJobs {
    pub(super) fn new(host: Weak<Host>, thread_id: String, sink: &Arc<HostSink>) -> Self {
        Self {
            host,
            thread_id,
            sink: Arc::downgrade(sink),
        }
    }

    fn host(&self) -> Result<Arc<Host>, String> {
        self.host
            .upgrade()
            .ok_or_else(|| "Koda is shutting down.".into())
    }
}

/// `value`, which `action` needs, or that it is missing.
fn needed<T>(value: Option<T>, name: &str, action: &str) -> Result<T, String> {
    value.ok_or_else(|| format!("`{action}` needs `{name}`"))
}

/// The schedule a call gives, if it gives one.
fn schedule_of(ask: &JobAsk) -> Result<Option<JobSchedule>, String> {
    match (&ask.cron, &ask.at) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err("a job runs by `cron` or `at`, not by both".into()),
        (Some(cron), None) => Ok(Some(JobSchedule::Cron {
            expression: cron.clone(),
        })),
        (None, Some(at)) => Ok(Some(JobSchedule::Once {
            run_at: local_time(at, &TimeZone::system())?.as_second(),
        })),
    }
}

/// `schedule` in words, once it is known to be one that comes.
fn checked_words(schedule: &JobSchedule) -> Result<String, String> {
    let (now, tz) = (Timestamp::now(), TimeZone::system());
    let schedule = Schedule::read(&crate::jobs::stored(schedule.clone()))?;
    schedule.next(now, &tz).ok_or_else(|| {
        format!(
            "that time has passed: it is {} now",
            moment(now.as_second(), &tz)
        )
    })?;
    Ok(schedule.words(now, &tz))
}

/// Where a job works and in which mode, for the question about it.
fn works(folder: &str) -> String {
    format!("Works in {folder}, in Auto")
}

/// What `ask` changes about job `id`.
fn update_of(ask: &JobAsk, id: &str) -> Result<JobUpdateParams, String> {
    let mut params = JobUpdateParams {
        job_id: id.into(),
        ..Default::default()
    };
    match ask.action {
        JobAction::Pause => params.status = Some(JobStatus::Paused),
        JobAction::Resume => params.status = Some(JobStatus::Active),
        JobAction::Change => {
            params.schedule = schedule_of(ask)?;
            params.name = ask.name.clone();
            params.prompt = ask.instructions.clone();
            params.description = ask.description.clone();
            params.until = ask.until.clone();
        }
        _ => {}
    }
    Ok(params)
}

/// `job` as `params` make it, on a line each, for the user to say yes or no to:
/// everything that changes, or an error when nothing does.
fn changes(job: &Job, params: &JobUpdateParams) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let mut say = |line: String| lines.push(line);
    let new = |now: &Option<String>, was: Option<&str>| {
        let now = now.as_deref().map(str::trim);
        now.filter(|now| *now != was.unwrap_or_default())
            .map(str::to_string)
    };
    if let Some(name) = new(&params.name, Some(&job.name)) {
        say(format!("Name: {name}"));
    }
    if let Some(schedule) = params.schedule.as_ref().filter(|new| **new != job.schedule) {
        say(format!("{} instead", checked_words(schedule)?));
    }
    if let Some(until) = new(&params.until, job.until.as_deref()) {
        say(match until.is_empty() {
            true => "Goes on without an end".into(),
            false => format!("Goes on until {until}"),
        });
    }
    if let Some(description) = new(&params.description, job.description.as_deref()) {
        say(match description.is_empty() {
            true => "No description".into(),
            false => format!("Description: {description}"),
        });
    }
    if let Some(prompt) = new(&params.prompt, Some(&job.prompt)) {
        say(format!("New instructions: {prompt}"));
    }
    if lines.is_empty() {
        return Err("that changes nothing about the job".into());
    }
    Ok(lines)
}

fn told(error: ErrorObject) -> String {
    error.message
}

/// Where `job`'s runs go, for the model.
fn place(job: &Job, thread_id: &str) -> String {
    match job.thread_id.as_deref() {
        Some(thread) if thread == thread_id => "in this thread".into(),
        Some(thread) => format!("in thread {thread}"),
        None => format!("a new thread each run, in {}", job.cwd),
    }
}

/// `job` on a few lines, for the model.
fn lines(job: &Job, thread_id: &str) -> String {
    let tz = TimeZone::system();
    let state = match (job.status, job.next_run_at) {
        (JobStatus::Active, Some(next)) => format!("next run {}", moment(next, &tz)),
        (JobStatus::Active, None) => "active".into(),
        (JobStatus::Paused, _) => match &job.paused_because {
            Some(why) => format!("paused by Koda: {why}"),
            None => "paused".into(),
        },
        (JobStatus::Finished, _) => "finished".into(),
    };
    let until = job.until.as_deref();
    let until = until.map_or(String::new(), |until| format!(", until {until}"));
    format!(
        "{:?}: {}{until}; {state}; {}, model {}; id {}",
        job.name,
        job.schedule_text,
        place(job, thread_id),
        job.model,
        job.id,
    )
}

#[async_trait::async_trait]
impl JobKeeper for HostJobs {
    async fn describe(&self, ask: &JobAsk, folder: &Path) -> Result<Described, String> {
        let schedule = schedule_of(ask)?;
        let words = schedule.as_ref().map(checked_words).transpose()?;
        if ask.action == JobAction::Create {
            let name = needed(ask.name.as_deref(), "name", "create")?;
            let instructions = needed(ask.instructions.as_deref(), "instructions", "create")?;
            let words = needed(words, "cron` or `at", "create")?;
            crate::jobs::check_new(name, instructions, &ask.description, &ask.until)?;
            let until = ask.until.as_deref().filter(|until| !until.is_empty());
            let until = until.map_or(String::new(), |until| format!(", until {until}"));
            let (place, works) = match ask.in_this_thread {
                Some(true) => ("in this thread", None),
                _ => {
                    let host = self.host()?;
                    let folder = host.lasting_folder(&self.thread_id, folder).await;
                    let works = works(&folder.to_string_lossy());
                    ("in a new thread each time", Some(works))
                }
            };
            let question = format!("Schedule \u{201c}{name}\u{201d}: {words}{until}, {place}");
            let description = ask.description.as_deref().filter(|text| !text.is_empty());
            let description = description.map(|text| format!("Description: {text}"));
            let lines = [
                Some(question),
                works,
                description,
                Some(instructions.into()),
            ];
            return Ok(Described {
                text: lines.into_iter().flatten().collect::<Vec<_>>().join("\n"),
                in_auto: ask.in_this_thread != Some(true),
            });
        }
        if matches!(ask.action, JobAction::List | JobAction::Report) {
            return Ok(Described {
                text: String::new(),
                in_auto: false,
            });
        }
        let id = needed(ask.job.as_deref(), "job", "every action on a job")?;
        let host = self.host()?;
        let db = &host.context.db;
        let job = crate::jobs::read(db, id).await.map_err(told)?.job;
        host.may_change(&self.thread_id, &job, ask.action).await?;
        let params = update_of(ask, id)?;
        crate::jobs::check_update(db, params.clone())
            .await
            .map_err(told)?;
        let verb = match ask.action {
            JobAction::Pause => "Pause",
            JobAction::Resume => "Resume",
            JobAction::Run => "Run now",
            JobAction::Remove => "Remove",
            _ => "Change",
        };
        let mut lines = vec![format!(
            "{verb} \u{201c}{}\u{201d} ({})",
            job.name, job.schedule_text
        )];
        lines.push(match job.thread_id.as_deref() {
            None => works(&job.cwd),
            Some(thread) if thread == self.thread_id => "Comes back to this thread".into(),
            Some(_) => "Comes back to another thread, in its mode".into(),
        });
        if ask.action == JobAction::Change {
            lines.extend(changes(&job, &params)?);
        }
        // One that comes back to another thread takes that one's mode.
        let here = job.thread_id.as_ref() == Some(&self.thread_id);
        let ends = matches!(ask.action, JobAction::Pause | JobAction::Remove);
        Ok(Described {
            text: lines.join("\n"),
            in_auto: !here && !ends,
        })
    }

    async fn act(
        &self,
        ask: JobAsk,
        asking: Asking<'_>,
    ) -> Result<(String, Option<JobChange>), String> {
        let host = self.host()?;
        let settings = self.sink.upgrade().and_then(|sink| sink.settings());
        let call_id = asking.call_id.map(str::to_string);
        let new = NewIn {
            thread_id: self.thread_id.clone(),
            words: asking.words,
            in_run: asking.in_run,
            folder: asking.folder.to_path_buf(),
            settings: settings.ok_or("this thread's settings aren't known yet")?,
        };
        // In a task: a turn isn't polled while its thread takes a client's
        // request, and must not hold up a client's change to a job then.
        let thread_id = self.thread_id.clone();
        let doing = tokio::spawn(async move {
            let done = host.schedule(ask, new).await?;
            let (told, change) = done;
            if let (Some(done), Some(call_id)) = (&change, call_id) {
                crate::jobs::keep_change(&host.context.db, &thread_id, &call_id, done).await;
            }
            Ok((told, change.map(|done| done.change)))
        });
        doing
            .await
            .map_err(|e| format!("couldn't change the scheduled jobs: {e}"))?
    }
}

/// What a call of a thread's brings along.
struct NewIn {
    thread_id: String,
    /// What the user typed that asks for it, whole.
    words: Option<String>,
    in_run: bool,
    folder: PathBuf,
    settings: koda_protocol::thread::ThreadSettings,
}

impl Host {
    /// Do what a `ScheduleJob` call asks, in the thread `by` tells of.
    async fn schedule(
        &self,
        ask: JobAsk,
        by: NewIn,
    ) -> Result<(String, Option<KeptChange>), String> {
        let schedule = schedule_of(&ask)?;
        let thread_id = by.thread_id.clone();
        match ask.action {
            JobAction::List => return Ok((self.jobs_in_words(&thread_id).await?, None)),
            JobAction::Create => {
                let made = self.make_job(ask, schedule, by).await?;
                let told = format!("Scheduled {}", lines(&made, &thread_id));
                let change = JobChange {
                    before: None,
                    after: Some(made),
                };
                return Ok((told, Some(change.into())));
            }
            // The thread may have a run waiting for this very turn to end.
            JobAction::Report if !by.in_run => {
                return Err("`report` is for a scheduled run, which this isn't".into());
            }
            JobAction::Report => {
                let found = needed(ask.found, "found", "report")?;
                let report = Report {
                    quiet: found == Found::Nothing,
                    needs_user: found == Found::NeedsUser,
                    summary: needed(ask.summary, "summary", "report")?,
                    finished: ask.finished == Some(true),
                };
                let jobs = self.context.jobs.as_ref();
                let jobs = jobs.ok_or("no scheduler runs here")?;
                jobs.report(thread_id, report).await.map_err(told)?;
                let told = "Noted. Now write your closing message, if you haven't: what the user \
                     reads when they open this run.";
                return Ok((told.into(), None));
            }
            _ => {}
        }
        let id = needed(ask.job.clone(), "job", "every action on a job")?;
        let before = crate::jobs::read(&self.context.db, &id).await;
        let before = before.map_err(told)?.job;
        self.may_change(&thread_id, &before, ask.action).await?;
        let mut params = update_of(&ask, &id)?;
        match ask.action {
            JobAction::Run => {
                let jobs = self.context.jobs.as_ref();
                let jobs = jobs.ok_or("no scheduler runs here")?;
                jobs.run(id).await.map_err(told)?;
                return Ok((format!("{:?} runs now.", before.name), None));
            }
            JobAction::Remove => {
                let base_url = crate::jobs::endpoint(&self.context.db, &id).await;
                let removed = self.remove_job(&id, Some(&thread_id)).await.map_err(told)?;
                if !removed.deleted {
                    return Err(format!("no job {id:?}"));
                }
                let told = format!("Removed {:?}.", before.name);
                let change = JobChange {
                    before: Some(before),
                    after: None,
                };
                return Ok((told, Some(KeptChange { change, base_url })));
            }
            JobAction::Pause | JobAction::Resume => {}
            _ => {
                changes(&before, &params)?;
                params.request = by.words.map(|words| with_words(&before, words));
            }
        }
        let after = self.update_job(params).await.map_err(told)?.job;
        let told = format!("Now {}", lines(&after, &thread_id));
        let change = JobChange {
            before: Some(before),
            after: Some(after),
        };
        Ok((told, Some(change.into())))
    }

    pub(super) async fn jobs_in_words(&self, thread_id: &str) -> Result<String, String> {
        let jobs = crate::jobs::list(&self.context.db).await.map_err(told)?;
        let now = moment(Timestamp::now().as_second(), &TimeZone::system());
        if jobs.data.is_empty() {
            return Ok(format!("No scheduled jobs. It is {now}."));
        }
        let mut said = format!("It is {now}. The scheduled jobs:");
        let reach = self.reach_of(thread_id).await.map_err(|e| e.to_string())?;
        for job in jobs.data {
            said.push_str(&format!("\n- {}", lines(&job, thread_id)));
            // What it was told is part of the thread it was made in.
            said.push_str(&match self.thread_of_job(&job).await? {
                // Its project went with it, which may have been a closed one.
                None if job.created_by_thread_id.is_some()
                    && (reach.closes_any() || reach.folders_closed()) =>
                {
                    "\n  Instructions: not shown, as the thread it was made in is gone".into()
                }
                Some(made_in) if reach.knows_more(&made_in) => {
                    "\n  Instructions: closed, as the thread it was made in could read folders \
                     that are closed to this one"
                        .into()
                }
                made_in => {
                    let project = made_in.and_then(|thread| thread.project_id);
                    match reach.closed_project(project.as_deref()) {
                        Some(project) => {
                            format!("\n  Instructions: closed, in the project {project:?}")
                        }
                        None => format!("\n  Instructions: {}", job.prompt.trim()),
                    }
                }
            });
        }
        Ok(said)
    }

    /// Refuse thread `thread_id` what it asks of `job` when the job's runs may read
    /// more than the thread, and would do for it what it can't; or when they may
    /// read less and it would tell them something: that can quote what is closed
    /// to them.
    pub(super) async fn may_change(
        &self,
        thread_id: &str,
        job: &Job,
        action: JobAction,
    ) -> Result<(), String> {
        let unread = |e: anyhow::Error| format!("couldn't read the job's thread: {e:#}");
        let own = self
            .context
            .db
            .get_thread(thread_id)
            .await
            .map_err(unread)?;
        let reach = self.reach_of(thread_id).await.map_err(unread)?;
        let works_in = match &job.thread_id {
            Some(id) => self.context.db.get_thread(id).await.map_err(unread)?,
            None => None,
        };
        let made_in = self.thread_of_job(job).await?;
        let others = [made_in, works_in].into_iter().flatten();
        for other in others.filter(|other| other.id != thread_id) {
            let theirs = self.reach_from(other.project_id.clone()).await;
            let theirs = theirs.map_err(unread)?;
            let tells = action == JobAction::Change
                && own.as_ref().is_none_or(|own| theirs.knows_more(own));
            if tells || reach.knows_more(&other) {
                return Err(format!(
                    "{:?} belongs to a thread that has other folders closed than this one, so only \
                     the user can do that",
                    job.name
                ));
            }
        }
        Ok(())
    }

    /// The thread that `job` was made in, if it was made in one that is still
    /// there.
    async fn thread_of_job(&self, job: &Job) -> Result<Option<ThreadInfo>, String> {
        let Some(made_in) = &job.created_by_thread_id else {
            return Ok(None);
        };
        let thread = self.context.db.get_thread(made_in).await;
        thread.map_err(|e| format!("couldn't read the job's thread: {e:#}"))
    }

    async fn make_job(
        &self,
        ask: JobAsk,
        schedule: Option<JobSchedule>,
        by: NewIn,
    ) -> Result<Job, String> {
        let cwd = self.lasting_folder(&by.thread_id, &by.folder).await;
        let base_url = by.settings.base_url;
        let params = JobCreateParams {
            name: needed(ask.name, "name", "create")?,
            prompt: needed(ask.instructions, "instructions", "create")?,
            description: ask.description,
            until: ask.until,
            request: by.words,
            schedule: needed(schedule, "cron` or `at", "create")?,
            thread_id: (ask.in_this_thread == Some(true)).then(|| by.thread_id.clone()),
            cwd: cwd.to_string_lossy().into_owned(),
            model_provider: by.settings.model_provider,
            model: by.settings.alias.unwrap_or(by.settings.model),
            effort: by.settings.effort,
        };
        let made = self.create_job(params, Some((by.thread_id, base_url)));
        Ok(made.await.map_err(told)?.job)
    }

    /// `folder`, or the same one in the repository for a thread that works in a
    /// worktree of its own: that goes when the thread is archived.
    pub(super) async fn lasting_folder(&self, thread_id: &str, folder: &Path) -> PathBuf {
        let own = self.own_worktree(thread_id, folder.to_str()).await;
        let Some(own) = own else {
            return folder.to_path_buf();
        };
        let within = own.cwd.strip_prefix(&own.root).unwrap_or(Path::new(""));
        let home = own.source_root.join(within);
        if home.is_dir() { home } else { own.source_root }
    }
}

/// The words that asked for `job`, with `more` that change it: what they allowed
/// or ruled out before still holds, and what they said last comes last. "Never
/// push" said again after "you can push" holds again.
fn with_words(job: &Job, more: String) -> String {
    match &job.request {
        Some(said) if *said == more || said.ends_with(&format!("\n{more}")) => said.clone(),
        Some(said) => format!("{said}\n{more}"),
        None => more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A limit that the user says again is the last word again.
    #[test]
    fn what_was_said_last_comes_last() {
        let mut job = crate::jobs::tests::on_the_wire();
        let mut say = |words: &str| {
            job.request = Some(with_words(&job, words.into()));
            job.request.clone().unwrap()
        };
        say("Never push it.");
        // Once is enough while nothing came between.
        assert_eq!(say("Never push it."), "Never push it.");
        say("You can push it now.");
        assert_eq!(
            say("Never push it."),
            "Never push it.\nYou can push it now.\nNever push it."
        );
    }
}
