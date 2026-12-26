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
    /// It was to run once, and has.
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
    /// The user's own words that asked for it, when they did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// When it runs.
    pub schedule: JobSchedule,
    /// The same in plain words, such as `Monday to Thursday at 8:30 AM`.
    pub schedule_text: String,
    /// Where it stands.
    pub status: JobStatus,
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
    /// A new schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<JobSchedule>,
    /// `active` to resume it, `paused` to pause it. A job finishes by
    /// itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<JobStatus>,
}

/// The answer to `job/update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobUpdateResponse {
    /// The job as it is now.
    pub job: Job,
}

/// `job/delete`: remove a job. `job/deleted` follows when there was one.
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

/// `job/updated`: a job was made or changed. Sent to every client.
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
