//! Reading and typing into a background command, as Codex's `write_stdin`
//! does: `WriteStdin` reads what any background command printed, kept in
//! memory; `Bash` with `tty: true` gives one a terminal in the sandbox, which
//! `WriteStdin` types into.

use serde_json::json;

fn registry(root: &std::path::Path) -> koda_core::tools::ToolRegistry {
    koda_core::tools::ToolRegistry::new(root.to_path_buf(), 100_000)
}

fn pid_of(start: &str) -> u64 {
    start
        .lines()
        .find_map(|line| line.trim().strip_prefix("PID:"))
        .and_then(|pid| pid.trim().parse().ok())
        .unwrap_or_else(|| panic!("no PID in {start}"))
}

/// What `pid` has printed since `start`, its start's result, once that
/// includes `text`. The start waits a second for the first output, which a
/// busy runner's sandboxed shell can miss: an empty `WriteStdin` then reads
/// on, as the model would, for up to 30 s. The start's `Command:` line is
/// left out: it repeats the command, which has the text it prints in it.
async fn shown_with(
    registry: &koda_core::tools::ToolRegistry,
    start: &str,
    pid: u64,
    text: &str,
) -> String {
    let mut shown = start
        .lines()
        .filter(|line| !line.trim_start().starts_with("Command:"))
        .collect::<Vec<_>>()
        .join("\n");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !shown.contains(text) {
        assert!(
            std::time::Instant::now() < deadline,
            "never printed {text:?}: {shown}"
        );
        let more = registry
            .execute("WriteStdin", &json!({"pid": pid}).to_string(), None, None)
            .await;
        shown.push_str(&more.output);
    }
    shown
}

/// A prompt that waits for a typed answer, the case the background start
/// with closed stdin couldn't handle: it sees a terminal, shows its prompt
/// in the start's result (or in the next read, when the shell took more
/// than the start's second), and answers what is typed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_is_answered_by_typing() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let start = registry
        .execute(
            "Bash",
            &json!({"command": "[ -t 0 ] && printf 'Proceed? [y/N] '; read a; \
                     [ \"$a\" = y ] && echo PROCEEDED > done.txt && echo PROCEEDED",
                    "tty": true})
            .to_string(),
            None,
            None,
        )
        .await;
    assert!(start.success, "{}", start.output);
    assert!(start.output.contains("[still running]"), "{}", start.output);
    let pid = pid_of(&start.output);
    // The prompt is on screen before the answer is typed.
    let shown = shown_with(&registry, &start.output, pid, "Proceed? [y/N]").await;
    assert!(shown.contains("Proceed? [y/N]"), "{shown}");

    let reply = registry
        .execute(
            "WriteStdin",
            &json!({"pid": pid, "chars": "y\n", "yield_time_ms": 10_000}).to_string(),
            None,
            None,
        )
        .await;
    assert!(reply.success, "{}", reply.output);
    assert!(reply.output.contains("PROCEEDED"), "{}", reply.output);
    assert!(
        reply.output.contains("[exited with code 0]"),
        "{}",
        reply.output
    );
    // It ran in the project, inside the sandbox's writable area.
    assert!(tmp.path().join("done.txt").exists());

    let late = registry
        .execute(
            "WriteStdin",
            &json!({"pid": pid, "chars": "more\n"}).to_string(),
            None,
            None,
        )
        .await;
    assert!(
        late.output.contains("has exited, so nothing was typed"),
        "{}",
        late.output
    );
}

/// A typed Ctrl+C stops the command, as it would in a terminal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_stops_the_command() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let start = registry
        .execute(
            "Bash",
            &json!({"command": "echo READY; sleep 60", "tty": true}).to_string(),
            None,
            None,
        )
        .await;
    let pid = pid_of(&start.output);
    // The command is running before Ctrl+C is typed.
    let shown = shown_with(&registry, &start.output, pid, "READY").await;
    assert!(shown.contains("READY"), "{shown}");
    let reply = registry
        .execute(
            "WriteStdin",
            &json!({"pid": pid, "chars": "\u{3}", "yield_time_ms": 10_000}).to_string(),
            None,
            None,
        )
        .await;
    assert!(reply.output.contains("[exited"), "{}", reply.output);
}

