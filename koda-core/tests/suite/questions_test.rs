//! An `AskUser` call among others in one reply. The question is asked in its
//! place, as Codex runs `request_user_input`: the calls before it finish
//! first, and those after it wait for the answer.

use koda_core::approval_flow::AskingAgent;
use koda_core::engine::{ApprovalDecision, EngineCommand, EngineEvent, EngineSink, ToolOutcome};
use koda_core::providers::{LlmProvider, ToolCall};
use koda_core::session::KodaSession;
use koda_core::tools::{ToolCatalog, ToolRegistry};
use koda_core::trust::TrustMode;
use koda_test_utils::{Env, MockProvider, MockResponse};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const WAIT: Duration = Duration::from_secs(30);

/// A reply that makes these calls.
type Reply = fn(Vec<ToolCall>) -> MockResponse;

/// How a provider hands over a reply's calls: together once the reply ends,
/// or each as it finishes streaming, when read-only ones run early.
const WAYS: [(&str, Reply); 2] = [
    ("at the end", MockResponse::ToolCalls),
    ("as they stream", MockResponse::ToolCallsEager),
];

/// A question as the user saw it, and which files were written by then.
type Asked = (String, Vec<&'static str>);

/// A user who approves each command and answers each question with
/// `Answer: <question>`, or stops the turn at the first question. A question
/// they answered must end as a success.
struct User {
    root: PathBuf,
    cmd_tx: mpsc::Sender<EngineCommand>,
    stops: bool,
    asked: Mutex<Vec<Asked>>,
    /// The calls that started, by id.
    started: Mutex<Vec<String>>,
}

impl EngineSink for User {
    fn emit(&self, event: EngineEvent) {
        let command = match event {
            EngineEvent::ApprovalRequest { id, .. } => EngineCommand::ApprovalResponse {
                id,
                decision: ApprovalDecision::Approve,
            },
            EngineEvent::AskUserRequest { id, question, .. } => {
                let answer = format!("Answer: {question}");
                let mut asked = self.asked.lock().unwrap();
                asked.push((question, written(&self.root)));
                if self.stops {
                    EngineCommand::Interrupt
                } else {
                    EngineCommand::AskUserResponse { id, answer }
                }
            }
            EngineEvent::ToolCallStart { id, .. } => {
                self.started.lock().unwrap().push(id);
                return;
            }
            EngineEvent::ToolCallResult { name, outcome, .. } => {
                if name == "AskUser" && !self.stops {
                    assert_eq!(outcome, ToolOutcome::Success);
                }
                return;
            }
            _ => return,
        };
        self.cmd_tx.try_send(command).unwrap();
    }
}

fn written(root: &std::path::Path) -> Vec<&'static str> {
    ["a.txt", "b.txt", "c.txt"]
        .into_iter()
        .filter(|file| root.join(file).exists())
        .collect()
}

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        function_name: name.into(),
        arguments: args.to_string(),
        thought_signature: None,
    }
}

/// A command that makes `file`. Not an edit, which would keep the question
/// apart from the other calls by itself.
fn make(file: &str) -> ToolCall {
    call(
        file,
        "Bash",
        json!({"command": format!("printf x > {file}")}),
    )
}

fn ask(question: &str) -> ToolCall {
    call(question, "AskUser", json!({"question": question}))
}

/// Whether to skip a test: its commands run in the sandbox.
fn no_sandbox() -> bool {
    let missing = !koda_core::sandbox::is_available();
    if missing {
        koda_sandbox::skip_test("needs the kernel sandbox");
    }
    missing
}

/// What the model read as the result of the call `id`.
async fn result_of(env: &Env, id: &str) -> String {
    use koda_state::session_store::SessionStore;
    let history = env.db.load_all_messages(&env.session_id).await.unwrap();
    let results: Vec<_> = history
        .iter()
        .filter(|m| m.tool_call_id.as_deref() == Some(id))
        .collect();
    assert_eq!(results.len(), 1, "one result for {id}: {results:?}");
    results[0].content.clone().unwrap_or_default()
}

