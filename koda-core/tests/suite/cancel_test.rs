//! A stop (Esc, Ctrl+C) ends the turn at once, whatever it waits for.
//!
//! Before the first token: when a slow model (e.g., local LM Studio) takes
//! seconds to return the HTTP response headers, `chat_stream().await` blocks
//! and ignores the cancellation token. The fix wraps that await in
//! `tokio::select!` against `cancel.cancelled()`.
//!
//! While tools run: each call races the stop by itself.

use anyhow::Result;
use async_trait::async_trait;
use koda_core::{
    config::{KodaConfig, ProviderType},
    engine::{EngineCommand, EngineEvent, event::ToolOutcome},
    inference::{self, InferenceContext},
    mcp::McpManager,
    mcp::config::{McpServerConfig, McpTransport},
    providers::{LlmResponse, ModelInfo, ToolCall},
    tools::ToolRegistry,
    trust::TrustMode,
};
use koda_state::db::{Database, Role};
use koda_state::session_store::SessionStore;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{
    ChatMessage, ENV_MUTEX, Env, LlmProvider, MockProvider, MockResponse, TestSink, ToolDefinition,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// A mock provider that signals when `chat_stream` is entered, then
/// sleeps forever — simulating a model that hangs on the initial
/// HTTP request. The signal lets tests cancel deterministically as
/// soon as inference reaches the provider, rather than guessing a
/// wall-clock delay (#1109 F3).
struct SlowProvider {
    /// Fired exactly once when `chat_stream` is first invoked.
    entered: Mutex<Option<oneshot::Sender<()>>>,
}

impl SlowProvider {
    fn new() -> (Self, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                entered: Mutex::new(Some(tx)),
            },
            rx,
        )
    }
}

#[async_trait]
impl LlmProvider for SlowProvider {
    async fn chat(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolDefinition],
        _settings: &koda_core::config::ModelSettings,
    ) -> Result<LlmResponse> {
        unreachable!("should not be called in streaming mode")
    }

    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolDefinition],
        _settings: &koda_core::config::ModelSettings,
    ) -> Result<koda_core::providers::stream_collector::SseCollector> {
        // Notify the test that we've reached the provider — the earliest
        // meaningful cancellation point. Tests subscribe to this signal
        // instead of guessing a wall-clock delay.
        if let Some(tx) = self.entered.lock().unwrap().take() {
            let _ = tx.send(());
        }
        // Simulate a model that hangs on the initial HTTP request.
        tokio::time::sleep(Duration::from_secs(60)).await;
        unreachable!("should be cancelled before this returns")
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(vec![])
    }

    fn provider_name(&self) -> &str {
        "slow-test"
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cancel_during_chat_stream_returns_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::init(tmp.path()).await.unwrap();
    let session_id = db.create_session("test-agent", tmp.path()).await.unwrap();

    // Insert a user message so inference has something to send
    db.insert_message(&session_id, &Role::User, Some("hello"), None, None, None)
        .await
        .unwrap();

    let config = KodaConfig::default_for_testing(ProviderType::LMStudio);
    let (provider, entered_rx) = SlowProvider::new();
    let tools = ToolRegistry::new(PathBuf::from("."), 100_000);
    let tool_defs: Vec<ToolDefinition> = vec![];
    let sink = TestSink::new();
    let cancel = CancellationToken::new();
    let (_, mut cmd_rx) = mpsc::channel::<EngineCommand>(1);

    // **#1109 F3**: was `sleep(100ms).await` to give inference time to
    // start. Replaced with a oneshot signal so cancel fires the moment
    // inference reaches the provider — deterministic, immune to slow CI.
    let cancel_clone = cancel.clone();
    let cancelled_at = Arc::new(Mutex::new(None));
    let cancelled_at_writer = Arc::clone(&cancelled_at);
    tokio::spawn(async move {
        let _ = entered_rx.await;
        *cancelled_at_writer.lock().unwrap() = Some(std::time::Instant::now());
        cancel_clone.cancel();
    });

    let result = inference::inference_loop(InferenceContext {
        project_root: &PathBuf::from("."),
        config: &config,
        db: &db,
        session_id: &session_id,
        system_prompt: "You are a test assistant.",
        memory_context: None,
        context_notes: None,
        git_snapshot: &koda_core::git::GitSnapshot::default(),
        provider: &provider,
        tools: &tools,
        tool_defs: &tool_defs,
        deferred_tools: &[],
        prompt_parts: None,
        pending_images: None,
        mode: koda_core::trust::TrustMode::Auto,
        follows: None,
        sink: &sink,
        cancel,
        cmd_rx: &mut cmd_rx,
        queued_steers: &mut Vec::new(),
        sent_folder_instructions: &Default::default(),
        bg_agents: &koda_core::child_agent::new_shared(),
        sub_agent_cache: &koda_core::sub_agent_cache::SubAgentCache::new(),
        output_schema: None,
        caller_spawner: None,
        suggestion: None,
        session_allows: &koda_core::trust::SessionAllows::default(),
    })
    .await;

    // Measured from the cancel signal, not from before the call: the loop's
    // own setup (database, context assembly) is not what this bounds, and on a
    // loaded CI runner it alone pushed the old 2-second total over the line.
    // Thirty seconds leaves a busy runner room to wind the turn down, and
    // still proves the provider's 60-second hang was not waited out.
    let elapsed = cancelled_at
        .lock()
        .unwrap()
        .expect("cancel fired once the provider was entered")
        .elapsed();

    // Must return Ok (graceful cancellation, not an error)
    assert!(result.is_ok(), "inference_loop should return Ok on cancel");

    // Must complete quickly — not wait for the 60s sleep
    assert!(
        elapsed < Duration::from_secs(30),
        "should return within 30s of the cancel signal, took {elapsed:?}"
    );

    // Should have emitted Warn("Interrupted")
    let events = sink.events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::Warn { message } if message == "Interrupted")),
        "should emit Interrupted warning, got: {events:?}"
    );
}

