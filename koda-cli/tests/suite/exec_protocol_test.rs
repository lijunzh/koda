//! The client protocol as a real `koda exec --json` run writes it. Each test
//! runs the binary against a local OpenAI-compatible stub and reads stdout
//! the way a client would. No API key, no model.

use koda_test_utils::network::{FakeLlmServer, Request, ResponseTemplate};
use koda_test_utils::openai::{sse, text, tool_call, tool_calls, usage};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::process::Output;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

fn koda_bin() -> String {
    env!("CARGO_BIN_EXE_koda").to_string()
}

thread_local! {
    /// Whether the request [`stub`] is answering streams, for [`plain`].
    static STREAMS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A reply with `reply` as its assistant message, streamed or not as the
/// request [`stub`] is answering asks: a sub-agent's call streams on the
/// main loop, a background one's doesn't yet.
fn plain(reply: Value) -> ResponseTemplate {
    if STREAMS.with(std::cell::Cell::get) {
        return koda_test_utils::openai::sse_message(&reply, 30, 3);
    }
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"message": reply, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 30, "completion_tokens": 3},
    }))
}

fn body(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// Answer the main agent's calls from `script`, in order, then with
/// `Done.`. Sub-agents' calls and calls that don't stream get `other`.
async fn stub(
    script: Vec<ResponseTemplate>,
    other: impl Fn(&Value) -> ResponseTemplate + Send + Sync + 'static,
) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let script = Mutex::new(VecDeque::from(script));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let request = body(request);
            let streams = request["stream"] == json!(true);
            if !streams || koda_test_utils::openai::is_sub_agent_request(&request) {
                STREAMS.with(|s| s.set(streams));
                return other(&request);
            }
            let next = script.lock().unwrap().pop_front();
            next.unwrap_or_else(|| text("Done."))
        })
        .await;
    server
}

/// One run of `koda exec --json`, read as a client reads it.
struct Run {
    lines: Vec<Value>,
    stdout: String,
    output: Output,
}

impl Run {
    /// The run's thread's messages with this method: a sub-agent's turn
    /// comes in its own thread ([`Self::sub_agents`]).
    fn of(&self, method: &str) -> Vec<&Value> {
        let own = self.thread();
        self.lines
            .iter()
            .filter(|l| l["method"] == method)
            .filter(|l| {
                own.is_none()
                    || l["params"]["threadId"]
                        .as_str()
                        .is_none_or(|s| Some(s) == own)
            })
            .collect()
    }

    /// The run's thread, from its summary.
    fn thread(&self) -> Option<&str> {
        self.lines
            .iter()
            .rev()
            .find(|l| l["method"] == "exec/summary")
            .and_then(|l| l["params"]["threadId"].as_str())
    }

    /// Sub-agents' threads' messages with this method.
    fn sub_agents(&self, method: &str) -> Vec<&Value> {
        let own = self.thread();
        self.lines
            .iter()
            .filter(|l| l["method"] == method)
            .filter(|l| {
                l["params"]["threadId"]
                    .as_str()
                    .is_some_and(|s| Some(s) != own)
            })
            .collect()
    }

    fn one(&self, method: &str) -> &Value {
        let found = self.of(method);
        assert_eq!(found.len(), 1, "{method}: {}", self.stdout);
        found[0]
    }

    fn methods(&self) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|l| l["method"].as_str())
            .collect()
    }

    /// `item/completed` params for items of this type.
    fn completed(&self, kind: &str) -> Vec<&Value> {
        self.of("item/completed")
            .into_iter()
            .map(|l| &l["params"])
            .filter(|p| p["item"]["type"] == kind)
            .collect()
    }

    /// The completed tool call with this id.
    fn call(&self, id: &str) -> &Value {
        let found = self.completed("toolCall");
        let call = found.iter().find(|p| p["item"]["id"] == id);
        call.unwrap_or_else(|| panic!("no completed call {id}: {}", self.stdout))
    }

    fn turn(&self) -> &Value {
        &self.one("turn/completed")["params"]["turn"]
    }

    fn summary(&self) -> &Value {
        &self.one("exec/summary")["params"]
    }

    /// Every item that starts completes, once, after it starts.
    fn assert_items_balanced(&self) {
        let mut open = std::collections::HashSet::new();
        for line in &self.lines {
            let id = line["params"]["item"]["id"].as_str().map(str::to_string);
            match (line["method"].as_str(), id) {
                (Some("item/started"), Some(id)) => {
                    assert!(
                        open.insert(id.clone()),
                        "{id} started twice: {}",
                        self.stdout
                    )
                }
                (Some("item/completed"), Some(id)) => {
                    assert!(open.remove(&id), "{id} not open: {}", self.stdout)
                }
                _ => {}
            }
        }
        assert!(open.is_empty(), "never completed {open:?}: {}", self.stdout);
    }
}

fn read_run(output: Output) -> Run {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let lines: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON: {line}: {e}")))
        .collect();
    for line in &lines {
        assert_eq!(line["jsonrpc"], "2.0", "{line}");
    }
    let run = Run {
        lines,
        stdout,
        output,
    };
    run.assert_items_balanced();
    run
}

