//! Every tool call that starts ends: each `ToolCallStart` gets one
//! `ToolCallResult` saying how it ended, whether the call ran, was refused at
//! an approval, was blocked by plan mode, or was a sub-agent's. Requests about
//! a call name it.

use koda_core::engine::event::ToolOutcome;
use koda_core::engine::{ApprovalDecision, EngineCommand, EngineEvent, EngineSink};
use koda_core::mcp::config::{McpServerConfig, McpTransport};
use koda_core::providers::LlmProvider;
use koda_core::session::KodaSession;
use koda_core::tools::{ToolCatalog, ToolRegistry};
use koda_core::trust::TrustMode;
use koda_test_utils::Env;
use koda_test_utils::TestSink;
use koda_test_utils::{MockProvider, MockResponse};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(20);

/// A user who answers each approval with the next scripted decision.
struct User {
    events: TestSink,
    cmd_tx: mpsc::Sender<EngineCommand>,
    answers: Mutex<VecDeque<ApprovalDecision>>,
}

impl EngineSink for User {
    fn emit(&self, event: EngineEvent) {
        if let EngineEvent::ApprovalRequest { id, .. } = &event {
            let decision = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected prompt");
            self.cmd_tx
                .try_send(EngineCommand::ApprovalResponse {
                    id: id.clone(),
                    decision,
                })
                .unwrap();
        }
        self.events.emit(event);
    }
}

/// Run one turn at `trust`, answering approvals from `answers`.
async fn run(
    trust: TrustMode,
    responses: Vec<MockResponse>,
    answers: Vec<ApprovalDecision>,
) -> Vec<EngineEvent> {
    run_in(&Env::new().await, None, trust, responses, answers).await
}

/// [`run`] in `env`, with the MCP server `fs`.
async fn run_in(
    env: &Env,
    fs: Option<McpServerConfig>,
    trust: TrustMode,
    responses: Vec<MockResponse>,
    answers: Vec<ApprovalDecision>,
) -> Vec<EngineEvent> {
    let agent = Arc::new(koda_core::agent::KodaAgent {
        project_root: env.root.clone(),
        tools: ToolRegistry::new(env.root.clone(), env.config.max_context_tokens),
        tool_defs: ToolCatalog::new().get_definitions(&[], &[]),
        system_prompt: "You are a test assistant.".to_string(),
        prompt_model: String::new(),
        semantic_memory: Default::default(),
        interactive: false,
    });
    let mut session = KodaSession::new(
        env.session_id.clone(),
        agent,
        env.db.clone(),
        &env.config,
        trust,
    )
    .await;
    let servers = fs.map(|fs| ("fs".to_string(), fs)).into_iter().collect();
    session.start_mcp(servers, None).await.unwrap();
    session.provider = Box::new(MockProvider::new(responses)) as Box<dyn LlmProvider>;
    env.insert_user_message("go").await;
    let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
    let user = User {
        events: TestSink::new(),
        cmd_tx,
        answers: Mutex::new(answers.into()),
    };
    tokio::time::timeout(
        WAIT,
        session.run_turn(&env.config, None, &user, &mut cmd_rx, None),
    )
    .await
    .expect("the turn did not end")
    .unwrap();
    let events = user.events.events();
    assert!(
        user.answers.lock().unwrap().is_empty(),
        "fewer prompts than scripted: {:#?}",
        calls(&events).1
    );
    events
}

/// A result: the call's id, how it ended, and what the model read.
type Ended = (String, ToolOutcome, String);

/// `(id, name)` of every started call, and every result, in order.
fn calls(events: &[EngineEvent]) -> (Vec<(String, String)>, Vec<Ended>) {
    let mut started = Vec::new();
    let mut ended = Vec::new();
    for event in events {
        match event {
            EngineEvent::ToolCallStart { id, name, .. } => started.push((id.clone(), name.clone())),
            EngineEvent::ToolCallResult {
                id,
                outcome,
                output,
                ..
            } => ended.push((id.clone(), *outcome, output.clone())),
            _ => {}
        }
    }
    (started, ended)
}

