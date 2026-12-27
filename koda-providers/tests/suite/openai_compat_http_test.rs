//! HTTP-layer integration tests for [`OpenAiCompatProvider`] using
//! [`koda_test_utils::network::FakeLlmServer`].
//!
//! These tests complement the in-module unit tests at the bottom of
//! `koda-providers/src/openai_compat.rs`, which cover request
//! construction and response deserialization against static strings.
//! The tests here exercise the *actual* `reqwest::Client` round-trip:
//! URL routing, bearer-auth header injection, status-code error paths,
//! and SSE chunk framing over a real TCP socket on loopback.
//!
//! Together they form the "HTTP integration coverage" leg of #858 Phase 2
//! (kicked off in this PR for `openai_compat`; follow-ups extend the same
//! pattern to `anthropic` and `gemini`).

use koda_providers::openai_compat::OpenAiCompatProvider;
use koda_providers::{ChatMessage, LlmProvider, StreamChunk};
use koda_providers::{ModelSettings, ProviderType};
use koda_test_utils::network::{FakeLlmServer, ResponseTemplate};
use serde_json::{Value, json};
use std::time::Duration;

/// Minimal, well-formed `chat/completions` response body.
fn ok_chat_body() -> Value {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "created": 1_700_000_000,
        "model": "gpt-4o",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "ok" },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
    })
}

fn settings() -> ModelSettings {
    ModelSettings::defaults_for("gpt-4o", &ProviderType::OpenAI)
}

fn user_msg(text: &str) -> ChatMessage {
    ChatMessage::text("user", text)
}

// ── chat() ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn chat_sends_post_to_chat_completions_endpoint() {
    let server = FakeLlmServer::spawn().await;
    server.mount_chat_ok(ok_chat_body()).await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("sk-test".into()));
    provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect("chat must succeed against 200 mock");

    let reqs = server.received_requests().await;
    assert_eq!(reqs.len(), 1, "exactly one POST expected");
    assert_eq!(reqs[0].method.as_str(), "POST");
    assert!(
        reqs[0].url.path().ends_with("/chat/completions"),
        "wrong path: {}",
        reqs[0].url.path()
    );
}

#[tokio::test]
async fn chat_includes_bearer_token_when_api_key_set() {
    let server = FakeLlmServer::spawn().await;
    server.mount_chat_ok(ok_chat_body()).await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("sk-secret-123".into()));
    provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .unwrap();

    let reqs = server.received_requests().await;
    let auth = reqs[0]
        .headers
        .get("authorization")
        .expect("Authorization header required when api_key is set");
    assert_eq!(auth, "Bearer sk-secret-123");
}

#[tokio::test]
async fn chat_omits_authorization_header_when_no_api_key() {
    let server = FakeLlmServer::spawn().await;
    server.mount_chat_ok(ok_chat_body()).await;

    let provider = OpenAiCompatProvider::new(&server.url(), None);
    provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .unwrap();

    let reqs = server.received_requests().await;
    assert!(
        reqs[0].headers.get("authorization").is_none(),
        "Authorization header must NOT be present when api_key is None"
    );
}

/// The `max_tokens` a provider sends, the same with and without streaming.
async fn sent_max_tokens(
    provider: &OpenAiCompatProvider,
    server: &FakeLlmServer,
    s: &ModelSettings,
) -> Value {
    provider.chat(&[user_msg("hi")], &[], s).await.unwrap();
    let _ = provider.chat_stream(&[user_msg("hi")], &[], s).await;
    let sent: Vec<Value> = server
        .received_requests()
        .await
        .iter()
        .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["max_tokens"].clone())
        .collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1], "without and with streaming");
    sent[0].clone()
}

#[tokio::test]
async fn a_local_server_gets_the_default_reply_cap() {
    use koda_providers::openai_compat::LOCAL_REPLY_TOKEN_CAP;
    // Never more than the window: vLLM refuses such a request. One too small
    // for Koda is a guess, and doesn't count.
    for (window, cap) in [(131_072, 32_768), (20_000, 20_000), (4_096, 16_384)] {
        let server = FakeLlmServer::spawn().await;
        server.mount_chat_ok(ok_chat_body()).await;
        let provider = OpenAiCompatProvider::new(&server.url(), None)
            .with_default_max_tokens(LOCAL_REPLY_TOKEN_CAP);
        let mut s = settings();
        s.max_context_tokens = window;
        assert_eq!(
            sent_max_tokens(&provider, &server, &s).await,
            json!(cap),
            "{window}"
        );
    }
}

