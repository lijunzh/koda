//! The summary request, as Codex sends it: the conversation's own request
//! with the summary instruction after it, at the session's effort.
//!
//! Sent that way it starts exactly as the conversation's requests do, so a
//! prompt cache (a local server's, or the provider's) reuses the
//! conversation instead of reading it again. Koda also sends the
//! conversation's tools, which Codex leaves out: the tools sit at the start
//! of a request, so leaving them out would lose the cache on any provider
//! (decided by Lijun, 2026-12-03). Without the request, as after a context
//! overflow, the older history goes as text.

use koda_core::compact::{self, ConversationRequest};
use koda_core::providers::{
    ChatMessage, LlmProvider, LlmResponse, ModelInfo, ModelSettings, TokenUsage, ToolDefinition,
};
use koda_state::session_store::{Role, SessionStore};
use koda_test_utils::Env;
use std::sync::Mutex;

/// What one summary call was sent.
struct Sent {
    messages: Vec<ChatMessage>,
    tools: Vec<String>,
    effort: Option<String>,
}

/// A provider that answers every call with a summary and keeps what it was
/// sent.
#[derive(Default)]
struct Recording {
    sent: Mutex<Vec<Sent>>,
}

#[async_trait::async_trait]
impl LlmProvider for Recording {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &ModelSettings,
    ) -> anyhow::Result<LlmResponse> {
        self.sent.lock().unwrap().push(Sent {
            messages: messages.to_vec(),
            tools: tools.iter().map(|t| t.name.clone()).collect(),
            effort: settings.reasoning_effort.clone(),
        });
        Ok(LlmResponse {
            content: Some("<summary>The user asked ten questions.</summary>".into()),
            tool_calls: vec![],
            reasoning: None,
            usage: TokenUsage::default(),
        })
    }

    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolDefinition],
        _settings: &ModelSettings,
    ) -> anyhow::Result<koda_core::providers::stream_collector::SseCollector> {
        anyhow::bail!("compaction doesn't stream")
    }

    async fn list_models(&self) -> anyhow::Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    fn provider_name(&self) -> &str {
        "recording"
    }
}

/// Twenty short messages, at `effort`.
async fn env_with_history(effort: &str) -> Env {
    let mut env = Env::builder().max_context_tokens(100_000).build().await;
    env.config.model_settings.reasoning_effort = Some(effort.into());
    for i in 0..10 {
        env.insert_message(&Role::User, &format!("question {i}"))
            .await;
        env.insert_message(&Role::Assistant, &format!("answer {i}"))
            .await;
    }
    env
}

fn tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: format!("The {name} tool."),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
    }
}

fn json(messages: &[ChatMessage]) -> String {
    serde_json::to_string(messages).unwrap()
}

#[tokio::test]
async fn the_summary_is_asked_after_the_conversations_own_request() {
    let env = env_with_history("xhigh").await;
    let history = env.db.load_context(&env.session_id).await.unwrap();
    let system = ChatMessage::text("system", "You are Koda.");
    let messages = koda_core::inference_helpers::request_messages(
        &system,
        &history,
        Some("Instructions live in AGENTS.md."),
        &env.config,
    );
    let tools = [tool("Read"), tool("Bash")];
    let provider = Recording::default();

    let result = compact::compact_session_with_provider(
        &env.db,
        &env.session_id,
        env.config.max_context_tokens,
        &env.config.model_settings,
        &provider,
        Some(ConversationRequest {
            messages: &messages,
            tool_defs: &tools,
        }),
    )
    .await
    .unwrap()
    .unwrap();

    assert!(!result.no_summary);
    let sent = provider.sent.lock().unwrap();
    let call = &sent[0];
    // The conversation's request, unchanged, then the instruction.
    assert_eq!(call.messages.len(), messages.len() + 1);
    assert_eq!(json(&call.messages[..messages.len()]), json(&messages));
    let last = call.messages.last().unwrap();
    assert_eq!(last.role, "user");
    assert!(
        last.content
            .as_deref()
            .unwrap()
            .contains("Do NOT call any tools"),
        "{last:?}"
    );
    // Its tools, and the session's effort.
    assert_eq!(call.tools, ["Read", "Bash"]);
    assert_eq!(call.effort.as_deref(), Some("xhigh"));
}

#[tokio::test]
async fn without_the_request_the_older_history_goes_as_text() {
    let env = env_with_history("xhigh").await;
    let provider = Recording::default();

    compact::compact_session_with_provider(
        &env.db,
        &env.session_id,
        env.config.max_context_tokens,
        &env.config.model_settings,
        &provider,
        None,
    )
    .await
    .unwrap()
    .unwrap();

    let sent = provider.sent.lock().unwrap();
    let call = &sent[0];
    assert_eq!(call.messages.len(), 1);
    let text = call.messages[0].content.as_deref().unwrap();
    assert!(
        text.contains("question 0") && text.contains("\n---\n"),
        "{text}"
    );
    assert!(call.tools.is_empty());
    assert_eq!(
        call.effort.as_deref(),
        Some("xhigh"),
        "the session's effort, no longer low"
    );
}

/// A request that leaves too little of the window for the reply falls back
/// to the text, which fits.
#[tokio::test]
async fn a_request_with_no_room_left_falls_back_to_text() {
    let env = env_with_history("high").await;
    let history = env.db.load_context(&env.session_id).await.unwrap();
    let system = ChatMessage::text("system", &"You are Koda. ".repeat(4_000));
    let messages =
        koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
    let provider = Recording::default();

    compact::compact_session_with_provider(
        &env.db,
        &env.session_id,
        12_000,
        &env.config.model_settings,
        &provider,
        Some(ConversationRequest {
            messages: &messages,
            tool_defs: &[tool("Read")],
        }),
    )
    .await
    .unwrap()
    .unwrap();

    let sent = provider.sent.lock().unwrap();
    assert_eq!(sent[0].messages.len(), 1, "the text, in one message");
    assert!(sent[0].tools.is_empty());
}