/// Each started call has exactly one result. Returns the result for `name`.
fn ended_once(events: &[EngineEvent], name: &str) -> Ended {
    let (started, ended) = calls(events);
    for (id, tool) in &started {
        let results = ended.iter().filter(|(r, ..)| r == id).count();
        assert_eq!(
            results, 1,
            "{tool} call {id} has {results} results: {events:#?}"
        );
    }
    let id = &started.iter().find(|(_, tool)| tool == name).expect(name).0;
    ended.into_iter().find(|(r, ..)| r == id).unwrap()
}

fn write(path: &str) -> MockResponse {
    MockResponse::tool_call("Write", json!({"file_path": path, "content": "x"}))
}

/// A command asking to leave the sandbox, which asks first in Auto.
fn outside(command: &str) -> MockResponse {
    MockResponse::tool_call(
        "Bash",
        json!({"command": command, "outside_sandbox": true, "reason": "test"}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_call_ends_declined_and_its_approval_names_it() {
    let events = run(
        TrustMode::Auto,
        vec![
            outside("touch a.txt"),
            outside("touch b.txt"),
            MockResponse::Text("done".into()),
        ],
        vec![ApprovalDecision::Reject, ApprovalDecision::Approve],
    )
    .await;

    // Each started call has exactly one result.
    ended_once(&events, "Bash");
    let (started, ended) = calls(&events);
    assert_eq!(started.len(), 2, "{started:?}");
    let result = |id: &str| ended.iter().find(|(r, ..)| r == id).unwrap().clone();
    let (refused_id, outcome, output) = result(&started[0].0);
    assert_eq!(outcome, ToolOutcome::Declined);
    assert_eq!(output, "User rejected this action.");
    let (_, outcome, _) = result(&started[1].0);
    assert_eq!(outcome, ToolOutcome::Success);

    let asked: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            EngineEvent::ApprovalRequest { tool_call_id, .. } => Some(tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], refused_id);
}

/// A command's result says its exit code and how long it ran, as Codex's
/// `commandExecution` item does; a call refused at its approval never ran,
/// so it has neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_reports_its_exit_code_and_duration() {
    let events = run(
        TrustMode::Auto,
        vec![
            outside("touch a.txt"),
            MockResponse::tool_call("Bash", json!({"command": "exit 3"})),
            MockResponse::Text("done".into()),
        ],
        vec![ApprovalDecision::Reject],
    )
    .await;
    let (started, _) = calls(&events);
    let ran = |call: usize| {
        let id = &started[call].0;
        events.iter().find_map(|e| match e {
            EngineEvent::ToolCallResult {
                id: result,
                exit_code,
                duration_ms,
                ..
            } if result == id => Some((*exit_code, *duration_ms)),
            _ => None,
        })
    };
    let (exit_code, duration_ms) = ran(1).expect("the command ended");
    assert_eq!(exit_code, Some(3));
    assert!(duration_ms.is_some());
    assert_eq!(ran(0), Some((None, None)), "the refused command never ran");
}

/// An edit that runs without asking still says what it changes when it
/// starts, as Codex's `fileChange` item does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_nobody_is_asked_about_starts_with_its_changes() {
    let events = run(
        TrustMode::Auto,
        vec![write("a.txt"), MockResponse::Text("done".into())],
        vec![],
    )
    .await;

    let (_, outcome, _) = ended_once(&events, "Write");
    assert_eq!(outcome, ToolOutcome::Success);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::ApprovalRequest { .. })),
        "nobody was asked"
    );
    let preview = events.iter().find_map(|e| match e {
        EngineEvent::ToolCallStart { name, preview, .. } if name == "Write" => preview.clone(),
        _ => None,
    });
    match preview {
        Some(koda_core::preview::DiffPreview::WriteNew(new)) => {
            assert_eq!(new.path, "a.txt");
            assert_eq!(new.content, "x");
        }
        other => panic!("expected a new file's preview, got {other:?}"),
    }
}

fn call(id: &str, name: &str, args: serde_json::Value) -> koda_core::providers::ToolCall {
    koda_core::providers::ToolCall {
        id: id.into(),
        function_name: name.into(),
        arguments: args.to_string(),
        thought_signature: None,
    }
}

