//! Scheduled jobs: prompts that run by themselves, on a repeating schedule
//! or once. Codex's desktop app has the same as its automations, kept in the
//! app and not in its protocol, so the names here are Koda's own.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::state::TrustMode;

/// When a job runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum JobSchedule {
    /// Again and again.
    #[serde(rename_all = "camelCase")]
    Cron {
        /// Minute, hour, day of the month, month and day of the week, as
        /// `30 8 * * 1-4`, in the computer's own time zone, with English names
        /// for days and months. As in cron, a job with both a day of the month
        /// and a day of the week runs on either, unless one of them begins
        /// with `*`: then on the days that are in both. At most 200
        /// characters.
        expression: String,
    },
    /// Once.
    #[serde(rename_all = "camelCase")]
    Once {
        /// When, in Unix seconds.
        run_at: i64,
    },
}

/// Where a job stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum JobStatus {
    /// It runs when it is due.
    Active,
    /// It doesn't run until it is resumed.
    Paused,
    /// It was to run once, and has, or a run of it found that it is done.
    Finished,
}

/// A scheduled job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// Its id.
    pub id: String,
    /// What it is called.
    pub name: String,
    /// What each run is told to do.
    pub prompt: String,
    /// What it does, in a few words for a list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it goes on until, as in "until the build passes". A run that finds
    /// it so ends the job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The user's own words that asked for it, when they did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// When it runs.
    pub schedule: JobSchedule,
    /// The same in plain words, such as `Monday to Thursday at 8:30 AM`.
    pub schedule_text: String,
    /// Where it stands.
    pub status: JobStatus,
    /// Why Koda paused it, in words for the user; absent when they did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_because: Option<String>,
    /// When it is due next, in Unix seconds; absent unless it is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<i64>,
    /// The thread each run comes back to; absent when each run is a new
    /// thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// The thread it was made in, which may be gone since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by_thread_id: Option<String>,
    /// The folder its runs work in.
    pub cwd: String,
    /// The mode they run in.
    pub mode: TrustMode,
    /// The provider's id.
    pub model_provider: String,
    /// The model, by the alias it was chosen by if there is one.
    pub model: String,
    /// The reasoning effort, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// When it was made, in Unix seconds.
    pub created_at: i64,
    /// When it last changed, in Unix seconds. A run isn't a change.
    pub updated_at: i64,
}

/// How a run of a job went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum JobRunStatus {
    /// It goes on, or waits for the user in the middle.
    Running,
    /// It came to its end.
    Completed,
    /// It couldn't start, or ended in an error.
    Failed,
    /// The user stopped it, or Koda went away under it.
    Stopped,
    /// It never started.
    Skipped,
}

/// One run of a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobRun {
    /// Its id.
    pub id: String,
    /// The job.
    pub job_id: String,
    /// When it was due, in Unix seconds: for one the user asked for, when
    /// they did.
    pub due_at: i64,
    /// How it went.
    pub status: JobRunStatus,
    /// Why it was skipped, failed or stopped, in words for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The thread it ran in; absent before it has one, and once that is
    /// deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// How it ended: what the model reported, or the beginning of its closing
    /// message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// It needs the user: while it runs, for an answer; once it is over, for a
    /// command that was left out and that they can still allow, or for what it
    /// said only they can do.
    pub needs_user: bool,
    /// It said that there is nothing for the user to look at.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The tokens it used: input not read from the cache, plus output.
    pub tokens: i64,
    /// When it started, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// When it ended, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
}

/// `job/run`: run a job now, whatever its schedule, which stays as it is, and
/// however many others run.
/// Answered as the run begins; `job/run/updated` follows. Refused while a run
/// of it is working, or its thread is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobRunParams {
    /// The job.
    pub job_id: String,
}

/// The answer to `job/run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobRunResponse {
    /// The run.
    pub run: JobRun,
}

/// `job/runs/list`: a job's runs, the latest first, skipped ones included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobRunsListParams {
    /// The job.
    pub job_id: String,
    /// How many at most; without one, 20. At most 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Only runs before this one: the id of the last one listed, for more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

/// The answer to `job/runs/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobRunsListResponse {
    /// The runs.
    pub data: Vec<JobRun>,
}

