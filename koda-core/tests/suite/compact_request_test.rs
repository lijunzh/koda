//! The summary request, as Codex sends it: the conversation's own request
//! with the summary instruction after it, at the thread's effort.
//!
//! Sent that way it starts exactly as the conversation's requests do, so a
//! prompt cache (a local server's, or the provider's) reuses the
//! conversation instead of reading it again. Koda also sends the
//! conversation's tools, which Codex leaves out: the tools sit at the start
//! of a request, so leaving them out would lose the cache on any
//! provider. Without the request, as after a context
//! overflow, the older history goes as text.

use koda_core::compact::{self, ConversationRequest};
use koda_core::providers::{
    ChatMessage, LlmProvider, LlmResponse, ModelInfo, ModelSettings, TokenUsage, ToolDefinition,
};
use koda_state::thread_store::{Role, ThreadStore};
use koda_test_utils::Env;
use std::sync::Mutex;

/// What one summary call was sent.
struct Sent {
    messages: Vec<ChatMessage>,
    tools: Vec<String>,
    effort: Option<String>,
    /// Tool calls were barred (`tool_choice: none`).
    no_tool_calls: bool,
    /// Sent through `chat_stream`, the main loop's call, not `chat`.
    streamed: bool,
}

/// A provider that answers every call, streamed or not, with a summary and
/// keeps what it was sent.
#[derive(Default)]
struct Recording {
    sent: Mutex<Vec<Sent>>,
    /// The streamed call is refused as too long, as a server refuses a
    /// request past its window.
    overflows: bool,
    /// The streamed reply stops at its cap before the summary, as a
    /// reasoning model's does when it thinks past the room it was given.
    cut_off: bool,
    /// The streamed reply calls a tool instead of summarizing, as Qwen
    /// through LM Studio has, after a line of preamble.
    calls_a_tool: bool,
    /// Barring tool calls would lose the provider's cache, as on Anthropic.
    tool_choice_loses_cache: bool,
}

impl Recording {
    fn record(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &ModelSettings,
        streamed: bool,
    ) {
        self.sent.lock().unwrap().push(Sent {
            messages: messages.to_vec(),
            tools: tools.iter().map(|t| t.name.clone()).collect(),
            effort: settings.reasoning_effort.clone(),
            no_tool_calls: settings.no_tool_calls,
            streamed,
        });
    }
}

const SUMMARY: &str = "<summary>The user asked ten questions.</summary>";

