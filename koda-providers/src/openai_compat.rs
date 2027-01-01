//! OpenAI-compatible LLM provider.
//!
//! Works with OpenAI, LM Studio, Groq, and any API that speaks
//! the OpenAI chat completions format.

use super::{
    ChatMessage, LlmProvider, LlmResponse, ModelInfo, StreamChunk, TokenUsage, ToolCall,
    ToolDefinition,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// What llama.cpp, and so LM Studio, sends inside a 200 stream when its
/// context cache has no room left for a request it is working on.
const CACHE_FULL: &str = "context size has been exceeded";

/// Servers that ran out of context cache with several requests in flight,
/// by base URL. Their requests from this process go one at a time.
///
/// llama.cpp loaded with `--parallel N` and a unified cache, LM Studio's
/// default, gives every slot the whole window, but the slots share one cache
/// of that size. Each request fits, but several at once may not. Then every
/// request still being worked on fails with "Context size has been exceeded."
/// A lone request can't cause it. One that outgrows the window stops with
/// `finish_reason: "length"`, and a prompt that is too big is refused before
/// the stream starts.
///
/// So it means the server is busy, not that the request is too big.
/// Compacting would throw history away for nothing. Retrying every failed
/// request together fails them all again, because they still don't fit
/// together. Koda's own parallel sub-agents hit this against LM Studio on
/// 2026-05-03: three requests of 73K, 49K and 51K tokens failed at once
/// in a 131K cache.
static CACHE_FULL_SERVERS: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
    LazyLock::new(Default::default);

/// The one-at-a-time gate for `base_url`, once it has reported a full cache.
fn cache_full_gate(base_url: &str) -> Option<Arc<Semaphore>> {
    let servers = CACHE_FULL_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    servers.get(base_url).cloned()
}

/// From now on, send `base_url` one request at a time.
fn mark_cache_full(base_url: &str) {
    let mut servers = CACHE_FULL_SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    servers.entry(base_url.to_string()).or_insert_with(|| {
        tracing::warn!(
            server = base_url,
            "the server's context cache is full with several requests at once; \
             sending it one request at a time from now on"
        );
        Arc::new(Semaphore::new(1))
    });
}

/// Wait for `base_url`'s gate, if it has one. The permit is held until the
/// reply ends.
async fn wait_for_turn(base_url: &str) -> Result<Option<OwnedSemaphorePermit>> {
    match cache_full_gate(base_url) {
        Some(gate) => Ok(Some(
            gate.acquire_owned()
                .await
                .context("the server's request gate closed")?,
        )),
        None => Ok(None),
    }
}

/// Client for OpenAI-compatible APIs.
pub struct OpenAiCompatProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    /// Set once the server has sent its reasoning under the plain `reasoning`
    /// key (see [`ReasoningField`]).
    reasoning_plain: Arc<AtomicBool>,
    /// The reply cap sent when the settings have none
    /// ([`LOCAL_REPLY_TOKEN_CAP`] for a local server).
    default_max_tokens: Option<u32>,
    /// OpenAI's own API, where the cap goes by another name.
    is_openai: bool,
    /// What to say when the server wants a key and none was sent.
    missing_key_hint: Option<&'static str>,
}

/// How long a server gets to list its models where that only tells what kind
/// it is: when a thread opens, for a context window most servers don't give
/// there, and before a summary request ([`LlmProvider::no_tool_calls_keeps_cache`]).
const MODEL_LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The reply cap for a local server, which reports none: Claude Code's and
/// qwen-code's default for a model they don't know. Without one, a reply
/// that never ends runs until the user stops it. No reply in a passing Koda
/// eval run has gone past 20K tokens; the longest were a failed run's
/// runaway reasoning, at 38K, 78K and 90K.
pub const LOCAL_REPLY_TOKEN_CAP: u32 = 32_768;

/// The smallest context window Koda is said to work with. Less is a guess
/// for a server that reports none (4,096 for an unknown Llama), which must
/// not cut the replies.
pub const SMALLEST_WINDOW: usize = 16_384;

/// The JSON key an OpenAI-compatible server uses for a model's reasoning.
///
/// Servers disagree: llama-server, LM Studio and DeepSeek use
/// `reasoning_content`; vllm-mlx and Recursive's `rec` use `reasoning`. We read
/// both. When replaying history we send the reasoning back under exactly one
/// name: the one this server used to send it to us, `reasoning_content` until
/// we've seen otherwise.
///
/// One name, not both: a strict server may reject an unknown message field
/// (OpenAI itself does), and it's the server's own key that its chat template
/// reads. Codex has no equivalent choice to copy: its Responses API replays
/// `ResponseItem::Reasoning` items verbatim, and it no longer speaks chat
/// completions. The reasoning is only ever attached to an assistant message
/// that has some, so servers that never return it never see the field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ReasoningField {
    #[default]
    ReasoningContent,
    Reasoning,
}

/// The non-empty reasoning in a delta or message, and the key it arrived under.
/// `reasoning_content` wins if a server sends both.
fn pick_reasoning<'a>(
    reasoning_content: &'a Option<String>,
    reasoning: &'a Option<String>,
) -> Option<(&'a str, ReasoningField)> {
    let non_empty = |o: &'a Option<String>| o.as_deref().filter(|t| !t.is_empty());
    non_empty(reasoning_content)
        .map(|t| (t, ReasoningField::ReasoningContent))
        .or_else(|| non_empty(reasoning).map(|t| (t, ReasoningField::Reasoning)))
}

impl std::fmt::Debug for OpenAiCompatProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatProvider")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_deref().map(|_| "[REDACTED]"))
            .finish_non_exhaustive()
    }
}

/// Returns true for OpenAI and Azure OpenAI endpoints, which require
/// `max_completion_tokens` instead of the deprecated `max_tokens`.
fn is_openai_endpoint(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    host == "api.openai.com"
        || host.ends_with(".api.openai.com")
        || host.ends_with(".openai.azure.com")
}

impl OpenAiCompatProvider {
    /// Create a new OpenAI-compatible provider with the given base URL and optional API key.
    pub fn new(base_url: &str, api_key: Option<String>) -> Self {
        Self::with_http_client(base_url, api_key, super::build_http_client(Some(base_url)))
    }

    /// [`Self::new`] with the HTTP client to use, such as a local server's
    /// ([`super::build_local_http_client`]).
    pub fn with_http_client(
        base_url: &str,
        api_key: Option<String>,
        client: reqwest::Client,
    ) -> Self {
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            reasoning_plain: Arc::new(AtomicBool::new(false)),
            default_max_tokens: None,
            is_openai: is_openai_endpoint(base_url),
            missing_key_hint: None,
        }
    }

    /// Say `hint` when the server wants a key and none was sent.
    pub fn with_missing_key_hint(mut self, hint: &'static str) -> Self {
        self.missing_key_hint = Some(hint);
        self
    }

    /// `err`, a failed request, with the hint where it applies.
    fn explained(&self, mut err: anyhow::Error) -> anyhow::Error {
        if self.api_key.is_none()
            && let Some(hint) = self.missing_key_hint
            && let Some(refused) = err.downcast_mut::<super::error::ProviderError>()
        {
            refused.hint_if_unauthorized(hint);
        }
        err
    }

    /// Send `cap` as the reply cap when the settings have none.
    pub fn with_default_max_tokens(mut self, cap: u32) -> Self {
        self.default_max_tokens = Some(cap);
        self
    }

    /// The reply cap to send: the one in the settings, else the provider's
    /// default, no larger than the model's window. vLLM refuses a request
    /// that asks for more.
    fn reply_cap(&self, settings: &crate::ModelSettings) -> Option<u32> {
        settings.max_tokens.or_else(|| {
            let window = settings.max_context_tokens.max(SMALLEST_WINDOW);
            let window = u32::try_from(window).unwrap_or(u32::MAX);
            self.default_max_tokens.map(|cap| cap.min(window))
        })
    }

    /// `request` with its reply cap. OpenAI's reasoning models refuse
    /// `max_tokens`, which its API has deprecated; other servers may know
    /// nothing else.
    fn capped(&self, mut request: ChatRequest, settings: &crate::ModelSettings) -> ChatRequest {
        let cap = self.reply_cap(settings);
        (request.max_tokens, request.max_completion_tokens) = if self.is_openai {
            (None, cap)
        } else {
            (cap, None)
        };
        request
    }

    fn reasoning_field(&self) -> ReasoningField {
        if self.reasoning_plain.load(Ordering::Relaxed) {
            ReasoningField::Reasoning
        } else {
            ReasoningField::ReasoningContent
        }
    }
}

// ── Request types ────────────────────────────────────────────

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ApiMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ApiTool>,
    /// `"none"` when the reply may not call a tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    /// `json_schema` when the reply must match a schema.
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct ApiMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ApiToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    /// The previous turn's reasoning, under the server's own key. At most one
    /// of these two is set (see [`ReasoningField`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<String>,
}

#[derive(Serialize)]
struct ApiTool {
    r#type: String,
    function: ApiFunction,
}

#[derive(Serialize)]
struct ApiFunction {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

#[derive(Serialize, Deserialize, Clone)]
struct ApiToolCall {
    id: String,
    r#type: String,
    function: ApiToolCallFunction,
}

#[derive(Serialize, Deserialize, Clone)]
struct ApiToolCallFunction {
    name: String,
    arguments: String,
}

// ── Response types ───────────────────────────────────────────

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
    usage: Option<UsageResponse>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    tool_calls: Option<Vec<ApiToolCall>>,
}

