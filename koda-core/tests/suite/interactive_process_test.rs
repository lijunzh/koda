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
