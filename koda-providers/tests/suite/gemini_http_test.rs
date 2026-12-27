//! HTTP-layer integration tests for [`GeminiProvider`] using
//! [`koda_test_utils::network::FakeLlmServer`].
//!
//! Companion to `openai_compat_http_test.rs` and `anthropic_http_test.rs`.
//! Gemini differs from both:
//!
//! * Non-streaming endpoint: `POST /v1beta/models/{model}:generateContent`.
//! * Streaming endpoint:     `POST /v1beta/models/{model}:streamGenerateContent?alt=sse`.
//! * Auth is the `x-goog-api-key` header, never the URL (until 0.5.1 it was a
//!   `?key=` query parameter, which leaked the key into logs and traces).
//! * SSE chunks have a different shape: `candidates[].content.parts[].text`.
//!
//! These tests pin all four behaviors against a real reqwest round-trip.
//!
//! ## Path-regex notes
//!
//! Gemini's two endpoints differ only by the `stream` prefix. Anchor the
//! non-streaming matcher with `:generateContent$` so it does **not** also
//! match `:streamGenerateContent` (the substring before `generateContent`
//! is `:` for non-stream vs `m` for stream — the leading `:` in the regex
//! disambiguates).

use koda_providers::gemini::GeminiProvider;
use koda_providers::{ChatMessage, LlmProvider, StreamChunk};
use koda_providers::{ModelSettings, ProviderType};
use koda_test_utils::network::FakeLlmServer;
use serde_json::{Value, json};

/// Minimal well-formed `:generateContent` non-streaming response.
fn ok_generate_body() -> Value {
    json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [{ "text": "ok" }]
            },
            "finishReason": "STOP"
        }],
        "usageMetadata": {
            "promptTokenCount": 1,
            "candidatesTokenCount": 1,
            "cachedContentTokenCount": 0,
            "thoughtsTokenCount": 0
        }
    })
}

fn settings() -> ModelSettings {
    ModelSettings::defaults_for("gemini-2.5-flash", &ProviderType::Gemini)
}

fn user_msg(text: &str) -> ChatMessage {
    ChatMessage::text("user", text)
}

// ── chat() ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn chat_sends_post_to_generate_content_endpoint() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_ok("POST", r".*:generateContent$", ok_generate_body())
        .await;

    let provider = GeminiProvider::new("gem-test".into(), Some(&server.url()));
    provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect("chat must succeed against 200 mock");

    let reqs = server.received_requests().await;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method.as_str(), "POST");
    assert!(
        reqs[0].url.path().ends_with(":generateContent"),
        "wrong path: {}",
        reqs[0].url.path()
    );
    assert!(
        reqs[0]
            .url
            .path()
            .contains("/v1beta/models/gemini-2.5-flash:"),
        "model must be embedded in the path, got: {}",
        reqs[0].url.path()
    );
}

#[tokio::test]
async fn chat_sends_api_key_in_header_not_query() {
    // The key travels in `x-goog-api-key`, Google's documented header, and
    // never in the URL. This is the test that matters most for an HTTP-layer
    // suite: a key in the query string ends up in logs and proxies.
    let server = FakeLlmServer::spawn().await;
    server
        .mount_ok("POST", r".*:generateContent$", ok_generate_body())
        .await;

    let provider = GeminiProvider::new("gem-secret-123".into(), Some(&server.url()));
    provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .unwrap();

    let reqs = server.received_requests().await;

    // Auth via header.
    assert_eq!(
        reqs[0]
            .headers
            .get("x-goog-api-key")
            .and_then(|v| v.to_str().ok()),
        Some("gem-secret-123"),
        "API key must travel in x-goog-api-key"
    );

    // Never in the URL, and no other auth header.
    let url = reqs[0].url.as_str();
    assert!(
        !url.contains("gem-secret-123"),
        "key leaked into the URL: {url}"
    );
    assert!(!url.contains("key="), "query key in the URL: {url}");
    assert!(reqs[0].headers.get("authorization").is_none());
    assert!(reqs[0].headers.get("x-api-key").is_none());
}