#[derive(Deserialize)]
struct UsageResponse {
    prompt_tokens: Option<i64>,
    completion_tokens: Option<i64>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
}

/// `cached_tokens` is the part of `prompt_tokens` the server served from its
/// prompt cache: OpenAI's field, which llama-server sends too.
#[derive(Deserialize, Default)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<i64>,
}

#[derive(Deserialize, Default)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<i64>,
}

// ── SSE Streaming response types ─────────────────────────────

#[derive(Deserialize)]
struct StreamChatResponse {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    usage: Option<UsageResponse>,
    /// A failure reported after the 200, as an object or, on some servers, a
    /// plain string.
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct StreamChoice {
    delta: StreamDelta,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct StreamDelta {
    content: Option<String>,
    /// Reasoning under the `reasoning_content` key (llama-server, LM Studio, DeepSeek).
    #[serde(default)]
    reasoning_content: Option<String>,
    /// Reasoning under the `reasoning` key (vllm-mlx, rec).
    #[serde(default)]
    reasoning: Option<String>,
    tool_calls: Option<Vec<StreamToolCall>>,
}

#[derive(Deserialize)]
struct StreamToolCall {
    index: Option<usize>,
    id: Option<String>,
    function: Option<StreamToolCallFunction>,
}

#[derive(Deserialize)]
struct StreamToolCallFunction {
    name: Option<String>,
    arguments: Option<String>,
}

// ── ChunkParser implementation ──────────────────────────────────

use super::stream_collector::ChunkParser;

/// OpenAI-compatible SSE chunk parser.
///
/// Handles the OpenAI streaming format with `choices[].delta` incremental fields,
/// reasoning content (`reasoning_content` or `reasoning`), and `<think>` tag filtering for models
/// that wrap reasoning in XML tags (off once the server sends reasoning in its own field).
pub(crate) struct OpenAiChunkParser {
    tool_calls: Vec<(String, String, String)>, // (id, name, args)
    usage: TokenUsage,
    think_filter: super::stream_tag_filter::StreamTagFilter,
    /// Told when the server reasons under the plain `reasoning` key.
    reasoning_plain: Option<Arc<AtomicBool>>,
    /// A `finish_reason` or `[DONE]` arrived. Without either the stream was cut.
    finished: bool,
    /// The server's base URL, to mark if it reports a full cache.
    server: Option<String>,
    /// This request's place in the server's gate, given back when the
    /// stream's reader drops the parser.
    _turn: Option<OwnedSemaphorePermit>,
}

impl OpenAiChunkParser {
    pub fn new() -> Self {
        Self {
            tool_calls: Vec::new(),
            usage: TokenUsage::default(),
            think_filter: super::stream_tag_filter::StreamTagFilter::new(),
            reasoning_plain: None,
            finished: false,
            server: None,
            _turn: None,
        }
    }

    /// Record the reasoning key the server uses in `flag`, for replaying history.
    fn noting_reasoning_field(mut self, flag: Arc<AtomicBool>) -> Self {
        self.reasoning_plain = Some(flag);
        self
    }

    /// Hold `turn` for as long as the stream lasts, and mark `base_url` if
    /// it reports a full cache.
    fn for_server(mut self, base_url: &str, turn: Option<OwnedSemaphorePermit>) -> Self {
        self.server = Some(base_url.to_string());
        self._turn = turn;
        self
    }
}

/// The words for a failure a server reported inside the stream.
fn stream_error_message(error: &serde_json::Value) -> String {
    let message = error["message"]
        .as_str()
        .or(error.as_str())
        .unwrap_or("unknown");
    if message.to_lowercase().contains(CACHE_FULL) {
        return format!(
            "OpenAI-compatible stream error: {message} The server's shared context \
             cache is full: it has more requests at once than fit."
        );
    }
    format!("OpenAI-compatible stream error: {message}")
}

impl ChunkParser for OpenAiChunkParser {
    fn process_line(&mut self, data: &str) -> Vec<StreamChunk> {
        let chunk = match serde_json::from_str::<StreamChatResponse>(data) {
            Ok(c) => c,
            Err(e) => {
                #[expect(
                    clippy::string_slice,
                    reason = "`floor_char_boundary` returns a char boundary"
                )]
                let truncated = &data[..data.floor_char_boundary(200)];
                tracing::debug!("OpenAI-compat: failed to parse SSE chunk: {e} — raw: {truncated}");
                return vec![];
            }
        };

        if let Some(error) = &chunk.error {
            let message = stream_error_message(error);
            if message.to_lowercase().contains(CACHE_FULL)
                && let Some(server) = &self.server
            {
                mark_cache_full(server);
            }
            return vec![StreamChunk::NetworkError(message)];
        }

        let mut chunks = Vec::new();

        // Capture usage if present. With `include_usage` it arrives after the
        // finish chunk, so the stop reason must survive it.
        if let Some(u) = &chunk.usage {
            self.usage = TokenUsage {
                stop_reason: std::mem::take(&mut self.usage.stop_reason),
                ..usage_from_response(u)
            };
        }

        for choice in &chunk.choices {
            // Capture finish_reason
            if let Some(reason) = &choice.finish_reason {
                self.finished = true;
                self.usage.stop_reason = if reason == "length" {
                    "max_tokens".to_string()
                } else {
                    reason.clone()
                };
            }

            // Native reasoning, under either key
            if let Some((reasoning, field)) =
                pick_reasoning(&choice.delta.reasoning_content, &choice.delta.reasoning)
            {
                if let Some(flag) = &self.reasoning_plain {
                    flag.store(field == ReasoningField::Reasoning, Ordering::Relaxed);
                }
                self.think_filter.saw_native_reasoning();
                chunks.push(StreamChunk::ThinkingDelta(reasoning.to_string()));
            }

            // Text delta — run through <think> tag filter
            if let Some(content) = &choice.delta.content
                && !content.is_empty()
            {
                chunks.extend(
                    self.think_filter
                        .process(StreamChunk::TextDelta(content.clone())),
                );
            }

            // Tool call deltas — accumulate
            if let Some(tcs) = &choice.delta.tool_calls {
                for tc in tcs {
                    let idx = tc.index.unwrap_or(0);
                    while self.tool_calls.len() <= idx {
                        self.tool_calls
                            .push((String::new(), String::new(), String::new()));
                    }
                    if let Some(id) = &tc.id {
                        self.tool_calls[idx].0 = id.clone();
                    }
                    if let Some(f) = &tc.function {
                        if let Some(name) = &f.name {
                            self.tool_calls[idx].1.push_str(name);
                        }
                        if let Some(args) = &f.arguments {
                            self.tool_calls[idx].2.push_str(args);
                        }
                    }
                }
            }
        }

        chunks
    }

    fn saw_done(&mut self) {
        self.finished = true;
    }

    fn finish(&mut self) -> Vec<StreamChunk> {
        if !self.finished {
            return vec![StreamChunk::NetworkError(
                "OpenAI-compatible stream ended before a finish_reason or [DONE]".to_string(),
            )];
        }
        let mut chunks = Vec::new();
        if !self.tool_calls.is_empty() {
            let tcs = self
                .tool_calls
                .drain(..)
                .map(|(id, name, args)| ToolCall {
                    id,
                    function_name: name,
                    arguments: args,
                    thought_signature: None,
                })
                .collect();
            chunks.push(StreamChunk::ToolCalls(tcs));
        }
        chunks.extend(self.think_filter.flush());
        chunks.push(StreamChunk::Done(std::mem::take(&mut self.usage)));
        chunks
    }
}

// ── Implementation ───────────────────────────────────────────────

impl OpenAiCompatProvider {
    /// Build a ChatRequest from messages, tools, model, and optional stream flag.
    fn build_request(
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        model: &str,
        stream: Option<bool>,
        settings: &crate::ModelSettings,
        reasoning_field: ReasoningField,
    ) -> ChatRequest {
        let api_messages: Vec<ApiMessage> = messages
            .iter()
            .map(|m| {
                // Build content: if images are attached, use multi-part array format
                let content = if let Some(images) = &m.images {
                    if !images.is_empty() {
                        let mut parts = Vec::new();
                        // Text part
                        if let Some(text) = &m.content {
                            parts.push(serde_json::json!({
                                "type": "text",
                                "text": text
                            }));
                        }
                        // Image parts
                        for img in images {
                            parts.push(serde_json::json!({
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:{};base64,{}", img.media_type, img.base64)
                                }
                            }));
                        }
                        Some(serde_json::Value::Array(parts))
                    } else {
                        m.content
                            .as_ref()
                            .map(|c| serde_json::Value::String(c.clone()))
                    }
                } else {
                    m.content
                        .as_ref()
                        .map(|c| serde_json::Value::String(c.clone()))
                };

                // Replay the assistant's own reasoning so the server's chat
                // template can keep it in context (Flint, Qwen3.x and others
                // degrade or stop reasoning when it is dropped).
                let replayed = m
                    .reasoning
                    .clone()
                    .filter(|r| m.role == "assistant" && !r.is_empty());
                let (reasoning_content, reasoning) = match reasoning_field {
                    ReasoningField::ReasoningContent => (replayed, None),
                    ReasoningField::Reasoning => (None, replayed),
                };

                ApiMessage {
                    role: m.role.clone(),
                    content,
                    tool_calls: m.tool_calls.as_ref().map(|tcs| {
                        tcs.iter()
                            .map(|tc| ApiToolCall {
                                id: tc.id.clone(),
                                r#type: "function".to_string(),
                                function: ApiToolCallFunction {
                                    name: tc.function_name.clone(),
                                    // Broken JSON, from a reply cut off
                                    // inside the call, would have a server
                                    // that parses it refuse every request.
                                    arguments: match serde_json::from_str::<serde_json::Value>(
                                        &tc.arguments,
                                    ) {
                                        Err(_) => "{}".to_string(),
                                        Ok(_) => tc.arguments.clone(),
                                    },
                                },
                            })
                            .collect()
                    }),
                    tool_call_id: m.tool_call_id.clone(),
                    reasoning_content,
                    reasoning,
                }
            })
            .collect();

