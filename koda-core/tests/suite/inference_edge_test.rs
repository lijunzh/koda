//! Inference loop edge case tests.
//!
//! Tests the scenarios that are covered by Codex (64 tests) and Gemini CLI
//! (111 tests) but were missing from Koda. Uses the existing MockProvider +
//! Env harness with real in-memory SQLite — no new mock infrastructure needed.
//!
//! Run with: `cargo test -p koda-core --test all inference_edge_test`

use koda_core::{
    engine::{
        EngineEvent,
        event::{LoopGuardAction, RetryReason},
    },
    loop_guard::{MAX_REPEATED_REPLIES, MAX_TRUNCATED_REPLIES},
};
use koda_state::thread_store::{Role, ThreadStore};
use koda_test_utils::{Env, MockProvider, MockResponse};

// ── Rate limit retry ─────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limit_exhausted_returns_error() {
    let mut env = Env::new().await;
    // One retry covers retrying and then giving up; the default four would
    // wait out 15 seconds of backoff.
    env.config.request_max_retries = 1;
    env.insert_user_message("hello").await;

    // The first try and the one retry are both rate limited.
    let provider = MockProvider::new(vec![MockResponse::RateLimit, MockResponse::RateLimit]);
    let (result, _events) = env.run_inference_result(&provider).await;

    assert!(result.is_err(), "should fail after max retries");
    let err = format!("{:#}", result.unwrap_err());
    assert!(
        err.contains("429") || err.contains("Rate limit") || err.contains("Too Many Requests"),
        "error should mention rate limit: {err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_error_is_retried() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;

    let provider = MockProvider::new(vec![
        MockResponse::Http {
            status: 502,
            body: "Bad Gateway".into(),
        },
        MockResponse::Text("recovered".into()),
    ]);
    let events = env.run_inference(&provider).await;

    assert!(
        events.iter().any(|e| matches!(
            e,
            EngineEvent::Retry {
                reason: RetryReason::ServerError,
                ..
            }
        )),
        "{events:?}"
    );
    let last = env.db.last_assistant_message(&env.thread_id).await.unwrap();
    assert!(last.contains("recovered"), "DB: {last}");
}