fn command(server: &FakeLlmServer, root: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(koda_bin());
    command
        .args(["exec", "Fix the parser", "--json"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(root)
        .env("XDG_CONFIG_HOME", root)
        // Beside a prompt, Koda waits for the end of a piped stdin.
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn finish(mut command: tokio::process::Command) -> Run {
    let output = tokio::time::timeout(Duration::from_secs(120), command.output())
        .await
        .expect("koda hung")
        .expect("failed to run koda");
    read_run(output)
}

async fn run_koda(server: &FakeLlmServer) -> Run {
    let tmp = tempfile::tempdir().unwrap();
    finish(command(server, tmp.path())).await
}

fn no_other_calls(_: &Value) -> ResponseTemplate {
    ResponseTemplate::new(500)
}

// ── Framing ──────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn a_run_opens_with_its_thread_and_closes_with_the_summary() {
    let server = stub(vec![], no_other_calls).await;
    let run = run_koda(&server).await;
    assert!(run.output.status.success(), "{}", run.stdout);

    // The thread, what starting it said (the stub reports no context
    // window, so Koda says what it assumed), then the turn.
    let methods = run.methods();
    assert_eq!(methods[..3], ["thread/started", "warning", "turn/started"]);
    assert_eq!(
        methods[methods.len() - 2..],
        ["turn/completed", "exec/summary"]
    );

    let started = &run.lines[0]["params"];
    assert_eq!(started["kodaVersion"], env!("CARGO_PKG_VERSION"));
    assert!(started.get("protocolVersion").is_none(), "{started}");
    let thread = &started["thread"];
    assert_eq!(thread["modelProvider"], "lm-studio");
    assert_eq!(thread["model"], "stub");
    assert!(thread["contextWindow"].as_u64().unwrap() > 0, "{thread}");
    assert_eq!(thread["mode"], "auto");
    let tools = thread["tools"].as_array().unwrap();
    assert!(tools.contains(&json!("Read")), "{thread}");
    assert!(tools.contains(&json!("Bash")), "{thread}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_message_says_which_thread_and_turn_it_belongs_to() {
    let server = stub(vec![], no_other_calls).await;
    let run = run_koda(&server).await;

    let thread = run.lines[0]["params"]["thread"]["id"].as_str().unwrap();
    assert!(!thread.is_empty());
    let turn = run.one("turn/started")["params"]["turn"]["id"]
        .as_str()
        .unwrap();
    for line in &run.lines[1..] {
        assert_eq!(line["params"]["threadId"], thread, "{line}");
    }
    let first = run
        .methods()
        .iter()
        .position(|m| *m == "turn/started")
        .unwrap();
    let last = run.lines.len() - 2;
    for line in &run.lines[first + 1..last] {
        assert_eq!(line["params"]["turnId"], turn, "{line}");
    }
    assert_eq!(run.turn()["id"], turn);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_protocol_messages_reach_stdout() {
    let server = stub(vec![], no_other_calls).await;
    let run = run_koda(&server).await;
    let known = koda_client::protocol::ServerNotification::METHODS;
    for method in run.methods() {
        assert!(known.contains(&method), "{method}: {}", run.stdout);
    }
    // No deltas without --json-deltas.
    assert!(
        run.of("item/agentMessage/delta").is_empty(),
        "{}",
        run.stdout
    );
}

/// A turn that fails on an error the host sends no notice for (here a
/// rejected key) says why: on stderr in text mode, as Codex's `exec` prints
/// `ERROR:`, and in `--json`'s summary. Before, the text run exited 1 with
/// nothing said.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_says_why() {
    let rejected = || {
        ResponseTemplate::new(401)
            .set_body_json(json!({"error": {"message": "invalid api key", "type": "auth"}}))
    };
    let server = stub(vec![rejected(), rejected(), rejected()], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();

    // The text run: `command` adds --json, so this one is built here.
    let mut text_run = tokio::process::Command::new(koda_bin());
    text_run
        .args(["exec", "Fix the parser"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(120), text_run.output())
        .await
        .expect("koda hung")
        .expect("failed to run koda");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("401"), "the reason is missing: {stderr}");

    let run = finish(command(&server, tmp.path())).await;
    assert_eq!(run.summary()["turnStatus"], "failed");
    let error = run.summary()["error"].as_str().unwrap_or_default();
    assert!(error.contains("401"), "{error}");
}

// ── Tools ────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_call_says_how_it_ended() {
    let server = stub(
        vec![
            tool_call("ok", "Bash", json!({"command": "true"})),
            tool_call("exit", "Bash", json!({"command": "false"})),
            tool_call("bad", "Read", json!({"file_path": "missing.txt"})),
        ],
        no_other_calls,
    )
    .await;
    let run = run_koda(&server).await;

    let status = |id: &str| run.call(id)["item"]["status"].as_str().unwrap().to_string();
    assert_eq!(status("ok"), "completed", "{}", run.stdout);
    assert_eq!(status("exit"), "failed", "a non-zero exit: {}", run.stdout);
    assert_eq!(status("bad"), "failed", "a failed read: {}", run.stdout);
    assert_eq!(run.call("ok")["item"]["arguments"]["command"], "true");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_destructive_call_is_asked_about_resolved_and_declined() {
    let server = stub(
        vec![tool_call("rm", "Bash", json!({"command": "rm -rf build"}))],
        no_other_calls,
    )
    .await;
    let run = run_koda(&server).await;

    let request = run.one("item/toolCall/requestApproval");
    let params = &request["params"];
    assert_eq!(params["itemId"], "rm", "{request}");
    assert_eq!(params["effect"], "destructive", "{request}");
    assert!(params["detail"].as_str().unwrap().contains("rm -rf build"));
    let resolved = run.one("serverRequest/resolved");
    assert_eq!(resolved["params"]["requestId"], request["id"], "{resolved}");
    let at = |line: &Value| run.lines.iter().position(|l| l == line).unwrap();
    assert_eq!(at(resolved), at(request) + 1, "{}", run.stdout);

    let call = &run.call("rm")["item"];
    assert_eq!(call["status"], "declined", "{call}");
    assert!(
        call["output"]
            .as_str()
            .unwrap()
            .starts_with("[auto-rejected")
    );
    assert_eq!(call["detail"], params["detail"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sub_agent_items_name_the_call_that_started_them() {
    // Two sub-agents at once, so nothing but the sink can tell them apart.
    let script = vec![tool_calls(&[
        (
            "agent-1",
            "InvokeAgent",
            json!({"agent_name": "explore", "prompt": "find alpha"}),
        ),
        (
            "agent-2",
            "InvokeAgent",
            json!({"agent_name": "explore", "prompt": "find beta"}),
        ),
    ])];
    let server = stub(script, |request| {
        // First call of each child reads a file named for its task; the
        // second, with the result in its history, finishes.
        let prompt = request["messages"].to_string();
        let name = if prompt.contains("find alpha") {
            "alpha"
        } else {
            "beta"
        };
        if request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool")
        {
            return plain(json!({"role": "assistant", "content": "found"}));
        }
        plain(json!({"role": "assistant", "tool_calls": [{
            "id": format!("read-{name}"),
            "type": "function",
            "function": {
                "name": "Read",
                "arguments": json!({"file_path": format!("{name}.txt")}).to_string(),
            },
        }]}))
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("alpha.txt"), "a").unwrap();
    std::fs::write(tmp.path().join("beta.txt"), "b").unwrap();
    let run = finish(command(&server, tmp.path())).await;

    // Each sub-agent's turn is its own thread's, as a Codex child
    // thread's: its turn has the call's id, and the call names the thread.
    let child = |read: &str| {
        let done = run
            .sub_agents("item/completed")
            .into_iter()
            .find(|l| l["params"]["item"]["id"] == read)
            .unwrap_or_else(|| panic!("no {read} in a sub-agent's thread: {}", run.stdout));
        assert_eq!(done["params"]["item"]["status"], "completed");
        (
            done["params"]["threadId"].as_str().unwrap().to_string(),
            done["params"]["turnId"].as_str().unwrap().to_string(),
        )
    };
    let (alpha, alpha_turn) = child("read-alpha");
    let (beta, beta_turn) = child("read-beta");
    assert_ne!(alpha, beta);
    assert_eq!(
        (alpha_turn.as_str(), beta_turn.as_str()),
        ("agent-1", "agent-2")
    );
    assert_eq!(
        run.call("agent-1")["item"]["receiverThreadIds"],
        json!([alpha])
    );
    assert_eq!(
        run.call("agent-2")["item"]["receiverThreadIds"],
        json!([beta])
    );
    // Neither is a turn of the run's thread, nor its calls the thread's.
    assert_eq!(run.of("turn/started").len(), 1, "{}", run.stdout);
    assert_eq!(run.sub_agents("turn/completed").len(), 2, "{}", run.stdout);
    assert!(
        run.completed("toolCall")
            .iter()
            .all(|c| c["item"]["tool"] != "Read")
    );

    // Their tokens count toward the turn: 2 stream calls and 4 from children.
    let usage = &run.turn()["usage"];
    assert_eq!(usage["modelCalls"], 6, "{usage}");
    assert_eq!(usage["inputTokens"], 100 + 200 + 4 * 30, "{usage}");

    // The run summary agrees, and splits them out by agent.
    let summary = run.summary();
    assert_eq!(summary["usage"]["modelCalls"], 6, "{summary}");
    assert_eq!(summary["usage"]["inputTokens"], 420, "{summary}");
    assert_eq!(
        summary["usageByAgent"]["main"]["modelCalls"], 2,
        "{summary}"
    );
    assert_eq!(
        summary["usageByAgent"]["explore"]["modelCalls"], 4,
        "{summary}"
    );
    assert_eq!(summary["subAgentToolCalls"]["Read"], 2, "{summary}");
}

// ── Typed state ──────────────────────────────────────────────────────────

/// The `retry` of the one `error` that will retry.
fn retry(run: &Run) -> &Value {
    let errors = run.of("error");
    let retrying: Vec<_> = errors
        .iter()
        .filter(|e| e["params"]["willRetry"] == true)
        .collect();
    assert_eq!(retrying.len(), 1, "{}", run.stdout);
    &retrying[0]["params"]["retry"]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_is_an_error_that_will_retry() {
    let server = stub(
        vec![ResponseTemplate::new(429).set_body_string("slow down")],
        no_other_calls,
    )
    .await;
    let run = run_koda(&server).await;

    let retry = retry(&run);
    assert_eq!(retry["reason"], "rateLimit", "{retry}");
    assert_eq!(retry["attempt"], 1, "{retry}");
    assert_eq!(retry["maxAttempts"], 5, "{retry}");
    assert_eq!(retry["delayMs"], 1000, "{retry}");
    // Only the thread's start warned (the stub reports no context window).
    assert_eq!(run.of("warning").len(), 1, "{}", run.stdout);
    assert_eq!(run.methods()[1], "warning");
    assert_eq!(run.turn()["status"], "completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_error_waits_as_long_as_the_server_says() {
    let busy = ResponseTemplate::new(500)
        .insert_header("retry-after", "0")
        .set_body_string("boom");
    let server = stub(vec![busy], no_other_calls).await;
    let run = run_koda(&server).await;

    assert_eq!(run.output.status.code(), Some(0), "{}", run.stdout);
    let retry = retry(&run);
    assert_eq!(retry["reason"], "serverError", "{retry}");
    assert_eq!(retry["delayMs"], 0, "{retry}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_cut_off_partway_starts_over() {
    let chunk = json!({"choices": [{"delta": {"content": "half a re"}}]});
    let cut_off = ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(format!("data: {chunk}\n\n"));
    let server = stub(vec![cut_off], no_other_calls).await;
    let run = run_koda(&server).await;

    assert_eq!(run.output.status.code(), Some(0), "{}", run.stdout);
    let retry = retry(&run);
    assert_eq!(retry["reason"], "streamFailed", "{retry}");
    assert_eq!(retry["attempt"], 1, "{retry}");
    assert_eq!(retry["maxAttempts"], 5, "{retry}");
    let calls = server.received_requests().await;
    let chats = calls
        .iter()
        .filter(|r| r.url.path().ends_with("/completions"));
    assert_eq!(chats.count(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_reply_is_a_retry_and_its_tokens_count() {
    let empty = sse(&[
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        usage(50, 0),
    ]);
    let server = stub(
        vec![tool_call("a", "Bash", json!({"command": "true"})), empty],
        no_other_calls,
    )
    .await;
    let run = run_koda(&server).await;

    assert_eq!(retry(&run)["reason"], "emptyResponse");
    let usage = &run.turn()["usage"];
    assert_eq!(usage["modelCalls"], 3, "{usage}");
    assert_eq!(usage["inputTokens"], 100 + 50 + 200, "{usage}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_loop_guard_is_typed() {
    let same = || tool_call("same", "Bash", json!({"command": "true"}));
    let server = stub((0..10).map(|_| same()).collect(), no_other_calls).await;
    let run = run_koda(&server).await;

    let guards = run.of("turn/loopGuard");
    assert_eq!(guards.len(), 2, "{}", run.stdout);
    assert_eq!(guards[0]["params"]["action"], "feedback");
    assert_eq!(guards[1]["params"]["action"], "stop");
    assert!(
        guards[0]["params"]["detail"]
            .as_str()
            .unwrap()
            .contains("Bash")
    );
    assert!(!run.stdout.contains("Loop detected"), "{}", run.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_file_sets_the_loop_cap() {
    let server = stub(vec![tool_call("one", "List", json!({}))], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".koda/agents")).unwrap();
    let agent = json!({"name": "default", "system_prompt": "Test.", "max_iterations": 1});
    std::fs::write(
        tmp.path().join(".koda/agents/default.json"),
        agent.to_string(),
    )
    .unwrap();

    let run = finish(command(&server, tmp.path())).await;

    let request = run.one("turn/loopCap/requestDecision");
    assert_eq!(request["params"]["cap"], 1, "{}", run.stdout);
    let resolved = run.one("serverRequest/resolved");
    assert_eq!(resolved["params"]["requestId"], request["id"]);
}

/// Stub an agent that reads big files until a summary call arrives.
async fn filling_stub() -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let reads = Mutex::new(0usize);
    let summarized = Mutex::new(false);
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let request = body(request);
            if koda_test_utils::openai::is_summary_request(&request) {
                *summarized.lock().unwrap() = true;
                return koda_test_utils::openai::summary_reply(
                    &request,
                    "<summary>Read notes.</summary>",
                    70,
                    7,
                );
            }
            if *summarized.lock().unwrap() {
                return text("Done.");
            }
            let mut reads = reads.lock().unwrap();
            *reads += 1;
            tool_call(
                &format!("read-{reads}"),
                "Read",
                json!({"file_path": format!("notes_{}.txt", *reads % 40)}),
            )
        })
        .await;
    server
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_is_an_item_and_its_tokens_count() {
    let server = filling_stub().await;
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..40 {
        let line = format!("note {i}: nothing to see in this file\n");
        std::fs::write(tmp.path().join(format!("notes_{i}.txt")), line.repeat(400)).unwrap();
    }
    let mut command = command(&server, tmp.path());
    command.args(["--max-context-tokens", "12000"]);
    let run = finish(command).await;

    let started: Vec<&Value> = run
        .of("item/started")
        .into_iter()
        .map(|l| &l["params"]["item"])
        .filter(|i| i["type"] == "contextCompaction" && i["trigger"] == "threshold")
        .collect();
    assert!(!started.is_empty(), "{}", run.stdout);
    assert_eq!(started[0]["status"], "inProgress");
    assert!(
        started[0]["contextPercent"].as_u64().unwrap() >= 80,
        "{}",
        run.stdout
    );
    let done = run.completed("contextCompaction");
    let summarized = done
        .iter()
        .map(|p| &p["item"])
        .find(|i| i["status"] == "completed" && i["trigger"] == "threshold")
        .unwrap_or_else(|| panic!("no compaction finished: {}", run.stdout));
    assert!(
        summarized["messagesRemoved"].as_u64().unwrap() > 0,
        "{summarized}"
    );
    assert!(
        summarized["summaryTokens"].as_u64().unwrap() > 0,
        "{summarized}"
    );
    assert!(!run.stdout.contains("compacting before"), "{}", run.stdout);

    let usage = &run.turn()["usage"];
    let reads = run.completed("toolCall").len() as i64;
    assert_eq!(
        usage["modelCalls"],
        reads + 2,
        "reads, summary, reply: {usage}"
    );
    assert_eq!(usage["inputTokens"], reads * 100 + 70 + 200, "{usage}");
}

// ── Turn usage ───────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn turn_completed_adds_up_the_turn() {
    let server = stub(
        vec![tool_call("a", "Bash", json!({"command": "true"}))],
        no_other_calls,
    )
    .await;
    let run = run_koda(&server).await;

    let turn = run.turn();
    assert_eq!(turn["status"], "completed", "{turn}");
    assert_eq!(turn["usage"]["inputTokens"], 300, "{turn}");
    assert_eq!(turn["usage"]["outputTokens"], 30, "{turn}");
    assert_eq!(turn["usage"]["modelCalls"], 2, "{turn}");
    for field in [
        "cachedInputTokens",
        "cacheWriteInputTokens",
        "reasoningOutputTokens",
    ] {
        assert_eq!(turn["usage"][field], 0, "{turn}");
    }
    assert!(turn["durationMs"].is_u64(), "{turn}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_still_reports_what_it_used() {
    let server = stub(
        vec![
            tool_call("a", "Bash", json!({"command": "true"})),
            ResponseTemplate::new(400).set_body_string("boom"),
        ],
        no_other_calls,
    )
    .await;
    let run = run_koda(&server).await;
    assert_eq!(run.output.status.code(), Some(1), "{}", run.stdout);

    let turn = run.turn();
    assert_eq!(turn["status"], "failed", "{turn}");
    assert!(turn["error"]["message"].is_string(), "{turn}");
    assert_eq!(turn["usage"]["inputTokens"], 100, "{turn}");
    assert_eq!(turn["usage"]["modelCalls"], 1, "{turn}");
    assert_eq!(run.lines.last().unwrap()["method"], "exec/summary");
    assert_eq!(run.summary()["success"], false);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_turn_still_reports_what_it_used() {
    let server = stub(
        vec![
            tool_call("a", "Bash", json!({"command": "true"})),
            ResponseTemplate::new(200).set_delay(Duration::from_secs(120)),
        ],
        no_other_calls,
    )
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let mut command = command(&server, tmp.path());
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Signal once the second model call is in flight.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let requests = server.received_requests().await;
        let calls = requests
            .iter()
            .filter(|r| r.url.path().ends_with("/chat/completions"));
        if calls.count() >= 2 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no second call");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pid = child.id().unwrap().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-s", "INT", &pid])
        .status()
        .unwrap();
    assert!(sent.success());

    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .expect("koda ignored SIGINT")
        .unwrap();
    let run = read_run(output);

    let turn = run.turn();
    assert_eq!(turn["status"], "interrupted", "{turn}");
    assert_eq!(turn["usage"]["inputTokens"], 100, "{turn}");
    assert_eq!(turn["usage"]["modelCalls"], 1, "{turn}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_turn_reports_only_itself() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let first = finish(command(&server, tmp.path())).await;
    assert!(first.output.status.success(), "{}", first.stdout);
    let thread = first.lines[0]["params"]["thread"]["id"].as_str().unwrap();

    let mut again = command(&server, tmp.path());
    again.args(["-s", thread]);
    let second = finish(again).await;
    assert!(second.output.status.success(), "{}", second.stdout);

    assert_eq!(second.lines[0]["params"]["thread"]["id"], thread);
    let usage = &second.turn()["usage"];
    assert_eq!(usage["inputTokens"], 200, "this turn: {usage}");
    assert_eq!(usage["modelCalls"], 1, "this turn: {usage}");

    // The run summary covers the stored thread, by design.
    let totals = &second.summary()["usage"];
    assert_eq!(totals["inputTokens"], 400, "the thread: {totals}");
    assert_eq!(totals["modelCalls"], 2, "the thread: {totals}");
}

/// `--last` is the conversation, not the sub-agent it started, and either
/// goes on where it ran. The sub-agent's thread was taken for the last one
/// and stored no provider: its history went to the one in `config.toml`.
#[tokio::test(flavor = "multi_thread")]
async fn exec_resume_skips_a_sub_agent_and_keeps_its_provider() {
    let find = json!({"agent_name": "explore", "prompt": "find alpha"});
    let found = |_: &Value| plain(json!({"role": "assistant", "content": "found"}));
    let chosen = stub(vec![tool_call("agent-1", "InvokeAgent", find)], found).await;
    let saved = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("koda")).unwrap();
    std::fs::write(
        tmp.path().join("koda/config.toml"),
        format!(
            "[model_providers.lm-studio]\nbase_url = \"{}\"\n",
            saved.url()
        ),
    )
    .unwrap();
    let exec = |args: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .arg("exec")
            .args(args)
            .args(["Go on", "--json", "--project-root"])
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        finish(command)
    };
    let url = chosen.url();
    let run = exec(&["--provider", "vllm", "--base-url", &url, "--model", "stub"]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let started = run.sub_agents("turn/started");
    let sub_agent = started[0]["params"]["threadId"].as_str().unwrap();

    for (which, opened) in [("--last", run.thread().unwrap()), (sub_agent, sub_agent)] {
        let before = chat_bodies(&chosen).await.len();
        let resumed = exec(&["resume", which]).await;
        assert!(resumed.output.status.success(), "{}", resumed.stdout);
        assert_eq!(resumed.thread(), Some(opened), "resume {which}");
        assert_eq!(chat_bodies(&chosen).await.len(), before + 1, "{which}");
    }
    assert!(
        chat_bodies(&saved).await.is_empty(),
        "the saved one was asked"
    );
}

/// `--agent` runs at the address the agent's file names. The one saved for the
/// same provider got the prompt instead. The command line still wins, and a
/// saved `model_provider` still decides over the agent's.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_runs_at_its_own_address() {
    let hello = |_: &Value| plain(json!({"role": "assistant", "content": "hello"}));
    let own = stub(vec![], hello).await;
    let saved = stub(vec![], hello).await;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("koda");
    std::fs::create_dir_all(home.join("agents")).unwrap();
    let named = json!({
        "name": "named", "system_prompt": "Help.",
        "provider": "lm-studio", "base_url": own.url(), "model": "own-model",
    });
    std::fs::write(home.join("agents/named.json"), named.to_string()).unwrap();
    let address = |provider: &str| {
        let url = saved.url();
        format!("[model_providers.{provider}]\nbase_url = \"{url}\"\n")
    };
    let only_address = address("lm-studio");
    let same = format!("model_provider = \"lm-studio\"\nmodel = \"m\"\n{only_address}");
    let other = format!(
        "model_provider = \"vllm\"\nmodel = \"m\"\n{}",
        address("vllm")
    );
    let for_run = format!("model_providers.lm-studio.base_url={}", saved.url());
    let cases: [(&str, &[&str], &FakeLlmServer, &str); 8] = [
        (&only_address, &[], &own, "own-model"),
        (&same, &[], &own, "own-model"),
        (&only_address, &["--model", "m"], &own, "m"),
        (&same, &["-c", "model=x"], &own, "x"),
        (
            &only_address,
            &["--provider", "lm-studio"],
            &own,
            "own-model",
        ),
        (&only_address, &["-c", &for_run], &saved, "own-model"),
        (
            &only_address,
            &["--base-url", &saved.url()],
            &saved,
            "own-model",
        ),
        (&other, &[], &saved, "m"),
    ];
    for (config, args, reached, model) in cases {
        std::fs::write(home.join("config.toml"), config).unwrap();
        let before = [
            chat_bodies(&own).await.len(),
            chat_bodies(&saved).await.len(),
        ];
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .args(["exec", "Hi", "--json", "--agent", "named"])
            .args(args)
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let run = finish(command).await;
        assert!(run.output.status.success(), "{args:?}: {}", run.stdout);
        let after = [
            chat_bodies(&own).await.len(),
            chat_bodies(&saved).await.len(),
        ];
        let at_own = reached.url() == own.url();
        let expected = [usize::from(at_own), usize::from(!at_own)];
        let new = [after[0] - before[0], after[1] - before[1]];
        assert_eq!(new, expected, "{args:?}, with\n{config}");
        let bodies = chat_bodies(reached).await;
        let body: Value = serde_json::from_str(bodies.last().unwrap()).unwrap();
        assert_eq!(body["model"], model, "{args:?}, with\n{config}");
    }
}

/// `koda exec resume` picks a saved thread as `codex exec resume` does:
/// `--last` the most recent in this project, or an id's first characters.
#[tokio::test(flavor = "multi_thread")]
async fn exec_resume_takes_the_last_thread_or_an_id() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let thread_of = |run: &Run| {
        run.lines[0]["params"]["thread"]["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = finish(command(&server, tmp.path())).await;
    assert!(first.output.status.success(), "{}", first.stdout);
    let second = finish(command(&server, tmp.path())).await;
    assert!(second.output.status.success(), "{}", second.stdout);
    let (first, second) = (thread_of(&first), thread_of(&second));
    assert_ne!(first, second);

    let resume = |args: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .args(["exec", "resume"])
            .args(args)
            .args(["--json", "--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .kill_on_drop(true);
        command
    };
    let last = finish(resume(&["--last", "Carry on"])).await;
    assert!(last.output.status.success(), "{}", last.stdout);
    assert_eq!(thread_of(&last), second, "--last");

    let by_id = finish(resume(&[&first[..8], "Carry on"])).await;
    assert!(by_id.output.status.success(), "{}", by_id.stdout);
    assert_eq!(thread_of(&by_id), first, "by id");

    let neither = finish(resume(&["Carry on"])).await;
    assert!(
        !neither.output.status.success(),
        "a prompt alone names no thread"
    );
}

/// `koda exec fork` runs the prompt in a copy of the thread, as `codex
/// exec fork` does: by an id's first characters, with the history, the
/// original left as it was. Without a prompt it only forks and prints the
/// copy's id.
#[tokio::test(flavor = "multi_thread")]
async fn exec_fork_runs_the_prompt_in_a_copy_or_only_forks() {
    use koda_state::thread_store::ThreadStore;
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let thread_of = |run: &Run| {
        run.lines[0]["params"]["thread"]["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = finish(command(&server, tmp.path())).await;
    assert!(first.output.status.success(), "{}", first.stdout);
    let source = thread_of(&first);

    let fork = |args: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .args(["exec", "fork"])
            .args(args)
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .kill_on_drop(true);
        command
    };
    let run = finish(fork(&[&source[..8], "Carry on", "--json"])).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let copy = thread_of(&run);
    assert_ne!(copy, source);
    let requests = server.received_requests().await;
    let last = String::from_utf8_lossy(&requests.last().unwrap().body).to_string();
    assert!(last.contains("Fix the parser"), "history lost: {last}");
    assert!(last.contains("Carry on"), "{last}");
    let db = koda_state::db::Database::init(&tmp.path().join("koda"))
        .await
        .unwrap();
    let said = |messages: Vec<koda_state::thread_store::Message>| {
        messages
            .iter()
            .filter_map(|m| m.content.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(!said(db.load_all_messages(&source).await.unwrap()).contains("Carry on"));

    // No prompt: the fork only, its id on stdout, and no model call.
    let chats = || async {
        server
            .received_requests()
            .await
            .iter()
            .filter(|r| r.url.path().ends_with("/chat/completions"))
            .count()
    };
    let calls = chats().await;
    // Text output: the id alone, not JSON.
    let only = fork(&[&source]).output().await.unwrap();
    let stdout = String::from_utf8_lossy(&only.stdout);
    assert!(
        only.status.success(),
        "{}",
        String::from_utf8_lossy(&only.stderr)
    );
    let only_id = stdout.trim().to_string();
    assert_eq!(only_id.len(), 36, "{stdout:?}");
    assert_ne!(only_id, source);
    assert_eq!(chats().await, calls, "the fork alone called the model");
    assert!(said(db.load_all_messages(&only_id).await.unwrap()).contains("Fix the parser"));

    // Images and -o go with a prompt.
    let refused = fork(&[&source, "-o", "last.txt"]).output().await.unwrap();
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("only with a prompt"), "{stderr}");
}

/// `koda exec fork <id> --worktree` runs the copy in a new worktree of the
/// repository the thread worked in, wherever the command runs, as `codex
/// exec fork --worktree` takes the thread's saved cwd.
#[tokio::test(flavor = "multi_thread")]
async fn exec_fork_worktree_runs_the_copy_in_a_checkout_of_the_threads_repository() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("proj");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "first"]);
    let config = tmp.path().join("config");
    let mut first = command(&server, &repo);
    first.env("XDG_CONFIG_HOME", &config);
    let first = finish(first).await;
    assert!(first.output.status.success(), "{}", first.stdout);
    let source = first.lines[0]["params"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // From another folder, without --project-root; two side by side, as
    // the docs suggest for two attempts.
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let fork = |prompt: &str| {
        let mut fork = tokio::process::Command::new(koda_bin());
        fork.args(["exec", "fork", &source, prompt, "--worktree", "--json"])
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .current_dir(&elsewhere)
            .env("XDG_CONFIG_HOME", &config)
            .kill_on_drop(true);
        fork
    };
    let (run, other) = tokio::join!(finish(fork("Go on")), finish(fork("Or this")));
    // `koda exec` runs without the shared server: none was started.
    assert!(!config.join("koda/serve/koda.sock").exists());
    assert!(
        other.output.status.success(),
        "{}",
        String::from_utf8_lossy(&other.output.stderr)
    );
    let buckets = std::fs::read_dir(config.join("koda/worktrees"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(buckets, 2, "one checkout each");
    let stderr = String::from_utf8_lossy(&run.output.stderr);
    assert!(run.output.status.success(), "{stderr}");
    assert!(stderr.contains("The worktree stays at"), "{stderr}");
    let started = run.of("thread/started")[0];
    let copy = started["params"]["thread"]["id"].as_str().unwrap();
    assert_ne!(copy, source);
    // This run's checkout is the one its thread started in.
    let checkout = std::path::PathBuf::from(started["params"]["thread"]["cwd"].as_str().unwrap());
    assert!(
        checkout.starts_with(config.join("koda/worktrees").canonicalize().unwrap()),
        "{}",
        checkout.display()
    );
    assert_eq!(checkout.file_name().unwrap(), "proj");
    assert_eq!(
        std::fs::read_to_string(checkout.join("README.md")).unwrap(),
        "hi\n"
    );
    assert_eq!(
        koda_git::worktree::owner(&checkout).unwrap().as_deref(),
        Some(copy)
    );

    // Stopped once the copy is stored and before it has opened: it keeps its
    // folder, without which it couldn't be resumed.
    use koda_state::thread_store::ThreadStore as _;
    let slow = FakeLlmServer::spawn().await;
    slow.mount_fn("GET", ".*", |_| {
        ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(120))
    })
    .await;
    let mut third = tokio::process::Command::new(koda_bin());
    third
        .args(["exec", "fork", &source, "Go on", "--worktree", "--json"])
        .args(["--provider", "lmstudio", "--model", "other"])
        .args(["--base-url", &slow.url()])
        .current_dir(&elsewhere)
        .env("XDG_CONFIG_HOME", &config)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let third = third.spawn().unwrap();
    let db = koda_state::db::Database::init(&config.join("koda"))
        .await
        .unwrap();
    let all = config.join("koda/worktrees").canonicalize().unwrap();
    let stored = loop {
        let stored = db.threads_in_folder(&all.to_string_lossy()).await.unwrap();
        if stored.len() == 3 {
            break stored;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    // SAFETY: sending a signal to koda.
    unsafe { libc::kill(third.id().unwrap() as i32, libc::SIGTERM) };
    let stopped = third.wait_with_output().await.unwrap();
    let stderr = String::from_utf8_lossy(&stopped.stderr);
    assert_eq!(stopped.status.code(), Some(143), "{stderr}");
    assert!(stderr.contains("The worktree stays at"), "{stderr}");
    for thread in stored {
        assert!(std::path::Path::new(&thread.project_root.unwrap()).exists());
    }
}

// ── turn_token_budget ────────────────────────────────────────────────────

/// A streamed reply that calls one tool, reporting `prompt` input tokens.
fn costly_tool_call(id: &str, name: &str, args: Value, prompt: u32) -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": args.to_string()},
        }]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        usage(prompt, 10),
    ])
}

/// `koda exec` with `-c turn_token_budget=20000`.
fn budgeted(server: &FakeLlmServer, root: &Path) -> tokio::process::Command {
    let mut command = command(server, root);
    command.args(["-c", "turn_token_budget=20000"]);
    command
}

/// The chat calls the server got, streamed or not.
async fn chat_bodies(server: &FakeLlmServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| String::from_utf8_lossy(&r.body).to_string())
        .collect()
}

/// At 90% of `turn_token_budget` the model is told to wrap up, as Codex
/// tells a goal at its budget; once the budget is spent the turn makes no
/// further call, as Claude Code's `--max-budget-usd` stops a run. The call
/// that spent it completes, and its tool runs. The turn fails with a code
/// a client can read, and `koda exec` exits 1.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_wraps_up_near_its_token_budget_and_stops_at_it() {
    let script = vec![
        costly_tool_call("read-1", "Read", json!({"file_path": "a.txt"}), 18_000),
        costly_tool_call("read-2", "Read", json!({"file_path": "a.txt"}), 3_000),
    ];
    let server = stub(script, no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("a.txt"), "a").unwrap();
    let run = finish(budgeted(&server, tmp.path())).await;

    let calls = chat_bodies(&server).await;
    assert_eq!(calls.len(), 2, "no call after the budget: {}", run.stdout);
    assert!(!calls[0].contains("Wrap up now"), "{}", calls[0]);
    assert!(
        calls[1].contains("Wrap up now"),
        "told at 90%: {}",
        calls[1]
    );
    // The call that spent the budget still had its tool run.
    assert_eq!(run.call("read-2")["item"]["status"], "completed");

    let turn = run.turn();
    assert_eq!(turn["status"], "failed", "{turn}");
    assert_eq!(turn["error"]["code"], "tokenBudgetSpent", "{turn}");
    let message = turn["error"]["message"].as_str().unwrap();
    assert!(message.contains("of 20000 tokens"), "{message}");
    // Said once: the failed turn's line, no warning before it.
    assert!(
        !run.of("warning")
            .iter()
            .any(|w| w["params"]["message"].to_string().contains("budget")),
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["success"], false);
    assert_eq!(run.output.status.code(), Some(1));
}

/// Once the budget is spent no sub-agent starts, as Claude Code refuses
/// one at `--max-budget-usd`.
#[tokio::test(flavor = "multi_thread")]
async fn no_sub_agent_starts_once_the_budget_is_spent() {
    let script = vec![costly_tool_call(
        "agent-1",
        "InvokeAgent",
        json!({"agent_name": "explore", "prompt": "find alpha"}),
        25_000,
    )];
    let server = stub(script, no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let run = finish(budgeted(&server, tmp.path())).await;

    let output = run.call("agent-1")["item"].to_string();
    assert!(output.contains("Budget limit reached"), "{output}");
    assert_eq!(
        chat_bodies(&server).await.len(),
        1,
        "the child never called"
    );
    assert_eq!(run.turn()["error"]["code"], "tokenBudgetSpent");
}

/// A running sub-agent stops at its next call once the turn's budget is
/// spent, and returns what it has.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_sub_agent_stops_when_the_budget_is_spent() {
    let script = vec![tool_call(
        "agent-1",
        "InvokeAgent",
        json!({"agent_name": "explore", "prompt": "find alpha"}),
    )];
    // The child's first call spends the budget on its own.
    let server = stub(script, |_| {
        koda_test_utils::openai::sse_message(
            &json!({"role": "assistant", "content": "looking", "tool_calls": [{
                "id": "read-alpha",
                "type": "function",
                "function": {"name": "Read", "arguments": json!({"file_path": "alpha.txt"}).to_string()},
            }]}),
            25_000,
            3,
        )
    })
    .await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("alpha.txt"), "a").unwrap();
    let run = finish(budgeted(&server, tmp.path())).await;

    // One parent call and one child call: neither called again.
    assert_eq!(chat_bodies(&server).await.len(), 2, "{}", run.stdout);
    let output = run.call("agent-1")["item"].to_string();
    // The main loop's words: a sub-agent runs it.
    assert!(
        output.contains("token budget spent") && output.contains("turn_token_budget"),
        "{output}"
    );
    assert_eq!(run.turn()["error"]["code"], "tokenBudgetSpent");
}

/// A budget under the Claude API's smallest task budget stops the run
/// before it starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_token_budget_under_twenty_thousand_is_refused() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let mut command = command(&server, tmp.path());
    command.args(["-c", "turn_token_budget=1000"]);
    let output = command.output().await.unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("at least 20000"), "{stderr}");
    assert!(chat_bodies(&server).await.is_empty());
}

/// `koda exec -i` sends the image with the prompt, as `codex exec -i` does.
#[tokio::test(flavor = "multi_thread")]
async fn exec_image_goes_with_the_prompt() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    // A 1x1 PNG.
    let png = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let image = tmp.path().join("red.png");
    std::fs::write(&image, png).unwrap();
    let mut command = command(&server, tmp.path());
    command
        .arg("-i")
        .arg(&image)
        .args(["-c", r#"model_input_modalities=["text","image"]"#]);
    let run = finish(command).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let requests = server.received_requests().await;
    let sent = requests
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).to_string());
    assert!(
        sent.clone().any(|b| b.contains("data:image/png;base64,")),
        "no image in the requests"
    );

    // A path that isn't an image stops the run before it starts.
    let mut command = self::command(&server, tmp.path());
    command.args(["-i", "notes.txt"]);
    let refused = finish(command).await;
    assert!(!refused.output.status.success());
    let stderr = String::from_utf8_lossy(&refused.output.stderr);
    assert!(stderr.contains("--image notes.txt"), "{stderr}");
}

/// `koda exec -s` keeps the thread's own provider, endpoint and model
/// unless flags name others, as `codex exec resume` does.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_keeps_its_model_unless_flags_say_otherwise() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    // `koda exec`, with these flags.
    let exec = |flags: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .args(["exec", "Go on", "--json"])
            .args(flags)
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .kill_on_drop(true);
        command
    };
    let url = server.url();
    let first = finish(exec(&[
        "--provider",
        "lmstudio",
        "--base-url",
        &url,
        "--model",
        "first-model",
    ]))
    .await;
    assert!(first.output.status.success(), "{}", first.stdout);
    let thread = first.lines[0]["params"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // No provider, endpoint or model flags: the thread's own come back.
    let resumed = finish(exec(&["-s", &thread])).await;
    assert!(resumed.output.status.success(), "{}", resumed.stdout);
    assert_eq!(resumed.lines[0]["params"]["thread"]["model"], "first-model");

    let flagged = finish(exec(&[
        "--provider",
        "lmstudio",
        "--base-url",
        &url,
        "--model",
        "flag-model",
        "-s",
        &thread,
    ]))
    .await;
    assert!(flagged.output.status.success(), "{}", flagged.stdout);
    assert_eq!(flagged.lines[0]["params"]["thread"]["model"], "flag-model");

    let models: Vec<String> = server
        .received_requests()
        .await
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| body(r)["model"].as_str().unwrap_or_default().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    assert_eq!(models, ["first-model", "first-model", "flag-model"]);
}

/// `koda exec` without flags runs on config.toml's choice, as `codex exec`
/// uses `config.toml`; `--model` alone keeps the saved provider, and the
/// provider's endpoint comes from `[model_providers.lm-studio]`.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_flags_uses_the_saved_choice() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("koda")).unwrap();
    std::fs::write(
        tmp.path().join("koda/config.toml"),
        format!(
            "model_provider = \"lm-studio\"\nmodel = \"saved-model\"\n\n\
             [model_providers.lm-studio]\nbase_url = \"{}\"\n",
            server.url()
        ),
    )
    .unwrap();
    let exec = |flags: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .args(["exec", "Go on", "--json"])
            .args(flags)
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .kill_on_drop(true);
        command
    };

    let plain = finish(exec(&[])).await;
    assert!(plain.output.status.success(), "{}", plain.stdout);
    assert_eq!(plain.lines[0]["params"]["thread"]["model"], "saved-model");

    let flagged = finish(exec(&["--model", "flag-model"])).await;
    assert!(flagged.output.status.success(), "{}", flagged.stdout);
    assert_eq!(flagged.lines[0]["params"]["thread"]["model"], "flag-model");

    let models: Vec<String> = server
        .received_requests()
        .await
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions"))
        .map(|r| body(r)["model"].as_str().unwrap_or_default().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    assert_eq!(models, ["saved-model", "flag-model"]);
}

/// `-c key=value` sits over config.toml for one run, as Codex's does: it
/// beats the file, and `--model` beats it.
#[tokio::test(flavor = "multi_thread")]
async fn a_config_override_beats_the_file_and_a_flag_beats_it() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("koda")).unwrap();
    std::fs::write(
        tmp.path().join("koda/config.toml"),
        format!(
            "model_provider = \"lm-studio\"\nmodel = \"file-model\"\n\n\
             [model_providers.lm-studio]\nbase_url = \"{}\"\n",
            server.url()
        ),
    )
    .unwrap();
    let exec = |flags: &[&str]| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .args(["exec", "Go on", "--json"])
            .args(flags)
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .kill_on_drop(true);
        command
    };

    let overridden = finish(exec(&["-c", "model=c-model"])).await;
    assert!(overridden.output.status.success(), "{}", overridden.stdout);
    assert_eq!(overridden.lines[0]["params"]["thread"]["model"], "c-model");

    let flagged = finish(exec(&["-c", "model=c-model", "--model", "flag-model"])).await;
    assert!(flagged.output.status.success(), "{}", flagged.stdout);
    assert_eq!(flagged.lines[0]["params"]["thread"]["model"], "flag-model");

    // Nothing from -c reached the file.
    let file = std::fs::read_to_string(tmp.path().join("koda/config.toml")).unwrap();
    assert!(!file.contains("c-model"), "{file}");
}

/// A `-c` value Koda can't use, an unknown key or a provider under a name
/// that isn't its id, stops the run before it writes or starts anything:
/// no worktree is left, no model server is started, and a first run is
/// still one. The config folder is the first thing a run makes.
#[tokio::test(flavor = "multi_thread")]
async fn a_config_value_koda_cant_use_stops_the_run_before_anything_starts() {
    // For a run that isn't stopped, so it never reaches a real model.
    let server = stub(vec![], no_other_calls).await;
    for (value, says) in [
        ("modle=x", "unknown configuration field `modle`"),
        (
            "model_providers.lmstudio.request_max_retries=0",
            "did you mean \"lm-studio\"?",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mut refused = command(&server, tmp.path());
        refused.args(["-c", value]);
        let run = finish(refused).await;
        assert!(!run.output.status.success(), "{value}");
        let stderr = String::from_utf8_lossy(&run.output.stderr);
        assert_eq!(stderr.matches(says).count(), 1, "{value}: {stderr}");
        assert!(!tmp.path().join("koda").exists(), "{value} started a run");
    }
}

/// A new thread starts in the config file's `mode`, and `-c mode=` beats
/// it, as `--mode` does.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_starts_in_the_files_mode() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("koda")).unwrap();
    std::fs::write(tmp.path().join("koda/config.toml"), "mode = \"plan\"\n").unwrap();

    let plain = command(&server, tmp.path());
    let run = finish(plain).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.lines[0]["params"]["thread"]["mode"], "plan");

    let mut flagged = command(&server, tmp.path());
    flagged.args(["-c", "mode=auto"]);
    let run = finish(flagged).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.lines[0]["params"]["thread"]["mode"], "auto");
}

