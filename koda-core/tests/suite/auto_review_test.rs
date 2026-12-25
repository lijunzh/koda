//! In Auto a second model answers a command that asks to leave the sandbox:
//! what it allows runs, what it holds back doesn't and goes back to the
//! working model with the reason, and the person is asked after several.
//! Every command here is harmless and stays in the test's own folder.

use koda_core::config::ProviderType;
use koda_core::engine::ApprovalDecision;
use koda_test_utils::network::FakeLlmServer;
use koda_test_utils::{Env, MockResponse};
use serde_json::json;

use super::session_allow_test::{done, outside, run, session};

/// A session on a Claude model whose second model answers `verdict`.
async fn reviewed(verdict: serde_json::Value) -> (Env, FakeLlmServer) {
    let server = FakeLlmServer::spawn().await;
    let answer = json!({
        "id": "m", "type": "message", "role": "assistant", "model": "claude-sonnet-5-6",
        "content": [{"type": "text", "text": verdict.to_string()}],
        "stop_reason": "end_turn", "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 5},
    });
    server.mount_ok("POST", ".*/messages$", answer).await;
    let mut env = Env::new().await;
    env.config.provider_type = ProviderType::Anthropic;
    env.config.base_url = server.url();
    env.config.model = "claude-opus-5-6".into();
    env.config.model_settings.model = "claude-opus-5-6".into();
    (env, server)
}

/// What the second model was sent, one text for each check.
async fn checks(server: &FakeLlmServer) -> Vec<String> {
    let requests = server.received_requests().await;
    requests
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect()
}

/// The results of the turn's calls, in order.
async fn results(env: &Env) -> Vec<String> {
    use koda_state::session_store::{Role, SessionStore};
    env.db
        .load_context(&env.session_id)
        .await
        .unwrap()
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content.clone().unwrap_or_default())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_the_second_model_allows_runs_without_asking() {
    let (env, server) = reviewed(json!({"verdict": "allow", "reason": "asked for"})).await;
    let mut session = session(&env, vec![outside("touch made.txt", &[]), done()]).await;
    let prompts = run(&env, &mut session, vec![]).await;
    assert_eq!(prompts.len(), 0, "{prompts:?}");
    assert!(env.root.join("made.txt").exists());
    let checks = checks(&server).await;
    assert_eq!(checks.len(), 1);
    assert!(checks[0].contains("touch made.txt"), "{}", checks[0]);
    // Behind another address than Anthropic's, the session's own model.
    assert!(checks[0].contains("claude-opus-5-6"), "{}", checks[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_it_holds_back_does_not_run_and_the_fourth_asks() {
    let (env, server) = reviewed(json!({"verdict": "block", "reason": "nobody asked"})).await;
    let tries: Vec<MockResponse> = (1..=4)
        .map(|n| outside(&format!("touch made{n}.txt"), &[]))
        .chain([done()])
        .collect();
    let mut session = session(&env, tries).await;
    let prompts = run(&env, &mut session, vec![ApprovalDecision::Approve]).await;
    assert_eq!(prompts.len(), 1, "asked after three: {prompts:?}");
    assert!(prompts[0].1.contains("made4.txt"), "{prompts:?}");
    for n in 1..=3 {
        assert!(!env.root.join(format!("made{n}.txt")).exists(), "{n}");
    }
    assert!(env.root.join("made4.txt").exists(), "the person's yes");
    assert_eq!(checks(&server).await.len(), 3);
}

/// The working model learns why, and that the person's word would count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_working_model_is_told_why_a_command_was_held_back() {
    let (env, _server) = reviewed(json!({"verdict": "block", "reason": "nobody asked"})).await;
    let mut session = session(&env, vec![outside("touch made.txt", &[]), done()]).await;
    run(&env, &mut session, vec![]).await;
    let results = results(&env).await;
    assert!(results[0].contains("nobody asked"), "{results:?}");
    assert!(results[0].contains("their answer counts"), "{results:?}");
}

/// What the person refused doesn't run on the second model's word: asked for
/// again, it goes back to them, and their words are part of the next check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_command_is_not_checked_but_asked_about() {
    let (env, server) = reviewed(json!({"verdict": "allow", "reason": "fine"})).await;
    let mut session = session(
        &env,
        vec![
            // Always the person's, so they are asked first.
            outside("touch .koda-not; touch .koda/x", &[]),
            outside("touch .koda-not; touch .koda/x", &[]),
            outside("touch made.txt", &[]),
            done(),
        ],
    )
    .await;
    let never = ApprovalDecision::RejectWithFeedback {
        feedback: "never touch the settings".into(),
    };
    let prompts = run(&env, &mut session, vec![never, ApprovalDecision::Reject]).await;
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(env.root.join("made.txt").exists());
    let checks = checks(&server).await;
    assert_eq!(checks.len(), 1, "only the one they weren't asked about");
    assert!(
        checks[0].contains("never touch the settings"),
        "{}",
        checks[0]
    );

    // Without a fixed rule in the way: the no itself is what counts.
    let reviews = session.agent.tools.reviews();
    assert!(reviews.held().is_empty());
}

/// An allowed command that wasn't run yet isn't any more once the person says
/// something else, also when that answers the model's question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_takes_back_an_unused_yes() {
    let (env, _server) = reviewed(json!({"verdict": "block", "reason": "nobody asked"})).await;
    let mut session = session(
        &env,
        vec![
            outside("touch made.txt", &[]),
            done(),
            MockResponse::tool_call("AskUser", json!({"question": "Shall I still make it?"})),
            outside("touch made.txt", &[]),
            done(),
        ],
    )
    .await;
    run(&env, &mut session, vec![]).await;
    let held = session.agent.tools.reviews().held();
    assert_eq!(held.len(), 1);
    let reviews = session.agent.tools.reviews().clone();
    assert!(reviews.answer(&held[0].item_id, true).is_some());
    run(&env, &mut session, vec![]).await;
    assert!(!env.root.join("made.txt").exists());
}