/// The call that reformats a reply to the output schema is retried as the
/// turn's own calls are, refused or cut off; the turn doesn't fail on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_call_that_reformats_a_reply_is_retried() {
    for (failure, reason) in [
        (MockResponse::RateLimit, RetryReason::RateLimit),
        (
            MockResponse::NetworkError {
                partial_text: "{\"pas".into(),
                error: "connection reset".into(),
            },
            RetryReason::StreamFailed,
        ),
    ] {
        let mut env = Env::new().await;
        env.output_schema = Some(serde_json::json!({
            "type": "object",
            "required": ["passed"]
        }));
        env.insert_user_message("did the tests pass?").await;
        let provider = MockProvider::new(vec![
            MockResponse::Text("They pass.".into()),
            failure,
            MockResponse::Text("{\"passed\": true}".into()),
        ]);
        let (result, events) = env.run_inference_result(&provider).await;
        assert!(result.is_ok(), "{reason:?}: {result:?}");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, EngineEvent::Retry { reason: r, .. } if *r == reason)),
            "{reason:?}: {events:?}"
        );
        let last = env.db.last_assistant_message(&env.thread_id).await.unwrap();
        assert_eq!(last, "{\"passed\": true}", "{reason:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exhausted_quota_is_not_retried() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;

    let provider = MockProvider::new(vec![
        MockResponse::Http {
            status: 429,
            body: r#"{"error":{"code":"insufficient_quota"}}"#.into(),
        },
        MockResponse::Text("never reached".into()),
    ]);
    let (result, _) = env.run_inference_result(&provider).await;

    assert!(result.is_err(), "the turn fails with the provider's error");
    assert_eq!(provider.recorded_calls().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_during_a_request_retry_wait_stops_at_once() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;

    // A wait the server names, so Esc lands in it: with the mock's usual
    // `retry-after: 0` the retry raced the cancel, and on a slow runner the
    // second request went out first.
    let provider = MockProvider::new(vec![
        MockResponse::RateLimitAfter(30),
        MockResponse::Text("never reached".into()),
    ]);
    let (_, events) = env
        .run_inference_cancel_on_event(&provider, |e| matches!(e, EngineEvent::Retry { .. }))
        .await;

    assert_eq!(provider.recorded_calls().len(), 1, "{events:?}");
}

// ── Network error mid-stream ─────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn network_error_mid_stream_discards_response() {
    let mut env = Env::new().await;
    // One retry is enough to cover retrying and then giving up; the default
    // five would wait out 31 seconds of backoff.
    env.config.stream_max_retries = 1;
    env.insert_user_message("hello").await;

    let dropped = MockResponse::NetworkError {
        partial_text: "partial respo".into(),
        error: "connection reset by peer".into(),
    };
    // The first attempt and the one retry both fail.
    let provider = MockProvider::new(vec![dropped; 2]);
    let (result, events) = env.run_inference_result(&provider).await;

    let retries = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                EngineEvent::Retry {
                    reason: RetryReason::StreamFailed,
                    ..
                }
            )
        })
        .count();
    assert_eq!(retries, 1, "{events:?}");

    // Should end gracefully (not crash).
    assert!(result.is_ok(), "network error should be graceful");

    // Should emit a warning about the connection drop.
    let has_warn = events
        .iter()
        .any(|e| matches!(e, EngineEvent::Warn { message } if message.contains("Stream failed")));
    assert!(has_warn, "expected connection warning in: {events:?}");

    // The partial response must NOT be persisted (would corrupt thread).
    let messages = env.db.load_context(&env.thread_id).await.unwrap();
    let assistant_msgs: Vec<_> = messages
        .iter()
        .filter(|m| m.role.as_str() == "assistant")
        .collect();
    assert!(
        assistant_msgs.is_empty(),
        "partial response should not be persisted: {assistant_msgs:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_stream_starts_the_reply_over() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;

    let provider = MockProvider::new(vec![
        MockResponse::NetworkError {
            partial_text: "half a re".into(),
            error: "connection reset by peer".into(),
        },
        MockResponse::Text("the whole reply".into()),
    ]);
    let (result, events) = env.run_inference_result(&provider).await;

    assert!(result.is_ok(), "{result:?}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            EngineEvent::Retry {
                reason: RetryReason::StreamFailed,
                attempt: 1,
                max_attempts: 5,
                delay_ms: 1000,
                ..
            }
        )),
        "{events:?}"
    );

    let messages = env.db.load_context(&env.thread_id).await.unwrap();
    let replies: Vec<_> = messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .map(|m| m.content.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(replies, ["the whole reply"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_request_in_a_stream_is_not_retried() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;

    let provider = MockProvider::new(vec![
        MockResponse::NetworkError {
            partial_text: String::new(),
            error: "Anthropic stream error: authentication_error: bad key".into(),
        },
        MockResponse::Text("never reached".into()),
    ]);
    let (_, events) = env.run_inference_result(&provider).await;

    assert_eq!(provider.recorded_calls().len(), 1, "{events:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_during_a_stream_retry_wait_stops_at_once() {
    let env = Env::new().await;
    env.insert_user_message("hello").await;

    let provider = MockProvider::new(vec![
        MockResponse::NetworkError {
            partial_text: String::new(),
            error: "connection reset".into(),
        },
        MockResponse::Text("never reached".into()),
    ]);
    let (_, events) = env
        .run_inference_cancel_on_event(&provider, |e| matches!(e, EngineEvent::Retry { .. }))
        .await;

    assert_eq!(provider.recorded_calls().len(), 1, "{events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::Warn { message } if message == "Interrupted")),
        "{events:?}"
    );
}

// ── Empty response retry ─────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_response_after_tool_use_retries_once() {
    let env = Env::new().await;
    env.insert_user_message("do something").await;

    let provider = MockProvider::new(vec![
        // First: tool call.
        MockResponse::tool_call("Bash", serde_json::json!({"command": "echo hi"})),
        // Second: empty response (model hiccup).
        MockResponse::Text("".into()),
        // Third: actual response after retry.
        MockResponse::Text("Done!".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // Should contain the retry spinner.
    let has_retry = events.iter().any(|e| {
        matches!(e, EngineEvent::SpinnerStart { message } if message.contains("retry"))
            || matches!(e, EngineEvent::SpinnerStart { message } if message.contains("Retry"))
    });
    assert!(has_retry, "expected retry on empty response: {events:?}");

    // Final response should be persisted.
    let last = env.db.last_assistant_message(&env.thread_id).await.unwrap();
    assert!(last.contains("Done!"), "DB: {last}");
}

/// What the turn's model calls used, summed from their `ModelUsage`
/// events: (context tokens, completion tokens).
fn turn_usage(events: &[EngineEvent]) -> (i64, i64) {
    events
        .iter()
        .filter_map(|e| match e {
            EngineEvent::ModelUsage { usage } => {
                Some((usage.context_tokens, usage.completion_tokens))
            }
            _ => None,
        })
        .fold((0, 0), |(p, c), (dp, dc)| (p + dp, c + dc))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_reply_counts_in_the_usage_and_the_db() {
    let env = Env::new().await;
    env.insert_user_message("do something").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call("Bash", serde_json::json!({"command": "echo hi"})),
        MockResponse::Text("".into()),
        MockResponse::Text("Done!".into()),
    ]);
    let events = env.run_inference(&provider).await;

    assert_eq!(turn_usage(&events), (30, 6), "{events:?}");
    let usage = env.db.thread_token_usage(&env.thread_id).await.unwrap();
    assert_eq!((usage.prompt_tokens, usage.completion_tokens), (30, 6));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_reply_stays_out_of_the_conversation() {
    let env = Env::new().await;
    env.insert_user_message("do something").await;

    let provider = MockProvider::new(vec![
        MockResponse::tool_call("Bash", serde_json::json!({"command": "echo hi"})),
        MockResponse::Text("".into()),
        MockResponse::Text("Done!".into()),
    ]);
    env.run_inference(&provider).await;

    let context = env.db.load_context(&env.thread_id).await.unwrap();
    let blank = context.iter().find(|m| {
        m.role == Role::Assistant
            && m.tool_calls.is_none()
            && m.content.as_deref().unwrap_or("").is_empty()
    });
    assert!(blank.is_none(), "{context:?}");
}

// ── A request the provider's safety checks decline ───────────

fn declined(partial_text: &str, calls: Vec<koda_core::providers::ToolCall>) -> MockResponse {
    MockResponse::Declined {
        partial_text: partial_text.into(),
        calls,
        refusal: koda_core::providers::Refusal {
            category: Some("cyber".into()),
            explanation: Some("It could enable cyber harm.".into()),
        },
    }
}

/// The turn ends there, whether the request declined was its first or one
/// after a tool ran: the same model isn't asked again. `thread_test` has
/// what the turn's end says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_request_ends_the_turn_and_is_not_retried() {
    let tool = || MockResponse::tool_call("Bash", serde_json::json!({"command": "echo hi"}));
    for (script, calls, usage) in [
        (vec![declined("", vec![])], 1, (10, 0)),
        (vec![tool(), declined("", vec![])], 2, (20, 5)),
    ] {
        let env = Env::new().await;
        env.insert_user_message("do something").await;
        let mut script = script;
        script.push(MockResponse::Text("asked again".into()));
        let provider = MockProvider::new(script);
        let (result, events) = env.run_inference_result(&provider).await;

        assert!(result.is_ok(), "an early stop stays Ok: {result:?}");
        assert_eq!(provider.recorded_calls().len(), calls, "{events:?}");
        // The API bills some of these, so they count.
        assert_eq!(turn_usage(&events), usage, "{events:?}");
        let stored = env.db.thread_token_usage(&env.thread_id).await.unwrap();
        assert_eq!((stored.prompt_tokens, stored.completion_tokens), usage);
    }
}

/// A reply declined partway is incomplete: its text isn't the turn's answer
/// and stays out of the conversation, and a write it asked for doesn't run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_declined_partway_is_discarded_with_its_tool_calls() {
    let env = Env::new().await;
    env.insert_user_message("do something").await;
    let write = koda_core::providers::ToolCall {
        id: "call_1".into(),
        function_name: "Write".into(),
        arguments: serde_json::json!({"file_path": "written.txt", "content": "x"}).to_string(),
        thought_signature: None,
    };
    let provider = MockProvider::new(vec![
        declined("First, I will", vec![write]),
        MockResponse::Text("asked again".into()),
    ]);
    let (_, events) = env.run_inference_result(&provider).await;

    assert_eq!(provider.recorded_calls().len(), 1, "{events:?}");
    assert!(!env.root.join("written.txt").exists(), "the write ran");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::TextDone { tools_follow: None })),
        "the part that came back reads as a finished reply: {events:?}"
    );
    let context = env.db.load_context(&env.thread_id).await.unwrap();
    assert!(
        context.iter().all(|m| m.role != Role::Assistant),
        "{context:?}"
    );
}