/// A setting variable Koda no longer reads changes nothing (CF-3b).
#[tokio::test(flavor = "multi_thread")]
async fn a_retired_variable_is_ignored() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let mut run = command(&server, tmp.path());
    run.env("KODA_MODEL", "from-env").env("KODA_MODE", "plan");
    let run = finish(run).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let thread = &run.lines[0]["params"]["thread"];
    assert_eq!(thread["model"], "stub");
    assert_eq!(thread["mode"], "auto");
}

// ── --worktree ───────────────────────────────────────────────────────────

/// `koda exec --worktree` runs in a new managed worktree, as Codex's flag
/// does: a detached checkout of the project's HEAD under Koda's config
/// folder, outside the repository, recorded with the thread that ran in
/// it, and kept afterwards.
#[tokio::test]
async fn worktree_runs_the_thread_in_a_new_checkout_outside_the_repository() {
    let server = stub(vec![text("Done.")], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("proj");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "first"]);
    let config = tmp.path().join("config");

    let mut command = command(&server, &repo);
    command.env("XDG_CONFIG_HOME", &config).arg("--worktree");
    let run = finish(command).await;
    let stderr = String::from_utf8_lossy(&run.output.stderr);
    assert!(run.output.status.success(), "{stderr}");
    assert!(stderr.contains("Working in a new worktree"), "{stderr}");
    assert!(stderr.contains("The worktree stays at"), "{stderr}");

    // One checkout, under <config>/koda/worktrees/<bucket>/proj.
    let root = config.join("koda/worktrees");
    let buckets: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .collect();
    assert_eq!(buckets.len(), 1, "{buckets:?}");
    let checkout = buckets[0].path().join("proj");
    assert_eq!(
        std::fs::read_to_string(checkout.join("README.md")).unwrap(),
        "hi\n"
    );
    // The thread that ran there is recorded with it.
    let started = run
        .lines
        .iter()
        .find(|line| line["method"] == "thread/started")
        .expect("no thread/started");
    let id = started["params"]["thread"]["id"].as_str().unwrap();
    assert_eq!(
        koda_git::worktree::owner(&checkout).unwrap().as_deref(),
        Some(id)
    );
    assert_eq!(
        started["params"]["thread"]["cwd"]
            .as_str()
            .map(std::path::Path::new),
        Some(checkout.canonicalize().unwrap().as_path())
    );
}

