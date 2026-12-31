//! Threads and turns through the client, end to end: the host builds a
//! real thread against a scripted model server, and the test drives it
//! with requests and reads what comes back on the event queue.

#![allow(
    clippy::string_slice,
    reason = "tests slice ASCII literals and output they build themselves"
)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use koda_client::ServerEvent;
use koda_client::protocol::agent::{AgentListParams, AgentSource};
use koda_client::protocol::background::{
    BackgroundTerminalsCleanParams, BackgroundTerminalsListParams, BackgroundTerminalsReadParams,
    BackgroundTerminalsTerminateParams,
};
use koda_client::protocol::context::{ContextBreakdown, ThreadContextReadParams};
use koda_client::protocol::initialize::ClientInfo;
use koda_client::protocol::item::{CompactionStatus, CompactionTrigger, Item, TurnItem};
use koda_client::protocol::model::{ModelListParams, ModelProviderListParams};
use koda_client::protocol::rpc::{ErrorObject, RequestId, codes};
use koda_client::protocol::state::TrustMode;
use koda_client::protocol::thread::{
    ThreadCompactStartParams, ThreadDeleteParams, ThreadListParams, ThreadResumeParams,
    ThreadSettings, ThreadSettingsUpdateParams, ThreadSettingsUpdateResponse, ThreadStartParams,
    ThreadUnsubscribeParams, ThreadUnsubscribeStatus,
};
use koda_client::protocol::turn::{
    TurnInterruptParams, TurnStartParams, TurnStatus, TurnSteerParams, UserInput,
};
use koda_client::protocol::{ServerNotification, ServerRequest, methods};
use koda_client::{InProcessClient, RequestError, StartArgs};
use koda_core::config::{KodaConfig, ProviderType};
use koda_state::db::Database;
use koda_test_utils::network::{FakeLlmServer, Request, ResponseTemplate};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(30);

// ── The model ───────────────────────────────────────────────────────────

/// A command that writes `path` and asks to run outside the sandbox: one
/// Auto asks about before it runs.
fn asked_write(id: &str, path: &str) -> ResponseTemplate {
    tool_call(
        id,
        "Bash",
        json!({"command": format!("printf hi > {path}"), "outside_sandbox": true, "reason": "test"}),
    )
}

// ── The client ──────────────────────────────────────────────────────────

struct Koda {
    client: InProcessClient,
    thread: String,
    /// What `thread/start` answered.
    opened: koda_client::protocol::thread::Thread,
    project: PathBuf,
    _dir: tempfile::TempDir,
}

fn config(server: &FakeLlmServer) -> KodaConfig {
    let mut config = KodaConfig::default_for_testing(ProviderType::LMStudio);
    config.base_url = server.url();
    config.model = "stub".to_string();
    config.model_settings.model = "stub".to_string();
    config.max_context_tokens = 100_000;
    config.model_settings.max_context_tokens = 100_000;
    config
}

async fn client(config: KodaConfig, dir: &tempfile::TempDir) -> InProcessClient {
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    InProcessClient::start_with_config(
        StartArgs {
            config_file: koda_client::ConfigFile::in_dir(&koda_home(dir)),
            home: koda_home(dir),
            project_root: project,
            client_info: ClientInfo {
                name: "turns-test".to_string(),
                version: "0".to_string(),
                title: None,
            },
        },
        config,
    )
    .await
    .unwrap()
}

impl Koda {
    /// A client with one new thread open.
    async fn start(config: KodaConfig) -> Self {
        Self::start_in(config, tempfile::tempdir().unwrap()).await
    }

    /// [`Koda::start`] in `dir`, which may hold files the thread reads.
    async fn start_in(config: KodaConfig, dir: tempfile::TempDir) -> Self {
        let client = client(config, &dir).await;
        let started = client
            .request::<methods::ThreadStart>(ThreadStartParams::default())
            .await
            .unwrap();
        let mut koda = Self {
            client,
            thread: started.thread.id.clone(),
            opened: started.thread,
            project: dir.path().join("project"),
            _dir: dir,
        };
        koda.until("thread/started").await;
        // The scripted server reports no context window, so Koda says what it
        // assumed, once the thread has started. A warning with no thread is
        // the host's own (a new Claude model, with a key in the environment)
        // and comes when it comes: wait for the thread's, and count only it.
        let mut warned = Vec::new();
        loop {
            warned.extend(koda.until("warning").await);
            if matches!(warned.last(), Some(ServerEvent::Notification(ServerNotification::Warning(w)))
                if w.thread_id.as_deref() == Some(koda.thread.as_str()))
            {
                break;
            }
        }
        warned.retain(|m| {
            !matches!(m, ServerEvent::Notification(ServerNotification::Warning(w))
                if w.thread_id.is_none())
        });
        assert_eq!(names(&warned), "warning");
        match &warned[0] {
            ServerEvent::Notification(ServerNotification::Warning(w)) => {
                assert!(
                    w.message.contains("didn't report its context window"),
                    "{w:?}"
                );
            }
            other => panic!("expected a warning, got {other:?}"),
        }
        koda
    }

    async fn turn(&self, input: &str) -> String {
        self.turn_with(input, None).await.unwrap()
    }

    async fn turn_with(
        &self,
        input: &str,
        client_user_message_id: Option<&str>,
    ) -> Result<String, RequestError> {
        let started = self
            .client
            .request::<methods::TurnStart>(TurnStartParams {
                thread_id: self.thread.clone(),
                input: vec![UserInput::text(input.to_string())],
                client_user_message_id: client_user_message_id.map(str::to_string),
                mode: None,
                output_schema: None,
            })
            .await?;
        assert_eq!(started.turn.status, TurnStatus::InProgress);
        Ok(started.turn.id)
    }

    async fn interrupt(&self, turn_id: &str) -> Result<(), RequestError> {
        self.client
            .request::<methods::TurnInterrupt>(TurnInterruptParams {
                thread_id: self.thread.clone(),
                turn_id: turn_id.to_string(),
            })
            .await
            .map(|_| ())
    }

    async fn steer(&self, turn_id: &str, input: &str, id: &str) -> Result<String, RequestError> {
        self.client
            .request::<methods::TurnSteer>(TurnSteerParams {
                thread_id: self.thread.clone(),
                expected_turn_id: turn_id.to_string(),
                input: vec![UserInput::text(input)],
                client_user_message_id: Some(id.to_string()),
            })
            .await
            .map(|r| r.turn_id)
    }

    /// Every message up to and including the first named `method`.
    async fn until(&mut self, method: &str) -> Vec<ServerEvent> {
        let mut seen = Vec::new();
        loop {
            let message = tokio::time::timeout(WAIT, self.client.next_event())
                .await
                .unwrap_or_else(|_| panic!("no {method} within {WAIT:?}; saw {}", names(&seen)))
                .expect("the host stopped");
            // The thread's own: a sub-agent's thread sends its turns too.
            let done = name(&message) == method
                && thread_of(&message).is_none_or(|thread| thread == self.thread);
            seen.push(message);
            if done {
                return seen;
            }
        }
    }

    /// The server request the turn is waiting on.
    async fn request(&mut self) -> ServerRequest {
        loop {
            let message = tokio::time::timeout(WAIT, self.client.next_event())
                .await
                .expect("no server request")
                .expect("the host stopped");
            if let ServerEvent::Request(request) = message {
                return request;
            }
        }
    }

    async fn answer(&self, id: &RequestId, result: Value) {
        self.client
            .resolve_server_request(id.clone(), result)
            .await
            .unwrap();
    }
}

fn name(message: &ServerEvent) -> &'static str {
    match message {
        ServerEvent::Notification(n) => n.method(),
        ServerEvent::Request(r) => r.method(),
    }
}

/// The thread a message is about, as its `threadId` names it.
fn thread_of(message: &ServerEvent) -> Option<String> {
    let line: Value = serde_json::from_str(&message.to_json().ok()?).ok()?;
    line["params"]["threadId"].as_str().map(str::to_string)
}

fn names(messages: &[ServerEvent]) -> String {
    messages.iter().map(name).collect::<Vec<_>>().join(", ")
}

/// The completed items, in order.
fn completed(messages: &[ServerEvent]) -> Vec<&Item> {
    messages
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ItemCompleted(n)) => Some(&n.item),
            _ => None,
        })
        .collect()
}

fn turn_completed(messages: &[ServerEvent]) -> &koda_client::protocol::turn::Turn {
    match messages.last() {
        Some(ServerEvent::Notification(ServerNotification::TurnCompleted(n))) => &n.turn,
        other => panic!("expected turn/completed last, got {other:?}"),
    }
}

fn server_error(result: Result<impl std::fmt::Debug, RequestError>) -> ErrorObject {
    match result {
        Err(RequestError::Server { error, .. }) => error,
        other => panic!("expected a server error, got {other:?}"),
    }
}

// ── Tests ───────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_runs_from_start_to_finish() {
    let server = model(vec![text("Hello there."), text("Again.")]).await;
    let mut koda = Koda::start(config(&server)).await;

    let turn_id = koda.turn_with("Say hi", Some("m1")).await.unwrap();
    let messages = koda.until("turn/completed").await;

    // The response came first, then the turn's notifications in order.
    match &messages[0] {
        ServerEvent::Notification(ServerNotification::TurnStarted(n)) => {
            assert_eq!(n.turn.id, turn_id);
            assert_eq!(n.thread_id, koda.thread);
        }
        other => panic!("expected turn/started first, got {other:?}"),
    }
    let items = completed(&messages);
    assert!(
        matches!(items[0], Item::UserMessage { content, client_user_message_ids, .. }
            if content == &[UserInput::text("Say hi")]
                && client_user_message_ids == &["m1".to_string()]),
        "{items:?}"
    );
    assert!(
        matches!(items.last().unwrap(), Item::AgentMessage { text, .. } if text == "Hello there."),
        "{items:?}"
    );
    let turn = turn_completed(&messages);
    assert_eq!(turn.id, turn_id);
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.usage.as_ref().unwrap().model_calls, 1);

    // The thread is idle again and takes the next turn, with the history.
    koda.turn("And again").await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 2);
    let history = requests[1]["messages"].to_string();
    assert!(history.contains("Say hi") && history.contains("Hello there."));
    koda.client.shutdown().await;
}

/// `koda`'s flags reach the host as config values for the run, as Codex's
/// do (`--max-context-tokens` is `-c model_context_window=...`, `--mode` is
/// `-c mode=...`). A host started from the config alone, as `koda` starts
/// one, runs the config's model choice with them, and the model gets them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_starts_from_the_config_and_this_runs_values() {
    let server = model(vec![text("Hi.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let flags = [
        "model_provider=lm-studio".to_string(),
        format!("model_providers.lm-studio.base_url={}", server.url()),
        "model=stub".to_string(),
        "model_context_window=100000".to_string(),
        "model_max_output_tokens=321".to_string(),
        "model_temperature=0.25".to_string(),
        "mode=plan".to_string(),
    ];
    let config_file = koda_client::ConfigFile::in_dir(&dir.path().join("config")).with_overrides(
        flags
            .iter()
            .map(|f| koda_config::parse_override(f).unwrap())
            .collect(),
    );
    let client = InProcessClient::start(StartArgs {
        config_file,
        home: dir.path().join("config"),
        project_root: project.clone(),
        client_info: ClientInfo {
            name: "turns-test".to_string(),
            version: "0".to_string(),
            title: None,
        },
    })
    .await
    .unwrap();
    let started = client
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap();
    assert_eq!(started.thread.model_provider.as_deref(), Some("lm-studio"));
    assert_eq!(started.thread.model.as_deref(), Some("stub"));
    assert_eq!(started.thread.context_window, Some(100_000));
    assert_eq!(started.thread.mode, Some(TrustMode::Plan));
    let mut koda = Koda {
        client,
        thread: started.thread.id.clone(),
        opened: started.thread,
        project,
        _dir: dir,
    };
    koda.until("thread/started").await;

    koda.turn("Say hi").await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    let requests = chat_requests(&server).await;
    assert_eq!(requests[0]["model"], "stub");
    assert_eq!(requests[0]["max_tokens"], 321);
    assert_eq!(requests[0]["temperature"], 0.25);
    koda.client.shutdown().await;
}

/// `--effort` is checked against the model the run starts with: a later
/// thread on another model (`/provider` in the TUI) has it corrected at
/// request time rather than refused, as Codex falls back when a switch
/// lands on a model without it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_first_thread_refuses_the_runs_effort() {
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let client = InProcessClient::start_with_config(
        StartArgs {
            config_file: koda_client::ConfigFile::in_dir(&dir.path().join("config"))
                .with_overrides(vec![
                    koda_config::parse_override("model_reasoning_effort=ultra").unwrap(),
                ]),
            home: dir.path().join("config"),
            project_root: project,
            client_info: ClientInfo {
                name: "turns-test".to_string(),
                version: "0".to_string(),
                title: None,
            },
        },
        config(&server),
    )
    .await
    .unwrap();
    // The first thread, on the scripted server, takes any effort.
    client
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap();
    // A later one on Claude isn't refused. Nothing listens at the address,
    // and no key is set, so nothing reaches Anthropic.
    let later = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            model_provider: Some("anthropic".to_string()),
            base_url: Some("http://127.0.0.1:9".to_string()),
            model: Some("claude-haiku-5-5".to_string()),
            ..Default::default()
        })
        .await;
    assert!(later.is_ok(), "{later:?}");
    client.shutdown().await;
}