/// The call that reformats a reply to the output schema says so too, rather
/// than store an empty reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_reformat_fails_with_its_reason() {
    let mut env = Env::new().await;
    env.output_schema = Some(serde_json::json!({"type": "object"}));
    env.insert_user_message("do something").await;
    let provider = MockProvider::new(vec![
        MockResponse::Text("not JSON".into()),
        declined("", vec![]),
        MockResponse::Text("{}".into()),
    ]);
    let (result, events) = env.run_inference_result(&provider).await;

    let error = format!("{:#}", result.expect_err("the reformat was declined"));
    assert!(error.contains("It could enable cyber harm."), "{error}");
    assert_eq!(provider.recorded_calls().len(), 2, "{events:?}");
    let stored = env.db.thread_token_usage(&env.thread_id).await.unwrap();
    assert_eq!(
        (stored.prompt_tokens, stored.completion_tokens),
        turn_usage(&events)
    );
}

/// A goal check declined partway gives no verdict, even after a whole one:
/// the goal stays as it was, and the user is told why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_goal_check_gives_no_verdict() {
    use koda_state::db::goals::GoalStatus;
    let verdict = r#"{"ok": true, "reason": "done"}"#;
    for (check, status) in [
        (MockResponse::Text(verdict.into()), GoalStatus::Complete),
        (declined(verdict, vec![]), GoalStatus::Active),
    ] {
        let mut env = Env::new().await;
        env.config.goals = true;
        env.config.goal_judge = koda_config::GoalJudge::Evaluator;
        env.insert_user_message("do it").await;
        env.db
            .replace_goal(&env.thread_id, "do it", GoalStatus::Active, None)
            .await
            .unwrap();
        let provider = MockProvider::new(vec![MockResponse::Text("Done.".into()), check]);
        let events = env.run_inference(&provider).await;

        let goal = env.db.get_goal(&env.thread_id).await.unwrap().unwrap();
        assert_eq!(goal.status, status, "{events:?}");
        assert_eq!(provider.recorded_calls().len(), 2);
        let said = events.iter().any(|e| {
            matches!(e, EngineEvent::Warn { message }
                if message.starts_with("The goal check failed")
                    && message.contains("declined this request (cyber)"))
        });
        assert_eq!(said, status == GoalStatus::Active, "{events:?}");
    }
}