/// `job/run/updated`: a run began, waits for the user or no longer does,
/// ended, or was skipped. Sent to every client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobRunUpdatedNotification {
    /// The run as it is now.
    pub run: JobRun,
}

/// `job/list`: every scheduled job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobListParams {}

/// The answer to `job/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobListResponse {
    /// The jobs, oldest first, paused and finished ones included.
    pub data: Vec<Job>,
    /// The runs a list shows, however many came after them: those that need the
    /// user, and each job's last that had a thread.
    #[serde(default)]
    pub runs: Vec<JobRun>,
}

/// `job/read`: one job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobReadParams {
    /// The job.
    pub job_id: String,
}

/// The answer to `job/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobReadResponse {
    /// The job.
    pub job: Job,
}

/// `job/create`: make a job. The client is the user's, so this asks nothing.
/// `job/updated` follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobCreateParams {
    /// What it is called: not empty, at most 100 characters.
    pub name: String,
    /// What each run is told to do: not empty, at most 20,000 characters.
    pub prompt: String,
    /// What it does, in a few words for a list: at most 200 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it goes on until: at most 200 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The user's own words that ask for it, which its runs' commands are
    /// checked against: the instructions, where the user wrote those.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// When it runs.
    pub schedule: JobSchedule,
    /// The thread each run comes back to; without one, each run is a new
    /// thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// The folder its runs work in, in full.
    pub cwd: String,
    /// The mode they run in.
    pub mode: TrustMode,
    /// The provider's id.
    pub model_provider: String,
    /// The model, by its alias or its id.
    pub model: String,
    /// The reasoning effort, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// The answer to `job/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobCreateResponse {
    /// The new job.
    pub job: Job,
}

/// What a `ScheduleJob` call did to a job, on its tool-call item, for a card.
/// `job/undo` takes it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobChange {
    /// The job before; absent when the call made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Job>,
    /// The job after; absent when the call removed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Job>,
}

/// `job/undo`: take back what a `ScheduleJob` call did to a job. A new job is
/// removed, whatever was changed about it since. A changed one is as it was
/// before, unless it was changed again: then this is refused. A removed one is
/// made again, without its runs. Refused, too, once it was taken back.
/// `job/updated` or `job/deleted` follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobUndoParams {
    /// The thread of the call.
    pub thread_id: String,
    /// The call's item.
    pub item_id: String,
}

/// The answer to `job/undo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobUndoResponse {
    /// The job as it is now; absent when it is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
}

/// `job/update`: change a job. Only what is given changes. A new schedule
/// makes a finished job active again; a paused one stays paused until
/// `status` says otherwise. `job/updated` follows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobUpdateParams {
    /// The job.
    pub job_id: String,
    /// A new name: not empty, at most 100 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New instructions: not empty, at most 20,000 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// A new description, at most 200 characters; empty for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Another end, at most 200 characters; empty for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// Other words of the user's that ask for it; empty for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// A new schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<JobSchedule>,
    /// `active` to resume it, `paused` to pause it. A job finishes by
    /// itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<JobStatus>,
    /// What its runs work with, not for a job that comes back to a thread, which
    /// uses that thread's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_with: Option<JobRunsWith>,
}

/// The folder, mode and model of a job's runs, as `job/create` takes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobRunsWith {
    /// The folder, in full.
    pub cwd: String,
    /// The mode.
    pub mode: TrustMode,
    /// The provider's id.
    pub model_provider: String,
    /// The model, by its alias or its id.
    pub model: String,
    /// The reasoning effort; the model's own without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// The answer to `job/update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobUpdateResponse {
    /// The job as it is now.
    pub job: Job,
}

/// `job/delete`: remove a job. `job/deleted` follows when there was one, and
/// the threads its runs made are archived.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobDeleteParams {
    /// The job.
    pub job_id: String,
}

/// The answer to `job/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobDeleteResponse {
    /// Whether there was one.
    pub deleted: bool,
}

/// `job/updated`: a job was made or changed, or is due at another time now that
/// a run of it began. Sent to every client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobUpdatedNotification {
    /// The job as it is now.
    pub job: Job,
}

/// `job/deleted`: a job was removed. Sent to every client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobDeletedNotification {
    /// The job.
    pub job_id: String,
}