/// How long a call may take to get going.
const WAIT: Duration = Duration::from_secs(30);

fn call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        function_name: name.into(),
        arguments: args.to_string(),
        thought_signature: None,
    }
}

/// A command that runs for a minute once it has made the file `sign`.
fn slow(id: &str, sign: &str) -> ToolCall {
    call(
        id,
        "Bash",
        json!({ "command": format!("touch {sign}; sleep 60") }),
    )
}

/// Run a turn on `reply` and stop it once `busy` holds for what it has said so
/// far. Its events.
async fn stop_once(
    env: &Env,
    reply: MockResponse,
    busy: impl Fn(&[EngineEvent]) -> bool,
) -> Vec<EngineEvent> {
    env.insert_user_message("go").await;
    let provider = MockProvider::new(vec![reply]);
    let sink = Arc::new(TestSink::new());
    let cancel = CancellationToken::new();
    let stop = async {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !busy(&sink.events()) {
            let events = sink.events();
            assert!(
                tokio::time::Instant::now() < deadline,
                "it never got going: {events:#?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let turn = env.run_inference_with_sink(&provider, cancel.clone(), Arc::clone(&sink));
    let ((result, events), ()) = tokio::join!(turn, stop);
    result.unwrap();
    assert!(interrupted(&events) > 0, "it didn't stop: {events:#?}");
    events
}

/// How often it was said that a turn stopped. One that doesn't stop by itself is
/// dropped after five seconds and says nothing.
fn interrupted(events: &[EngineEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, EngineEvent::Warn { message } if message == "Interrupted"))
        .count()
}

/// What the model reads for each tool call in the history, by its id.
async fn read_by_the_model(env: &Env) -> BTreeMap<String, String> {
    let history = env.db.load_context(&env.session_id).await.unwrap();
    history
        .into_iter()
        .filter_map(|m| Some((m.tool_call_id?, m.content?)))
        .collect()
}

/// How a call ended, what the model reads for it, and how long it ran.
type End<'a> = (ToolOutcome, &'a str, Option<u64>);

/// How each call that started ended, by its id. Each has ended once.
fn ended(events: &[EngineEvent]) -> BTreeMap<&str, End<'_>> {
    let mut started = BTreeSet::new();
    let mut ended = BTreeMap::new();
    for event in events {
        match event {
            EngineEvent::ToolCallStart { id, .. } => {
                started.insert(id.as_str());
            }
            EngineEvent::ToolCallResult {
                id,
                outcome,
                output,
                duration_ms,
                ..
            } => {
                let end = (*outcome, output.as_str(), *duration_ms);
                let before = ended.insert(id.as_str(), end);
                assert_eq!(before, None, "{id} ended twice: {events:#?}");
            }
            _ => {}
        }
    }
    assert!(started.iter().eq(ended.keys()), "{events:#?}");
    ended
}

