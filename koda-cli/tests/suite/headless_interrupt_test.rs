//! A run that stops early, by SIGINT or a failure, in a real headless run.
//!
//! The eval harness stops a run that hits its time limit this way, so what
//! koda reports here is all that survives of that run: the turn end, the run
//! summary and the log. No API key, no model.
#![cfg(unix)]

use koda_test_utils::log::read_log;
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::sse;
use serde_json::{Value, json};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long a step Koda should take may take. CI's macOS runners have
/// stalled every running test for 19 s and for 35 s (2026-11-18, 2026-11-26),
/// which a 30 s wait didn't outlast; nextest stops a test at 60 s.
const WAIT: Duration = Duration::from_secs(50);

fn koda_bin() -> String {
    env!("CARGO_BIN_EXE_koda").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn sigint_during_a_model_call_still_reports_the_turn() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| {
            ResponseTemplate::new(200).set_delay(Duration::from_secs(120))
        })
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let child = tokio::process::Command::new(koda_bin())
        .args(["exec", "Fix the parser", "--json"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    // Signal once the chat request is in flight. Earlier requests are startup
    // probes, sent before koda listens for SIGINT, so the signal would kill it.
    let deadline = tokio::time::Instant::now() + WAIT;
    while chat_requests(&server).await == 0 {
        assert!(tokio::time::Instant::now() < deadline, "no model call");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pid = child.id().unwrap().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-s", "INT", &pid])
        .status()
        .unwrap();
    assert!(sent.success());

    let output = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("koda ignored SIGINT")
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let events: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let of = |method: &str| events.iter().find(|e| e["method"] == method);
    let turn = of("turn/completed").unwrap_or_else(|| panic!("no turn/completed: {stdout}"));
    assert_eq!(turn["params"]["turn"]["status"], "interrupted", "{stdout}");
    let summary = of("exec/summary").unwrap_or_else(|| panic!("no summary: {stdout}"));
    assert_eq!(summary["params"]["turnStatus"], "interrupted", "{stdout}");

    let log = read_log(tmp.path());
    assert!(log.contains(r#"outcome="cancelled""#), "{log}");
}

/// A streamed reply from the top-level agent that calls one tool.
fn stream_call(name: &str, args: Value) -> ResponseTemplate {
    let call = json!({
        "index": 0,
        "id": "call",
        "type": "function",
        "function": {"name": name, "arguments": args.to_string()},
    });
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [call]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 10}}),
    ])
}

/// A sub-agent's reply that calls one tool. It streams: a sub-agent runs
/// the main loop.
fn child_call(name: &str, args: Value) -> ResponseTemplate {
    let call = json!({
        "id": "child",
        "type": "function",
        "function": {"name": name, "arguments": args.to_string()},
    });
    koda_test_utils::openai::sse_message(&json!({"role": "assistant", "tool_calls": [call]}), 30, 3)
}

fn never_answers() -> ResponseTemplate {
    ResponseTemplate::new(200).set_delay(Duration::from_secs(120))
}

/// A streamed reply of plain text, which ends the turn.
fn stream_text(reply: &str) -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": reply}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 200, "completion_tokens": 20}}),
    ])
}

/// The top-level agent delegates to the `task` agent, which can write, and
/// finishes once that returns. The sub-agent gets `first`, then `then`.
async fn stub_with_a_sub_agent(first: ResponseTemplate, then: ResponseTemplate) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let delegated = AtomicBool::new(false);
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let request: Value = serde_json::from_slice(&request.body).unwrap();
            if !koda_test_utils::openai::is_sub_agent_request(&request) {
                if delegated.swap(true, Ordering::SeqCst) {
                    return stream_text("Done.");
                }
                let task = json!({"agent_name": "isolated", "prompt": "do the work"});
                return stream_call("InvokeAgent", task);
            }
            let replied = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "tool");
            if replied { then.clone() } else { first.clone() }
        })
        .await;
    server
}