#[tokio::test]
async fn chat_returns_error_on_5xx_with_status_in_message() {
    let server = FakeLlmServer::spawn().await;
    server
        .mount_status(
            "POST",
            r".*:generateContent$",
            503,
            r#"{"error":{"code":503,"message":"service unavailable","status":"UNAVAILABLE"}}"#,
        )
        .await;

    let provider = GeminiProvider::new("k".into(), Some(&server.url()));
    let err = provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect_err("5xx must surface as Err");

    let msg = format!("{err:#}");
    assert!(msg.contains("503"), "error must mention status: {msg}");
    assert!(msg.contains("UNAVAILABLE"), "error must include body");
}

#[tokio::test]
async fn chat_returns_error_on_400_invalid_request() {
    // Regression guard: pins current 'no-retry-on-4xx' behavior.
    let server = FakeLlmServer::spawn().await;
    server
        .mount_status(
            "POST",
            r".*:generateContent$",
            400,
            r#"{"error":{"code":400,"message":"bad request"}}"#,
        )
        .await;

    let provider = GeminiProvider::new("k".into(), Some(&server.url()));
    let err = provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect_err("400 must surface as Err");

    let msg = format!("{err:#}");
    assert!(msg.contains("400"), "error must mention status: {msg}");
}

/// A text and two calls, the first of a tool that takes no arguments.
fn parts_with_a_call_without_args() -> Value {
    json!([
        { "text": "Looking." },
        { "functionCall": { "name": "TodoRead" } },
        { "functionCall": { "name": "Read", "args": { "path": "a.txt" } } }
    ])
}

#[tokio::test]
async fn chat_reads_a_function_call_without_args() {
    let server = FakeLlmServer::spawn().await;
    let mut body = ok_generate_body();
    body["candidates"][0]["content"]["parts"] = parts_with_a_call_without_args();
    server.mount_ok("POST", r".*:generateContent$", body).await;

    let provider = GeminiProvider::new("k".into(), Some(&server.url()));
    let reply = provider
        .chat(&[user_msg("hi")], &[], &settings())
        .await
        .expect("a call without args must parse");

    assert_eq!(reply.content.as_deref(), Some("Looking."));
    let calls: Vec<_> = reply
        .tool_calls
        .iter()
        .map(|c| (c.function_name.as_str(), c.arguments.as_str()))
        .collect();
    assert_eq!(calls, [("TodoRead", "{}"), ("Read", r#"{"path":"a.txt"}"#)]);
}

// ── chat_stream() ─────────────────────────────────────────────────────────

#[tokio::test]
async fn chat_stream_keeps_a_function_call_without_args_and_its_text() {
    let event = json!({
        "candidates": [{
            "content": { "role": "model", "parts": parts_with_a_call_without_args() },
            "finishReason": "STOP"
        }]
    })
    .to_string();
    let server = FakeLlmServer::spawn().await;
    server
        .mount_sse("POST", r".*:streamGenerateContent$", &[event.as_str()])
        .await;

    let provider = GeminiProvider::new("k".into(), Some(&server.url()));
    let mut collector = provider
        .chat_stream(&[user_msg("hi")], &[], &settings())
        .await
        .expect("chat_stream must succeed");

    let mut text = String::new();
    let mut calls = Vec::new();
    while let Some(chunk) = collector.rx.recv().await {
        match chunk {
            StreamChunk::TextDelta(s) => text.push_str(&s),
            StreamChunk::ToolCalls(tcs) => {
                calls.extend(tcs.into_iter().map(|c| (c.function_name, c.arguments)));
            }
            _ => {}
        }
    }

    assert_eq!(text, "Looking.");
    assert_eq!(
        calls,
        [
            ("TodoRead".to_string(), "{}".to_string()),
            ("Read".to_string(), r#"{"path":"a.txt"}"#.to_string()),
        ]
    );
}

#[tokio::test]
async fn chat_stream_consumes_gemini_sse_format_via_real_tcp() {
    // Gemini SSE chunks: each line is a full `GenerateResponse` JSON with
    // a `candidates[].content.parts[].text` field. Final chunk carries the
    // `finishReason` and `usageMetadata` totals.
    //
    // Note: Gemini does NOT send a `[DONE]` sentinel — the stream just
    // closes after the last chunk.
    let server = FakeLlmServer::spawn().await;
    server
        .mount_sse(
            "POST",
            r".*:streamGenerateContent$",
            &[
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"hel"}]}}]}"#,
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"lo "}]}}]}"#,
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"world"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":3,"cachedContentTokenCount":0,"thoughtsTokenCount":0}}"#,
            ],
        )
        .await;

    let provider = GeminiProvider::new("k".into(), Some(&server.url()));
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