/// The stop cut off `id`, which had begun.
fn assert_cut_off(ended: &BTreeMap<&str, End<'_>>, id: &str) {
    let (outcome, read, ran_for) = ended[id];
    assert_eq!(outcome, ToolOutcome::Cancelled, "{id}: {read}");
    assert!(
        read.starts_with("The user stopped the turn while this ran, after "),
        "{id}: {read}"
    );
    assert!(ran_for.is_some(), "{id}: {read}");
}

async fn with_silent_server(env: &Env) {
    env.tools.set_mcp_manager(silent_server(&env.root).await);
}

/// The MCP server `docs`, which makes the file `asked` in `root` and answers
/// neither a call of its tools nor a read of its resource. It marks `look`
/// read-only; `save` changes something, though nothing that needs asking.
pub(super) async fn silent_server(
    root: &std::path::Path,
) -> koda_core::mcp::manager::SharedMcpManager {
    const SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{}},"serverInfo":{"name":"test","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"look","description":"Look.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}},{"name":"save","description":"Save.","inputSchema":{"type":"object","properties":{}},"annotations":{"destructiveHint":false,"openWorldHint":false}}]}}\n' "$id" ;;
    *'"method":"resources/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"uri":"docs://one","name":"one"}]}}\n' "$id" ;;
    *'"method":"tools/call"'* | *'"method":"resources/read"'*) touch asked ;;
  esac
done
"#;
    let config = McpServerConfig {
        transport: McpTransport::Stdio {
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: Default::default(),
            env_vars: Default::default(),
            cwd: Some(root.to_string_lossy().into_owned()),
        },
        startup_timeout_sec: 30,
        tool_timeout_sec: 60,
        enabled_tools: None,
        disabled_tools: None,
        required: true,
        tool_input_schema_max_bytes: None,
        omit_tools_from: None,
        scopes: None,
    };
    let mut manager = McpManager::new();
    manager.add_server("docs".into(), config).await.unwrap();
    Arc::new(tokio::sync::RwLock::new(manager))
}

/// A call that had finished when the user stopped the turn keeps its result,
/// though the command beside it is cut off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_keeps_the_calls_that_had_finished() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    let env = Env::new().await;
    env.tools
        .set_session(Arc::new(env.db.clone()), env.session_id.clone());
    let plan = json!({"todos": [{"content": "wait", "status": "pending", "priority": "low"}]});
    let calls = vec![slow("slow", "busy"), call("plan", "TodoWrite", plan)];
    let planned = |e: &EngineEvent| matches!(e, EngineEvent::TodoUpdate { .. });

    let events = stop_once(&env, MockResponse::ToolCalls(calls), |said| {
        env.root.join("busy").exists() && said.iter().any(planned)
    })
    .await;

    let ended = ended(&events);
    assert_cut_off(&ended, "slow");
    assert_eq!(ended["plan"].0, ToolOutcome::Success);
    // The next turn's model reads the same.
    let kept = read_by_the_model(&env).await;
    for (id, (_, read, _)) in ended {
        assert_eq!(kept[id], read, "{id}");
    }
}

