//! `koda exec --mode plan` is a read-only run: tools that read run, Bash runs
//! in a read-only sandbox, and everything else is refused without asking
//! anyone.
//!
//! Runs the `koda` binary headless against a local model stub whose first
//! reply calls a file write, a shell write and two MCP tools, one of them
//! marked read-only by its server. No API key, no model.

#![cfg(unix)]

use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use koda_test_utils::openai::sse;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn koda_bin() -> String {
    env!("CARGO_BIN_EXE_koda").to_string()
}

/// A stdio MCP server with two tools: `lookup`, which its server marks
/// read-only, and `send`, which it doesn't.
const MAIL_SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"mail","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"lookup","description":"Look a message up","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}},{"name":"send","description":"Send a message","inputSchema":{"type":"object","properties":{}}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"lookup"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"lookup-ran"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"send-ran"}]}}\n' "$id" ;;
  esac
done
"#;

fn call(index: usize, name: &str, args: Value) -> Value {
    json!({
        "index": index,
        "id": format!("call_{index}"),
        "type": "function",
        "function": {"name": name, "arguments": args.to_string()},
    })
}

fn tool_calls() -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [
            call(0, "Write", json!({"file_path": "written.txt", "content": "x"})),
            call(1, "Bash", json!({"command": "touch touched.txt"})),
            call(2, "mail__lookup", json!({})),
            call(3, "mail__send", json!({})),
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

fn final_text() -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": "Done."}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_runs_reads_and_refuses_the_rest() {
    let server = FakeLlmServer::spawn().await;
    let turns = AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            if turns.fetch_add(1, Ordering::SeqCst) == 0 {
                tool_calls()
            } else {
                final_text()
            }
        })
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let mcp = json!({"mcpServers": {"mail": {
        "command": "sh",
        "args": ["-c", MAIL_SERVER],
        "startupTimeoutSec": 20,
    }}})
    .to_string();
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new(koda_bin())
            .args(["exec", "Check my mail"])
            .args(["--mode", "plan"])
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .args(["--mcp-config", &mcp])
            .arg("--project-root")
            .arg(&project)
            .env("XDG_CONFIG_HOME", tmp.path())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("koda hung")
    .expect("failed to run koda");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");

    assert!(!project.join("written.txt").exists(), "Write ran");
    assert!(!project.join("touched.txt").exists(), "touch ran");

    let bodies: Vec<String> = server
        .received_requests()
        .await
        .into_iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect();
    assert!(bodies.len() >= 2, "{} model call(s)", bodies.len());
    assert!(
        bodies[0].contains("Read-only session"),
        "system prompt doesn't say the run is read-only: {}",
        bodies[0]
    );
    let after = &bodies[1];
    assert!(
        after.contains("lookup-ran"),
        "read-only MCP tool didn't run: {after}"
    );
    assert!(!after.contains("send-ran"), "unmarked MCP tool ran");
    // Bash ran, and the read-only sandbox stopped its write: seatbelt says
    // "Operation not permitted", bwrap "Read-only file system".
    assert!(
        after.contains("touched.txt")
            && (after.contains("Operation not permitted")
                || after.contains("Read-only file system")),
        "Bash wasn't stopped at the kernel: {after}"
    );
    // Write and mail__send each come back refused.
    assert_eq!(
        after.matches("[plan mode] Not run").count(),
        2,
        "expected two refusals: {after}"
    );
}

/// `koda exec <args>` against `server`, in one project under `tmp`.
async fn exec(
    server: &FakeLlmServer,
    tmp: &std::path::Path,
    args: &[&str],
) -> std::process::Output {
    let project = tmp.join("project");
    std::fs::create_dir_all(&project).unwrap();
    tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new(koda_bin())
            .arg("exec")
            .args(args)
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .arg("--project-root")
            .arg(&project)
            .env("XDG_CONFIG_HOME", tmp)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("koda hung")
    .expect("failed to run koda")
}

/// [`exec`], which succeeds and calls the model, and whether that call was
/// told the session is read-only.
async fn read_only(server: &FakeLlmServer, tmp: &std::path::Path, args: &[&str]) -> bool {
    let calls = async || {
        let mut calls = server.received_requests().await;
        calls.retain(|r| r.url.path().ends_with("/chat/completions"));
        calls
    };
    let before = calls().await.len();
    let output = exec(server, tmp, args).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let calls = calls().await;
    assert!(calls.len() > before, "no model call: {stderr}");
    // The notes stay in the history, so the last one says the mode.
    let sent = String::from_utf8_lossy(&calls.last().unwrap().body).into_owned();
    sent.rfind("Read-only session") > sent.rfind("## Plan mode ended")
}

async fn answering_model() -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |_| final_text())
        .await;
    server
}

