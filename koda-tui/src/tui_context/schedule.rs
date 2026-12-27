//! `/schedule`: the scheduled jobs, with what came of each one's last run, and
//! pausing, running and removing them by name. A new one, or another time for
//! one, is asked for in words.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use koda_client::RequestHandle;
use koda_client::protocol::job::{
    Job, JobDeleteParams, JobListParams, JobRun, JobRunParams, JobRunStatus, JobRunsListParams,
    JobStatus, JobUpdateParams,
};
use koda_client::protocol::methods;
use ratatui::text::{Line, Span};

use crate::scroll_buffer::ScrollBuffer;
use crate::tui_output::{self, AMBER, BOLD, CYAN, DIM};

const USAGE: &str = "Use /schedule, or /schedule run, pause, resume or remove with a job's name.";

/// `/schedule`, or `/schedule <what> <name>`.
pub(crate) async fn command(
    requests: &RequestHandle,
    arg: Option<&str>,
    buffer: &mut ScrollBuffer,
) {
    let arg = arg.map(str::trim).unwrap_or("");
    let jobs = match requests.request::<methods::JobList>(JobListParams {}).await {
        Ok(listed) => listed.data,
        Err(e) => {
            tui_output::err_msg(buffer, format!("Couldn't list the scheduled jobs: {e}"));
            return;
        }
    };
    if matches!(arg, "" | "list") {
        show(requests, &jobs, buffer).await;
        return;
    }
    let (what, name) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
    let what = match what {
        "run" => Do::Run,
        "pause" => Do::Pause,
        "resume" => Do::Resume,
        "remove" | "rm" | "delete" => Do::Remove,
        _ => {
            tui_output::warn_msg(buffer, USAGE.into());
            return;
        }
    };
    match named(&jobs, name, what == Do::Remove) {
        Ok(job) => match act(requests, what, job).await {
            Ok(done) => tui_output::ok_msg(buffer, done),
            Err(e) => tui_output::err_msg(buffer, e),
        },
        Err(why) => tui_output::warn_msg(buffer, why),
    }
}

/// What to do with a job.
#[derive(Clone, Copy, PartialEq)]
enum Do {
    Run,
    Pause,
    Resume,
    Remove,
}

async fn act(requests: &RequestHandle, what: Do, job: &Job) -> Result<String, String> {
    let name = &job.name;
    let job_id = job.id.clone();
    let failed = |verb: &str, e: String| format!("Couldn't {verb} \"{name}\": {e}");
    let set = |status| JobUpdateParams {
        job_id: job.id.clone(),
        status: Some(status),
        ..Default::default()
    };
    match what {
        Do::Run => requests
            .request::<methods::JobRun>(JobRunParams { job_id })
            .await
            .map(|_| format!("Running \"{name}\" now. /schedule shows what came of it."))
            .map_err(|e| failed("run", e.to_string())),
        Do::Pause => requests
            .request::<methods::JobUpdate>(set(JobStatus::Paused))
            .await
            .map(|_| format!("Paused \"{name}\"."))
            .map_err(|e| failed("pause", e.to_string())),
        Do::Resume => requests
            .request::<methods::JobUpdate>(set(JobStatus::Active))
            .await
            .map(|answer| match answer.job.next_run_at {
                Some(at) => format!("\"{name}\" runs again: next {}.", when_text(at)),
                None => format!("\"{name}\" runs again."),
            })
            .map_err(|e| failed("resume", e.to_string())),
        Do::Remove => requests
            .request::<methods::JobDelete>(JobDeleteParams { job_id })
            .await
            .map(|_| format!("Removed \"{name}\". The threads of its runs are archived."))
            .map_err(|e| failed("remove", e.to_string())),
    }
}

