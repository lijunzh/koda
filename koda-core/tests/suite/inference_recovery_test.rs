//! Tests for inference loop error recovery paths.
//!
//! Exercises rate-limit retry (429 → backoff → success) and context-overflow
//! recovery (overflow → compact → retry → success).

use koda_core::engine::EngineEvent;
use koda_state::session_store::SessionStore;
use koda_test_utils::{Env, MockProvider, MockResponse, Role};

// ── Rate limit retry tests ───────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_rate_limit_single_retry_recovers() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    env.insert_user_message("hello").await;

    // First call: 429, second call: success
    let provider = MockProvider::new(vec![
        MockResponse::RateLimit,
        MockResponse::Text("recovered after rate limit".into()),
    ]);

    let (result, events) = env.run_inference_result(&provider).await;
    assert!(result.is_ok(), "should recover: {:?}", result.err());

    // Should have a warning about rate limiting
    let has_rate_warn = events.iter().filter_map(EngineEvent::notice).any(|e| {
        matches!(
            e,
            EngineEvent::Warn { message } if message.contains("Rate limited")
        )
    });
    assert!(has_rate_warn, "expected rate limit warning in events");

    // Response should be persisted
    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap();
    assert!(
        last.contains("recovered after rate limit"),
        "DB should contain recovered response: {last}"
    );
}

// ── Context overflow recovery tests ──────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_context_overflow_compacts_and_retries() {
    let env = Env::builder().max_context_tokens(100_000).build().await;

    // Need >= 4 messages in history for compaction to proceed.
    env.insert_message(&Role::User, "first question").await;
    env.insert_message(&Role::Assistant, "first answer").await;
    env.insert_message(&Role::User, "second question").await;
    env.insert_message(&Role::Assistant, "second answer").await;
    env.insert_message(&Role::User, "third question that overflows")
        .await;

    // Response sequence:
    // 1. chat_stream() → ContextOverflow (triggers recovery)
    // 2. chat() → compaction summary (non-streaming)
    // 3. chat_stream() → success (retry after compaction)
    let provider = MockProvider::new(vec![
        MockResponse::ContextOverflow,
        MockResponse::Text("Summary: user asked three questions.".into()),
        MockResponse::Text("recovered after compaction".into()),
    ]);

    let (result, events) = env.run_inference_result(&provider).await;
    assert!(result.is_ok(), "should recover: {:?}", result.err());

    // Should have a warning about context overflow
    let has_overflow_warn = events.iter().filter_map(EngineEvent::notice).any(|e| {
        matches!(
            e,
            EngineEvent::Warn { message } if message.contains("context overflow")
                || message.contains("Context overflow")
                || message.contains("overflow")
        )
    });
    assert!(
        has_overflow_warn,
        "expected overflow warning in events: {events:?}"
    );

    // Should have compaction info
    let has_compact_info = events.iter().filter_map(EngineEvent::notice).any(|e| {
        matches!(
            e,
            EngineEvent::Info { message } if message.contains("Compacted")
        )
    });
    assert!(
        has_compact_info,
        "expected compaction info in events: {events:?}"
    );

    // Response should be persisted
    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap();
    assert!(
        last.contains("recovered after compaction"),
        "DB should contain recovered response: {last}"
    );
}

// ── Network error clean resume tests (#875, #877) ───────────────────────