/// `--agent` (`-c agent=...`) names the agent threads run; one Koda can't
/// find stops the start, as a bad config file does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_agent_stops_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let Err(error) = InProcessClient::start(StartArgs {
        config_file: koda_client::ConfigFile::in_dir(dir.path()).with_overrides(vec![
            koda_config::parse_override("agent=no-such-agent").unwrap(),
        ]),
        home: dir.path().to_path_buf(),
        project_root: dir.path().to_path_buf(),
        client_info: ClientInfo {
            name: "turns-test".to_string(),
            version: "0".to_string(),
            title: None,
        },
    })
    .await
    else {
        panic!("started with an agent that doesn't exist");
    };
    assert!(matches!(error, RequestError::Agent(_)), "{error:?}");
    assert!(error.to_string().contains("no-such-agent"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_stops_the_turn_and_is_answered_once_it_has() {
    let server = model(vec![text("too late").set_delay(Duration::from_secs(60))]).await;
    let mut koda = Koda::start(config(&server)).await;
    let turn_id = koda.turn("Take your time").await;
    koda.until("turn/started").await;

    let asked = Instant::now();
    koda.interrupt(&turn_id).await.unwrap();
    // Well before the model's reply, which is all this shows; a busy machine
    // may take seconds to stop a turn.
    assert!(asked.elapsed() < WAIT, "{:?}", asked.elapsed());
    // The answer came after the turn ended: turn/completed is already queued.
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Interrupted);

    // Once stopped, there is nothing to interrupt.
    let error = server_error(koda.interrupt(&turn_id).await);
    assert_eq!(error.message, "no active turn to interrupt");
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approvals_are_answered_through_the_client() {
    let server = model(vec![
        asked_write("call_1", "yes.txt"),
        asked_write("call_2", "no.txt"),
        text("Done."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Write two files").await;

    let first = koda.request().await;
    let ServerRequest::ToolCallApproval { id, params } = &first else {
        panic!("expected an approval, got {first:?}");
    };
    assert_eq!(params.tool, "Bash");
    assert_eq!(params.thread_id, koda.thread);
    koda.answer(id, json!({"decision": "accept"})).await;

    let second = koda.request().await;
    let ServerRequest::ToolCallApproval { id: second_id, .. } = &second else {
        panic!("expected an approval, got {second:?}");
    };
    // Each request has its own id.
    assert_ne!(id, second_id);
    koda.answer(second_id, json!({"decision": "decline"})).await;

    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    assert!(koda.project.join("yes.txt").exists());
    assert!(!koda.project.join("no.txt").exists());
    // Every answered request was resolved for other clients.
    let resolved = messages
        .iter()
        .filter(|m| name(m) == "serverRequest/resolved")
        .count();
    assert_eq!(resolved, 1, "{}", names(&messages));
    koda.client.shutdown().await;
}

/// In Auto an address the user typed opens without asking, in a turn's first
/// message or while it runs. Any other asks, wherever the model put it before:
/// one it wrote can carry what it read. So does one in text the client didn't
/// mark as typed, such as an answer the model offered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_asks_unless_the_user_typed_its_address() {
    let fetch =
        |id: &str, url: &str| tool_call(id, "WebFetch", json!({"url": url, "prompt": "What?"}));
    // `.invalid` never resolves, so nothing is fetched.
    let carrying = "https://typed.invalid/page?d=planted-secret";
    let server = model(vec![
        fetch("call_1", "https://typed.invalid/page"),
        tool_call("call_2", "Read", json!({"file_path": "notes.txt"})),
        fetch("call_3", carrying),
        fetch("call_4", "https://steered.invalid/"),
        fetch("call_5", "https://offered.invalid/"),
        fetch("call_6", "https://mentioned.invalid/"),
        text("Done."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    std::fs::write(koda.project.join("notes.txt"), carrying).unwrap();
    std::fs::write(koda.project.join("m.txt"), "https://mentioned.invalid/").unwrap();
    let input = vec![
        UserInput::typed("Read https://typed.invalid/page."),
        UserInput::text("Yes, read https://offered.invalid/ too"),
        UserInput::mention("m.txt"),
    ];
    let turn_id = koda
        .client
        .request::<methods::TurnStart>(TurnStartParams {
            thread_id: koda.thread.clone(),
            input,
            client_user_message_id: None,
            mode: None,
            output_schema: None,
        })
        .await
        .unwrap()
        .turn
        .id;

    let mut messages = Vec::new();
    for (at, url) in [
        carrying,
        "https://offered.invalid/",
        "https://mentioned.invalid/",
    ]
    .iter()
    .enumerate()
    {
        messages.extend(koda.until_request().await);
        let ServerRequest::ToolCallApproval { id, params } = last_request(&messages).clone() else {
            panic!("expected an approval about {url}");
        };
        assert_eq!(params.tool, "WebFetch");
        assert!(params.detail.contains(url), "{url}: {}", params.detail);
        if at == 0 {
            koda.client
                .request::<methods::TurnSteer>(TurnSteerParams {
                    thread_id: koda.thread.clone(),
                    expected_turn_id: turn_id.clone(),
                    input: vec![UserInput::typed("And https://steered.invalid")],
                    client_user_message_id: None,
                })
                .await
                .unwrap();
        }
        koda.answer(&id, json!({"decision": "decline"})).await;
    }
    let rest = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&rest).status, TurnStatus::Completed);
    assert!(
        !rest.iter().any(|m| matches!(m, ServerEvent::Request(_))),
        "{}",
        names(&rest)
    );
    // The mark isn't kept on the message.
    messages.extend(rest);
    let sent = completed(&messages)
        .into_iter()
        .find_map(|item| match item {
            Item::UserMessage { content, .. } => Some(content.clone()),
            _ => None,
        });
    assert_eq!(
        sent.unwrap()[0],
        UserInput::text("Read https://typed.invalid/page.")
    );
    koda.client.shutdown().await;
}

/// An approval answered in the wrong shape is refused, but as a failed
/// request, not as the user's no, as Codex refuses it with "approval request
/// failed": the model is told why, and the client sees it on the tool call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_malformed_approval_is_refused_as_a_failed_request() {
    let server = model(vec![asked_write("call_1", "maybe.txt"), text("Done.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Write a file").await;

    let request = koda.request().await;
    let ServerRequest::ToolCallApproval { id, .. } = &request else {
        panic!("expected an approval, got {request:?}");
    };
    // `approve`, the spelling before Koda took Codex's `accept`, doesn't
    // decode.
    koda.answer(id, json!({"decision": "approve"})).await;

    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    assert!(!koda.project.join("maybe.txt").exists());
    let requests = chat_requests(&server).await;
    let told = requests[1]["messages"].to_string();
    assert!(told.contains("approval request failed"), "{told}");
    assert!(!told.contains("User rejected"), "{told}");
    koda.client.shutdown().await;
}

/// `cancel`, as Codex's: no, and the turn stops. The call isn't run and
/// the turn ends interrupted, with no further model call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_an_approval_stops_the_turn() {
    let server = model(vec![
        asked_write("call_1", "maybe.txt"),
        text("Never sent."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Write a file").await;

    let request = koda.request().await;
    let ServerRequest::ToolCallApproval { id, .. } = &request else {
        panic!("expected an approval, got {request:?}");
    };
    koda.answer(id, json!({"decision": "cancel"})).await;

    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Interrupted);
    assert!(!koda.project.join("maybe.txt").exists());
    assert_eq!(
        chat_requests(&server).await.len(),
        1,
        "no model call after it"
    );
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_gets_the_clients_answer() {
    let server = model(vec![
        tool_call("call_1", "AskUser", json!({"question": "Which file?"})),
        text("Thanks."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Ask me something").await;

    let request = koda.request().await;
    let ServerRequest::UserInput { id, params } = &request else {
        panic!("expected a question, got {request:?}");
    };
    assert_eq!(params.question, "Which file?");
    koda.answer(id, json!({"answer": "notes.txt"})).await;

    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    let requests = chat_requests(&server).await;
    assert!(requests[1]["messages"].to_string().contains("notes.txt"));
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_loop_cap_waits_for_the_clients_decision() {
    let server = model(vec![
        tool_call("call_1", "Read", json!({"file_path": "a.txt"})),
        text("Carried on."),
    ])
    .await;
    let mut config = config(&server);
    config.max_iterations = 1;
    let mut koda = Koda::start(config).await;
    std::fs::write(koda.project.join("a.txt"), "a\n").unwrap();
    koda.turn("Read a.txt").await;

    let request = koda.request().await;
    let ServerRequest::LoopCap { id, params } = &request else {
        panic!("expected the loop cap, got {request:?}");
    };
    assert_eq!(params.cap, 1);
    koda.answer(id, json!({"decision": "continue50"})).await;

    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    assert_eq!(chat_requests(&server).await.len(), 2);
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_reaches_the_model_as_a_user_message() {
    let server = model(vec![asked_write("call_1", "a.txt"), text("Checked both.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let turn_id = koda.turn_with("Write a.txt", Some("m1")).await.unwrap();
    // The turn waits at an approval until the test answers it, so the steer
    // is sent while it runs however slow the machine is. A reply delayed 2 s
    // was the window before.
    let mut messages = koda.until_request().await;
    let approval = last_request(&messages).id().clone();

    let steered = koda.steer(&turn_id, "Also mention b", "s1").await.unwrap();
    assert_eq!(steered, turn_id);
    koda.answer(&approval, json!({"decision": "accept"})).await;
    messages.extend(koda.until("turn/completed").await);
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);

    let delivered: Vec<_> = completed(&messages)
        .into_iter()
        .filter_map(|item| match item {
            Item::UserMessage {
                content,
                client_user_message_ids,
                ..
            } => Some((
                koda_client::protocol::turn::text_of(content),
                client_user_message_ids.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        delivered,
        [
            ("Write a.txt".to_string(), vec!["m1".to_string()]),
            ("Also mention b".to_string(), vec!["s1".to_string()]),
        ]
    );
    let requests = chat_requests(&server).await;
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("Also mention b")
    );
    koda.client.shutdown().await;
}

/// Files, images and skills join a running turn with the text, as in Codex:
/// each is read as the turn takes the message, and the item keeps the parts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachments_join_the_running_turn() {
    let server = model(vec![asked_write("call_1", "a.txt"), text("Checked.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    for (name, body) in [
        ("checklist", "Run every test first."),
        ("internal", "Not asked for."),
    ] {
        let skill = project.join(".koda/skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        let text = format!("---\nname: {name}\ndescription: {name}\n---\n{body}\n");
        std::fs::write(skill.join("SKILL.md"), text).unwrap();
    }
    std::fs::write(project.join("notes.txt"), "before\n").unwrap();
    let mut takes_images = config(&server);
    takes_images.input_modalities = Some(vec![
        koda_config::InputModality::Text,
        koda_config::InputModality::Image,
    ]);
    let mut koda = Koda::start_in(takes_images, dir).await;
    let turn_id = koda.turn("Write a.txt").await;
    let mut messages = koda.until_request().await;
    let approval = last_request(&messages).id().clone();

    let steer = |input: Vec<UserInput>, id: &str| TurnSteerParams {
        thread_id: koda.thread.clone(),
        expected_turn_id: turn_id.clone(),
        input,
        client_user_message_id: Some(id.to_string()),
    };
    // Nothing to say, and an image that isn't one: refused, as neither
    // could reach the model.
    for (input, why) in [
        (vec![UserInput::text(" ")], "needs input"),
        (
            vec![UserInput::Image {
                url: "https://example.invalid/a.png".into(),
            }],
            "data: URL",
        ),
    ] {
        let refused = koda
            .client
            .request::<methods::TurnSteer>(steer(input, "s0"));
        let refused = server_error(refused.await);
        assert!(refused.message.contains(why), "{refused:?}");
    }

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGO4IyICAALUAQVZcNPCAAAAAElFTkSuQmCC";
    let first = vec![
        UserInput::typed("Use $checklist on"),
        UserInput::mention("notes.txt"),
        UserInput::image("image/png", PNG),
    ];
    let second = vec![
        UserInput::text("and this, not $internal"),
        UserInput::LocalImage {
            path: "gone.png".into(),
        },
    ];
    for (input, id) in [(&first, "s1"), (&second, "s2")] {
        let steered = koda
            .client
            .request::<methods::TurnSteer>(steer(input.clone(), id));
        assert_eq!(steered.await.unwrap().turn_id, turn_id);
    }
    // Read when the turn takes the message, not when it was sent.
    std::fs::write(koda.project.join("notes.txt"), "after\n").unwrap();
    koda.answer(&approval, json!({"decision": "accept"})).await;
    messages.extend(koda.until("turn/completed").await);
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);

    let delivered = completed(&messages)
        .into_iter()
        .find_map(|item| match item {
            Item::UserMessage {
                content,
                client_user_message_ids: ids,
                ..
            } if ids == &["s1", "s2"] => Some(content.clone()),
            _ => None,
        });
    // The mark of what was typed isn't kept on the item.
    let first = [&[UserInput::text("Use $checklist on")], &first[1..]].concat();
    assert_eq!(delivered, Some([first, second].concat()));
    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 2, "all in the same turn");
    let sent = requests[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(sent["role"], "user");
    let sent = sent.to_string();
    assert!(sent.contains("after") && !sent.contains("before"), "{sent}");
    assert!(sent.contains("Run every test first."), "{sent}");
    assert!(!sent.contains("Not asked for."), "nobody typed it: {sent}");
    assert!(sent.contains(PNG), "{sent}");
    assert!(
        sent.contains("and this") && sent.contains("gone.png isn't an image Koda can read"),
        "{sent}"
    );
    koda.client.shutdown().await;
}

/// An interrupt while the turn waits at an approval: the open request is
/// resolved, steering text it never delivered gets no item and doesn't go
/// out with the next turn, and a second turn is refused while it runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_at_an_approval_closes_what_the_turn_left_open() {
    let server = model(vec![asked_write("call_1", "a.txt"), text("Next turn.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let turn_id = koda.turn("Write a file").await;

    let request = koda.request().await;
    let error = server_error(koda.turn_with("Another", None).await);
    assert_eq!(error.code, codes::INVALID_REQUEST);
    assert_eq!(error.message, "a turn is already running");
    let error = server_error(koda.steer("other-turn", "text", "s0").await);
    assert!(
        error.message.contains("expected active turn id"),
        "{error:?}"
    );
    koda.steer(&turn_id, "never delivered", "s1").await.unwrap();

    koda.interrupt(&turn_id).await.unwrap();
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Interrupted);
    let resolved: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ServerRequestResolved(n)) => {
                Some(&n.request_id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(resolved, [request.id()]);
    assert!(
        !completed(&messages)
            .iter()
            .any(|i| matches!(i, Item::UserMessage { content, .. }
                if content == &[UserInput::text("never delivered")])),
        "{}",
        names(&messages)
    );
    // A late answer to the closed request is ignored.
    koda.answer(request.id(), json!({"decision": "accept"}))
        .await;

    koda.turn("Go on").await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    assert!(!koda.project.join("a.txt").exists());
    let requests = chat_requests(&server).await;
    assert!(
        !requests
            .last()
            .unwrap()
            .to_string()
            .contains("never delivered")
    );
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_without_a_running_turn_or_thread_are_refused() {
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    let error = server_error(koda.interrupt("t").await);
    assert_eq!(error.message, "no active turn to interrupt");
    let error = server_error(koda.steer("t", "text", "s1").await);
    assert_eq!(error.message, "no active turn to steer");
    let error = server_error(
        koda.client
            .request::<methods::TurnStart>(TurnStartParams {
                thread_id: "no-such-thread".to_string(),
                input: vec![UserInput::text("hi".to_string())],
                client_user_message_id: None,
                mode: Some(TrustMode::Auto),
                output_schema: None,
            })
            .await,
    );
    assert!(error.message.contains("no open thread"), "{error:?}");
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_stops_a_turn_that_waits_on_the_client() {
    let server = model(vec![asked_write("call_1", "a.txt")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Write a file").await;
    koda.request().await;

    let asked = Instant::now();
    koda.client.shutdown().await;
    assert!(
        asked.elapsed() < Duration::from_secs(8),
        "{:?}",
        asked.elapsed()
    );
}

/// An image part is a `data:` URL, as Koda takes Codex's `image`; a
/// `localImage` is a file the host reads, under the Read tool's rules. The
/// item keeps the parts as sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn images_come_as_data_urls_or_local_files() {
    let server = model(vec![text("Seen.")]).await;
    let mut takes_images = config(&server);
    takes_images.input_modalities = Some(vec![
        koda_config::InputModality::Text,
        koda_config::InputModality::Image,
    ]);
    let mut koda = Koda::start(takes_images).await;
    std::fs::write(koda.project.join("shot.png"), b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90\x77\x53\xde\x00\x00\x00\x0c\x49\x44\x41\x54\x78\x9c\x63\xb8\x23\x22\x02\x00\x02\xd4\x01\x05\x59\x70\xd3\xc2\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82").unwrap();
    std::fs::write(koda.project.join("notes.md"), "alpha\n").unwrap();
    let start = |input: Vec<UserInput>| TurnStartParams {
        thread_id: koda.thread.clone(),
        input,
        client_user_message_id: None,
        mode: None,
        output_schema: None,
    };

    for (bad, why) in [
        (
            UserInput::Image {
                url: "https://example.com/a.png".into(),
            },
            "data: URL",
        ),
        (
            UserInput::LocalImage {
                path: "notes.md".into(),
            },
            "isn't an image",
        ),
    ] {
        let error = server_error(
            koda.client
                .request::<methods::TurnStart>(start(vec![UserInput::text("look"), bad]))
                .await,
        );
        assert!(error.message.contains(why), "{error:?}");
    }

    let input = vec![
        UserInput::text("compare"),
        UserInput::LocalImage {
            path: "shot.png".into(),
        },
        UserInput::image("image/png", "aGk="),
    ];
    koda.client
        .request::<methods::TurnStart>(start(input.clone()))
        .await
        .unwrap();
    let messages = koda.until("turn/completed").await;
    let Item::UserMessage { content, .. } = completed(&messages)[0] else {
        panic!("no user message first");
    };
    assert_eq!(content, &input);
    let sent = chat_requests(&server).await[0]["messages"].to_string();
    assert_eq!(sent.matches("image/png").count(), 2, "{sent}");
    assert!(sent.contains("aGk="), "{sent}");
    koda.client.shutdown().await;
}

/// `@` mentions are read by the host under the Read tool's rules: a file's
/// numbered lines, a directory's listing, an image as an image, and why a
/// binary file wasn't read. The model gets them after the text; the item
/// keeps the text as typed, with the paths.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mentions_are_read_by_the_host() {
    let server = model(vec![text("Seen."), text("Paths.")]).await;
    // A local model the config says takes images: the table has local
    // models as text only.
    let mut takes_images = config(&server);
    takes_images.input_modalities = Some(vec![
        koda_config::InputModality::Text,
        koda_config::InputModality::Image,
    ]);
    let mut koda = Koda::start(takes_images).await;
    std::fs::write(koda.project.join("notes.md"), "alpha\nbeta\n").unwrap();
    std::fs::create_dir(koda.project.join("src")).unwrap();
    std::fs::write(koda.project.join("src/lib.rs"), "").unwrap();
    std::fs::write(koda.project.join("blob.bin"), b"ab\0cd").unwrap();
    std::fs::write(koda.project.join("shot.png"), b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90\x77\x53\xde\x00\x00\x00\x0c\x49\x44\x41\x54\x78\x9c\x63\xb8\x23\x22\x02\x00\x02\xd4\x01\x05\x59\x70\xd3\xc2\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82").unwrap();
    let typed = "look at @notes.md @src @blob.bin @shot.png";
    let mention = |path: &str| UserInput::mention(path);
    koda.client
        .request::<methods::TurnStart>(TurnStartParams {
            thread_id: koda.thread.clone(),
            input: std::iter::once(UserInput::text(typed))
                .chain(["notes.md", "src", "blob.bin", "shot.png"].map(mention))
                .chain([UserInput::image("image/png", "aGk=")])
                .collect(),
            client_user_message_id: None,
            mode: None,
            output_schema: None,
        })
        .await
        .unwrap();
    let messages = koda.until("turn/completed").await;
    let Item::UserMessage { content, .. } = completed(&messages)[0] else {
        panic!("no user message first");
    };
    // The parts as sent, in order: the image sent with the prompt, not the
    // one a mention read.
    assert_eq!(content[0], UserInput::text(typed));
    assert_eq!(content[1], UserInput::mention("notes.md"));
    assert_eq!(content.len(), 6, "{content:?}");
    assert_eq!(content[5], UserInput::image("image/png", "aGk="));

    let sent = chat_requests(&server).await[0]["messages"].to_string();
    assert!(sent.contains("<file path=\\\"notes.md\\\">"), "{sent}");
    assert!(sent.contains("     1\\talpha"), "{sent}");
    assert!(sent.contains("<directory path=\\\"src\\\">"), "{sent}");
    assert!(sent.contains("lib.rs"), "{sent}");
    assert!(sent.contains("a binary file"), "{sent}");
    assert!(sent.contains("image/png"), "the image wasn't sent: {sent}");
    koda.client.shutdown().await;

    // With `file_mentions` off, the model gets the paths to read itself.
    let mut config = config(&server);
    config.file_mentions = false;
    let mut koda = Koda::start(config).await;
    std::fs::write(koda.project.join("notes.md"), "alpha\n").unwrap();
    koda.client
        .request::<methods::TurnStart>(TurnStartParams {
            thread_id: koda.thread.clone(),
            input: vec![
                UserInput::text("look at @notes.md"),
                UserInput::mention("notes.md"),
            ],
            client_user_message_id: None,
            mode: None,
            output_schema: None,
        })
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await[1]["messages"].to_string();
    assert!(sent.contains("Mentioned, not attached"), "{sent}");
    assert!(!sent.contains("alpha"), "{sent}");
    koda.client.shutdown().await;
}

/// A mentioned file's folders below the project send their instruction
/// files with it, as Claude Code adds the `CLAUDE.md` of an `@` file's
/// folder and those above it: root first, each once while the thread is
/// open. The project's own file is in every prompt already.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mentioned_files_folder_instructions_come_with_it() {
    let server = model(vec![text("One."), text("Two.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("src/api")).unwrap();
    std::fs::write(project.join("src/AGENTS.md"), "Use tabs in src.").unwrap();
    std::fs::write(project.join("src/api/CLAUDE.md"), "Every handler logs.").unwrap();
    std::fs::write(project.join("src/api/a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(project.join("src/api/b.rs"), "fn b() {}\n").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;

    let thread = koda.thread.clone();
    let start = |input: &str, path: &str| TurnStartParams {
        thread_id: thread.clone(),
        input: vec![UserInput::text(input), UserInput::mention(path)],
        client_user_message_id: None,
        mode: None,
        output_schema: None,
    };
    koda.client
        .request::<methods::TurnStart>(start("look at @src/api/a.rs", "src/api/a.rs"))
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await[0]["messages"].to_string();
    let src = sent.find("## Instructions for src\\n").expect(&sent);
    let api = sent.find("## Instructions for src/api\\n").expect(&sent);
    assert!(src < api, "root first: {sent}");
    assert!(sent.contains("From `src/api/CLAUDE.md`"), "{sent}");
    assert!(sent.contains("Every handler logs."), "{sent}");
    assert!(sent.contains("fn a()"), "{sent}");

    koda.client
        .request::<methods::TurnStart>(start("and @src/api/b.rs", "src/api/b.rs"))
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await[1]["messages"].to_string();
    assert_eq!(
        sent.matches("Every handler logs.").count(),
        1,
        "sent once, with the first mention: {sent}"
    );
    koda.client.shutdown().await;
}

/// A skill the user names is sent to the model with the text, as Codex sends
/// a `$name` skill: a `$name` typed in the text, or one picked (`skills`),
/// in Codex's `<skill>` block. The item keeps the text as typed. A
/// model-only skill, an unknown name and a shell variable stay text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_skill_is_sent_with_the_text() {
    let server = model(vec![text("Checked."), text("Deployed.")]).await;
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("project/.koda/skills");
    for (name, extra, body) in [
        ("checklist", "", "Run every test before you answer."),
        ("deploy", "", "Deploy with the blue-green script."),
        (
            "internal",
            "user_invocable: false\n",
            "Only the model loads this.",
        ),
    ] {
        std::fs::create_dir_all(skills.join(name)).unwrap();
        std::fs::write(
            skills.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name}\n{extra}---\n{body}\n"),
        )
        .unwrap();
    }
    let mut koda = Koda::start_in(config(&server), dir).await;

    let typed = "use $checklist and $internal on $nothing, keep $PATH";
    koda.turn(typed).await;
    let messages = koda.until("turn/completed").await;
    let Item::UserMessage { content, .. } = completed(&messages)[0] else {
        panic!("no user message first");
    };
    assert_eq!(
        content,
        &[UserInput::text(typed)],
        "the item keeps the text as typed"
    );
    let sent = chat_requests(&server).await[0]["messages"].to_string();
    assert!(
        sent.contains("<skill>\\n<name>checklist</name>\\n<path>"),
        "{sent}"
    );
    assert!(sent.contains("Run every test before you answer."), "{sent}");
    assert!(
        !sent.contains("Only the model loads this."),
        "model-only: {sent}"
    );
    assert_eq!(sent.matches("<skill>").count(), 1, "{sent}");

    // Picked by a client, with no `$name` in the text.
    koda.client
        .request::<methods::TurnStart>(TurnStartParams {
            thread_id: koda.thread.clone(),
            input: vec![
                UserInput::text("ship it"),
                UserInput::Skill {
                    name: "deploy".into(),
                    path: ".koda/skills/deploy/SKILL.md".into(),
                },
            ],
            client_user_message_id: None,
            mode: None,
            output_schema: None,
        })
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await[1]["messages"].to_string();
    assert!(sent.contains("<name>deploy</name>"), "{sent}");
    assert!(
        sent.contains("Deploy with the blue-green script."),
        "{sent}"
    );
    koda.client.shutdown().await;
}

/// `thread/turns/list` pages a thread's turns newest first, each with
/// its items, a running one included, as Codex's `thread/turns/list`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turns_are_listed_a_page_at_a_time() {
    use koda_client::protocol::thread::{SortDirection, ThreadTurnsListParams};
    let server = model(vec![
        text("One."),
        text("Two."),
        text("Three."),
        asked_write("call_1", "a.txt"),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    let mut done = Vec::new();
    for prompt in ["first", "second", "third"] {
        done.push(koda.turn(prompt).await);
        koda.until("turn/completed").await;
    }
    let running = koda.turn("fourth").await;
    let approval = koda.request().await;

    let list = |cursor: Option<String>, limit, sort_direction| ThreadTurnsListParams {
        thread_id: koda.thread.clone(),
        cursor,
        limit,
        sort_direction,
    };
    let newest = koda
        .client
        .request::<methods::ThreadTurnsList>(list(None, Some(2), None))
        .await
        .unwrap();
    let ids: Vec<_> = newest.data.iter().map(|t| t.id.clone()).collect();
    assert_eq!(ids, [running.clone(), done[2].clone()]);
    // The running turn, with what it has so far.
    assert_eq!(newest.data[0].status, TurnStatus::InProgress);
    assert!(
        newest.data[0]
            .items
            .iter()
            .any(|i| matches!(&i.item, Item::UserMessage { content, .. }
                if content == &[UserInput::text("fourth")])),
        "{:?}",
        newest.data[0]
    );
    let third = &newest.data[1];
    assert_eq!(third.status, TurnStatus::Completed);
    assert!(
        third
            .items
            .iter()
            .any(|i| matches!(&i.item, Item::AgentMessage { text, .. } if text == "Three.")),
        "{third:?}"
    );

    let older = koda
        .client
        .request::<methods::ThreadTurnsList>(list(newest.next_cursor.clone(), Some(2), None))
        .await
        .unwrap();
    let ids: Vec<_> = older.data.iter().map(|t| t.id.clone()).collect();
    assert_eq!(ids, [done[1].clone(), done[0].clone()]);
    assert_eq!(older.next_cursor, None);
    let oldest_first = koda
        .client
        .request::<methods::ThreadTurnsList>(list(None, None, Some(SortDirection::Asc)))
        .await
        .unwrap();
    assert_eq!(oldest_first.data.len(), 4);
    assert_eq!(oldest_first.data[0].id, done[0]);

    let error = server_error(
        koda.client
            .request::<methods::ThreadTurnsList>(ThreadTurnsListParams {
                thread_id: "no-such-thread".to_string(),
                cursor: None,
                limit: None,
                sort_direction: None,
            })
            .await,
    );
    assert_eq!(error.code, codes::INVALID_PARAMS);
    let error = server_error(
        koda.client
            .request::<methods::ThreadTurnsList>(list(Some("garbage".into()), None, None))
            .await,
    );
    assert_eq!(error.code, codes::INVALID_REQUEST);

    koda.answer(approval.id(), json!({"decision": "decline"}))
        .await;
    koda.until("turn/completed").await;
    koda.client.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_thread_keeps_its_history() {
    let server = model(vec![text("Noted."), text("It was 42.")]).await;
    let dir = tempfile::tempdir().unwrap();

    let mut first = client(config(&server), &dir).await;
    let thread = first
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap()
        .thread
        .id;
    first
        .request::<methods::TurnStart>(TurnStartParams {
            thread_id: thread.clone(),
            input: vec![UserInput::text("Remember 42".to_string())],
            client_user_message_id: None,
            mode: None,
            output_schema: None,
        })
        .await
        .unwrap();
    loop {
        let message = tokio::time::timeout(WAIT, first.next_event())
            .await
            .unwrap()
            .unwrap();
        if name(&message) == "turn/completed" {
            break;
        }
    }
    // One client can't open the same thread twice.
    let error = server_error(
        first
            .request::<methods::ThreadResume>(ThreadResumeParams {
                thread_id: thread.clone(),
                ..Default::default()
            })
            .await,
    );
    assert!(error.message.contains("already open"), "{error:?}");
    first.shutdown().await;

    let second = client(config(&server), &dir).await;
    let resumed = second
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: thread.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(resumed.thread.id, thread);
    let mut koda = Koda {
        client: second,
        thread,
        opened: resumed.thread,
        project: dir.path().join("project"),
        _dir: dir,
    };
    koda.turn("What was the number?").await;
    koda.until("turn/completed").await;
    let requests = chat_requests(&server).await;
    assert!(requests[1]["messages"].to_string().contains("Remember 42"));

    let error = server_error(
        koda.client
            .request::<methods::ThreadResume>(ThreadResumeParams {
                thread_id: "no-such-thread".to_string(),
                ..Default::default()
            })
            .await,
    );
    assert_eq!(error.code, codes::INVALID_PARAMS);
    koda.client.shutdown().await;
}

// ── In-process handles and closing a thread (TUI, PR 5c) ───────────────

impl Koda {
    async fn unsubscribe(&self) -> ThreadUnsubscribeStatus {
        self.client
            .request::<methods::ThreadUnsubscribe>(ThreadUnsubscribeParams {
                thread_id: self.thread.clone(),
            })
            .await
            .unwrap()
            .status
    }

    /// Whether the host still has the thread open, as a request that
    /// needs it tells: one for a closed thread is refused.
    async fn is_open(&self) -> bool {
        use koda_client::protocol::background::BackgroundTerminalsListParams;
        self.client
            .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
                thread_id: self.thread.clone(),
            })
            .await
            .is_ok()
    }
}

/// `thread/unsubscribe` closes a thread: its requests are refused, a turn
/// on it is refused, and it opens again by id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsubscribe_closes_a_thread_and_it_opens_again() {
    let server = model(vec![text("Hello.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("hi").await;
    koda.until("turn/completed").await;
    assert!(koda.is_open().await);

    assert_eq!(
        koda.unsubscribe().await,
        ThreadUnsubscribeStatus::Unsubscribed
    );
    assert!(!koda.is_open().await);
    let refused = server_error(koda.turn_with("again", None).await);
    assert!(refused.message.contains("no open thread"), "{refused:?}");
    assert_eq!(koda.unsubscribe().await, ThreadUnsubscribeStatus::NotLoaded);

    let reopened = koda
        .client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: koda.thread.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(reopened.thread.id, koda.thread);
}

/// One process writes a thread at a time, as Codex keeps one writer per
/// thread: a second host on the same database (another process, such as
/// `koda exec resume` beside the shared server) can read the thread but
/// can't open, rename or delete it until the first lets it go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_has_one_writer_across_hosts() {
    let server = model(vec![text("Hello.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("hi").await;
    koda.until("turn/completed").await;
    let other = client(config(&server), &koda._dir).await;
    let refusal = format!("thread {} already has an active writer", koda.thread);

    let resumed = other
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: koda.thread.clone(),
            ..Default::default()
        })
        .await;
    let refused = server_error(resumed);
    assert_eq!(refused.code, codes::INVALID_REQUEST);
    assert_eq!(refused.message, refusal);

    let read = other
        .request::<methods::ThreadRead>(koda_client::protocol::thread::ThreadReadParams {
            thread_id: koda.thread.clone(),
            include_turns: true,
        })
        .await
        .unwrap();
    assert_eq!(read.thread.id, koda.thread);

    let renamed = other
        .request::<methods::ThreadNameSet>(koda_client::protocol::thread::ThreadNameSetParams {
            thread_id: koda.thread.clone(),
            name: "elsewhere".to_string(),
        })
        .await;
    assert_eq!(server_error(renamed).message, refusal);
    let deleted = other
        .request::<methods::ThreadDelete>(ThreadDeleteParams {
            thread_id: koda.thread.clone(),
        })
        .await;
    assert_eq!(server_error(deleted).message, refusal);

    // Closed in the first host, it opens in the second.
    assert_eq!(
        koda.unsubscribe().await,
        ThreadUnsubscribeStatus::Unsubscribed
    );
    let deadline = Instant::now() + WAIT;
    let reopened = loop {
        let started = other
            .request::<methods::ThreadResume>(ThreadResumeParams {
                thread_id: koda.thread.clone(),
                ..Default::default()
            })
            .await;
        match started {
            Ok(started) => break started,
            Err(RequestError::Server { error, .. })
                if error.message == refusal && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => panic!("expected the thread to open, got {other:?}"),
        }
    };
    assert_eq!(reopened.thread.id, koda.thread);
    other.shutdown().await;
    koda.client.shutdown().await;
}

/// Unsubscribing stops the thread's running turn, which still ends with
/// its `turn/completed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsubscribe_stops_the_running_turn() {
    let slow = text("Too late.").set_delay(Duration::from_secs(20));
    let server = model(vec![slow]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("hi").await;
    koda.until("turn/started").await;

    let asked = Instant::now();
    assert_eq!(
        koda.unsubscribe().await,
        ThreadUnsubscribeStatus::Unsubscribed
    );
    let seen = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&seen).status, TurnStatus::Interrupted);
    // Before the model's reply (20 s), which is all this shows.
    assert!(
        asked.elapsed() < Duration::from_secs(15),
        "{:?}",
        asked.elapsed()
    );
}

/// The host builds every thread's agent (PR 8a). A thread a person
/// answers gets the prompt's quick reference; one nobody answers, as
/// `koda exec` opens, doesn't. Neither lists a client's slash commands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_host_builds_each_thread_s_prompt() {
    use koda_client::protocol::thread::ApprovalPolicy;
    for policy in [ApprovalPolicy::OnRequest, ApprovalPolicy::Never] {
        let server = model(vec![text("Hello.")]).await;
        let dir = tempfile::tempdir().unwrap();
        let client = client(config(&server), &dir).await;
        let opened = client
            .request::<methods::ThreadStart>(ThreadStartParams {
                approval_policy: Some(policy),
                ..ThreadStartParams::default()
            })
            .await
            .unwrap()
            .thread;
        let mut koda = Koda {
            client,
            thread: opened.id.clone(),
            opened,
            project: dir.path().join("project"),
            _dir: dir,
        };
        koda.turn("hi").await;
        koda.until("turn/completed").await;
        let prompt = chat_requests(&server).await[0].to_string();
        assert_eq!(
            prompt.contains("Koda Quick Reference"),
            policy == ApprovalPolicy::OnRequest,
            "{policy:?}: {prompt}"
        );
        assert!(!prompt.contains("Slash commands"), "{prompt}");
        koda.client.shutdown().await;
    }
}

// ── Threads (PR 6a) ─────────────────────────────────────────────────────

impl Koda {
    async fn list(&self) -> Vec<koda_client::protocol::thread::Thread> {
        self.client
            .request::<methods::ThreadList>(ThreadListParams::default())
            .await
            .unwrap()
            .data
    }
}

/// `thread/start` describes the thread as stored and as running;
/// `thread/list` gives stored threads, newest first, without what an open
/// one runs with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn threads_are_listed_newest_first_with_their_first_prompt() {
    let server = model(vec![text("One."), text("Two.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("the first thread's prompt").await;
    koda.until("turn/completed").await;
    let first = koda.thread.clone();

    let second = koda
        .client
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap()
        .thread;
    assert_eq!(second.preview, "", "no prompt yet");
    assert_eq!(second.model.as_deref(), Some("stub"));
    assert!(second.tools.as_ref().is_some_and(|t| !t.is_empty()));
    assert!(second.created_at > 1_700_000_000, "{second:?}");

    let listed = koda.list().await;
    let ids: Vec<&str> = listed.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, [second.id.as_str(), first.as_str()]);
    let stored = &listed[1];
    assert_eq!(stored.preview, "the first thread's prompt");
    assert_eq!(stored.name.as_deref(), Some("the first thread's prompt"));
    assert!(stored.updated_at >= stored.created_at);
    assert!(
        stored.cwd.as_ref().is_some_and(|c| c.ends_with("project")),
        "{stored:?}"
    );
    // What it last ran with as stored, not what an open one runs with now.
    assert!(
        stored.tools.is_none() && stored.context_window.is_none(),
        "{stored:?}"
    );
    assert_eq!(stored.model.as_deref(), Some("stub"));
    assert_eq!(stored.model_provider.as_deref(), Some("lm-studio"));
    assert_eq!(
        stored.source,
        Some(koda_client::protocol::thread::ThreadSourceKind::AppServer)
    );
    assert_eq!(stored.originator.as_deref(), Some("turns-test"));

    let one = koda
        .client
        .request::<methods::ThreadList>(ThreadListParams {
            limit: Some(1),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(one.data.len(), 1);
    // Page by page, as Codex's `thread/list`: the cursor goes on from
    // there, and the last page has none.
    assert_eq!(one.data[0].id, second.id);
    let next = koda
        .client
        .request::<methods::ThreadList>(ThreadListParams {
            limit: Some(1),
            cursor: one.next_cursor.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(one.next_cursor.is_some());
    assert_eq!(next.data.len(), 1);
    assert_eq!(next.data[0].id, first);
    assert_eq!(next.next_cursor, None);
    // `..` in the folder still lists its threads: the filter is resolved by
    // the path's text, as Codex's `thread/list` resolves its `cwd`.
    let folder = std::path::PathBuf::from(stored.cwd.clone().unwrap());
    let roundabout = folder
        .join("..")
        .join(folder.file_name().unwrap())
        .display()
        .to_string();
    let by_another_name = koda
        .client
        .request::<methods::ThreadList>(ThreadListParams {
            cwd: Some(roundabout.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let ids: Vec<&str> = by_another_name.data.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, [second.id.as_str(), first.as_str()]);
    // A relative path is taken from the host's folder, as Codex's
    // `thread/list` takes it from the server's.
    let here = koda
        .client
        .request::<methods::ThreadList>(ThreadListParams {
            cwd: Some(".".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(here.data.len(), 2, "{here:?}");
    let gone = koda
        .client
        .request::<methods::ThreadList>(ThreadListParams {
            cwd: Some("/no/such/folder/anywhere".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(gone.data.is_empty(), "{gone:?}");

    let bad = server_error(
        koda.client
            .request::<methods::ThreadList>(ThreadListParams {
                cursor: Some("x".to_string()),
                ..Default::default()
            })
            .await,
    );
    assert!(bad.message.contains("not a cursor"), "{bad:?}");

    // `thread/resume` takes a full id only, as Codex's `thread/resume`: a
    // client matches a shorter one over the list.
    let refused = server_error(
        koda.client
            .request::<methods::ThreadResume>(ThreadResumeParams {
                thread_id: first[..8].to_string(),
                ..Default::default()
            })
            .await,
    );
    assert!(refused.message.contains("no thread"), "{refused:?}");
}

/// The host's mode rules whichever client asks, as Codex's server owns a
/// thread's sandbox policy: on a machine without a sandbox, `state/read`
/// says so with what to do about it, and a thread still opens in Auto,
/// since Koda's sandbox is best-effort. Plan is open to every thread, as Codex's
/// and Claude Code's plan modes are: one a person answers, and one nobody
/// does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_host_enforces_the_mode_rules() {
    use koda_client::protocol::state::{SandboxState, StateReadParams, TrustMode};
    use koda_client::protocol::thread::{ApprovalPolicy, ThreadSettingsUpdateParams};
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    let mut client = InProcessClient::start_with_sandbox(
        StartArgs {
            config_file: koda_client::ConfigFile::in_dir(&dir.path().join("config")),
            home: dir.path().join("config"),
            project_root: dir.path().join("project"),
            client_info: ClientInfo {
                name: "turns-test".to_string(),
                version: "0".to_string(),
                title: None,
            },
        },
        config(&server),
        SandboxState {
            backend: "bwrap".to_string(),
            available: false,
            reason: Some("bwrap isn't installed".to_string()),
            setup_hint: Some("Install bubblewrap".to_string()),
        },
    )
    .await
    .unwrap();
    let state = client
        .request::<methods::StateRead>(StateReadParams {})
        .await
        .unwrap();
    assert!(!state.sandbox.available);
    assert_eq!(
        state.sandbox.setup_hint.as_deref(),
        Some("Install bubblewrap")
    );

    // Auto opens without the sandbox.
    let opened = client
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap()
        .thread;
    assert_eq!(opened.mode, Some(TrustMode::Auto));
    let update = |mode| ThreadSettingsUpdateParams {
        thread_id: opened.id.clone(),
        mode: Some(mode),
        ..Default::default()
    };
    // Plan, for a thread a person answers, is Plan, with no warning.
    while client.try_next_event().is_some() {}
    client
        .request::<methods::ThreadSettingsUpdate>(update(TrustMode::Plan))
        .await
        .unwrap();
    let reported = loop {
        let next = tokio::time::timeout(WAIT, client.next_event()).await;
        match next
            .expect("no thread/settings/updated")
            .expect("host stopped")
        {
            // The thread's own: one with no thread is the host's (a new
            // Claude model, with a key in the environment), not about a mode.
            ServerEvent::Notification(ServerNotification::Warning(w)) if w.thread_id.is_some() => {
                panic!("warned: {}", w.message);
            }
            ServerEvent::Notification(ServerNotification::ThreadSettingsUpdated(n)) => {
                break n.thread_settings.mode;
            }
            _ => {}
        }
    };
    assert_eq!(reported, TrustMode::Plan);

    // A thread nobody answers keeps Plan: a run that may only read.
    let unattended = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            approval_policy: Some(ApprovalPolicy::Never),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    client
        .request::<methods::ThreadSettingsUpdate>(ThreadSettingsUpdateParams {
            thread_id: unattended.id.clone(),
            mode: Some(TrustMode::Plan),
            ..Default::default()
        })
        .await
        .unwrap();
    let read = client
        .request::<methods::ThreadList>(Default::default())
        .await
        .unwrap()
        .data;
    let stored = read.iter().find(|s| s.id == unattended.id).unwrap();
    assert_eq!(stored.mode, Some(TrustMode::Plan));
    client.shutdown().await;
}

/// A mode a turn names is the thread's from then on, stored with it as one
/// `thread/settings/update` sets is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turns_mode_is_stored_with_its_thread() {
    let server = model(vec![text("Looked.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let params = TurnStartParams {
        thread_id: koda.thread.clone(),
        input: vec![UserInput::text("look".to_string())],
        client_user_message_id: None,
        mode: Some(TrustMode::Plan),
        output_schema: None,
    };
    koda.client
        .request::<methods::TurnStart>(params)
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let listed = koda
        .client
        .request::<methods::ThreadList>(Default::default())
        .await
        .unwrap();
    assert_eq!(listed.data[0].mode, Some(TrustMode::Plan));
}

/// `thread/delete` closes an open thread first, stopping its turn, then
/// deletes it and says so with `thread/deleted`, as Codex's `thread/delete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_an_open_thread_stops_its_turn_and_deletes_it() {
    let slow = text("Too late.").set_delay(Duration::from_secs(20));
    let server = model(vec![slow]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("hi").await;
    koda.until("turn/started").await;

    let asked = Instant::now();
    koda.client
        .request::<methods::ThreadDelete>(ThreadDeleteParams {
            thread_id: koda.thread.clone(),
        })
        .await
        .unwrap();
    // Before the model's reply (20 s), which is all this shows.
    assert!(
        asked.elapsed() < Duration::from_secs(15),
        "{:?}",
        asked.elapsed()
    );
    // The turn ends before the thread is deleted.
    let seen = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&seen).status, TurnStatus::Interrupted);
    koda.until("thread/deleted").await;
    assert!(koda.list().await.is_empty());
    assert!(!koda.is_open().await);
    let refused = server_error(koda.turn_with("again", None).await);
    assert!(refused.message.contains("no open thread"), "{refused:?}");

    let gone = server_error(
        koda.client
            .request::<methods::ThreadDelete>(ThreadDeleteParams {
                thread_id: koda.thread.clone(),
            })
            .await,
    );
    assert!(gone.message.contains("no thread"), "{gone:?}");
}

/// `thread/name/set` names a thread, as Codex's `thread/name/set`:
/// `thread/name/updated` follows, and the name outlives the first prompt,
/// which otherwise titles the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_thread_keeps_its_name_over_the_first_prompt() {
    use koda_client::protocol::thread::ThreadNameSetParams;
    let server = model(vec![]).await;
    let mut koda = Koda::start(config(&server)).await;
    let name = |thread: &str, name: &str| ThreadNameSetParams {
        thread_id: thread.to_string(),
        name: name.to_string(),
    };
    koda.client
        .request::<methods::ThreadNameSet>(name(&koda.thread, "  Parser work "))
        .await
        .unwrap();
    let seen = koda.until("thread/name/updated").await;
    assert!(
        matches!(seen.last(), Some(ServerEvent::Notification(ServerNotification::ThreadNameUpdated(n))) if n.thread_name == "Parser work"),
        "{seen:?}"
    );
    koda.turn("fix the parser please").await;
    koda.until("turn/completed").await;
    let listed = koda.list().await;
    assert_eq!(listed[0].name.as_deref(), Some("Parser work"));

    let empty = server_error(
        koda.client
            .request::<methods::ThreadNameSet>(name(&koda.thread, "  "))
            .await,
    );
    assert!(empty.message.contains("empty"), "{empty:?}");
    let unknown = server_error(
        koda.client
            .request::<methods::ThreadNameSet>(name("not-a-thread", "x"))
            .await,
    );
    assert!(unknown.message.contains("no thread"), "{unknown:?}");
}

/// `thread/fork` copies a stored thread into a new one named "Fork of"
/// it and opens it, as Codex's `thread/fork` does: the fork has the
/// source's turns, its next turn sends the source's history, and the
/// source is left as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_takes_the_history_and_leaves_the_source() {
    use koda_client::protocol::thread::{ThreadForkParams, ThreadReadParams};
    let server = model(vec![text("Blue."), text("Green, then.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("pick a colour").await;
    koda.until("turn/completed").await;
    let source = koda.thread.clone();

    let fork = koda
        .client
        .request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: source.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    assert_ne!(fork.id, source);
    assert_eq!(fork.name.as_deref(), Some("Fork of pick a colour"));
    assert_eq!(fork.turns.len(), 1, "{:?}", fork.turns);

    koda.thread = fork.id.clone();
    koda.turn("another one").await;
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await;
    let last = sent.last().unwrap().to_string();
    for said in ["pick a colour", "Blue.", "another one"] {
        assert!(last.contains(said), "{said:?} not sent: {last}");
    }

    let read = |id: &str| ThreadReadParams {
        thread_id: id.to_string(),
        include_turns: true,
    };
    let left = koda
        .client
        .request::<methods::ThreadRead>(read(&source))
        .await
        .unwrap()
        .thread;
    assert_eq!(left.turns.len(), 1, "the fork's turn reached the source");
    let forked = koda
        .client
        .request::<methods::ThreadRead>(read(&fork.id))
        .await
        .unwrap()
        .thread;
    assert_eq!(forked.turns.len(), 2);

    let unknown = server_error(
        koda.client
            .request::<methods::ThreadFork>(ThreadForkParams {
                thread_id: "not-a-thread".to_string(),
                ..Default::default()
            })
            .await,
    );
    assert!(unknown.message.contains("no thread"), "{unknown:?}");
}

// ── Compaction ──────────────────────────────────────────────────────────

/// A reply to a streamed call, with the prompt size the provider reports.
fn text_using(reply: &str, prompt_tokens: u64) -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": reply}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": 20}}),
    ])
}

/// The summary call's reply: streamed, as compaction sends the conversation
/// through the same call as a turn.
fn summary(text: &str) -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 300, "completion_tokens": 30}}),
    ])
}

impl Koda {
    async fn compact(&self) -> Result<(), RequestError> {
        self.client
            .request::<methods::ThreadCompactStart>(ThreadCompactStartParams {
                thread_id: self.thread.clone(),
            })
            .await
            .map(|_| ())
    }

    /// The id of the next turn to start.
    async fn next_turn(&mut self) -> String {
        match self.until("turn/started").await.pop() {
            Some(ServerEvent::Notification(ServerNotification::TurnStarted(started))) => {
                started.turn.id
            }
            other => panic!("expected turn/started, got {other:?}"),
        }
    }
}

/// [`model`], with reply `held` (counted from 0) kept back until the test
/// sends on the channel or drops it: a turn that waits on its model call for
/// as long as the test has things to do meanwhile. The scripted server
/// answers on a thread of its own, so waiting there holds only its replies.
async fn model_holding(
    replies: Vec<ResponseTemplate>,
    held: usize,
) -> (FakeLlmServer, std::sync::mpsc::Sender<()>) {
    use std::sync::Mutex;
    let server = FakeLlmServer::spawn().await;
    let queue = Mutex::new(std::collections::VecDeque::from(replies));
    let (let_go, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let calls = std::sync::atomic::AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == held {
                let _ = gate.lock().unwrap().recv_timeout(WAIT);
            }
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    (server, let_go)
}

/// The turn's compaction item, as it completed.
fn compaction(messages: &[ServerEvent]) -> (CompactionTrigger, CompactionStatus, Option<String>) {
    let found = completed(messages).into_iter().find_map(|item| match item {
        Item::ContextCompaction {
            trigger,
            status,
            reason,
            ..
        } => Some((*trigger, *status, reason.clone())),
        _ => None,
    });
    found.unwrap_or_else(|| panic!("no compaction in {}", names(messages)))
}

/// `thread/compact/start` stops the running turn, then compacts as a turn
/// of its own, which can be stopped but not steered, as in Codex.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_replaces_the_running_turn_and_runs_as_its_own() {
    // The summary is kept back until the test has asked what it asks of a
    // running compaction; a 2 s delay was the window for that before.
    let (server, let_summary_go) = model_holding(
        vec![
            text("One."),
            text("Two."),
            text("Three."),
            text("Too late.").set_delay(Duration::from_secs(20)),
            summary("<summary>SUMMARY-MARKER covers the turns.</summary>"),
            text("Four."),
        ],
        4,
    )
    .await;
    let mut koda = Koda::start(config(&server)).await;
    for prompt in ["first", "second", "third"] {
        koda.turn(prompt).await;
        koda.until("turn/completed").await;
    }
    let running = koda.turn("slow").await;
    koda.until("turn/started").await;
    // Its call is out, so the summary call gets the summary.
    let deadline = Instant::now() + WAIT;
    while chat_requests(&server).await.len() < 4 {
        assert!(Instant::now() < deadline, "the slow turn's call never came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let asked = Instant::now();
    koda.compact().await.unwrap();
    // Without waiting for the slow turn's reply (20 s).
    assert!(
        asked.elapsed() < Duration::from_secs(15),
        "answered at once"
    );
    let replaced = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&replaced).status, TurnStatus::Interrupted);

    let compacting = koda.next_turn().await;
    assert_ne!(compacting, running);
    let refused = server_error(koda.steer(&compacting, "and also", "s1").await);
    assert_eq!(refused.message, "cannot steer a compact turn");
    let again = server_error(koda.compact().await);
    assert_eq!(again.message, "a compaction is already running");

    let_summary_go.send(()).unwrap();
    let seen = koda.until("turn/completed").await;
    assert_eq!(
        turn_completed(&seen).status,
        TurnStatus::Completed,
        "{:?}",
        turn_completed(&seen).error
    );
    let (trigger, status, _) = compaction(&seen);
    assert_eq!(trigger, CompactionTrigger::Manual);
    assert_eq!(status, CompactionStatus::Completed);

    koda.turn("after").await;
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await.last().unwrap().to_string();
    assert!(sent.contains("SUMMARY-MARKER"), "no summary: {sent}");
    assert!(
        !sent.contains("\"first\""),
        "the oldest turn survived: {sent}"
    );
    koda.client.shutdown().await;
}

/// A compaction with too little to compact completes its turn and says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_with_nothing_to_do_completes() {
    let server = model(vec![text("One.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("only").await;
    koda.until("turn/completed").await;

    koda.compact().await.unwrap();
    let seen = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&seen).status, TurnStatus::Completed);
    let (trigger, status, reason) = compaction(&seen);
    assert_eq!(trigger, CompactionTrigger::Manual);
    assert_eq!(status, CompactionStatus::Skipped);
    assert_eq!(reason.as_deref(), Some("too_short"));
    assert_eq!(chat_requests(&server).await.len(), 1, "no summary call");
    koda.client.shutdown().await;
}

/// With `post_turn_compact_percent` set, a final reply that leaves the
/// context past it compacts inside the turn, before `turn/completed`, as
/// Codex's `model_post_turn_compact_threshold_percent` does. Off, it doesn't.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_context_compacts_after_the_reply_when_turned_on() {
    for percent in [0, 50] {
        let server = model(vec![
            text("One."),
            text("Two."),
            text("Three."),
            text_using("Big.", 60_000),
            summary("<summary>SUMMARY-MARKER covers the turns.</summary>"),
        ])
        .await;
        let mut config = config(&server);
        config.post_turn_compact_percent = percent;
        let mut koda = Koda::start(config).await;
        for prompt in ["first", "second", "third", "fourth"] {
            koda.turn(prompt).await;
            let seen = koda.until("turn/completed").await;
            assert_eq!(turn_completed(&seen).status, TurnStatus::Completed);
            if prompt != "fourth" {
                continue;
            }
            let compacted = completed(&seen)
                .iter()
                .any(|item| matches!(item, Item::ContextCompaction { .. }));
            if percent == 0 {
                assert!(!compacted, "compacted with the setting off");
                assert_eq!(chat_requests(&server).await.len(), 4);
                continue;
            }
            let (trigger, status, _) = compaction(&seen);
            assert_eq!(trigger, CompactionTrigger::PostTurn);
            assert_eq!(status, CompactionStatus::Completed);
            // The reply came first; the compaction ran before the turn ended.
            let reply = seen
                .iter()
                .position(|m| matches!(m, ServerEvent::Notification(ServerNotification::ItemCompleted(n)) if matches!(n.item, Item::AgentMessage { .. })))
                .unwrap();
            let compaction_at = seen
                .iter()
                .position(|m| matches!(m, ServerEvent::Notification(ServerNotification::ItemStarted(n)) if matches!(n.item, Item::ContextCompaction { .. })))
                .unwrap();
            assert!(reply < compaction_at, "{}", names(&seen));
            assert_eq!(chat_requests(&server).await.len(), 5);
        }
        koda.client.shutdown().await;
    }
}

// ── Reasoning across models ─────────────────────────────────────────────

/// A local model's reasoning goes back to it on later turns, and to no other
/// model: a strict server (OpenAI rejects a message field it doesn't know)
/// would refuse the request, and another model would read it as its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_goes_back_only_to_the_model_that_wrote_it() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let replayed = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m.get("reasoning_content").is_some() || m.get("reasoning").is_some());
            if body["model"] == "strict" && replayed {
                return ResponseTemplate::new(400).set_body_json(json!({"error": {
                    "message": "Unrecognized request argument supplied: reasoning_content",
                    "type": "invalid_request_error",
                }}));
            }
            sse(&[
                json!({"choices": [{"delta": {"reasoning_content": "LOCAL-THOUGHTS"}}]}),
                json!({"choices": [{"delta": {"content": "Done."}}]}),
                json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
                json!({"choices": [], "usage": {"prompt_tokens": 200, "completion_tokens": 20}}),
            ])
        })
        .await;
    let mut koda = Koda::start(config(&server)).await;

    for (model, prompt) in [("stub", "first"), ("stub", "second"), ("strict", "third")] {
        koda.client
            .request::<methods::ThreadSettingsUpdate>(ThreadSettingsUpdateParams {
                thread_id: koda.thread.clone(),
                model: Some(model.to_string()),
                effort: None,
                mode: None,
            })
            .await
            .unwrap();
        koda.turn(prompt).await;
        let seen = koda.until("turn/completed").await;
        assert_eq!(
            turn_completed(&seen).status,
            TurnStatus::Completed,
            "{model}: {:?}",
            turn_completed(&seen).error
        );
    }
    let sent = chat_requests(&server).await;
    assert!(
        sent[1].to_string().contains("LOCAL-THOUGHTS"),
        "the same model gets its reasoning back: {}",
        sent[1]
    );
    assert!(
        !sent[2].to_string().contains("LOCAL-THOUGHTS"),
        "another model doesn't: {}",
        sent[2]
    );
    assert!(
        sent[2].to_string().contains("Done."),
        "the replies still go"
    );
    koda.client.shutdown().await;
}

// ── Settings ────────────────────────────────────────────────────────────

impl Koda {
    async fn update(
        &self,
        model: Option<&str>,
        mode: Option<TrustMode>,
    ) -> Result<ThreadSettingsUpdateResponse, RequestError> {
        self.client
            .request::<methods::ThreadSettingsUpdate>(ThreadSettingsUpdateParams {
                thread_id: self.thread.clone(),
                model: model.map(str::to_string),
                effort: None,
                mode,
            })
            .await
    }

    /// The settings `thread/settings/updated` reported.
    async fn settings_updated(&mut self) -> ThreadSettings {
        match self.until("thread/settings/updated").await.pop() {
            Some(ServerEvent::Notification(ServerNotification::ThreadSettingsUpdated(n))) => {
                assert_eq!(n.thread_id, self.thread);
                n.thread_settings
            }
            other => panic!("expected thread/settings/updated, got {other:?}"),
        }
    }
}

/// The model each chat request named.
async fn models_asked(server: &FakeLlmServer) -> Vec<String> {
    chat_requests(server)
        .await
        .iter()
        .map(|r| r["model"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// `thread/settings/update` changes the model for the next turn, and says
/// so with `thread/settings/updated`; the mode is saved with the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settings_update_reaches_the_next_turn() {
    let server = model(vec![text("One."), text("Two.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("first").await;
    koda.until("turn/completed").await;

    koda.update(Some("other-model"), Some(TrustMode::Plan))
        .await
        .unwrap();
    let settings = koda.settings_updated().await;
    assert_eq!(settings.model, "other-model");
    assert_eq!(settings.model_provider, "lm-studio");
    assert_eq!(settings.mode, TrustMode::Plan);

    koda.turn("second").await;
    koda.until("turn/completed").await;
    assert_eq!(models_asked(&server).await, ["stub", "other-model"]);

    let db = Database::init(&koda._dir.path().join("config"))
        .await
        .unwrap();
    use koda_state::thread_store::ThreadStore;
    let stored = db.get_thread(&koda.thread).await.unwrap().unwrap();
    assert_eq!(stored.model.as_deref(), Some("other-model"));
    assert_eq!(stored.mode.as_deref(), Some("plan"));
    koda.client.shutdown().await;
}

/// A turn keeps the settings it started with; an update sent meanwhile is
/// answered at once and applied once the turn has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_turn_keeps_its_settings() {
    let server = model(vec![
        text("Slow.").set_delay(Duration::from_millis(800)),
        text("Next."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("slow").await;
    koda.until("turn/started").await;
    koda.update(Some("later-model"), None).await.unwrap();
    let seen = koda.until("turn/completed").await;
    assert!(
        !names(&seen).contains("thread/settings/updated"),
        "applied before the turn ended: {}",
        names(&seen)
    );
    assert_eq!(koda.settings_updated().await.model, "later-model");

    koda.turn("next").await;
    koda.until("turn/completed").await;
    assert_eq!(models_asked(&server).await, ["stub", "later-model"]);

    let config_dir = koda._dir.path().join("config");
    let thread = koda.thread.clone();
    let _dir = koda._dir;
    koda.client.shutdown().await;

    // Each turn's stored context says what it ran with, under the id the
    // client saw: the update sent during the first turn is in the second's.
    let records = stored_records(&config_dir, &thread).await;
    let turn_ids: Vec<&str> = records
        .iter()
        .filter(|record| record.kind == "turn")
        .map(|record| record.turn_id.as_str())
        .collect();
    let contexts: Vec<koda_state::thread_store::TurnContextItem> = records
        .iter()
        .filter(|record| record.kind == koda_state::thread_store::TURN_CONTEXT_KIND)
        .map(|record| serde_json::from_str(&record.payload).unwrap())
        .collect();
    let models: Vec<&str> = contexts.iter().map(|c| c.model.as_str()).collect();
    assert_eq!(models, ["stub", "later-model"]);
    for context in &contexts {
        assert!(turn_ids.contains(&context.turn_id.as_str()), "{turn_ids:?}");
    }
}

/// The turn records stored for `thread` under `config_dir`.
async fn stored_records(
    config_dir: &std::path::Path,
    thread: &str,
) -> Vec<koda_state::thread_store::TurnRecord> {
    use koda_state::thread_store::ThreadStore;
    let db = Database::init(config_dir).await.unwrap();
    db.load_turn_records(thread).await.unwrap()
}

/// A thread's provider doesn't change: another provider's model is
/// refused, and so is an unknown provider at the start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_keeps_its_provider() {
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    let refused = server_error(koda.update(Some("gemini-flash"), None).await);
    assert!(
        refused.message.contains("start a new thread"),
        "{refused:?}"
    );
    let unknown = server_error(
        koda.client
            .request::<methods::ThreadStart>(ThreadStartParams {
                model_provider: Some("nope".into()),
                ..Default::default()
            })
            .await,
    );
    assert!(unknown.message.contains("unknown provider"), "{unknown:?}");
    koda.client.shutdown().await;
}

/// `thread/start` takes a provider, endpoint and model; a resumed thread
/// reopens on its own unless the client names others, as Codex's
/// `thread/resume` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resumed_thread_reopens_on_its_own_model() {
    let first = model(vec![text("Here.")]).await;
    let second = model(vec![text("There."), text("Back.")]).await;
    let mut koda = Koda::start(config(&first)).await;
    let started = koda
        .client
        .request::<methods::ThreadStart>(ThreadStartParams {
            model_provider: Some("lm-studio".into()),
            base_url: Some(second.url()),
            model: Some("second-model".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let other = started.thread.id;
    assert_eq!(started.thread.model.as_deref(), Some("second-model"));
    koda.thread = other.clone();
    koda.turn("hello").await;
    koda.until("turn/completed").await;
    koda.unsubscribe().await;

    let resumed = koda
        .client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: other,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(resumed.thread.model.as_deref(), Some("second-model"));
    koda.turn("again").await;
    koda.until("turn/completed").await;
    assert_eq!(
        models_asked(&second).await,
        ["second-model", "second-model"]
    );
    assert!(chat_requests(&first).await.is_empty());
    koda.client.shutdown().await;
}

/// A resume that names only a model keeps the thread's provider and
/// endpoint, as `koda exec resume --model` does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_naming_a_model_keeps_the_thread_s_provider() {
    let first = model(vec![text("Here.")]).await;
    let second = model(vec![text("There."), text("Back.")]).await;
    let mut koda = Koda::start(config(&first)).await;
    let started = koda
        .client
        .request::<methods::ThreadStart>(ThreadStartParams {
            model_provider: Some("llama-cpp".into()),
            base_url: Some(second.url()),
            model: Some("second-model".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let other = started.thread.id;
    koda.thread = other.clone();
    koda.turn("hello").await;
    koda.until("turn/completed").await;
    koda.unsubscribe().await;

    let resumed = koda
        .client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: other,
            model: Some("third-model".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(resumed.thread.model_provider.as_deref(), Some("llama-cpp"));
    assert_eq!(resumed.thread.model.as_deref(), Some("third-model"));
    koda.turn("again").await;
    koda.until("turn/completed").await;
    assert_eq!(models_asked(&second).await, ["second-model", "third-model"]);
    assert!(chat_requests(&first).await.is_empty());
    koda.client.shutdown().await;
}

/// A thread keeps the effort it was given: resumed on its own model, or
/// forked, it runs with it again, as Codex's `thread/resume` applies the
/// thread's stored effort with its model. A resume naming another model
/// starts from the config file's effort instead. It used to go back to the
/// config file's effort every time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_keeps_its_effort_on_resume_and_fork() {
    use koda_client::protocol::thread::ThreadForkParams;
    let server = model(vec![text("Here.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let effort_of = |settings: Option<Box<ThreadSettings>>| settings.and_then(|s| s.effort);
    koda.client
        .request::<methods::ThreadSettingsUpdate>(ThreadSettingsUpdateParams {
            thread_id: koda.thread.clone(),
            effort: Some("high".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    koda.turn("hello").await;
    koda.until("turn/completed").await;
    koda.unsubscribe().await;
    let id = koda.thread.clone();

    let resumed = koda
        .client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: id.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(effort_of(resumed.thread.settings).as_deref(), Some("high"));
    koda.unsubscribe().await;

    let forked = koda
        .client
        .request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: id.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(effort_of(forked.thread.settings).as_deref(), Some("high"));

    let other_model = koda
        .client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: id,
            model: Some("another-model".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(effort_of(other_model.thread.settings), None);
    koda.client.shutdown().await;
}

/// The window LM Studio reports for a model it has loaded is the thread's
/// and its sub-agents': no eval or test answered the probe as the server
/// does, so a thread on the table's guess (32,000 for any Qwen model)
/// looked the same as one on the reported 262,144. Up to 0.8.9 a named
/// sub-agent ran on the guess while its thread had the report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lm_studio_s_reported_window_reaches_the_thread_and_its_sub_agents() {
    use koda_state::thread_store::TurnContextItem;
    let server = model(vec![
        tool_call(
            "call_agent",
            "InvokeAgent",
            json!({"agent_name": "explore", "prompt": "Say hello."}),
        ),
        text("Hello."),
        text("The agent said hello."),
    ])
    .await;
    server
        .mount_fn("GET", r".*/api/v0/models$", |_| {
            ResponseTemplate::new(200).set_body_json(json!({"data": [{
                "id": "qwen3.8-flash-next",
                "state": "loaded",
                "max_context_length": 262_144,
                "loaded_context_length": 262_144,
            }]}))
        })
        .await;
    let mut config = config(&server);
    config.model = "qwen3.8-flash-next".to_string();
    config.model_settings.model = config.model.clone();
    let dir = tempfile::tempdir().unwrap();
    let client = client(config, &dir).await;
    let started = client
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap();
    let settings = started
        .thread
        .settings
        .clone()
        .expect("an open thread's settings");
    assert_eq!(settings.context_window, 262_144);
    let mut koda = Koda {
        client,
        thread: started.thread.id.clone(),
        opened: started.thread,
        project: dir.path().join("project"),
        _dir: dir,
    };
    koda.turn("Ask the explore agent to say hello").await;
    let sent = koda.until("turn/completed").await;
    // Each thread's token usage says its window, the sub-agent's too, as
    // each Codex thread's does: a client can compare them.
    let reported: Vec<(String, Option<u64>)> = sent
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ThreadTokenUsageUpdated(n)) => {
                Some((n.thread_id.clone(), n.token_usage.model_context_window))
            }
            _ => None,
        })
        .collect();
    assert!(
        reported.iter().any(|(thread, _)| *thread != koda.thread),
        "the sub-agent's usage: {reported:?}"
    );
    assert!(
        reported.iter().all(|(_, window)| *window == Some(262_144)),
        "{reported:?}"
    );

    // Every turn's stored context, the sub-agent's in its own thread.
    let config_dir = koda._dir.path().join("config");
    let mut windows = Vec::new();
    for thread in std::iter::once(koda.thread.clone())
        .chain(sub_agent_threads(&config_dir, &koda.thread).await)
    {
        for record in stored_records(&config_dir, &thread).await {
            if let Ok(context) = serde_json::from_str::<TurnContextItem>(&record.payload) {
                windows.push((context.agent_name, context.context_window));
            }
        }
    }
    assert!(
        windows.iter().any(|(agent, _)| agent == "explore"),
        "{windows:?}"
    );
    assert!(
        windows.iter().all(|(_, window)| *window == 262_144),
        "{windows:?}"
    );
    koda.client.shutdown().await;
}

/// The threads `parent` started for its sub-agents.
async fn sub_agent_threads(config_dir: &std::path::Path, parent: &str) -> Vec<String> {
    use koda_state::thread_store::{ThreadListQuery, ThreadStore};
    let db = Database::init(config_dir).await.unwrap();
    db.list_threads_page(&ThreadListQuery {
        parent_thread_id: Some(parent.to_string()),
        limit: 50,
        ..Default::default()
    })
    .await
    .unwrap()
    .into_iter()
    .map(|thread| thread.id)
    .collect()
}

/// `model/list` gives a provider's models; `modelProvider/list` the
/// providers, with whether a key is set, never the key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_and_providers_are_listed() {
    let server = model(vec![]).await;
    server
        .mount_fn("GET", r".*/models$", |_| {
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"id": "m-one"}, {"id": "m-two"}]}))
        })
        .await;
    let koda = Koda::start(config(&server)).await;
    let models = koda
        .client
        .request::<methods::ModelList>(ModelListParams {
            model_provider: Some("lm-studio".into()),
            base_url: Some(server.url()),
        })
        .await
        .unwrap();
    let ids: Vec<&str> = models.data.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["m-one", "m-two"]);
    // A local model takes no effort Koda sets; none is the host's model.
    assert!(
        models
            .data
            .iter()
            .all(|m| m.supported_reasoning_efforts.is_empty() && !m.is_default),
        "{models:?}"
    );
    // Claude's take the ladder, and say what they get without a choice.
    // `.invalid` never resolves: only the aliases Koda knows are listed.
    let claude = koda
        .client
        .request::<methods::ModelList>(ModelListParams {
            model_provider: Some("anthropic".into()),
            base_url: Some("https://claude.invalid".into()),
        })
        .await
        .unwrap();
    let haiku = claude
        .data
        .iter()
        .find(|m| m.alias.as_deref() == Some("claude-haiku"))
        .expect("the haiku alias is listed");
    assert_eq!(
        haiku.supported_reasoning_efforts,
        ["low", "medium", "high", "xhigh", "max"]
    );
    assert!(haiku.default_reasoning_effort.is_some(), "{haiku:?}");
    assert_eq!(
        claude.data.iter().filter(|m| m.is_default).count(),
        1,
        "the provider's default: {claude:?}"
    );

    // Anthropic's list names its models: the alias's entry by its id, and one
    // Koda doesn't know as an entry of its own.
    let anthropic = model(vec![]).await;
    anthropic
        .mount_fn("GET", r".*/v1/models$", |_| {
            ResponseTemplate::new(200).set_body_json(json!({"data": [
                {"id": "claude-opus-5-6", "display_name": "Claude Opus 5.6", "line": "opus", "created_at": "2026-12-01T00:00:00Z"},
                {"id": "claude-haiku-9", "display_name": "Claude Haiku 9", "line": "haiku", "created_at": "2027-06-01T00:00:00Z"},
            ]}))
        })
        .await;
    let named = koda
        .client
        .request::<methods::ModelList>(ModelListParams {
            model_provider: Some("anthropic".into()),
            base_url: Some(anthropic.url().trim_end_matches("/v1").into()),
        })
        .await
        .unwrap();
    let entry = |id: &str| named.data.iter().find(|m| m.id == id).unwrap();
    assert_eq!(
        entry("claude-opus-5-6").alias.as_deref(),
        Some("claude-opus")
    );
    assert_eq!(
        entry("claude-opus-5-6").display_name.as_deref(),
        Some("Claude Opus 5.6")
    );
    assert_eq!(
        entry("claude-haiku-9").display_name.as_deref(),
        Some("Claude Haiku 9")
    );

    let providers = koda
        .client
        .request::<methods::ModelProviderList>(ModelProviderListParams {})
        .await
        .unwrap();
    assert_eq!(providers.default_provider_id, "lm-studio");
    let lm = providers.data.iter().find(|p| p.id == "lm-studio").unwrap();
    assert_eq!(lm.name, "LM Studio");
    assert!(!lm.requires_api_key);
    // Where each provider's key comes from, as Codex's `env_key`.
    let anthropic = providers.data.iter().find(|p| p.id == "anthropic").unwrap();
    assert_eq!(anthropic.env_key, "ANTHROPIC_API_KEY");
    assert!(anthropic.requires_api_key);
    let raw = serde_json::to_string(&providers).unwrap();
    assert!(!raw.contains("sk-"), "a key leaked: {raw}");

    // An endpoint alone names its provider, as `koda --base-url` does: not the
    // host's, LM Studio, but vLLM for its port at a host Koda doesn't know.
    // The `.invalid` name never resolves, so nothing is reached.
    let by_address = koda
        .client
        .request::<methods::ThreadStart>(ThreadStartParams {
            base_url: Some("https://api.deepseek.com.invalid:8000/v1".to_string()),
            model: Some("stub".to_string()),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    assert_eq!(by_address.model_provider.as_deref(), Some("vllm"));
    koda.client.shutdown().await;
}

// ── Config and keys ─────────────────────────────────────────────────────

impl Koda {
    async fn write_config(
        &self,
        edits: &[(&str, Value)],
    ) -> Result<koda_client::protocol::config::ConfigWriteResponse, RequestError> {
        use koda_client::protocol::config::{ConfigBatchWriteParams, ConfigEdit, MergeStrategy};
        self.client
            .request::<methods::ConfigBatchWrite>(ConfigBatchWriteParams {
                edits: edits
                    .iter()
                    .map(|(key, value)| ConfigEdit {
                        key_path: key.to_string(),
                        value: value.clone(),
                        merge_strategy: MergeStrategy::Replace,
                    })
                    .collect(),
                expected_version: None,
            })
            .await
    }

    async fn new_thread(&self, params: ThreadStartParams) -> koda_client::protocol::thread::Thread {
        self.client
            .request::<methods::ThreadStart>(params)
            .await
            .unwrap()
            .thread
    }
}

/// A new thread that names nothing starts from config.toml's choice, as a
/// Codex thread starts from `config.toml`; what a thread names wins, and a
/// named provider other than the saved one takes nothing from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_thread_starts_from_the_saved_choice() {
    let first = model(vec![]).await;
    let saved = model(vec![]).await;
    let koda = Koda::start(config(&first)).await;
    let written = koda
        .write_config(&[
            ("model_provider", json!("lm-studio")),
            ("model_providers.lm-studio.base_url", json!(saved.url())),
            ("model", json!("saved-model")),
        ])
        .await
        .unwrap();
    assert_eq!(written.config.model.as_deref(), Some("saved-model"));
    let read = koda
        .client
        .request::<methods::ConfigRead>(Default::default())
        .await
        .unwrap();
    assert_eq!(read.config, written.config);

    let plain = koda.new_thread(ThreadStartParams::default()).await;
    assert_eq!(plain.model.as_deref(), Some("saved-model"));

    // `state/read` says which effort a new thread gets: none until one is
    // saved, and then that one.
    let effort = || async {
        koda.client
            .request::<methods::StateRead>(koda_client::protocol::state::StateReadParams {})
            .await
            .unwrap()
            .effort
    };
    assert_eq!(effort().await, None);
    koda.write_config(&[("model_reasoning_effort", json!("high"))])
        .await
        .unwrap();
    assert_eq!(effort().await.as_deref(), Some("high"));

    // A named model keeps the saved provider and endpoint.
    let named = koda
        .new_thread(ThreadStartParams {
            model: Some("named-model".into()),
            ..Default::default()
        })
        .await;
    assert_eq!(named.model.as_deref(), Some("named-model"));

    // Another provider takes nothing from the saved choice: its own
    // default model, not the saved one. (A local one, at the stub, so
    // nothing leaves the machine.)
    let other = koda
        .new_thread(ThreadStartParams {
            model_provider: Some("ollama".into()),
            base_url: Some(first.url()),
            ..Default::default()
        })
        .await;
    assert_eq!(other.model_provider.as_deref(), Some("ollama"));
    assert_ne!(other.model.as_deref(), Some("saved-model"));
    koda.client.shutdown().await;
}

/// `config/batchWrite` takes only Koda's keys, as strings or `null`, and
/// keeps an alias as an alias.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_writes_take_koda_keys_and_keep_aliases() {
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    let unknown = server_error(koda.write_config(&[("theme", json!("dark"))]).await);
    assert!(
        unknown.message.contains("unknown config key"),
        "{unknown:?}"
    );
    let number = server_error(koda.write_config(&[("model", json!(5))]).await);
    assert!(number.message.contains("string or null"), "{number:?}");

    let written = koda
        .write_config(&[
            ("model_provider", json!("anthropic")),
            ("model", json!("claude-opus")),
        ])
        .await
        .unwrap();
    assert_eq!(written.config.model.as_deref(), Some("claude-opus"));
    assert_eq!(written.config.model_provider.as_deref(), Some("anthropic"));
    koda.client.shutdown().await;
}

/// A key set through the host reaches its threads and shows in
/// `modelProvider/list`, never in any response; removing it forgets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_api_key_is_stored_and_never_returned() {
    use koda_client::protocol::config::{
        ModelProviderApiKeyRemoveParams, ModelProviderApiKeySetParams,
    };
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    // Groq, so no other test's provider sees a key appear mid-run.
    let secret = "gsk-test-not-a-real-key-4242";
    let set = koda
        .client
        .request::<methods::ModelProviderApiKeySet>(ModelProviderApiKeySetParams {
            provider_id: "groq".into(),
            api_key: secret.into(),
        })
        .await
        .unwrap();
    assert!(!serde_json::to_string(&set).unwrap().contains(secret));
    let has_key = |list: &koda_client::protocol::model::ModelProviderListResponse| {
        list.data
            .iter()
            .find(|p| p.id == "groq")
            .unwrap()
            .has_api_key
    };
    let list = koda
        .client
        .request::<methods::ModelProviderList>(ModelProviderListParams {})
        .await
        .unwrap();
    assert!(has_key(&list));
    assert!(!serde_json::to_string(&list).unwrap().contains(secret));
    let db = Database::init(&koda._dir.path().join("config"))
        .await
        .unwrap();
    assert_eq!(
        koda_core::keystore::get_key(&db, "GROQ_API_KEY")
            .await
            .unwrap()
            .as_deref(),
        Some(secret)
    );

    koda.client
        .request::<methods::ModelProviderApiKeyRemove>(ModelProviderApiKeyRemoveParams {
            provider_id: "groq".into(),
        })
        .await
        .unwrap();
    let list = koda
        .client
        .request::<methods::ModelProviderList>(ModelProviderListParams {})
        .await
        .unwrap();
    assert!(!has_key(&list));
    let local = server_error(
        koda.client
            .request::<methods::ModelProviderApiKeySet>(ModelProviderApiKeySetParams {
                provider_id: "lm-studio".into(),
                api_key: "x".into(),
            })
            .await,
    );
    assert!(local.message.contains("takes no API key"), "{local:?}");
    koda.client.shutdown().await;
}

/// The Brave Search key for `WebSearch` is stored like a provider's: it
/// shows in `webSearch/apiKey/read` and the store, never in a response, and
/// removing it forgets it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_web_search_key_is_stored_and_never_returned() {
    use koda_client::protocol::config::{
        WebSearchApiKeyReadParams, WebSearchApiKeyRemoveParams, WebSearchApiKeySetParams,
    };
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    let secret = "brave-test-not-a-real-key-4242";
    let empty = server_error(
        koda.client
            .request::<methods::WebSearchApiKeySet>(WebSearchApiKeySetParams {
                api_key: "  ".into(),
            })
            .await,
    );
    assert!(empty.message.contains("empty"), "{empty:?}");

    let set = koda
        .client
        .request::<methods::WebSearchApiKeySet>(WebSearchApiKeySetParams {
            api_key: secret.into(),
        })
        .await
        .unwrap();
    assert!(!serde_json::to_string(&set).unwrap().contains(secret));
    let read = koda
        .client
        .request::<methods::WebSearchApiKeyRead>(WebSearchApiKeyReadParams {})
        .await
        .unwrap();
    assert!(read.has_api_key);
    assert_eq!(read.env_key, "BRAVE_API_KEY");
    assert!(!serde_json::to_string(&read).unwrap().contains(secret));
    assert_eq!(
        koda_core::runtime_env::get("BRAVE_API_KEY").as_deref(),
        Some(secret),
        "WebSearch reads the key from this run's environment"
    );
    let db = Database::init(&koda._dir.path().join("config"))
        .await
        .unwrap();
    assert_eq!(
        koda_core::keystore::get_key(&db, "BRAVE_API_KEY")
            .await
            .unwrap()
            .as_deref(),
        Some(secret)
    );

    koda.client
        .request::<methods::WebSearchApiKeyRemove>(WebSearchApiKeyRemoveParams {})
        .await
        .unwrap();
    let read = koda
        .client
        .request::<methods::WebSearchApiKeyRead>(WebSearchApiKeyReadParams {})
        .await
        .unwrap();
    assert!(!read.has_api_key);
    assert_eq!(
        koda_core::keystore::get_key(&db, "BRAVE_API_KEY")
            .await
            .unwrap(),
        None
    );
    koda.client.shutdown().await;
}

/// `auto-detect` resolves on the host to the local server's loaded model.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_detect_takes_the_servers_loaded_model() {
    let server = model(vec![]).await;
    server
        .mount_fn("GET", r".*/models$", |_| {
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"id": "loaded-model"}]}))
        })
        .await;
    let mut config = config(&server);
    config.model = "auto-detect".into();
    config.model_settings.model = "auto-detect".into();
    let koda = Koda::start(config).await;
    let started = koda.new_thread(ThreadStartParams::default()).await;
    assert_eq!(started.model.as_deref(), Some("loaded-model"));
    koda.client.shutdown().await;
}

// ── MCP servers ─────────────────────────────────────────────────────────

use koda_client::protocol::mcp::{
    ListMcpServerStatusParams, McpServerConnectionStatus, McpServerStartupState, McpServerStatus,
    McpServerStatusUpdatedNotification,
};
use koda_test_utils::openai::{chat_requests, model, sse, text, tool_call};

/// A stdio MCP server with one tool, `lookup`, written to `dir`. It waits
/// `delay` seconds before it answers, and with a `gate` it exits at once
/// unless that file exists.
fn mcp_server(dir: &std::path::Path, delay: &str, gate: Option<&std::path::Path>) -> String {
    let gate = gate
        .map(|g| format!("[ -e '{}' ] || exit 1\n", g.display()))
        .unwrap_or_default();
    mcp_script(dir, &format!("{gate}sleep {delay}"))
}

/// [`mcp_server`] that answers nothing until the file `let_go` exists: a
/// server still starting for as long as the test needs it to be.
fn mcp_server_held(dir: &std::path::Path, let_go: &std::path::Path) -> String {
    let wait = format!("until [ -e '{}' ]; do sleep 0.1; done", let_go.display());
    mcp_script(dir, &wait)
}

/// The server's script in `dir`, which runs `first` before it answers.
fn mcp_script(dir: &std::path::Path, first: &str) -> String {
    let script = format!(
        r#"{first}
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2024-11-05","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"notes","version":"0.1.0"}}}}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"lookup","description":"Look a note up","inputSchema":{{"type":"object","properties":{{}}}}}}]}}}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"lookup-ran"}}]}}}}\n' "$id" ;;
  esac
done
"#
    );
    let path = dir.join(format!("mcp-{}.sh", uuid_like()));
    std::fs::write(&path, script).unwrap();
    path.display().to_string()
}

/// A name no other script in the directory has.
fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed).to_string()
}