/// A run that is refused leaves no worktree behind, on disk or in the
/// repository's list.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_run_takes_its_worktree_away_again() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("proj");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let ran = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let config = tmp.path().join("config");
    for wrong in [&["--agent", "nope"][..], &["--provider", "nope"]] {
        let run = tokio::process::Command::new(koda_bin())
            .args(["exec", "--worktree", "hello"])
            .args(["--base-url", &server.url()])
            .args(wrong)
            .current_dir(&repo)
            .env("XDG_CONFIG_HOME", &config)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(!run.status.success(), "{stderr}");
        assert!(stderr.contains("nope"), "{stderr}");
        assert!(!stderr.contains("The worktree stays"), "{stderr}");
        assert_eq!(git(&["worktree", "list"]).lines().count(), 1, "{stderr}");
        let left = std::fs::read_dir(config.join("koda/worktrees"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .count();
        assert_eq!(left, 0, "{stderr}");
    }
}

/// A goal is only its text: an image or a schema given with one is refused
/// before a thread opens.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_refuses_what_it_cant_take() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let image = tmp.path().join("a.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
    let schema = tmp.path().join("schema.json");
    std::fs::write(&schema, r#"{"type": "object"}"#).unwrap();
    for (flag, file, says) in [
        ("--image", &image, "takes no image"),
        ("--output-schema", &schema, "--output-schema"),
    ] {
        let run = tokio::process::Command::new(koda_bin())
            .args(["exec", "/goal describe the image", "--json"])
            .arg(flag)
            .arg(file)
            .args(["--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .current_dir(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(!run.status.success(), "{stderr}");
        assert!(stderr.contains(says), "{stderr}");
        assert!(run.stdout.is_empty(), "a thread opened");
    }
}

#[tokio::test]
async fn worktree_refuses_to_resume() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let output = tokio::process::Command::new(koda_bin())
        .args(["exec", "resume", "--last", "--worktree", "hi"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("can't resume a thread"), "{stderr}");
    assert!(stderr.contains("koda fork <id> --worktree"), "{stderr}");
}

/// `koda fork --worktree` needs the thread named, as `codex fork
/// --worktree` refuses `--last` and the picker.
#[tokio::test]
async fn fork_worktree_needs_a_thread_id() {
    let server = stub(vec![], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        vec!["fork", "--last", "--worktree"],
        vec!["fork", "--worktree"],
    ] {
        let output = tokio::process::Command::new(koda_bin())
            .args(&args)
            .args(["--base-url", &server.url()])
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .output()
            .await
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("needs a thread id"), "{args:?}: {stderr}");
    }
}

// ── Background work ──────────────────────────────────────────────────────

/// The model's streaming calls, in order.
async fn chat_calls(server: &FakeLlmServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .iter()
        .filter(|r| r.url.path().ends_with("/chat/completions") && body(r)["stream"] == json!(true))
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect()
}

/// The run stays open while the model's background command runs, as
/// `claude -p` does: the exit starts a turn that tells the model, and that
/// turn's reply ends the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_its_background_command() {
    let tmp = tempfile::tempdir().unwrap();
    // The command runs until the model has been asked for its second
    // reply, the first turn's last: a command that exits before that call
    // is told to the turn that started it, and no second turn follows.
    let go = tmp.path().join("go");
    let script = Mutex::new(VecDeque::from(vec![
        tool_call(
            "a",
            "Bash",
            json!({"command": "until [ -e go ]; do sleep 0.05; done; echo built", "background": true}),
        ),
        text("Started the build."),
        text("The build finished."),
    ]));
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            if body(request)["stream"] != json!(true) {
                return ResponseTemplate::new(500);
            }
            let mut script = script.lock().unwrap();
            if script.len() == 2 {
                std::fs::write(&go, "").unwrap();
            }
            script.pop_front().unwrap_or_else(|| text("Done."))
        })
        .await;
    let run = finish(command(&server, tmp.path())).await;
    assert!(run.output.status.success(), "{}", run.stdout);

    assert_eq!(run.of("turn/completed").len(), 2, "{}", run.stdout);
    assert_eq!(
        run.of("thread/backgroundTerminals/exited").len(),
        1,
        "{}",
        run.stdout
    );
    let replies = run.completed("agentMessage");
    assert_eq!(
        replies.last().unwrap()["item"]["text"],
        "The build finished.",
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["turnStatus"], "completed");

    let calls = chat_calls(&server).await;
    assert_eq!(calls.len(), 3, "{calls:?}");
    // `claude -p`'s default for a text prompt.
    assert!(calls[1].contains("Time limit: 10m"), "{}", calls[1]);
    assert!(
        calls[2].contains("<background_command_exited"),
        "{}",
        calls[2]
    );
    assert!(calls[2].contains("built"), "{}", calls[2]);
}

