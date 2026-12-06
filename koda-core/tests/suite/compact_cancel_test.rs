//! Esc during a compaction stops it at once, as Codex's compaction samples
//! on the turn's cancellation: the turn ends, the summary request's
//! connection closes, and the history is as it was.
//!
//! The pre-flight and overflow compactions ran outside the turn's cancel, so
//! the turn ended only when its task was dropped after the stop's grace
//! period, and the model server, never told, went on generating the summary
//! up to its cap while the next prompt waited.

use koda_core::engine::event::{CompactionStatus, CompactionTrigger};
use koda_core::providers::openai_compat::OpenAiCompatProvider;
use koda_core::providers::stream_collector::SseCollector;
use koda_core::providers::{
    ChatMessage, LlmProvider, LlmResponse, ModelInfo, ModelSettings, ToolDefinition,
};
use koda_state::session_store::{Role, SessionStore};
use koda_test_utils::network::EndlessSseServer;
use koda_test_utils::{EngineEvent, Env};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// The model server's reply: a summary that never ends.
const LINE: &str = r#"{"choices":[{"index":0,"delta":{"content":"The user asked "}}]}"#;

/// Refuses the turn's own request as too long, then summarizes through the
/// server, as after a context overflow.
struct RefusesTheTurn(OpenAiCompatProvider);

#[async_trait::async_trait]
impl LlmProvider for RefusesTheTurn {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &ModelSettings,
    ) -> anyhow::Result<LlmResponse> {
        self.0.chat(messages, tools, settings).await
    }

    async fn chat_stream(
        &self,
        _: &[ChatMessage],
        _: &[ToolDefinition],
        _: &ModelSettings,
    ) -> anyhow::Result<SseCollector> {
        Err(koda_core::providers::error::ProviderError::from_response(
            "LLM",
            400,
            "400 Bad Request",
            &reqwest::header::HeaderMap::new(),
            r#"{"error":{"message":"prompt is too long"}}"#,
        )
        .into())
    }

    async fn list_models(&self) -> anyhow::Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    fn provider_name(&self) -> &str {
        "openai-compat"
    }
}

/// `messages` of `chars` characters each, user and assistant in turn, then
/// the prompt.
async fn env_with_history(window: usize, messages: usize, chars: usize) -> Env {
    let env = Env::builder().max_context_tokens(window).build().await;
    let padding = "x".repeat(chars);
    for i in 0..messages {
        let role = if i % 2 == 0 {
            Role::User
        } else {
            Role::Assistant
        };
        env.insert_message(&role, &format!("message {i}: {padding}"))
            .await;
    }
    env.insert_user_message("now answer the real question")
        .await;
    env
}

async fn stored(env: &Env) -> Vec<(Option<String>, Option<String>)> {
    env.db
        .load_context(&env.session_id)
        .await
        .unwrap()
        .into_iter()
        .map(|m| (m.content, m.tool_calls))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn esc_during_a_compaction_stops_it_and_keeps_the_history() {
    // (case, window, messages, chars, overflow, streamed summary request)
    // The system prompt and tools come to about 9K tokens, and each message
    // to its characters over 3.5.
    let cases = [
        // Past 85% with room for the conversation's request: it streams.
        ("pre-flight, conversation", 200_000, 21, 28_000, false, true),
        // Past 85% with too little room left: the older history goes as text.
        ("pre-flight, text", 40_000, 40, 2_200, false, false),
        // Under 85%, refused as too long: the text, after the overflow.
        ("overflow, text", 200_000, 10, 2_200, true, false),
    ];
    for (case, window, messages, chars, overflow, streamed) in cases {
        let env = env_with_history(window, messages, chars).await;
        let before = stored(&env).await;
        let server = EndlessSseServer::spawn(LINE, Some(Duration::from_millis(5))).await;
        let model = OpenAiCompatProvider::new(&server.url(), None);
        let provider: Box<dyn LlmProvider> = if overflow {
            Box::new(RefusesTheTurn(model))
        } else {
            Box::new(model)
        };
        let cancel = CancellationToken::new();

        let (result, events) = tokio::time::timeout(Duration::from_secs(30), async {
            let turn = env.run_inference_cancellable(provider.as_ref(), cancel.clone());
            let stop = async {
                server.wait_for_reply().await;
                cancel.cancel();
            };
            tokio::join!(turn, stop).0
        })
        .await
        .unwrap_or_else(|_| panic!("{case}: the turn went on after Esc"));

        assert!(result.is_ok(), "{case}: {result:?}");
        let trigger = if overflow {
            CompactionTrigger::Overflow
        } else {
            CompactionTrigger::Threshold
        };
        assert!(
            events.iter().any(|e| matches!(
                e,
                EngineEvent::Compaction {
                    trigger: t,
                    status: CompactionStatus::Started { .. },
                    ..
                } if *t == trigger
            )),
            "{case}: no {trigger:?} compaction started: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, EngineEvent::Warn { message } if message == "Interrupted")),
            "{case}: {events:?}"
        );
        let bodies = server.bodies();
        assert_eq!(bodies.len(), 1, "{case}: only the summary request");
        assert_eq!(
            bodies[0].contains(r#""stream":true"#),
            streamed,
            "{case}: {:?}",
            events.first()
        );
        tokio::time::timeout(Duration::from_secs(30), server.wait_until_closed())
            .await
            .unwrap_or_else(|_| panic!("{case}: the summary request is still open"));
        assert_eq!(stored(&env).await, before, "{case}: the history changed");
    }
}