#[tokio::test]
async fn a_chosen_reply_cap_beats_the_default() {
    let server = FakeLlmServer::spawn().await;
    server.mount_chat_ok(ok_chat_body()).await;
    let provider = OpenAiCompatProvider::new(&server.url(), None).with_default_max_tokens(32_768);
    let mut s = settings();
    s.max_tokens = Some(4_096);
    assert_eq!(sent_max_tokens(&provider, &server, &s).await, json!(4_096));
}

#[tokio::test]
async fn a_cloud_server_gets_no_reply_cap_by_default() {
    let server = FakeLlmServer::spawn().await;
    server.mount_chat_ok(ok_chat_body()).await;
    let provider = OpenAiCompatProvider::new(&server.url(), Some("k".into()));
    assert_eq!(
        sent_max_tokens(&provider, &server, &settings()).await,
        Value::Null
    );
}

#[tokio::test]
async fn chat_returns_error_on_5xx_with_status_in_message() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_chat_status(503, r#"{"error":"upstream down"}"#)
        .await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("k".into()));
    let err = provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect_err("5xx must surface as Err");

    let msg = format!("{err:#}");
    assert!(msg.contains("503"), "error must mention status: {msg}");
    assert!(
        msg.contains("upstream down"),
        "error must include body: {msg}"
    );
}

#[tokio::test]
async fn chat_returns_error_on_4xx_unauthorized() {
    // Regression guard: the same error path must fire for 4xx as for 5xx
    // (the provider doesn't special-case auth errors yet — this test pins
    // current behavior so any future retry-on-4xx work is intentional).
    let server = FakeLlmServer::spawn().await;
    server
        .mount_chat_status(401, r#"{"error":"invalid_api_key"}"#)
        .await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("bad".into()));
    let err = provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect_err("401 must surface as Err");

    let msg = format!("{err:#}");
    assert!(msg.contains("401"), "error must mention status: {msg}");
}

/// A gateway given by its address alone gets no provider's key: its refusal
/// says how to send one. With a key sent, or on another failure, there is
/// nothing to add.
#[tokio::test]
async fn a_refusal_for_want_of_a_key_says_how_to_send_one() {
    for (status, key, hinted) in [
        (401, None, true),
        (401, Some("bad"), false),
        (404, None, false),
    ] {
        let server = FakeLlmServer::spawn().await;
        server.mount_chat_status(status, r#"{"error":"no"}"#).await;
        let provider = OpenAiCompatProvider::new(&server.url(), key.map(String::from))
            .with_missing_key_hint("Name the provider.");
        let whole = provider.chat(&[user_msg("hi")], &[], &settings()).await;
        let streamed = provider
            .chat_stream(&[user_msg("hi")], &[], &settings())
            .await;
        for err in [whole.err().unwrap(), streamed.err().unwrap()] {
            let msg = format!("{err:#}");
            assert!(msg.contains(&status.to_string()), "{msg}");
            assert_eq!(
                msg.contains("Name the provider."),
                hinted,
                "{status} {key:?}: {msg}"
            );
        }
    }
}

// ── chat_stream() ─────────────────────────────────────────────────────────

#[tokio::test]
async fn chat_stream_consumes_sse_chunks_via_real_tcp() {
    // OpenAI streaming format: each SSE `data:` line is a JSON delta.
    // We send three deltas plus the standard `[DONE]` sentinel and assert
    // the SseCollector reassembles the full text.
    let server = FakeLlmServer::spawn().await;
    server
        .mount_chat_sse(&[
            r#"{"choices":[{"index":0,"delta":{"content":"hel"},"finish_reason":null}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"lo "},"finish_reason":null}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"world"},"finish_reason":"stop"}]}"#,
            "[DONE]",
        ])
        .await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("k".into()));
    let mut collector = provider
        .chat_stream(&[user_msg("hi")], &[], &settings())
        .await
        .expect("chat_stream must succeed");

    let mut text = String::new();
    while let Some(chunk) = collector.rx.recv().await {
        if let StreamChunk::TextDelta(s) = chunk {
            text.push_str(&s);
        }
    }

    assert_eq!(text, "hello world", "all SSE deltas must be reassembled");
}

// ── reasoning round trip ──────────────────────────────────────────────────

