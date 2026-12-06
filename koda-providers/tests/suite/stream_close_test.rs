//! A streamed reply no one reads any more closes its connection, on every
//! provider, as Codex's SSE reader returns once its receiver is gone.
//!
//! Each provider's `chat_stream` reads the HTTP body in a task of its own.
//! Dropping what it returned (a compaction or a turn cancelled with Esc)
//! used to leave that task reading to the end of the reply: a local model
//! server went on generating up to the output cap, tens of thousands of
//! tokens and minutes on its one slot, while the next prompt waited.

use koda_providers::anthropic::AnthropicProvider;
use koda_providers::gemini::GeminiProvider;
use koda_providers::openai_compat::OpenAiCompatProvider;
use koda_providers::{ChatMessage, LlmProvider, ModelSettings, ProviderType};
use koda_test_utils::network::EndlessSseServer;
use std::time::Duration;

/// Each provider, the line its stream sends, and the provider at a URL.
type Case = (&'static str, &'static str, fn(&str) -> Box<dyn LlmProvider>);

const PROVIDERS: [Case; 3] = [
    (
        "openai-compat",
        r#"{"choices":[{"index":0,"delta":{"content":"token "}}]}"#,
        |url| Box::new(OpenAiCompatProvider::new(url, None)),
    ),
    (
        "anthropic",
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"token "}}"#,
        |url| Box::new(AnthropicProvider::new("sk-ant-test".into(), Some(url))),
    ),
    (
        "gemini",
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"token "}]}}]}"#,
        |url| Box::new(GeminiProvider::new("gem-test".into(), Some(url))),
    ),
];

/// Dropped while the model is still writing, or while the server is quiet
/// (still reading the prompt), the stream hangs up at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_stream_closes_its_connection() {
    for (name, line, provider) in PROVIDERS {
        for every in [Some(Duration::from_millis(5)), None] {
            let case = format!("{name}, a line every {every:?}");
            let server = EndlessSseServer::spawn(line, every).await;
            let provider = provider(&server.url());
            let settings = ModelSettings::defaults_for("test-model", &ProviderType::OpenAI);
            let collector = provider
                .chat_stream(&[ChatMessage::text("user", "hi")], &[], &settings)
                .await
                .unwrap_or_else(|e| panic!("{case}: {e:#}"));
            server.wait_for_reply().await;

            drop(collector);

            tokio::time::timeout(Duration::from_secs(30), server.wait_until_closed())
                .await
                .unwrap_or_else(|_| panic!("{case}: the connection is still open"));
        }
    }
}