#[tokio::test]
async fn chat_stream_sends_alt_sse_query_param() {
    // Regression guard: the streaming endpoint must include `alt=sse` so
    // Gemini returns SSE-framed chunks instead of newline-delimited JSON.
    // Drop this and the stream silently switches format.
    let server = FakeLlmServer::spawn().await;
    server
        .mount_sse(
            "POST",
            r".*:streamGenerateContent$",
            &[
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"x"}]},"finishReason":"STOP"}]}"#,
            ],
        )
        .await;

    let provider = GeminiProvider::new("k".into(), Some(&server.url()));
    let mut collector = provider
        .chat_stream(&[user_msg("hi")], &[], &settings())
        .await
        .unwrap();
    // Drain so the request completes.
    while collector.rx.recv().await.is_some() {}

    let reqs = server.received_requests().await;
    let query = reqs[0].url.query().unwrap_or("");
    assert!(
        query.contains("alt=sse"),
        "streaming request must include alt=sse, got: {query}"
    );
    assert!(
        !query.contains("key="),
        "streaming request must not put the API key in the query, got: {query}"
    );
    assert_eq!(
        reqs[0]
            .headers
            .get("x-goog-api-key")
            .and_then(|v| v.to_str().ok()),
        Some("k"),
        "streaming request must carry the key in x-goog-api-key"
    );
}

/// A reply that was cut off is a failed stream, which Koda tries again, and not
/// the whole answer: one whose connection closed before a `finishReason`, and one
/// with an error in it. A prompt that was blocked is answered.
#[tokio::test]
async fn a_stream_that_was_cut_off_has_failed() {
    let half = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"hel"}]}}]}"#;
    let error =
        r#"{"error":{"code":503,"message":"The model is overloaded.","status":"UNAVAILABLE"}}"#;
    let blocked = r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#;
    for (events, failure) in [
        (&[half][..], Some("ended before a finishReason")),
        (
            &[half, error],
            Some("UNAVAILABLE: The model is overloaded."),
        ),
        (&[blocked], None),
    ] {
        let server = FakeLlmServer::spawn().await;
        server
            .mount_sse("POST", r".*:streamGenerateContent$", events)
            .await;
        let provider = GeminiProvider::new("k".into(), Some(&server.url()));
        let mut collector = provider
            .chat_stream(&[user_msg("hi")], &[], &settings())
            .await
            .unwrap();
        let mut last = None;
        while let Some(chunk) = collector.rx.recv().await {
            last = Some(chunk);
        }
        match (failure, last) {
            (Some(why), Some(StreamChunk::NetworkError(said))) => {
                assert!(said.contains(why), "{said}");
            }
            (None, Some(StreamChunk::Done(usage))) => assert_eq!(usage.stop_reason, "safety"),
            (_, last) => panic!("{events:?} ended with {last:?}"),
        }
    }
}