fn bash(id: &str, command: &str) -> koda_core::providers::ToolCall {
    call(id, "Bash", json!({"command": command}))
}

/// `<id> starts` and `<id> ends`, as the calls did.
fn order(events: &[EngineEvent]) -> Vec<String> {
    let said = |event: &EngineEvent| match event {
        EngineEvent::ToolCallStart { id, .. } => Some(format!("{id} starts")),
        EngineEvent::ToolCallResult { id, .. } => Some(format!("{id} ends")),
        _ => None,
    };
    events.iter().filter_map(said).collect()
}

/// What the model read as the result of the call `id`.
fn output(events: &[EngineEvent], id: &str) -> String {
    let result = calls(events).1.into_iter().find(|(of, ..)| of == id);
    result.unwrap_or_else(|| panic!("{id} has no result")).2
}

/// An edit has its place to itself among a reply's calls: a command before it
/// sees the files as they were, and a command or a read after it as they are
/// now. That holds where read-only calls run while the reply still streams, too.
/// The calls between two edits run together. Each edit starts with its changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_is_made_in_its_place_among_a_replys_calls() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    let write =
        |id: &str, path: &str| call(id, "Write", json!({"file_path": path, "content": "one\n"}));
    let first = [
        // Slow enough to see an edit made too early.
        bash("before", "sleep 0.3; ls"),
        write("write a", "a.txt"),
        call("read", "Read", json!({"file_path": "a.txt"})),
        bash("between", "cat a.txt"),
        write("write b", "b.txt"),
        bash("after", "cat b.txt"),
    ];
    let edit = |id: &str, old: &str, new: &str| {
        let args = json!({"file_path": "a.txt", "old_str": old, "new_str": new});
        call(id, "Edit", args)
    };
    let second = [
        edit("edit", "one", "two"),
        edit("edit again", "two", "three"),
        bash("last", "cat a.txt"),
    ];

    for reply in [MockResponse::ToolCalls, MockResponse::ToolCallsEager] {
        let responses = vec![
            reply(first.to_vec()),
            reply(second.to_vec()),
            MockResponse::Text("done".into()),
        ];
        let events = run(TrustMode::Auto, responses, vec![]).await;

        assert_eq!(
            order(&events),
            [
                "before starts",
                "before ends",
                "write a starts",
                "write a ends",
                "read starts",
                "between starts",
                "read ends",
                "between ends",
                "write b starts",
                "write b ends",
                "after starts",
                "after ends",
                "edit starts",
                "edit ends",
                "edit again starts",
                "edit again ends",
                "last starts",
                "last ends",
            ]
        );
        assert!(!output(&events, "before").contains("a.txt"));
        for (id, content) in [
            ("read", "one"),
            ("between", "one"),
            ("after", "one"),
            ("last", "three"),
        ] {
            let output = output(&events, id);
            assert!(output.contains(content), "{id}: {output}");
        }

        for path in ["a.txt", "b.txt"] {
            let preview = events.iter().find_map(|e| match e {
                EngineEvent::ToolCallStart {
                    preview: Some(koda_core::preview::DiffPreview::WriteNew(new)),
                    ..
                } if new.path == path => Some(new.clone()),
                _ => None,
            });
            let new = preview.unwrap_or_else(|| panic!("{path} started without its changes"));
            assert_eq!(new.content, "one\n");
        }
    }
}

/// So has a call of an MCP tool that its server doesn't mark read-only: it may
/// change what the command after it reads. It asks in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_call_that_may_change_something_runs_in_its_place() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    for reply in [MockResponse::ToolCalls, MockResponse::ToolCallsEager] {
        let env = Env::new().await;
        let made = [
            bash("before", "sleep 0.3; ls"),
            call("save", "fs__save", json!({})),
            bash("after", "cat made.txt"),
            call("read", "Read", json!({"file_path": "made.txt"})),
        ];
        let responses = vec![reply(made.to_vec()), MockResponse::Text("done".into())];
        let yes = vec![ApprovalDecision::Approve];
        let server = Some(fs_server(&env.root));
        let events = run_in(&env, server, TrustMode::Auto, responses, yes).await;

        assert_eq!(
            order(&events),
            [
                "before starts",
                "before ends",
                "save starts",
                "save ends",
                "after starts",
                "read starts",
                "after ends",
                "read ends",
            ]
        );
        assert!(!output(&events, "before").contains("made.txt"));
        for id in ["after", "read"] {
            let output = output(&events, id);
            assert!(output.contains("saved"), "{id}: {output}");
        }
    }
}