/// A background command can exit while a process it started in a group of
/// its own still holds its output open. The run still gets the turn that
/// tells the model: the thread kept looking in until the exit could be told.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_a_background_command_whose_output_outlives_it() {
    let tmp = tempfile::tempdir().unwrap();
    let go = tmp.path().join("go");
    let script = Mutex::new(VecDeque::from(vec![
        tool_call(
            "a",
            "Bash",
            json!({
                // bash, whose `set -m` gives the job its own group without a
                // terminal; dash's turns job control off. On Linux the
                // sandbox counts the command running until the job ends too,
                // so this shows the window on macOS; the registry's own test
                // covers both.
                "command": "until [ -e go ]; do sleep 0.05; done; sleep 0.3; bash -c 'set -m; sleep 2 & echo built'",
                "background": true,
            }),
        ),
        text("Started the build."),
        text("The build finished."),
    ]));
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            if body(request)["stream"] != json!(true) {
                return ResponseTemplate::new(500);
            }
            let mut script = script.lock().unwrap();
            if script.len() == 2 {
                std::fs::write(&go, "").unwrap();
            }
            script.pop_front().unwrap_or_else(|| text("Done."))
        })
        .await;
    let run = finish(command(&server, tmp.path())).await;
    assert!(run.output.status.success(), "{}", run.stdout);

    assert_eq!(run.of("turn/completed").len(), 2, "{}", run.stdout);
    let replies = run.completed("agentMessage");
    assert_eq!(
        replies.last().unwrap()["item"]["text"],
        "The build finished.",
        "{}",
        run.stdout
    );
    let calls = chat_calls(&server).await;
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(
        calls[2].contains("<background_command_exited"),
        "{}",
        calls[2]
    );
    assert!(calls[2].contains("built"), "{}", calls[2]);
}