/// After a network error, the next inference turn should see only the
/// original user message — no partial responses, no sentinel messages.
/// This verifies that `load_context()` filters incomplete assistant
/// messages (those without `completed_at`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_network_error_next_turn_gets_clean_context() {
    let mut env = Env::builder().max_context_tokens(100_000).build().await;
    // The subject is the next turn's context, not retrying.
    env.config.stream_max_retries = 0;
    env.insert_user_message("research the inference loop").await;

    // First call: network error after partial text
    let dropped = MockResponse::NetworkError {
        partial_text: "I'll start by".into(),
        error: "connection reset".into(),
    };
    let provider = MockProvider::new(vec![dropped]);

    let (result, events) = env.run_inference_result(&provider).await;
    assert!(
        result.is_ok(),
        "network error should not propagate: {result:?}"
    );

    let has_network_warn = events.iter().any(|e| {
        matches!(e, EngineEvent::Warn { message } if message.contains("network") || message.contains("Network") || message.contains("connection"))
    });
    assert!(
        has_network_warn,
        "expected network warning; events: {events:?}"
    );

    // Now simulate the user typing "continue" — second turn
    env.insert_user_message("continue").await;

    let provider2 = MockProvider::new(vec![MockResponse::Text(
        "Here is the full research on the inference loop.".into(),
    )]);

    let _events2 = env.run_inference(&provider2).await;

    // The recorded call should contain the original user message, the
    // "continue" message, and NO partial response or sentinel.
    let calls = provider2.recorded_calls();
    assert!(!calls.is_empty(), "provider should have been called");
    let messages = &calls[0];

    // No message should contain the partial text "I'll start by"
    for msg in messages {
        if let Some(ref content) = msg.content {
            assert!(
                !content.contains("I'll start by"),
                "partial response from network error should NOT be in context: {content}"
            );
            assert!(
                !content.contains("[System]"),
                "no sentinel system messd be in context: {content}"
            );
        }
    }

    // The original user message should be present
    let has_original = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("research the inference loop"))
    });
    assert!(has_original, "original user message should be in context");

    // The "continue" message should be present
    let has_continue = messages
        .iter()
        .any(|m| m.content.as_deref().is_some_and(|c| c.contains("continue")));
    assert!(has_continue, "continue message should be in context");
}

/// After a Ctrl+C interruption, the partial assistant response is saved
/// but should be filtered from context on the next turn (since
/// `mark_message_complete` was never called).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_ctrl_c_next_turn_excludes_partial_response() {
    use tokio_util::sync::CancellationToken;

    let env = Env::builder().max_context_tokens(100_000).build().await;
    env.insert_user_message("write a poem about cats").await;

    // Simulate: model streams text, then user hits Ctrl+C
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();

    // Use a normal text response but cancel immediately after starting
    let provider = MockProvider::new(vec![MockResponse::Text(
        "Whiskers twitch in moonlit night".into(),
    )]);

    // Cancel before inference even starts streaming — the cancellation
    // token will be checked during stream collection.
    cancel_clone.cancel();

    let (result, _events) = env.run_inference_cancellable(&provider, cancel).await;
    assert!(result.is_ok(), "cancellation should not error: {result:?}");

    // Next turn: user types something new
    env.insert_user_message("now write about dogs").await;

    let provider2 = MockProvider::new(vec![MockResponse::Text("Dogs are loyal and true.".into())]);

    let _events2 = env.run_inference(&provider2).await;

    let calls = provider2.recorded_calls();
    assert!(!calls.is_empty());
    let messages = &calls[0];

    // The original user message should be present
    let has_poem = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("poem about cats"))
    });
    assert!(has_poem, "original prompt should be in context");

    // The "dogs" message should be present
    let has_dogs = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("about dogs"))
    });
    assert!(has_dogs, "new prompt should be in context");

    // No incomplete assistant response should be in context
    // (it wasn't marked complete, so load_context filters it)
    let assistant_msgs: Vec<_> = messages.iter().filter(|m| m.role == "assistant").collect();
    for m in &assistant_msgs {
        if let Some(ref content) = m.content {
            assert!(
                !content.contains("Whiskers"),
                "incomplete response should be filtered from context: {content}"
            );
        }
    }
}

// ── Compaction vs. concurrent event persistence ──────────────

/// `PersistingSink` writes `Info`/`Warn` events on fire-and-forget tasks.
/// A burst of them must not make a concurrent `compact_session` fail with
/// "database is locked": compaction reads then writes, and a deferred
/// transaction upgraded after another connection committed gets
/// SQLITE_BUSY immediately, bypassing `busy_timeout`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_compaction_survives_concurrent_event_inserts() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    for i in 0..6 {
        env.insert_message(&Role::User, &format!("question {i}"))
            .await;
        env.insert_message(&Role::Assistant, &format!("answer {i}"))
            .await;
    }

    let writers: Vec<_> = (0..40)
        .map(|i| {
            let db = env.db.clone();
            let sid = env.session_id.clone();
            tokio::spawn(async move {
                db.insert_session_event(&sid, "info", &format!("event {i}"), None)
                    .await
            })
        })
        .collect();

    let compacted = env
        .db
        .compact_session(&env.session_id, "summary", 2)
        .await
        .expect("compaction must not fail while events are being persisted");
    assert!(compacted > 0, "expected messages to be archived");

    for w in writers {
        w.await.unwrap().expect("event insert should succeed");
    }
}