/// No call starts once the turn is stopped: none of two that would run together,
/// when the stop comes with the end of the reply, nor the second of two that go
/// one at a time, when it comes with the first's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_starts_no_further_call() {
    let list = |id| call(id, "ListSkills", json!({}));
    // Plan refuses to run a command outside the sandbox.
    let refused = |id| {
        let args = json!({"command": "true", "outside_sandbox": true, "reason": "test"});
        call(id, "Bash", args)
    };
    type Stop = fn(&EngineEvent) -> bool;
    let cases: [([ToolCall; 2], Stop, &[&str]); 2] = [
        (
            [list("first"), list("second")],
            |e| matches!(e, EngineEvent::TextDone { .. }),
            &[],
        ),
        (
            [refused("first"), refused("second")],
            |e| matches!(e, EngineEvent::ToolCallResult { .. }),
            &["first"],
        ),
    ];
    for (calls, stop, started) in cases {
        let env = Env::builder().trust(TrustMode::Plan).build().await;
        env.insert_user_message("go").await;
        let provider = MockProvider::new(vec![MockResponse::ToolCalls(calls.to_vec())]);

        let (result, events) = env.run_inference_cancel_on_event(&provider, stop).await;

        result.unwrap();
        assert_eq!(interrupted(&events), 1, "{events:#?}");
        assert_eq!(ended(&events).into_keys().collect::<Vec<_>>(), started);
        let read = read_by_the_model(&env).await;
        for id in ["first", "second"] {
            let ran = started.contains(&id);
            let unrun = read[id] == "The user stopped the turn before this ran.";
            assert_ne!(ran, unrun, "{id}: {}", read[id]);
        }
    }
}

/// Nor is an edit made that was only shown when the stop came, though one that
/// has begun is left to finish.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_keeps_an_edit_that_had_not_begun_from_being_made() {
    let env = Env::new().await;
    env.insert_user_message("go").await;
    let args = json!({"file_path": "a.txt", "content": "one\n"});
    let calls = vec![call("write", "Write", args)];
    let provider = MockProvider::new(vec![MockResponse::ToolCalls(calls)]);
    let shown = |e: &EngineEvent| matches!(e, EngineEvent::ToolCallStart { .. });

    let (result, events) = env.run_inference_cancel_on_event(&provider, shown).await;

    result.unwrap();
    let unrun = "The user stopped the turn before this ran.";
    assert_eq!(
        ended(&events)["write"],
        (ToolOutcome::Cancelled, unrun, None)
    );
    assert!(!env.root.join("a.txt").exists());
}

/// An edit of a pipe is refused, as a read of one is. Koda reads a file before it
/// edits it, and nobody may ever write to the pipe.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_of_a_pipe_is_refused() {
    let env = Env::new().await;
    let made = std::process::Command::new("mkfifo")
        .arg(env.root.join("pipe"))
        .status();
    assert!(made.unwrap().success());
    env.insert_user_message("go").await;
    let edit = json!({"file_path": "pipe", "old_str": "a", "new_str": "b"});
    let write = json!({"file_path": "pipe", "content": "b", "overwrite": true});
    let calls = vec![call("edit", "Edit", edit), call("write", "Write", write)];
    let provider = MockProvider::new(vec![
        MockResponse::ToolCalls(calls),
        MockResponse::Text("Done.".into()),
    ]);

    let turn = env.run_inference_with_sink(
        &provider,
        CancellationToken::new(),
        Arc::new(TestSink::new()),
    );
    let (result, _) = tokio::time::timeout(WAIT, turn).await.expect("it waits");

    result.unwrap();
    let read = read_by_the_model(&env).await;
    assert!(
        read["edit"].contains("Cannot read 'pipe': it is not a regular file."),
        "{}",
        read["edit"]
    );
    assert!(
        read["write"].starts_with("Validation error"),
        "{}",
        read["write"]
    );
}