/// A background command started without a terminal is read as one with a
/// terminal is, but can't be typed into: as in Codex, the error says how to
/// start one that can, and only Ctrl+C goes through, as SIGINT.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_without_a_terminal_is_read_but_only_interrupted() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let start = registry
        .execute(
            "Bash",
            &json!({"command": "echo READY; echo ALSO >&2; sleep 60", "background": true})
                .to_string(),
            None,
            None,
        )
        .await;
    assert!(start.success, "{}", start.output);
    assert!(
        !start.output.contains("tail -50"),
        "no file: {}",
        start.output
    );
    let pid = pid_of(&start.output);
    let shown = shown_with(&registry, &start.output, pid, "ALSO").await;
    assert!(shown.contains("READY"), "stdout and stderr both: {shown}");

    let typed = registry
        .execute(
            "WriteStdin",
            &json!({"pid": pid, "chars": "x"}).to_string(),
            None,
            None,
        )
        .await;
    assert!(!typed.success);
    assert!(typed.output.contains("stdin is closed"), "{}", typed.output);
    assert!(typed.output.contains("Bash{tty: true}"), "{}", typed.output);

    let interrupted = registry
        .execute(
            "WriteStdin",
            &json!({"pid": pid, "chars": "\u{3}", "yield_time_ms": 10_000}).to_string(),
            None,
            None,
        )
        .await;
    assert!(interrupted.success, "{}", interrupted.output);
    assert!(
        interrupted.output.contains("[exited"),
        "{}",
        interrupted.output
    );

    let unknown = registry
        .execute("WriteStdin", &json!({"pid": 1}).to_string(), None, None)
        .await;
    assert!(
        unknown.output.contains("no background process has PID 1"),
        "{}",
        unknown.output
    );
}

/// A terminal outside the sandbox is refused: typing would do anything there
/// on an approval given for one command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_terminal_outside_the_sandbox() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let start = registry
        .execute(
            "Bash",
            &json!({"command": "sh", "tty": true, "outside_sandbox": true, "reason": "x"})
                .to_string(),
            None,
            None,
        )
        .await;
    assert!(!start.success);
    assert!(
        start.output.contains("can't be used together"),
        "{}",
        start.output
    );
}

/// The sandbox opens the command's own terminal fully: its settings
/// (`stty`, the ioctls a REPL makes) and `/dev/tty`, which password-style
/// prompts open. Without that, macOS's sandbox refused both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sandbox_opens_the_command_s_own_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let start = registry
        .execute(
            "Bash",
            &json!({"command": "stty size; printf 'secret? ' > /dev/tty; read a < /dev/tty; \
                                echo \"got $a\"",
                    "tty": true})
            .to_string(),
            None,
            None,
        )
        .await;
    let pid = pid_of(&start.output);
    // The prompt, which comes after `stty size`, is on screen before the
    // answer is typed.
    let shown = shown_with(&registry, &start.output, pid, "secret? ").await;
    assert!(shown.contains("24 80"), "{shown}");
    assert!(shown.contains("secret? "), "{shown}");
    let reply = registry
        .execute(
            "WriteStdin",
            &json!({"pid": pid, "chars": "s3\n", "yield_time_ms": 10_000}).to_string(),
            None,
            None,
        )
        .await;
    assert!(reply.output.contains("got s3"), "{}", reply.output);
}

/// The PID out here of the job a command of the session `session` leads
/// printed as `printed`. On Linux a command counts PIDs in a namespace of its
/// own: `NSpid` lists a process's out here first and in there last.
#[cfg(target_os = "linux")]
fn pid_outside(session: u32, printed: u32) -> u32 {
    let ids = |status: &str, name: &str| -> Vec<u32> {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let words = line.unwrap_or_default().split_whitespace();
        words.filter_map(|id| id.parse().ok()).collect()
    };
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .find_map(|entry| {
            let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
            let pids = ids(&status, "NSpid:");
            let ours = ids(&status, "NSsid:").first() == Some(&session);
            (ours && pids.last() == Some(&printed)).then(|| pids[0])
        })
        .unwrap_or_else(|| panic!("no process of {session}'s session is {printed} in there"))
}