// ── Learning the server's window from its overflow error ─────

/// llama-server's 400 body, as the OpenAI-compat provider reports it.
fn llama_cpp_overflow(n_ctx: usize) -> MockResponse {
    MockResponse::Http {
        status: 400,
        body: format!(
            r#"{{"error":{{"code":400,"message":"request (40000 tokens) exceeds the available context size ({n_ctx} tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":40000,"n_ctx":{n_ctx}}}}}"#
        ),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_overflow_with_stated_limit_adopts_it_and_retries() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    env.insert_message(&Role::User, "first question").await;
    env.insert_message(&Role::Assistant, "first answer").await;
    env.insert_message(&Role::User, "second question").await;
    env.insert_message(&Role::Assistant, "second answer").await;
    env.insert_message(&Role::User, "third question that overflows")
        .await;

    let provider = MockProvider::new(vec![
        llama_cpp_overflow(32_768),
        MockResponse::Text("Summary: user asked three questions.".into()),
        MockResponse::Text("recovered after compaction".into()),
    ]);

    let (result, events) = env.run_inference_result(&provider).await;
    assert!(result.is_ok(), "should recover: {:?}", result.err());

    assert!(
        events
            .iter()
            .any(|e| matches!(e, EngineEvent::ContextWindowChanged { tokens: 32_768 })),
        "expected ContextWindowChanged: {events:?}"
    );
    assert!(
        events
            .iter()
            .filter_map(EngineEvent::notice)
            .any(|e| matches!(
                e,
                EngineEvent::Warn { message }
                    if message.contains("32768 tokens, not the 100000")
            )),
        "expected a notice naming both windows: {events:?}"
    );
    // The meter switches to the learned window for the rest of the turn.
    let last_max = events.iter().rev().find_map(|e| match e {
        EngineEvent::ContextUsage { max, .. } => Some(*max),
        _ => None,
    });
    assert_eq!(last_max, Some(32_768));
    let retry = provider.recorded_settings().pop().unwrap();
    assert_eq!(retry.max_context_tokens, 32_768, "the retry goes by it too");

    let last = env
        .db
        .last_assistant_message(&env.session_id)
        .await
        .unwrap();
    assert!(last.contains("recovered after compaction"), "{last}");
}

/// vLLM refuses a reply limit above its window, which says nothing about the
/// conversation: the request goes out once more, by the window it stated. The
/// session keeps that window once such a request is taken. Nothing is
/// compacted unless the server then finds the prompt itself too long, and
/// nothing is sent again where that couldn't help.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_reply_limit_teaches_the_window_and_retries() {
    const SMALL: &str = "max_tokens=32768 cannot be greater than max_model_len=20000.";
    // Another replica behind the same address.
    const SMALLER: &str = "max_tokens=20000 cannot be greater than max_model_len=18000.";
    // Too small for Koda, whatever it asks for.
    const TINY: &str = "max_tokens=32768 cannot be greater than max_model_len=12000.";
    // vLLM 0.31, which adds the reply asked for to the prompt.
    const TOTAL: &str = "This model's maximum context length is 20000 tokens. However, you \
        requested 20000 output tokens and your prompt contains at least 1 input tokens.";
    const LONG: &str = "This model's maximum context length is 20000 tokens. However, your \
        prompt contains 20100 input tokens, which exceeds this limit even without any output \
        tokens.";
    enum Ends {
        Answered,
        Refused(&'static str),
        TooSmall,
    }
    use Ends::*;
    let refusal = |message: &str| MockResponse::Http {
        status: 400,
        body: format!(r#"{{"error":{{"message":"{message}","code":400}}}}"#),
    };
    let text = |text: &str| MockResponse::Text(text.into());
    for (script, own_limit, ends, calls) in [
        (vec![refusal(SMALL)], None, Answered, 2),
        (
            vec![refusal(SMALL), refusal(SMALL)],
            None,
            Refused(SMALL),
            2,
        ),
        (
            vec![refusal(SMALL), refusal(SMALLER)],
            None,
            Refused(SMALLER),
            2,
        ),
        (
            vec![refusal(SMALL), refusal(TOTAL)],
            None,
            Refused(TOTAL),
            2,
        ),
        // The summary is the third call.
        (
            vec![refusal(SMALL), refusal(LONG), text("a summary")],
            None,
            Answered,
            4,
        ),
        (vec![refusal(SMALL)], Some(32_768), Refused(SMALL), 1),
        (vec![refusal(TINY)], None, TooSmall, 1),
    ] {
        let mut env = Env::builder().max_context_tokens(128_000).build().await;
        env.config.model_settings.max_tokens = own_limit;
        for (role, text) in [
            (Role::User, "first question"),
            (Role::Assistant, "first answer"),
            (Role::User, "second question"),
            (Role::Assistant, "second answer"),
            (Role::User, "third question"),
        ] {
            env.insert_message(&role, text).await;
        }
        let case = format!("{script:?}, own limit {own_limit:?}");
        let mut script = script;
        script.extend([text("hello"), text("not requested")]);
        let provider = MockProvider::new(script);

        let (result, events) = env.run_inference_result(&provider).await;
        assert_eq!(provider.recorded_calls().len(), calls, "{case}");
        let too_small = events.iter().any(
            |e| matches!(e, EngineEvent::Warn { message } if message.contains("larger context")),
        );
        match (&result, &ends) {
            (Ok(()), Answered) => assert!(!too_small, "{case}"),
            (Ok(()), TooSmall) => assert!(too_small, "{case}: {events:?}"),
            (Err(e), Refused(why)) => assert!(format!("{e:#}").contains(why), "{case}: {e:#}"),
            _ => panic!("{case}: {result:?}"),
        }
        for sent in &provider.recorded_settings()[1..] {
            assert_eq!(sent.max_context_tokens, 20_000, "{case}");
        }
        let kept: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                EngineEvent::ContextWindowChanged { tokens } => Some(*tokens),
                _ => None,
            })
            .collect();
        let want: &[usize] = if matches!(ends, Answered) {
            &[20_000]
        } else {
            &[]
        };
        assert_eq!(kept, want, "{case}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_overflow_below_prompt_floor_says_restart_without_compacting() {
    // 16 is also the window Koda assumed (as when `/props` reported it):
    // the restart notice must not depend on the limit being new.
    let env = Env::builder().max_context_tokens(16).build().await;
    env.insert_message(&Role::User, "first question").await;
    env.insert_message(&Role::Assistant, "first answer").await;
    env.insert_message(&Role::User, "second question").await;
    env.insert_message(&Role::Assistant, "second answer").await;
    env.insert_message(&Role::User, "third question").await;

    // 16 tokens can't hold even the system prompt: compacting history
    // wouldn't help, so the turn ends with the fix instead.
    let provider = MockProvider::new(vec![
        llama_cpp_overflow(16),
        MockResponse::Text("must not be requested".into()),
    ]);

    let (result, events) = env.run_inference_result(&provider).await;
    assert!(result.is_ok(), "ends the turn cleanly: {:?}", result.err());
    assert!(
        events.iter().any(|e| matches!(
            e,
            EngineEvent::Warn { message }
                if message.contains("16 tokens") && message.contains("larger context")
        )),
        "expected the restart notice: {events:?}"
    );
    assert!(
        !events
            .iter()
            .filter_map(EngineEvent::notice)
            .any(|e| matches!(e, EngineEvent::Info { message } if message.contains("Compacted"))),
        "must not compact: {events:?}"
    );
    assert_eq!(
        provider.recorded_calls().len(),
        1,
        "no compaction or retry call"
    );
}