/// Turned off, or told something, while a check runs: its yes isn't taken as
/// it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_that_comes_after_a_change_is_not_taken() {
    let (env, _server) = reviewed(json!({"verdict": "allow", "reason": "fine"})).await;
    let switched = FakeLlmServer::spawn().await;
    switched
        .mount_fn("POST", ".*/messages$", |_| {
            koda_core::auto_review::switch(koda_config::ApprovalsReviewer::User);
            let text = json!({"verdict": "allow", "reason": "fine"}).to_string();
            koda_test_utils::network::ResponseTemplate::new(200).set_body_json(json!({
                "id": "m", "type": "message", "role": "assistant", "model": "claude",
                "content": [{"type": "text", "text": text}],
                "stop_reason": "end_turn", "stop_sequence": null,
                "usage": {"input_tokens": 1, "output_tokens": 1},
            }))
        })
        .await;
    let mut env = env;
    env.config.base_url = switched.url();
    let mut session = session(&env, vec![outside("touch made.txt", &[]), done()]).await;
    let prompts = run(&env, &mut session, vec![ApprovalDecision::Reject]).await;
    assert_eq!(prompts.len(), 1, "the person is asked");
    assert!(!env.root.join("made.txt").exists());
}

/// A check that fails lets nothing through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_check_holds_the_command_back() {
    let (env, _server) = reviewed(json!("no verdict")).await;
    let mut session = session(&env, vec![outside("touch made.txt", &[]), done()]).await;
    let prompts = run(&env, &mut session, vec![]).await;
    assert_eq!(prompts.len(), 0, "{prompts:?}");
    assert!(!env.root.join("made.txt").exists());
    let results = results(&env).await;
    assert!(results[0].contains("check itself failed"), "{results:?}");
}

/// A sub-agent of a session nobody answers for, as in `koda exec`, gets no way
/// out of the sandbox from the second model either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agent_nobody_can_answer_for_is_not_reviewed() {
    let (env, server) = reviewed(json!({"verdict": "allow", "reason": "fine"})).await;
    let mut session = session(&env, vec![outside("touch made.txt", &[]), done()]).await;
    let asking = koda_core::approval_flow::AskingAgent {
        name: "task".into(),
        id: None,
        session_id: None,
        waiting: None,
    };
    session.agent.tools.set_asking_agent(asking);
    run(&env, &mut session, vec![]).await;
    assert!(!env.root.join("made.txt").exists());
    assert!(checks(&server).await.is_empty());
}

/// What Koda never leaves to it, and a session with it off, ask the person.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn some_commands_and_sessions_never_reach_it() {
    use ApprovalDecision::Reject;
    let (env, server) = reviewed(json!({"verdict": "allow", "reason": "fine"})).await;
    let mut session1 = session(&env, vec![outside("touch .koda/x", &[]), done()]).await;
    assert_eq!(run(&env, &mut session1, vec![Reject]).await.len(), 1);

    let (mut env, off) = reviewed(json!({"verdict": "allow", "reason": "fine"})).await;
    env.config.approvals_reviewer = koda_config::ApprovalsReviewer::User;
    let mut session2 = session(&env, vec![outside("touch made.txt", &[]), done()]).await;
    assert_eq!(run(&env, &mut session2, vec![Reject]).await.len(), 1);
    assert!(checks(&server).await.is_empty() && checks(&off).await.is_empty());
}