/// Whether the model was offered the tool `name` in request `n` (from 0).
async fn offered(server: &FakeLlmServer, n: usize, name: &str) -> bool {
    let requests = chat_requests(server).await;
    requests[n]["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == name))
}

impl Koda {
    async fn mcp_status(&self, thread: Option<&str>) -> Vec<McpServerStatus> {
        self.client
            .request::<methods::McpServerStatusList>(ListMcpServerStatusParams {
                thread_id: thread.map(str::to_string),
                server_name: None,
            })
            .await
            .unwrap()
            .data
    }

    async fn reload_mcp(&self) {
        self.client
            .request::<methods::McpServerRefresh>(Default::default())
            .await
            .unwrap();
    }

    /// Open a thread and make it the one turns go to.
    async fn switch_to_new_thread(&mut self) {
        self.thread = self.new_thread(ThreadStartParams::default()).await.id;
    }

    /// The current thread's next startup report for `server` with `status`.
    async fn until_mcp(
        &mut self,
        server: &str,
        status: McpServerStartupState,
    ) -> McpServerStatusUpdatedNotification {
        loop {
            let message = tokio::time::timeout(WAIT, self.client.next_event())
                .await
                .unwrap_or_else(|_| panic!("{server} not {status:?} within {WAIT:?}"))
                .expect("the host stopped");
            if let ServerEvent::Notification(ServerNotification::McpServerStatusUpdated(update)) =
                message
                && update.thread_id == self.thread
                && update.name == server
                && update.status == status
            {
                return update;
            }
        }
    }

    /// The thread's servers, once `done` holds for them.
    async fn mcp_status_when(
        &self,
        done: impl Fn(&[McpServerStatus]) -> bool,
    ) -> Vec<McpServerStatus> {
        let deadline = Instant::now() + WAIT;
        loop {
            let listed = self.mcp_status(Some(&self.thread)).await;
            if done(&listed) {
                return listed;
            }
            assert!(Instant::now() < deadline, "never as expected: {listed:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// A stored server is listed as not started; a thread starts it, says so
/// as it goes, and lists it connected with its tools.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_starts_the_stored_servers_and_reports_them() {
    let server = model(vec![]).await;
    let mut koda = Koda::start(config(&server)).await;
    let script = mcp_server(koda._dir.path(), "0", None);
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();

    let stored = koda.mcp_status(None).await;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "notes");
    assert_eq!(
        stored[0].runtime_status,
        McpServerConnectionStatus::NotStarted
    );
    // The thread opened before has none until a reload.
    assert!(koda.mcp_status(Some(&koda.thread)).await.is_empty());

    koda.switch_to_new_thread().await;
    koda.until_mcp("notes", McpServerStartupState::Starting)
        .await;
    let ready = koda.until_mcp("notes", McpServerStartupState::Ready).await;
    assert_eq!(ready.thread_id, koda.thread);
    let listed = koda.mcp_status(Some(&koda.thread)).await;
    assert_eq!(
        listed[0].runtime_status,
        McpServerConnectionStatus::Connected
    );
    let tool = &listed[0].tools["lookup"];
    assert_eq!(tool.description.as_deref(), Some("Look a note up"));
    koda.client.shutdown().await;
}

/// Opening a thread doesn't wait for a slow server, but its first turn
/// does, so the server's tools reach the model, as Codex's tool listing
/// waits for servers still starting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_server_holds_the_first_turn_not_the_thread_start() {
    let server = model(vec![text("Done.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    // The server answers nothing until the test lets it: a server that
    // took 2 s was one the thread's start had to beat by the clock.
    let let_go = koda._dir.path().join("let-the-server-go");
    let script = mcp_server_held(koda._dir.path(), &let_go);
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();

    // Answered with the server still held, so the start didn't wait for it.
    koda.switch_to_new_thread().await;
    let listed = koda.mcp_status(Some(&koda.thread)).await;
    assert_eq!(
        listed[0].runtime_status,
        McpServerConnectionStatus::Starting
    );

    // The turn is taken with the server still held, and waits for it.
    koda.turn("use your tools").await;
    std::fs::write(&let_go, "").unwrap();
    koda.until("turn/completed").await;
    assert!(offered(&server, 0, "notes__lookup").await);
    koda.client.shutdown().await;
}

/// A required server that fails stops the thread from opening, with the
/// reason; one that isn't required fails on its own and is listed so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_required_server_that_fails_stops_the_thread_from_opening() {
    let server = model(vec![]).await;
    let mut koda = Koda::start(config(&server)).await;
    let broken = json!({"command": "sh", "args": ["-c", "exit 1"], "required": true});
    koda.write_config(&[("mcp_servers.broken", broken)])
        .await
        .unwrap();
    let refused = server_error(
        koda.client
            .request::<methods::ThreadStart>(ThreadStartParams::default())
            .await,
    );
    assert!(
        refused.message.contains("required MCP server") && refused.message.contains("broken"),
        "{refused:?}"
    );

    koda.write_config(&[(
        "mcp_servers.broken",
        json!({"command": "sh", "args": ["-c", "exit 1"]}),
    )])
    .await
    .unwrap();
    koda.switch_to_new_thread().await;
    let failed = koda
        .until_mcp("broken", McpServerStartupState::Failed)
        .await;
    assert!(failed.error.is_some());
    let listed = koda.mcp_status(Some(&koda.thread)).await;
    assert_eq!(listed[0].runtime_status, McpServerConnectionStatus::Failed);
    assert!(listed[0].tools_error.is_some());
    koda.client.shutdown().await;
}

/// A server added while a thread is open reaches it on a reload, and one
/// removed leaves it, each by the next turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_brings_an_open_thread_in_line_with_the_stored_servers() {
    let server = model(vec![text("One."), text("Two.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let script = mcp_server(koda._dir.path(), "0", None);
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();
    koda.reload_mcp().await;
    koda.until_mcp("notes", McpServerStartupState::Ready).await;
    koda.turn("first").await;
    koda.until("turn/completed").await;
    assert!(offered(&server, 0, "notes__lookup").await);

    koda.write_config(&[("mcp_servers.notes", Value::Null)])
        .await
        .unwrap();
    koda.reload_mcp().await;
    koda.mcp_status_when(|listed| listed.is_empty()).await;
    koda.turn("second").await;
    koda.until("turn/completed").await;
    assert!(!offered(&server, 1, "notes__lookup").await);
    koda.client.shutdown().await;
}

/// A reload during a turn waits for the turn to end: the running turn
/// keeps its servers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_during_a_turn_waits_for_it_to_end() {
    let server = model(vec![asked_write("call_1", "a.txt"), text("Done.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("write a file").await;
    let ServerRequest::ToolCallApproval { id, .. } = koda.request().await else {
        panic!("expected an approval");
    };

    let script = mcp_server(koda._dir.path(), "0", None);
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();
    koda.reload_mcp().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(koda.mcp_status(Some(&koda.thread)).await.is_empty());

    koda.answer(&id, json!({"decision": "decline"})).await;
    koda.until("turn/completed").await;
    koda.until_mcp("notes", McpServerStartupState::Ready).await;
    koda.client.shutdown().await;
}

/// A reload starts a failed server again, so a server that wasn't ready
/// when the thread opened can join without a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_tries_a_failed_server_again() {
    let server = model(vec![]).await;
    let mut koda = Koda::start(config(&server)).await;
    let gate = koda._dir.path().join("ready");
    let script = mcp_server(koda._dir.path(), "0", Some(&gate));
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();
    koda.switch_to_new_thread().await;
    koda.until_mcp("notes", McpServerStartupState::Failed).await;

    std::fs::write(&gate, "").unwrap();
    koda.reload_mcp().await;
    koda.until_mcp("notes", McpServerStartupState::Ready).await;
    let listed = koda.mcp_status(Some(&koda.thread)).await;
    assert_eq!(
        listed[0].runtime_status,
        McpServerConnectionStatus::Connected
    );
    koda.client.shutdown().await;
}

/// Servers are config in Codex's shape: a bearer token is named by its
/// environment variable, never stored, and a bad server refuses the whole
/// batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn servers_are_config_in_codexs_shape() {
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    let mail = json!({"url": "https://mail.example/mcp", "bearer_token_env_var": "MAIL_TOKEN"});
    let written = koda
        .write_config(&[("mcp_servers.mail", mail)])
        .await
        .unwrap();
    let saved = &written.config.mcp_servers["mail"];
    assert_eq!(saved.url.as_deref(), Some("https://mail.example/mcp"));
    assert_eq!(saved.bearer_token_env_var.as_deref(), Some("MAIL_TOKEN"));
    // Writing a server leaves the model choice alone.
    assert_eq!(written.config.model, None);

    for bad in [
        json!({"url": "https://x.example/mcp", "bearer_token": "secret"}),
        json!({"command": "x", "url": "https://x.example/mcp"}),
        json!("x"),
    ] {
        let refused = server_error(
            koda.write_config(&[
                ("mcp_servers.other", json!({"command": "ok"})),
                ("mcp_servers.bad", bad.clone()),
            ])
            .await,
        );
        assert_eq!(refused.code, codes::INVALID_REQUEST, "{bad}: {refused:?}");
    }
    let read = koda
        .client
        .request::<methods::ConfigRead>(Default::default())
        .await
        .unwrap();
    let names: Vec<&String> = read.config.mcp_servers.keys().collect();
    assert_eq!(names, ["mail"], "a refused batch saved nothing");
    koda.client.shutdown().await;
}

/// Koda's folder for a client [`client`] starts in `dir`: the host's home,
/// which the instruction file, skills, agents and worktrees come from,
/// never the environment's.
fn koda_home(dir: &tempfile::TempDir) -> std::path::PathBuf {
    dir.path().join("config")
}

// ── Context ─────────────────────────────────────────────────────────────

impl Koda {
    async fn read_context(&self) -> Result<ContextBreakdown, RequestError> {
        self.client
            .request::<methods::ThreadContextRead>(ThreadContextReadParams {
                thread_id: self.thread.clone(),
            })
            .await
            .map(|read| read.context)
    }
}

/// The categories, used and free add up to the window, as Claude Code's
/// `/context` lays it out.
fn assert_adds_up(context: &ContextBreakdown) {
    let c = &context.categories;
    let loaded = c.messages
        + c.system_tools
        + c.mcp_tools
        + c.system_prompt
        + c.skills
        + c.memory_files
        + c.mcp_server_instructions
        + c.since_last_update;
    assert_eq!(context.used, loaded, "{context:#?}");
    assert_eq!(
        context.used + c.autocompact_buffer + c.free_space,
        context.context_window,
        "{context:#?}"
    );
}

/// `thread/context/read` breaks the window down by category: measured
/// afresh while the thread is idle, before its first turn too, and during
/// a turn as its latest model call measured it. The estimates are scaled to
/// the provider's count of the latest call, which comes beside them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_read_breaks_the_window_down() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/AGENTS.md"), "Project rule.").unwrap();
    // The second turn's call waits until the test has read the context.
    let (server, let_go) =
        model_holding(vec![text_using("Hi.", 1234), text_using("Two.", 1500)], 1).await;
    let mut koda = Koda::start_in(config(&server), dir).await;

    // Before any turn: the prompt, the tools and the memory file.
    let fresh = koda.read_context().await.unwrap();
    assert_adds_up(&fresh);
    let c = &fresh.categories;
    assert_eq!(c.messages, 0, "{fresh:#?}");
    assert!(c.system_prompt > 0 && c.system_tools > 0 && c.memory_files > 0);
    assert!(c.skills > 0, "the prompt lists its skills: {fresh:#?}");
    assert_eq!(fresh.last_call_input_tokens, None);
    assert_eq!(fresh.memory_files.len(), 1, "{fresh:#?}");
    assert!(fresh.memory_files[0].name.ends_with("project/AGENTS.md"));

    koda.turn("first").await;
    koda.until("turn/completed").await;
    let idle = koda.read_context().await.unwrap();
    assert_adds_up(&idle);
    assert!(idle.categories.messages > 0, "{idle:#?}");
    assert_eq!(idle.categories.since_last_update, 0, "measured afresh");
    assert_eq!(idle.last_call_input_tokens, Some(1234));
    // The provider counted far fewer than the estimate of that request
    // (some 12,000), so the estimates are scaled down, by half at most.
    assert_eq!(
        idle.categories.system_tools,
        (c.system_tools as f64 * 0.5).round() as u64,
        "{idle:#?}"
    );

    // During a turn, while its call waits: as that call's request was
    // measured, which carries the second prompt. Until the request is
    // built, the read gives the idle measure.
    koda.turn("second").await;
    let deadline = Instant::now() + WAIT;
    let running = loop {
        let read = koda.read_context().await.unwrap();
        if read.categories.messages > idle.categories.messages {
            break read;
        }
        assert!(
            Instant::now() < deadline,
            "the second request never came: {read:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_adds_up(&running);
    // The call hasn't returned: no reply since, and the provider's last
    // count is the first turn's.
    assert_eq!(running.categories.since_last_update, 0, "{running:#?}");
    assert_eq!(running.last_call_input_tokens, Some(1234));
    drop(let_go);
    koda.until("turn/completed").await;

    let unknown = server_error(
        koda.client
            .request::<methods::ThreadContextRead>(ThreadContextReadParams {
                thread_id: "nope".to_string(),
            })
            .await,
    );
    assert!(unknown.message.contains("nope"), "{unknown:?}");
}

// ── Memory ──────────────────────────────────────────────────────────────

/// A thread says which instruction files its prompt carries
/// (`instructionSources`, as Codex's `thread/start` does), and the turn's
/// prompt carries them. A `MEMORY.md` Koda used to keep notes in is not read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_names_the_instruction_files_its_prompt_carries() {
    let dir = tempfile::tempdir().unwrap();
    // Global instructions live in the host's folder, which here is the
    // test's own, never the real one.
    let home = koda_home(&dir);
    std::fs::create_dir_all(home.join("memories")).unwrap();
    std::fs::write(home.join("AGENTS.md"), "Global rule.").unwrap();
    std::fs::write(home.join("memories/MEMORY.md"), "- an old note\n").unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/AGENTS.md"), "Project rule.").unwrap();
    let server = model(vec![text("Noted.")]).await;
    let mut koda = Koda::start_in(config(&server), dir).await;

    // The thread's sources, global first.
    let sources = koda.opened.instruction_sources.clone().unwrap();
    assert_eq!(sources.len(), 2, "{sources:?}");
    assert!(sources[0].ends_with("config/AGENTS.md"), "{sources:?}");
    assert!(sources[1].ends_with("project/AGENTS.md"), "{sources:?}");

    koda.turn("hi").await;
    koda.until("turn/completed").await;
    let prompt = chat_requests(&server).await[0]["messages"].to_string();
    for text in ["Global rule.", "Project rule."] {
        assert!(prompt.contains(text), "{text} isn't in {prompt}");
    }
    assert!(!prompt.contains("an old note"), "{prompt}");
    koda.client.shutdown().await;
}

// ── Background processes and agents ─────────────────────────────────────

/// Background processes outlive the turn that started them, and the client
/// lists and stops them with `thread/backgroundTerminals/*`, as Codex's
/// `thread/backgroundTerminals/*`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_processes_are_listed_and_stopped_through_the_client() {
    let bash = |id, seconds| {
        tool_call(
            id,
            "Bash",
            json!({"command": format!("sleep {seconds}"), "background": true}),
        )
    };
    let server = model(vec![
        bash("call_1", 41),
        bash("call_2", 42),
        text("Started."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Start two sleeps in the background").await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);

    // Both still run after the turn, oldest first.
    let list = || {
        koda.client
            .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
                thread_id: koda.thread.clone(),
            })
    };
    let running = list().await.unwrap().data;
    assert_eq!(running.len(), 2, "{running:?}");
    assert!(running[0].command.contains("sleep 41"), "{running:?}");
    assert!(running[1].command.contains("sleep 42"), "{running:?}");
    assert!(running[0].cwd.ends_with("project"), "{running:?}");
    assert_eq!(running[0].process_id, running[0].os_pid.to_string());
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!(
        (now_ms - running[0].started_at).abs() < 60_000,
        "{running:?}"
    );

    let terminate = |process_id: &str| {
        koda.client
            .request::<methods::ThreadBackgroundTerminalsTerminate>(
                BackgroundTerminalsTerminateParams {
                    thread_id: koda.thread.clone(),
                    process_id: process_id.to_string(),
                },
            )
    };
    assert!(terminate(&running[0].process_id).await.unwrap().terminated);
    // Not again, and not a process Koda didn't start.
    assert!(!terminate(&running[0].process_id).await.unwrap().terminated);
    assert!(!terminate("1").await.unwrap().terminated);
    let bad = server_error(terminate("sleep").await);
    assert!(bad.message.contains("no background process"), "{bad:?}");
    let left = list().await.unwrap().data;
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].command.contains("sleep 42"), "{left:?}");

    let cleaned = koda
        .client
        .request::<methods::ThreadBackgroundTerminalsClean>(BackgroundTerminalsCleanParams {
            thread_id: koda.thread.clone(),
        })
        .await
        .unwrap();
    assert_eq!(cleaned.terminated, 1);
    assert!(list().await.unwrap().data.is_empty());
    koda.client.shutdown().await;
}

/// A client lists a background command by the model's description of it and
/// reads what it printed, while it runs and after it has exited; the model
/// is still told of the exit, with its last lines.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_command_has_a_name_and_its_output_can_be_read() {
    let server = model(vec![
        tool_call(
            "call_1",
            "Bash",
            json!({
                "command": "echo building; until [ -e go ]; do sleep 0.05; done; echo built",
                "description": "Build the\n project",
                "background": true,
            }),
        ),
        text("Started."),
        text("It is built."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Build it in the background").await;
    koda.until("turn/completed").await;

    let running = koda
        .client
        .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
            thread_id: koda.thread.clone(),
        })
        .await
        .unwrap()
        .data;
    assert_eq!(running.len(), 1, "{running:?}");
    assert_eq!(running[0].description.as_deref(), Some("Build the project"));

    let read = |process_id: &str| {
        koda.client
            .request::<methods::ThreadBackgroundTerminalsRead>(BackgroundTerminalsReadParams {
                thread_id: koda.thread.clone(),
                process_id: process_id.to_string(),
            })
    };
    let until_printed = async |wanted: &str| {
        let deadline = Instant::now() + WAIT;
        loop {
            let answer = read(&running[0].process_id).await.unwrap();
            assert!(!answer.truncated, "{answer:?}");
            if answer.output.as_deref() == Some(wanted) {
                return;
            }
            assert!(Instant::now() < deadline, "not {wanted:?}: {answer:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    until_printed("building\n").await;
    std::fs::write(std::path::Path::new(&running[0].cwd).join("go"), "").unwrap();
    until_printed("building\nbuilt\n").await;
    for unknown in ["1", "sleep"] {
        let bad = server_error(read(unknown).await);
        assert!(bad.message.contains("no background process"), "{bad:?}");
    }

    koda.until("turn/completed").await;
    let requests = chat_requests(&server).await;
    let told = requests.last().unwrap()["messages"].to_string();
    assert!(
        told.contains("Its last lines:\\nbuilding\\nbuilt"),
        "{told}"
    );
    koda.client.shutdown().await;
}

/// A model for a thread that starts a background command and then a
/// background agent given `task`: the main agent's calls take `main` in
/// order, and each of the agent's calls (its prompt holds `task`) gets
/// what `agent` makes.
async fn model_with_agent(
    main: Vec<ResponseTemplate>,
    task: &'static str,
    agent: impl Fn() -> ResponseTemplate + Send + Sync + 'static,
) -> FakeLlmServer {
    use std::sync::Mutex;
    let server = FakeLlmServer::spawn().await;
    let queue = Mutex::new(std::collections::VecDeque::from(main));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let the_agent_s = body["messages"].as_array().is_some_and(|messages| {
                messages
                    .iter()
                    .any(|m| m["role"] == "user" && m["content"].to_string().contains(task))
            });
            if the_agent_s {
                return agent();
            }
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    server
}

impl Koda {
    /// The thread's background commands and agents, once its agent's
    /// first run has its own thread.
    async fn background_with_agent_thread(
        &self,
    ) -> koda_client::protocol::background::BackgroundTerminalsListResponse {
        let deadline = Instant::now() + WAIT;
        loop {
            let listed = self
                .client
                .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
                    thread_id: self.thread.clone(),
                })
                .await
                .unwrap();
            if listed.agents.iter().all(|a| a.thread_id.is_some()) && !listed.agents.is_empty() {
                return listed;
            }
            assert!(Instant::now() < deadline, "no agent thread: {listed:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Whether process `pid` is still running (a zombie, killed and not yet
/// reaped, isn't).
fn process_running(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    !stat.is_empty() && !stat.starts_with('Z')
}

/// Closing a thread stops its background agents and commands, as Codex's
/// thread shutdown closes its spawned agents and terminates its background
/// terminals. Up to 0.8.9 an agent's run went on unseen after its thread
/// closed, its model call answered and its edits made, since the run held
/// the agents' table and the thread's sink.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_thread_stops_its_background_agents_and_commands() {
    use koda_client::protocol::thread::ThreadReadParams;
    const TASK: &str = "Take your time over the audit.";
    const AGENT_THINKS: Duration = Duration::from_secs(2);
    let answered = std::sync::atomic::AtomicBool::new(false);
    let server = model_with_agent(
        vec![
            tool_call(
                "call_1",
                "Bash",
                json!({"command": "sleep 300", "background": true}),
            ),
            tool_call(
                "call_2",
                "InvokeAgent",
                json!({"agent_name": "task", "prompt": TASK, "run_in_background": true}),
            ),
            text("Started."),
        ],
        TASK,
        // Its model is still thinking when the thread closes; once it
        // answers, the agent writes a file, unless it has been stopped.
        move || {
            if answered.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return text("Done.");
            }
            tool_call(
                "call_a",
                "Bash",
                json!({"command": "printf late > late.txt"}),
            )
            .set_delay(AGENT_THINKS)
        },
    )
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Start a command and an agent in the background")
        .await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    let listed = koda.background_with_agent_thread().await;
    assert_eq!(listed.data.len(), 1, "{listed:?}");
    let pid = listed.data[0].os_pid;
    assert!(process_running(pid));
    let agent_thread = listed.agents[0].thread_id.clone().unwrap();

    let closed_at = Instant::now();
    assert_eq!(
        koda.unsubscribe().await,
        ThreadUnsubscribeStatus::Unsubscribed
    );
    // The agent's run ends at once, its turn stored as stopped, rather
    // than when its model answers.
    let read = || {
        koda.client
            .request::<methods::ThreadRead>(ThreadReadParams {
                thread_id: agent_thread.clone(),
                include_turns: true,
            })
    };
    let agent_turn = loop {
        let turn = read().await.unwrap().thread.turns.pop();
        if let Some(turn) = turn.filter(|turn| turn.status != TurnStatus::InProgress) {
            break turn;
        }
        assert!(
            closed_at.elapsed() < Duration::from_secs(5),
            "the agent's run went on after its thread closed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(agent_turn.status, TurnStatus::Interrupted);
    assert!(
        closed_at.elapsed() < Duration::from_secs(5),
        "{:?}",
        closed_at.elapsed()
    );
    // Its command is killed too.
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_running(pid) {
        assert!(Instant::now() < deadline, "sleep {pid} still runs");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // And the agent never gets to act on its model's late answer.
    tokio::time::sleep_until((closed_at + AGENT_THINKS * 2).into()).await;
    assert!(
        !koda.project.join("late.txt").exists(),
        "the agent went on after its thread closed"
    );
    koda.client.shutdown().await;
}

/// An approval a background agent is waiting on when its thread closes is
/// withdrawn (`serverRequest/resolved`), not left for an answer that can't
/// reach anyone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_thread_withdraws_its_background_agent_s_approval() {
    const TASK: &str = "Write the report file.";
    let server = model_with_agent(
        vec![
            tool_call(
                "call_1",
                "InvokeAgent",
                json!({"agent_name": "task", "prompt": TASK, "run_in_background": true}),
            ),
            text("Started."),
        ],
        TASK,
        || asked_write("call_a", "report.txt"),
    )
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Start an agent in the background").await;
    let asked = loop {
        let message = tokio::time::timeout(WAIT, koda.client.next_event())
            .await
            .expect("no approval")
            .expect("the host stopped");
        if let ServerEvent::Request(ServerRequest::ToolCallApproval { id, .. }) = message {
            break id;
        }
    };

    koda.unsubscribe().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let message = tokio::time::timeout_at(deadline.into(), koda.client.next_event())
            .await
            .expect("the agent's approval wasn't withdrawn")
            .expect("the host stopped");
        if let ServerEvent::Notification(ServerNotification::ServerRequestResolved(resolved)) =
            &message
            && resolved.request_id == asked
        {
            break;
        }
    }
    assert!(!koda.project.join("report.txt").exists());
    koda.client.shutdown().await;
}

// ── A background agent follows a stricter thread mode ──────────────────

/// How the scribe's system prompt begins: only its requests have it, so the
/// gate holds them and the model tells them from the main agent's.
const SCRIBE: &str = "You are the gated scribe.";

/// A thread's project with a `scribe` agent of `trust`, whose model is the
/// thread's.
fn with_scribe(trust: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("project/.koda/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("scribe.json"),
        json!({
            "name": "scribe",
            "description": "Writes what it is told to.",
            "system_prompt": SCRIBE,
            "allowed_tools": [],
            "trust": trust,
            "skip_memory": true,
            "model": "stub"
        })
        .to_string(),
    )
    .unwrap();
    dir
}

/// A model whose main agent starts the scribe in the background and ends
/// its turn, and whose scribe gets `scribe`'s replies in order.
async fn model_with_scribe(scribe: Vec<ResponseTemplate>) -> FakeLlmServer {
    use std::sync::Mutex;
    let server = FakeLlmServer::spawn().await;
    let main = Mutex::new(std::collections::VecDeque::from(vec![
        tool_call(
            "call_1",
            "InvokeAgent",
            json!({"agent_name": "scribe", "prompt": "Write the report.", "run_in_background": true}),
        ),
        text("Started."),
    ]));
    let scribe = Mutex::new(std::collections::VecDeque::from(scribe));
    server
        .mount_fn("POST", r".*/chat/completions$", move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let queue = if body["messages"][0]["content"]
                .as_str()
                .is_some_and(|system| system.starts_with(SCRIBE))
            {
                &scribe
            } else {
                &main
            };
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    server
}

/// An agent whose `disallowed_tools` names no tool runs, and the user is told
/// that the entry denies nothing: as a thread opens with it, and as it starts
/// as a sub-agent, waited for or in the background. With `bash` for `Bash` it
/// kept the tool its file means to take away, and nothing said so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_name_no_tool_has_is_said() {
    const SUB: &str = "You are a sub-agent for this test.";
    let look = |agent: &str, in_background: bool| {
        tool_call(
            "call_1",
            "InvokeAgent",
            json!({"agent_name": agent, "prompt": "look", "run_in_background": in_background}),
        )
    };
    let main = std::sync::Mutex::new(std::collections::VecDeque::from(vec![
        look("careless", false),
        look("careful", false),
        look("careless", true),
    ]));
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("POST", r".*/chat/completions$", move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let system = body["messages"][0]["content"].as_str().unwrap_or_default();
            if system.starts_with(SUB) {
                return text("I had a look.");
            }
            main.lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("Done."))
        })
        .await;
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join("project/.koda/agents");
    std::fs::create_dir_all(&agents).unwrap();
    for (name, denied) in [("careless", "bash"), ("careful", "Bash")] {
        let agent = json!({
            "name": name,
            "system_prompt": SUB,
            "trust": "auto",
            "disallowed_tools": [denied],
        });
        std::fs::write(agents.join(format!("{name}.json")), agent.to_string()).unwrap();
    }
    let mut config = config(&server);
    config.agent_name = "main".into();
    config.disallowed_tools = vec!["wrapup".into()];
    let mut koda = Koda::start_in(config, dir).await;

    // Every warning of the thread about the lists, up to the turn's end.
    let about_lists = |messages: &[ServerEvent], thread: &str| -> Vec<String> {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerEvent::Notification(ServerNotification::Warning(w))
                    if w.thread_id.as_deref() == Some(thread)
                        && w.message.contains("disallowed_tools") =>
                {
                    Some(w.message.clone())
                }
                _ => None,
            })
            .collect()
    };
    let thread = koda.thread.clone();
    koda.turn("have them look").await;
    let mut seen = koda.until("turn/completed").await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while about_lists(&seen, &thread).len() < 3 {
        let next = tokio::time::timeout_at(deadline, koda.client.next_event()).await;
        seen.push(
            next.expect("a warning is missing")
                .expect("the host stopped"),
        );
    }
    let mut said = about_lists(&seen, &thread);
    said.sort();
    let entry = |agent: &str, entry: &str| {
        format!(
            "Agent '{agent}': disallowed_tools has entries that match no tool and deny \
             nothing: {entry}. Tool names are matched exactly, capitals included."
        )
    };
    let bash = entry("careless", "`bash` (did you mean `Bash`?)");
    let wrap_up = entry("main", "`wrapup` (did you mean `WrapUp`?)");
    assert_eq!(said, [bash.clone(), bash, wrap_up]);
}

impl Koda {
    /// The thread's background agents, once one is listed with `mode`.
    async fn agents_in(
        &self,
        mode: TrustMode,
    ) -> Vec<koda_client::protocol::background::BackgroundAgent> {
        let deadline = Instant::now() + WAIT;
        loop {
            let agents = self
                .client
                .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
                    thread_id: self.thread.clone(),
                })
                .await
                .unwrap()
                .agents;
            if agents.iter().any(|a| a.mode == mode) {
                return agents;
            }
            assert!(
                Instant::now() < deadline,
                "no agent in {mode:?}: {agents:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Wait until no background agent runs.
    async fn agents_done(&self) {
        let deadline = Instant::now() + WAIT;
        loop {
            let listed = self
                .client
                .request::<methods::ThreadBackgroundTerminalsList>(BackgroundTerminalsListParams {
                    thread_id: self.thread.clone(),
                })
                .await
                .unwrap();
            if listed.agents.is_empty() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the agent never finished: {listed:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// What the scribe's model was told of its calls, at its last request.
async fn scribe_told(server: &FakeLlmServer) -> Vec<String> {
    server
        .chat_messages()
        .await
        .into_iter()
        .rfind(|messages| {
            messages[0]["content"]
                .as_str()
                .is_some_and(|system| system.starts_with(SCRIBE))
        })
        .unwrap_or_default()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// A background agent started in an Auto thread follows the thread into
/// Plan: its next Write is refused as in Plan and its next command runs in
/// Plan's read-only sandbox, and the list shows it in Plan. Koda departs
/// from Codex here, whose child keeps the mode it was spawned with, and
/// follows Claude Code's teammates, which run in the lead's current mode.
/// Up to 0.8.9 the agent kept the Auto of the turn that started it, and
/// wrote both files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_agent_follows_its_thread_into_plan() {
    let dir = with_scribe("auto");
    let written = dir.path().join("project/written.txt");
    let server = model_with_scribe(vec![
        koda_test_utils::openai::tool_calls(&[
            (
                "call_w",
                "Write",
                json!({"file_path": written, "content": "x"}),
            ),
            (
                "call_b",
                "Bash",
                json!({"command": "printf x > touched.txt"}),
            ),
        ]),
        text("Done."),
    ])
    .await;
    // The scribe's first reply waits until the thread is in Plan.
    let gate = server.gate(SCRIBE).await;
    let mut config = config(&server);
    config.base_url = gate.url();
    let mut koda = Koda::start_in(config, dir).await;
    koda.turn("Have the scribe write the report").await;
    koda.until("turn/completed").await;
    let agents = koda.agents_in(TrustMode::Auto).await;
    assert_eq!(agents.len(), 1, "{agents:?}");

    koda.update(None, Some(TrustMode::Plan)).await.unwrap();
    assert_eq!(koda.settings_updated().await.mode, TrustMode::Plan);
    koda.agents_in(TrustMode::Plan).await;
    gate.release();
    koda.agents_done().await;

    // The two calls' results, in the order they ended.
    let told = scribe_told(&server).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told.iter()
            .any(|result| result == koda_core::trust::PLAN_BLOCKED_MESSAGE),
        "the Write wasn't refused as in Plan: {told:?}"
    );
    assert!(
        told.iter().any(
            |result| result.contains("Operation not permitted") || result.contains("Read-only")
        ),
        "the command didn't run in Plan's sandbox: {told:?}"
    );
    assert!(!written.exists(), "{told:?}");
    assert!(!koda.project.join("touched.txt").exists(), "{told:?}");
    koda.client.shutdown().await;
}

/// A switch back to Auto gives a running agent back no more than it started
/// with: an agent declared Plan stays Plan in a thread switched Auto, Plan,
/// Auto, and the list says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_switch_back_to_auto_never_widens_a_plan_agent() {
    let dir = with_scribe("plan");
    let written = dir.path().join("project/written.txt");
    let server = model_with_scribe(vec![
        tool_call(
            "call_w",
            "Write",
            json!({"file_path": written, "content": "x"}),
        ),
        text("Done."),
    ])
    .await;
    let gate = server.gate(SCRIBE).await;
    let mut config = config(&server);
    config.base_url = gate.url();
    let mut koda = Koda::start_in(config, dir).await;
    koda.turn("Have the scribe write the report").await;
    koda.until("turn/completed").await;
    koda.agents_in(TrustMode::Plan).await;

    for mode in [TrustMode::Plan, TrustMode::Auto] {
        koda.update(None, Some(mode)).await.unwrap();
        assert_eq!(koda.settings_updated().await.mode, mode);
    }
    let agents = koda.agents_in(TrustMode::Plan).await;
    assert_eq!(agents[0].mode, TrustMode::Plan, "{agents:?}");
    gate.release();
    koda.agents_done().await;

    let told = scribe_told(&server).await;
    assert_eq!(told, [koda_core::trust::PLAN_BLOCKED_MESSAGE]);
    assert!(!written.exists());
    koda.client.shutdown().await;
}

/// A call that waited for its approval while the thread switched to Plan
/// isn't run on the yes: Plan refuses it, as it would have refused it had
/// it come after the switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_approved_after_a_switch_to_plan_is_refused() {
    let server = model_with_scribe(vec![asked_write("call_a", "asked.txt"), text("Done.")]).await;
    // The scribe asks only once the main turn has ended, so the switch
    // applies at once.
    let gate = server.gate(SCRIBE).await;
    let mut config = config(&server);
    config.base_url = gate.url();
    let mut koda = Koda::start_in(config, with_scribe("auto")).await;
    koda.turn("Have the scribe write the report").await;
    koda.until("turn/completed").await;
    gate.release();
    let asked = koda.request().await;
    let ServerRequest::ToolCallApproval { id, .. } = &asked else {
        panic!("expected an approval, got {asked:?}");
    };

    koda.update(None, Some(TrustMode::Plan)).await.unwrap();
    assert_eq!(koda.settings_updated().await.mode, TrustMode::Plan);
    koda.answer(id, json!({"decision": "accept"})).await;
    koda.agents_done().await;

    let told = scribe_told(&server).await;
    assert_eq!(told, [koda_core::trust::PLAN_BLOCKED_MESSAGE]);
    assert!(!koda.project.join("asked.txt").exists());
    koda.client.shutdown().await;
}

/// `agent/list` names the sub-agents the model can call: Koda's own, the
/// user's and the project's, a project's `.koda/agents/` winning.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_list_names_builtin_user_and_project_agents() {
    let dir = tempfile::tempdir().unwrap();
    let home = koda_home(&dir);
    let agent = |folder: &std::path::Path, name: &str, description: &str| {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(
            folder.join(format!("{name}.json")),
            json!({"name": name, "description": description, "system_prompt": "You help."})
                .to_string(),
        )
        .unwrap();
    };
    let project = dir.path().join("project");
    agent(&home.join("agents"), "mine", "The user's");
    agent(&home.join("agents"), "shared", "The user's version");
    agent(
        &project.join(".koda/agents"),
        "shared",
        "The project's version",
    );
    let server = model(vec![]).await;
    let koda = Koda::start_in(config(&server), dir).await;

    let listed = koda
        .client
        .request::<methods::AgentList>(AgentListParams {
            thread_id: koda.thread.clone(),
        })
        .await
        .unwrap()
        .data;
    let find = |name: &str| listed.iter().find(|a| a.name == name);
    assert_eq!(
        find("explore").map(|a| a.source),
        Some(AgentSource::Builtin)
    );
    assert_eq!(find("mine").map(|a| a.source), Some(AgentSource::User));
    let shared = find("shared").unwrap();
    assert_eq!(shared.source, AgentSource::Project);
    assert_eq!(shared.description, "The project's version");
    let names: Vec<&str> = listed.iter().map(|a| a.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
    koda.client.shutdown().await;
}

/// `skills/list`, Codex's request: the host's project by default, with the
/// built-in, user and project skills in Codex's scopes, the files that
/// didn't load in `errors`, and any other folder asked about.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skills_list_names_each_skill_its_scope_and_the_files_that_failed() {
    use koda_client::protocol::skills::{SkillScope, SkillsListParams};
    let dir = tempfile::tempdir().unwrap();
    let skill = |root: &std::path::Path, folder: &str, text: &str| {
        let folder = root.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), text).unwrap();
        folder.join("SKILL.md")
    };
    let project = dir.path().join("project");
    let other = dir.path().join("other");
    let user_skills = koda_home(&dir).join("skills");
    // Where the built-in skills are written, as Codex writes its system skills.
    let system_skill = |name: &str| {
        user_skills
            .join(".system")
            .join(name)
            .join("SKILL.md")
            .display()
            .to_string()
    };
    let project_skills = project.join(".koda/skills");
    skill(
        &user_skills,
        "mine",
        "---\nname: mine\ndescription: The user's\n---\nBody",
    );
    let ours = skill(
        &project_skills,
        "ours",
        "---\nname: ours\ndescription: The project's\nuser_invocable: false\n---\nBody",
    );
    let broken = skill(&project_skills, "broken", "No frontmatter here.");
    skill(
        &other.join(".koda/skills"),
        "elsewhere",
        "---\nname: elsewhere\ndescription: Another folder's\n---\nBody",
    );
    let server = model(vec![]).await;
    let koda = Koda::start_in(config(&server), dir).await;

    let listed = koda
        .client
        .request::<methods::SkillsList>(SkillsListParams::default())
        .await
        .unwrap()
        .data;
    assert_eq!(listed.len(), 1);
    let here = &listed[0];
    let find = |name: &str| here.skills.iter().find(|s| s.name == name).unwrap();
    assert_eq!(find("code-review").scope, SkillScope::System);
    assert_eq!(
        find("code-review").path.as_deref(),
        Some(system_skill("code-review").as_str())
    );
    assert_eq!(find("koda-docs").scope, SkillScope::System);
    assert_eq!(
        find("koda-docs").path.as_deref(),
        Some(system_skill("koda-docs").as_str())
    );
    assert_eq!(find("mine").scope, SkillScope::User);
    let ours_listed = find("ours");
    assert_eq!(ours_listed.scope, SkillScope::Repo);
    assert_eq!(
        ours_listed.path.as_deref(),
        Some(ours.display().to_string().as_str())
    );
    assert!(!ours_listed.user_invocable && ours_listed.enabled);
    assert!(here.skills.iter().all(|s| s.name != "elsewhere"));
    assert_eq!(here.errors.len(), 1, "{:?}", here.errors);
    assert_eq!(here.errors[0].path, broken.display().to_string());
    assert!(
        here.errors[0].message.contains("frontmatter"),
        "{:?}",
        here.errors
    );

    let elsewhere = koda
        .client
        .request::<methods::SkillsList>(SkillsListParams {
            cwds: vec![other.display().to_string()],
        })
        .await
        .unwrap()
        .data;
    assert_eq!(elsewhere[0].cwd, other.display().to_string());
    let names: Vec<&str> = elsewhere[0]
        .skills
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert!(
        names.contains(&"elsewhere") && names.contains(&"mine"),
        "{names:?}"
    );
    assert!(!names.contains(&"ours"), "{names:?}");
    assert!(elsewhere[0].errors.is_empty());
    koda.client.shutdown().await;
}

// ── What a client renders from (6h-a) ───────────────────────────────────

/// An edit's call item carries its diff in Codex's `changes` shape, and a
/// new file's carries its content. In Auto neither asks first: inside the
/// project, and in a temp folder, the file tools run without asking.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edits_item_carries_its_diff() {
    use koda_client::protocol::item::PatchChangeKind;
    let server = model(vec![
        // Koda edits only a file the model has read.
        tool_call("call_r", "Read", json!({"file_path": "a.txt"})),
        tool_call(
            "call_e",
            "Edit",
            json!({"file_path": "a.txt", "old_str": "two", "new_str": "three"}),
        ),
        tool_call(
            "call_w",
            "Write",
            json!({"file_path": "new.txt", "content": "fresh\n"}),
        ),
        text("Done."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/a.txt"), "one\ntwo\n").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;
    koda.turn("Edit a.txt and write new.txt").await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    assert!(
        !messages
            .iter()
            .any(|m| matches!(m, ServerEvent::Request(_))),
        "{}",
        names(&messages)
    );

    let changes_of = |call: &str| {
        completed(&messages)
            .into_iter()
            .find_map(|item| match item {
                Item::ToolCall { id, changes, .. } if id == call => Some(changes.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {call}: {}", names(&messages)))
    };
    let edited = changes_of("call_e");
    assert_eq!(edited.len(), 1, "{edited:?}");
    let change = &edited[0];
    assert_eq!(change.path, "a.txt");
    assert_eq!(change.kind, PatchChangeKind::Update { move_path: None });
    assert!(
        change.diff.starts_with("@@ -1,2 +1,2 @@"),
        "{}",
        change.diff
    );
    assert!(change.diff.contains("\n-two\n+three\n"), "{}", change.diff);
    let written = changes_of("call_w");
    assert_eq!(written[0].kind, PatchChangeKind::Add);
    assert_eq!(written[0].diff, "fresh\n");
    assert_eq!(
        std::fs::read_to_string(koda.project.join("a.txt")).unwrap(),
        "one\nthree\n"
    );
    koda.client.shutdown().await;
}

fn token_usage(messages: &[ServerEvent]) -> Vec<&koda_client::protocol::thread::TokenUsage> {
    messages
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ThreadTokenUsageUpdated(n)) => {
                Some(&n.token_usage)
            }
            _ => None,
        })
        .collect()
}

/// `thread/tokenUsage/updated` goes out after each model call, with the
/// provider's counts, as Codex sends its token count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn token_usage_is_sent_after_each_model_call() {
    let server = model(vec![
        tool_call("call_1", "List", json!({})),
        text("Listed."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("List the files").await;
    let messages = koda.until("turn/completed").await;
    // Each call says what it does, as its approval would: List only reads.
    let effects: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ItemStarted(n)) => match &n.item {
                Item::ToolCall { tool, effect, .. } => Some((tool.clone(), *effect)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        effects,
        [(
            "List".to_string(),
            Some(koda_client::protocol::item::ToolEffect::ReadOnly)
        )]
    );
    let usage = token_usage(&messages);
    assert_eq!(usage.len(), 2, "{}", names(&messages));
    assert_eq!(usage[0].last.input_tokens, 100);
    assert_eq!(usage[0].total.total_tokens, 110);
    let last = usage[1];
    assert_eq!(last.model_context_window, Some(100_000));
    assert_eq!(last.last.input_tokens, 200);
    assert_eq!(last.last.output_tokens, 20);
    assert_eq!(last.total.input_tokens, 300);
    assert_eq!(last.total.output_tokens, 30);
    koda.client.shutdown().await;
}

/// Usage is counted by agent, and a resumed thread's count goes on from
/// what it stored, re-sent to the client that resumed it, as Codex replays
/// a thread's token usage on attach. A listed thread carries the mode it
/// last ran in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_is_split_by_agent_and_restored_on_resume() {
    use koda_client::protocol::thread::ThreadListParams;
    let server = model(vec![
        tool_call(
            "call_agent",
            "InvokeAgent",
            json!({"agent_name": "explore", "prompt": "What does notes.txt say?"}),
        ),
        whole(json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_read",
                "type": "function",
                "function": {"name": "Read", "arguments": json!({"file_path": "notes.txt"}).to_string()},
            }],
        })),
        whole(json!({"role": "assistant", "content": "It says 42."})),
        text("The notes say 42."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/notes.txt"), "42\n").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;
    let turn_id = koda.turn("Ask a sub-agent about the notes").await;
    let messages = koda.until("turn/completed").await;
    let live = (*token_usage(&messages).last().expect("usage was sent")).clone();
    let explore = &live.by_agent["explore"];
    assert_eq!(
        (
            explore.input_tokens,
            explore.output_tokens,
            explore.model_calls
        ),
        (100, 10, 2),
        "{live:#?}"
    );
    assert_eq!(live.by_agent["main"].model_calls, 2, "{live:#?}");
    assert_eq!(live.by_agent.len(), 2, "{live:#?}");
    let summed: u64 = live.by_agent.values().map(|u| u.input_tokens).sum();
    assert_eq!(live.total.input_tokens, summed);

    // A mode set for it is stored with it.
    koda.client
        .request::<methods::ThreadSettingsUpdate>(
            koda_client::protocol::thread::ThreadSettingsUpdateParams {
                thread_id: koda.thread.clone(),
                mode: Some(koda_client::protocol::state::TrustMode::Plan),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        koda.unsubscribe().await,
        ThreadUnsubscribeStatus::Unsubscribed
    );
    let listed = koda
        .client
        .request::<methods::ThreadList>(ThreadListParams::default())
        .await
        .unwrap()
        .data;
    let mine = listed.iter().find(|s| s.id == koda.thread).unwrap();
    assert_eq!(
        mine.mode,
        Some(koda_client::protocol::state::TrustMode::Plan),
        "the mode it last ran in"
    );

    koda.client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: koda.thread.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    let opened = koda.until("thread/tokenUsage/updated").await;
    let restored = match opened.last() {
        Some(ServerEvent::Notification(ServerNotification::ThreadTokenUsageUpdated(n))) => n,
        other => panic!("expected the restored usage, got {other:?}"),
    };
    assert_eq!(
        restored.turn_id, turn_id,
        "on the turn it was last counted on"
    );
    assert_eq!(restored.token_usage.by_agent, live.by_agent);
    assert_eq!(restored.token_usage.total, live.total);
    // How full the context was: the thread's own latest call, as stored,
    // so a meter is right before the next call.
    assert_eq!(
        restored.token_usage.last.input_tokens,
        live.last.input_tokens
    );
    assert!(restored.token_usage.last.total_tokens > 0, "{restored:?}");
    koda.client.shutdown().await;
}

/// A sub-agent's reply with `message` as its assistant message: streamed,
/// as a sub-agent runs the main loop.
fn whole(message: Value) -> ResponseTemplate {
    koda_test_utils::openai::sse_message(&message, 50, 5)
}

/// A resumed thread returns its turns exactly as they were sent;
/// `thread/read` returns them without opening it. A sub-agent's turn is
/// its own thread's, as a Codex child thread's: sent under that thread's
/// id with its call's id, and read back from that thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario told in order: run the turns, resume, read, then the sub-agent's thread"
)]
async fn a_resumed_thread_returns_its_turns_as_they_were_sent() {
    use koda_client::protocol::thread::ThreadReadParams;
    let server = model(vec![
        tool_call(
            "call_agent",
            "InvokeAgent",
            json!({"agent_name": "explore", "prompt": "What does notes.txt say?"}),
        ),
        // The sub-agent.
        whole(json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_read",
                "type": "function",
                "function": {"name": "Read", "arguments": json!({"file_path": "notes.txt"}).to_string()},
            }],
        })),
        whole(json!({"role": "assistant", "content": "It says 42."})),
        // The thread again.
        text("The notes say 42."),
        text("Yes."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/notes.txt"), "42\n").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;
    koda.turn("Ask a sub-agent about the notes").await;
    let first = koda.until("turn/completed").await;
    koda.turn("Sure?").await;
    let second = koda.until("turn/completed").await;
    // The sub-agent's turn: its own thread's, with its call's id, its
    // call there and not in the thread's turn.
    let child_items: Vec<(String, Item)> = first
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ItemCompleted(n))
                if n.thread_id != koda.thread =>
            {
                assert_eq!(n.turn_id, "call_agent");
                Some((n.thread_id.clone(), n.item.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(
        child_items
            .iter()
            .any(|(_, item)| matches!(item, Item::ToolCall { id, .. } if id == "call_read")),
        "{child_items:#?}"
    );
    let child = child_items[0].0.clone();
    // Each turn as the client saw it: the turn as it completed, and the
    // thread's own completed items.
    let own = |m: &&ServerEvent| thread_of(m).as_deref() == Some(koda.thread.as_str());
    let live: Vec<koda_client::protocol::turn::Turn> = [first, second]
        .iter()
        .map(|messages| {
            let mut turn = turn_completed(messages).clone();
            // When each item started, from its `item/started`.
            let started: std::collections::HashMap<String, i64> = messages
                .iter()
                .filter(own)
                .filter_map(|m| match m {
                    ServerEvent::Notification(ServerNotification::ItemStarted(n)) => {
                        Some((n.item.id().to_string(), n.started_at_ms))
                    }
                    _ => None,
                })
                .collect();
            turn.items = messages
                .iter()
                .filter(own)
                .filter_map(|m| match m {
                    ServerEvent::Notification(ServerNotification::ItemCompleted(n)) => {
                        Some(TurnItem {
                            item: n.item.clone(),
                            started_at_ms: started.get(n.item.id()).copied(),
                            completed_at_ms: Some(n.completed_at_ms),
                        })
                    }
                    _ => None,
                })
                .collect();
            turn
        })
        .collect();
    // The call names the sub-agent's thread, as Codex's collab item names
    // its receiver threads; the thread's turn has none of its steps.
    assert!(
        live[0].items.iter().any(|i| matches!(
            &i.item,
            Item::ToolCall { id, receiver_thread_ids, .. }
                if id == "call_agent" && *receiver_thread_ids == vec![child.clone()]
        )),
        "{live:#?}"
    );
    assert!(
        !live[0]
            .items
            .iter()
            .any(|i| matches!(&i.item, Item::ToolCall { id, .. } if id == "call_read")),
        "{live:#?}"
    );
    assert_eq!(
        koda.unsubscribe().await,
        ThreadUnsubscribeStatus::Unsubscribed
    );

    // Read without opening: the stored form, turns only when asked.
    let read = |include_turns| {
        koda.client
            .request::<methods::ThreadRead>(ThreadReadParams {
                thread_id: koda.thread.clone(),
                include_turns,
            })
    };
    let bare = read(false).await.unwrap().thread;
    assert_eq!(bare.id, koda.thread);
    assert!(bare.turns.is_empty());
    assert!(
        bare.tools.is_none() && bare.context_window.is_none(),
        "a closed thread isn't running with anything"
    );
    assert_eq!(
        bare.model.as_deref(),
        Some("stub"),
        "the model it last ran with, as stored"
    );
    let read_back = read(true).await.unwrap().thread.turns;

    let resumed = koda
        .client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: koda.thread.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread
        .turns;
    assert_eq!(resumed, read_back);
    // Exactly as sent: ids, statuses, usage and items.
    assert_eq!(resumed, live);
    // A turn run after resuming follows them.
    koda.turn("And now?").await;
    koda.until("turn/completed").await;
    let after = koda
        .client
        .request::<methods::ThreadRead>(ThreadReadParams {
            thread_id: koda.thread.clone(),
            include_turns: true,
        })
        .await
        .unwrap()
        .thread
        .turns;
    assert_eq!(after.len(), 3);
    assert_eq!(after[..2], live[..]);
    assert_eq!(after[2].status, TurnStatus::Completed);
    let error = server_error(
        koda.client
            .request::<methods::ThreadRead>(ThreadReadParams {
                thread_id: "no-such-thread".to_string(),
                include_turns: true,
            })
            .await,
    );
    assert_eq!(error.code, codes::INVALID_PARAMS);
    koda.client.shutdown().await;
}

/// An MCP server with resources: `note://welcome` to read, and an MCP Apps
/// page (`ui://panel`), which is left out of the list.
fn mcp_resource_server(dir: &std::path::Path) -> String {
    let script = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{},"resources":{}},"serverInfo":{"name":"notes","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id" ;;
    *'"method":"resources/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"uri":"note://welcome","name":"welcome","description":"The welcome note","mimeType":"text/markdown"},{"uri":"ui://panel","name":"panel","mimeType":"text/html;profile=mcp-app"}]}}\n' "$id" ;;
    *'"method":"resources/read"'*'note://welcome'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"contents":[{"uri":"note://welcome","mimeType":"text/markdown","text":"Welcome to the notes server."}]}}\n' "$id" ;;
    *'"method":"resources/read"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32002,"message":"Resource not found"}}\n' "$id" ;;
  esac
done
"#;
    let path = dir.join(format!("mcp-{}.sh", uuid_like()));
    std::fs::write(&path, script).unwrap();
    path.display().to_string()
}

/// `@server:uri` reads an MCP resource and sends it with the text, marked
/// as data, as Claude Code attaches a mentioned resource; the servers'
/// resources are listed for a client's `@` menu, MCP Apps pages left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mentioned_mcp_resource_is_read_and_sent() {
    let server = model(vec![text("Read."), text("Not there.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let script = mcp_resource_server(koda._dir.path());
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();
    koda.switch_to_new_thread().await;
    koda.until_mcp("notes", McpServerStartupState::Ready).await;

    let listed = koda.mcp_status(Some(&koda.thread)).await;
    let uris: Vec<&str> = listed[0].resources.iter().map(|r| r.uri.as_str()).collect();
    assert_eq!(uris, vec!["note://welcome"], "{listed:?}");
    assert_eq!(
        listed[0].resources[0].description.as_deref(),
        Some("The welcome note")
    );

    let thread = koda.thread.clone();
    let start = |path: &str| TurnStartParams {
        thread_id: thread.clone(),
        input: vec![
            UserInput::text(format!("summarize @{path}")),
            UserInput::mention(path),
        ],
        client_user_message_id: None,
        mode: None,
        output_schema: None,
    };
    koda.client
        .request::<methods::TurnStart>(start("notes:note://welcome"))
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await[0]["messages"].to_string();
    assert!(
        sent.contains(r#"<resource server=\"notes\" uri=\"note://welcome\">"#),
        "{sent}"
    );
    assert!(sent.contains("Welcome to the notes server."), "{sent}");
    assert!(sent.contains("EXTERNAL_CONTENT"), "marked as data: {sent}");

    koda.client
        .request::<methods::TurnStart>(start("notes:note://missing"))
        .await
        .unwrap();
    koda.until("turn/completed").await;
    let sent = chat_requests(&server).await[1]["messages"].to_string();
    assert!(sent.contains("Not read:"), "{sent}");
    koda.client.shutdown().await;
}

/// The configured listing says how Koda authenticates to each server, and
/// an OAuth sign-in is only for an HTTP server Koda would connect to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_status_and_sign_in_refusals() {
    use koda_client::protocol::mcp::{
        McpAuthStatus, McpServerOauthLoginParams, McpServerOauthLogoutParams,
    };
    let server = model(vec![]).await;
    let koda = Koda::start(config(&server)).await;
    koda.write_config(&[
        ("mcp_servers.local", json!({"command": "true"})),
        (
            "mcp_servers.tokened",
            json!({"url": "https://mcp.example.com/mcp", "bearer_token_env_var": "EXAMPLE_TOKEN"}),
        ),
        (
            "mcp_servers.plain",
            json!({"url": "https://mcp.example.com/mcp"}),
        ),
        (
            "mcp_servers.inside",
            json!({"url": "http://127.0.0.1:9/mcp"}),
        ),
    ])
    .await
    .unwrap();
    let listed = koda.mcp_status(None).await;
    let auth = |name: &str| {
        listed
            .iter()
            .find(|s| s.name == name)
            .and_then(|s| s.auth_status)
    };
    assert_eq!(auth("local"), Some(McpAuthStatus::Unsupported));
    assert_eq!(auth("tokened"), Some(McpAuthStatus::BearerToken));
    assert_eq!(auth("plain"), Some(McpAuthStatus::Unknown));

    let login = |name: &str| {
        koda.client
            .request::<methods::McpServerOauthLogin>(McpServerOauthLoginParams {
                name: name.into(),
                scopes: None,
            })
    };
    let stdio = server_error(login("local").await);
    assert!(stdio.message.contains("stdio server"), "{stdio:?}");
    let missing = server_error(login("nowhere").await);
    assert!(missing.message.contains("no MCP server"), "{missing:?}");
    let inside = server_error(login("inside").await);
    assert!(inside.message.contains("loopback"), "{inside:?}");

    let logout = koda
        .client
        .request::<methods::McpServerOauthLogout>(McpServerOauthLogoutParams {
            name: "plain".into(),
        })
        .await
        .unwrap();
    assert!(!logout.removed);
    koda.client.shutdown().await;
}

/// A stdio MCP server whose `book` tool asks for a date with
/// `elicitation/create` before it answers.
fn mcp_eliciting_server(dir: &std::path::Path) -> String {
    let script = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      case "$line" in
        *'"elicitation"'*) printf '%s\n' "$line" | grep -q '"form"' && touch "$0.elicits" ;;
      esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"booking","version":"0.1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"book","description":"Book a slot","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      call=$id
      printf '{"jsonrpc":"2.0","id":900,"method":"elicitation/create","params":{"mode":"form","message":"Which date?","requestedSchema":{"type":"object","properties":{"date":{"type":"string","title":"Date"}},"required":["date"]}}}\n'
      IFS= read -r reply
      case "$reply" in
        *'"accept"'*)
          date=$(printf '%s\n' "$reply" | sed -n 's/.*"date":"\([^"]*\)".*/\1/p')
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"booked %s"}]}}\n' "$call" "$date" ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"not booked"}]}}\n' "$call" ;;
      esac ;;
  esac