/// The job called `name`, whatever its case; its beginning will do where only
/// one begins so, but not to remove one, which can't be taken back.
fn named<'a>(jobs: &'a [Job], name: &str, whole: bool) -> Result<&'a Job, String> {
    let typed = name.trim().to_lowercase();
    // In quotation marks or not, but a name can have some of its own.
    let name = typed.trim_matches('"').to_string();
    if name.is_empty() {
        return Err(USAGE.into());
    }
    let mut found: Vec<&Job> = jobs
        .iter()
        .filter(|job| [&name, &typed].contains(&&job.name.to_lowercase()))
        .collect();
    if found.is_empty() {
        found = jobs
            .iter()
            .filter(|job| job.name.to_lowercase().starts_with(&name))
            .collect();
        if whole && let Some(job) = found.first() {
            return Err(format!("To remove \"{}\", type its whole name.", job.name));
        }
    }
    match found[..] {
        [job] => Ok(job),
        [] => Err(format!(
            "No scheduled job is called \"{name}\". /schedule lists them."
        )),
        _ => Err(format!(
            "{} jobs match \"{name}\". Tell Koda in words which one you mean.",
            found.len()
        )),
    }
}

async fn show(requests: &RequestHandle, jobs: &[Job], buffer: &mut ScrollBuffer) {
    tui_output::blank(buffer);
    tui_output::emit_line(buffer, Line::styled("  Scheduled", BOLD));
    if jobs.is_empty() {
        tui_output::blank(buffer);
        tui_output::dim_msg(
            buffer,
            "Nothing yet. Ask Koda, for example \"every Friday at 4, update the dependencies and run the tests\".".into(),
        );
        return;
    }
    for (title, status) in [
        ("Active", JobStatus::Active),
        ("Paused", JobStatus::Paused),
        ("Finished", JobStatus::Finished),
    ] {
        let these: Vec<&Job> = jobs.iter().filter(|job| job.status == status).collect();
        if these.is_empty() {
            continue;
        }
        tui_output::blank(buffer);
        tui_output::emit_line(buffer, Line::styled(format!("  {title}"), DIM));
        for job in these {
            let last = requests
                .request::<methods::JobRunsList>(JobRunsListParams {
                    job_id: job.id.clone(),
                    limit: Some(1),
                    before: None,
                })
                .await
                .ok()
                .and_then(|runs| runs.data.into_iter().next());
            for line in job_lines(job, last.as_ref()) {
                tui_output::emit_line(buffer, line);
            }
        }
    }
    tui_output::blank(buffer);
    tui_output::dim_msg(
        buffer,
        "/schedule run, pause, resume or remove <name>. To change one, tell Koda.".into(),
    );
}

/// A job's name and when it runs, and what came of its last run.
fn job_lines(job: &Job, last: Option<&JobRun>) -> Vec<Line<'static>> {
    let place = match &job.thread_id {
        Some(_) => "back in its thread".to_string(),
        None => std::path::Path::new(&job.cwd).file_name().map_or_else(
            || job.cwd.clone(),
            |name| name.to_string_lossy().into_owned(),
        ),
    };
    let mut about = vec![job.schedule_text.clone(), place];
    if let Some(at) = job.next_run_at.filter(|_| job.status == JobStatus::Active) {
        about.push(format!("next {}", when_text(at)));
    }
    if let Some(why) = &job.paused_because {
        about.push(why.clone());
    }
    let mut lines = vec![
        Line::from(Span::styled(format!("  {}", job.name), CYAN)),
        Line::from(Span::styled(format!("    {}", about.join(" \u{b7} ")), DIM)),
    ];
    if let Some(run) = last {
        let (text, style) = run_text(run);
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "    Last run {}: ",
                    when_text(run.started_at.unwrap_or(run.due_at))
                ),
                DIM,
            ),
            Span::styled(text, style),
        ]));
    }
    lines
}

/// What came of a run.
fn run_text(run: &JobRun) -> (String, ratatui::style::Style) {
    let with = |text: &str, more: &Option<String>| match more {
        Some(more) => format!("{text}: {more}"),
        None => text.to_string(),
    };
    let open = run
        .thread_id
        .as_ref()
        .map(|id| format!(" (/resume {id})"))
        .unwrap_or_default();
    if run.needs_user {
        return (with("needs you", &run.summary) + &open, AMBER);
    }
    match run.status {
        JobRunStatus::Running => ("running".into(), DIM),
        JobRunStatus::Skipped => (with("skipped", &run.reason), DIM),
        JobRunStatus::Failed => (with("failed", &run.reason) + &open, AMBER),
        JobRunStatus::Completed if run.quiet => ("nothing needed you".into(), DIM),
        JobRunStatus::Completed => (
            run.summary.clone().unwrap_or_else(|| "done".into()) + &open,
            ratatui::style::Style::new(),
        ),
        JobRunStatus::Stopped => (with("stopped", &run.reason) + &open, DIM),
    }
}