#[async_trait::async_trait]
impl LlmProvider for Recording {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &ModelSettings,
    ) -> anyhow::Result<LlmResponse> {
        self.record(messages, tools, settings, false);
        Ok(LlmResponse {
            content: Some(SUMMARY.into()),
            tool_calls: vec![],
            reasoning: None,
            usage: TokenUsage::default(),
        })
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &ModelSettings,
    ) -> anyhow::Result<koda_core::providers::stream_collector::SseCollector> {
        use koda_core::providers::StreamChunk;
        self.record(messages, tools, settings, true);
        if self.overflows {
            return Err(koda_core::providers::error::ProviderError::from_response(
                "recording",
                400,
                "400 Bad Request",
                &reqwest::header::HeaderMap::new(),
                r#"{"error":{"message":"prompt is too long: 120000 tokens > 100000 maximum"}}"#,
            )
            .into());
        }
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        if self.calls_a_tool {
            tx.send(StreamChunk::TextDelta(
                "<analysis>Let me read the file before I summarize.".into(),
            ))
            .await?;
            tx.send(StreamChunk::ToolCalls(vec![
                koda_core::providers::ToolCall {
                    id: "call_1".into(),
                    function_name: "Read".into(),
                    arguments: r#"{"path":"src/main.rs"}"#.into(),
                    thought_signature: None,
                },
            ]))
            .await?;
            tx.send(StreamChunk::Done(TokenUsage {
                stop_reason: "tool_use".into(),
                ..TokenUsage::default()
            }))
            .await?;
        } else if self.cut_off {
            tx.send(StreamChunk::TextDelta("<analysis>The user asked".into()))
                .await?;
            tx.send(StreamChunk::Done(TokenUsage {
                stop_reason: "max_tokens".into(),
                ..TokenUsage::default()
            }))
            .await?;
        } else {
            tx.send(StreamChunk::TextDelta(SUMMARY.into())).await?;
            tx.send(StreamChunk::Done(TokenUsage::default())).await?;
        }
        Ok(koda_core::providers::stream_collector::SseCollector {
            rx,
            handle: tokio::spawn(async {}),
        })
    }

    async fn list_models(&self) -> anyhow::Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    async fn no_tool_calls_keeps_cache(&self) -> bool {
        !self.tool_choice_loses_cache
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_is_asked_after_the_conversations_own_request() {
    let env = env_with_history("xhigh").await;
    let history = env.db.load_context(&env.thread_id).await.unwrap();
    let system = ChatMessage::text("system", "You are Koda.");
    let messages = koda_core::inference_helpers::request_messages(
        &system,
        &history,
        Some("Instructions live in AGENTS.md."),
        &env.config,
    );
    let tools = [tool("Read"), tool("Bash")];
    let provider = Recording::default();

    let result = compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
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
    // Its tools, the thread's effort, and the main loop's call, which
    // builds the request as the loop's own are built.
    assert_eq!(call.tools, ["Read", "Bash"]);
    assert_eq!(call.effort.as_deref(), Some("xhigh"));
    assert!(call.streamed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_request_the_older_history_goes_as_text() {
    let env = env_with_history("xhigh").await;
    let provider = Recording::default();

    compact::compact_thread_with_provider(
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

    let sent = provider.sent.lock().unwrap();
    let call = &sent[0];
    assert_eq!(call.messages.len(), 1);
    let text = call.messages[0].content.as_deref().unwrap();
    assert!(
        text.contains("question 0") && text.contains("\n---\n"),
        "{text}"
    );
    assert!(call.tools.is_empty());
    assert!(!call.streamed);
    assert_eq!(
        call.effort.as_deref(),
        Some("xhigh"),
        "the thread's effort, no longer low"
    );
}

/// The oldest messages that don't fit in the request for the summary are
/// counted, so that the user hears what it doesn't cover.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_the_summary_does_not_cover_are_counted() {
    let env = Env::builder().max_context_tokens(100_000).build().await;
    for i in 0..10 {
        let question = format!("question {i} {}", "x".repeat(4_000));
        env.insert_message(&Role::User, &question).await;
        env.insert_message(&Role::Assistant, &format!("answer {i}"))
            .await;
    }
    let provider = Recording::default();
    let compacted = compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
        9_000,
        &env.config.model_settings,
        &provider,
        None,
    )
    .await
    .unwrap()
    .unwrap();

    let sent = provider.sent.lock().unwrap();
    let text = sent[0].messages[0].content.as_deref().unwrap();
    let covered = (0..10)
        .flat_map(|i| [format!("question {i} "), format!("answer {i}")])
        .take(compacted.deleted)
        .filter(|message| text.contains(message.as_str()))
        .count();
    assert!(compacted.uncovered > 0, "nothing was left out");
    assert_eq!(compacted.uncovered, compacted.deleted - covered);
}

/// A request that leaves too little of the window for the reply falls back
/// to the text, which fits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_with_no_room_left_falls_back_to_text() {
    let env = env_with_history("high").await;
    let history = env.db.load_context(&env.thread_id).await.unwrap();
    let system = ChatMessage::text("system", &"You are Koda. ".repeat(4_000));
    let messages =
        koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
    let provider = Recording::default();

    compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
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

/// A summary cut off in a crowded window, with no room left to ask again
/// there, is asked for as text, which keeps a quarter of the window for the
/// reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_cut_off_with_no_room_left_goes_as_text() {
    let env = env_with_history("high").await;
    let history = env.db.load_context(&env.thread_id).await.unwrap();
    // About 32,000 tokens of a 44,000 window: some 12,000 left, enough to
    // try the conversation, under the 11,000 cap's double for a retry.
    let system = ChatMessage::text("system", &"You are Koda. ".repeat(8_000));
    let messages =
        koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
    let provider = Recording {
        cut_off: true,
        ..Default::default()
    };

    let result = compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
        44_000,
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

    assert!(!result.no_summary);
    let sent = provider.sent.lock().unwrap();
    assert_eq!(sent.len(), 2, "the conversation, then the text");
    assert!(sent[0].streamed);
    assert!(!sent[1].streamed);
    assert_eq!(sent[1].messages.len(), 1, "the text, in one message");
}

/// A conversation the server refuses as too long, which the estimate let
/// through, is summarized as text instead of failing the compaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_the_server_finds_too_long_goes_as_text() {
    let env = env_with_history("high").await;
    let history = env.db.load_context(&env.thread_id).await.unwrap();
    let system = ChatMessage::text("system", "You are Koda.");
    let messages =
        koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
    let provider = Recording {
        overflows: true,
        ..Default::default()
    };

    let result = compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
        env.config.max_context_tokens,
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

    assert!(!result.no_summary);
    let sent = provider.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(sent[0].streamed, "the conversation first");
    assert!(!sent[1].streamed);
    assert_eq!(sent[1].messages.len(), 1, "then the text, in one message");
    assert!(sent[1].tools.is_empty());
}