/// A suggested next prompt declined partway isn't suggested.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_prompt_suggestion_suggests_nothing() {
    let env = Env::new().await;
    let suggest = async |reply| {
        let request = koda_core::prompt_suggestion::Request {
            messages: vec![],
            tool_defs: vec![],
            settings: env.config.model_settings.clone(),
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        koda_core::prompt_suggestion::suggest(&MockProvider::new(vec![reply]), request, &cancel)
            .await
    };
    let whole = MockResponse::Text("Run the tests".into());
    assert_eq!(suggest(whole).await.as_deref(), Some("Run the tests"));
    assert_eq!(suggest(declined("Run the", vec![])).await, None);
}

// ── max_tokens truncation ────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_tokens_continues_loop() {
    let env = Env::new().await;
    env.insert_user_message("write a long essay").await;

    let provider = MockProvider::new(vec![
        // First: truncated response.
        MockResponse::TextMaxTokens("The essay begins...".into()),
        // Second: model continues (inference loop re-enters).
        MockResponse::Text("And that's the conclusion.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // Should warn about max_tokens.
    let has_warn = events
        .iter()
        .any(|e| matches!(e, EngineEvent::Warn { message } if message.contains("max_tokens")));
    assert!(has_warn, "expected max_tokens warning: {events:?}");

    // The second response should be the final one persisted.
    let last = env.db.last_assistant_message(&env.thread_id).await.unwrap();
    assert!(
        last.contains("conclusion"),
        "should have continued after truncation: {last}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_truncated_reply_counts_in_the_usage() {
    let env = Env::new().await;
    env.insert_user_message("write a long essay").await;

    let provider = MockProvider::new(vec![
        MockResponse::TextMaxTokens("x".repeat(400)),
        MockResponse::Text("done".into()),
    ]);
    let events = env.run_inference(&provider).await;

    assert_eq!(turn_usage(&events), (20, 101), "{events:?}");
    let usage = env.db.thread_token_usage(&env.thread_id).await.unwrap();
    assert_eq!((usage.prompt_tokens, usage.completion_tokens), (20, 101));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_that_always_hits_max_tokens_ends_the_turn() {
    let env = Env::new().await;
    env.insert_user_message("write a long essay").await;

    let cut_off = MockResponse::TextMaxTokens("The essay begins...".into());
    let provider = MockProvider::new(vec![cut_off; 10]);
    let events = env.run_inference(&provider).await;

    let warnings = events
        .iter()
        .filter(|e| matches!(e, EngineEvent::Warn { message } if message.contains("max_tokens")))
        .count();
    assert_eq!(warnings as u32, MAX_TRUNCATED_REPLIES, "{events:?}");
}

// ── Loop detection ───────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loop_detection_injects_feedback_then_stops() {
    let env = Env::new().await;
    env.insert_user_message("keep trying").await;

    // Produce the same tool call repeatedly. The loop detector fires after
    // 5 consecutive identical calls (matching Gemini CLI's threshold).
    // First detection: injects feedback and continues.
    // Second detection: hard stops.
    // Need 10 repeated calls: 5 to trigger feedback + 5 more to hard stop.
    let repeated_call =
        MockResponse::tool_call("Bash", serde_json::json!({"command": "echo stuck"}));
    let provider = MockProvider::new(vec![
        repeated_call.clone(), // 1st consecutive
        repeated_call.clone(), // 2nd
        repeated_call.clone(), // 3rd
        repeated_call.clone(), // 4th
        repeated_call.clone(), // 5th → InjectFeedback, clear, continue
        repeated_call.clone(), // 1st consecutive (reset)
        repeated_call.clone(), // 2nd
        repeated_call.clone(), // 3rd
        repeated_call.clone(), // 4th
        repeated_call.clone(), // 5th → HardStop
        MockResponse::Text("unreachable".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // Should see the feedback injection warning first — with count + tool name
    let notices: Vec<_> = events.iter().filter_map(EngineEvent::notice).collect();
    let feedback_msg = notices.iter().find_map(|e| match e {
        EngineEvent::Warn { message } if message.contains("Loop detected") => {
            Some(message.as_str())
        }
        _ => None,
    });
    assert!(
        feedback_msg.is_some(),
        "expected feedback injection warning: {events:?}"
    );
    let feedback_msg = feedback_msg.unwrap();
    assert!(
        feedback_msg.contains("5"),
        "feedback warning should include repeat count: {feedback_msg}"
    );
    assert!(
        feedback_msg.contains("Bash"),
        "feedback warning should name the culprit tool: {feedback_msg}"
    );

    // Should see the hard stop warning second — also with count + tool name
    let hard_stop_msg = notices.iter().find_map(|e| match e {
        EngineEvent::Warn { message } if message.contains("Loop guard") => Some(message.as_str()),
        _ => None,
    });
    assert!(
        hard_stop_msg.is_some(),
        "expected hard stop warning: {events:?}"
    );
    let hard_stop_msg = hard_stop_msg.unwrap();
    assert!(
        hard_stop_msg.contains("5"),
        "hard stop warning should include repeat count: {hard_stop_msg}"
    );
    assert!(
        hard_stop_msg.contains("Bash"),
        "hard stop warning should name the culprit tool: {hard_stop_msg}"
    );
}

// ── Eager tool execution (ToolCallReady) ─────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eager_execution_of_read_only_tools() {
    let env = Env::new().await;
    let test_file = env.root.join("eagerly_read.txt");
    std::fs::write(&test_file, "eagerly read content").unwrap();
    env.insert_user_message("read the file").await;

    // Use ToolCallsEager to simulate Anthropic's per-block ToolCallReady.
    let provider = MockProvider::new(vec![
        MockResponse::ToolCallsEager(vec![koda_core::providers::ToolCall {
            id: "eager_1".into(),
            function_name: "Read".into(),
            arguments: serde_json::json!({"file_path": test_file.to_string_lossy()}).to_string(),
            thought_signature: None,
        }]),
        MockResponse::Text("I read the file.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // Should have a tool result with the file content.
    let tool_result = events.iter().find_map(|e| {
        if let EngineEvent::ToolCallResult { output, name, .. } = e
            && name == "Read"
        {
            Some(output.clone())
        } else {
            None
        }
    });
    assert!(
        tool_result.is_some(),
        "expected Read tool result: {events:?}"
    );
    assert!(
        tool_result.unwrap().contains("eagerly read content"),
        "should contain file content"
    );
}

// ── Multiple tool calls in parallel ──────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multiple_read_only_tools_dispatch() {
    let env = Env::new().await;
    let f1 = env.root.join("file1.txt");
    let f2 = env.root.join("file2.txt");
    std::fs::write(&f1, "content1").unwrap();
    std::fs::write(&f2, "content2").unwrap();
    env.insert_user_message("read both files").await;

    // Two read-only tool calls in one batch.
    let provider = MockProvider::new(vec![
        MockResponse::ToolCalls(vec![
            koda_core::providers::ToolCall {
                id: "tc_1".into(),
                function_name: "Read".into(),
                arguments: serde_json::json!({"file_path": f1.to_string_lossy()}).to_string(),
                thought_signature: None,
            },
            koda_core::providers::ToolCall {
                id: "tc_2".into(),
                function_name: "Read".into(),
                arguments: serde_json::json!({"file_path": f2.to_string_lossy()}).to_string(),
                thought_signature: None,
            },
        ]),
        MockResponse::Text("Both files read.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // Both tool results should appear.
    let tool_results: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let EngineEvent::ToolCallResult { output, name, .. } = e
                && name == "Read"
            {
                Some(output.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(tool_results.len(), 2, "expected 2 Read results: {events:?}");
    assert!(tool_results.iter().any(|o| o.contains("content1")));
    assert!(tool_results.iter().any(|o| o.contains("content2")));
}

// ── Cancel during tool execution ─────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_during_tool_execution() {
    let env = Env::new().await;
    env.insert_user_message("run a slow command").await;

    // Tool call that takes a while. Cancel during execution.
    let provider = MockProvider::new(vec![
        MockResponse::tool_call("Bash", serde_json::json!({"command": "sleep 10"})),
        MockResponse::Text("should not reach this".into()),
    ]);

    // **#1109 F3**: was `tokio::spawn(sleep(200ms); cancel())`. Replaced
    // with event-driven cancel: fire as soon as the engine emits
    // ToolCallStart for our Bash invocation. Deterministic and faster.
    let (result, _events) = env
        .run_inference_cancel_on_event(&provider, |ev| {
            matches!(ev, koda_core::engine::EngineEvent::ToolCallStart { name, .. } if name == "Bash")
        })
        .await;

    assert!(result.is_ok(), "cancel should be graceful");
    // Should finish quickly (not wait 10 seconds).
    // The Interrupted warning might not appear if cancel fires during tool dispatch,
    // but the loop should exit without error.
}

// ── Server error graceful exit ───────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_error_exits_gracefully() {
    let mut env = Env::new().await;
    // The subject is the warning; retries would only wait out backoff.
    env.config.request_max_retries = 0;
    env.insert_user_message("hello").await;

    let server_error = MockResponse::Http {
        status: 500,
        body: "Internal Server Error".into(),
    };
    let provider = MockProvider::new(vec![server_error]);
    let (result, events) = env.run_inference_result(&provider).await;

    // Should exit gracefully, not crash.
    assert!(result.is_ok(), "server error should be handled gracefully");

    let has_warn = events
        .iter()
        .any(|e| matches!(e, EngineEvent::Warn { message } if message.contains("server error")));
    assert!(has_warn, "expected server error warning: {events:?}");
}

// ── Context overflow recovery ────────────────────────────────

// ── Token usage tracking ─────────────────────────────────────

// ── Multi-turn tool use ──────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multi_step_tool_chain_persists_all() {
    // Room for the tool definitions: this is about persistence, not compaction.
    let env = Env::builder().max_context_tokens(100_000).build().await;
    let target = env.root.join("chained.txt");
    env.insert_user_message("create then read a file").await;

    let provider = MockProvider::new(vec![
        // Step 1: Write a file.
        MockResponse::tool_call(
            "Write",
            serde_json::json!({
                "file_path": target.to_string_lossy(),
                "content": "chain test"
            }),
        ),
        // Step 2: Read it back.
        MockResponse::tool_call(
            "Read",
            serde_json::json!({"file_path": target.to_string_lossy()}),
        ),
        // Step 3: Final response.
        MockResponse::Text("Done! File created and verified.".into()),
    ]);
    let events = env.run_inference(&provider).await;

    // Both tool calls should appear.
    let tool_names: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let EngineEvent::ToolCallStart { name, .. } = e {
                Some(name.clone())
            } else {
                None
            }
        })
        .collect();
    assert!(
        tool_names.contains(&"Write".to_string()),
        "tools: {tool_names:?}"
    );
    assert!(
        tool_names.contains(&"Read".to_string()),
        "tools: {tool_names:?}"
    );

    // File should exist with correct content.
    let content = std::fs::read_to_string(&target).unwrap();
    assert_eq!(content, "chain test");

    // Thread history should have user, assistant (write), tool result,
    // assistant (read), tool result, assistant (final).
    let messages = env.db.load_context(&env.thread_id).await.unwrap();
    assert!(
        messages.len() >= 5,
        "expected at least 5 messages, got {}",
        messages.len()
    );
}

// ── Replies that repeat themselves ───────────────────────────

/// A paragraph Ornith repeated 900 times in one reply in Koda's evals.
const LOOPING_PARAGRAPH: &str = "So `e` should jump to the END of the next word. Let me find \
    which function handles `e`. Let me look at the keymap defaults and how vim_normal actions \
    map to keys. Actually, let me search for where these are used, but actually the mapping \
    from key to action is in the keymap defaults. The important thing is: what does the bug \
    describe? ";

fn looping_reply() -> MockResponse {
    MockResponse::Text(LOOPING_PARAGRAPH.repeat(40))
}

fn user_messages(messages: &[koda_state::thread_store::Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.content.clone().unwrap_or_default())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_repeating_itself_is_stopped_and_the_model_told() {
    let env = Env::new().await;
    env.insert_user_message("fix the e motion").await;

    let provider = MockProvider::new(vec![looping_reply(), MockResponse::Text("Fixed.".into())]);
    let (result, events) = env.run_inference_result(&provider).await;

    assert!(result.is_ok(), "{result:?}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            EngineEvent::LoopGuard { action: LoopGuardAction::Feedback, detail, .. }
                if detail.contains("kept repeating")
        )),
        "{events:?}"
    );
    let messages = env.db.load_context(&env.thread_id).await.unwrap();
    let replies: Vec<_> = messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .map(|m| m.content.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(replies, ["Fixed."], "the looping reply is not kept");
    let nudge = user_messages(&messages);
    assert!(
        nudge
            .last()
            .unwrap()
            .contains("kept repeating the same text"),
        "{nudge:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replies_that_keep_repeating_stop_the_turn() {
    let env = Env::new().await;
    env.insert_user_message("fix the e motion").await;

    let mut responses: Vec<_> = (0..MAX_REPEATED_REPLIES).map(|_| looping_reply()).collect();
    responses.push(MockResponse::Text("never reached".into()));
    let provider = MockProvider::new(responses);
    let (result, events) = env.run_inference_result(&provider).await;

    assert!(result.is_ok(), "{result:?}");
    let feedback = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                EngineEvent::LoopGuard {
                    action: LoopGuardAction::Feedback,
                    ..
                }
            )
        })
        .count();
    assert_eq!(feedback as u32, MAX_REPEATED_REPLIES - 1, "{events:?}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            EngineEvent::LoopGuard {
                action: LoopGuardAction::Stop,
                ..
            }
        )),
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_reply_is_not_watched_for_repeating() {
    let env = Env::builder()
        .provider_type(koda_core::config::ProviderType::Anthropic)
        .build()
        .await;
    env.insert_user_message("fix the e motion").await;

    let provider = MockProvider::new(vec![looping_reply()]);
    let events = env.run_inference(&provider).await;

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, EngineEvent::LoopGuard { .. })),
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_off_reply_tells_the_model_where_it_stopped() {
    let env = Env::new().await;
    env.insert_user_message("write it").await;

    let provider = MockProvider::new(vec![
        MockResponse::TextMaxTokens("The first half of the answer".into()),
        MockResponse::Text("and the second half.".into()),
    ]);
    env.run_inference(&provider).await;

    let messages = env.db.load_context(&env.thread_id).await.unwrap();
    let nudge = user_messages(&messages);
    assert!(
        nudge
            .last()
            .unwrap()
            .contains("Continue from where it stopped"),
        "{nudge:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_cut_off_while_reasoning_is_asked_to_reason_less() {
    let env = Env::new().await;
    env.insert_user_message("write it").await;

    let provider = MockProvider::new(vec![
        MockResponse::TextMaxTokens(String::new()),
        MockResponse::Text("Done.".into()),
    ]);
    env.run_inference(&provider).await;

    let messages = env.db.load_context(&env.thread_id).await.unwrap();
    let nudge = user_messages(&messages);
    assert!(
        nudge.last().unwrap().contains("Reason much more briefly"),
        "{nudge:?}"
    );
}

/// A server that counts its calls from `call_0` in every reply, or gives them
/// no id: each call keeps its own result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_that_share_an_id_keep_their_own_results() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    env.insert_user_message("read them").await;
    let read = |id: &str, name: &str| {
        std::fs::write(env.root.join(name), format!("text of {name}")).unwrap();
        koda_core::providers::ToolCall {
            id: id.into(),
            function_name: "Read".into(),
            arguments: serde_json::json!({ "file_path": name }).to_string(),
            thought_signature: None,
        }
    };
    let provider = MockProvider::new(vec![
        MockResponse::ToolCalls(vec![read("call_0", "a.txt")]),
        MockResponse::ToolCalls(vec![read("call_0", "b.txt")]),
        MockResponse::ToolCalls(vec![read("", "c.txt"), read("", "d.txt")]),
        // Run while the reply streams.
        MockResponse::ToolCallsEager(vec![read("call_0", "e.txt")]),
        MockResponse::ToolCallsEager(vec![read("call_1", "f.txt"), read("call_1", "g.txt")]),
        MockResponse::Text("done".into()),
    ]);
    env.run_inference(&provider).await;
    let calls = provider.recorded_calls();
    let last = calls.last().unwrap();
    let mut ids = std::collections::HashSet::new();
    for name in [
        "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt",
    ] {
        let result = last
            .iter()
            .find(|m| {
                m.content
                    .as_deref()
                    .is_some_and(|c| c.contains(&format!("text of {name}")))
            })
            .unwrap_or_else(|| panic!("no result of {name}: {last:?}"));
        let id = result.tool_call_id.clone().unwrap();
        let asked = last.iter().flat_map(|m| m.tool_calls.iter().flatten());
        let call = asked.into_iter().find(|call| call.id == id).unwrap();
        assert!(call.arguments.contains(name), "{name}: {call:?}");
        assert!(ids.insert(id));
    }
    assert!(!format!("{last:?}").contains("aborted"));
}

/// A call whose arguments are cut off isn't run, and the model is told why,
/// not that an argument it wrote is missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_with_broken_arguments_is_answered_with_the_reason() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    env.insert_user_message("write it").await;
    let provider = MockProvider::new(vec![
        MockResponse::ToolCalls(vec![koda_core::providers::ToolCall {
            id: "tc_1".into(),
            function_name: "Write".into(),
            arguments: r#"{"file_path": "a.txt", "content": "half a li"#.into(),
            thought_signature: None,
        }]),
        MockResponse::Text("done".into()),
    ]);
    env.run_inference(&provider).await;
    let calls = provider.recorded_calls();
    let last = format!("{:?}", calls.last().unwrap());
    assert!(last.contains("aren't valid JSON"), "{last}");
    assert!(!last.contains("Missing"), "{last}");
    assert!(!env.root.join("a.txt").exists());
}

/// An overloaded provider doesn't cost the history its summary: the call is
/// tried again, as any other is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_call_is_retried() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    for i in 0..10 {
        env.insert_user_message(&format!("question {i}")).await;
        env.insert_message(&Role::Assistant, &format!("answer {i}"))
            .await;
    }
    let summary = "The user asked ten questions and each one was answered. ".repeat(10);
    let provider = MockProvider::new(vec![
        MockResponse::RateLimit,
        MockResponse::RateLimit,
        MockResponse::Text(summary),
    ]);
    let compacted = koda_core::compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
        env.config.max_context_tokens,
        &env.config.model_settings,
        &provider,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!compacted.no_summary);
}