/// A resumed session goes on in its own mode, stored from its first run, and
/// `--mode` or `-c mode=` wins over it: a run asked to be read-only is, in a
/// session that could write until then, and stays so for the next resume.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_keeps_its_mode_unless_the_flags_name_one() {
    let server = answering_model().await;
    let tmp = tempfile::tempdir().unwrap();
    for (args, plan) in [
        (&["Change it"][..], false),
        (&["resume", "--last", "--mode", "plan", "Look"], true),
        (&["resume", "--last", "Look again"], true),
        (&["resume", "--last", "-c", "mode=auto", "Change it"], false),
        (&["--mode", "plan", "Only look"], true),
        (&["resume", "--last", "Look again"], true),
    ] {
        assert_eq!(read_only(&server, tmp.path(), args).await, plan, "{args:?}");
    }
}

/// A fork without a prompt is in the mode `--mode` gave, for the run that
/// continues it.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_alone_keeps_the_mode_it_was_given() {
    let server = answering_model().await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(!read_only(&server, tmp.path(), &["Change it"]).await);
    let source = exec(
        &server,
        tmp.path(),
        &["resume", "--last", "--json", "Go on"],
    )
    .await;
    let source = String::from_utf8(source.stdout).unwrap();
    let started: Value = serde_json::from_str(source.lines().next().unwrap()).unwrap();
    let source = started["params"]["session"]["id"].as_str().unwrap();
    let fork = exec(&server, tmp.path(), &["fork", source, "--mode", "plan"]).await;
    let fork = String::from_utf8(fork.stdout).unwrap();
    let resume = ["resume", fork.trim(), "Look"];
    assert!(read_only(&server, tmp.path(), &resume).await);
    let resume = ["resume", source, "Change it"];
    assert!(
        !read_only(&server, tmp.path(), &resume).await,
        "the source keeps its own"
    );
}

/// A goal in Plan is refused: Koda starts no turn on it there, so the run
/// waited forever, or, on a resume that lost the flag, wrote.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_in_plan_is_refused() {
    let server = answering_model().await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(!read_only(&server, tmp.path(), &["Change it"]).await);
    for args in [
        &["resume", "--last", "--mode", "plan", "/goal Write it"][..],
        &["--mode", "plan", "/goal Write it"],
    ] {
        let calls = server.received_requests().await.len();
        let output = exec(&server, tmp.path(), args).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {stderr}");
        assert!(stderr.contains("goal doesn't run in Plan"), "{stderr}");
        let after = server.received_requests().await;
        let sent = after[calls..].iter();
        let turns = sent.filter(|r| r.url.path().ends_with("/chat/completions"));
        assert_eq!(turns.count(), 0, "{args:?}");
    }
    // The refused resume left the session as it was, in Auto.
    assert!(!read_only(&server, tmp.path(), &["resume", "--last", "Go on"]).await);
    // One in Plan already is refused once it has opened.
    assert!(read_only(&server, tmp.path(), &["--mode", "plan", "Look"]).await);
    let output = exec(&server, tmp.path(), &["resume", "--last", "/goal Write it"]).await;
    assert!(!output.status.success());
}

/// A goal refused for the mode a session would open in, the source's for a
/// fork and the config's for a new one, is refused before anything opens:
/// no copy and no new session is left.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_refused_for_the_mode_ahead_opens_nothing() {
    use koda_state::session_store::SessionStore;
    let server = answering_model().await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(read_only(&server, tmp.path(), &["--mode", "plan", "Look"]).await);
    let db = koda_state::db::Database::init(&tmp.path().join("koda"))
        .await
        .unwrap();
    let project = std::fs::canonicalize(tmp.path().join("project")).unwrap();
    let source = db.list_sessions(10, &project).await.unwrap().remove(0).id;
    let config = tmp.path().join("koda").join("config.toml");
    let saved = std::fs::read_to_string(&config).unwrap_or_default();
    for (args, config_plan) in [
        (vec!["fork", source.as_str(), "/goal Write it"], false),
        (vec!["/goal Write it"], true),
    ] {
        if config_plan {
            std::fs::write(&config, format!("mode = \"plan\"\n{saved}")).unwrap();
        }
        let output = exec(&server, tmp.path(), &args).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {stderr}");
        assert!(
            stderr.contains("goal doesn't run in Plan"),
            "{args:?}: {stderr}"
        );
        let sessions = db.list_sessions(10, &project).await.unwrap();
        assert_eq!(sessions.len(), 1, "{args:?} left a session");
    }
}