/// "Mon, Dec 28 at 9:00 AM", in local time.
fn when_text(at: i64) -> String {
    Timestamp::from_second(at).map_or_else(
        |_| "at an unknown time".into(),
        |at| {
            at.to_zoned_datetime(TimeZone::system())
                .strftime("%a, %b %-d at %-I:%M %p")
                .to_string()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn job(name: &str) -> Job {
        serde_json::from_value(json!({
            "id": name, "name": name, "prompt": "Look.",
            "schedule": {"type": "cron", "expression": "0 9 * * *"},
            "scheduleText": "Every day at 9:00 AM", "status": "active",
            "cwd": "/work/koda", "mode": "auto", "modelProvider": "p", "model": "m",
            "createdAt": 1, "updatedAt": 1, "nextRunAt": 1_798_000_000,
        }))
        .expect("a job")
    }

    fn run(over: serde_json::Value) -> JobRun {
        let mut run = json!({
            "id": "r", "jobId": "j", "dueAt": 1_797_900_000, "startedAt": 1_797_900_005,
            "status": "completed", "threadId": "t1", "needsUser": false, "tokens": 5,
        });
        for (key, value) in over.as_object().expect("an object") {
            run[key] = value.clone();
        }
        serde_json::from_value(run).expect("a run")
    }

    #[test]
    fn a_job_is_found_by_its_name_or_how_it_begins() {
        let jobs = [
            job("Watch the build"),
            job("Watch"),
            job("Check my pull requests"),
        ];
        let found = |name, whole| named(&jobs, name, whole).map(|job| job.name.clone());
        assert_eq!(found("watch", false).unwrap(), "Watch");
        assert_eq!(
            found("\"Watch the build\"", true).unwrap(),
            "Watch the build"
        );
        assert_eq!(found("check", false).unwrap(), "Check my pull requests");
        assert!(found("check", true).unwrap_err().contains("whole name"));
        assert!(found("wat", false).unwrap_err().starts_with("2 jobs"));
        assert!(
            found("deploy", false)
                .unwrap_err()
                .contains("No scheduled job")
        );
        assert_eq!(found(" ", true).unwrap_err(), USAGE);
        let quoted = [job("Read \"Dune\"")];
        assert!(named(&quoted, "read \"dune\"", true).is_ok());
    }

    #[test]
    fn a_job_says_when_it_runs_and_what_came_of_it() {
        let text = |job: &Job, last: Option<&JobRun>| {
            job_lines(job, last)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        let mut watch = job("Watch");
        let next = when_text(1_798_000_000);
        assert_eq!(
            text(&watch, None),
            [
                "  Watch".to_string(),
                format!("    Every day at 9:00 AM · koda · next {next}")
            ]
        );
        watch.status = JobStatus::Paused;
        watch.paused_because = Some("Its folder is gone.".into());
        watch.thread_id = Some("t".into());
        assert_eq!(
            text(&watch, None)[1],
            "    Every day at 9:00 AM · back in its thread · Its folder is gone."
        );
        for (over, said) in [
            (json!({"summary": "2 need you"}), "2 need you (/resume t1)"),
            (
                json!({"quiet": true, "summary": "All merged"}),
                "nothing needed you",
            ),
            (
                json!({"needsUser": true, "summary": "Wants to push"}),
                "needs you: Wants to push (/resume t1)",
            ),
            (
                json!({"status": "failed", "reason": "No answer"}),
                "failed: No answer (/resume t1)",
            ),
            (
                json!({"status": "skipped", "threadId": null, "startedAt": null}),
                "skipped",
            ),
            (json!({"status": "running"}), "running"),
        ] {
            let last = &text(&watch, Some(&run(over)))[2];
            assert!(
                last.starts_with("    Last run ") && last.ends_with(&format!(": {said}")),
                "{last}"
            );
        }
    }
}