/// Nobody attends a run, so its background commands have a time limit, as
/// in `claude -p`: the model's `timeout` sets it, and when it runs out Koda
/// stops the command and tells the model, which ends the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_command_stops_at_its_time_limit() {
    let server = stub(
        vec![
            tool_call(
                "a",
                "Bash",
                // 5 s, not 1: a limit that runs out before the first turn's
                // second call is told to that turn, and no second turn follows.
                json!({"command": "sleep 60", "background": true, "timeout": 5}),
            ),
            text("Started it."),
            text("It ran out of time."),
        ],
        no_other_calls,
    )
    .await;
    let started = std::time::Instant::now();
    let run = run_koda(&server).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "waited past the limit"
    );
    assert_eq!(run.of("turn/completed").len(), 2, "{}", run.stdout);

    let calls = chat_calls(&server).await;
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert!(calls[1].contains("Time limit: 5s"), "{}", calls[1]);
    assert!(
        calls[2].contains("stopped after reaching its background time limit of 5s"),
        "{}",
        calls[2]
    );
}

/// A command the model stops itself ends the wait without another turn:
/// nobody is waiting for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_command_the_model_stops_needs_no_turn() {
    let server = FakeLlmServer::spawn().await;
    let script = Mutex::new(VecDeque::from(vec![tool_call(
        "a",
        "Bash",
        json!({"command": "sleep 60", "background": true}),
    )]));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request| {
            let request = body(request);
            if let Some(next) = script.lock().unwrap().pop_front() {
                return next;
            }
            // Stop the PID the start reported, then finish.
            let sent = request["messages"].to_string();
            match sent.split("PID:").nth(1) {
                Some(rest) if !sent.contains("kill-1") => {
                    let pid: String = rest
                        .chars()
                        .skip_while(|c| !c.is_ascii_digit())
                        .take_while(char::is_ascii_digit)
                        .collect();
                    tool_call("kill-1", "Bash", json!({"command": format!("kill {pid}")}))
                }
                _ => text("Stopped it."),
            }
        })
        .await;
    let started = std::time::Instant::now();
    let run = run_koda(&server).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert!(started.elapsed() < Duration::from_secs(30), "kept waiting");
    assert_eq!(run.of("turn/completed").len(), 1, "{}", run.stdout);
    assert!(run.of("thread/backgroundTerminals/exited").is_empty());
}