        let api_tools: Vec<ApiTool> = tools
            .iter()
            .map(|t| ApiTool {
                r#type: "function".to_string(),
                function: ApiFunction {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters.clone(),
                },
            })
            .collect();

        // A reply held to a schema goes without the tools: llama.cpp turns
        // the schema into a grammar and refuses one alongside tools ("Cannot
        // use custom grammar constraints with tools").
        let (api_tools, response_format) = match &settings.output_schema {
            Some(schema) => (
                Vec::new(),
                Some(serde_json::json!({
                    "type": "json_schema",
                    "json_schema": { "name": "koda_output_schema", "schema": schema },
                })),
            ),
            None => (api_tools, None),
        };
        let tool_choice = (settings.no_tool_calls && !api_tools.is_empty()).then_some("none");
        ChatRequest {
            model: model.to_string(),
            messages: api_messages,
            tools: api_tools,
            tool_choice,
            stream_options: stream.map(|_| StreamOptions {
                include_usage: true,
            }),
            stream,
            max_tokens: settings.max_tokens,
            max_completion_tokens: None,
            temperature: settings.temperature,
            reasoning_effort: settings.reasoning_effort.clone(),
            response_format,
        }
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &crate::ModelSettings,
    ) -> Result<LlmResponse> {
        let request = Self::build_request(
            messages,
            tools,
            &settings.model,
            None,
            settings,
            self.reasoning_field(),
        );
        let request = self.capped(request, settings);

        let mut req = self
            .client
            .post(format!("{}/chat/completions", self.base_url));

        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        super::trace_request("openai-compat", &request);
        let resp_req = req.json(&request);
        let turn = wait_for_turn(&self.base_url).await?;
        let chat_resp: ChatResponse = super::http::send_and_parse_json(resp_req, "LLM")
            .await
            .map_err(|e| self.explained(e))?;
        drop(turn);

        let choice = chat_resp
            .choices
            .into_iter()
            .next()
            .context("LLM returned no choices")?;

        let reasoning =
            pick_reasoning(&choice.message.reasoning_content, &choice.message.reasoning).map(
                |(text, field)| {
                    self.reasoning_plain
                        .store(field == ReasoningField::Reasoning, Ordering::Relaxed);
                    text.to_string()
                },
            );

        let tool_calls = choice
            .message
            .tool_calls
            .unwrap_or_default()
            .into_iter()
            .map(|tc| ToolCall {
                id: tc.id,
                function_name: tc.function.name,
                arguments: tc.function.arguments,
                thought_signature: None,
            })
            .collect();

        // LM Studio sends empty string content with tool calls; normalize to None
        let content = choice.message.content.filter(|c| !c.is_empty());
        let mut usage = chat_resp
            .usage
            .map_or(TokenUsage::default(), |u| usage_from_response(&u));
        // Same normalization as the streaming path: callers test for "max_tokens".
        if let Some(reason) = choice.finish_reason {
            usage.stop_reason = if reason == "length" {
                "max_tokens".to_string()
            } else {
                reason
            };
        }

        Ok(LlmResponse {
            content,
            tool_calls,
            reasoning,
            usage,
        })
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &crate::ModelSettings,
    ) -> Result<super::stream_collector::SseCollector> {
        let request = Self::build_request(
            messages,
            tools,
            &settings.model,
            Some(true),
            settings,
            self.reasoning_field(),
        );
        let request = self.capped(request, settings);

        let mut req = self
            .client
            .post(format!("{}/chat/completions", self.base_url));

        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        super::trace_request("openai-compat", &request);
        let turn = wait_for_turn(&self.base_url).await?;
        let resp = super::http::send_or_bail(req.json(&request), "LLM")
            .await
            .map_err(|e| self.explained(e))?;

        let collector = super::stream_collector::spawn_sse_collector(
            resp,
            Box::new(
                OpenAiChunkParser::new()
                    .noting_reasoning_field(self.reasoning_plain.clone())
                    .for_server(&self.base_url, turn),
            ),
        );

        Ok(collector)
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let mut req = self.client.get(format!("{}/models", self.base_url));

        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }

        let resp = req.send().await.context("Failed to list models")?;

        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Models API returned error: {body}");
        }

        let body: ModelsResponse = resp.json().await.context("Failed to parse models")?;
        Ok(body
            .data
            .into_iter()
            .filter(|m| !is_embedding_model(&m.id))
            .map(|m| ModelInfo {
                id: m.id,
                display_name: None,
                owned_by: m.owned_by,
            })
            .collect())
    }

    /// Not on LM Studio (seen on 0.4.32) and oMLX (0.8.9): told
    /// `tool_choice: none`, they leave the tools out of the prompt. The tools
    /// stand at its start, so the server reads the whole conversation again.
    /// oMLX's Splash engine keeps them, but its model list doesn't tell the
    /// engines apart.
    async fn no_tool_calls_keeps_cache(&self) -> bool {
        if !super::provider_catalog::is_local_endpoint(&self.base_url) {
            return true;
        }
        let listed = tokio::time::timeout(MODEL_LIST_TIMEOUT, self.list_models()).await;
        let Ok(Ok(models)) = listed else {
            tracing::info!(
                "No model list from {}: if it is LM Studio or oMLX, a request that bars tool \
                 calls reads the whole conversation again",
                self.base_url
            );
            return true;
        };
        // How each names itself in its model list; LM Studio says
        // `organization_owner` for every model.
        !models
            .iter()
            .any(|m| matches!(m.owned_by.as_deref(), Some("omlx" | "organization_owner")))
    }

    fn provider_name(&self) -> &str {
        "openai-compat"
    }

    async fn model_capabilities(&self, model: &str) -> Result<super::ModelCapabilities> {
        let base = self.base_url.trim_end_matches("/v1");

        // LM Studio: GET /api/v0/models → the loaded instance's
        // loaded_context_length (or the model's max_context_length).
        if let Ok(caps) = self.query_lmstudio_capabilities(base, model).await
            && caps.context_window.is_some()
        {
            return Ok(caps);
        }

        // llama.cpp: GET /props → default_generation_settings.n_ctx.
        // A plain GET that other servers answer with a 404, so it costs
        // little before the Ollama POST.
        if let Ok(caps) = self.query_llama_cpp_capabilities(base, model).await
            && caps.context_window.is_some()
        {
            return Ok(caps);
        }

        // Ollama: POST /api/show → model_info.general.context_length
        if let Ok(caps) = self.query_ollama_capabilities(base, model).await
            && caps.context_window.is_some()
        {
            return Ok(caps);
        }

        // vLLM: GET /v1/models → the entry's max_model_len. Last, since the
        // servers above have a model list too, without that field.
        if let Ok(caps) = self.query_vllm_capabilities(model).await {
            return Ok(caps);
        }

        Ok(super::ModelCapabilities::default())
    }
}

impl OpenAiCompatProvider {
    /// Query LM Studio for the context window it enforces for `model`.
    ///
    /// The user picks the context size when loading the model (the UI, or
    /// `lms load <model> -c <n>`), so the API is the source of truth, not a
    /// lookup table. See [`lmstudio_context_length`] for which field and
    /// which entry. A non-2xx answer (another server) falls through.
    async fn query_lmstudio_capabilities(
        &self,
        base: &str,
        model: &str,
    ) -> Result<super::ModelCapabilities> {
        let resp = self
            .with_key(self.client.get(format!("{base}/api/v0/models")))
            .send()
            .await?;

        if !resp.status().is_success() {
            return Ok(super::ModelCapabilities::default());
        }

        let body: serde_json::Value = resp.json().await?;
        let ctx = lmstudio_context_length(&body, model);
        if let Some(c) = ctx {
            tracing::info!("LM Studio reports context window: {c} tokens");
        }
        Ok(super::ModelCapabilities {
            context_window: ctx,
            max_output_tokens: None,
            vision: lmstudio_entry(&body, model).map(lmstudio_vision),
            // qwen-code: LM Studio drops or rejects images in a tool message.
            tool_result_images: Some(false),
        })
    }

    /// `request` with the API key, for a local server started with one
    /// (`llama-server --api-key`, as `koda --oss` starts it), which refuses
    /// even its capability endpoints without it.
    fn with_key(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }

    /// Query llama.cpp's `llama-server` for its context window via `/props`.
    ///
    /// The server is started with `-c <n>` and enforces that limit, so the
    /// reported `n_ctx` is the one that matters. Any other answer (404, a
    /// body without `n_ctx`) falls through to the next probe.
    ///
    /// A router (`llama serve`, or `llama-server` without a model) runs a
    /// server per model and has no window of its own, so it is asked for
    /// `model`'s. Without `autoload=false` that would load the model and
    /// wait for it.
    async fn query_llama_cpp_capabilities(
        &self,
        base: &str,
        model: &str,
    ) -> Result<super::ModelCapabilities> {
        let props = format!("{base}/props");
        let mut resp = self.with_key(self.client.get(&props)).send().await?;
        if !resp.status().is_success() {
            return Ok(super::ModelCapabilities::default());
        }
        let mut body: serde_json::Value = resp.json().await?;
        if body["role"].as_str() == Some("router") {
            let asked =
                reqwest::Url::parse_with_params(&props, [("model", model), ("autoload", "false")])?;
            resp = self.with_key(self.client.get(asked)).send().await?;
            if !resp.status().is_success() {
                return self.query_llama_cpp_unloaded(base, model).await;
            }
            body = resp.json().await?;
        }
        let ctx = llama_cpp_n_ctx(&body);
        if let Some(c) = ctx {
            tracing::info!("llama.cpp reports context window: {c} tokens");
        }
        Ok(super::ModelCapabilities {
            context_window: ctx,
            max_output_tokens: None,
            // True when the server was started with a vision projector
            // (`--mmproj`).
            vision: body["modalities"]["vision"].as_bool(),
            // Its parser loads `image_url` parts from every role; checked
            // with Qwen3.8-27B and Flash-Next (2026-11-15).
            tool_result_images: Some(true),
        })
    }

    /// What a llama.cpp router says of a `model` it hasn't loaded, in its
    /// model list: the most its window can be, as for an unloaded model in
    /// LM Studio. Without a `--ctx-size` the server may cut it to what fits
    /// in memory.
    async fn query_llama_cpp_unloaded(
        &self,
        base: &str,
        model: &str,
    ) -> Result<super::ModelCapabilities> {
        let body: serde_json::Value = self
            .with_key(self.client.get(format!("{base}/v1/models")))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let Some(entry) = llama_cpp_router_entry(&body, model) else {
            return Ok(super::ModelCapabilities::default());
        };
        Ok(super::ModelCapabilities {
            context_window: llama_cpp_unloaded_context(entry),
            max_output_tokens: None,
            vision: entry["architecture"]["input_modalities"]
                .as_array()
                .map(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("image"))),
            tool_result_images: Some(true),
        })
    }

    /// Query Ollama for model context window via `/api/show`.
    async fn query_ollama_capabilities(
        &self,
        base: &str,
        model: &str,
    ) -> Result<super::ModelCapabilities> {
        let resp = self
            .with_key(self.client.post(format!("{base}/api/show")))
            .json(&serde_json::json!({ "name": model }))
            .send()
            .await?;

        if !resp.status().is_success() {
            return Ok(super::ModelCapabilities::default());
        }

        let body: serde_json::Value = resp.json().await?;

        // Ollama reports context length in model_info.general.context_length
        let ctx = body["model_info"]["general.context_length"]
            .as_u64()
            .map(|v| v as usize);

        if let Some(ctx) = ctx {
            tracing::info!("Ollama reports context window: {ctx} tokens");
        }

        Ok(super::ModelCapabilities {
            context_window: ctx,
            max_output_tokens: None,
            vision: body["capabilities"]
                .as_array()
                .map(|caps| caps.iter().any(|c| c.as_str() == Some("vision"))),
            tool_result_images: None,
        })
    }

    /// Query vLLM for the context window it was started with
    /// (`--max-model-len`, else the model's own), from its model list. oMLX
    /// gives the same field.
    ///
    /// Every server that gave no window yet is asked, a company's too, and a
    /// thread waits for the answer: hence [`MODEL_LIST_TIMEOUT`].
    async fn query_vllm_capabilities(&self, model: &str) -> Result<super::ModelCapabilities> {
        let resp = self
            .with_key(self.client.get(format!("{}/models", self.base_url)))
            .timeout(MODEL_LIST_TIMEOUT)
            .send()
            .await?;

        if !resp.status().is_success() {
            return Ok(super::ModelCapabilities::default());
        }

        let ctx = vllm_max_model_len(&resp.json().await?, model);
        if let Some(c) = ctx {
            tracing::info!("vLLM reports context window: {c} tokens");
        }
        Ok(super::ModelCapabilities {
            context_window: ctx,
            ..Default::default()
        })
    }
}

/// The context window LM Studio enforces for `model`, from a `/api/v0/models`
/// body.
///
/// LM Studio lists every downloaded model, loaded or not (it loads on demand),
/// each with `state` and the model's `max_context_length`. A loaded entry also
/// carries `loaded_context_length`, the size it was loaded with, which is the
/// limit the server enforces; `max_context_length` is only what the model
/// could take. The two differ by 4x in the 2026-10-28 eval screens (Flint:
/// 262,144 against a 65,536 load), and reading the wrong one meant Koda never
/// compacted and the server answered a bare 500.
///
/// The entry is the one whose `id` is `model`, else the loaded one (the
/// requested name may be an alias), else none: with nothing loaded and no
/// match there is no limit to report, and the caller falls through to its
/// other probes. `loaded_context_length` wins over `max_context_length`; a
/// zero or missing value counts as absent.
fn lmstudio_context_length(body: &serde_json::Value, model: &str) -> Option<usize> {
    let entry = lmstudio_entry(body, model)?;
    ["loaded_context_length", "max_context_length"]
        .into_iter()
        .find_map(|field| entry[field].as_u64().filter(|&n| n > 0))
        .map(|n| n as usize)
}

/// The `/api/v0/models` entry for `model`: the one whose `id` is `model`,
/// else the loaded one (the requested name may be an alias).
fn lmstudio_entry<'a>(body: &'a serde_json::Value, model: &str) -> Option<&'a serde_json::Value> {
    let entries = body["data"].as_array()?;
    entries
        .iter()
        .find(|m| m["id"].as_str() == Some(model))
        .or_else(|| {
            entries
                .iter()
                .find(|m| m["state"].as_str() == Some("loaded"))
        })
}

/// Whether an LM Studio model entry takes images: a vision-language model
/// is `"type": "vlm"`, and lists `vision` among its `capabilities`.
fn lmstudio_vision(entry: &serde_json::Value) -> bool {
    entry["type"].as_str() == Some("vlm")
        || entry["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c.as_str() == Some("vision")))
}

/// `default_generation_settings.n_ctx` from a llama-server `/props` body.
///
/// Zero is treated as absent: a value of 0 would make the window useless.
fn llama_cpp_n_ctx(props: &serde_json::Value) -> Option<usize> {
    props["default_generation_settings"]["n_ctx"]
        .as_u64()
        .filter(|&n| n > 0)
        .map(|n| n as usize)
}

/// The entry for `model` in a llama.cpp router's model list, by its id or
/// one of its aliases.
fn llama_cpp_router_entry<'a>(
    body: &'a serde_json::Value,
    model: &str,
) -> Option<&'a serde_json::Value> {
    body["data"].as_array()?.iter().find(|entry| {
        entry["id"].as_str() == Some(model)
            || entry["aliases"]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name.as_str() == Some(model)))
    })
}

/// The window an unloaded model of a llama.cpp router gets at most: the
/// smaller of the `--ctx-size` it will be started with and the entry's
/// `context_length`. That is the model's own size, or since December 2026
/// one request's share of `--ctx-size`. 0 stands for no limit of its own.
fn llama_cpp_unloaded_context(entry: &serde_json::Value) -> Option<usize> {
    let args = entry["status"]["args"].as_array();
    let started_with = args.and_then(|args| {
        let at = args.iter().position(|a| a.as_str() == Some("--ctx-size"))?;
        args.get(at + 1)?.as_str()?.parse::<u64>().ok()
    });
    [started_with, entry["context_length"].as_u64()]
        .into_iter()
        .flatten()
        .filter(|&tokens| tokens > 0)
        .min()
        .map(|tokens| tokens as usize)
}

/// `max_model_len` of the entry for `model` in a vLLM model list. Zero is
/// treated as absent, as in [`llama_cpp_n_ctx`].
fn vllm_max_model_len(body: &serde_json::Value, model: &str) -> Option<usize> {
    body["data"]
        .as_array()?
        .iter()
        .find(|entry| entry["id"].as_str() == Some(model))?["max_model_len"]
        .as_u64()
        .filter(|&n| n > 0)
        .map(|n| n as usize)
}

/// Whether `id` names a model that turns text into vectors and can't chat.
/// The model lists of LM Studio, Ollama and OpenAI hold them beside the chat
/// models without saying which is which, but for the name:
/// `text-embedding-nomic-embed-text-v1.5`, `nomic-embed-text:latest`.
fn is_embedding_model(id: &str) -> bool {
    id.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.starts_with("embed") && !word.starts_with("embedded"))
}