done
"#;
    let path = dir.join(format!("mcp-{}.sh", uuid_like()));
    std::fs::write(&path, script).unwrap();
    path.display().to_string()
}

/// An MCP server's request for input during a tool call reaches the client
/// as `mcpServer/elicitation/request`, as Codex sends it; the answer goes
/// back to the server, and the tool's result carries it. Koda tells the
/// server it can elicit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_servers_request_for_input_reaches_the_client() {
    use koda_client::protocol::mcp::McpServerStartupState;
    let server = model(vec![
        tool_call("call_1", "booking__book", json!({})),
        text("Booked."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    let script = mcp_eliciting_server(koda._dir.path());
    koda.write_config(&[(
        "mcp_servers.booking",
        json!({"command": "sh", "args": [script.clone()]}),
    )])
    .await
    .unwrap();
    koda.switch_to_new_thread().await;
    koda.until_mcp("booking", McpServerStartupState::Ready)
        .await;
    assert!(
        std::path::Path::new(&format!("{script}.elicits")).exists(),
        "Koda didn't tell the server it can elicit forms"
    );

    koda.turn("Book a slot").await;
    let request = koda.request().await;
    let ServerRequest::McpServerElicitation { id, params } = &request else {
        panic!("expected an elicitation, got {request:?}");
    };
    assert_eq!(params.server_name, "booking");
    assert_eq!(params.message, "Which date?");
    assert_eq!(
        params.requested_schema.as_ref().unwrap()["required"],
        json!(["date"])
    );
    koda.answer(
        id,
        json!({"action": "accept", "content": {"date": "2026-12-01"}}),
    )
    .await;

    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    let requests = chat_requests(&server).await;
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("booked 2026-12-01"),
        "{}",
        requests[1]["messages"]
    );
    koda.client.shutdown().await;
}

/// With an MCP server, the model gets Codex's resource tools: it lists the
/// server's resources and reads one, and the text comes back marked as the
/// server's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_model_lists_and_reads_mcp_resources() {
    let server = model(vec![
        tool_call("call_1", "ListMcpResources", json!({})),
        tool_call(
            "call_2",
            "ReadMcpResource",
            json!({"server": "notes", "uri": "note://welcome"}),
        ),
        text("Read it."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    let script = mcp_resource_server(koda._dir.path());
    koda.write_config(&[(
        "mcp_servers.notes",
        json!({"command": "sh", "args": [script]}),
    )])
    .await
    .unwrap();
    koda.switch_to_new_thread().await;
    koda.until_mcp("notes", McpServerStartupState::Ready).await;

    koda.turn("What notes are there?").await;
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
    assert!(offered(&server, 0, "ListMcpResources").await);
    assert!(offered(&server, 0, "ReadMcpResource").await);
    assert!(offered(&server, 0, "ListMcpResourceTemplates").await);
    let requests = chat_requests(&server).await;
    let listed = requests[1]["messages"].to_string();
    assert!(listed.contains("note://welcome"), "{listed}");
    assert!(!listed.contains("ui://panel"), "{listed}");
    let read = requests[2]["messages"].to_string();
    assert!(read.contains("Welcome to the notes server."), "{read}");
    assert!(read.contains("EXTERNAL_CONTENT"), "{read}");
    koda.client.shutdown().await;
}

/// `thread/revert` takes a turn and every later one out of the history,
/// as Codex's `thread/revert` does: the next prompt goes out without them,
/// and the stored turns end before them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewind_takes_turns_out_of_the_history() {
    use koda_client::protocol::thread::{ThreadRevertParams, ThreadTurnsListParams};
    let server = model(vec![text("One."), text("Two."), text("Three.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("first prompt").await;
    koda.until("turn/completed").await;
    let second = koda.turn("second prompt").await;
    koda.until("turn/completed").await;

    let rewind = |turn: &str| {
        koda.client
            .request::<methods::ThreadRevert>(ThreadRevertParams {
                thread_id: koda.thread.clone(),
                before_turn_id: turn.to_string(),
            })
    };
    let unknown = server_error(rewind("no-such-turn").await);
    assert!(unknown.message.contains("no turn"), "{unknown:?}");
    rewind(&second).await.unwrap();
    // Every client of the thread hears of it, as Codex's `thread/reverted`.
    let heard = koda.until("thread/reverted").await;
    let reverted = wire(heard.last().unwrap());
    assert_eq!(reverted["params"]["threadId"], koda.thread.as_str());

    let turns = koda
        .client
        .request::<methods::ThreadTurnsList>(ThreadTurnsListParams {
            thread_id: koda.thread.clone(),
            cursor: None,
            limit: None,
            sort_direction: None,
        })
        .await
        .unwrap();
    assert_eq!(turns.data.len(), 1, "{:?}", turns.data);
    assert_ne!(turns.data[0].id, second);

    koda.turn("third prompt").await;
    koda.until("turn/completed").await;
    let requests = chat_requests(&server).await;
    let sent = requests[2]["messages"].to_string();
    assert!(sent.contains("first prompt"), "{sent}");
    assert!(sent.contains("third prompt"), "{sent}");
    assert!(!sent.contains("second prompt"), "{sent}");
    assert!(!sent.contains("Two."), "{sent}");
    koda.client.shutdown().await;
}

/// A fork rewinds to a turn it copied from its source as the source would:
/// the fork keeps the turns before it, and the source keeps them all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_rewinds_to_a_turn_it_copied() {
    use koda_client::protocol::thread::{
        ThreadForkParams, ThreadRevertParams, ThreadTurnsListParams,
    };
    let replies = ["One.", "Two.", "Three.", "Four."];
    let server = model(replies.into_iter().map(text).collect()).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("first prompt").await;
    koda.until("turn/completed").await;
    let second = koda.turn("second prompt").await;
    koda.until("turn/completed").await;
    let source = koda.thread.clone();
    let fork = koda
        .client
        .request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: source.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread
        .id;

    koda.thread = fork.clone();
    koda.client
        .request::<methods::ThreadRevert>(ThreadRevertParams {
            thread_id: fork.clone(),
            before_turn_id: second.clone(),
        })
        .await
        .unwrap();
    let heard = koda.until("thread/reverted").await;
    assert_eq!(
        wire(heard.last().unwrap())["params"]["threadId"],
        fork.as_str()
    );
    let turns = |thread: &str| {
        koda.client
            .request::<methods::ThreadTurnsList>(ThreadTurnsListParams {
                thread_id: thread.to_string(),
                cursor: None,
                limit: None,
                sort_direction: None,
            })
    };
    let kept = turns(&fork).await.unwrap().data;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_ne!(kept[0].id, second);
    assert_eq!(turns(&source).await.unwrap().data.len(), 2);

    // The fork goes on from the first turn, the source from the second.
    koda.turn("third prompt").await;
    koda.until("turn/completed").await;
    koda.thread = source;
    koda.turn("fourth prompt").await;
    koda.until("turn/completed").await;
    let requests = chat_requests(&server).await;
    let sent = |n: usize, has: &[&str], lacks: &[&str]| {
        let sent = requests[n]["messages"].to_string();
        for said in has {
            assert!(sent.contains(said), "{said:?} not sent: {sent}");
        }
        for said in lacks {
            assert!(!sent.contains(said), "{said:?} sent: {sent}");
        }
    };
    sent(
        2,
        &["first prompt", "One.", "third prompt"],
        &["second prompt", "Two."],
    );
    sent(
        3,
        &[
            "first prompt",
            "One.",
            "second prompt",
            "Two.",
            "fourth prompt",
        ],
        &["third prompt"],
    );
    koda.client.shutdown().await;
}

// ── Protocol gaps ───────────────────────────────────────────────────────

use koda_client::protocol::feedback::{FeedbackSaveParams, FeedbackSaveResponse};
use koda_client::protocol::goal::{
    GoalStatus, ThreadGoalClearParams, ThreadGoalClearResponse, ThreadGoalClearedNotification,
    ThreadGoalGetParams, ThreadGoalSetParams,
};
use koda_client::protocol::turn::{PlanStep, PlanStepStatus, TurnPlanUpdatedNotification};

impl Koda {
    /// Every message up to and including the first that `done` holds for.
    async fn until_matching(
        &mut self,
        what: &str,
        done: impl Fn(&ServerEvent) -> bool,
    ) -> Vec<ServerEvent> {
        let mut seen = Vec::new();
        loop {
            let message = tokio::time::timeout(WAIT, self.client.next_event())
                .await
                .unwrap_or_else(|_| panic!("no {what} within {WAIT:?}; saw {}", names(&seen)))
                .expect("the host stopped");
            let stop = done(&message);
            seen.push(message);
            if stop {
                return seen;
            }
        }
    }

    /// Every message up to and including the next server request.
    async fn until_request(&mut self) -> Vec<ServerEvent> {
        self.until_matching("server request", |m| matches!(m, ServerEvent::Request(_)))
            .await
    }

    /// Every message up to and including turn `turn_id`'s `turn/completed`.
    async fn until_turn_completed(&mut self, turn_id: &str) -> Vec<ServerEvent> {
        self.until_matching("turn/completed", |m| {
            matches!(m, ServerEvent::Notification(ServerNotification::TurnCompleted(n))
                if n.turn.id == turn_id)
        })
        .await
    }

    /// Start a turn on `thread`, which may be any thread open on the host.
    async fn turn_in(&self, thread: &str, input: &str) -> String {
        self.client
            .request::<methods::TurnStart>(TurnStartParams {
                thread_id: thread.to_string(),
                input: vec![UserInput::text(input.to_string())],
                client_user_message_id: None,
                mode: None,
                output_schema: None,
            })
            .await
            .unwrap()
            .turn
            .id
    }

    async fn clear_goal(&self) -> ThreadGoalClearResponse {
        self.client
            .request::<methods::ThreadGoalClear>(ThreadGoalClearParams {
                thread_id: self.thread.clone(),
            })
            .await
            .unwrap()
    }
}

/// `message` as it goes on the wire: `method` and `params`.
fn wire(message: &ServerEvent) -> Value {
    match message {
        ServerEvent::Notification(n) => serde_json::to_value(n).unwrap(),
        ServerEvent::Request(r) => serde_json::to_value(r).unwrap(),
    }
}

/// The server request last in `messages`.
fn last_request(messages: &[ServerEvent]) -> &ServerRequest {
    match messages.last() {
        Some(ServerEvent::Request(request)) => request,
        other => panic!("expected a server request last, got {other:?}"),
    }
}

/// The ids of the requests `messages` say were resolved, in order.
fn resolved_ids(messages: &[ServerEvent]) -> Vec<&RequestId> {
    messages
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::ServerRequestResolved(n)) => {
                Some(&n.request_id)
            }
            _ => None,
        })
        .collect()
}

/// `thread/goal/clear` removes the goal: the answer says there was one,
/// `thread/goal/cleared` tells the thread's clients, and
/// `thread/goal/get` finds none. Clearing again answers `cleared: false`
/// and tells no one, so a client can't mistake a no-op for a removal. It
/// guards the clear request end to end, from the host's routing to the
/// stored goal: a handler that answered without deleting, always said
/// `cleared: true`, or didn't notify would each fail here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cleared_goal_is_said_to_the_thread() {
    let server = model(vec![]).await;
    let mut koda = Koda::start(config(&server)).await;
    // Paused, so no turn starts on it.
    let thread = koda.thread.clone();
    let set = |objective: &str| ThreadGoalSetParams {
        thread_id: thread.clone(),
        objective: Some(objective.to_string()),
        status: Some(GoalStatus::Paused),
        token_budget: None,
    };
    let goal = koda
        .client
        .request::<methods::ThreadGoalSet>(set("Ship it"))
        .await
        .unwrap()
        .goal;
    assert_eq!(
        (goal.objective.as_str(), goal.status),
        ("Ship it", GoalStatus::Paused)
    );
    koda.until("thread/goal/updated").await;

    assert_eq!(
        koda.clear_goal().await,
        ThreadGoalClearResponse { cleared: true }
    );
    let messages = koda.until("thread/goal/cleared").await;
    assert_eq!(
        messages.last(),
        Some(&ServerEvent::Notification(
            ServerNotification::ThreadGoalCleared(ThreadGoalClearedNotification {
                thread_id: koda.thread.clone(),
            })
        ))
    );
    let get = koda
        .client
        .request::<methods::ThreadGoalGet>(ThreadGoalGetParams {
            thread_id: koda.thread.clone(),
        })
        .await
        .unwrap();
    assert_eq!(get.goal, None);

    // Nothing left to clear: no, and no notification. The next goal's
    // `thread/goal/updated` is the next message about goals.
    assert_eq!(
        koda.clear_goal().await,
        ThreadGoalClearResponse { cleared: false }
    );
    let next = koda
        .client
        .request::<methods::ThreadGoalSet>(set("Ship it again"))
        .await
        .unwrap()
        .goal;
    assert_eq!(next.objective, "Ship it again");
    let messages = koda.until("thread/goal/updated").await;
    assert!(
        !messages.iter().any(|m| name(m) == "thread/goal/cleared"),
        "{}",
        names(&messages)
    );
    assert_eq!(chat_requests(&server).await.len(), 0, "no turn ran");
    koda.client.shutdown().await;
}