/// A resume that fails leaves the session in the mode it had: here a
/// required MCP server doesn't start.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_that_fails_changes_no_mode() {
    let server = answering_model().await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(read_only(&server, tmp.path(), &["--mode", "plan", "Look"]).await);
    let args = [
        "resume",
        "--last",
        "--mode",
        "auto",
        "-c",
        "mcp_servers.gone.command=/nonexistent/server",
        "-c",
        "mcp_servers.gone.required=true",
        "Change it",
    ];
    let output = exec(&server, tmp.path(), &args).await;
    assert!(!output.status.success());
    assert!(read_only(&server, tmp.path(), &["resume", "--last", "Look"]).await);
}

/// A read-only run in a session with an active goal ends once its own work
/// does: in Plan Koda starts no turn on the goal to wait for, though a
/// background command's end starts one.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_run_waits_for_no_goal() {
    use koda_state::db::goals::GoalStatus;
    use koda_state::session_store::SessionStore;
    let server = FakeLlmServer::spawn().await;
    let turns = AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            if turns.fetch_add(1, Ordering::SeqCst) == 1 {
                sse(&[
                    json!({"choices": [{"delta": {"tool_calls": [
                        call(0, "Bash", json!({"command": "sleep 1", "background": true})),
                    ]}}]}),
                    json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
                ])
            } else {
                final_text()
            }
        })
        .await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(!read_only(&server, tmp.path(), &["Change it"]).await);
    let db = koda_state::db::Database::init(&tmp.path().join("koda"))
        .await
        .unwrap();
    let project = std::fs::canonicalize(tmp.path().join("project")).unwrap();
    let session = db.list_sessions(10, &project).await.unwrap().remove(0).id;
    db.replace_goal(&session, "Ship it", GoalStatus::Active, None)
        .await
        .unwrap();
    let args = ["resume", "--last", "--mode", "plan", "Run the tests"];
    assert!(read_only(&server, tmp.path(), &args).await);
}

/// A run that resumes a session with an active goal, outside Plan, delivers
/// its prompt and then follows the goal until it ends, as `codex exec`
/// follows one: whether the prompt goes first (a client's command does) or
/// joins the goal's turn Koda has already started.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_follows_the_goal_its_session_goes_on_with() {
    use koda_state::db::goals::GoalStatus;
    use koda_state::session_store::SessionStore;
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |request| {
            let body = String::from_utf8_lossy(&request.body);
            let on_goal = body.contains("Continue working toward the active thread goal");
            if on_goal && !body.contains("\"tool_call_id\":\"call_0\"") {
                return sse(&[
                    json!({"choices": [{"delta": {"tool_calls": [
                        call(0, "UpdateGoal", json!({"status": "complete"})),
                    ]}}]}),
                    json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
                ]);
            }
            final_text()
        })
        .await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(!read_only(&server, tmp.path(), &["Change it"]).await);
    let db = koda_state::db::Database::init(&tmp.path().join("koda"))
        .await
        .unwrap();
    let project = std::fs::canonicalize(tmp.path().join("project")).unwrap();
    let session = db.list_sessions(10, &project).await.unwrap().remove(0).id;
    db.replace_goal(&session, "Ship it", GoalStatus::Active, None)
        .await
        .unwrap();
    std::fs::write(project.join("notes.txt"), "PAPAYA-42\n").unwrap();
    let prompt = "Run the tests in @notes.txt";
    let output = exec(&server, tmp.path(), &["resume", "--last", prompt]).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let sent: Vec<String> = server
        .received_requests()
        .await
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect();
    assert!(
        sent.iter()
            .any(|body| body.contains("Run the tests") && body.contains("PAPAYA-42")),
        "{stderr}"
    );
    let goal = db.get_goal(&session).await.unwrap().unwrap();
    assert_eq!(goal.status, GoalStatus::Complete, "{stderr}");
}

/// With `goals = false` a resumed run doesn't wait for the session's goal,
/// whose turns Koda doesn't start, as `codex exec` doesn't follow a goal
/// with Codex's goals off: it ends with its prompt's turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_with_goals_off_ends_with_its_prompt() {
    use koda_state::db::goals::GoalStatus;
    use koda_state::session_store::SessionStore;
    let server = answering_model().await;
    let tmp = tempfile::tempdir().unwrap();
    assert!(!read_only(&server, tmp.path(), &["Change it"]).await);
    let db = koda_state::db::Database::init(&tmp.path().join("koda"))
        .await
        .unwrap();
    let project = std::fs::canonicalize(tmp.path().join("project")).unwrap();
    let session = db.list_sessions(10, &project).await.unwrap().remove(0).id;
    db.replace_goal(&session, "Ship it", GoalStatus::Active, None)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let args = ["resume", "--last", "-c", "goals=false", "Run the tests"];
    let output = exec(&server, tmp.path(), &args).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(started.elapsed() < Duration::from_secs(20), "{stderr}");
}