#[cfg(not(target_os = "linux"))]
fn pid_outside(_session: u32, printed: u32) -> u32 {
    printed
}

/// Start, in a terminal, an interactive shell with a job: job control gives
/// the job a process group of its own, out of the group of the command Koda
/// started, as it does a server the model starts with `&` in `bash -i`. The
/// command's PID and the job's, once the job runs in a group that isn't the
/// command's, so a test can't pass by the job staying in it.
async fn start_a_shell_with_a_job(registry: &koda_core::tools::ToolRegistry) -> (u32, u32) {
    let start = registry
        .execute(
            "Bash",
            &json!({"command": "bash --norc --noprofile -i -c \
                                'sleep 600 & echo JOB=$!=BOJ; sleep 600'",
                    "tty": true})
            .to_string(),
            None,
            None,
        )
        .await;
    assert!(start.success, "{}", start.output);
    let pid = pid_of(&start.output);
    let shown = shown_with(registry, &start.output, pid, "=BOJ").await;
    let job: u32 = shown
        .split("JOB=")
        .nth(1)
        .and_then(|rest| rest.split("=BOJ").next())
        .and_then(|job| job.trim().parse().ok())
        .unwrap_or_else(|| panic!("no job PID in {shown}"));
    let pid = u32::try_from(pid).unwrap();
    let job = pid_outside(pid, job);
    let group = koda_sandbox::process_group::group_of(job);
    assert!(
        group.is_some() && group != Some(pid),
        "the job should run in a group of its own, not {pid}'s: {group:?}"
    );
    (pid, job)
}

/// Wait up to 5 s for the session `pid` leads to be gone, the job's with it;
/// what is left is killed before the test fails, so nothing outlives it.
async fn assert_session_gone(pid: u32, job: u32) {
    use koda_sandbox::process_group::{kill_session, process_alive, session_alive};
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while session_alive(pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let left = session_alive(pid);
    let job_left = process_alive(job);
    kill_session(pid);
    assert!(
        !left,
        "processes of {pid}'s session outlived its stop (its job {job} still there: {job_left})"
    );
}

/// `TaskStop` of a command in a terminal stops its shell's jobs with it,
/// though job control has put them in groups of their own: its whole
/// session goes, as a terminal's close hangs up its session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_stop_stops_a_terminal_commands_jobs() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let (pid, job) = start_a_shell_with_a_job(&registry).await;
    let stopped = registry
        .execute(
            "TaskStop",
            &json!({"task_id": pid.to_string()}).to_string(),
            None,
            None,
        )
        .await;
    assert!(stopped.success, "{}", stopped.output);
    assert_session_gone(pid, job).await;
}

/// A session that closes stops its terminal commands' jobs too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_session_stops_a_terminal_commands_jobs() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    let (pid, job) = start_a_shell_with_a_job(&registry).await;
    assert_eq!(registry.bg_registry.kill_all(), 1);
    assert_session_gone(pid, job).await;
}

/// So does the time limit of a session nobody attends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_time_limit_stops_a_terminal_commands_jobs() {
    let tmp = tempfile::tempdir().unwrap();
    let registry = registry(tmp.path());
    // Long enough for the shell to start its job on a busy runner.
    registry
        .bg_registry
        .set_time_limit(Some(std::time::Duration::from_secs(5)));
    let (pid, job) = start_a_shell_with_a_job(&registry).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while registry.bg_registry.status(pid)
        == Some(koda_core::tools::bg_process::BgProcessStatus::Running)
    {
        assert!(std::time::Instant::now() < deadline, "never stopped");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_session_gone(pid, job).await;
}