/// Two threads on one host each have a turn waiting at an approval at
/// once; the second goes on and ends while the first still waits, then the
/// first ends. Every message about a turn names the thread that started
/// it. It guards the host's routing by thread: a host that ran one
/// thread's turn at a time would leave the second waiting behind the
/// first's open approval, and one that crossed their sinks or answers
/// would send a turn's messages under the other thread's id or write the
/// wrong file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_threads_run_turns_at_once_and_each_hears_only_its_own() {
    // Replies go in arrival order, and the test orders the calls: A's
    // first, B's first, B's second, A's second.
    let server = model(vec![
        asked_write("call_a", "a.txt"),
        asked_write("call_b", "b.txt"),
        text("B done."),
        text("A done."),
    ])
    .await;
    let config = config(&server);
    let mut koda = Koda::start(config).await;
    let a = koda.thread.clone();
    let b = koda
        .client
        .request::<methods::ThreadStart>(ThreadStartParams::default())
        .await
        .unwrap()
        .thread
        .id;
    assert_ne!(a, b);
    let mut seen = koda
        .until_matching("B's thread/started", |m| {
            matches!(m, ServerEvent::Notification(ServerNotification::ThreadStarted(n))
                if n.thread.id == b)
        })
        .await;

    let a_turn = koda.turn_in(&a, "Write a").await;
    seen.extend(koda.until_request().await);
    let a_request = last_request(&seen).clone();
    let b_turn = koda.turn_in(&b, "Write b").await;
    seen.extend(koda.until_request().await);
    let b_request = last_request(&seen).clone();
    // Both turns wait at once, each at its own approval.
    let (
        ServerRequest::ToolCallApproval { params: pa, .. },
        ServerRequest::ToolCallApproval { params: pb, .. },
    ) = (&a_request, &b_request)
    else {
        panic!("expected two approvals, got {a_request:?} and {b_request:?}");
    };
    assert_eq!(
        (pa.thread_id.as_str(), pa.turn_id.as_str()),
        (a.as_str(), a_turn.as_str())
    );
    assert_eq!(
        (pb.thread_id.as_str(), pb.turn_id.as_str()),
        (b.as_str(), b_turn.as_str())
    );

    // B goes on and ends while A still waits.
    koda.answer(b_request.id(), json!({"decision": "accept"}))
        .await;
    seen.extend(koda.until_turn_completed(&b_turn).await);
    assert_eq!(turn_completed(&seen).status, TurnStatus::Completed);
    assert!(koda.project.join("b.txt").exists());
    assert!(!koda.project.join("a.txt").exists(), "A's call waits");
    assert!(
        !seen.iter().any(
            |m| matches!(m, ServerEvent::Notification(ServerNotification::TurnCompleted(n))
                if n.turn.id == a_turn)
        ),
        "{}",
        names(&seen)
    );

    koda.answer(a_request.id(), json!({"decision": "accept"}))
        .await;
    seen.extend(koda.until_turn_completed(&a_turn).await);
    assert_eq!(turn_completed(&seen).status, TurnStatus::Completed);
    assert!(koda.project.join("a.txt").exists());

    // Every message about a turn carries its own thread's id.
    let owner = |turn: &str| {
        if turn == a_turn {
            &a
        } else if turn == b_turn {
            &b
        } else {
            panic!("a turn neither thread started: {turn}")
        }
    };
    let mut per_thread = std::collections::HashMap::<&str, usize>::new();
    for message in &seen {
        let sent = wire(message);
        let params = &sent["params"];
        let turn = params["turnId"]
            .as_str()
            .or_else(|| params["turn"]["id"].as_str());
        if let Some(turn) = turn {
            assert_eq!(params["threadId"], owner(turn).as_str(), "{sent}");
            *per_thread.entry(owner(turn)).or_default() += 1;
        }
        // Each reply went out under the thread whose turn it answered.
        let text = sent.to_string();
        if text.contains("A done.") {
            assert_eq!(params["threadId"], a.as_str(), "{sent}");
        }
        if text.contains("B done.") {
            assert_eq!(params["threadId"], b.as_str(), "{sent}");
        }
    }
    // Both turns sent their started, items, approval and completed.
    assert!(per_thread[a.as_str()] >= 5, "{per_thread:?}");
    assert!(per_thread[b.as_str()] >= 5, "{per_thread:?}");
    let replies: Vec<_> = completed(&seen)
        .into_iter()
        .filter_map(|item| match item {
            Item::AgentMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies, ["B done.", "A done."]);
    koda.client.shutdown().await;
}