/// A project in a git repo, with `HOME` beside it, where the `isolated`
/// sub-agent asks for a worktree that a stopped turn has to give back.
struct Project {
    tmp: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = Self { tmp };
        std::fs::create_dir_all(project.root()).unwrap();
        std::fs::create_dir_all(project.home()).unwrap();
        std::fs::write(project.root().join("a.txt"), "a").unwrap();
        let agents = project.root().join(".koda/agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("isolated.json"),
            json!({
                "name": "isolated",
                "system_prompt": "You are a worker.",
                // With no `trust`, an agent isn't given `Write`.
                "trust": "auto",
                "isolation": "worktree",
            })
            .to_string(),
        )
        .unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "start",
            ],
        ] {
            let done = std::process::Command::new("git")
                .args(args)
                .current_dir(project.root())
                .output()
                .unwrap();
            assert!(done.status.success(), "{done:?}");
        }
        project
    }

    fn root(&self) -> std::path::PathBuf {
        self.tmp.path().join("project")
    }

    fn home(&self) -> std::path::PathBuf {
        self.tmp.path().join("home")
    }

    fn koda(&self, server: &FakeLlmServer) -> tokio::process::Child {
        tokio::process::Command::new(koda_bin())
            .args(["exec", "Fix the parser", "--json"])
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .args(["--mode", "auto"])
            // What's checked is what a failed call leaves behind; retrying
            // it only adds the backoff's 15 seconds.
            .args(["-c", "model_providers.lm-studio.request_max_retries=0"])
            .arg("--project-root")
            .arg(self.root())
            .env("XDG_CONFIG_HOME", self.home())
            .env("HOME", self.home())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    /// Whether a file with this name exists anywhere under the temp dir.
    fn holds(&self, name: &str) -> bool {
        fn search(dir: &std::path::Path, name: &str) -> bool {
            std::fs::read_dir(dir).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
                    entry.file_name() != ".git"
                        && (entry.file_name() == name || is_dir && search(&entry.path(), name))
                })
            })
        }
        search(self.tmp.path(), name)
    }

    async fn wait_for(&self, name: &str) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !self.holds(name) {
            assert!(tokio::time::Instant::now() < deadline, "no {name}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// How a run ended after a signal.
struct Interrupted {
    output: std::process::Output,
    stdout: String,
    events: Vec<Value>,
}

impl Interrupted {
    /// The run's thread's one message with this method: a sub-agent's
    /// turn comes in its own thread.
    fn one(&self, method: &str) -> &Value {
        let own = self
            .events
            .iter()
            .rev()
            .find(|e| e["method"] == "exec/summary")
            .and_then(|e| e["params"]["threadId"].as_str());
        let found: Vec<_> = self
            .events
            .iter()
            .filter(|e| e["method"] == method)
            .filter(|e| {
                e["params"]["threadId"]
                    .as_str()
                    .is_none_or(|s| Some(s) == own)
            })
            .collect();
        assert_eq!(found.len(), 1, "{method}: {}", self.stdout);
        &found[0]["params"]
    }

    fn summary(&self) -> &Value {
        let last = self.events.last().unwrap();
        assert_eq!(last["method"], "exec/summary", "{}", self.stdout);
        &last["params"]
    }
}

async fn interrupt(child: tokio::process::Child) -> Interrupted {
    end_with("INT", child).await
}

/// Send `child` the signal `kill -s` names `signal`, and wait for its end.
async fn end_with(signal: &str, child: tokio::process::Child) -> Interrupted {
    let pid = child.id().unwrap().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-s", signal, &pid])
        .status()
        .unwrap();
    assert!(sent.success());

    let output = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .unwrap_or_else(|_| panic!("koda ignored SIG{signal}"))
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let events = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    Interrupted {
        output,
        stdout,
        events,
    }
}

/// The turn stopped on its own, as a clean cancel: the log says it was
/// cancelled, not dropped once the grace after a cancel ran out. How long
/// the run took isn't the evidence: on a busy machine a clean cancel, with
/// the worktree's commit and the exit, can take longer than the grace.
fn assert_clean_cancel(run: &Interrupted, project: &Project) {
    let log = read_log(&project.home());
    assert!(log.contains(r#"outcome="cancelled""#), "{log}");
    assert!(!log.contains(r#"outcome="abandoned""#), "{log}");
    assert_eq!(run.one("turn/completed")["turn"]["status"], "interrupted");
    assert_eq!(run.summary()["success"], true, "{}", run.stdout);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.stdout);
}

/// The work reached the worktree's branch.
fn assert_work_is_on_a_branch(project: &Project, name: &str) {
    let log = std::process::Command::new("git")
        .args(["log", "--all", "--format=%s", "--", name])
        .current_dir(project.root())
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(log.contains("koda: sub-agent 'isolated' changes"), "{log}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sub_agent_waiting_on_its_model_releases_its_workspace() {
    let project = Project::new();
    let write = json!({"file_path": "work.txt", "content": "work"});
    let server = stub_with_a_sub_agent(child_call("Write", write), never_answers()).await;
    let child = project.koda(&server);

    // Parent, the child's Write, then the child call that hangs.
    project.wait_for("work.txt").await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while chat_requests(&server).await < 3 {
        assert!(tokio::time::Instant::now() < deadline, "child never hung");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let run = interrupt(child).await;
    assert!(!project.holds("work.txt"), "the workspace is still there");
    assert_work_is_on_a_branch(&project, "work.txt");
    assert_clean_cancel(&run, &project);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sub_agent_running_a_command_releases_its_workspace() {
    let project = Project::new();
    let bash = json!({"command": "echo work > work.txt; sleep 60"});
    let server = stub_with_a_sub_agent(child_call("Bash", bash), never_answers()).await;
    let child = project.koda(&server);
    project.wait_for("work.txt").await;

    let run = interrupt(child).await;
    assert!(!project.holds("work.txt"), "the workspace is still there");
    assert_work_is_on_a_branch(&project, "work.txt");
    assert_clean_cancel(&run, &project);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sub_agent_whose_model_fails_releases_its_workspace() {
    let project = Project::new();
    let write = json!({"file_path": "work.txt", "content": "work"});
    let failure = ResponseTemplate::new(500).set_body_string("boom");
    let server = stub_with_a_sub_agent(child_call("Write", write), failure).await;

    let child = project.koda(&server);
    let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .expect("koda hung")
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    // The top-level agent carried on after its sub-agent failed.
    assert!(stdout.contains(r#""response":"Done.""#), "{stdout}");
    assert!(stdout.contains(r#""method":"exec/summary""#), "{stdout}");
    assert!(!project.holds("work.txt"), "the workspace is still there");
    assert_work_is_on_a_branch(&project, "work.txt");
}

/// The cancel drops the running Bash call, and with it the command's process
/// group, so the turn ends at once as a clean cancel instead of waiting out
/// the limit and reporting a failure. (`until_abandoned`'s own test covers
/// the limit, for a call that can't be dropped.)
#[tokio::test(flavor = "multi_thread")]
async fn sigint_stops_a_running_command_at_once() {
    let project = Project::new();
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| {
            // 67 s: no other test sleeps that long, so pgrep finds only this.
            stream_call("Bash", json!({"command": "touch started; sleep 67"}))
        })
        .await;
    let child = project.koda(&server);
    project.wait_for("started").await;

    let run = interrupt(child).await;
    assert_clean_cancel(&run, &project);

    // What finished before the signal still counts.
    let usage = &run.one("turn/completed")["turn"]["usage"];
    assert_eq!(usage["modelCalls"], 1, "{usage}");
    assert_eq!(usage["inputTokens"], 100, "{usage}");

    // The command died with the call; it didn't run on unwatched. A killed
    // process is gone once it next runs, which a busy machine delays: wait
    // for it instead of looking once.
    let deadline = Instant::now() + WAIT;
    loop {
        let left = std::process::Command::new("pgrep")
            .args(["-f", "sleep 67"])
            .output()
            .unwrap();
        if left.stdout.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "still running: {}",
            String::from_utf8_lossy(&left.stdout)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Wait until nothing whose command line matches `pattern` runs: a killed
/// process is gone once it next runs, which a busy machine delays.
fn wait_until_gone(pattern: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = std::process::Command::new("pgrep")
            .args(["-f", pattern])
            .output()
            .unwrap();
        if left.stdout.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = std::process::Command::new("pkill")
                .args(["-9", "-f", pattern])
                .status();
            panic!("{pattern:?} still running after koda ended");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A reader that leaves with the whole reply has what it asked for: the run
/// worked, and keeps the reply. One that leaves at Koda's first words, on
/// stderr, ends in no panic.
#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_leaves_with_the_whole_reply_is_no_stop() {
    let project = Project::new();
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |request| {
            let sent = String::from_utf8_lossy(&request.body);
            // The goal's first request, before a tool has answered.
            if sent.contains("Say yes") && !sent.contains(r#""role":"tool""#) {
                return stream_call("UpdateGoal", json!({"status": "complete"}));
            }
            stream_text("yes")
        })
        .await;
    let sh = |pipeline: &str| {
        let script = format!(
            r#"k() {{ "$KODA" exec "$@" --provider lmstudio --model stub --base-url "$URL"; }}
            {pipeline}; echo "${{PIPESTATUS[0]}}""#
        );
        let ran = std::process::Command::new("bash")
            .args(["-c", &script])
            .env("KODA", koda_bin())
            .env("URL", server.url())
            .env("XDG_CONFIG_HOME", project.home())
            .current_dir(project.root())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr).into_owned();
        let last = String::from_utf8_lossy(&ran.stdout);
        (last.lines().last().unwrap().to_string(), said)
    };
    let (code, said) = sh("k -o reply.txt 'Yes or no?' | grep -q yes");
    assert_eq!(code, "0", "{said}");
    let reply = std::fs::read_to_string(project.root().join("reply.txt")).unwrap();
    assert_eq!(reply.trim(), "yes");
    let log = read_log(&project.home());
    assert!(!log.contains(r#"outcome="cancelled""#), "{log}");

    // A goal says after its last turn that it is done.
    let (code, said) = sh("k '/goal Say yes' | grep -q yes");
    assert_eq!(code, "0", "{said}");
    assert!(said.contains("Goal (complete)"), "{said}");

    let (code, _) = sh("k --worktree 'Yes or no?' 2>&1 | head -1");
    assert_ne!(code, "101");
}

/// `koda exec … | head`: once nobody reads its output the run stops, with the
/// command it waits for, which says nothing meanwhile. It ended in a panic, in
/// the middle of the turn, with the command left running.
#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_leaves_stops_the_run_quietly() {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
    let project = Project::new();
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| {
            stream_call("Bash", json!({"command": "touch started; sleep 7103"}))
        })
        .await;
    let mut child = project.koda(&server);
    let mut stderr = child.stderr.take().unwrap();
    let mut stdout = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let first = stdout.next_line().await.unwrap().unwrap();
    assert!(first.contains("thread/started"), "{first}");
    project.wait_for("started").await;
    drop(stdout);

    let status = tokio::time::timeout(WAIT, child.wait())
        .await
        .expect("koda went on with nobody to read it")
        .unwrap();
    let mut said = String::new();
    stderr.read_to_string(&mut said).await.unwrap();
    assert_eq!(status.code(), Some(141), "{said}");
    assert!(!said.contains("panicked"), "{said}");
    wait_until_gone("sleep 7103");
    let log = read_log(&project.home());
    assert!(log.contains(r#"outcome="cancelled""#), "{log}");
}

/// `kill` and a closed terminal stop the run as Ctrl+C does, with the
/// command it waits for, the jobs that command started and those an earlier
/// one left, and the command in the background. The exit code is the signal's, so
/// a script doesn't take the run for a finished one. Koda's commands have a
/// thread of their own, so nothing else ends them: they ran on.
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_and_sighup_stop_the_runs_commands() {
    // The sleeps are this test's own, for `pgrep`.
    for (signal, code, sleeps) in [("TERM", 143, "7101"), ("HUP", 129, "7102")] {
        let project = Project::new();
        let server = FakeLlmServer::spawn().await;
        let calls = std::sync::atomic::AtomicUsize::new(0);
        server
            .mount_fn("POST", r".*/chat/completions$", move |_| {
                let sleep = format!("sleep {sleeps}");
                match calls.fetch_add(1, Ordering::SeqCst) {
                    0 => stream_call("Bash", json!({"command": format!("{sleep}1 & true")})),
                    1 => stream_call(
                        "Bash",
                        json!({"command": format!("{sleep}2"), "background": true}),
                    ),
                    _ => stream_call(
                        "Bash",
                        json!({"command": format!("{sleep}3 & touch started; {sleep}4")}),
                    ),
                }
            })
            .await;
        let child = project.koda(&server);
        project.wait_for("started").await;

        let run = end_with(signal, child).await;
        wait_until_gone(&format!("sleep {sleeps}"));
        assert_eq!(run.output.status.code(), Some(code), "{signal}");
        assert_eq!(run.one("turn/completed")["turn"]["status"], "interrupted");
        assert_eq!(run.summary()["turnStatus"], "interrupted", "{signal}");
    }
}

/// `nohup koda exec …` goes on when its terminal closes: a hangup Koda was
/// started to ignore stays ignored.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_under_nohup_ignores_the_hangup() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| stream_text("Done."))
        .await;
    let gate = server.gate("Fix the parser").await;
    let tmp = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new(koda_bin());
    command
        .args(["exec", "Fix the parser", "--json"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &gate.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // SAFETY: `signal` is async-signal-safe; this is what `nohup` does.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }
    let child = command.spawn().unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while chat_requests(&server).await == 0 {
        assert!(tokio::time::Instant::now() < deadline, "no model call");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // SAFETY: sending a signal to koda.
    unsafe { libc::kill(child.id().unwrap() as i32, libc::SIGHUP) };
    gate.release();

    let output = tokio::time::timeout(WAIT, child.wait_with_output())
        .await
        .expect("koda hung")
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains(r#""response":"Done.""#), "{stdout}");
}

async fn chat_requests(server: &FakeLlmServer) -> usize {
    server
        .received_requests()
        .await
        .iter()
        .filter(|request| request.url.path().ends_with("/chat/completions"))
        .count()
}