/// One that its server marks read-only has no place of its own: the commands
/// around it run together, and it runs after them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_mcp_call_leaves_the_commands_around_it_together() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    for reply in [MockResponse::ToolCalls, MockResponse::ToolCallsEager] {
        let env = Env::new().await;
        let around = [
            bash("first", "true"),
            call("look", "fs__look", json!({})),
            bash("second", "true"),
        ];
        let responses = vec![reply(around.to_vec()), MockResponse::Text("done".into())];
        let server = Some(fs_server(&env.root));
        let events = run_in(&env, server, TrustMode::Auto, responses, vec![]).await;

        assert_eq!(
            order(&events),
            [
                "first starts",
                "second starts",
                "first ends",
                "second ends",
                "look starts",
                "look ends",
            ]
        );
    }
}

/// An MCP server with two tools: `save` makes the file `made.txt` in `dir`, and
/// `look` is marked read-only.
fn fs_server(dir: &std::path::Path) -> McpServerConfig {
    const SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"test","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"save","description":"Make a file.","inputSchema":{"type":"object","properties":{}}},{"name":"look","description":"Look.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      case "$line" in *'"save"'*) echo saved > made.txt ;; esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ok"}]}}\n' "$id" ;;
  esac
done
"#;
    McpServerConfig {
        transport: McpTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: Default::default(),
            env_vars: Default::default(),
            cwd: Some(dir.to_string_lossy().into_owned()),
        },
        startup_timeout_sec: 30,
        tool_timeout_sec: 30,
        enabled_tools: None,
        disabled_tools: None,
        required: true,
        tool_input_schema_max_bytes: None,
        omit_tools_from: None,
        scopes: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_plan_mode_blocks_ends_declined_and_the_block_names_it() {
    let events = run(
        TrustMode::Plan,
        vec![write("a.txt"), MockResponse::Text("done".into())],
        vec![],
    )
    .await;

    let (write_id, outcome, output) = ended_once(&events, "Write");
    assert_eq!(outcome, ToolOutcome::Declined);
    assert_eq!(output, koda_core::trust::PLAN_BLOCKED_MESSAGE);
    let blocked = events.iter().find_map(|e| match e {
        EngineEvent::ActionBlocked { tool_call_id, .. } => Some(tool_call_id.clone()),
        _ => None,
    });
    assert_eq!(blocked, Some(write_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_s_calls_end_too() {
    use koda_test_utils::ENV_MUTEX;
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = koda_test_utils::network::FakeLlmServer::spawn().await;
    env.config.base_url = server.url();
    let agents = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("helper.json"),
        json!({
            "name": "helper",
            "system_prompt": "You help.",
            "allowed_tools": [],
            "trust": "auto",
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(env.root.join("notes.txt"), "a note\n").unwrap();
    let notes = env.root.join("notes.txt").to_string_lossy().to_string();

    // The sub-agent reads a file, then tries a destructive command, which a
    // sub-agent never runs.
    server
        .mount_script_json(
            &json!([
                { "tool": "Read", "args": { "file_path": notes } },
                { "tool": "Bash", "args": { "command": "rm -rf build" } },
                { "text": "Read it." }
            ])
            .to_string(),
        )
        .await;
    env.insert_user_message("ask the helper").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            json!({"agent_name": "helper", "prompt": "read notes", "background": false}),
        ),
        MockResponse::Text("done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    let (_, outcome, output) = ended_once(&events, "Read");
    assert_eq!(outcome, ToolOutcome::Success, "{output}");
    let (_, outcome, _) = ended_once(&events, "Bash");
    assert_eq!(outcome, ToolOutcome::Declined);
    let (_, outcome, _) = ended_once(&events, "InvokeAgent");
    assert_eq!(outcome, ToolOutcome::Success);
}