/// The same approval answered twice: the first answer counts, the second
/// is dropped, and the turn goes on to its next approval and ends. It
/// guards the open-request table: an answer closes its request, so a
/// repeated one (a client retrying, two clients answering) neither runs
/// the tool again, nor overrides the first decision (here a decline after
/// an accept), nor is taken as the answer to the turn's next request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_answered_twice_counts_once() {
    let server = model(vec![
        asked_write("call_1", "first.txt"),
        asked_write("call_2", "second.txt"),
        text("Done."),
    ])
    .await;
    let config = config(&server);
    let mut koda = Koda::start(config).await;
    let turn_id = koda.turn("Write two files").await;

    let mut seen = koda.until_request().await;
    let first = last_request(&seen).clone();
    koda.answer(first.id(), json!({"decision": "accept"})).await;
    koda.answer(first.id(), json!({"decision": "decline"}))
        .await;

    // The turn goes on to its next call, which waits for its own answer.
    seen.extend(koda.until_request().await);
    let second = last_request(&seen).clone();
    let ServerRequest::ToolCallApproval { params, .. } = &second else {
        panic!("expected an approval, got {second:?}");
    };
    assert_ne!(second.id(), first.id());
    assert!(params.detail.contains("second.txt"), "{params:?}");
    assert!(
        !koda.project.join("second.txt").exists(),
        "not yet answered"
    );
    koda.answer(second.id(), json!({"decision": "accept"}))
        .await;

    seen.extend(koda.until_turn_completed(&turn_id).await);
    assert_eq!(turn_completed(&seen).status, TurnStatus::Completed);
    assert_eq!(
        std::fs::read_to_string(koda.project.join("first.txt")).unwrap(),
        "hi"
    );
    assert_eq!(
        std::fs::read_to_string(koda.project.join("second.txt")).unwrap(),
        "hi"
    );
    // Each request was resolved once.
    assert_eq!(resolved_ids(&seen), [first.id(), second.id()]);
    // The model was told the first call ran, once, and wasn't declined.
    let requests = chat_requests(&server).await;
    assert_eq!(requests.len(), 3);
    let results: Vec<_> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect();
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["tool_call_id"], "call_1");
    assert!(
        !results[0].to_string().contains("rejected"),
        "{}",
        results[0]
    );
    koda.client.shutdown().await;
}

