//! Where a writing sub-agent's work ends up.
//!
//! Each test runs a real sub-agent in a real git repo. A sub-agent writes in
//! the project and, where the main agent would ask, asks in the main thread;
//! only an agent that asks for one (`isolation: worktree`) gets a worktree.
//!
//! Run with:
//!   cargo test -p koda-core \
//!              --test all e2e_sub_agent_workspace_test

use koda_core::approval_flow::{AgentApproval, Approver};
use koda_core::engine::ApprovalDecision;
use koda_core::{engine::EngineEvent, trust::TrustMode};
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

const WRITTEN: &str = "sub_agent_wrote_this.txt";

/// Answers every sub-agent request with `decision`, and keeps the requests.
struct Answering {
    decision: ApprovalDecision,
    asked: Mutex<Vec<AgentApproval>>,
}

impl Answering {
    fn on(env: &Env, decision: ApprovalDecision) -> Arc<Self> {
        let approver = Arc::new(Self {
            decision,
            asked: Mutex::new(Vec::new()),
        });
        env.tools.set_approver(approver.clone());
        approver
    }

    fn asked(&self) -> Vec<AgentApproval> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Approver for Answering {
    async fn approve(&self, request: AgentApproval) -> Option<ApprovalDecision> {
        self.asked.lock().unwrap().push(request);
        Some(self.decision.clone())
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello").unwrap();
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-qm", "init"]);
}

fn write_agent(env: &mut Env, server: &FakeLlmServer, isolation: Option<&str>) {
    write_agent_denying(env, server, isolation, &[]);
}

fn write_agent_denying(
    env: &mut Env,
    server: &FakeLlmServer,
    isolation: Option<&str>,
    denied: &[&str],
) {
    // The sub-agent takes the thread\'s provider; a project agent file
    // can\'t name its own.
    env.config.base_url = server.url();
    let agents_dir = env.root.join(".koda/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let mut agent = serde_json::json!({
        "name": "writer",
        "system_prompt": "You write files.",
        "allowed_tools": [],
        "disallowed_tools": denied,
        "trust": "auto",
        "model": "stub"
    });
    if let Some(isolation) = isolation {
        agent["isolation"] = isolation.into();
    }
    std::fs::write(agents_dir.join("writer.json"), agent.to_string()).unwrap();
}

/// Have the agent write [`WRITTEN`] and return what `InvokeAgent` told the
/// parent model.
async fn delegate_a_write(env: &Env, server: &FakeLlmServer) -> String {
    let write = serde_json::json!({
        "tool": "Write",
        "args": { "file_path": WRITTEN, "content": "from the sub-agent" },
    });
    delegate(env, server, write).await
}

/// A command that writes [`WRITTEN`] outside the sandbox, which asks first
/// in Auto.
fn escalated_write() -> serde_json::Value {
    serde_json::json!({
        "tool": "Bash",
        "args": {
            "command": format!("printf 'from the sub-agent' > {WRITTEN}"),
            "outside_sandbox": true,
            "reason": "test",
        },
    })
}

/// A plain command that creates [`WRITTEN`] outside the sandbox, with a
/// prefix ("touch") that "allow for thread" covers.
fn escalated_touch() -> serde_json::Value {
    serde_json::json!({
        "tool": "Bash",
        "args": {
            "command": format!("touch {WRITTEN}"),
            "outside_sandbox": true,
            "reason": "test",
            "prefix_rule": ["touch"],
        },
    })
}

/// Have the agent make `call` and return what `InvokeAgent` told the parent
/// model.
async fn delegate(env: &Env, server: &FakeLlmServer, call: serde_json::Value) -> String {
    let replies = serde_json::json!([call, { "text": "Done writing." }]);
    delegate_script(env, server, replies).await
}

/// [`delegate`] with all the agent's `replies`.
async fn delegate_script(env: &Env, server: &FakeLlmServer, replies: serde_json::Value) -> String {
    server.mount_script_json(&replies.to_string()).await;
    env.insert_user_message("delegate a write").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({ "agent_name": "writer", "prompt": "write the file" }),
        ),
        MockResponse::Text("All done.".into()),
    ]);
    let events = env.run_inference(&provider).await;
    events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a result")
}