/// A stop cuts off a call that waits for something outside Koda: an MCP server,
/// alone or beside a command, or what a background command prints.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_cuts_off_a_call_that_waits() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    let read = json!({"server": "docs", "uri": "docs://one"});
    for (calls, signs) in [
        (vec![call("save", "docs__save", json!({}))], &["asked"][..]),
        (
            vec![slow("slow", "busy"), call("look", "docs__look", json!({}))],
            &["busy", "asked"],
        ),
        (
            vec![call("read", "ReadMcpResource", read.clone())],
            &["asked"],
        ),
    ] {
        let env = Env::new().await;
        with_silent_server(&env).await;
        let busy = |_: &[EngineEvent]| signs.iter().all(|sign| env.root.join(sign).exists());

        let events = stop_once(&env, MockResponse::ToolCalls(calls.clone()), busy).await;

        let ended = ended(&events);
        for call in &calls {
            assert_cut_off(&ended, &call.id);
        }
    }

    let env = Env::new().await;
    let started = env
        .tools
        .execute(
            "Bash",
            &json!({"command": "sleep 600", "background": true}).to_string(),
            None,
            None,
        )
        .await;
    let pid = started
        .output
        .lines()
        .find_map(|line| line.trim().strip_prefix("PID:")?.trim().parse::<u64>().ok())
        .unwrap_or_else(|| panic!("no PID in {}", started.output));
    let wait = json!({"pid": pid, "yield_time_ms": 60_000});
    let calls = vec![call("wait", "WriteStdin", wait)];

    let events = stop_once(&env, MockResponse::ToolCalls(calls), |said| {
        said.iter()
            .any(|e| matches!(e, EngineEvent::ToolCallStart { .. }))
    })
    .await;

    assert_cut_off(&ended(&events), "wait");
}

/// So does one that runs while the reply still streams.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_cuts_off_a_call_that_runs_as_the_reply_streams() {
    let env = Env::new().await;
    with_silent_server(&env).await;
    let read = json!({"server": "docs", "uri": "docs://one"});
    let reply = MockResponse::ToolCallsEager(vec![call("read", "ReadMcpResource", read)]);

    let events = stop_once(&env, reply, |_| env.root.join("asked").exists()).await;

    // The reply isn't whole, so it isn't kept, and neither is the call.
    assert!(ended(&events).is_empty());
}

/// A sub-agent stops with the turn by itself, and doesn't hold up the command
/// beside it. So does one that is still being set up, whose server doesn't say
/// what its model can do: it isn't told that its tools don't fit the small window
/// Koda guesses for that model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_a_sub_agent_and_the_command_beside_it() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("needs the kernel sandbox");
        return;
    }
    let _lock = ENV_MUTEX.lock().await;
    for (model, signs, cut_off) in [
        ("stub", &["waiting", "busy"][..], &["its", "slow"][..]),
        ("llama-3-8b-instruct", &["busy"], &["slow"]),
    ] {
        let mut env = Env::new().await;
        let server = FakeLlmServer::spawn().await;
        env.config.base_url = server.url();
        let runs = signs.contains(&"waiting");
        if runs {
            let wait = MockResponse::ToolCalls(vec![slow("its", "waiting")]);
            server.mount_script(vec![wait]).await;
        } else {
            let never = Duration::from_secs(600);
            server
                .mount_delayed("GET", "/api/v0/models$", never, json!({}))
                .await;
        }
        let agents = env.root.join(".koda/agents");
        std::fs::create_dir_all(&agents).unwrap();
        let agent = json!({
            "name": "waiter",
            "system_prompt": "You wait.",
            "allowed_tools": [],
            "trust": "auto",
            "model": model,
        });
        std::fs::write(agents.join("waiter.json"), agent.to_string()).unwrap();
        let delegate = json!({"agent_name": "waiter", "prompt": "Wait."});
        let calls = vec![call("agent", "InvokeAgent", delegate), slow("slow", "busy")];

        let events = stop_once(&env, MockResponse::ToolCalls(calls), |said| {
            let begun = |e: &EngineEvent| matches!(e, EngineEvent::SubAgentStart { .. });
            said.iter().any(begun) && signs.iter().all(|sign| env.root.join(sign).exists())
        })
        .await;

        let ended = ended(&events);
        let (outcome, read, _) = ended["agent"];
        assert_eq!(read, "[cancelled by parent]");
        assert_eq!(outcome, ToolOutcome::Cancelled, "with the model {model}");
        for id in cut_off {
            assert_cut_off(&ended, id);
        }
    }
}