/// A model that calls `TodoWrite` makes the server send
/// `turn/plan/updated` with the whole plan, in order, for its thread and
/// turn; a rewrite that changes nothing sends none. It guards the
/// projection of the engine's todo event onto the protocol (Codex's
/// `turn/plan/updated`), which only TUI unit tests built by hand before:
/// a dropped event, a lost step, a wrong status mapping or a missing turn
/// id each fail here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_todo_write_is_sent_as_the_turns_plan() {
    let todos = |read: &str, write: &str| {
        json!({"todos": [
            {"content": "Read the code", "status": read, "priority": "high"},
            {"content": "Write the test", "status": write, "priority": "medium"},
        ]})
    };
    let server = model(vec![
        tool_call("call_1", "TodoWrite", todos("in_progress", "pending")),
        tool_call("call_2", "TodoWrite", todos("completed", "in_progress")),
        tool_call("call_3", "TodoWrite", todos("completed", "in_progress")),
        text("Planned."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    let turn_id = koda.turn("Plan it").await;
    let messages = koda.until_turn_completed(&turn_id).await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);

    let plans: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            ServerEvent::Notification(ServerNotification::TurnPlanUpdated(n)) => Some(n.clone()),
            _ => None,
        })
        .collect();
    let plan = |read, write| TurnPlanUpdatedNotification {
        thread_id: koda.thread.clone(),
        turn_id: turn_id.clone(),
        plan: vec![
            PlanStep {
                step: "Read the code".to_string(),
                status: read,
            },
            PlanStep {
                step: "Write the test".to_string(),
                status: write,
            },
        ],
    };
    assert_eq!(
        plans,
        [
            plan(PlanStepStatus::InProgress, PlanStepStatus::Pending),
            plan(PlanStepStatus::Completed, PlanStepStatus::InProgress),
        ]
    );
    assert_eq!(chat_requests(&server).await.len(), 4);
    koda.client.shutdown().await;
}

/// The names of the entries in the ZIP at `path`, read from its central
/// directory.
fn zip_entries(path: &std::path::Path) -> Vec<String> {
    let bytes = std::fs::read(path).unwrap();
    let u16_at = |i: usize| usize::from(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
    let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    // The end-of-central-directory record: the entry count at +10, the
    // directory's offset at +16.
    let end = bytes
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("not a ZIP");
    let count = u16_at(end + 10);
    let mut at = u32_at(end + 16);
    assert_ne!(
        at, 0xFFFF_FFFF,
        "a ZIP64 directory, which this doesn't read"
    );
    let mut names = Vec::new();
    for _ in 0..count {
        assert_eq!(
            &bytes[at..at + 4],
            b"PK\x01\x02",
            "a central directory entry"
        );
        let (name, extra, comment) = (u16_at(at + 28), u16_at(at + 30), u16_at(at + 32));
        names.push(String::from_utf8(bytes[at + 46..at + 46 + name].to_vec()).unwrap());
        at += 46 + name + extra + comment;
    }
    names
}

/// `feedback/save` over the wire writes the ZIP where it was asked, about
/// the thread named, from the host's own database: the answer names the
/// path and the thread, and with consent the ZIP holds the thread's
/// stored rows under its id. A path that exists is refused as an invalid
/// request and the file is kept. It guards the request's decoding and
/// routing to the host's database (reached before only through a PTY
/// test): a host that saved without the thread, ignored `includeLogs`, or
/// replaced an existing file would fail here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feedback_is_saved_as_a_zip_about_the_thread() {
    let server = model(vec![text("Hello.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    let turn_id = koda.turn("Say hi").await;
    koda.until_turn_completed(&turn_id).await;

    let out = tempfile::tempdir().unwrap();
    let path = out.path().join("feedback.zip");
    let params = FeedbackSaveParams {
        classification: "bug".to_string(),
        reason: Some("it said hi".to_string()),
        thread_id: Some(koda.thread.clone()),
        include_logs: true,
        save_path: path.display().to_string(),
    };
    let saved = koda
        .client
        .request::<methods::FeedbackSave>(params.clone())
        .await
        .unwrap();
    assert_eq!(
        saved,
        FeedbackSaveResponse {
            saved_path: path.display().to_string(),
            thread_id: Some(koda.thread.clone()),
        }
    );
    assert_eq!(
        zip_entries(&path),
        [
            "report.json".to_string(),
            "attachments/0000/koda-logs.log".to_string(),
            format!("attachments/0001/thread-{}.json", koda.thread),
            "attachments/0002/diagnostics.txt".to_string(),
            "manifest.json".to_string(),
        ]
    );

    // Never over a file that exists.
    let before = std::fs::read(&path).unwrap();
    let error = server_error(koda.client.request::<methods::FeedbackSave>(params).await);
    assert_eq!(error.code, codes::INVALID_REQUEST);
    assert!(error.message.contains("already exists"), "{error:?}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    koda.client.shutdown().await;
}

/// A local HTTP server answering every request with `body`; its port.
async fn local_site(body: &'static str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let _ = socket.read(&mut request).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

/// A sandboxed command reaching for a host that isn't on the proxy's
/// allow-list asks, as Codex's managed proxy does: the request is the
/// command's, with the host in `networkApprovalContext`. A yes lets the
/// connection through; a no refuses it and stops the command, and the model
/// is told why. (The test's site is local, which the proxy reaches, and
/// asks about, only with `allow_local_binding`, as Codex's.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unlisted_host_asks_and_the_answer_decides() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("no sandbox, so no proxy");
        return;
    }
    for (decision, reached) in [("accept", true), ("decline", false)] {
        let port = local_site("network-ok").await;
        // `-p` tunnels through the proxy with CONNECT, as HTTPS would.
        let command = format!(
            "curl -s -p --noproxy '' -x \"$HTTPS_PROXY\" http://127.0.0.1:{port}/; echo done"
        );
        let server = model(vec![
            tool_call("call_1", "Bash", json!({ "command": command })),
            text("Done."),
        ])
        .await;
        let mut koda = Koda::start(config(&server)).await;
        koda.write_config(&[("sandbox.allow_local_binding", json!(true))])
            .await
            .unwrap();
        koda.switch_to_new_thread().await;
        koda.turn("Fetch the page").await;

        let request = koda.request().await;
        let ServerRequest::ToolCallApproval { id, params } = &request else {
            panic!("expected an approval, got {request:?}");
        };
        let network = params
            .network_approval_context
            .as_ref()
            .expect("a network request");
        assert_eq!(network.host, "127.0.0.1");
        assert_eq!(params.item_id, "call_1", "the command's own request");
        assert!(
            params.allow_for_session,
            "a host can be allowed for the thread"
        );
        koda.answer(id, json!({ "decision": decision })).await;

        let messages = koda.until("turn/completed").await;
        assert_eq!(turn_completed(&messages).status, TurnStatus::Completed);
        // What the command's result told the model.
        let told = chat_requests(&server).await[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].to_string())
            .collect::<String>();
        assert_eq!(told.contains("network-ok"), reached, "{decision}: {told}");
        if reached {
            assert!(told.contains("done"), "{told}");
        } else {
            assert!(
                told.contains("denied network access to 127.0.0.1"),
                "the model hears the command was stopped: {told}"
            );
            assert!(!told.contains("done"), "the command went on: {told}");
        }
        koda.client.shutdown().await;
    }
}

/// "Don't ask again in this repository" lets the same command leave the
/// sandbox in a later thread, there and in no other repository, and its
/// request says what Koda read in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_allowed_in_a_repository_doesn_t_ask_there_again() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("no sandbox to leave");
        return;
    }
    let outside = |id: &str, repo: &str| {
        let command = format!("cd {repo} && git branch -f kept");
        tool_call(
            id,
            "Bash",
            json!({"command": command, "outside_sandbox": true, "question": "Mark it?"}),
        )
    };
    let server = model(vec![
        outside("call_1", "one"),
        text("Marked."),
        outside("call_2", "one"),
        outside("call_3", "two"),
        text("Done."),
    ])
    .await;
    let mut koda = Koda::start(config(&server)).await;
    for repo in ["one", "two"] {
        for args in [
            &["init", "-q", repo][..],
            &[
                "-C",
                repo,
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "one",
            ],
        ] {
            let done = std::process::Command::new("git")
                .args(args)
                .current_dir(&koda.project)
                .status()
                .unwrap();
            assert!(done.success(), "git {args:?}");
        }
    }
    koda.turn("Mark it").await;
    let request = koda.request().await;
    let ServerRequest::ToolCallApproval { id, params } = &request else {
        panic!("expected an approval, got {request:?}");
    };
    assert_eq!(params.question.as_deref(), Some("Mark it?"));
    let read = &params.reading.as_ref().expect("a reading").lines;
    assert!(read[0].text.contains("git branch"), "{read:?}");
    let one = koda.project.join("one").canonicalize().unwrap();
    assert_eq!(params.repository.as_deref(), one.to_str());
    koda.answer(id, json!({"decision": "acceptForRepository"}))
        .await;
    koda.until("turn/completed").await;

    koda.switch_to_new_thread().await;
    koda.turn("Mark both").await;
    // The first ran without asking; the other repository asks.
    let request = koda.request().await;
    let ServerRequest::ToolCallApproval { id, params } = &request else {
        panic!("expected an approval, got {request:?}");
    };
    assert_eq!(params.item_id, "call_3");
    koda.answer(id, json!({"decision": "decline"})).await;
    koda.until("turn/completed").await;
    koda.client.shutdown().await;
}

/// The time a command waits for the user to allow a host isn't its own: past
/// its limit it is still in the foreground, and has its result there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_waits_for_its_host_to_be_allowed_past_its_time_limit() {
    if !koda_core::sandbox::is_available() {
        koda_sandbox::skip_test("no sandbox, so no proxy");
        return;
    }
    let port = local_site("network-ok").await;
    let command = format!("curl -s -p --noproxy '' -x \"$HTTPS_PROXY\" http://127.0.0.1:{port}/");
    let args = json!({ "command": command, "timeout": 10 });
    let server = model(vec![tool_call("call_1", "Bash", args), text("Done.")]).await;
    let mut koda = Koda::start(config(&server)).await;
    koda.write_config(&[("sandbox.allow_local_binding", json!(true))])
        .await
        .unwrap();
    koda.switch_to_new_thread().await;
    koda.turn("Fetch the page").await;
    let request = koda.request().await;
    let ServerRequest::ToolCallApproval { id, .. } = &request else {
        panic!("expected an approval, got {request:?}");
    };
    // Longer than the whole limit.
    tokio::time::sleep(std::time::Duration::from_secs(11)).await;
    assert_eq!(chat_requests(&server).await.len(), 1, "it moved away");
    koda.answer(id, json!({ "decision": "accept" })).await;
    koda.until("turn/completed").await;
    let told = chat_requests(&server).await[1]["messages"].to_string();
    assert!(told.contains("network-ok"), "{told}");
    koda.client.shutdown().await;
}

/// A thread resumed without a folder opens in its own, as Codex's
/// `thread/resume` falls back to the thread's stored cwd, not in the host's:
/// a client that resumes by id alone (the desktop app) gets the thread where
/// it was. One whose folder is gone is refused rather than moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_resumed_by_id_alone_opens_in_its_own_folder() {
    let server = FakeLlmServer::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let client = client(config(&server), &dir).await;
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let elsewhere = elsewhere.canonicalize().unwrap();
    let started = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            cwd: Some(elsewhere.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    let close = |id: String| {
        client.request::<methods::ThreadUnsubscribe>(ThreadUnsubscribeParams { thread_id: id })
    };
    close(started.id.clone()).await.unwrap();

    let resumed = client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: started.id.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    assert_eq!(resumed.cwd.as_deref(), Some(elsewhere.to_str().unwrap()));
    close(started.id.clone()).await.unwrap();

    std::fs::remove_dir(&elsewhere).unwrap();
    let error = server_error(
        client
            .request::<methods::ThreadResume>(ThreadResumeParams {
                thread_id: started.id,
                ..Default::default()
            })
            .await,
    );
    assert!(
        error.message.contains("no longer exists"),
        "{}",
        error.message
    );
    client.shutdown().await;
}

/// A fork made by id alone opens in the source's folder, as Codex's
/// `thread/fork` takes the source thread's cwd, not in the host's: the
/// desktop app forks and opens side chats (an ephemeral fork) by id, on a
/// server started in the user's home. A source whose folder is gone is
/// refused, as resume refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_by_id_alone_opens_in_the_source_s_folder() {
    use koda_client::protocol::thread::ThreadForkParams;
    let server = FakeLlmServer::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let client = client(config(&server), &dir).await;
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let elsewhere = elsewhere.canonicalize().unwrap();
    let started = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            cwd: Some(elsewhere.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    let fork = |ephemeral: bool| {
        client.request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: started.id.clone(),
            ephemeral,
            ..Default::default()
        })
    };

    for ephemeral in [false, true] {
        let forked = fork(ephemeral).await.unwrap().thread;
        assert_eq!(
            forked.cwd.as_deref(),
            Some(elsewhere.to_str().unwrap()),
            "ephemeral {ephemeral}: the fork opened outside the source's folder"
        );
        assert_eq!(forked.ephemeral, ephemeral);
    }

    std::fs::remove_dir(&elsewhere).unwrap();
    let error = server_error(fork(false).await);
    assert!(
        error.message.contains("no longer exists"),
        "{}",
        error.message
    );
    client.shutdown().await;
}

// ── Review ──────────────────────────────────────────────────────────────

impl Koda {
    async fn review(
        &self,
        target: koda_client::protocol::review::ReviewTarget,
    ) -> Result<koda_client::protocol::review::ReviewStartResponse, RequestError> {
        self.client
            .request::<methods::ReviewStart>(koda_client::protocol::review::ReviewStartParams {
                thread_id: self.thread.clone(),
                target,
                delivery: None,
            })
            .await
    }
}