/// Run a turn whose first reply is `reply`. What was asked, which calls started,
/// and the environment it ran in.
async fn run(reply: MockResponse, stops: bool) -> (Vec<Asked>, Vec<String>, Env) {
    let env = Env::new().await;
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
        TrustMode::Auto,
    )
    .await;
    let provider = MockProvider::new(vec![reply, MockResponse::Text("done".into())]);
    session.provider = Box::new(provider) as Box<dyn LlmProvider>;
    env.insert_user_message("go").await;
    let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
    let user = User {
        root: env.root.clone(),
        cmd_tx,
        stops,
        asked: Mutex::new(Vec::new()),
        started: Mutex::new(Vec::new()),
    };
    let turn = session.run_turn(&env.config, None, &user, &mut cmd_rx, None);
    tokio::time::timeout(WAIT, turn)
        .await
        .expect("the turn did not end")
        .unwrap();
    let started = user.started.into_inner().unwrap();
    (user.asked.into_inner().unwrap(), started, env)
}

/// The command before the first question needs an approval of its own, and the
/// listing after it could have run while the reply streamed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_among_other_calls_is_asked_in_its_place() {
    if no_sandbox() {
        return;
    }
    for (way, reply) in WAYS {
        let outside = json!({
            "command": "printf x > a.txt",
            "outside_sandbox": true,
            "reason": "test",
        });
        let calls = vec![
            call("command", "Bash", outside),
            // As some models spell it.
            call("Which one?", "ask_user", json!({"question": "Which one?"})),
            call("list", "List", json!({})),
            make("b.txt"),
            make("c.txt"),
            ask("And then?"),
        ];
        let (asked, _, env) = run(reply(calls), false).await;

        assert_eq!(
            asked,
            [
                ("Which one?".to_string(), vec!["a.txt"]),
                ("And then?".to_string(), vec!["a.txt", "b.txt", "c.txt"]),
            ],
            "calls sent {way}"
        );
        for question in ["Which one?", "And then?"] {
            let read = result_of(&env, question).await;
            assert_eq!(read, format!("Answer: {question}"), "calls sent {way}");
        }
        let listed = result_of(&env, "list").await;
        assert!(listed.contains("a.txt"), "calls sent {way}: {listed}");
    }
}

/// The model reads all of a long answer, such as a pasted log, where a tool's
/// output is cut to fit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_answer_is_read_whole() {
    let question = "a line of a log\n".repeat(10_000);
    let (asked, _, env) = run(MockResponse::ToolCalls(vec![ask(&question)]), false).await;

    assert_eq!(asked.len(), 1);
    let read = result_of(&env, &question).await;
    let whole = read == format!("Answer: {question}");
    let start: String = read.chars().take(80).collect();
    assert!(whole, "{} characters, from {start:?}", read.chars().count());
}

/// Stopping the turn at a question leaves the calls after it unrun, though
/// they need no approval of their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_at_a_question_runs_nothing_after_it() {
    if no_sandbox() {
        return;
    }
    for (way, reply) in WAYS {
        let calls = vec![
            make("a.txt"),
            ask("Which one?"),
            make("b.txt"),
            make("c.txt"),
        ];
        let (asked, started, env) = run(reply(calls), true).await;

        assert_eq!(asked.len(), 1, "calls sent {way}");
        assert_eq!(written(&env.root), ["a.txt"], "calls sent {way}");
        // A stop ends a command before it writes, so that alone shows nothing.
        assert_eq!(started, ["a.txt", "Which one?"], "calls sent {way}");
        for id in ["Which one?", "b.txt", "c.txt"] {
            let read = result_of(&env, id).await;
            assert!(read.contains("stopped the turn"), "{id}, {way}: {read}");
        }
    }
}

/// A sub-agent has nobody to ask: its question is refused as when it is the
/// reply's only call, and the others run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_question_among_other_calls_is_refused() {
    if no_sandbox() {
        return;
    }
    for (way, reply) in WAYS {
        let env = Env::new().await;
        env.tools.set_asking_agent(AskingAgent {
            name: "writer".into(),
            id: None,
            session_id: None,
            waiting: None,
        });
        env.insert_user_message("go").await;
        let calls = vec![make("a.txt"), ask("Which one?"), make("b.txt")];
        let provider = MockProvider::new(vec![reply(calls), MockResponse::Text("done".into())]);
        let events = env.run_inference(&provider).await;

        assert!(
            !events
                .iter()
                .any(|e| matches!(e, EngineEvent::AskUserRequest { .. })),
            "calls sent {way}"
        );
        let read = result_of(&env, "Which one?").await;
        assert!(
            read.contains("AskUser is not available inside a sub-agent"),
            "calls sent {way}: {read}"
        );
        assert_eq!(written(&env.root), ["a.txt", "b.txt"], "calls sent {way}");
    }
}