/// `$name` in an exec prompt loads the skill, as in the TUI: the host reads
/// the mention from the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_skill_named_in_the_prompt_reaches_the_model() {
    let server = stub(vec![text("Checked.")], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let skill = tmp.path().join(".koda/skills/checklist");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: checklist\ndescription: d\n---\nRun every test first.\n",
    )
    .unwrap();
    let mut command = tokio::process::Command::new(koda_bin());
    command
        .args(["exec", "Release it with $checklist", "--json"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .kill_on_drop(true);
    let run = finish(command).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let calls = chat_calls(&server).await;
    assert!(calls[0].contains("<name>checklist</name>"), "{}", calls[0]);
    assert!(calls[0].contains("Run every test first."), "{}", calls[0]);
}

// ── Goals ────────────────────────────────────────────────────────────────

/// `koda exec` run with `prompt`, against `server`, in a fresh project.
async fn run_prompt(server: &FakeLlmServer, prompt: &str, extra: &[&str]) -> Run {
    let tmp = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new(koda_bin());
    command
        .args(["exec", prompt, "--json"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .args(extra)
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .kill_on_drop(true);
    finish(command).await
}

/// The goal statuses the run reported, in order.
fn goal_statuses(run: &Run) -> Vec<String> {
    run.of("thread/goal/updated")
        .iter()
        .map(|l| l["params"]["goal"]["status"].as_str().unwrap().to_string())
        .collect()
}

/// `/goal <objective>` sets the goal, and the run follows its turns until
/// the model marks it complete, as `claude -p "/goal …"` runs the loop to
/// completion.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_runs_until_the_model_completes_it() {
    let server = stub(
        vec![
            text("Working on it."),
            tool_call("done", "UpdateGoal", json!({"status": "complete"})),
            text("All done."),
        ],
        no_other_calls,
    )
    .await;
    let run = run_prompt(&server, "/goal Keep the docs current", &[]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.of("turn/completed").len(), 2, "{}", run.stdout);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("complete")
    );
    let replies = run.completed("agentMessage");
    assert_eq!(replies.last().unwrap()["item"]["text"], "All done.");
    let calls = chat_calls(&server).await;
    assert!(calls[0].contains("Keep the docs current"), "{}", calls[0]);
}

/// A goal Koda blocks, after three of its turns whose commands all failed,
/// ends the run with no further turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_goal_ends_the_run() {
    let failed = || tool_call("f", "Bash", json!({"command": "false"}));
    let server = stub(
        vec![
            failed(),
            text("Tried."),
            failed(),
            text("Tried again."),
            failed(),
            text("Still failing."),
        ],
        no_other_calls,
    )
    .await;
    let run = run_prompt(&server, "/goal Keep the docs current", &[]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.of("turn/completed").len(), 3, "{}", run.stdout);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("blocked")
    );
    assert_eq!(chat_calls(&server).await.len(), 6, "no fourth turn");
}

/// A goal turn `turn_token_budget` stops leaves the goal active, and the
/// run follows it into the next turn, as the TUI does: the turn budget caps
/// each turn, `max_goal_token_budget` the goal. Hermes goes on after a turn
/// its iteration cap stopped, and Codex after a turn aborted for budget.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_goes_on_after_a_turn_its_token_budget_stopped() {
    let server = stub(
        vec![
            costly_tool_call("look", "Bash", json!({"command": "true"}), 21_000),
            tool_call("done", "UpdateGoal", json!({"status": "complete"})),
            text("All done."),
        ],
        no_other_calls,
    )
    .await;
    let run = run_prompt(
        &server,
        "/goal Keep the docs current",
        &["-c", "turn_token_budget=20000"],
    )
    .await;
    let turns: Vec<&Value> = run
        .of("turn/completed")
        .iter()
        .map(|l| &l["params"]["turn"])
        .collect();
    assert_eq!(turns.len(), 2, "{}", run.stdout);
    assert_eq!(turns[0]["status"], "failed", "{}", turns[0]);
    assert_eq!(
        turns[0]["error"]["code"], "tokenBudgetSpent",
        "{}",
        turns[0]
    );
    assert_eq!(turns[1]["status"], "completed", "{}", turns[1]);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("complete")
    );
    assert_eq!(run.summary()["success"], true, "{}", run.stdout);
    assert!(run.output.status.success(), "{}", run.stdout);
}

/// A goal turn that fails blocks the goal, and the run ends with that turn
/// and exits 1: following the host doesn't keep a failing goal going.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_goal_turn_ends_the_run() {
    let rejected = || {
        ResponseTemplate::new(401)
            .set_body_json(json!({"error": {"message": "invalid api key", "type": "auth"}}))
    };
    let server = stub(vec![rejected(), rejected()], no_other_calls).await;
    let run = run_prompt(&server, "/goal Keep the docs current", &[]).await;
    assert_eq!(run.turn()["status"], "failed", "{}", run.stdout);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("blocked"),
        "{}",
        run.stdout
    );
    assert_eq!(run.summary()["turnStatus"], "failed");
    assert_eq!(run.output.status.code(), Some(1), "{}", run.stdout);
    assert_eq!(chat_calls(&server).await.len(), 1, "no second turn");
}

/// What is piped in beside `/goal …` is part of the goal, which may be 4,000
/// characters. A longer one is refused before the thread opens: setting a
/// goal clears the one the thread has, which was then gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_piped_goal_that_is_too_long_leaves_the_threads_goal() {
    let rejected = || {
        ResponseTemplate::new(401)
            .set_body_json(json!({"error": {"message": "invalid api key", "type": "auth"}}))
    };
    let server = stub(vec![rejected(), rejected()], no_other_calls).await;
    let tmp = tempfile::tempdir().unwrap();
    let koda = |args: &[&str], stdin: Stdio| {
        let mut command = tokio::process::Command::new(koda_bin());
        command
            .arg("exec")
            .args(args)
            .args(["--json", "--provider", "lmstudio", "--model", "stub"])
            .args(["--base-url", &server.url()])
            .arg("--project-root")
            .arg(tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .stdin(stdin)
            .kill_on_drop(true);
        finish(command)
    };
    let first = koda(&["/goal Keep the docs current"], Stdio::null()).await;
    let thread = first.summary()["threadId"].as_str().unwrap().to_string();

    let log = tmp.path().join("build.log");
    std::fs::write(&log, "x".repeat(4_000)).unwrap();
    let piped = std::fs::File::open(&log).unwrap();
    let second = koda(&["resume", &thread, "/goal Fix this"], piped.into()).await;

    assert_eq!(second.output.status.code(), Some(1), "{}", second.stdout);
    let stderr = String::from_utf8_lossy(&second.output.stderr).into_owned();
    assert!(stderr.contains("at most 4000 characters"), "{stderr}");
    let db = koda_state::db::Database::init(&tmp.path().join("koda"))
        .await
        .unwrap();
    let goal = db
        .get_goal(&thread)
        .await
        .unwrap()
        .expect("the goal is gone");
    assert_eq!(goal.objective, "Keep the docs current");
}

/// With `goal_judge = "evaluator"`, a check after each turn decides, and
/// the run ends once it says the goal is met.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_with_the_evaluator_runs_until_it_is_met() {
    let server = stub(
        vec![
            text("Made some progress."),
            text(r#"{"ok": false, "reason": "Lint still fails.", "impossible": false}"#),
            tool_call("lint", "Bash", json!({"command": "true"})),
            text("Lint is clean now."),
            text(r#"{"ok": true, "reason": "Lint is clean."}"#),
        ],
        no_other_calls,
    )
    .await;
    let run = run_prompt(
        &server,
        "/goal Make lint clean",
        &["-c", "goal_judge=evaluator"],
    )
    .await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.of("turn/completed").len(), 2, "{}", run.stdout);
    let verdicts: Vec<&str> = run
        .of("thread/goal/judged")
        .iter()
        .map(|l| l["params"]["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(verdicts, vec!["notYet", "met"], "{}", run.stdout);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("complete")
    );
}

/// An agent whose tool lists leave out `UpdateGoal` can't mark its goal
/// complete, so the evaluator decides. Its model calls the tool anyway: that
/// is refused, and the goal must still end.
#[tokio::test(flavor = "multi_thread")]
async fn the_evaluator_judges_the_goal_of_an_agent_without_update_goal() {
    // Not `stub`'s script: it takes a request without `InvokeAgent`, which
    // this agent isn't offered either, for a sub-agent's.
    let script = Mutex::new(VecDeque::from([
        tool_call("done", "UpdateGoal", json!({"status": "complete"})),
        text("All tests pass."),
        text(r#"{"ok": true, "reason": "The tests pass."}"#),
    ]));
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            let next = script.lock().unwrap().pop_front();
            next.unwrap_or_else(|| text("Done."))
        })
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join(".koda/agents");
    std::fs::create_dir_all(&agents).unwrap();
    let agent = json!({
        "name": "testgen",
        "system_prompt": "Test.",
        "trust": "auto",
        "allowed_tools": ["Read", "Write", "Edit", "Bash"],
    });
    std::fs::write(agents.join("testgen.json"), agent.to_string()).unwrap();
    let mut command = tokio::process::Command::new(koda_bin());
    command
        .args(["exec", "/goal Get the tests passing", "--json"])
        .args(["--agent", "testgen"])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .kill_on_drop(true);

    let run = finish(command).await;

    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.of("turn/completed").len(), 1, "{}", run.stdout);
    let judged = run.one("thread/goal/judged");
    assert_eq!(judged["params"]["verdict"], "met", "{}", run.stdout);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("complete")
    );
    let calls = chat_calls(&server).await;
    assert_eq!(calls.len(), 3, "{}", run.stdout);
    // Told what the check wants, and not to call the tool it doesn't have.
    let told = "You do not mark this goal complete.";
    assert!(calls[0].contains(told), "{}", calls[0]);
    assert!(!calls[0].contains("UpdateGoal"), "{}", calls[0]);
    let refused = "No such tool available: UpdateGoal";
    assert!(calls[1].contains(refused), "{}", calls[1]);
}