/// `review/start` runs Codex's review as a turn of the thread: an
/// `enteredReviewMode` item, the reviewer's calls in the turn after it (as
/// Codex forwards them), its findings in
/// `exitedReviewMode` and as the turn's answer, and none of its own text.
/// The reviewer runs on the rubric without the thread's conversation, and
/// the thread's next request carries the review in Codex's words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_runs_as_a_turn_and_the_history_keeps_its_findings() {
    use koda_client::protocol::review::ReviewTarget;
    let findings = json!({
        "findings": [{
            "title": "[P1] Off by one in the loop",
            "body": "The loop skips the last item.",
            "confidence_score": 0.9,
            "priority": 1,
            "code_location": {
                "absolute_file_path": "/tmp/x/src/lib.rs",
                "line_range": {"start": 3, "end": 4}
            }
        }],
        "overall_correctness": "patch is incorrect",
        "overall_explanation": "It drops data.",
        "overall_confidence_score": 0.8
    })
    .to_string();
    let server = model(vec![
        text("Changed it."),
        tool_call("call_r", "Read", json!({"file_path": "a.txt"})),
        text(&findings),
        text("Fixed."),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/a.txt"), "the code").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;
    koda.turn("make a change").await;
    koda.until("turn/completed").await;

    let started = koda.review(ReviewTarget::UncommittedChanges).await.unwrap();
    assert_eq!(started.review_thread_id, koda.thread);
    assert_eq!(started.turn.status, TurnStatus::InProgress);
    let messages = koda.until("turn/completed").await;
    let turn = turn_completed(&messages);
    assert_eq!(turn.id, started.turn.id);
    assert_eq!(turn.status, TurnStatus::Completed, "{:?}", turn.error);

    let items = completed(&messages);
    let Some(Item::EnteredReviewMode { review, .. }) = items.first() else {
        panic!("the review opens with enteredReviewMode: {items:?}");
    };
    assert_eq!(review, "current changes");
    let exited = items
        .iter()
        .position(|item| matches!(item, Item::ExitedReviewMode { .. }))
        .expect("exitedReviewMode");
    assert!(
        items[..exited]
            .iter()
            .any(|item| matches!(item, Item::ToolCall { tool, .. } if tool == "Read")),
        "the reviewer's call is in the review's turn: {items:?}"
    );
    let Item::ExitedReviewMode { review, .. } = items[exited] else {
        unreachable!()
    };
    assert!(
        review.starts_with("It drops data.\n\nReview comment:\n\n- [P1] Off by one in the loop"),
        "{review}"
    );
    // The answer repeats it; the reviewer's own text (the JSON) isn't sent.
    assert!(
        matches!(items[exited + 1], Item::AgentMessage { text, .. } if text == review),
        "{items:?}"
    );
    assert!(
        !items.iter().any(|item| matches!(item,
            Item::AgentMessage { text, .. } if text.contains("overall_correctness"))),
        "{items:?}"
    );

    let requests = chat_requests(&server).await;
    let reviewer = requests[1]["messages"].to_string();
    assert!(reviewer.contains("Review guidelines"), "{reviewer}");
    assert!(
        reviewer.contains("Review the current code changes"),
        "{reviewer}"
    );
    assert!(
        !reviewer.contains("make a change"),
        "the reviewer saw the conversation: {reviewer}"
    );
    let tools: Vec<&str> = requests[1]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    for absent in ["WebSearch", "WebFetch", "InvokeAgent", "AskUser"] {
        assert!(!tools.contains(&absent), "{absent} offered: {tools:?}");
    }

    koda.turn("fix the P1").await;
    koda.until("turn/completed").await;
    let requests = chat_requests(&server).await;
    let next = requests[3]["messages"].to_string();
    assert!(next.contains("<user_action>"), "{next}");
    assert!(next.contains("Off by one in the loop"), "{next}");
    assert!(next.contains("make a change"), "{next}");
    assert!(!next.contains("Review guidelines"), "{next}");
    koda.client.shutdown().await;
}

/// A reviewer the loop guard stops gave no review: the line it wrote beside
/// its last tool call is a note on the way. As Codex takes the review only
/// from a reply that ended the reviewer's turn, the review says the
/// reviewer gave no response, never that note.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_stopped_by_the_loop_guard_gives_no_note_as_its_review() {
    use koda_client::protocol::review::{REVIEW_FALLBACK_MESSAGE, ReviewTarget};
    let server = FakeLlmServer::spawn().await;
    let calls = std::sync::atomic::AtomicUsize::new(0);
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                return text("Changed it.");
            }
            // The reviewer reads the same file every step, with a line
            // beside the call, until the loop guard stops it.
            koda_test_utils::openai::sse_message(
                &json!({
                    "role": "assistant",
                    "content": "Let me look once more.",
                    "tool_calls": [{
                        "id": format!("read-{n}"),
                        "type": "function",
                        "function": {
                            "name": "Read",
                            "arguments": json!({"file_path": "a.txt"}).to_string(),
                        },
                    }],
                }),
                30,
                3,
            )
        })
        .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/a.txt"), "the code").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;
    koda.turn("make a change").await;
    koda.until("turn/completed").await;

    koda.review(ReviewTarget::UncommittedChanges).await.unwrap();
    let messages = koda.until("turn/completed").await;
    let items = completed(&messages);
    let review = items
        .iter()
        .find_map(|item| match item {
            Item::ExitedReviewMode { review, .. } => Some(review.clone()),
            _ => None,
        })
        .expect("exitedReviewMode");
    assert!(
        !review.contains("Let me look once more."),
        "a note beside a tool call came back as the review: {review}"
    );
    assert_eq!(review, REVIEW_FALLBACK_MESSAGE);
    koda.client.shutdown().await;
}

/// A review is refused as Codex refuses one: a target without its words,
/// or a thread with a turn running. While it runs it takes no steering;
/// stopped, it records that it was interrupted, in Codex's words, and the
/// next turn's request carries them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_is_refused_as_codexs_is_and_an_interrupted_one_says_so() {
    use koda_client::protocol::review::{REVIEW_FALLBACK_MESSAGE, ReviewTarget};
    // The reviewer's call is held, so the review runs until it is stopped.
    let server = model(vec![text("Never read."), text("Next.")]).await;
    let gate = server.gate("look at the error handling").await;
    let mut config = config(&server);
    config.base_url = gate.url();
    let mut koda = Koda::start(config).await;

    for (target, why) in [
        (
            ReviewTarget::BaseBranch { branch: " ".into() },
            "branch must not be empty",
        ),
        (
            ReviewTarget::Commit {
                sha: String::new(),
                title: None,
            },
            "sha must not be empty",
        ),
        (
            ReviewTarget::Custom {
                instructions: "\n".into(),
            },
            "instructions must not be empty",
        ),
    ] {
        let error = server_error(koda.review(target).await);
        assert_eq!(error.code, codes::INVALID_REQUEST);
        assert_eq!(error.message, why);
    }

    let started = koda
        .review(ReviewTarget::Custom {
            instructions: "look at the error handling".into(),
        })
        .await
        .unwrap();
    let turn_id = started.turn.id;
    let deadline = Instant::now() + WAIT;
    while chat_requests(&server).await.is_empty() {
        assert!(Instant::now() < deadline, "the reviewer never called");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let requests = chat_requests(&server).await;
    assert!(
        requests[0]["messages"]
            .to_string()
            .contains("look at the error handling")
    );
    let refused = server_error(koda.steer(&turn_id, "and also", "s1").await);
    assert_eq!(refused.message, "cannot steer a review turn");
    let busy = server_error(koda.turn_with("Another", None).await);
    assert_eq!(busy.message, "a turn is already running");
    let busy = server_error(koda.review(ReviewTarget::UncommittedChanges).await);
    assert_eq!(busy.code, codes::INVALID_REQUEST);
    assert_eq!(busy.message, "a turn is already running");

    koda.interrupt(&turn_id).await.unwrap();
    let messages = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&messages).status, TurnStatus::Interrupted);
    assert!(
        completed(&messages).iter().any(|item| matches!(item,
            Item::ExitedReviewMode { review, .. } if review == REVIEW_FALLBACK_MESSAGE)),
        "{:?}",
        completed(&messages)
    );
    koda.turn("carry on").await;
    koda.until("turn/completed").await;
    let requests = chat_requests(&server).await;
    let next = requests.last().unwrap()["messages"].to_string();
    assert!(
        next.contains("User initiated a review task, but was interrupted"),
        "{next}"
    );
    assert!(next.contains("Review was interrupted."), "{next}");
    koda.client.shutdown().await;
}

// ── A sub-agent's thread ───────────────────────────────────────────────

impl Koda {
    /// The first turn of a sub-agent's thread: its thread and turn ids.
    async fn sub_agent_turn(&mut self) -> (String, String) {
        loop {
            let message = tokio::time::timeout(WAIT, self.client.next_event())
                .await
                .expect("no sub-agent turn")
                .expect("the host stopped");
            if let ServerEvent::Notification(ServerNotification::TurnStarted(started)) = &message
                && started.thread_id != self.thread
            {
                return (started.thread_id.clone(), started.turn.id.clone());
            }
        }
    }
}

/// What a client sends to a running blocking sub-agent's thread reaches it
/// at its next step, as Codex's `turn/steer` reaches a child thread, and as
/// Claude Code sends what you type in a sub-agent's view to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_sub_agent_takes_a_message_sent_to_its_thread() {
    use koda_client::protocol::turn::TurnSteerParams;
    let (server, let_go) = model_holding(
        vec![
            tool_call(
                "call_agent",
                "InvokeAgent",
                json!({"agent_name": "explore", "prompt": "What does notes.txt say?"}),
            ),
            // The sub-agent's first call, held while the message is sent.
            whole(json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_read",
                    "type": "function",
                    "function": {"name": "Read", "arguments": json!({"file_path": "notes.txt"}).to_string()},
                }],
            })),
            whole(json!({"role": "assistant", "content": "It says 42."})),
            // An address typed to the sub-agent is known to the thread.
            tool_call(
                "call_fetch",
                "WebFetch",
                json!({"url": "https://typed.invalid/", "prompt": "What?"}),
            ),
            text("The notes say 42."),
        ],
        1,
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    std::fs::write(dir.path().join("project/notes.txt"), "42\n").unwrap();
    std::fs::write(dir.path().join("project/more.txt"), "forty-three\n").unwrap();
    let mut koda = Koda::start_in(config(&server), dir).await;
    koda.turn("Ask a sub-agent about the notes").await;
    let (child, turn) = koda.sub_agent_turn().await;
    assert_eq!(turn, "call_agent");
    let steered = koda
        .client
        .request::<methods::TurnSteer>(TurnSteerParams {
            thread_id: child.clone(),
            expected_turn_id: turn.clone(),
            input: vec![
                UserInput::typed("Also say how many lines it has. See https://typed.invalid"),
                UserInput::mention("more.txt"),
            ],
            client_user_message_id: None,
        })
        .await
        .unwrap();
    assert_eq!(steered.turn_id, turn);
    drop(let_go);
    let done = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&done).status, TurnStatus::Completed);
    assert!(!done.iter().any(|m| matches!(m, ServerEvent::Request(_))));
    // Its turn shows it as a message of the user's, as it reached it.
    assert!(
        done.iter().any(|m| matches!(m,
            ServerEvent::Notification(ServerNotification::ItemCompleted(n))
                if n.thread_id == child
                    && matches!(&n.item, Item::UserMessage { content, .. }
                        if koda_client::protocol::turn::text_of(content).contains("how many lines")))),
        "{}",
        names(&done)
    );
    // The sub-agent's next request carries it.
    let requests = chat_requests(&server).await;
    assert!(
        requests[2]["messages"]
            .to_string()
            .contains("Also say how many lines it has."),
        "{}",
        requests[2]["messages"]
    );
    // With the file it mentions.
    let sent = requests[2]["messages"].to_string();
    assert!(sent.contains("forty-three"), "{sent}");
    // Once its run has ended, there is nothing to send to.
    let error = server_error(
        koda.client
            .request::<methods::TurnSteer>(TurnSteerParams {
                thread_id: child,
                expected_turn_id: turn,
                input: vec![UserInput::text("And?")],
                client_user_message_id: None,
            })
            .await,
    );
    assert!(
        error.message.contains("no turn is running"),
        "{}",
        error.message
    );
    koda.client.shutdown().await;
}

/// `turn/interrupt` to a running blocking sub-agent's thread stops the
/// sub-agent alone: its turn ends interrupted, and the turn that called it
/// goes on with its call's answer saying it was stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_sub_agent_stops_when_its_thread_is_interrupted() {
    use koda_client::protocol::turn::TurnInterruptParams;
    let (server, let_go) = model_holding(
        vec![
            tool_call(
                "call_agent",
                "InvokeAgent",
                json!({"agent_name": "explore", "prompt": "Look around."}),
            ),
            // The sub-agent's call, held until it is stopped.
            text("never read"),
            text("It was stopped."),
        ],
        1,
    )
    .await;
    let mut koda = Koda::start(config(&server)).await;
    koda.turn("Ask a sub-agent").await;
    let (child, turn) = koda.sub_agent_turn().await;
    koda.client
        .request::<methods::TurnInterrupt>(TurnInterruptParams {
            thread_id: child.clone(),
            turn_id: turn,
        })
        .await
        .unwrap();
    drop(let_go);
    let done = koda.until("turn/completed").await;
    assert_eq!(turn_completed(&done).status, TurnStatus::Completed);
    let child_end = done.iter().find_map(|m| match m {
        ServerEvent::Notification(ServerNotification::TurnCompleted(n)) if n.thread_id == child => {
            Some(n.turn.status)
        }
        _ => None,
    });
    assert_eq!(child_end, Some(TurnStatus::Interrupted), "{}", names(&done));
    let output = completed(&done).into_iter().find_map(|item| match item {
        Item::ToolCall { id, output, .. } if id == "call_agent" => output.clone(),
        _ => None,
    });
    assert!(
        output.as_deref().is_some_and(|o| o.contains("[stopped")),
        "{output:?}"
    );
    koda.client.shutdown().await;
}

// ── Worktrees ───────────────────────────────────────────────────────────

/// Run git in `dir`, as a test's user.
fn git_in(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `thread/start` with `worktree` works in a checkout of its own, in Koda's
/// worktrees folder, as `koda --worktree` does. Archiving it removes the
/// checkout, as Claude Code's desktop app deletes an archived thread's
/// worktree: refused while it has uncommitted changes, with data saying so,
/// unless told to discard them; brought back, it opens in its repository.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_thread_works_apart_and_its_checkout_goes_when_archived() {
    use koda_client::protocol::thread::{
        ThreadArchiveParams, ThreadResumeParams, ThreadUnarchiveParams,
    };
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "one\n").unwrap();
    git_in(&project, &["init", "-q", "-b", "main"]);
    git_in(&project, &["add", "."]);
    git_in(&project, &["commit", "-q", "-m", "first"]);
    let client = client(config(&server), &dir).await;
    let start = |worktree| ThreadStartParams {
        worktree: Some(worktree),
        ..Default::default()
    };

    let started = client
        .request::<methods::ThreadStart>(start(true))
        .await
        .unwrap()
        .thread;
    let worktrees = koda_home(&dir).join("worktrees").canonicalize().unwrap();
    let cwd = std::path::PathBuf::from(started.cwd.clone().unwrap());
    assert!(cwd.starts_with(&worktrees), "{cwd:?}");
    assert_eq!(std::fs::read_to_string(cwd.join("a.txt")).unwrap(), "one\n");

    // A change in it: archiving is refused, with what the app reads.
    std::fs::write(cwd.join("a.txt"), "two\n").unwrap();
    let archive = |discard| ThreadArchiveParams {
        thread_id: started.id.clone(),
        discard_worktree_changes: discard,
    };
    let refused = server_error(
        client
            .request::<methods::ThreadArchive>(archive(None))
            .await,
    );
    assert_eq!(refused.data.as_ref().unwrap()["worktreeChanges"], true);
    assert!(cwd.exists(), "kept while refused");
    client
        .request::<methods::ThreadArchive>(archive(Some(true)))
        .await
        .unwrap();
    assert!(!cwd.exists(), "removed with its changes");
    // The repository's own files are as they were.
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "one\n"
    );

    // Brought back, it opens in the repository it came from.
    client
        .request::<methods::ThreadUnarchive>(ThreadUnarchiveParams {
            thread_id: started.id.clone(),
        })
        .await
        .unwrap();
    let resumed = client
        .request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: started.id.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    assert_eq!(
        std::path::PathBuf::from(resumed.cwd.unwrap())
            .canonicalize()
            .unwrap(),
        project.canonicalize().unwrap()
    );

    // One without changes goes at once.
    let clean = client
        .request::<methods::ThreadStart>(start(true))
        .await
        .unwrap()
        .thread;
    let clean_cwd = std::path::PathBuf::from(clean.cwd.unwrap());
    assert!(clean_cwd.exists());
    client
        .request::<methods::ThreadArchive>(ThreadArchiveParams {
            thread_id: clean.id.clone(),
            discard_worktree_changes: None,
        })
        .await
        .unwrap();
    assert!(!clean_cwd.exists());

    // A thread without a worktree of its own keeps its folder.
    let plain = client
        .request::<methods::ThreadStart>(start(false))
        .await
        .unwrap()
        .thread;
    std::fs::write(project.join("b.txt"), "untracked\n").unwrap();
    client
        .request::<methods::ThreadArchive>(ThreadArchiveParams {
            thread_id: plain.id.clone(),
            discard_worktree_changes: None,
        })
        .await
        .unwrap();
    assert!(project.join("b.txt").exists());
    client.shutdown().await;
}

/// A repository with one commit in `dir`'s `project`, and Koda's config
/// folder in `dir`'s `config` ([`koda_home`]).
async fn worktree_project(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "one\n").unwrap();
    git_in(&project, &["init", "-q", "-b", "main"]);
    git_in(&project, &["add", "."]);
    git_in(&project, &["commit", "-q", "-m", "first"]);
    project
}

/// A fork made by id of a worktree thread works in the same worktree, and
/// archiving the source leaves the worktree to the fork, as Claude Code
/// keeps a worktree another thread is still in: the fork's tools keep
/// their folder and it resumes there. The worktree goes when the last
/// thread in it is archived, and each then opens in the repository. Up
/// to #2035 archiving the source removed the folder under the fork, whose
/// resume was then refused ("no longer exists").
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_keeps_its_source_s_worktree_when_the_source_is_archived() {
    use koda_client::protocol::thread::{
        ThreadArchiveParams, ThreadForkParams, ThreadResumeParams, ThreadUnarchiveParams,
        ThreadUnsubscribeParams,
    };
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = worktree_project(&dir).await;
    let client = client(config(&server), &dir).await;
    let source = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            worktree: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    let cwd = std::path::PathBuf::from(source.cwd.clone().unwrap());
    let fork = client
        .request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: source.id.clone(),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    assert_eq!(fork.cwd.as_deref(), source.cwd.as_deref());
    let archive = |id: &str| {
        client.request::<methods::ThreadArchive>(ThreadArchiveParams {
            thread_id: id.to_string(),
            discard_worktree_changes: None,
        })
    };

    archive(&source.id).await.unwrap();
    assert!(cwd.join("a.txt").exists(), "removed under the fork");
    // The fork, closed and opened again, is still in the worktree.
    client
        .request::<methods::ThreadUnsubscribe>(ThreadUnsubscribeParams {
            thread_id: fork.id.clone(),
        })
        .await
        .unwrap();
    let resume = |id: &str| {
        client.request::<methods::ThreadResume>(ThreadResumeParams {
            thread_id: id.to_string(),
            ..Default::default()
        })
    };
    let resumed = resume(&fork.id).await.unwrap().thread;
    assert_eq!(resumed.cwd.as_deref(), source.cwd.as_deref());

    // The last one in it archived, the worktree goes, and each opens in
    // the repository once brought back.
    archive(&fork.id).await.unwrap();
    assert!(
        !cwd.exists(),
        "kept after the last thread in it was archived"
    );
    for id in [&source.id, &fork.id] {
        client
            .request::<methods::ThreadUnarchive>(ThreadUnarchiveParams {
                thread_id: id.clone(),
            })
            .await
            .unwrap();
        let reopened = resume(id).await.unwrap().thread;
        assert_eq!(
            std::path::PathBuf::from(reopened.cwd.unwrap())
                .canonicalize()
                .unwrap(),
            project.canonicalize().unwrap()
        );
    }
    client.shutdown().await;
}

/// Changes a fork made in the worktree it shares with its source are the
/// fork's to keep: archiving the source isn't refused for them and leaves
/// them in place, where "Archive anyway" deleted them. Archiving the fork,
/// the last thread in the worktree, is refused for them as any worktree
/// thread's archive is. Deleting the source leaves the worktree to the
/// fork the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_s_changes_in_a_shared_worktree_stop_only_the_last_archive() {
    use koda_client::protocol::thread::{
        ThreadArchiveParams, ThreadDeleteParams, ThreadForkParams,
    };
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    worktree_project(&dir).await;
    let client = client(config(&server), &dir).await;
    let start_with_fork = || async {
        let source = client
            .request::<methods::ThreadStart>(ThreadStartParams {
                worktree: Some(true),
                ..Default::default()
            })
            .await
            .unwrap()
            .thread;
        let fork = client
            .request::<methods::ThreadFork>(ThreadForkParams {
                thread_id: source.id.clone(),
                ..Default::default()
            })
            .await
            .unwrap()
            .thread;
        let cwd = std::path::PathBuf::from(source.cwd.clone().unwrap());
        // The fork's work, not yet committed.
        std::fs::write(cwd.join("a.txt"), "the fork's\n").unwrap();
        (source.id, fork.id, cwd)
    };
    let archive = |id: &str| {
        client.request::<methods::ThreadArchive>(ThreadArchiveParams {
            thread_id: id.to_string(),
            discard_worktree_changes: None,
        })
    };

    let (source, fork, cwd) = start_with_fork().await;
    archive(&source).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(cwd.join("a.txt")).unwrap(),
        "the fork's\n"
    );
    let refused = server_error(archive(&fork).await);
    assert_eq!(refused.data.as_ref().unwrap()["worktreeChanges"], true);
    assert!(cwd.exists());

    // Deleting the source hands the worktree over too.
    let (source, fork, cwd) = start_with_fork().await;
    client
        .request::<methods::ThreadDelete>(ThreadDeleteParams {
            thread_id: source.clone(),
        })
        .await
        .unwrap();
    let refused = server_error(archive(&fork).await);
    assert_eq!(refused.data.as_ref().unwrap()["worktreeChanges"], true);
    std::fs::write(cwd.join("a.txt"), "one\n").unwrap();
    archive(&fork).await.unwrap();
    assert!(!cwd.exists(), "the fork's archive removes it once clean");
    client.shutdown().await;
}

/// A side chat (an ephemeral fork) doesn't hold its source's worktree: it
/// is closed with the source's archive, as a side question goes with the
/// thread it was asked of, and the worktree goes as it would without it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_side_chat_goes_with_its_source_s_worktree() {
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadForkParams};
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    worktree_project(&dir).await;
    let client = client(config(&server), &dir).await;
    let source = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            worktree: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    let cwd = std::path::PathBuf::from(source.cwd.clone().unwrap());
    let side = client
        .request::<methods::ThreadFork>(ThreadForkParams {
            thread_id: source.id.clone(),
            ephemeral: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    client
        .request::<methods::ThreadArchive>(ThreadArchiveParams {
            thread_id: source.id.clone(),
            discard_worktree_changes: None,
        })
        .await
        .unwrap();
    assert!(!cwd.exists(), "a side chat kept the worktree");
    let listed = client
        .request::<methods::ThreadRead>(koda_client::protocol::thread::ThreadReadParams {
            thread_id: side.id.clone(),
            include_turns: false,
        })
        .await
        .unwrap()
        .thread;
    assert_eq!(
        listed.status,
        Some(koda_client::protocol::thread::ThreadStatus::NotLoaded),
        "the side chat runs on in a folder that's gone"
    );
    client.shutdown().await;
}

/// A submodule's work is in its own repository, which Koda doesn't look in
/// and a commit can't keep. With other work, the refusal says archiving anyway
/// deletes it too; alone, it refuses nothing, and the worktree stays, as git's
/// own removal keeps one with a submodule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_worktree_with_a_submodule_keeps_it() {
    use koda_client::protocol::thread::ThreadArchiveParams;
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    git_in(&inner, &["init", "-q", "-b", "main"]);
    git_in(&inner, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    git_in(&project, &["init", "-q", "-b", "main"]);
    let source = inner.to_str().unwrap();
    let add = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        source,
        "sub",
    ];
    git_in(&project, &add);
    git_in(&project, &["commit", "-q", "-m", "with a submodule"]);
    let client = client(config(&server), &dir).await;
    let started = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            worktree: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    let cwd = std::path::PathBuf::from(started.cwd.clone().unwrap());
    let init = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "update",
        "-q",
        "--init",
    ];
    git_in(&cwd, &init);
    std::fs::write(cwd.join("new.txt"), "new\n").unwrap();
    let archive = || ThreadArchiveParams {
        thread_id: started.id.clone(),
        discard_worktree_changes: None,
    };

    let refused = server_error(client.request::<methods::ThreadArchive>(archive()).await);
    let data = refused.data.as_ref().unwrap();
    assert_eq!(data["uncommittedChanges"], true, "{data}");
    assert_eq!(data["submodule"], true, "{data}");
    for says in ["uncommitted changes", "submodule's repository"] {
        assert!(
            refused.message.contains(says),
            "{says:?}: {}",
            refused.message
        );
    }
    assert!(cwd.exists(), "kept while refused");

    // With only the submodule left, it is archived, and the worktree stays.
    std::fs::remove_file(cwd.join("new.txt")).unwrap();
    client
        .request::<methods::ThreadArchive>(archive())
        .await
        .unwrap();
    assert!(
        cwd.join("sub/.git").exists(),
        "the submodule's work is kept"
    );
    client.shutdown().await;
}

/// A commit made in a worktree thread's detached checkout is on no branch,
/// so removing the checkout would lose it: archiving is refused, as for
/// uncommitted changes, saying how to keep it, and once a branch holds the
/// commit the checkout goes and the commit stays in the repository, as
/// Claude Code counts a worktree's new commits as work before removing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_a_worktree_thread_keeps_commits_on_no_branch() {
    use koda_client::protocol::thread::ThreadArchiveParams;
    let server = model(vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "one\n").unwrap();
    git_in(&project, &["init", "-q", "-b", "main"]);
    git_in(&project, &["add", "."]);
    git_in(&project, &["commit", "-q", "-m", "first"]);
    let client = client(config(&server), &dir).await;
    let started = client
        .request::<methods::ThreadStart>(ThreadStartParams {
            worktree: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .thread;
    let cwd = std::path::PathBuf::from(started.cwd.clone().unwrap());
    std::fs::write(cwd.join("a.txt"), "two\n").unwrap();
    git_in(&cwd, &["commit", "-q", "-am", "work"]);
    let archive = || ThreadArchiveParams {
        thread_id: started.id.clone(),
        discard_worktree_changes: None,
    };

    let refused = server_error(client.request::<methods::ThreadArchive>(archive()).await);
    let data = refused.data.as_ref().unwrap();
    assert_eq!(data["worktreeChanges"], true, "{data}");
    assert_eq!(data["uncommittedChanges"], false, "{data}");
    assert_eq!(data["commitsOnNoBranch"], 1, "{data}");
    for says in ["a commit on no branch", "git switch -c"] {
        assert!(
            refused.message.contains(says),
            "{says:?}: {}",
            refused.message
        );
    }
    assert!(cwd.exists(), "kept while refused");

    // On a branch, it is kept: the checkout goes, the commit stays.
    git_in(&cwd, &["switch", "-q", "-c", "kept"]);
    client
        .request::<methods::ThreadArchive>(archive())
        .await
        .unwrap();
    assert!(!cwd.exists(), "removed once nothing would be lost");
    let shown = std::process::Command::new("git")
        .args(["show", "kept:a.txt"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "two\n", "{shown:?}");
    client.shutdown().await;
}