/// Convert OpenAI usage response to our TokenUsage, extracting reasoning and
/// cached tokens. `prompt_tokens` keeps the cached part, as Gemini's does, so
/// `cache_read_tokens` is a share of it, not an addition.
fn usage_from_response(u: &UsageResponse) -> TokenUsage {
    TokenUsage {
        prompt_tokens: u.prompt_tokens.unwrap_or(0),
        completion_tokens: u.completion_tokens.unwrap_or(0),
        cache_read_tokens: u
            .prompt_tokens_details
            .as_ref()
            .and_then(|d| d.cached_tokens)
            .unwrap_or(0),
        thinking_tokens: u
            .completion_tokens_details
            .as_ref()
            .and_then(|d| d.reasoning_tokens)
            .unwrap_or(0),
        ..Default::default()
    }
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
    owned_by: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelSettings;
    use crate::{ChatMessage, ImageData};

    fn default_settings() -> ModelSettings {
        ModelSettings::defaults_for("gpt-4o", &crate::provider_catalog::ProviderType::OpenAI)
    }

    /// OpenAI's reasoning models refuse `max_tokens`; a server that only
    /// speaks its protocol may know no other name.
    #[test]
    fn openai_gets_the_reply_cap_by_its_own_name() {
        let settings = ModelSettings {
            max_tokens: Some(4_096),
            ..default_settings()
        };
        let sent = |url: &str| {
            let request = OpenAiCompatProvider::build_request(
                &[ChatMessage::text("user", "hello")],
                &[],
                "gpt-4o",
                None,
                &settings,
                ReasoningField::default(),
            );
            let request = OpenAiCompatProvider::new(url, None).capped(request, &settings);
            let request = serde_json::to_value(request).unwrap();
            let cap = |name: &str| request.get(name).cloned();
            (cap("max_tokens"), cap("max_completion_tokens"))
        };
        let cap = Some(serde_json::json!(4_096));
        assert_eq!(sent("https://api.openai.com/v1"), (None, cap.clone()));
        assert_eq!(sent("https://eu.api.openai.com/v1"), (None, cap.clone()));
        assert_eq!(
            sent("https://my-resource.openai.azure.com/openai/deployments/o3"),
            (None, cap.clone())
        );
        assert_eq!(sent("https://api.groq.com/openai/v1"), (cap.clone(), None));
        assert_eq!(sent("https://api.openai.com.evil.example/v1"), (cap, None));
    }

    #[test]
    fn a_reply_that_may_not_call_a_tool_keeps_the_tools() {
        let tools = [crate::ToolDefinition {
            name: "Read".into(),
            description: "Read a file".into(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let messages = [ChatMessage::text("user", "hello")];
        let request = |tools: &[crate::ToolDefinition], no_tool_calls| {
            let settings = ModelSettings {
                no_tool_calls,
                ..default_settings()
            };
            serde_json::to_value(OpenAiCompatProvider::build_request(
                &messages,
                tools,
                "gpt-4o",
                None,
                &settings,
                ReasoningField::default(),
            ))
            .unwrap()
        };
        assert_eq!(request(&tools, true)["tool_choice"], "none");
        assert_eq!(
            request(&tools, true)["tools"],
            request(&tools, false)["tools"]
        );
        assert!(request(&tools, false).get("tool_choice").is_none());
        assert!(request(&[], true).get("tool_choice").is_none());
    }

    #[test]
    fn test_build_request_plain_text() {
        let settings = default_settings();
        let messages = vec![ChatMessage::text("user", "hello")];
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "gpt-4o",
            None,
            &settings,
            ReasoningField::default(),
        );
        assert_eq!(request.messages.len(), 1);
        // Plain text should be a JSON string, not an array
        let content = request.messages[0].content.as_ref().unwrap();
        assert!(
            content.is_string(),
            "Expected string content, got: {content}"
        );
        assert_eq!(content.as_str().unwrap(), "hello");
    }

    /// A tool result with images is sent as parts, which llama.cpp's server
    /// takes; for other servers Koda moves them out before this.
    #[test]
    fn a_tool_result_with_images_is_sent_as_parts() {
        let mut result = ChatMessage::text("tool", "shot.png: an image.");
        result.tool_call_id = Some("c1".into());
        result.images = Some(vec![ImageData {
            media_type: "image/png".into(),
            base64: "AAAA".into(),
        }]);
        let request = OpenAiCompatProvider::build_request(
            &[result],
            &[],
            "m",
            None,
            &default_settings(),
            ReasoningField::default(),
        );
        let sent = serde_json::to_value(&request.messages[0]).unwrap();
        assert_eq!(sent["role"], "tool");
        assert_eq!(
            sent["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );
    }

    #[test]
    fn test_build_request_with_images() {
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("What is this?".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Some(vec![ImageData {
                media_type: "image/png".into(),
                base64: "iVBORw0KGgo=".into(),
            }]),
            reasoning: None,
            thinking_blocks: None,
        }];
        let settings = default_settings();
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "gpt-4o",
            None,
            &settings,
            ReasoningField::default(),
        );
        let content = request.messages[0].content.as_ref().unwrap();

        // Should be an array with text + image_url parts
        assert!(
            content.is_array(),
            "Expected array content for images, got: {content}"
        );
        let parts = content.as_array().unwrap();
        assert_eq!(parts.len(), 2);

        // First part: text
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "What is this?");

        // Second part: image_url with data URI
        assert_eq!(parts[1]["type"], "image_url");
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        assert!(url.contains("iVBORw0KGgo="));
    }

    #[test]
    fn test_build_request_empty_images_stays_string() {
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("hello".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Some(vec![]), // Empty images vec
            reasoning: None,
            thinking_blocks: None,
        }];
        let settings = default_settings();
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "gpt-4o",
            None,
            &settings,
            ReasoningField::default(),
        );
        let content = request.messages[0].content.as_ref().unwrap();
        // Empty images should NOT produce an array, just a string
        assert!(
            content.is_string(),
            "Empty images should produce string content"
        );
    }

    #[test]
    fn test_build_request_tool_calls_preserved() {
        let messages = vec![ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![crate::ToolCall {
                id: "tc_1".into(),
                function_name: "Read".into(),
                arguments: r#"{"path":"main.rs"}"#.into(),
                thought_signature: None,
            }]),
            tool_call_id: None,
            images: None,
            reasoning: None,
            thinking_blocks: None,
        }];
        let settings = default_settings();
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "gpt-4o",
            None,
            &settings,
            ReasoningField::default(),
        );
        assert!(request.messages[0].tool_calls.is_some());
        let tcs = request.messages[0].tool_calls.as_ref().unwrap();
        assert_eq!(tcs.len(), 1);
        assert_eq!(tcs[0].function.name, "Read");
    }

    // ── Reasoning: read under either key, replay under the server's own ──

    fn failure(chunks: &[StreamChunk]) -> &str {
        match chunks {
            [StreamChunk::NetworkError(why)] => why,
            _ => panic!("expected only a failure"),
        }
    }

    #[test]
    fn an_error_object_fails_the_stream() {
        let mut parser = OpenAiChunkParser::new();
        let data = r#"{"error":{"message":"worker failed","type":"server_error"}}"#;
        assert!(failure(&parser.process_line(data)).contains("worker failed"));
    }

    #[test]
    fn an_error_string_fails_the_stream() {
        let mut parser = OpenAiChunkParser::new();
        let chunks = parser.process_line(r#"{"error":"out of memory"}"#);
        assert!(failure(&chunks).contains("out of memory"));
    }

    /// What LM Studio sent on 2026-11-03 when four 35K requests overflowed
    /// Ornith's shared 131K cache.
    const LM_STUDIO_CACHE_FULL: &str = r#"{"error":{"code":500,"message":"Context size has been exceeded.","type":"server_error"}}"#;

    #[test]
    fn a_full_cache_says_why_and_is_retried_not_compacted() {
        let mut parser = OpenAiChunkParser::new();
        let chunks = parser.process_line(LM_STUDIO_CACHE_FULL);
        let why = failure(&chunks);
        assert!(why.contains("more requests at once than fit"), "{why}");
        // Not final, so the reply is retried; and not an overflow, which
        // would compact history the request never outgrew.
        assert!(!super::super::error::stream_error_is_final(why), "{why}");
    }

    #[test]
    fn a_full_cache_puts_the_server_on_one_at_a_time() {
        let server = "http://cache-full.test/v1";
        let other = "http://cache-fine.test/v1";
        let mut parser = OpenAiChunkParser::new().for_server(server, None);
        parser.process_line(LM_STUDIO_CACHE_FULL);
        let mut parser = OpenAiChunkParser::new().for_server(other, None);
        parser.process_line(r#"{"error":{"message":"worker failed"}}"#);
        assert!(cache_full_gate(server).is_some());
        assert!(cache_full_gate(other).is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_gated_server_takes_one_request_at_a_time() {
        let server = "http://one-at-a-time.test/v1";
        assert!(wait_for_turn(server).await.unwrap().is_none());
        mark_cache_full(server);

        let first = wait_for_turn(server).await.unwrap().unwrap();
        // The parser holds the permit for the stream, as `chat_stream` does.
        let parser = OpenAiChunkParser::new().for_server(server, Some(first));
        let second = tokio::spawn(async move { wait_for_turn(server).await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!second.is_finished(), "the second request didn't wait");
        drop(parser);
        let second = tokio::time::timeout(std::time::Duration::from_secs(5), second)
            .await
            .expect("the second request never got its turn")
            .unwrap()
            .unwrap();
        assert!(second.is_some());
    }

    #[test]
    fn an_error_beside_choices_still_fails_the_stream() {
        let mut parser = OpenAiChunkParser::new();
        let data = r#"{"error":{"message":"upstream"},"choices":[{"delta":{"content":"x"},"finish_reason":"error"}]}"#;
        assert!(failure(&parser.process_line(data)).contains("upstream"));
    }

    #[test]
    fn a_stream_with_no_end_fails_and_drops_its_tool_calls() {
        let mut parser = OpenAiChunkParser::new();
        let data = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"Write","arguments":"{}"}}]},"finish_reason":null}]}"#;
        parser.process_line(data);
        assert!(failure(&parser.finish()).contains("[DONE]"));
    }

    #[test]
    fn a_finish_reason_ends_a_stream_with_no_done() {
        let mut parser = OpenAiChunkParser::new();
        parser.process_line(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#);
        let chunks = parser.finish();
        assert!(matches!(chunks.last(), Some(StreamChunk::Done(_))));
    }

    #[test]
    fn done_ends_a_stream_with_no_finish_reason() {
        let mut parser = OpenAiChunkParser::new();
        parser.saw_done();
        let chunks = parser.finish();
        assert!(matches!(chunks.last(), Some(StreamChunk::Done(_))));
    }

    #[test]
    fn logging_a_malformed_event_stops_at_a_character() {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(std::io::sink)
            .finish();
        // Three bytes each, so byte 200 falls inside one.
        let data = "界".repeat(100);
        tracing::subscriber::with_default(subscriber, || {
            assert!(OpenAiChunkParser::new().process_line(&data).is_empty());
        });
    }

    fn parse_chunks(parser: &mut OpenAiChunkParser, data: &str) -> Vec<StreamChunk> {
        parser.process_line(data)
    }

    fn final_usage(lines: &[&str]) -> TokenUsage {
        let mut parser = OpenAiChunkParser::new();
        for line in lines {
            parse_chunks(&mut parser, line);
        }
        match parser.finish().pop() {
            Some(StreamChunk::Done(usage)) => usage,
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn stop_reason_survives_usage_sent_after_the_finish_chunk() {
        let usage = final_usage(&[
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#,
        ]);
        assert_eq!(usage.stop_reason, "max_tokens");
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (7, 3));
    }

    #[test]
    fn stop_reason_survives_usage_sent_before_the_finish_chunk() {
        let usage = final_usage(&[
            r#"{"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
        ]);
        assert_eq!(usage.stop_reason, "max_tokens");
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (7, 3));
    }

    #[test]
    fn stop_reason_survives_usage_in_the_finish_chunk() {
        let usage = final_usage(&[
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#,
        ]);
        assert_eq!(usage.stop_reason, "stop");
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (7, 3));
    }

    #[test]
    fn cached_prompt_tokens_become_cache_reads() {
        let usage = final_usage(&[
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1200,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":1100}}}"#,
        ]);
        assert_eq!(
            usage.prompt_tokens, 1200,
            "the prompt count keeps its cached part"
        );
        assert_eq!(usage.cache_read_tokens, 1100);
    }

    #[test]
    fn usage_without_prompt_details_reads_no_cache() {
        let usage = final_usage(&[
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3,"prompt_tokens_details":null}}"#,
        ]);
        assert_eq!(usage.cache_read_tokens, 0);
    }

    #[test]
    fn delta_reasoning_content_becomes_thinking_delta() {
        let mut parser = OpenAiChunkParser::new();
        let chunks = parse_chunks(
            &mut parser,
            r#"{"choices":[{"delta":{"reasoning_content":"hmm"},"finish_reason":null}]}"#,
        );
        assert!(matches!(&chunks[..], [StreamChunk::ThinkingDelta(t)] if t == "hmm"));
    }

    #[test]
    fn think_tags_in_content_stay_text_after_native_reasoning() {
        // LM Studio sends reasoning in `reasoning_content`, so `<think>` in the
        // answer is the model writing about tags, not more reasoning.
        let mut parser = OpenAiChunkParser::new();
        let mut chunks = parse_chunks(
            &mut parser,
            r#"{"choices":[{"delta":{"reasoning_content":"hmm"},"finish_reason":null}]}"#,
        );
        chunks.extend(parse_chunks(
            &mut parser,
            r#"{"choices":[{"delta":{"content":"<think>x</think> is the tag pair"},"finish_reason":"stop"}]}"#,
        ));
        chunks.extend(parser.finish());
        let text: String = chunks
            .iter()
            .filter_map(|c| match c {
                StreamChunk::TextDelta(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "<think>x</think> is the tag pair");
    }

    #[test]
    fn delta_reasoning_becomes_thinking_delta() {
        // rec and vllm-mlx use `reasoning`, not `reasoning_content`.
        let flag = Arc::new(AtomicBool::new(false));
        let mut parser = OpenAiChunkParser::new().noting_reasoning_field(flag.clone());
        let chunks = parse_chunks(
            &mut parser,
            r#"{"choices":[{"delta":{"reasoning":"hmm"},"finish_reason":null}]}"#,
        );
        assert!(matches!(&chunks[..], [StreamChunk::ThinkingDelta(t)] if t == "hmm"));
        assert!(flag.load(Ordering::Relaxed), "plain key must be remembered");
    }

    #[test]
    fn delta_with_empty_reasoning_emits_nothing() {
        let mut parser = OpenAiChunkParser::new();
        let chunks = parse_chunks(
            &mut parser,
            r#"{"choices":[{"delta":{"reasoning":"","content":"hi"},"finish_reason":null}]}"#,
        );
        assert!(
            !chunks
                .iter()
                .any(|c| matches!(c, StreamChunk::ThinkingDelta(_))),
            "an empty reasoning string is not a thinking delta"
        );
    }

    #[test]
    fn final_message_reads_reasoning_under_either_key() {
        let plain: ChatResponse = serde_json::from_str(
            r#"{"choices":[{"message":{"role":"assistant","content":"ok","reasoning":"why"}}]}"#,
        )
        .unwrap();
        let m = &plain.choices[0].message;
        let (text, field) = pick_reasoning(&m.reasoning_content, &m.reasoning).unwrap();
        assert_eq!((text, field), ("why", ReasoningField::Reasoning));

        let content: ChatResponse = serde_json::from_str(
            r#"{"choices":[{"message":{"role":"assistant","content":"ok","reasoning_content":"why"}}]}"#,
        )
        .unwrap();
        let m = &content.choices[0].message;
        let (text, field) = pick_reasoning(&m.reasoning_content, &m.reasoning).unwrap();
        assert_eq!((text, field), ("why", ReasoningField::ReasoningContent));
    }

    fn assistant_with_reasoning(reasoning: Option<&str>) -> ChatMessage {
        ChatMessage {
            reasoning: reasoning.map(Into::into),
            thinking_blocks: None,
            ..ChatMessage::text("assistant", "done")
        }
    }

    #[test]
    fn request_replays_reasoning_under_reasoning_content_by_default() {
        let messages = vec![
            ChatMessage::text("user", "hi"),
            assistant_with_reasoning(Some("I should greet")),
        ];
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "m",
            None,
            &default_settings(),
            ReasoningField::default(),
        );
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["messages"][1]["reasoning_content"], "I should greet");
        assert!(json["messages"][1].get("reasoning").is_none());
        // Messages without reasoning carry neither key.
        assert!(json["messages"][0].get("reasoning_content").is_none());
        assert!(json["messages"][0].get("reasoning").is_none());
    }

    #[test]
    fn request_replays_reasoning_under_plain_key_when_server_uses_it() {
        let messages = vec![assistant_with_reasoning(Some("I should greet"))];
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "m",
            None,
            &default_settings(),
            ReasoningField::Reasoning,
        );
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["messages"][0]["reasoning"], "I should greet");
        assert!(json["messages"][0].get("reasoning_content").is_none());
    }

    #[test]
    fn request_skips_empty_and_non_assistant_reasoning() {
        let mut user = ChatMessage::text("user", "hi");
        user.reasoning = Some("not an assistant".into());
        let messages = vec![user, assistant_with_reasoning(Some("")), {
            assistant_with_reasoning(None)
        }];
        let request = OpenAiCompatProvider::build_request(
            &messages,
            &[],
            "m",
            None,
            &default_settings(),
            ReasoningField::default(),
        );
        let json = serde_json::to_value(&request).unwrap();
        for m in json["messages"].as_array().unwrap() {
            assert!(m.get("reasoning_content").is_none(), "{m}");
            assert!(m.get("reasoning").is_none(), "{m}");
        }
    }

    // ── SSE StreamChatResponse / StreamChoice / StreamDelta / StreamToolCall deserialization tests ──

    #[test]
    fn stream_response_deserializes_text_delta() {
        let json = r#"{"id":"x","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"hello"},"finish_reason":null}]}"#;
        let resp: StreamChatResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.choices.len(), 1);
        let choice = &resp.choices[0];
        assert_eq!(choice.delta.content.as_deref(), Some("hello"));
        assert!(choice.finish_reason.is_none());
    }

    #[test]
    fn stream_response_deserializes_finish_reason() {
        let json = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
        let resp: StreamChatResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.choices.len(), 1);
        assert_eq!(resp.choices[0].finish_reason.as_deref(), Some("stop"));
    }

    #[test]
    fn stream_response_deserializes_tool_call_delta() {
        let json = r#"{
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "function": {"name": "Bash", "arguments": "{\"cmd\""}
                    }]
                },
                "finish_reason": null
            }]
        }"#;
        let resp: StreamChatResponse = serde_json::from_str(json).unwrap();
        let choice = &resp.choices[0];
        let tool_calls = choice.delta.tool_calls.as_ref().unwrap();
        assert_eq!(tool_calls.len(), 1);
        let tc = &tool_calls[0];
        assert_eq!(tc.index, Some(0));
        assert_eq!(tc.id.as_deref(), Some("call_abc"));
        let func = tc.function.as_ref().unwrap();
        assert_eq!(func.name.as_deref(), Some("Bash"));
        assert_eq!(func.arguments.as_deref(), Some("{\"cmd\""));
    }

    #[test]
    fn stream_response_handles_null_content() {
        let json = r#"{"choices":[{"delta":{"content":null},"finish_reason":null}]}"#;
        let resp: StreamChatResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.choices.len(), 1);
        assert!(resp.choices[0].delta.content.is_none());
    }

    #[test]
    fn stream_response_handles_empty_choices() {
        let json = r#"{"choices":[]}"#;
        let result = serde_json::from_str::<StreamChatResponse>(json);
        assert!(result.is_ok());
        let resp = result.unwrap();
        assert!(resp.choices.is_empty());
    }

    #[test]
    fn llama_cpp_props_reads_n_ctx() {
        let props = serde_json::json!({
            "default_generation_settings": { "n_ctx": 32768, "params": { "temperature": 0.8 } },
            "total_slots": 1,
            "model_path": "Qwen3.8-27B-Q4_K_M.gguf"
        });
        assert_eq!(llama_cpp_n_ctx(&props), Some(32768));
    }

    /// LM Studio on 2026-10-28 with Flint loaded through
    /// `lms load recursivesi/flint -c 65536` (fields not read here left
    /// out): every downloaded model is listed, the loaded one is not first,
    /// and only it carries `loaded_context_length`.
    const LMSTUDIO_MODELS: &str = r#"{"object":"list","data":[
        {"id":"qwen/qwen3-coder-next","type":"llm","state":"not-loaded","max_context_length":262144,"capabilities":["tool_use"]},
        {"id":"recursivesi/flint","type":"llm","state":"loaded","max_context_length":262144,"loaded_context_length":65536,"capabilities":["tool_use"]},
        {"id":"mlx-community/qwen3.8-27b","type":"vlm","state":"not-loaded","max_context_length":262144,"capabilities":["tool_use","vision"]}
    ]}"#;

    #[test]
    fn lm_studio_reads_the_loaded_context_of_the_requested_model() {
        let body: serde_json::Value = serde_json::from_str(LMSTUDIO_MODELS).unwrap();
        // The requested model: its load size, not its maximum and not the
        // first entry's.
        assert_eq!(
            lmstudio_context_length(&body, "recursivesi/flint"),
            Some(65536)
        );
        // An unlisted name (an alias, say) still finds the loaded model.
        assert_eq!(lmstudio_context_length(&body, "auto-detect"), Some(65536));
        // A listed model that is not loaded has only its maximum to offer.
        assert_eq!(
            lmstudio_context_length(&body, "qwen/qwen3-coder-next"),
            Some(262144)
        );
    }

    #[test]
    fn lm_studio_with_nothing_loaded() {
        let body = serde_json::json!({ "data": [
            { "id": "a", "state": "not-loaded", "max_context_length": 131072 },
            { "id": "b", "state": "not-loaded", "max_context_length": 262144 },
        ]});
        // The requested model's maximum is the best available guess.
        assert_eq!(lmstudio_context_length(&body, "b"), Some(262144));
        // No match and nothing loaded: nothing to report, so the caller
        // falls through rather than trusting the first entry.
        assert_eq!(lmstudio_context_length(&body, "c"), None);
    }

    #[test]
    fn lm_studio_ignores_other_shapes() {
        for body in [
            serde_json::json!({}),
            serde_json::json!({ "data": [] }),
            serde_json::json!({ "data": [{ "id": "m", "state": "loaded" }] }),
            serde_json::json!({ "data": [{ "id": "m", "state": "loaded", "loaded_context_length": 0, "max_context_length": 0 }] }),
            serde_json::json!({ "data": [{ "id": "m", "max_context_length": "4096" }] }),
            serde_json::json!({ "default_generation_settings": { "n_ctx": 32768 } }),
        ] {
            assert_eq!(lmstudio_context_length(&body, "m"), None, "{body}");
        }
        // A zero load size falls back to the maximum.
        let body = serde_json::json!({ "data": [
            { "id": "m", "state": "loaded", "loaded_context_length": 0, "max_context_length": 4096 }
        ]});
        assert_eq!(lmstudio_context_length(&body, "m"), Some(4096));
    }

    #[test]
    fn an_embedding_model_is_known_by_its_name() {
        for id in [
            "text-embedding-nomic-embed-text-v1.5",
            "nomic-embed-text:latest",
            "text-embedding-3-large",
            "Qwen/Qwen3-Embedding-8B-GGUF:Q8_0",
            "embeddinggemma:latest",
            "snowflake-arctic-embed2:latest",
        ] {
            assert!(is_embedding_model(id), "{id}");
        }
        for id in [
            "qwen3.8-flash-next",
            "LiquidAI/LFM3-1.7B-GGUF:Q4_K_M",
            "gpt-4o",
            "embedded-coder-7b",
        ] {
            assert!(!is_embedding_model(id), "{id}");
        }
    }

    #[test]
    fn llama_cpp_props_ignores_other_shapes() {
        for body in [
            serde_json::json!({}),
            serde_json::json!({ "default_generation_settings": {} }),
            serde_json::json!({ "default_generation_settings": { "n_ctx": 0 } }),
            serde_json::json!({ "default_generation_settings": { "n_ctx": "32768" } }),
            serde_json::json!({ "data": [{ "max_context_length": 4096 }] }),
        ] {
            assert_eq!(llama_cpp_n_ctx(&body), None, "{body}");
        }
    }

    /// `model_capabilities` against loopback servers, the `http.rs` test
    /// pattern. Multi-thread flavor because the server is `tokio::spawn`ed.
    mod capability_probes {
        use super::super::*;
        use axum::Router;
        use axum::routing::get;
        use tokio_util::sync::CancellationToken;

        async fn spawn(app: Router) -> (OpenAiCompatProvider, CancellationToken) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            // The `/v1` suffix is what users pass; probes strip it.
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            let ct = CancellationToken::new();
            let ct_server = ct.clone();
            tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move { ct_server.cancelled_owned().await })
                    .await
                    .ok();
            });
            (OpenAiCompatProvider::new(&url, None), ct)
        }

        const PROPS: &str = r#"{"default_generation_settings":{"n_ctx":32768},"total_slots":1}"#;
        const LMSTUDIO: &str = r#"{"data":[{"id":"m","max_context_length":131072}]}"#;
        // Two models listed, the requested one loaded second at a quarter
        // of its maximum.
        const LMSTUDIO_JIT: &str = r#"{"data":[
            {"id":"other","state":"not-loaded","max_context_length":262144},
            {"id":"m","state":"loaded","max_context_length":262144,"loaded_context_length":65536}
        ]}"#;

        /// A server started with an API key (`llama-server --api-key`, as
        /// `koda --oss` starts one) refuses `/props` without it; the probe
        /// sends the key, so the window and vision still come through.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn the_props_probe_sends_the_api_key() {
            let app = Router::new().route(
                "/props",
                get(|headers: axum::http::HeaderMap| async move {
                    let authorized = headers
                        .get("authorization")
                        .is_some_and(|v| v == "Bearer sesame");
                    if authorized {
                        (axum::http::StatusCode::OK, PROPS)
                    } else {
                        (axum::http::StatusCode::UNAUTHORIZED, "{}")
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.ok() });
            let keyed = OpenAiCompatProvider::new(&url, Some("sesame".into()));
            assert_eq!(
                keyed.model_capabilities("m").await.unwrap().context_window,
                Some(32768)
            );
            let unkeyed = OpenAiCompatProvider::new(&url, None);
            assert_eq!(
                unkeyed
                    .model_capabilities("m")
                    .await
                    .unwrap()
                    .context_window,
                None
            );
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn llama_server_context_comes_from_props() {
            // Like llama-server: /props answers, the LM Studio and Ollama
            // routes do not exist (axum answers 404).
            let app = Router::new().route("/props", get(|| async { PROPS }));
            let (provider, ct) = spawn(app).await;
            let caps = provider.model_capabilities("qwen").await.unwrap();
            assert_eq!(caps.context_window, Some(32768));
            ct.cancel();
        }

        /// A llama.cpp router answers `/props` for itself, without a window;
        /// a model's own is asked for by name, and never by loading it.
        /// Shapes from llama.cpp 1.2.0.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_llama_cpp_router_is_asked_for_the_model() {
            const MODELS: &str = r#"{"data":[
                {"id":"org/Loaded-GGUF:Q4","aliases":[],"status":{"value":"loaded","args":["llama","serve"]},"context_length":262144},
                {"id":"org/Pinned-GGUF:Q4","aliases":["pinned"],"status":{"value":"unloaded","args":["llama","serve","--ctx-size","16384"]},
                 "architecture":{"input_modalities":["text","image"]},"context_length":262144},
                {"id":"org/Shared-GGUF:Q4","aliases":[],"status":{"value":"unloaded","args":["llama","serve","--ctx-size","16384","--parallel","4"]},
                 "architecture":{"input_modalities":["text"]},"context_length":4096},
                {"id":"org/Free-GGUF:Q4","aliases":[],"status":{"value":"unloaded","args":["llama","serve","--ctx-size","0"]},
                 "architecture":{"input_modalities":["text"]},"context_length":131072}
            ]}"#;
            let app = Router::new()
                .route(
                    "/props",
                    get(|uri: axum::http::Uri| async move {
                        use axum::http::StatusCode;
                        let asked = reqwest::Url::parse(&format!("http://x{uri}")).unwrap();
                        let asked: std::collections::HashMap<_, _> = asked.query_pairs().collect();
                        match asked.get("model").map(AsRef::as_ref) {
                            None => (
                                StatusCode::OK,
                                r#"{"role":"router","default_generation_settings":{"params":null,"n_ctx":0}}"#,
                            ),
                            Some(_) if asked.get("autoload").map(AsRef::as_ref) != Some("false") => {
                                panic!("the probe would load the model")
                            }
                            Some("org/Loaded-GGUF:Q4") => (StatusCode::OK, PROPS),
                            Some(_) => (
                                StatusCode::BAD_REQUEST,
                                r#"{"error":{"code":400,"message":"model is not loaded"}}"#,
                            ),
                        }
                    }),
                )
                .route("/v1/models", get(|| async { MODELS }));
            let (provider, ct) = spawn(app).await;
            for (model, window, vision) in [
                ("org/Loaded-GGUF:Q4", Some(32768), None),
                // Not loaded: the size it will be started with, else its own.
                ("org/Pinned-GGUF:Q4", Some(16384), Some(true)),
                ("pinned", Some(16384), Some(true)),
                // Newer versions give one request's share.
                ("org/Shared-GGUF:Q4", Some(4096), Some(false)),
                ("org/Free-GGUF:Q4", Some(131072), Some(false)),
                ("unknown", None, None),
            ] {
                let caps = provider.model_capabilities(model).await.unwrap();
                assert_eq!(
                    (caps.context_window, caps.vision),
                    (window, vision),
                    "{model}"
                );
            }
            ct.cancel();
        }

        /// Each local server says whether its model takes images: llama.cpp
        /// started with a vision projector, a vision model in LM Studio, a
        /// model Ollama lists as `vision`.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn local_servers_say_whether_the_model_takes_images() {
            let props = Router::new().route(
                "/props",
                get(|| async {
                    r#"{"default_generation_settings":{"n_ctx":32768},"modalities":{"vision":true}}"#
                }),
            );
            let (provider, ct) = spawn(props).await;
            let caps = provider.model_capabilities("qwen").await.unwrap();
            assert_eq!(caps.vision, Some(true));
            assert_eq!(caps.tool_result_images, Some(true), "llama.cpp takes them");
            ct.cancel();

            let (provider, ct) =
                spawn(Router::new().route("/props", get(|| async { PROPS }))).await;
            assert_eq!(
                provider.model_capabilities("qwen").await.unwrap().vision,
                None
            );
            ct.cancel();

            let lm =
                Router::new().route("/api/v0/models", get(|| async { super::LMSTUDIO_MODELS }));
            let (provider, ct) = spawn(lm).await;
            let vision = |model: &'static str| {
                let provider = &provider;
                async move { provider.model_capabilities(model).await.unwrap().vision }
            };
            assert_eq!(vision("mlx-community/qwen3.8-27b").await, Some(true));
            assert_eq!(vision("recursivesi/flint").await, Some(false));
            ct.cancel();

            let ollama = Router::new().route(
                "/api/show",
                axum::routing::post(|| async {
                    r#"{"model_info":{"general.context_length":8192},"capabilities":["completion","vision"]}"#
                }),
            );
            let (provider, ct) = spawn(ollama).await;
            assert_eq!(
                provider.model_capabilities("gemma3").await.unwrap().vision,
                Some(true)
            );
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn lm_studio_still_wins_when_it_answers() {
            let app = Router::new()
                .route("/api/v0/models", get(|| async { LMSTUDIO }))
                .route("/props", get(|| async { PROPS }));
            let (provider, ct) = spawn(app).await;
            let caps = provider.model_capabilities("m").await.unwrap();
            assert_eq!(caps.context_window, Some(131072));
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn lm_studio_reports_the_loaded_size_not_the_first_entry() {
            let app = Router::new().route("/api/v0/models", get(|| async { LMSTUDIO_JIT }));
            let (provider, ct) = spawn(app).await;
            let caps = provider.model_capabilities("m").await.unwrap();
            assert_eq!(caps.context_window, Some(65536));
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn lm_studio_with_nothing_to_report_falls_through_to_props() {
            // Nothing loaded and the requested model not listed: the LM
            // Studio answer gives no window, so the next probe decides.
            let app = Router::new()
                .route(
                    "/api/v0/models",
                    get(|| async { r#"{"data":[{"id":"other","state":"not-loaded","max_context_length":262144}]}"# }),
                )
                .route("/props", get(|| async { PROPS }));
            let (provider, ct) = spawn(app).await;
            let caps = provider.model_capabilities("m").await.unwrap();
            assert_eq!(caps.context_window, Some(32768));
            ct.cancel();
        }

        /// A real stream from a stub that answers like LM Studio with a full
        /// cache: the server gets a gate, and the next request goes through it.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_streamed_full_cache_gates_the_server() {
            use axum::routing::post;
            let app = Router::new().route(
                "/v1/chat/completions",
                post(|| async {
                    (
                        [("content-type", "text/event-stream")],
                        format!("data: {}\n\n", super::LM_STUDIO_CACHE_FULL),
                    )
                }),
            );
            let (provider, ct) = spawn(app).await;
            assert!(cache_full_gate(&provider.base_url).is_none());
            let settings = crate::ModelSettings::defaults_for(
                "m",
                &crate::provider_catalog::ProviderType::LMStudio,
            );
            let mut collector = provider.chat_stream(&[], &[], &settings).await.unwrap();
            let mut why = None;
            while let Some(chunk) = collector.rx.recv().await {
                if let StreamChunk::NetworkError(e) = chunk {
                    why = Some(e);
                }
            }
            assert!(why.unwrap().contains("Context size has been exceeded"));
            assert!(cache_full_gate(&provider.base_url).is_some());
            ct.cancel();
        }

        /// vLLM has none of the other servers' routes, and gives each model's
        /// window in its list. A LoRA adapter's entry comes without one.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn vllm_gives_the_window_in_its_model_list() {
            const MODELS: &str = r#"{"object":"list","data":[
                {"id":"other","owned_by":"vllm","max_model_len":262144},
                {"id":"m","owned_by":"vllm","max_model_len":65536},
                {"id":"adapter","owned_by":"vllm","parent":"m","max_model_len":null},
                {"id":"no-field","owned_by":"vllm"},
                {"id":"zero","owned_by":"vllm","max_model_len":0}
            ]}"#;
            let list = || Router::new().route("/v1/models", get(|| async { MODELS }));
            let (provider, ct) = spawn(list()).await;
            for (model, window) in [
                ("m", Some(65536)),
                ("other", Some(262144)),
                ("adapter", None),
                ("no-field", None),
                ("zero", None),
                ("unknown", None),
            ] {
                let caps = provider.model_capabilities(model).await.unwrap();
                assert_eq!(caps.context_window, window, "{model}");
            }
            ct.cancel();

            // A server that answers an earlier probe keeps that answer.
            let (provider, ct) = spawn(list().route("/props", get(|| async { PROPS }))).await;
            let caps = provider.model_capabilities("m").await.unwrap();
            assert_eq!(caps.context_window, Some(32768));
            ct.cancel();
        }

        /// LM Studio and oMLX drop the tools from the prompt of a request
        /// that may not call one, and with them the cache. They are known by
        /// their model lists.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn servers_that_drop_barred_tools_are_known_by_their_model_list() {
            for (server, owner, keeps) in [
                ("LM Studio", "organization_owner", false),
                ("oMLX", "omlx", false),
                ("llama.cpp", "llamacpp", true),
                ("vLLM", "vllm", true),
                ("Ollama", "library", true),
            ] {
                let list =
                    serde_json::json!({"data": [{"id": "m", "owned_by": owner}]}).to_string();
                let app = Router::new().route("/v1/models", get(move || async move { list }));
                let (provider, ct) = spawn(app).await;
                assert_eq!(
                    provider.no_tool_calls_keeps_cache().await,
                    keeps,
                    "{server}"
                );
                ct.cancel();
            }
            let (provider, ct) = spawn(Router::new()).await;
            assert!(provider.no_tool_calls_keeps_cache().await, "no model list");
            ct.cancel();
        }

        /// A server outside the local network isn't asked what it is.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_remote_server_is_not_asked_for_its_models() {
            let asked = Arc::new(AtomicBool::new(false));
            let app = Router::new().route(
                "/v1/models",
                get({
                    let asked = Arc::clone(&asked);
                    move || async move {
                        asked.store(true, Ordering::SeqCst);
                        r#"{"data":[{"id":"m","owned_by":"omlx"}]}"#
                    }
                }),
            );
            let (local, ct) = spawn(app).await;
            let port = reqwest::Url::parse(&local.base_url)
                .unwrap()
                .port()
                .unwrap();
            let client = reqwest::Client::builder()
                .no_proxy()
                .resolve("api.example.com", ([127, 0, 0, 1], port).into())
                .build()
                .unwrap();
            let url = format!("http://api.example.com:{port}/v1");
            let remote = OpenAiCompatProvider::with_http_client(&url, None, client);
            assert_eq!(remote.list_models().await.unwrap().len(), 1, "it answers");
            asked.store(false, Ordering::SeqCst);

            assert!(remote.no_tool_calls_keeps_cache().await);
            assert!(!asked.load(Ordering::SeqCst));
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn unknown_server_falls_through_to_defaults() {
            let (provider, ct) = spawn(Router::new()).await;
            let caps = provider.model_capabilities("m").await.unwrap();
            assert_eq!(caps.context_window, None);
            ct.cancel();
        }
    }
}