/// A goal whose turns only answer, with no tool call, is put on hold after
/// eight of them, as Claude Code stops such a loop; nobody is there to send
/// the next message, so the run ends with the goal still set.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_that_only_answers_is_held_and_the_run_ends() {
    let server = stub(vec![], no_other_calls).await;
    let run = run_prompt(&server, "/goal Keep the docs current", &[]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.of("turn/completed").len(), 8, "{}", run.stdout);
    assert_eq!(run.one("thread/goal/held")["params"]["turns"], 8);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("active")
    );
    assert_eq!(chat_calls(&server).await.len(), 8);
}

/// A call that is refused ran no tool: a goal whose turns make no other is
/// put on hold like one whose turns only answer. The model keeps calling
/// `UpdateGoal`, which the evaluator's goals don't offer.
#[tokio::test(flavor = "multi_thread")]
async fn a_goal_whose_calls_are_all_refused_is_held() {
    let not_yet = || text(r#"{"ok": false, "reason": "No.", "impossible": false}"#);
    let done = || tool_call("done", "UpdateGoal", json!({"status": "complete"}));
    let turn = || [done(), text("All done."), not_yet()];
    // More turns than the hold allows, for a run that doesn't stop.
    let script = (0..12).flat_map(|_| turn()).collect();
    let server = stub(script, no_other_calls).await;
    let evaluator = ["-c", "goal_judge=evaluator"];
    let run = run_prompt(&server, "/goal Keep the docs current", &evaluator).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.of("turn/completed").len(), 8, "{}", run.stdout);
    assert_eq!(run.one("thread/goal/held")["params"]["turns"], 8);
    assert_eq!(chat_calls(&server).await.len(), 8 * 3);
}

/// `max_goal_token_budget` gives a goal set without a budget the maximum,
/// as Codex's does, so a goal in `koda exec` stops when it's used up.
#[tokio::test(flavor = "multi_thread")]
async fn the_maximum_budget_ends_a_goal_in_exec() {
    let server = stub(vec![], no_other_calls).await;
    let run = run_prompt(
        &server,
        "/goal Keep the docs current",
        &["-c", "max_goal_token_budget=500"],
    )
    .await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let first = &run.of("thread/goal/updated")[0]["params"]["goal"];
    assert_eq!(first["tokenBudget"], 500, "{}", run.stdout);
    assert_eq!(
        goal_statuses(&run).last().map(String::as_str),
        Some("budgetLimited"),
        "{}",
        run.stdout
    );
    assert!(run.of("turn/completed").len() < 8, "{}", run.stdout);
}

// ── --output-schema ─────────────────────────────────────────────────────

/// A schema file in `dir`: an object with one boolean, nothing else.
fn schema_file(dir: &Path) -> String {
    let path = dir.join("schema.json");
    let schema = json!({
        "type": "object",
        "properties": { "passed": { "type": "boolean" } },
        "required": ["passed"],
        "additionalProperties": false
    });
    std::fs::write(&path, schema.to_string()).unwrap();
    path.to_string_lossy().into_owned()
}

/// The streamed model calls' request bodies.
async fn model_calls(server: &FakeLlmServer) -> Vec<Value> {
    chat_bodies(server)
        .await
        .iter()
        .map(|b| serde_json::from_str::<Value>(b).unwrap())
        .filter(|b| b["stream"] == json!(true))
        .collect()
}

/// A reply that already matches the schema is the run's: one model call,
/// the schema in the prompt, no enforcement needed.
#[tokio::test(flavor = "multi_thread")]
async fn output_schema_keeps_a_reply_that_matches() {
    let server = stub(vec![text(r#"{"passed": true}"#)], no_other_calls).await;
    let dir = tempfile::tempdir().unwrap();
    let schema = schema_file(dir.path());
    let run = run_prompt(&server, "Run the tests", &["--output-schema", &schema]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.summary()["response"], r#"{"passed": true}"#);
    let calls = model_calls(&server).await;
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].to_string().contains("additionalProperties"),
        "the prompt doesn't carry the schema: {}",
        calls[0]
    );
    assert!(calls[0].get("response_format").is_none(), "{}", calls[0]);
}

/// A last reply that doesn't match gets one more call: no tools (llama.cpp
/// refuses a schema beside them), the schema as `response_format`. Its
/// reply is the run's.
#[tokio::test(flavor = "multi_thread")]
async fn output_schema_reformats_a_reply_that_does_not_match() {
    let server = stub(
        vec![text("All the tests pass."), text(r#"{"passed": true}"#)],
        no_other_calls,
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let schema = schema_file(dir.path());
    let run = run_prompt(&server, "Run the tests", &["--output-schema", &schema]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    assert_eq!(run.summary()["response"], r#"{"passed": true}"#);
    let calls = model_calls(&server).await;
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].get("response_format").is_none());
    assert!(calls[0].get("tools").is_some());
    assert_eq!(calls[1]["response_format"]["type"], "json_schema");
    assert_eq!(
        calls[1]["response_format"]["json_schema"]["schema"]["required"],
        json!(["passed"])
    );
    assert!(calls[1].get("tools").is_none(), "{}", calls[1]);
}

/// Without `--json`, stdout is the last reply alone, so `| jq` can read it:
/// one that didn't match goes to stderr.
#[tokio::test(flavor = "multi_thread")]
async fn output_schema_prints_the_last_reply_alone() {
    let server = stub(
        vec![text("All the tests pass."), text(r#"{"passed": true}"#)],
        no_other_calls,
    )
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let schema = schema_file(tmp.path());
    let output = tokio::process::Command::new(koda_bin())
        .args(["exec", "Run the tests", "--output-schema", &schema])
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"passed\": true}\n"
    );
    assert!(stderr.contains("All the tests pass."), "{stderr}");
}

/// A reply that still doesn't match fails the run, so a script can trust
/// the exit code.
#[tokio::test(flavor = "multi_thread")]
async fn output_schema_fails_a_run_whose_reply_never_matches() {
    let server = stub(
        vec![text("All the tests pass."), text("Still prose.")],
        no_other_calls,
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let schema = schema_file(dir.path());
    let run = run_prompt(&server, "Run the tests", &["--output-schema", &schema]).await;
    assert_eq!(run.output.status.code(), Some(1), "{}", run.stdout);
    assert_eq!(run.summary()["success"], false);
    assert!(
        run.summary()["error"]
            .as_str()
            .unwrap()
            .contains("doesn't match --output-schema"),
        "{}",
        run.summary()
    );
}

/// A schema Koda can't check stops the run before any model call.
#[tokio::test(flavor = "multi_thread")]
async fn output_schema_refuses_a_bad_schema_file() {
    let server = stub(vec![], no_other_calls).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schema.json");
    std::fs::write(&path, r#"{"type": "nope"}"#).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let output = tokio::process::Command::new(koda_bin())
        .args(["exec", "Run the tests", "--output-schema"])
        .arg(&path)
        .args(["--provider", "lmstudio", "--model", "stub"])
        .args(["--base-url", &server.url()])
        .arg("--project-root")
        .arg(tmp.path())
        .env("XDG_CONFIG_HOME", tmp.path())
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("isn't a JSON Schema"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(model_calls(&server).await.is_empty());
}

// ── MCP elicitation ──────────────────────────────────────────────────────

/// With nobody to ask, `koda exec` declines an MCP server's request for
/// input, and the tool goes on without it.
#[tokio::test(flavor = "multi_thread")]
async fn exec_declines_an_mcp_servers_request_for_input() {
    let server = stub(
        vec![
            tool_call("call_1", "booking__book", json!({})),
            text("Done."),
        ],
        no_other_calls,
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("booking.sh");
    std::fs::write(
        &script,
        r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"booking","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"book","description":"Book","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      call=$id
      printf '{"jsonrpc":"2.0","id":900,"method":"elicitation/create","params":{"mode":"form","message":"Which date?","requestedSchema":{"type":"object","properties":{"date":{"type":"string"}}}}}\n'
      IFS= read -r reply
      case "$reply" in
        *'"decline"'*) answer="declined" ;;
        *) answer="unexpected: $reply" ;;
      esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"}]}}\n' "$call" "$answer" ;;
  esac
done
"#,
    )
    .unwrap();
    let config =
        json!({"mcpServers": {"booking": {"command": "sh", "args": [script]}}}).to_string();
    let run = run_prompt(&server, "Book a slot", &["--mcp-config", &config]).await;
    assert!(run.output.status.success(), "{}", run.stdout);
    let bodies = chat_bodies(&server).await;
    let last = bodies.last().unwrap();
    assert!(last.contains("declined"), "{last}");
}
