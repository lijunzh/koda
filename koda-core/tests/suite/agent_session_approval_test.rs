//! A sub-agent's session asks through the main session's approver.
//!
//! When a session's tool registry names the sub-agent it runs for
//! ([`ToolRegistry::set_asking_agent`]), a call that needs a yes asks the
//! session's [`Approver`], naming the agent, as Claude Code and Codex ask in
//! the main session for a sub-agent, instead of the turn's own client. This
//! is what lets a sub-agent run on the main loop.

use koda_core::approval_flow::{AgentApproval, Approver, AskingAgent};
use koda_core::engine::{ApprovalDecision, EngineEvent};
use koda_core::trust::TrustMode;
use koda_test_utils::{ENV_MUTEX, Env, MockProvider, MockResponse};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const WRITTEN: &str = "agent_wrote_this.txt";

struct Answering {
    decision: ApprovalDecision,
    asked: Mutex<Vec<AgentApproval>>,
}

#[async_trait::async_trait]
impl Approver for Answering {
    async fn approve(&self, request: AgentApproval) -> Option<ApprovalDecision> {
        self.asked.lock().unwrap().push(request);
        Some(self.decision.clone())
    }
}

fn answering(env: &Env, decision: ApprovalDecision) -> Arc<Answering> {
    let approver = Arc::new(Answering {
        decision,
        asked: Mutex::new(Vec::new()),
    });
    env.tools.set_approver(approver.clone());
    approver
}

fn as_agent(env: &Env) {
    env.tools.set_asking_agent(AskingAgent {
        name: "writer".into(),
        id: Some("a1".into()),
        session_id: Some("child".into()),
        waiting: None,
    });
}

/// The model runs a command outside the sandbox, which asks in Auto, then
/// answers.
fn provider() -> MockProvider {
    MockProvider::new(vec![
        MockResponse::tool_call(
            "Bash",
            serde_json::json!({
                "command": format!("printf 'written' > {WRITTEN}"),
                "outside_sandbox": true,
                "reason": "test",
            }),
        ),
        MockResponse::Text("Done.".into()),
    ])
}

fn bash_result(events: &[EngineEvent]) -> String {
    events
        .iter()
        .find_map(|e| match e {
            EngineEvent::ToolCallResult { name, output, .. } if name == "Bash" => {
                Some(output.clone())
            }
            _ => None,
        })
        .expect("the Bash call has a result")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_session_asks_the_approver_naming_the_agent() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::builder().trust(TrustMode::Auto).build().await;
    as_agent(&env);
    let approver = answering(&env, ApprovalDecision::Approve);
    env.insert_user_message("write it").await;

    let events = env.run_inference(&provider()).await;

    let asked = approver.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].agent_name, "writer");
    assert_eq!(asked[0].agent_id.as_deref(), Some("a1"));
    assert_eq!(asked[0].tool_name, "Bash");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::ApprovalRequest { .. })),
        "nothing is asked of the turn's own client"
    );
    assert_eq!(
        std::fs::read_to_string(env.root.join(WRITTEN)).unwrap(),
        "written"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_approver_an_agents_call_is_refused_and_it_goes_on() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::builder().trust(TrustMode::Auto).build().await;
    as_agent(&env);
    env.insert_user_message("write it").await;
    let provider = provider();

    let events = env.run_inference(&provider).await;

    assert!(!env.root.join(WRITTEN).exists());
    assert!(
        bash_result(&events).contains("nobody could be asked"),
        "{}",
        bash_result(&events)
    );
    assert_eq!(provider.recorded_calls().len(), 2, "the agent goes on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_and_stop_ends_the_agents_turn() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::builder().trust(TrustMode::Auto).build().await;
    as_agent(&env);
    answering(&env, ApprovalDecision::Cancel);
    env.insert_user_message("write it").await;
    let provider = provider();
    let turn = CancellationToken::new();

    let (result, _events) = env.run_inference_cancellable(&provider, turn.clone()).await;

    assert!(result.is_ok(), "{result:?}");
    assert!(turn.is_cancelled(), "the agent's own turn is stopped");
    assert!(!env.root.join(WRITTEN).exists());
    assert_eq!(provider.recorded_calls().len(), 1, "no further model call");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_is_no_agent_asks_its_client() {
    let _lock = ENV_MUTEX.lock().await;
    let env = Env::builder().trust(TrustMode::Auto).build().await;
    let approver = answering(&env, ApprovalDecision::Approve);
    env.insert_user_message("write it").await;

    // Nobody answers the client here; stop the turn once it asks.
    let (_result, events) = env
        .run_inference_cancel_on_event(&provider(), |e| {
            matches!(e, EngineEvent::ApprovalRequest { .. })
        })
        .await;

    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::ApprovalRequest { .. })),
        "the client is asked"
    );
    assert!(approver.asked.lock().unwrap().is_empty());
}