/// The conversation's summary request says which messages stay word for
/// word, so the summary needn't repeat them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_instruction_says_which_messages_stay() {
    let env = env_with_history("high").await;
    let history = env.db.load_context(&env.thread_id).await.unwrap();
    let system = ChatMessage::text("system", "You are Koda.");
    let messages =
        koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
    let provider = Recording::default();

    compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
        env.config.max_context_tokens,
        &env.config.model_settings,
        &provider,
        Some(ConversationRequest {
            messages: &messages,
            tool_defs: &[],
        }),
    )
    .await
    .unwrap()
    .unwrap();

    let sent = provider.sent.lock().unwrap();
    let instruction = sent[0].messages.last().unwrap();
    let text = serde_json::to_string(instruction).unwrap();
    assert!(
        text.contains("messages of the conversation, from the one that begins"),
        "{text}"
    );
}

/// A conversation that leaves the reply less than 8K tokens goes as text at
/// once: on a local model the summary takes 2.5-4.6K tokens, and an attempt
/// with less room was cut off every time, 40-70 s wasted before the text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_leaving_under_8k_goes_as_text_at_once() {
    let env = env_with_history("high").await;
    let history = env.db.load_context(&env.thread_id).await.unwrap();
    // About 32,000 tokens of a 38,000 window: some 6,000 left.
    let system = ChatMessage::text("system", &"You are Koda. ".repeat(8_000));
    let messages =
        koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
    let provider = Recording::default();

    compact::compact_thread_with_provider(
        &env.db,
        &env.thread_id,
        38_000,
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
    assert_eq!(sent.len(), 1, "no conversation attempt first");
    assert!(!sent[0].streamed);
    assert_eq!(sent[0].messages.len(), 1, "the text, in one message");
}

/// A summary request answered with a tool call has no summary: the text is
/// asked for next, not the "(no summary available)" marker that archived
/// the older history. The conversation's request keeps its tools but bars
/// calling them, except where barring them loses the provider's cache (as
/// on Anthropic), where the instruction alone asks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_in_place_of_the_summary_is_asked_again_as_text() {
    for tool_choice_loses_cache in [false, true] {
        let env = env_with_history("high").await;
        let history = env.db.load_context(&env.thread_id).await.unwrap();
        let system = ChatMessage::text("system", "You are Koda.");
        let messages =
            koda_core::inference_helpers::request_messages(&system, &history, None, &env.config);
        let provider = Recording {
            calls_a_tool: true,
            tool_choice_loses_cache,
            ..Default::default()
        };

        let result = compact::compact_thread_with_provider(
            &env.db,
            &env.thread_id,
            env.config.max_context_tokens,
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

        let case = format!("tool_choice_loses_cache: {tool_choice_loses_cache}");
        assert!(!result.no_summary, "{case}: the marker was stored");
        let stored: String = env
            .db
            .load_context(&env.thread_id)
            .await
            .unwrap()
            .iter()
            .filter_map(|m| m.content.clone())
            .collect();
        assert!(stored.contains("ten questions"), "{case}: {stored}");
        assert!(!stored.contains("Let me read the file"), "{case}: {stored}");
        let sent = provider.sent.lock().unwrap();
        assert_eq!(sent.len(), 2, "{case}: the conversation, then the text");
        assert!(sent[0].streamed, "{case}");
        assert_eq!(sent[0].tools, ["Read"], "{case}: the tools stay");
        assert_eq!(
            sent[0].no_tool_calls, !tool_choice_loses_cache,
            "{case}: calling them is barred where the cache survives it"
        );
        assert!(!sent[1].streamed, "{case}");
        assert_eq!(
            sent[1].messages.len(),
            1,
            "{case}: the text, in one message"
        );
        assert!(sent[1].tools.is_empty(), "{case}");
    }
}