fn branches(env: &Env) -> Vec<String> {
    git(&env.root, &["branch", "--list", "koda/wt/*"])
        .lines()
        .map(|b| b.trim().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_auto_the_edit_lands_in_the_project() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, None);

    let told = delegate_a_write(&env, &server).await;

    let content =
        std::fs::read_to_string(env.root.join(WRITTEN)).expect("the edit must reach the project");
    assert_eq!(content, "from the sub-agent");
    assert!(branches(&env).is_empty(), "no branch in Auto");
    assert!(told.contains("Done writing."), "{told}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_can_ask_for_a_worktree_in_auto() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, Some("worktree"));

    let told = delegate_a_write(&env, &server).await;

    assert!(!env.root.join(WRITTEN).exists());
    let branches = branches(&env);
    assert_eq!(branches.len(), 1, "{branches:?}");
    assert!(told.contains(&branches[0]), "parent must hear: {told}");
}

/// One that fails after it wrote something says where that is, or its caller
/// would start over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_agent_that_fails_says_where_its_work_is() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, Some("worktree"));

    let write = serde_json::json!({
        "tool": "Write",
        "args": { "file_path": WRITTEN, "content": "from the sub-agent" },
    });
    let refused = serde_json::json!({ "error": "the model is gone" });
    let told = delegate_script(&env, &server, serde_json::json!([write, refused])).await;

    let branches = branches(&env);
    assert_eq!(branches.len(), 1, "{branches:?}");
    assert!(told.contains("the model is gone"), "{told}");
    assert!(told.contains(&branches[0]), "parent must hear: {told}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_requested_worktree_outside_git_stops_the_agent_in_auto_too() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    write_agent(&mut env, &server, Some("worktree"));

    let told = delegate_a_write(&env, &server).await;

    assert!(!env.root.join(WRITTEN).exists());
    assert!(told.contains("not a git repository"), "{told}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_auto_outside_git_the_edit_still_lands_in_the_project() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    write_agent(&mut env, &server, None);

    delegate_a_write(&env, &server).await;

    assert!(env.root.join(WRITTEN).exists());
}

/// What asks for the main agent asks for a sub-agent too, in the main
/// thread (Claude Code): leaving the sandbox. An approved command lands in
/// the project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sub_agent_asks_and_an_approved_command_lands_in_the_project() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, None);
    let approver = Answering::on(&env, ApprovalDecision::Approve);

    let told = delegate(&env, &server, escalated_write()).await;

    let content = std::fs::read_to_string(env.root.join(WRITTEN))
        .expect("the approved command must reach the project");
    assert_eq!(content, "from the sub-agent");
    assert!(
        branches(&env).is_empty(),
        "no worktree unless the agent asks"
    );
    let asked = approver.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].agent_name, "writer");
    assert_eq!(asked[0].tool_name, "Bash");
    assert_eq!(asked[0].agent_id, None, "a blocking sub-agent has no id");
    assert!(told.contains("Done writing."), "{told}");
}

/// A refused command isn't run, and the sub-agent hears the person said no.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_command_leaves_the_project_as_it_was() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, None);
    Answering::on(&env, ApprovalDecision::Reject);

    delegate(&env, &server, escalated_write()).await;

    assert!(!env.root.join(WRITTEN).exists());
    let calls = server.chat_messages().await;
    let second = serde_json::to_string(&calls[1]).unwrap();
    assert!(second.contains("User rejected this action."), "{second}");
}

/// With nobody to ask, the command is refused and the sub-agent is told why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_nobody_to_ask_the_command_is_refused() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, None);

    delegate(&env, &server, escalated_write()).await;

    assert!(!env.root.join(WRITTEN).exists());
    let calls = server.chat_messages().await;
    let second = serde_json::to_string(&calls[1]).unwrap();
    assert!(second.contains("nobody could be asked"), "{second}");
}

/// "Allow for thread" given to a sub-agent covers the main agent's same
/// call, and the reverse: one set for the thread, as in Claude Code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_allow_for_session_is_the_threads() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, None);
    let approver = Answering::on(&env, ApprovalDecision::ApproveForSession);
    // Two sub-agents, one after the other, each running the same command
    // outside the sandbox.
    let touch = escalated_touch();
    let script = serde_json::json!([touch, { "text": "one" }, touch, { "text": "two" }]);
    server.mount_script_json(&script.to_string()).await;
    env.insert_user_message("delegate twice").await;
    let invoke = |prompt: &str| {
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({ "agent_name": "writer", "prompt": prompt }),
        )
    };
    let provider = MockProvider::new(vec![
        invoke("write it"),
        invoke("write it again"),
        MockResponse::Text("All done.".into()),
    ]);
    env.run_inference(&provider).await;

    assert!(env.root.join(WRITTEN).exists());
    // The second agent's command wasn't asked about.
    assert_eq!(approver.asked().len(), 1);
}

/// "No, and stop" to a sub-agent's request stops that sub-agent, not the
/// turn waiting for it: Codex's `cancel` ends the asking thread's turn, and
/// a sub-agent is its own. The main agent hears it was stopped and goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_a_sub_agent_leaves_the_main_turn_running() {
    let _lock = ENV_MUTEX.lock().await;
    let mut env = Env::builder().trust(TrustMode::Auto).build().await;
    let server = FakeLlmServer::spawn().await;
    init_repo(&env.root);
    write_agent(&mut env, &server, None);
    Answering::on(&env, ApprovalDecision::Cancel);
    let sub_responses = serde_json::json!([escalated_write(), { "text": "Done writing." }]);
    server.mount_script_json(&sub_responses.to_string()).await;
    env.insert_user_message("delegate a write").await;
    let provider = MockProvider::new(vec![
        MockResponse::tool_call(
            "InvokeAgent",
            serde_json::json!({ "agent_name": "writer", "prompt": "write the file" }),
        ),
        MockResponse::Text("All done.".into()),
    ]);
    let turn = tokio_util::sync::CancellationToken::new();

    let (result, events) = env.run_inference_cancellable(&provider, turn.clone()).await;

    assert!(result.is_ok(), "{result:?}");
    assert!(!turn.is_cancelled(), "the main turn's token was cancelled");
    assert!(!env.root.join(WRITTEN).exists());
    assert_eq!(
        provider.recorded_calls().len(),
        2,
        "the main agent goes on after the sub-agent stops"
    );
    let told = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "InvokeAgent" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("InvokeAgent must produce a result");
    assert!(told.contains("stopped"), "{told}");
    let ended = events.iter().rev().find_map(|e| match e {
        EngineEvent::ChildTaskUpdate { status, .. } => Some(status.clone()),
        _ => None,
    });
    assert_eq!(
        ended,
        Some(koda_core::child_agent::AgentStatus::Cancelled),
        "its row ends as cancelled"
    );
}