#[tokio::test]
async fn reasoning_streamed_as_reasoning_is_sent_back_as_reasoning() {
    // The shape `rec` returns for Flint: `reasoning` on every delta.
    let server = FakeLlmServer::spawn().await;
    server
        .mount_chat_sse(&[
            r#"{"choices":[{"index":0,"delta":{"reasoning":"let me "},"finish_reason":null}]}"#,
            r#"{"choices":[{"index":0,"delta":{"reasoning":"think"},"finish_reason":null}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]}"#,
            "[DONE]",
        ])
        .await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("k".into()));
    let mut collector = provider
        .chat_stream(&[user_msg("hi")], &[], &settings())
        .await
        .expect("chat_stream must succeed");
    let mut thinking = String::new();
    while let Some(chunk) = collector.rx.recv().await {
        if let StreamChunk::ThinkingDelta(s) = chunk {
            thinking.push_str(&s);
        }
    }
    assert_eq!(thinking, "let me think");

    // Next turn: the history carries that reasoning on the assistant message.
    let history = vec![
        user_msg("hi"),
        ChatMessage {
            reasoning: Some(thinking),
            thinking_blocks: None,
            ..ChatMessage::text("assistant", "done")
        },
        user_msg("and now?"),
    ];
    let _ = provider.chat_stream(&history, &[], &settings()).await;

    let reqs = server.received_requests().await;
    let second: Value = serde_json::from_slice(&reqs[1].body).unwrap();
    let assistant = &second["messages"][1];
    assert_eq!(assistant["reasoning"], "let me think");
    assert!(
        assistant.get("reasoning_content").is_none(),
        "the server's own key only, got {assistant}"
    );
}

#[tokio::test]
async fn non_streamed_reasoning_is_returned_and_replayed() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_chat_ok(json!({
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok", "reasoning": "because" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
        }))
        .await;

    let provider = OpenAiCompatProvider::new(&server.url(), Some("k".into()));
    let resp = provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .unwrap();
    assert_eq!(resp.reasoning.as_deref(), Some("because"));

    let history = vec![
        user_msg("hi"),
        ChatMessage {
            reasoning: resp.reasoning,
            thinking_blocks: None,
            ..ChatMessage::text("assistant", "ok")
        },
    ];
    provider.chat(&history, &[], &settings()).await.unwrap();
    let reqs = server.received_requests().await;
    let second: Value = serde_json::from_slice(&reqs[1].body).unwrap();
    assert_eq!(second["messages"][1]["reasoning"], "because");
}

/// A model list that doesn't come holds a thread's start for seconds, not
/// for as long as a reply may take.
#[tokio::test]
async fn a_model_list_that_never_comes_leaves_the_window_unknown() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_fn("GET", r"^(/v1)?/models$", |_| {
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"id": "m", "max_model_len": 40_000}]}))
                .set_delay(Duration::from_secs(120))
        })
        .await;
    let provider = OpenAiCompatProvider::new(&server.url(), None);
    let caps = tokio::time::timeout(Duration::from_secs(30), provider.model_capabilities("m"))
        .await
        .expect("the list has a time limit")
        .unwrap();
    assert_eq!(caps.context_window, None);
}

/// A model server on the home or company network, which the proxy can't reach
/// and has no business seeing.
#[tokio::test]
async fn a_host_in_no_proxy_is_reached_without_the_proxy() {
    use koda_config::runtime_env;
    let proxy = FakeLlmServer::spawn().await;
    proxy.mount_chat_ok(ok_chat_body()).await;
    runtime_env::set("HTTPS_PROXY", proxy.url());
    let ask = |no_proxy: &'static str| {
        runtime_env::set("NO_PROXY", no_proxy);
        // No such host: only a proxy answers for it.
        let provider = OpenAiCompatProvider::new("http://llm.invalid", None);
        async move { provider.chat(&[user_msg("hi")], &[], &settings()).await }
    };
    ask("other.invalid").await.unwrap();
    assert_eq!(proxy.received_requests().await.len(), 1);
    ask("other.invalid, llm.invalid").await.unwrap_err();
    assert_eq!(proxy.received_requests().await.len(), 1);
    runtime_env::remove("HTTPS_PROXY");
    runtime_env::remove("NO_PROXY");
}

/// An empty `NO_PROXY` is not set, so `no_proxy` still applies.
#[tokio::test]
async fn an_empty_no_proxy_does_not_hide_no_proxy() {
    use koda_config::runtime_env;
    let proxy = FakeLlmServer::spawn().await;
    proxy.mount_chat_ok(ok_chat_body()).await;
    runtime_env::set("HTTPS_PROXY", proxy.url());
    runtime_env::set("NO_PROXY", "");
    runtime_env::set("no_proxy", "llm.invalid");
    // No such host: only a proxy would answer for it, and the host is listed.
    let provider = OpenAiCompatProvider::new("http://llm.invalid", None);
    provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .unwrap_err();
    assert_eq!(proxy.received_requests().await.len(), 0);
    runtime_env::remove("HTTPS_PROXY");
    runtime_env::remove("NO_PROXY");
    runtime_env::remove("no_proxy");
}
