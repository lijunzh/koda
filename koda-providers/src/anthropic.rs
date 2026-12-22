//! Anthropic Claude provider.
//!
//! Implements the Claude Messages API which differs from OpenAI's format:
//! - Different auth header (x-api-key instead of Bearer)
//! - Different message/tool call structure
//! - System prompt is a top-level field, not a message

use super::{
    ChatMessage, LlmProvider, LlmResponse, ModelInfo, StreamChunk, TokenUsage, ToolCall,
    ToolDefinition,
};
use crate::model_alias::{ClaudeLine, ClaudeLineIds};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Sent on every request, the Models API included. The `2026-10-21`
/// migration guide changes only the Messages API (with token counting and
/// Message Batches) and Admin API responses; `/v1/models` documents `line`,
/// `max_input_tokens` and `max_tokens` without a version note, so no bump
/// is needed to read them. Bumping this for chat would be its own
/// migration: `2026-10-21` rejects `temperature` / `top_p` / `top_k`.
const ANTHROPIC_API_VERSION: &str = "2023-06-01";
/// Lets a request say what happens to a thinking block whose history changed.
const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";
/// The output cap of a request whose settings give none.
const DEFAULT_MAX_TOKENS: u32 = 16384;
/// Lets a request carry `output_config.task_budget`.
const TASK_BUDGET_BETA: &str = "task-budgets-2026-03-13";

/// Koda is built for the current Claude models, which have a 1M window
/// natively. The `-1m` names that opted Sonnet 4.x into the 1M beta are
/// refused, with the name to use instead.
fn resolve_model(model: &str) -> Result<&str> {
    match model.strip_suffix("-1m") {
        Some(base) => anyhow::bail!(
            "{model}: current Claude models already have a 1M context window, so the \
             \"-1m\" name is gone. Use {base}."
        ),
        None => Ok(model),
    }
}

/// Anthropic Claude API provider.
pub struct AnthropicProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    /// Cache diagnostics, when on: each request names its conversation's
    /// previous response, and the API says what changed if the prompt prefix
    /// no longer matches. Only Anthropic's own API has it.
    diagnostics: Option<Arc<DiagnosticsChain>>,
}

/// The last response id of each conversation, for cache diagnostics.
///
/// A conversation is its model, system prompt and first message, so the main
/// loop, each sub-agent and a summary request each get their own chain: a
/// response compared with another conversation's would report a change that
/// isn't one. In-process only; the ids mean nothing after Koda exits.
#[derive(Default)]
struct DiagnosticsChain {
    last: Mutex<HashMap<u64, String>>,
}

/// Where one request's response id goes.
struct ChainSlot {
    chain: Arc<DiagnosticsChain>,
    key: u64,
}

impl ChainSlot {
    fn record(&self, id: &str) {
        let mut last = self.chain.last.lock().unwrap_or_else(|e| e.into_inner());
        // Conversations come and go; a long session shouldn't grow this.
        if last.len() >= 256 && !last.contains_key(&self.key) {
            last.clear();
        }
        last.insert(self.key, id.to_string());
    }
}

/// The conversation a request belongs to, for [`DiagnosticsChain`].
fn conversation_key(model: &str, system: Option<&str>, first: Option<&AnthropicMessage>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    model.hash(&mut hasher);
    system.hash(&mut hasher);
    first
        .and_then(|m| serde_json::to_string(m).ok())
        .hash(&mut hasher);
    hasher.finish()
}

/// Log what cache diagnostics found. A `*_changed` reason means the request
/// differed from the conversation's previous one before the cache breakpoint:
/// expected after compaction rewrites history, a bug anywhere else.
fn log_cache_diagnostics(diagnostics: Option<&serde_json::Value>) {
    let Some(reason) = diagnostics
        .and_then(|d| d.get("cache_miss_reason"))
        .filter(|r| !r.is_null())
    else {
        return;
    };
    let kind = reason["type"].as_str().unwrap_or("unknown");
    if kind.ends_with("_changed") {
        tracing::info!(
            cache_miss_reason = kind,
            cache_missed_tokens = reason["cache_missed_input_tokens"].as_i64(),
            "Prompt cache diagnostics: the request changed before the cache breakpoint"
        );
    } else {
        tracing::debug!(
            cache_miss_reason = kind,
            "Prompt cache diagnostics made no comparison"
        );
    }
}

impl std::fmt::Debug for AnthropicProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicProvider")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl AnthropicProvider {
    /// Build the system prompt as a cacheable content block array.
    /// The cache_control on the last block tells Anthropic to cache
    /// everything up to and including that block.
    fn build_cached_system(system_text: &str) -> serde_json::Value {
        serde_json::json!([
            {
                "type": "text",
                "text": system_text,
                "cache_control": { "type": "ephemeral" }
            }
        ])
    }

    /// Build tool definitions with cache_control on the last tool.
    /// This caches the entire tool schema prefix.
    fn build_cached_tools(tools: &[ToolDefinition]) -> Vec<serde_json::Value> {
        let len = tools.len();
        tools
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut tool = serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                });
                // Mark the last tool as the cache breakpoint
                if i == len - 1 {
                    tool["cache_control"] = serde_json::json!({ "type": "ephemeral" });
                }
                tool
            })
            .collect()
    }

    /// [`Self::build_cached_tools`] with the Claude API's tool search: the
    /// search tool first, then the tools sent up front, the last of them the
    /// cache breakpoint, then `deferred` with `defer_loading`, which the API
    /// keeps out of the prompt until a search finds them (and which can't
    /// carry `cache_control`).
    fn build_searchable_tools(
        tools: &[ToolDefinition],
        deferred: &[String],
    ) -> Vec<serde_json::Value> {
        let definition = |t: &ToolDefinition| {
            serde_json::json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.parameters,
            })
        };
        let (later, now): (Vec<_>, Vec<_>) = tools.iter().partition(|t| deferred.contains(&t.name));
        let mut out = vec![serde_json::json!({
            "type": TOOL_SEARCH_TYPE,
            "name": TOOL_SEARCH_NAME,
        })];
        out.extend(now.into_iter().map(definition));
        if let Some(last) = out.last_mut() {
            last["cache_control"] = serde_json::json!({ "type": "ephemeral" });
        }
        out.extend(later.into_iter().map(|t| {
            let mut tool = definition(t);
            tool["defer_loading"] = serde_json::json!(true);
            tool
        }));
        out
    }

    /// Serialize the converted messages with a cache breakpoint on the last
    /// content block of the last message.
    ///
    /// The prefix up to that block is cached, and the next request, whose
    /// prefix is the same plus the new turn, reads it instead of paying full
    /// input price for the whole conversation. A string body becomes one text
    /// block so it can carry the marker. `tool_result` blocks take it directly.
    /// A message with no content, or only an empty string, is left alone:
    /// empty text blocks can't be cached.
    fn build_cached_messages(messages: &[AnthropicMessage]) -> Result<Vec<serde_json::Value>> {
        let mut values = messages
            .iter()
            .map(|m| serde_json::to_value(m).map_err(Into::into))
            .collect::<Result<Vec<serde_json::Value>>>()?;
        let Some(content) = values.last_mut().and_then(|m| m.get_mut("content")) else {
            return Ok(values);
        };
        let marker = serde_json::json!({ "type": "ephemeral" });
        match content {
            serde_json::Value::String(text) if !text.is_empty() => {
                *content = serde_json::json!([
                    { "type": "text", "text": text, "cache_control": marker }
                ]);
            }
            serde_json::Value::Array(blocks) => {
                if let Some(block) = blocks.last_mut().filter(|b| b.is_object()) {
                    block["cache_control"] = marker;
                }
            }
            _ => {}
        }
        Ok(values)
    }

    /// Log cache hit/miss info at debug level.
    fn log_cache_stats(usage: &AnthropicUsage) {
        if usage.cache_read_input_tokens > 0 || usage.cache_creation_input_tokens > 0 {
            tracing::debug!(
                "Prompt cache: read={}tok, created={}tok, uncached={}tok",
                usage.cache_read_input_tokens,
                usage.cache_creation_input_tokens,
                usage.input_tokens,
            );
        }
    }
    /// Create a new Anthropic provider with the given API key and optional base URL.
    ///
    /// Cache diagnostics are on for Anthropic's own API and off elsewhere: a
    /// proxy or gateway may reject the field.
    pub fn new(api_key: String, base_url: Option<&str>) -> Self {
        let client = super::build_http_client(base_url.or(Some("https://api.anthropic.com")));
        Self::with_http_client(api_key, base_url, client)
    }

    /// [`Self::new`] with the HTTP client to use.
    pub fn with_http_client(
        api_key: String,
        base_url: Option<&str>,
        client: reqwest::Client,
    ) -> Self {
        let base_url = base_url
            .unwrap_or("https://api.anthropic.com")
            .trim_end_matches('/')
            .to_string();
        Self {
            client,
            diagnostics: (base_url == "https://api.anthropic.com")
                .then(|| Arc::new(DiagnosticsChain::default())),
            base_url,
            api_key,
        }
    }

    /// Turn cache diagnostics on or off, whatever the base URL.
    pub fn with_cache_diagnostics(mut self, on: bool) -> Self {
        self.diagnostics = on.then(|| Arc::new(DiagnosticsChain::default()));
        self
    }

    /// The `diagnostics` field for a request, and where its response id goes.
    fn diagnostics_for(
        &self,
        model: &str,
        system: Option<&str>,
        messages: &[AnthropicMessage],
    ) -> Option<(serde_json::Value, ChainSlot)> {
        let chain = self.diagnostics.as_ref()?;
        let key = conversation_key(model, system, messages.first());
        let previous = chain
            .last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        Some((
            serde_json::json!({ "previous_message_id": previous }),
            ChainSlot {
                chain: Arc::clone(chain),
                key,
            },
        ))
    }
}

// ── Request types ────────────────────────────────────────────

#[derive(Serialize)]
struct MessagesRequest {
    model: String,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<serde_json::Value>,
    messages: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<serde_json::Value>,
}

#[derive(Serialize, Clone)]
struct AnthropicMessage {
    role: String,
    content: AnthropicContent,
}

impl AnthropicMessage {
    fn has_thinking(&self) -> bool {
        matches!(&self.content, AnthropicContent::Blocks(blocks) if blocks.iter().any(|b| {
            matches!(b, ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. })
        }))
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(untagged)]
enum AnthropicContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "type")]
enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        /// Text, or text then images: a tool result takes image blocks
        /// (Read v2).
        content: AnthropicContent,
    },
    #[serde(rename = "image")]
    Image { source: ImageSource },
    /// A PDF, which Anthropic reads as text and page images (Read v2).
    #[serde(rename = "document")]
    Document { source: ImageSource },
    /// The model's reasoning. Its text is empty by default and the signature
    /// carries it, so replay both as they came, in the same turn.
    #[serde(rename = "thinking")]
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    #[serde(rename = "redacted_thinking")]
    RedactedThinking {
        #[serde(default)]
        data: String,
    },
    /// The model's call to the tool search tool, which the API runs. Sent
    /// back as it came, never answered with a `tool_result`.
    #[serde(rename = "server_tool_use")]
    ServerToolUse {
        id: String,
        name: String,
        #[serde(default)]
        input: serde_json::Value,
    },
    /// What the search found: `tool_reference`s the API expands into the
    /// deferred tools' definitions. Sent back as it came.
    #[serde(rename = "tool_search_tool_result")]
    ToolSearchToolResult {
        tool_use_id: String,
        content: serde_json::Value,
    },
    /// A block Koda doesn't read. One of these must not fail the whole
    /// response.
    #[serde(other, skip_serializing)]
    Unsupported,
}

/// A message's media as its block: a PDF as a `document`, anything else
/// as an `image`.
fn media_block(media: &crate::ImageData) -> ContentBlock {
    let source = ImageSource {
        source_type: "base64".to_string(),
        media_type: media.media_type.clone(),
        data: media.base64.clone(),
    };
    if media.media_type == crate::PDF_MEDIA_TYPE {
        ContentBlock::Document { source }
    } else {
        ContentBlock::Image { source }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct ImageSource {
    #[serde(rename = "type")]
    source_type: String,
    media_type: String,
    data: String,
}

// ── Response types ───────────────────────────────────────────

#[derive(Deserialize)]
struct MessagesResponse {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    diagnostics: Option<serde_json::Value>,
    content: Vec<ContentBlock>,
    usage: AnthropicUsage,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    stop_details: Option<super::Refusal>,
}

/// The refusal a stop reason says there was, with what `stop_details` adds.
/// A refusal without details is still one, and the details of any other stop
/// reason aren't.
fn refusal(stop_reason: &str, details: Option<super::Refusal>) -> Option<super::Refusal> {
    (stop_reason == "refusal").then(|| details.unwrap_or_default())
}

#[derive(Deserialize, Debug, Clone, Default)]
struct AnthropicUsage {
    /// Absent on a `message_delta`, which may report output tokens alone.
    #[serde(default)]
    input_tokens: i64,
    #[serde(default)]
    output_tokens: i64,
    /// Tokens written to cache on this request (first time penalty, then free).
    #[serde(default)]
    cache_creation_input_tokens: i64,
    /// Tokens read from cache (90% cheaper than regular input).
    #[serde(default)]
    cache_read_input_tokens: i64,
    /// Part of `output_tokens`, absent on models that don't report it.
    #[serde(default)]
    output_tokens_details: Option<OutputTokensDetails>,
}

#[derive(Deserialize, Debug, Clone, Default)]
struct OutputTokensDetails {
    #[serde(default)]
    thinking_tokens: i64,
}

// ── Models API types ────────────────────────────────────────
//
// Field reference: <https://platform.claude.com/docs/en/api/models-list>
// and <https://platform.claude.com/docs/en/api/models/retrieve>. Only the
// fields Koda reads are declared; every one of them is optional on the
// wire or defaulted here, so an older response shape still parses.

/// One page of `GET /v1/models`.
#[derive(Deserialize)]
struct ModelsListResponse {
    data: Vec<ModelsListEntry>,
    #[serde(default)]
    has_more: bool,
}

/// One model in a `GET /v1/models` page.
#[derive(Deserialize, Debug, Clone)]
struct ModelsListEntry {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    /// RFC 3339 release time; the API may use the epoch when unknown.
    #[serde(default)]
    created_at: Option<String>,
    /// `haiku` / `sonnet` / `opus` / `fable` / `mythos`, or `null` for a
    /// model in no line. The docs say not to infer a line from the id.
    #[serde(default)]
    line: Option<String>,
    /// `active` / `deprecated` / `retired`.
    #[serde(default)]
    lifecycle: Option<String>,
    /// What the model supports, `null` when unknown. Read by name
    /// ([`Self::effort_levels`]), so a new capability or level still parses.
    #[serde(default)]
    capabilities: serde_json::Value,
}

impl ModelsListEntry {
    /// The effort levels the model takes that Koda knows, from least to
    /// most (`capabilities.effort.<level>.supported`); empty when it takes
    /// none, `None` when the entry doesn't say.
    fn effort_levels(&self) -> Option<Vec<&'static str>> {
        let effort = self.capabilities["effort"].as_object()?;
        Some(
            crate::model_effort::LEVELS
                .into_iter()
                .filter(|level| effort.get(*level).is_some_and(|l| l["supported"] == true))
                .collect(),
        )
    }
}

/// Single model detail from `GET /v1/models/{model_id}`.
///
/// `max_input_tokens` is the context window and `max_tokens` the cap on
/// the `max_tokens` request parameter. Both are `number or null`, and the
/// docs' placeholder example shows `0`, so `model_capabilities`
/// treats a zero as unknown rather than applying it as a window.
#[derive(Deserialize)]
struct ModelDetailResponse {
    #[allow(dead_code)]
    id: String,
    #[serde(default)]
    max_input_tokens: Option<usize>,
    #[serde(default)]
    max_tokens: Option<usize>,
}

impl AnthropicProvider {
    /// One page of `GET /v1/models`. The catalogue is well under the 100
    /// entries requested, so a further page is only logged.
    async fn fetch_models(&self) -> Result<ModelsListResponse> {
        let resp = self
            .client
            .get(format!("{}/v1/models?limit=100", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .send()
            .await
            .context("Failed to connect to Anthropic API")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            if status.as_u16() == 401 {
                anyhow::bail!("Invalid API key (401 Unauthorized)");
            }
            anyhow::bail!("Anthropic API returned {status}: {body}");
        }

        let page: ModelsListResponse = resp
            .json()
            .await
            .context("Failed to parse Anthropic models response")?;
        if page.has_more {
            tracing::debug!(
                "Anthropic models list has more than one page; later pages are not read"
            );
        }
        Ok(page)
    }

    /// The newest model in each Claude line Koda offers (`haiku`, `sonnet`,
    /// `opus`, `fable`),
    /// by the Models API's `line` and `created_at`.
    ///
    /// This is what the `claude-haiku`, `-sonnet`, `-opus` and `-fable`
    /// aliases follow; `crate::model_alias` asks once per process and
    /// keeps its pinned ids when this fails.
    pub async fn latest_claude_ids(&self) -> Result<ClaudeLineIds> {
        let page = self.fetch_models().await?;
        Ok(latest_by_line(&page.data))
    }

    /// [`Self::latest_claude_ids`], with the line, the effort levels and the
    /// name of every model listed.
    pub async fn claude_lines(&self) -> Result<crate::model_alias::ClaudeLines> {
        Ok(Self::lines_of(&self.fetch_models().await?))
    }

    fn lines_of(page: &ModelsListResponse) -> crate::model_alias::ClaudeLines {
        crate::model_alias::ClaudeLines {
            newest: latest_by_line(&page.data),
            line_of: lines_by_id(&page.data),
            efforts: page
                .data
                .iter()
                .filter_map(|entry| Some((entry.id.clone(), entry.effort_levels()?)))
                .collect(),
            names: page
                .data
                .iter()
                .filter_map(|entry| Some((entry.id.clone(), entry.display_name.clone()?)))
                .collect(),
        }
    }
}

/// Pick the newest `created_at` in each Claude line.
///
/// Entries with `line: null`, a line Koda has no alias for, or
/// `lifecycle: retired` (inference on them fails) are skipped. Timestamps
/// are compared as strings: the API emits RFC 3339 in one UTC format, so
/// that is chronological, and a missing one counts as the oldest. On a tie
/// the first listed entry stays, matching the API's newest-first order.
fn latest_by_line(entries: &[ModelsListEntry]) -> ClaudeLineIds {
    let mut newest: HashMap<ClaudeLine, &ModelsListEntry> = HashMap::new();
    for entry in entries {
        if entry.lifecycle.as_deref() == Some("retired") {
            continue;
        }
        let Some(line) = entry.line.as_deref().and_then(ClaudeLine::parse) else {
            continue;
        };
        let is_newer = newest
            .get(&line)
            .is_none_or(|best| entry.created_at.as_deref() > best.created_at.as_deref());
        if is_newer {
            newest.insert(line, entry);
        }
    }
    newest
        .into_iter()
        .map(|(line, entry)| (line, entry.id.clone()))
        .collect()
}

/// The line of every listed model that has one Koda offers, retired ones
/// left out, as [`latest_by_line`] does.
fn lines_by_id(entries: &[ModelsListEntry]) -> HashMap<String, ClaudeLine> {
    entries
        .iter()
        .filter(|entry| entry.lifecycle.as_deref() != Some("retired"))
        .filter_map(|entry| {
            let line = entry.line.as_deref().and_then(ClaudeLine::parse)?;
            Some((entry.id.clone(), line))
        })
        .collect()
}

// ── SSE Streaming types ──────────────────────────────────────

#[derive(Deserialize)]
struct StreamEvent {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    delta: Option<StreamDelta>,
    #[serde(default)]
    content_block: Option<ContentBlock>,
    #[serde(default)]
    usage: Option<AnthropicUsage>,
    #[serde(default)]
    message: Option<StreamMessageInfo>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct StreamDelta {
    #[serde(rename = "type")]
    #[serde(default)]
    delta_type: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    partial_json: Option<String>,
    /// Present on message_delta events: "end_turn", "max_tokens", "stop_sequence"
    #[serde(default)]
    stop_reason: Option<String>,
    /// With a `stop_reason` of "refusal", why.
    #[serde(default)]
    stop_details: Option<super::Refusal>,
}

#[derive(Deserialize)]
struct StreamMessageInfo {
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

/// The Claude API's tool search, BM25 over names and descriptions, as
/// Codex's `tool_search` ranks its deferred tools with BM25.
const TOOL_SEARCH_TYPE: &str = "tool_search_tool_bm25_20251119";
/// The name the model calls the search by. The API fixes it; it can't be
/// renamed to match Koda's own tool names.
pub const TOOL_SEARCH_NAME: &str = "tool_search_tool_bm25";

// ── ChunkParser implementation ──────────────────────────────────

use super::stream_collector::ChunkParser;

/// Anthropic SSE chunk parser.
///
/// Processes `content_block_start/delta`, `message_start/delta/stop` events
/// and accumulates tool calls + usage across the stream.
pub(crate) struct AnthropicChunkParser {
    tool_calls: Vec<(String, String, String)>, // (id, name, args_json)
    /// Indices of tool calls already emitted via `ToolCallReady`.
    emitted_tool_indices: std::collections::HashSet<usize>,
    usage: TokenUsage,
    thinking_indices: std::collections::HashSet<usize>,
    /// Thinking blocks still streaming, by index.
    open_thinking: std::collections::HashMap<usize, serde_json::Value>,
    /// Tool search blocks still streaming, by index, with the search's
    /// input JSON so far. Stored with the thinking blocks and replayed.
    open_search: std::collections::HashMap<usize, (serde_json::Value, String)>,
    /// `message_stop` arrived. Without it the stream was cut, however
    /// cleanly the connection closed.
    finished: bool,
    /// Where the response id goes, when cache diagnostics are on.
    diagnostics: Option<ChainSlot>,
}

impl AnthropicChunkParser {
    pub fn new() -> Self {
        Self {
            tool_calls: Vec::new(),
            emitted_tool_indices: std::collections::HashSet::new(),
            usage: TokenUsage::default(),
            thinking_indices: std::collections::HashSet::new(),
            open_thinking: std::collections::HashMap::new(),
            open_search: std::collections::HashMap::new(),
            finished: false,
            diagnostics: None,
        }
    }

    fn with_diagnostics(mut self, slot: Option<ChainSlot>) -> Self {
        self.diagnostics = slot;
        self
    }
}

/// The message of an in-band `error` event. Anthropic sends these on an
/// HTTP 200 stream, for example when overloaded partway through a reply.
fn stream_error_message(raw: &serde_json::Value) -> String {
    let field = |name: &str| raw["error"][name].as_str().unwrap_or("unknown");
    format!(
        "Anthropic stream error: {}: {}",
        field("type"),
        field("message")
    )
}

fn thinking_of(msg: &ChatMessage, replay_for: Option<&str>, search: bool) -> Vec<ContentBlock> {
    replay_for.map_or_else(Vec::new, |_| {
        let mut blocks = replayable_thinking(msg.thinking_blocks.as_deref());
        // A search goes back only with the search tool in the request.
        if !search {
            blocks.retain(|block| {
                !matches!(
                    block,
                    ContentBlock::ServerToolUse { .. } | ContentBlock::ToolSearchToolResult { .. }
                )
            });
        }
        blocks
    })
}

/// The API's list of what it changed in the request, when it changed anything.
fn dropped_thinking(raw: &serde_json::Value) -> Option<&serde_json::Value> {
    raw.get("input_transformations")
        .or_else(|| raw.pointer("/message/input_transformations"))
        .filter(|changes| changes.as_array().is_some_and(|list| !list.is_empty()))
}

/// Signed thinking blocks as Koda stores them on a turn.
#[derive(Serialize, Deserialize)]
struct StoredThinking {
    model: String,
    blocks: Vec<serde_json::Value>,
}

/// The stored blocks as JSON, for the model that wrote them.
pub fn stored_thinking(model: &str, blocks: Vec<serde_json::Value>) -> Result<String> {
    let model = resolve_model(model)?.to_string();
    Ok(serde_json::to_string(&StoredThinking { model, blocks })?)
}

/// Blocks to replay on a turn: every stored block, whichever Claude model
/// wrote it. The API keeps the ones the model reads (a newer model reads most
/// older ones: Haiku 5.5 and Sonnet 5.5 blocks go up to Opus 5.5, Opus 5.5
/// blocks up to Fable 5.1 and 5.2, Sonnet 5.6 blocks to Opus 5.6) and leaves
/// out the rest, unbilled; a model switch never fails a request. So moving a
/// conversation up mostly keeps its reasoning, as does coming back to a model after another. Koda is built for
/// the current Claude models and doesn't adapt to older ones (`DESIGN.md`).
/// Which blocks a model reads is the API's rule, for the Claude API; Koda
/// doesn't check it.
fn replayable_thinking(stored: Option<&str>) -> Vec<ContentBlock> {
    let Some(stored) = stored.and_then(|s| serde_json::from_str::<StoredThinking>(s).ok()) else {
        return Vec::new();
    };
    stored
        .blocks
        .into_iter()
        .filter_map(|block| serde_json::from_value(block).ok())
        .collect()
}

impl ChunkParser for AnthropicChunkParser {
    fn process_line(&mut self, data: &str) -> Vec<StreamChunk> {
        // First, try to detect thinking blocks from raw JSON.
        // `ContentBlock` drops a thinking block's type, so we parse raw JSON
        // separately to register thinking block indices.
        if let Ok(raw) = serde_json::from_str::<serde_json::Value>(data) {
            if raw.get("type").and_then(|t| t.as_str()) == Some("error") {
                return vec![StreamChunk::NetworkError(stream_error_message(&raw))];
            }
            if raw.get("type").and_then(|t| t.as_str()) == Some("content_block_start")
                && let Some(idx) = raw.get("index").and_then(|i| i.as_u64())
                && let Some(cb) = raw.get("content_block")
                && matches!(
                    cb.get("type").and_then(|t| t.as_str()),
                    Some("thinking" | "redacted_thinking")
                )
            {
                self.thinking_indices.insert(idx as usize);
                self.open_thinking.insert(idx as usize, cb.clone());
            }
            // Tool search: the call and its result go back as they came.
            if raw.get("type").and_then(|t| t.as_str()) == Some("content_block_start")
                && let Some(idx) = raw.get("index").and_then(|i| i.as_u64())
                && let Some(cb) = raw.get("content_block")
                && matches!(
                    cb.get("type").and_then(|t| t.as_str()),
                    Some("server_tool_use" | "tool_search_tool_result")
                )
            {
                self.open_search
                    .insert(idx as usize, (cb.clone(), String::new()));
            }
            if let Some(changes) = dropped_thinking(&raw) {
                tracing::warn!("Thinking blocks the API dropped: {changes}");
            }
            // Cache diagnostics ride on `message_start`, with the response id
            // the conversation's next request names.
            if raw.get("type").and_then(|t| t.as_str()) == Some("message_start") {
                if let (Some(slot), Some(id)) = (
                    &self.diagnostics,
                    raw.pointer("/message/id").and_then(|i| i.as_str()),
                ) {
                    slot.record(id);
                }
                log_cache_diagnostics(raw.pointer("/message/diagnostics"));
            }
        }

        let Ok(event) = serde_json::from_str::<StreamEvent>(data) else {
            return vec![];
        };

        let mut chunks = Vec::new();

        match event.event_type.as_str() {
            "content_block_start" => {
                // Tool use block starting
                if let Some(ContentBlock::ToolUse { id, name, .. }) = event.content_block {
                    let idx = event.index.unwrap_or(self.tool_calls.len());
                    while self.tool_calls.len() <= idx {
                        self.tool_calls
                            .push((String::new(), String::new(), String::new()));
                    }
                    self.tool_calls[idx].0 = id;
                    self.tool_calls[idx].1 = name;
                }
            }
            "content_block_delta" => {
                if let Some(delta) = event.delta {
                    let idx = event.index.unwrap_or(0);
                    let is_thinking = self.thinking_indices.contains(&idx);

                    if is_thinking {
                        if let (Some(block), Some(signature)) =
                            (self.open_thinking.get_mut(&idx), &delta.signature)
                        {
                            block["signature"] = serde_json::json!(signature);
                        }
                        if let Some(text) = delta.thinking.or(delta.text)
                            && !text.is_empty()
                        {
                            if let Some(block) = self.open_thinking.get_mut(&idx) {
                                let so_far = block["thinking"].as_str().unwrap_or_default();
                                block["thinking"] = serde_json::json!(format!("{so_far}{text}"));
                            }
                            chunks.push(StreamChunk::ThinkingDelta(text));
                        }
                    } else if let Some(text) = delta.text
                        && !text.is_empty()
                    {
                        chunks.push(StreamChunk::TextDelta(text));
                    }
                    // Tool use input JSON delta
                    if let Some(partial) = delta.partial_json {
                        if let Some((_, input)) = self.open_search.get_mut(&idx) {
                            input.push_str(&partial);
                        } else if idx < self.tool_calls.len() {
                            self.tool_calls[idx].2.push_str(&partial);
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(u) = event.usage {
                    self.usage.completion_tokens = u.output_tokens;
                    if let Some(details) = u.output_tokens_details {
                        self.usage.thinking_tokens = details.thinking_tokens;
                    }
                }
                if let Some(delta) = event.delta
                    && let Some(reason) = delta.stop_reason
                {
                    self.usage.refusal = refusal(&reason, delta.stop_details);
                    self.usage.stop_reason = reason;
                }
            }
            "message_start" => {
                if let Some(msg) = event.message
                    && let Some(u) = msg.usage
                {
                    self.usage.prompt_tokens = u.input_tokens;
                    self.usage.cache_read_tokens = u.cache_read_input_tokens;
                    self.usage.cache_creation_tokens = u.cache_creation_input_tokens;
                }
            }
            "message_stop" => self.finished = true,
            _ => {
                if event.event_type == "content_block_stop"
                    && let Some(block) = event.index.and_then(|i| self.open_thinking.remove(&i))
                {
                    chunks.push(StreamChunk::ThinkingBlock(block));
                }
                if event.event_type == "content_block_stop"
                    && let Some((mut block, input)) =
                        event.index.and_then(|i| self.open_search.remove(&i))
                {
                    if !input.is_empty()
                        && let Ok(input) = serde_json::from_str::<serde_json::Value>(&input)
                    {
                        block["input"] = input;
                    }
                    chunks.push(StreamChunk::ThinkingBlock(block));
                }
                // content_block_stop — emit ToolCallReady for completed tool calls
                if event.event_type == "content_block_stop"
                    && let Some(idx) = event.index
                    && idx < self.tool_calls.len()
                    && !self.tool_calls[idx].0.is_empty()
                {
                    let (id, name, args) = &self.tool_calls[idx];
                    chunks.push(StreamChunk::ToolCallReady(ToolCall {
                        id: id.clone(),
                        function_name: name.clone(),
                        arguments: args.clone(),
                        thought_signature: None,
                    }));
                    self.emitted_tool_indices.insert(idx);
                }
                // ping, etc. — ignored
            }
        }

        chunks
    }

    fn finish(&mut self) -> Vec<StreamChunk> {
        if !self.finished {
            return vec![StreamChunk::NetworkError(
                "Anthropic stream ended before message_stop".to_string(),
            )];
        }
        let mut chunks = Vec::new();
        if !self.tool_calls.is_empty() {
            // Only emit tool calls NOT already sent via ToolCallReady
            let tcs: Vec<_> = self
                .tool_calls
                .iter()
                .enumerate()
                .filter(|(i, (id, _, _))| !id.is_empty() && !self.emitted_tool_indices.contains(i))
                .map(|(_, (id, name, args))| ToolCall {
                    id: id.clone(),
                    function_name: name.clone(),
                    arguments: args.clone(),
                    thought_signature: None,
                })
                .collect();
            if !tcs.is_empty() {
                chunks.push(StreamChunk::ToolCalls(tcs));
            }
        }
        chunks.push(StreamChunk::Done(std::mem::take(&mut self.usage)));
        chunks
    }
}

// ── Implementation ───────────────────────────────────────────────

#[async_trait]
impl LlmProvider for AnthropicProvider {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &crate::ModelSettings,
    ) -> Result<LlmResponse> {
        let api_model = resolve_model(&settings.model)?;
        // Extract system prompt (Anthropic puts it at the top level)
        let system = messages
            .iter()
            .find(|m| m.role == "system")
            .and_then(|m| m.content.as_ref())
            .map(|text| Self::build_cached_system(text));

        // Convert messages (skip system, convert tool results)
        let converted = self.convert_messages(messages, None);
        let system_text = messages
            .iter()
            .find(|m| m.role == "system")
            .and_then(|m| m.content.as_deref());
        let (diagnostics, slot) = self
            .diagnostics_for(api_model, system_text, &converted)
            .unzip();
        let api_messages = Self::build_cached_messages(&converted)?;
        let api_tools = Self::build_cached_tools(tools);

        let request = MessagesRequest {
            model: api_model.to_string(),
            max_tokens: settings.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            system,
            tool_choice: (settings.no_tool_calls && !api_tools.is_empty())
                .then(|| serde_json::json!({ "type": "none" })),
            messages: api_messages,
            tools: api_tools,
            diagnostics,
            output_config: output_config(api_model, settings),
        };
        super::trace_request("anthropic", &request);

        let req = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .json(&request);

        let msg_resp: MessagesResponse = super::http::send_and_parse_json(req, "Anthropic").await?;
        if let (Some(slot), Some(id)) = (&slot, &msg_resp.id) {
            slot.record(id);
        }
        log_cache_diagnostics(msg_resp.diagnostics.as_ref());

        // Parse response content blocks into our unified format
        let mut content_text = String::new();
        let mut tool_calls = Vec::new();

        for block in msg_resp.content {
            match block {
                ContentBlock::Text { text } => content_text.push_str(&text),
                ContentBlock::ToolUse { id, name, input } => {
                    tool_calls.push(ToolCall {
                        id,
                        function_name: name,
                        arguments: serde_json::to_string(&input)?,
                        thought_signature: None,
                    });
                }
                _ => {}
            }
        }

        let content = if content_text.is_empty() {
            None
        } else {
            Some(content_text)
        };

        Self::log_cache_stats(&msg_resp.usage);

        let stop_reason = msg_resp.stop_reason.unwrap_or_default();
        Ok(LlmResponse {
            content,
            tool_calls,
            reasoning: None,
            usage: TokenUsage {
                prompt_tokens: msg_resp.usage.input_tokens,
                completion_tokens: msg_resp.usage.output_tokens,
                cache_read_tokens: msg_resp.usage.cache_read_input_tokens,
                cache_creation_tokens: msg_resp.usage.cache_creation_input_tokens,
                refusal: refusal(&stop_reason, msg_resp.stop_details),
                stop_reason,
                ..Default::default()
            },
        })
    }

    /// `input_tokens` leaves out what the cache served or stored.
    fn context_tokens(&self, usage: &TokenUsage) -> i64 {
        usage.prompt_tokens + usage.cache_read_tokens + usage.cache_creation_tokens
    }

    /// The newest model of each line Koda offers (Haiku, Sonnet, Opus and
    /// Fable), as the Models API reports them, not every model the API
    /// lists: Koda is built for the latest models. An older one can still be
    /// typed, and gets a warning on its first turn.
    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let lines = self.claude_lines().await?;
        let listed = ClaudeLine::ALL
            .iter()
            .filter_map(|line| lines.newest.get(line))
            .map(|id| ModelInfo {
                id: id.clone(),
                display_name: lines.names.get(id).cloned(),
                owned_by: Some("anthropic".to_string()),
            })
            .collect();
        // Anthropic's own answer is the aliases' too; a gateway's is its own.
        if self.base_url == crate::provider_catalog::ProviderType::Anthropic.default_base_url() {
            crate::model_alias::learn_live_lines(lines);
        }
        Ok(listed)
    }

    /// A change of `tool_choice` keeps the tools and system caches but not
    /// the messages one (the prompt caching guide's "What invalidates the
    /// cache": changes to it only affect message blocks), so a request that bars
    /// tool calls reads the whole conversation again.
    fn no_tool_calls_keeps_cache(&self) -> bool {
        false
    }

    fn provider_name(&self) -> &str {
        "anthropic"
    }

    fn web_searcher(&self, settings: &crate::ModelSettings) -> Option<Arc<dyn super::WebSearcher>> {
        Some(Arc::new(self.anthropic_searcher(settings)?))
    }

    /// Query the Models API for the context window and output cap.
    ///
    /// `GET /v1/models/{id}` reports them as `max_input_tokens` and
    /// `max_tokens`. A field that is missing, `null` or `0` stays `None`,
    /// so the caller keeps the `model_context.rs` table for it, as does a
    /// model the API doesn't know (a 404).
    async fn model_capabilities(&self, model: &str) -> Result<super::ModelCapabilities> {
        let resp = self
            .client
            .get(format!("{}/v1/models/{}", self.base_url, model))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .send()
            .await;

        let resp = match resp {
            Ok(r) if r.status().is_success() => r,
            _ => {
                tracing::debug!(
                    "Anthropic models API did not return info for {model}; \
                     using lookup table"
                );
                return Ok(super::ModelCapabilities::default());
            }
        };

        let detail: ModelDetailResponse = match resp.json().await {
            Ok(d) => d,
            Err(_) => return Ok(super::ModelCapabilities::default()),
        };

        Ok(super::ModelCapabilities {
            context_window: detail.max_input_tokens.filter(|&n| n > 0),
            max_output_tokens: detail.max_tokens.filter(|&n| n > 0),
            vision: None,
            tool_result_images: None,
        })
    }

    /// Real SSE streaming via Anthropic's Messages API.
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        settings: &crate::ModelSettings,
    ) -> Result<super::stream_collector::SseCollector> {
        let api_model = resolve_model(&settings.model)?;
        let system = messages
            .iter()
            .find(|m| m.role == "system")
            .and_then(|m| m.content.as_ref())
            .map(|text| Self::build_cached_system(text));

        // MCP tools a model with tool search finds on demand, as Codex
        // defers them: everything else is sent up front.
        let search = crate::model_effort::takes_tool_search(api_model)
            && tools
                .iter()
                .any(|tool| settings.deferred_tools.contains(&tool.name));
        let converted = self.convert_messages_with(messages, Some(api_model), search);
        let system_text = messages
            .iter()
            .find(|m| m.role == "system")
            .and_then(|m| m.content.as_deref());
        let (diagnostics, slot) = self
            .diagnostics_for(api_model, system_text, &converted)
            .unzip();
        let replays_thinking = converted.iter().any(AnthropicMessage::has_thinking);
        let api_messages = Self::build_cached_messages(&converted)?;
        let api_tools = if search {
            Self::build_searchable_tools(tools, &settings.deferred_tools)
        } else {
            Self::build_cached_tools(tools)
        };

        let max_tokens = settings.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);

        // Build request body with stream: true
        let mut body = serde_json::json!({
            "model": api_model,
            "max_tokens": max_tokens,
            "stream": true,
            "messages": serde_json::to_value(&api_messages)?,
        });

        if let Some(temp) = settings.temperature {
            body["temperature"] = serde_json::json!(temp);
        }

        // Current Claude models take effort, not a token budget, and refuse
        // one with a 400. A budget set for Gemini isn't sent here.
        if settings.thinking_budget.is_some() {
            crate::model_effort::warn_ignored_thinking_budget(api_model);
        }
        // Compaction replaces history with a summary, and a block replayed
        // after an edit is a 400 by default. Dropping it loses that
        // reasoning only.
        let binding = replays_thinking;
        if binding {
            body["thinking"] = serde_json::json!({
                "type": "adaptive",
                "block_binding": { "prefix_mismatch_behavior": "drop_block" }
            });
        }
        if let Some(sys) = system {
            body["system"] = sys;
        }
        if !api_tools.is_empty() {
            body["tools"] = serde_json::to_value(&api_tools)?;
            if settings.no_tool_calls {
                body["tool_choice"] = serde_json::json!({ "type": "none" });
            }
        }
        if let Some(diagnostics) = diagnostics {
            body["diagnostics"] = diagnostics;
        }
        if let Some(config) = output_config(api_model, settings) {
            body["output_config"] = config;
        }
        // The turn's budget, for a model that paces itself against it. The
        // same value on every call of the turn, so the cached prefix holds.
        let task_budget = settings
            .task_budget
            .filter(|_| crate::model_effort::takes_task_budget(api_model));
        if let Some(budget) = task_budget {
            let mut value = serde_json::json!({ "type": "tokens", "total": budget.total });
            if let Some(remaining) = budget.remaining {
                value["remaining"] = serde_json::json!(remaining);
            }
            body["output_config"]["task_budget"] = value;
        }
        super::trace_request("anthropic", &body);

        // Only the betas this request uses: prompt caching is GA, and Koda
        // once sent its old beta name on every request.
        let betas: Vec<&str> = [
            binding.then_some(THINKING_BINDING_BETA),
            task_budget.is_some().then_some(TASK_BUDGET_BETA),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut req = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION);
        if !betas.is_empty() {
            req = req.header("anthropic-beta", betas.join(","));
        }
        let req = req.json(&body);

        let resp = super::http::send_or_bail(req, "Anthropic").await?;

        let collector = super::stream_collector::spawn_sse_collector(
            resp,
            Box::new(AnthropicChunkParser::new().with_diagnostics(slot)),
        );

        Ok(collector)
    }
}

impl AnthropicProvider {
    /// Convert our unified ChatMessage format to Anthropic's format.
    /// With `replay_for` (the model the request goes to), assistant turns
    /// carry their stored thinking blocks. One-off requests such as summaries
    /// pass `None` and carry none.
    fn convert_messages(
        &self,
        messages: &[ChatMessage],
        replay_for: Option<&str>,
    ) -> Vec<AnthropicMessage> {
        self.convert_messages_with(messages, replay_for, false)
    }

    /// [`Self::convert_messages`], with `search` when the request carries
    /// the tool search tool, so earlier searches go back too.
    fn convert_messages_with(
        &self,
        messages: &[ChatMessage],
        replay_for: Option<&str>,
        search: bool,
    ) -> Vec<AnthropicMessage> {
        let mut result = Vec::new();

        for msg in messages {
            // Skip system messages (handled separately)
            if msg.role == "system" {
                continue;
            }

            if msg.role == "tool" {
                // Tool results need to be wrapped in a content block
                let tool_use_id = msg.tool_call_id.clone().unwrap_or_default();
                let text = msg.content.clone().unwrap_or_default();
                // Images a tool returned go inside its result, after the text.
                let content = match msg.images.as_deref() {
                    Some(images) if !images.is_empty() => {
                        let mut blocks = vec![ContentBlock::Text { text }];
                        blocks.extend(images.iter().map(media_block));
                        AnthropicContent::Blocks(blocks)
                    }
                    _ => AnthropicContent::Text(text),
                };
                result.push(AnthropicMessage {
                    role: "user".to_string(),
                    content: AnthropicContent::Blocks(vec![ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                    }]),
                });
                continue;
            }

            if msg.role == "assistant"
                && let Some(tcs) = &msg.tool_calls
            {
                // Assistant message with tool calls
                let mut blocks = thinking_of(msg, replay_for, search);
                if let Some(text) = &msg.content
                    && !text.is_empty()
                {
                    blocks.push(ContentBlock::Text { text: text.clone() });
                }
                for tc in tcs {
                    // Anthropic requires tool_use.input to be a JSON object (dict).
                    // If arguments is empty/malformed or parses to a non-object
                    // (e.g. null, string), fall back to `{}` to avoid 400 errors (#501).
                    let input: serde_json::Value = serde_json::from_str(&tc.arguments)
                        .ok()
                        .filter(|v: &serde_json::Value| v.is_object())
                        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
                    blocks.push(ContentBlock::ToolUse {
                        id: tc.id.clone(),
                        name: tc.function_name.clone(),
                        input,
                    });
                }
                result.push(AnthropicMessage {
                    role: "assistant".to_string(),
                    content: AnthropicContent::Blocks(blocks),
                });
                continue;
            }

            if msg.role == "assistant" {
                let mut blocks = thinking_of(msg, replay_for, search);
                if !blocks.is_empty() {
                    if let Some(text) = &msg.content
                        && !text.is_empty()
                    {
                        blocks.push(ContentBlock::Text { text: text.clone() });
                    }
                    result.push(AnthropicMessage {
                        role: "assistant".to_string(),
                        content: AnthropicContent::Blocks(blocks),
                    });
                    continue;
                }
            }

            // Regular user or assistant text message
            // If images are attached (user messages with @image refs), use blocks
            if let Some(images) = &msg.images
                && !images.is_empty()
            {
                let mut blocks = Vec::new();
                // Images first (Anthropic recommends images before text)
                for img in images {
                    blocks.push(media_block(img));
                }
                // Then text
                if let Some(text) = &msg.content
                    && !text.is_empty()
                {
                    blocks.push(ContentBlock::Text { text: text.clone() });
                }
                result.push(AnthropicMessage {
                    role: msg.role.clone(),
                    content: AnthropicContent::Blocks(blocks),
                });
                continue;
            }

            result.push(AnthropicMessage {
                role: msg.role.clone(),
                content: AnthropicContent::Text(msg.content.clone().unwrap_or_default()),
            });
        }

        result
    }
}

/// `output_config`: the effort the model takes, and the schema its reply
/// must match (structured outputs, `format: json_schema`).
fn output_config(api_model: &str, settings: &crate::ModelSettings) -> Option<serde_json::Value> {
    let mut config = serde_json::Map::new();
    if let Some(effort) =
        crate::model_effort::applied(api_model, settings.reasoning_effort.as_deref())
    {
        config.insert("effort".into(), serde_json::json!(effort));
    }
    if let Some(schema) = &settings.output_schema {
        config.insert(
            "format".into(),
            serde_json::json!({ "type": "json_schema", "schema": schema }),
        );
    }
    (!config.is_empty()).then_some(serde_json::Value::Object(config))
}

// ── Web search (Claude Code's WebSearch) ────────────────────────────────

/// Anthropic's server-side search tool, the version Claude Code's
/// `WebSearch` sends.
const WEB_SEARCH_TYPE: &str = "web_search_20250305";
/// Searches the model may run in one request, as in Claude Code.
const WEB_SEARCH_MAX_USES: u32 = 8;
/// What the searching model is told: the model that called `WebSearch` is
/// waiting, so one search and a short summary.
const WEB_SEARCH_SYSTEM: &str = "You search the web on behalf of another Claude model, which \
    is waiting for the results and can search again itself. Run one search, then reply with a \
    brief summary of what it found.";

/// One `WebSearch` call on Claude: a separate request to the session's
/// model with only Anthropic's search tool, at the session's effort
/// and with no prompt caching, as Claude Code 2.1.354 sends it. The search
/// isn't forced and thinking isn't turned off: of each line's newest model
/// only Haiku 5.5 takes thinking turned off, and the others refuse a forced
/// tool too, both with a 400. It is streamed, so a long think isn't a silent
/// connection.
struct AnthropicWebSearch {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    /// The effort the session's own requests carry.
    effort: Option<&'static str>,
    /// The output cap the session's own requests carry: the search's
    /// thinking and summary count toward it.
    max_tokens: u32,
}

impl AnthropicProvider {
    /// The search for `settings`' model; `None` unless it is a Claude model.
    fn anthropic_searcher(&self, settings: &crate::ModelSettings) -> Option<AnthropicWebSearch> {
        let model = resolve_model(&settings.model).ok()?;
        model.starts_with("claude-").then(|| AnthropicWebSearch {
            client: self.client.clone(),
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            model: model.to_string(),
            effort: crate::model_effort::applied(model, settings.reasoning_effort.as_deref()),
            max_tokens: settings.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        })
    }
}

impl AnthropicWebSearch {
    fn request_body(
        &self,
        query: &str,
        allowed_domains: &[String],
        blocked_domains: &[String],
    ) -> serde_json::Value {
        let mut tool = serde_json::json!({
            "type": WEB_SEARCH_TYPE,
            "name": "web_search",
            "max_uses": WEB_SEARCH_MAX_USES,
        });
        if !allowed_domains.is_empty() {
            tool["allowed_domains"] = serde_json::json!(allowed_domains);
        }
        if !blocked_domains.is_empty() {
            tool["blocked_domains"] = serde_json::json!(blocked_domains);
        }
        let mut body = serde_json::json!({
            "model": self.model,
            "max_tokens": self.max_tokens,
            "stream": true,
            "system": WEB_SEARCH_SYSTEM,
            "messages": [{
                "role": "user",
                "content": format!("Perform a web search for the query: {query}"),
            }],
            "tools": [tool],
            "tool_choice": {"type": "auto"},
        });
        if let Some(effort) = self.effort {
            body["output_config"] = serde_json::json!({ "effort": effort });
        }
        body
    }
}

#[async_trait]
impl super::WebSearcher for AnthropicWebSearch {
    async fn search(
        &self,
        query: &str,
        allowed_domains: &[String],
        blocked_domains: &[String],
    ) -> Result<super::SearchAnswer> {
        let body = self.request_body(query, allowed_domains, blocked_domains);
        super::trace_request("anthropic web search", &body);
        let req = self
            .client
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .json(&body);
        let response = super::http::send_or_bail(req, "Anthropic web search").await?;
        Ok(search_answer(&whole_message(response).await?))
    }
}

/// A streamed reply put together as the message the API would have sent
/// whole. A stream that reports an error, or ends before `message_stop`, is
/// an error: what came may be missing results.
async fn whole_message(response: reqwest::Response) -> Result<serde_json::Value> {
    let mut message = StreamedMessage::default();
    super::stream_collector::read_sse_data(response, |data| {
        if let Ok(event) = serde_json::from_str(data) {
            message.take(&event);
        }
        message.end.is_none()
    })
    .await
    .context("The Anthropic web search was cut off")?;
    match message.end {
        Some(Ok(())) => Ok(message.message),
        Some(Err(why)) => anyhow::bail!("{why}"),
        None => anyhow::bail!("The Anthropic web search was cut off: the connection closed early"),
    }
}

/// [`whole_message`]'s state: the message so far, and how it ended.
#[derive(Default)]
struct StreamedMessage {
    message: serde_json::Value,
    end: Option<std::result::Result<(), String>>,
}

impl StreamedMessage {
    /// Take one stream event. Only text is grown by its deltas: a search's
    /// results come whole, and neither its query nor thinking is read.
    fn take(&mut self, event: &serde_json::Value) {
        match event["type"].as_str() {
            Some("message_start") => {
                self.message = event["message"].clone();
                self.message["content"] = serde_json::json!([]);
            }
            Some("content_block_start") => {
                if let Some(content) = self.message["content"].as_array_mut() {
                    content.push(event["content_block"].clone());
                }
            }
            Some("content_block_delta") => {
                let block = event["index"]
                    .as_u64()
                    .and_then(|i| self.message["content"].get_mut(i as usize));
                if let (Some(block), Some(text)) = (block, event["delta"]["text"].as_str()) {
                    let so_far = block["text"].as_str().unwrap_or_default();
                    block["text"] = format!("{so_far}{text}").into();
                }
            }
            Some("message_delta") => {
                let fields = |name: &str| event[name].as_object().into_iter().flatten();
                for (key, value) in fields("delta") {
                    self.message[key] = value.clone();
                }
                // Counts so far, which replace the first ones.
                for (key, value) in fields("usage") {
                    self.message["usage"][key] = value.clone();
                }
            }
            Some("message_stop") => self.end = Some(Ok(())),
            Some("error") => self.end = Some(Err(stream_error_message(event))),
            _ => {}
        }
    }
}

/// A search response's parts and usage. The usage is read as any call's
/// is, so the search counts toward the session's tokens, and its searches
/// (`server_tool_use.web_search_requests`) are counted too, as Claude Code
/// counts them.
fn search_answer(response: &serde_json::Value) -> super::SearchAnswer {
    let usage: AnthropicUsage =
        serde_json::from_value(response["usage"].clone()).unwrap_or_default();
    let tokens = TokenUsage {
        prompt_tokens: usage.input_tokens,
        completion_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_input_tokens,
        cache_creation_tokens: usage.cache_creation_input_tokens,
        stop_reason: response["stop_reason"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        ..Default::default()
    };
    // A declined search found nothing, which isn't the same as no results.
    let parts = if tokens.stop_reason == "refusal" {
        let details: super::Refusal =
            serde_json::from_value(response["stop_details"].clone()).unwrap_or_default();
        let area = details
            .category
            .map_or_else(String::new, |area| format!(" ({area})"));
        vec![super::SearchPart::Error(format!(
            "the model's safety checks declined the search{area}"
        ))]
    } else {
        let mut parts = search_parts(response);
        let cut_off = matches!(
            tokens.stop_reason.as_str(),
            "max_tokens" | "pause_turn" | "model_context_window_exceeded"
        );
        let searched = parts
            .iter()
            .any(|part| !matches!(part, super::SearchPart::Text(_)));
        // The search isn't forced, so there may have been none. Text alone is
        // the model's own words, which mustn't pass for results.
        if searched {
            if cut_off {
                parts.push(super::SearchPart::Error(
                    "the reply was cut off after these results".into(),
                ));
            }
            parts
        } else if cut_off {
            vec![super::SearchPart::Error(
                "the search was cut off before any results arrived; try again".into(),
            )]
        } else {
            vec![super::SearchPart::Error(
                "the model answered without searching; try again with a more specific query".into(),
            )]
        }
    };
    super::SearchAnswer {
        parts,
        context_tokens: tokens.prompt_tokens
            + tokens.cache_read_tokens
            + tokens.cache_creation_tokens,
        usage: tokens,
        web_search_requests: response["usage"]["server_tool_use"]["web_search_requests"]
            .as_i64()
            .unwrap_or(0),
    }
}

/// The text, links and errors in a search response, in order; adjacent
/// text blocks (split at each citation) are joined.
fn search_parts(response: &serde_json::Value) -> Vec<super::SearchPart> {
    use super::{SearchLink, SearchPart};
    let mut parts: Vec<SearchPart> = Vec::new();
    let blocks = response["content"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => {
                let text = block["text"].as_str().unwrap_or_default();
                match parts.last_mut() {
                    Some(SearchPart::Text(prev)) => prev.push_str(text),
                    _ => parts.push(SearchPart::Text(text.to_string())),
                }
            }
            Some("web_search_tool_result") => {
                let content = &block["content"];
                if let Some(results) = content.as_array() {
                    let links = results
                        .iter()
                        .filter(|r| r["type"] == "web_search_result")
                        .filter_map(|r| {
                            Some(SearchLink {
                                title: r["title"].as_str().unwrap_or_default().to_string(),
                                url: r["url"].as_str()?.to_string(),
                            })
                        })
                        .collect();
                    parts.push(SearchPart::Links(links));
                } else {
                    let code = content["error_code"].as_str().unwrap_or("unknown_error");
                    parts.push(SearchPart::Error(code.to_string()));
                }
            }
            _ => {}
        }
    }
    for part in &mut parts {
        if let SearchPart::Text(text) = part {
            *text = text.trim().to_string();
        }
    }
    parts.retain(|p| !matches!(p, SearchPart::Text(t) if t.is_empty()));
    parts
}

#[cfg(test)]
mod web_search_tests {
    use super::*;
    use crate::{LlmProvider, SearchLink, SearchPart};
    use axum::{Router, extract::State, http::HeaderMap, routing::post};

    /// A search response in the API's shape: the search, its results, and
    /// the summary split into two text blocks at a citation.
    const RESPONSE: &str = r#"{"id":"msg_1","type":"message","role":"assistant","content":[
        {"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"rust 2024 edition"}},
        {"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[
            {"type":"web_search_result","url":"https://blog.rust-lang.org/2025/02/20/Rust-1.85.0/","title":"Announcing Rust 1.85.0 and Rust 2024","encrypted_content":"abc","page_age":"February 20, 2025"},
            {"type":"web_search_result","url":"https://doc.rust-lang.org/edition-guide/","title":"The Edition Guide","encrypted_content":"def"}]},
        {"type":"text","text":"Rust 2024 became stable "},
        {"type":"text","text":"on February 20, 2025.","citations":[{"type":"web_search_result_location","url":"https://blog.rust-lang.org/2025/02/20/Rust-1.85.0/"}]}
    ],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":5,"server_tool_use":{"web_search_requests":1}}}"#;

    #[test]
    fn parts_join_text_and_keep_links_in_order() {
        let parts = search_parts(&serde_json::from_str(RESPONSE).unwrap());
        assert_eq!(
            parts,
            vec![
                SearchPart::Links(vec![
                    SearchLink {
                        title: "Announcing Rust 1.85.0 and Rust 2024".into(),
                        url: "https://blog.rust-lang.org/2025/02/20/Rust-1.85.0/".into(),
                    },
                    SearchLink {
                        title: "The Edition Guide".into(),
                        url: "https://doc.rust-lang.org/edition-guide/".into(),
                    },
                ]),
                SearchPart::Text("Rust 2024 became stable on February 20, 2025.".into()),
            ]
        );
    }

    #[test]
    fn answer_reads_the_usage_and_the_searches() {
        let response = serde_json::json!({"content": [], "stop_reason": "end_turn", "usage": {
            "input_tokens": 2100, "output_tokens": 240,
            "cache_read_input_tokens": 30, "cache_creation_input_tokens": 7,
            "server_tool_use": {"web_search_requests": 3}}});
        let answer = search_answer(&response);
        assert_eq!(answer.usage.prompt_tokens, 2100);
        assert_eq!(answer.usage.completion_tokens, 240);
        assert_eq!(answer.usage.cache_read_tokens, 30);
        assert_eq!(answer.usage.cache_creation_tokens, 7);
        assert_eq!(answer.usage.stop_reason, "end_turn");
        // The provider's rule: cached input counts toward the context.
        assert_eq!(answer.context_tokens, 2137);
        assert_eq!(answer.web_search_requests, 3);
        // A response without usage counts for nothing.
        let empty = search_answer(&serde_json::json!({"content": []}));
        assert_eq!(empty.usage.prompt_tokens, 0);
        assert_eq!(empty.web_search_requests, 0);
    }

    /// Words with no search behind them aren't results: the answer says the
    /// search was cut off, or that there was none.
    #[test]
    fn an_answer_without_a_search_is_an_error() {
        let text = serde_json::json!({"type": "text", "text": "I'll search for that."});
        for (stop, content, expected) in [
            ("max_tokens", serde_json::json!([text]), "cut off"),
            ("pause_turn", serde_json::json!([]), "cut off"),
            (
                "model_context_window_exceeded",
                serde_json::json!([text]),
                "cut off",
            ),
            ("end_turn", serde_json::json!([text]), "without searching"),
        ] {
            let answer =
                search_answer(&serde_json::json!({"content": content, "stop_reason": stop}));
            assert!(
                matches!(&answer.parts[..], [SearchPart::Error(why)] if why.contains(expected)),
                "{stop}: {:?}",
                answer.parts
            );
        }
        // A search that found nothing did run, and a summary cut off after
        // the results keeps them and says so.
        for (stop, parts) in [("end_turn", 2), ("max_tokens", 3)] {
            let answer = search_answer(&serde_json::json!({"stop_reason": stop, "content": [
                {"type": "web_search_tool_result", "content": []}, text]}));
            assert_eq!(answer.parts.len(), parts, "{stop}: {:?}", answer.parts);
        }
    }

    /// A declined search says so, with the area when there is one, and not
    /// that it found nothing; its tokens count.
    #[test]
    fn a_declined_search_is_an_error_not_an_empty_result() {
        for (details, expected) in [
            (
                serde_json::json!({"type": "refusal", "category": "bio", "explanation": null}),
                "the model's safety checks declined the search (bio)",
            ),
            (
                serde_json::Value::Null,
                "the model's safety checks declined the search",
            ),
        ] {
            let answer = search_answer(&serde_json::json!({
                "content": [{"type": "text", "text": "I will look"}],
                "stop_reason": "refusal", "stop_details": details,
                "usage": {"input_tokens": 12, "output_tokens": 3}}));
            assert_eq!(answer.parts, vec![SearchPart::Error(expected.into())]);
            assert_eq!(answer.usage.prompt_tokens, 12);
        }
    }

    #[test]
    fn parts_report_a_search_error() {
        let response = serde_json::json!({"content": [
            {"type": "web_search_tool_result", "tool_use_id": "s",
             "content": {"type": "web_search_tool_result_error", "error_code": "max_uses_exceeded"}},
            {"type": "text", "text": "  "}
        ]});
        assert_eq!(
            search_parts(&response),
            vec![SearchPart::Error("max_uses_exceeded".into())]
        );
        assert!(search_parts(&serde_json::json!({})).is_empty());
    }

    fn settings(model: &str) -> crate::ModelSettings {
        crate::ModelSettings::defaults_for(model, &crate::provider_catalog::ProviderType::Anthropic)
    }

    /// A search runs at the effort chosen for the session, else the model's
    /// default, with the session's output cap, and is streamed.
    #[test]
    fn a_search_carries_the_sessions_effort_and_output_cap() {
        let provider = AnthropicProvider::new("k".into(), None);
        for (chosen, sent) in [(Some("low"), "low"), (None, "medium")] {
            let mut settings = settings("claude-opus-5-6");
            settings.reasoning_effort = chosen.map(str::to_string);
            settings.max_tokens = Some(128_000);
            let searcher = provider.anthropic_searcher(&settings).unwrap();
            let body = searcher.request_body("q", &[], &[]);
            assert_eq!(body["output_config"]["effort"], sent, "{chosen:?}");
            assert_eq!(body["max_tokens"], 128_000);
            assert_eq!(body["stream"], true);
        }
    }

    #[test]
    fn only_claude_models_get_a_searcher() {
        let provider = AnthropicProvider::new("k".into(), None);
        assert!(
            provider
                .web_searcher(&settings("claude-haiku-5-5"))
                .is_some()
        );
        assert!(
            provider
                .web_searcher(&settings("claude-sonnet-5-5-1m"))
                .is_none()
        );
        assert!(provider.web_searcher(&settings("MiniMax-M2")).is_none());
    }

    type Seen = std::sync::Arc<std::sync::Mutex<Vec<(HeaderMap, serde_json::Value)>>>;

    async fn messages(
        State(seen): State<Seen>,
        headers: HeaderMap,
        body: String,
    ) -> ([(&'static str, &'static str); 1], String) {
        let body = serde_json::from_str(&body).unwrap();
        seen.lock().unwrap().push((headers, body));
        ([("content-type", "text/event-stream")], streamed(RESPONSE))
    }

    /// `response` as the API streams it: text in pieces, a search's
    /// results whole, the final usage and stop reason at the end.
    fn streamed(response: &str) -> String {
        let whole: serde_json::Value = serde_json::from_str(response).unwrap();
        let mut start = whole.clone();
        start["content"] = serde_json::json!([]);
        start["stop_reason"] = serde_json::Value::Null;
        start["usage"] = serde_json::json!({"input_tokens": 1, "output_tokens": 1});
        let mut events = vec![serde_json::json!({"type": "message_start", "message": start})];
        for (index, block) in whole["content"].as_array().unwrap().iter().enumerate() {
            let mut first = block.clone();
            let text = block["text"].as_str().unwrap_or_default();
            if block["type"] == "text" {
                first["text"] = "".into();
            }
            events.push(serde_json::json!(
                {"type": "content_block_start", "index": index, "content_block": first}));
            for piece in text.split_inclusive(' ') {
                events.push(
                    serde_json::json!({"type": "content_block_delta", "index": index,
                    "delta": {"type": "text_delta", "text": piece}}),
                );
            }
            events.push(serde_json::json!({"type": "content_block_stop", "index": index}));
        }
        events.push(serde_json::json!({"type": "message_delta",
            "delta": {"stop_reason": whole["stop_reason"]}, "usage": whole["usage"]}));
        events.push(serde_json::json!({"type": "message_stop"}));
        events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect()
    }

    /// The streamed reply reads as the whole one does: joined text, results,
    /// the stop reason and the last counts.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_streamed_search_reads_as_a_whole_one() {
        let got = whole_message(reply(streamed(RESPONSE)).await)
            .await
            .unwrap();
        let whole: serde_json::Value = serde_json::from_str(RESPONSE).unwrap();
        assert_eq!(search_parts(&got), search_parts(&whole));
        for field in ["stop_reason", "usage"] {
            for (key, value) in whole[field].as_object().into_iter().flatten() {
                assert_eq!(got[field][key], *value, "{field}.{key}");
            }
        }
        assert_eq!(got["stop_reason"], "end_turn");
    }

    /// Half a reply is no answer: an error in the stream, or one that ends
    /// early, fails the search and says why.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_stream_that_breaks_fails() {
        let whole = streamed(RESPONSE);
        let (before, _) = whole.split_once("event: message_delta").unwrap();
        let overloaded = format!(
            "{before}data: {}\n\n",
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
        );
        for (body, why) in [
            (before.to_string(), "closed early"),
            (overloaded, "Overloaded"),
        ] {
            let error = whole_message(reply(body).await).await.unwrap_err();
            assert!(format!("{error:#}").contains(why), "{error:#}");
        }
    }

    /// `body` as a response read off a socket.
    async fn reply(body: String) -> reqwest::Response {
        let app = Router::new().route("/", axum::routing::get(move || async move { body }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.ok() });
        reqwest::get(url).await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn search_sends_claude_codes_request() {
        let seen: Seen = Default::default();
        let app = Router::new()
            .route("/v1/messages", post(messages))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.ok() });

        let provider = AnthropicProvider::new("sk-ant-test".into(), Some(&url));
        let searcher = provider
            .web_searcher(&settings("claude-haiku-5-5"))
            .unwrap();
        let answer = searcher
            .search("rust 2024 edition", &["rust-lang.org".into()], &[])
            .await
            .unwrap();
        assert_eq!(answer.parts.len(), 2);
        assert_eq!(answer.usage.prompt_tokens, 10);
        assert_eq!(answer.usage.completion_tokens, 5);
        assert_eq!(answer.web_search_requests, 1);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "one request per search");
        let (headers, body) = &seen[0];
        assert_eq!(headers["x-api-key"], "sk-ant-test");
        assert_eq!(headers["anthropic-version"], ANTHROPIC_API_VERSION);
        assert_eq!(body["model"], "claude-haiku-5-5");
        assert_eq!(
            body["messages"][0]["content"],
            "Perform a web search for the query: rust 2024 edition"
        );
        // Most current models refuse a forced tool or thinking turned off.
        assert_eq!(body["tool_choice"], serde_json::json!({"type": "auto"}));
        assert!(body.get("thinking").is_none(), "{body}");
        assert_eq!(body["output_config"]["effort"], "medium");
        let tool = &body["tools"][0];
        assert_eq!(tool["type"], "web_search_20250305");
        assert_eq!(tool["max_uses"], 8);
        assert_eq!(
            tool["allowed_domains"],
            serde_json::json!(["rust-lang.org"])
        );
        assert!(tool.get("blocked_domains").is_none());
        assert_eq!(body["tools"].as_array().unwrap().len(), 1, "no other tools");
        assert!(body.get("cache_control").is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_held_to_a_schema_sends_it_as_the_output_format() {
        let mut settings = crate::ModelSettings::defaults_for(
            "claude-haiku-5-5",
            &crate::provider_catalog::ProviderType::Anthropic,
        );
        assert!(
            output_config("claude-haiku-5-5", &settings)
                .and_then(|config| config.get("format").cloned())
                .is_none()
        );
        let schema = serde_json::json!({"type": "object", "required": ["ok"]});
        settings.output_schema = Some(schema.clone());
        settings.reasoning_effort = Some("high".into());
        let config = output_config("claude-haiku-5-5", &settings).unwrap();
        assert_eq!(config["format"]["type"], "json_schema");
        assert_eq!(config["format"]["schema"], schema);
        assert_eq!(config["effort"], "high", "{config}");
    }

    /// On for Anthropic's own API, however its URL is written, off elsewhere.
    #[test]
    fn cache_diagnostics_default_to_anthropics_api() {
        let on = |url: Option<&str>| {
            AnthropicProvider::new("k".into(), url)
                .diagnostics
                .is_some()
        };
        assert!(on(None));
        assert!(on(Some("https://api.anthropic.com/")));
        assert!(!on(Some("https://gateway.example.com")));
    }

    /// The same conversation grown by a turn keeps its key; another system
    /// prompt, first message or model doesn't.
    #[test]
    fn conversation_key_follows_the_conversation() {
        let msg = |text: &str| AnthropicMessage {
            role: "user".into(),
            content: AnthropicContent::Text(text.into()),
        };
        let key = |model, system, first: &str| conversation_key(model, system, Some(&msg(first)));
        let base = key("claude-haiku-5-5", Some("sys"), "hi");
        assert_eq!(base, key("claude-haiku-5-5", Some("sys"), "hi"));
        assert_ne!(base, key("claude-haiku-5-5", Some("other"), "hi"));
        assert_ne!(base, key("claude-haiku-5-5", Some("sys"), "bye"));
        assert_ne!(base, key("claude-sonnet-5-5", Some("sys"), "hi"));
    }

    fn make_provider() -> AnthropicProvider {
        AnthropicProvider::new("fake-key".into(), None)
    }

    fn parse(events: &[serde_json::Value]) -> Vec<StreamChunk> {
        let mut parser = AnthropicChunkParser::new();
        events
            .iter()
            .flat_map(|e| parser.process_line(&e.to_string()))
            .collect()
    }

    #[test]
    fn a_thinking_block_comes_out_whole_with_its_signature() {
        use serde_json::json;
        let chunks = parse(&[
            json!({"type": "content_block_start", "index": 0,
                   "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "signature_delta", "signature": "sig"}}),
            json!({"type": "content_block_stop", "index": 0}),
        ]);
        let [StreamChunk::ThinkingBlock(block)] = &chunks[..] else {
            panic!("expected one block: {chunks:?}");
        };
        assert_eq!(block["signature"], "sig");
        assert_eq!(block["thinking"], "");
    }

    #[test]
    fn thinking_goes_back_first_to_every_claude_model() {
        let provider = AnthropicProvider::new("k".into(), None);
        let block = serde_json::json!({"type": "thinking", "thinking": "", "signature": "sig"});
        let stored = stored_thinking("claude-haiku-5-5", vec![block]).unwrap();
        let mut turn = ChatMessage::text("assistant", "done");
        turn.thinking_blocks = Some(stored);
        let messages = [turn];

        let sent =
            serde_json::to_value(provider.convert_messages(&messages, Some("claude-haiku-5-5")))
                .unwrap();
        assert_eq!(sent[0]["content"][0]["type"], "thinking");
        assert_eq!(sent[0]["content"][0]["signature"], "sig");
        assert_eq!(sent[0]["content"][1]["text"], "done");

        // Another Claude model gets it too: the API keeps it if that model
        // reads it. A one-off request, such as a summary, doesn't.
        for model in ["claude-opus-5-5", "claude-fable-5-2"] {
            let sent =
                serde_json::to_value(provider.convert_messages(&messages, Some(model))).unwrap();
            assert_eq!(sent[0]["content"][0]["signature"], "sig", "{model}");
        }
        let sent = serde_json::to_value(provider.convert_messages(&messages, None)).unwrap();
        assert_eq!(sent[0]["content"], "done");
    }

    /// A tool's images go inside its result, after the text (Read v2).
    #[test]
    fn a_tool_result_carries_its_images() {
        let p = make_provider();
        let mut result = ChatMessage::text("tool", "shot.png: an image, 40×30.");
        result.tool_call_id = Some("tc_1".into());
        result.images = Some(vec![crate::ImageData {
            media_type: "image/png".into(),
            base64: "AAAA".into(),
        }]);
        let sent = serde_json::to_value(p.convert_messages(&[result], None)).unwrap();
        let block = &sent[0]["content"][0];
        assert_eq!(block["type"], "tool_result");
        assert_eq!(block["content"][0]["text"], "shot.png: an image, 40×30.");
        assert_eq!(block["content"][1]["type"], "image");
        assert_eq!(block["content"][1]["source"]["data"], "AAAA");
    }

    /// A PDF a tool returned goes inside its result as a `document` block,
    /// as qwen-code sends one (Read v2).
    #[test]
    fn a_tool_result_carries_its_pdf_as_a_document() {
        let p = make_provider();
        let mut result = ChatMessage::text("tool", "doc.pdf: a PDF, 2 pages.");
        result.tool_call_id = Some("tc_1".into());
        result.images = Some(vec![crate::ImageData {
            media_type: crate::PDF_MEDIA_TYPE.into(),
            base64: "JVBERi0=".into(),
        }]);
        let sent = serde_json::to_value(p.convert_messages(&[result], None)).unwrap();
        let block = &sent[0]["content"][0]["content"][1];
        assert_eq!(block["type"], "document");
        assert_eq!(block["source"]["type"], "base64");
        assert_eq!(block["source"]["media_type"], "application/pdf");
        assert_eq!(block["source"]["data"], "JVBERi0=");
    }

    #[test]
    fn test_convert_skips_system_messages() {
        let p = make_provider();
        let messages = vec![
            ChatMessage::text("system", "system prompt"),
            ChatMessage::text("user", "hello"),
        ];
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].role, "user");
    }

    #[test]
    fn test_convert_tool_result_becomes_user_message() {
        let p = make_provider();
        let messages = vec![ChatMessage {
            role: "tool".into(),
            content: Some("file contents here".into()),
            tool_calls: None,
            tool_call_id: Some("tc_123".into()),
            images: None,
            reasoning: None,
            thinking_blocks: None,
        }];
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].role, "user");
        // Should be a Blocks content with ToolResult
        match &converted[0].content {
            AnthropicContent::Blocks(blocks) => {
                assert_eq!(blocks.len(), 1);
                match &blocks[0] {
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                    } => {
                        assert_eq!(tool_use_id, "tc_123");
                        assert!(
                            matches!(content, AnthropicContent::Text(t) if t == "file contents here")
                        );
                    }
                    _ => panic!("Expected ToolResult block"),
                }
            }
            _ => panic!("Expected Blocks content"),
        }
    }

    #[test]
    fn test_convert_assistant_with_tool_calls() {
        let p = make_provider();
        let messages = vec![ChatMessage {
            role: "assistant".into(),
            content: Some("Let me check.".into()),
            tool_calls: Some(vec![ToolCall {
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
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].role, "assistant");
        match &converted[0].content {
            AnthropicContent::Blocks(blocks) => {
                assert_eq!(blocks.len(), 2); // text + tool_use
            }
            _ => panic!("Expected Blocks content for assistant with tool calls"),
        }
    }

    #[test]
    fn test_convert_plain_user_message() {
        let p = make_provider();
        let messages = vec![ChatMessage::text("user", "explain this code")];
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].role, "user");
        match &converted[0].content {
            AnthropicContent::Text(t) => assert_eq!(t, "explain this code"),
            _ => panic!("Expected Text content"),
        }
    }

    #[test]
    fn test_convert_empty_content_becomes_empty_string() {
        let p = make_provider();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: None,
            tool_calls: None,
            tool_call_id: None,
            images: None,
            reasoning: None,
            thinking_blocks: None,
        }];
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        match &converted[0].content {
            AnthropicContent::Text(t) => assert_eq!(t, ""),
            _ => panic!("Expected Text content"),
        }
    }

    #[test]
    fn test_convert_assistant_tool_calls_without_text() {
        let p = make_provider();
        let messages = vec![ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![ToolCall {
                id: "tc_2".into(),
                function_name: "Bash".into(),
                arguments: r#"{"command":"cargo test"}"#.into(),
                thought_signature: None,
            }]),
            tool_call_id: None,
            images: None,
            reasoning: None,
            thinking_blocks: None,
        }];
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        match &converted[0].content {
            AnthropicContent::Blocks(blocks) => {
                // Should have only the tool_use block, no empty text block
                assert_eq!(blocks.len(), 1);
                match &blocks[0] {
                    ContentBlock::ToolUse { name, .. } => assert_eq!(name, "Bash"),
                    _ => panic!("Expected ToolUse block"),
                }
            }
            _ => panic!("Expected Blocks content"),
        }
    }

    /// Regression: tool_use.input must always be a dict, never null (#501).
    #[test]
    fn test_convert_tool_use_input_always_dict() {
        let p = make_provider();

        // Case 1: empty string arguments
        // Case 2: null JSON
        // Case 3: JSON string (not object)
        // Case 4: valid object (should pass through)
        let cases = [
            ("".to_string(), serde_json::json!({})),
            ("null".to_string(), serde_json::json!({})),
            ("\"just a string\"".to_string(), serde_json::json!({})),
            ("42".to_string(), serde_json::json!({})),
            (
                r#"{"file":"main.rs"}"#.to_string(),
                serde_json::json!({"file": "main.rs"}),
            ),
        ];

        for (i, (args, expected)) in cases.iter().enumerate() {
            let messages = vec![ChatMessage {
                role: "assistant".into(),
                content: None,
                tool_calls: Some(vec![ToolCall {
                    id: format!("tc_{i}"),
                    function_name: "TestTool".into(),
                    arguments: args.clone(),
                    thought_signature: None,
                }]),
                tool_call_id: None,
                images: None,
                reasoning: None,
                thinking_blocks: None,
            }];
            let converted = p.convert_messages(&messages, None);
            match &converted[0].content {
                AnthropicContent::Blocks(blocks) => match &blocks[0] {
                    ContentBlock::ToolUse { input, .. } => {
                        assert!(
                            input.is_object(),
                            "Case {i} (args={args:?}): input must be an object, got {input}"
                        );
                        assert_eq!(input, expected, "Case {i} (args={args:?})");
                    }
                    _ => panic!("Case {i}: expected ToolUse block"),
                },
                _ => panic!("Case {i}: expected Blocks content"),
            }
        }
    }

    #[test]
    fn test_convert_full_conversation_ordering() {
        let p = make_provider();
        let messages = vec![
            ChatMessage::text("system", "sys"),
            ChatMessage::text("user", "hi"),
            ChatMessage::text("assistant", "hello!"),
            ChatMessage::text("user", "bye"),
        ];
        let converted = p.convert_messages(&messages, None);
        // System is skipped, so 3 messages
        assert_eq!(converted.len(), 3);
        assert_eq!(converted[0].role, "user");
        assert_eq!(converted[1].role, "assistant");
        assert_eq!(converted[2].role, "user");
    }

    #[test]
    fn test_convert_user_message_with_images() {
        let p = make_provider();
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: Some("What is in this image?".into()),
            tool_calls: None,
            tool_call_id: None,
            images: Some(vec![super::super::ImageData {
                media_type: "image/png".into(),
                base64: "iVBORw0KGgo=".into(),
            }]),
            reasoning: None,
            thinking_blocks: None,
        }];
        let converted = p.convert_messages(&messages, None);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].role, "user");
        match &converted[0].content {
            AnthropicContent::Blocks(blocks) => {
                // Image block + text block
                assert_eq!(blocks.len(), 2);
                match &blocks[0] {
                    ContentBlock::Image { source } => {
                        assert_eq!(source.source_type, "base64");
                        assert_eq!(source.media_type, "image/png");
                    }
                    _ => panic!("Expected Image block first"),
                }
                match &blocks[1] {
                    ContentBlock::Text { text } => {
                        assert_eq!(text, "What is in this image?");
                    }
                    _ => panic!("Expected Text block second"),
                }
            }
            _ => panic!("Expected Blocks content for message with images"),
        }
    }

    #[test]
    fn test_build_cached_system() {
        let result = AnthropicProvider::build_cached_system("You are a helpful assistant.");
        let arr = result.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["type"], "text");
        assert_eq!(arr[0]["text"], "You are a helpful assistant.");
        assert_eq!(arr[0]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn test_build_cached_tools_marks_last() {
        let tools = vec![
            ToolDefinition {
                name: "Read".into(),
                description: "Read a file".into(),
                parameters: serde_json::json!({"type": "object"}),
            },
            ToolDefinition {
                name: "Write".into(),
                description: "Write a file".into(),
                parameters: serde_json::json!({"type": "object"}),
            },
        ];
        let cached = AnthropicProvider::build_cached_tools(&tools);
        assert_eq!(cached.len(), 2);

        // First tool: no cache_control
        assert!(cached[0].get("cache_control").is_none());
        assert_eq!(cached[0]["name"], "Read");

        // Last tool: has cache_control
        assert_eq!(cached[1]["cache_control"]["type"], "ephemeral");
        assert_eq!(cached[1]["name"], "Write");
    }

    #[test]
    fn test_build_cached_tools_empty() {
        let cached = AnthropicProvider::build_cached_tools(&[]);
        assert!(cached.is_empty());
    }

    #[test]
    fn test_build_cached_tools_single() {
        let tools = vec![ToolDefinition {
            name: "Bash".into(),
            description: "Run a command".into(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let cached = AnthropicProvider::build_cached_tools(&tools);
        assert_eq!(cached.len(), 1);
        // Single tool should have cache_control (it's both first and last)
        assert_eq!(cached[0]["cache_control"]["type"], "ephemeral");
    }

    // ── Message breakpoint ─────────────────────────────────

    fn cached_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
        let p = make_provider();
        AnthropicProvider::build_cached_messages(&p.convert_messages(messages, None)).unwrap()
    }

    fn tool_result(id: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(id.into()),
            images: None,
            reasoning: None,
            thinking_blocks: None,
        }
    }

    /// Count `cache_control` markers anywhere in the messages.
    fn breakpoints(msgs: &[serde_json::Value]) -> usize {
        serde_json::to_string(msgs)
            .unwrap()
            .matches("cache_control")
            .count()
    }

    #[test]
    fn test_cached_messages_text_marks_last_block_of_last_message() {
        let msgs = cached_messages(&[
            ChatMessage::text("system", "sys"),
            ChatMessage::text("user", "first"),
            ChatMessage::text("assistant", "reply"),
            ChatMessage::text("user", "second"),
        ]);
        assert_eq!(msgs.len(), 3);
        // Earlier messages stay plain strings with no marker.
        assert_eq!(msgs[0]["content"], "first");
        assert_eq!(msgs[1]["content"], "reply");
        // The last one becomes a text block carrying the marker.
        let blocks = msgs[2]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "second");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(breakpoints(&msgs), 1);
    }

    #[test]
    fn test_cached_messages_tool_result_marks_the_tool_result_block() {
        let msgs = cached_messages(&[
            ChatMessage::text("user", "run it"),
            tool_result("tc_1", "output"),
        ]);
        let blocks = msgs[1]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "tc_1");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(breakpoints(&msgs), 1);
    }

    #[test]
    fn test_cached_messages_marks_only_the_last_block_of_several() {
        let image = crate::ImageData {
            media_type: "image/png".into(),
            base64: "AAAA".into(),
        };
        let mut user = ChatMessage::text("user", "look");
        user.images = Some(vec![image]);
        let msgs = cached_messages(&[user]);
        let blocks = msgs[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].get("cache_control").is_none());
        assert_eq!(blocks[1]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn test_cached_messages_assistant_tool_use_is_marked() {
        let mut asst = ChatMessage::text("assistant", "");
        asst.content = None;
        asst.tool_calls = Some(vec![ToolCall {
            id: "tc_1".into(),
            function_name: "Read".into(),
            arguments: "{}".into(),
            thought_signature: None,
        }]);
        let msgs = cached_messages(&[ChatMessage::text("user", "go"), asst]);
        let blocks = msgs[1]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "tool_use");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn test_cached_messages_leaves_empty_message_alone() {
        // Empty string body: an empty text block can't be cached.
        let msgs = cached_messages(&[ChatMessage::text("user", "")]);
        assert_eq!(msgs[0]["content"], "");
        assert_eq!(breakpoints(&msgs), 0);

        // No content blocks at all.
        let empty = AnthropicMessage {
            role: "assistant".into(),
            content: AnthropicContent::Blocks(vec![]),
        };
        let msgs = AnthropicProvider::build_cached_messages(&[empty]).unwrap();
        assert!(msgs[0]["content"].as_array().unwrap().is_empty());
        assert_eq!(breakpoints(&msgs), 0);

        // No messages at all.
        assert!(
            AnthropicProvider::build_cached_messages(&[])
                .unwrap()
                .is_empty()
        );
    }

    // ── Extended context (1M) tests ────────────────────────

    #[test]
    fn a_current_model_resolves_to_itself_and_a_1m_name_is_refused() {
        assert_eq!(
            resolve_model("claude-sonnet-5-5").unwrap(),
            "claude-sonnet-5-5"
        );
        let refused = resolve_model("claude-sonnet-5-5-1m")
            .unwrap_err()
            .to_string();
        assert!(refused.contains("Use claude-sonnet-5-5."), "{refused}");
    }

    // ── SSE StreamEvent deserialization tests ──────────────────

    #[test]
    fn stream_event_deserializes_content_block_delta() {
        let json = r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}"#;
        let event: StreamEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.event_type, "content_block_delta");
        assert_eq!(event.index, Some(0));
        let delta = event.delta.unwrap();
        assert_eq!(delta.delta_type.as_deref(), Some("text_delta"));
        assert_eq!(delta.text.as_deref(), Some("hello"));
    }

    #[test]
    fn stream_event_deserializes_message_start_with_usage() {
        let json =
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#;
        let event: StreamEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.event_type, "message_start");
        let message = event.message.unwrap();
        let usage = message.usage.unwrap();
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 0);
    }

    #[test]
    fn stream_event_deserializes_message_delta_with_stop_reason() {
        let json = r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":0,"output_tokens":25}}"#;
        let event: StreamEvent = serde_json::from_str(json).unwrap();
        assert_eq!(event.event_type, "message_delta");
        let delta = event.delta.unwrap();
        assert_eq!(delta.stop_reason.as_deref(), Some("end_turn"));
        let usage = event.usage.unwrap();
        assert_eq!(usage.output_tokens, 25);
    }

    #[test]
    fn stream_event_unknown_type_deserializes_gracefully() {
        let json = r#"{"type":"ping"}"#;
        let result = serde_json::from_str::<StreamEvent>(json);
        // Should not error — unknown event types are valid in the SSE protocol
        assert!(result.is_ok());
        let event = result.unwrap();
        assert_eq!(event.event_type, "ping");
        assert!(event.delta.is_none());
        assert!(event.message.is_none());
    }

    #[test]
    fn stream_event_missing_delta_field() {
        // A content_block_delta event with no "delta" key — should parse
        // but delta will be None (all fields have #[serde(default)])
        let json = r#"{"type":"content_block_delta","index":0}"#;
        let result = serde_json::from_str::<StreamEvent>(json);
        assert!(result.is_ok());
        let event = result.unwrap();
        assert_eq!(event.event_type, "content_block_delta");
        assert!(event.delta.is_none());
    }

    // ── Models API: Claude line selection ───────────────────

    fn entry(id: &str, line: Option<&str>, created_at: Option<&str>) -> ModelsListEntry {
        ModelsListEntry {
            id: id.to_string(),
            display_name: None,
            created_at: created_at.map(str::to_string),
            line: line.map(str::to_string),
            lifecycle: Some("active".to_string()),
            capabilities: serde_json::Value::Null,
        }
    }

    #[test]
    fn latest_by_line_picks_newest_created_at_per_line() {
        let entries = vec![
            entry(
                "claude-haiku-4-5-20251001",
                Some("haiku"),
                Some("2025-10-15T00:00:00Z"),
            ),
            entry(
                "claude-sonnet-5-5",
                Some("sonnet"),
                Some("2026-09-21T00:00:00Z"),
            ),
            entry(
                "claude-haiku-5-5",
                Some("haiku"),
                Some("2026-09-21T00:00:00Z"),
            ),
            entry(
                "claude-sonnet-5",
                Some("sonnet"),
                Some("2026-05-12T00:00:00Z"),
            ),
            entry(
                "claude-opus-4-6",
                Some("opus"),
                Some("2026-02-05T00:00:00Z"),
            ),
            entry(
                "claude-opus-5-5",
                Some("opus"),
                Some("2026-09-21T00:00:00Z"),
            ),
        ];
        let ids = latest_by_line(&entries);
        assert_eq!(ids[&ClaudeLine::Haiku], "claude-haiku-5-5");
        assert_eq!(ids[&ClaudeLine::Sonnet], "claude-sonnet-5-5");
        assert_eq!(ids[&ClaudeLine::Opus], "claude-opus-5-5");
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn latest_by_line_ignores_null_unknown_and_retired() {
        let mut retired = entry(
            "claude-sonnet-9",
            Some("sonnet"),
            Some("2027-01-01T00:00:00Z"),
        );
        retired.lifecycle = Some("retired".to_string());
        let entries = vec![
            // A line Koda doesn't offer.
            entry(
                "claude-mythos-5",
                Some("mythos"),
                Some("2026-10-01T00:00:00Z"),
            ),
            // `line: null`, even though it is the newest of all.
            entry(
                "claude-3-7-sonnet-20250219",
                None,
                Some("2026-12-01T00:00:00Z"),
            ),
            entry(
                "claude-sonnet-5-5",
                Some("sonnet"),
                Some("2026-09-21T00:00:00Z"),
            ),
            retired,
        ];
        let ids = latest_by_line(&entries);
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[&ClaudeLine::Sonnet], "claude-sonnet-5-5");
    }

    #[test]
    fn latest_by_line_tie_keeps_the_first_listed() {
        // The API lists newest first; on equal timestamps the first wins.
        let entries = vec![
            entry(
                "claude-opus-5-5",
                Some("opus"),
                Some("2026-09-21T00:00:00Z"),
            ),
            entry(
                "claude-opus-5-5-20260921",
                Some("opus"),
                Some("2026-09-21T00:00:00Z"),
            ),
        ];
        assert_eq!(
            latest_by_line(&entries)[&ClaudeLine::Opus],
            "claude-opus-5-5"
        );
    }

    #[test]
    fn latest_by_line_missing_created_at_counts_as_oldest() {
        let entries = vec![
            entry("claude-haiku-undated", Some("haiku"), None),
            entry(
                "claude-haiku-5-5",
                Some("haiku"),
                Some("2026-09-21T00:00:00Z"),
            ),
        ];
        assert_eq!(
            latest_by_line(&entries)[&ClaudeLine::Haiku],
            "claude-haiku-5-5"
        );
        // Alone, an undated entry still answers for its line.
        let only = vec![entry("claude-haiku-undated", Some("haiku"), None)];
        assert_eq!(
            latest_by_line(&only)[&ClaudeLine::Haiku],
            "claude-haiku-undated"
        );
        assert!(latest_by_line(&[]).is_empty());
    }

    #[test]
    fn models_list_entry_parses_the_documented_shape() {
        let json = r#"{"type":"model","id":"claude-haiku-5-5","display_name":"Claude Haiku 5.5","created_at":"2026-09-21T00:00:00Z","line":"haiku","lifecycle":"active","deprecated_at":null,"retires_at":null,"max_input_tokens":1000000,"max_tokens":128000,"capabilities":{"image_input":{"supported":true}}}"#;
        let e: ModelsListEntry = serde_json::from_str(json).unwrap();
        assert_eq!(e.id, "claude-haiku-5-5");
        assert_eq!(e.line.as_deref(), Some("haiku"));
        assert_eq!(e.created_at.as_deref(), Some("2026-09-21T00:00:00Z"));
        assert_eq!(e.lifecycle.as_deref(), Some("active"));

        // The pre-2026 shape without `line` / `lifecycle` still parses.
        let old = r#"{"type":"model","id":"claude-sonnet-4-6","display_name":"Claude Sonnet 4.6","created_at":"2026-02-19T00:00:00Z"}"#;
        let e: ModelsListEntry = serde_json::from_str(old).unwrap();
        assert!(e.line.is_none());
        assert!(e.lifecycle.is_none());
        assert_eq!(e.effort_levels(), None);

        // `xhigh` is documented as nullable, and a level Koda doesn't know
        // is passed over.
        let efforts = r#"{"id":"claude-opus-9","capabilities":{"effort":{"supported":true,"max":{"supported":false},"xhigh":null,"high":{"supported":true},"medium":{"supported":true},"low":{"supported":true},"ultra":{"supported":true}}}}"#;
        let e: ModelsListEntry = serde_json::from_str(efforts).unwrap();
        assert_eq!(e.effort_levels(), Some(vec!["low", "medium", "high"]));
        let none = r#"{"id":"claude-opus-9","capabilities":{"effort":{"supported":false,"low":{"supported":false}}}}"#;
        let e: ModelsListEntry = serde_json::from_str(none).unwrap();
        assert_eq!(e.effort_levels(), Some(vec![]), "takes none");
    }

    mod models_api {
        //! `GET /v1/models` and `GET /v1/models/{id}` against a loopback
        //! axum server, the `http.rs` test pattern: no live key, no network.
        //! Multi-thread flavor because the server is `tokio::spawn`ed.

        use super::super::*;
        use crate::model_alias::{ClaudeLine, LiveClaudeIds, pinned, resolve_with};
        use axum::Router;
        use axum::extract::{Path, State};
        use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use std::sync::{Arc, Mutex};
        use tokio_util::sync::CancellationToken;

        #[derive(Clone)]
        struct Fixture {
            list: (u16, &'static str),
            detail: (u16, &'static str),
            /// Headers of every request, in order.
            seen: Arc<Mutex<Vec<HeaderMap>>>,
        }

        async fn list(State(f): State<Fixture>, headers: HeaderMap) -> impl IntoResponse {
            f.seen.lock().unwrap().push(headers);
            (
                StatusCode::from_u16(f.list.0).unwrap(),
                [(CONTENT_TYPE, "application/json")],
                f.list.1,
            )
        }

        async fn detail(
            State(f): State<Fixture>,
            Path(_id): Path<String>,
            headers: HeaderMap,
        ) -> impl IntoResponse {
            f.seen.lock().unwrap().push(headers);
            (
                StatusCode::from_u16(f.detail.0).unwrap(),
                [(CONTENT_TYPE, "application/json")],
                f.detail.1,
            )
        }

        async fn spawn(
            list_resp: (u16, &'static str),
            detail_resp: (u16, &'static str),
        ) -> (AnthropicProvider, Fixture, CancellationToken) {
            let fixture = Fixture {
                list: list_resp,
                detail: detail_resp,
                seen: Arc::new(Mutex::new(Vec::new())),
            };
            let app = Router::new()
                .route("/v1/models", get(list))
                .route("/v1/models/{id}", get(detail))
                .with_state(fixture.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let ct = CancellationToken::new();
            let ct_server = ct.clone();
            tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move { ct_server.cancelled_owned().await })
                    .await
                    .ok();
            });
            let provider = AnthropicProvider::new("sk-ant-test".to_string(), Some(&url));
            (provider, fixture, ct)
        }

        /// A page in the documented shape. `claude-sonnet-7` is invented so
        /// the tests can tell an API answer from the pinned table.
        const LIST: &str = r#"{"data":[
            {"type":"model","id":"claude-fable-5-1","display_name":"Claude Fable 5.1","created_at":"2026-10-01T00:00:00Z","line":"fable","lifecycle":"active","max_input_tokens":1000000,"max_tokens":128000},
            {"type":"model","id":"claude-opus-5-5","display_name":"Claude Opus 5.5","created_at":"2026-09-21T00:00:00Z","line":"opus","lifecycle":"active","max_input_tokens":1000000,"max_tokens":128000},
            {"type":"model","id":"claude-sonnet-7","display_name":"Claude Sonnet 7","created_at":"2026-09-21T00:00:00Z","line":"sonnet","lifecycle":"active","max_input_tokens":1000000,"max_tokens":128000,"capabilities":{"effort":{"supported":true,"low":{"supported":true},"medium":{"supported":true},"high":{"supported":true},"xhigh":{"supported":true},"max":{"supported":true}}}},
            {"type":"model","id":"claude-sonnet-5-5","display_name":"Claude Sonnet 5.5","created_at":"2026-06-21T00:00:00Z","line":"sonnet","lifecycle":"active","max_input_tokens":1000000,"max_tokens":128000},
            {"type":"model","id":"claude-haiku-5-5","display_name":"Claude Haiku 5.5","created_at":"2026-09-21T00:00:00Z","line":"haiku","lifecycle":"active","max_input_tokens":1000000,"max_tokens":128000},
            {"type":"model","id":"claude-haiku-4-5-20251001","display_name":"Claude Haiku 4.5","created_at":"2025-10-15T00:00:00Z","line":"haiku","lifecycle":"active","max_input_tokens":200000,"max_tokens":64000},
            {"type":"model","id":"claude-3-7-sonnet-20250219","display_name":"Claude Sonnet 3.7","created_at":"2025-02-24T00:00:00Z","line":null,"lifecycle":"deprecated","max_input_tokens":200000,"max_tokens":64000}
        ],"has_more":false,"first_id":"claude-fable-5-1","last_id":"claude-3-7-sonnet-20250219"}"#;

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn latest_claude_ids_takes_the_newest_per_line() {
            let (provider, fixture, ct) = spawn((200, LIST), (404, "{}")).await;
            let ids = provider.latest_claude_ids().await.expect("ok");
            assert_eq!(ids[&ClaudeLine::Haiku], "claude-haiku-5-5");
            assert_eq!(ids[&ClaudeLine::Sonnet], "claude-sonnet-7");
            assert_eq!(ids[&ClaudeLine::Opus], "claude-opus-5-5");
            assert_eq!(ids[&ClaudeLine::Fable], "claude-fable-5-1");
            assert_eq!(ids.len(), 4);
            // One request, carrying the key and the version Koda sends everywhere.
            let seen = fixture.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            let version = seen[0].get("anthropic-version").unwrap().to_str().unwrap();
            assert_eq!(version, ANTHROPIC_API_VERSION);
            let key = seen[0].get("x-api-key").unwrap().to_str().unwrap();
            assert_eq!(key, "sk-ant-test");
            drop(seen);
            ct.cancel();
        }

        /// The answer also says each listed model's line, as the API reports
        /// it: an older Haiku is a Haiku, an unlined model has none.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn claude_lines_knows_each_models_line() {
            let (provider, _fixture, ct) = spawn((200, LIST), (404, "{}")).await;
            let lines = provider.claude_lines().await.expect("ok");
            assert_eq!(lines.newest[&ClaudeLine::Haiku], "claude-haiku-5-5");
            assert_eq!(
                lines.line_of["claude-haiku-4-5-20251001"],
                ClaudeLine::Haiku
            );
            assert_eq!(lines.line_of["claude-sonnet-5-5"], ClaudeLine::Sonnet);
            assert!(!lines.line_of.contains_key("claude-3-7-sonnet-20250219"));
            // The one entry that gives its effort levels.
            assert_eq!(
                lines.efforts,
                HashMap::from([(
                    "claude-sonnet-7".to_string(),
                    vec!["low", "medium", "high", "xhigh", "max"]
                )])
            );
            ct.cancel();
        }

        /// `/provider` offers the newest model of each line, in line order,
        /// not every model the API lists: no older Haiku, no unlined model.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn list_models_offers_only_the_newest_per_line() {
            let (provider, _fixture, ct) = spawn((200, LIST), (404, "{}")).await;
            let ids: Vec<String> = provider
                .list_models()
                .await
                .expect("ok")
                .into_iter()
                .map(|m| m.id)
                .collect();
            assert_eq!(
                ids,
                [
                    "claude-haiku-5-5",
                    "claude-sonnet-7",
                    "claude-opus-5-5",
                    "claude-fable-5-1"
                ]
            );
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn latest_claude_ids_fails_on_http_error() {
            let (provider, _fixture, ct) = spawn((500, r#"{"error":"boom"}"#), (404, "{}")).await;
            let err = provider.latest_claude_ids().await.unwrap_err();
            assert!(format!("{err:#}").contains("500"), "{err:#}");
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn latest_claude_ids_names_a_bad_key() {
            let (provider, _fixture, ct) = spawn(
                (401, r#"{"error":{"type":"authentication_error"}}"#),
                (404, "{}"),
            )
            .await;
            let err = provider.latest_claude_ids().await.unwrap_err();
            assert!(format!("{err:#}").contains("Invalid API key"), "{err:#}");
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn live_ids_from_the_api_resolve_the_aliases() {
            let (provider, _fixture, ct) = spawn((200, LIST), (404, "{}")).await;
            let cache = LiveClaudeIds::new();
            let ids = cache
                .get_or_fetch(|| provider.latest_claude_ids())
                .await
                .expect("live ids");
            assert_eq!(
                resolve_with("claude-sonnet", Some(ids)).unwrap().model_id,
                "claude-sonnet-7"
            );
            assert_eq!(
                resolve_with("claude-haiku", Some(ids)).unwrap().model_id,
                "claude-haiku-5-5"
            );
            assert_eq!(
                resolve_with("claude-opus", Some(ids)).unwrap().model_id,
                "claude-opus-5-5"
            );
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn api_failure_falls_back_to_the_pinned_ids() {
            let (provider, fixture, ct) = spawn((503, "overloaded"), (404, "{}")).await;
            let cache = LiveClaudeIds::new();
            assert!(
                cache
                    .get_or_fetch(|| provider.latest_claude_ids())
                    .await
                    .is_none()
            );
            // A second use does not ask the API again.
            assert!(
                cache
                    .get_or_fetch(|| provider.latest_claude_ids())
                    .await
                    .is_none()
            );
            assert_eq!(fixture.seen.lock().unwrap().len(), 1);
            for alias in pinned() {
                assert_eq!(
                    resolve_with(alias.alias, cache.get()).unwrap().model_id,
                    alias.model_id,
                    "{} falls back to its pinned id",
                    alias.alias
                );
            }
            ct.cancel();
        }

        // ── Models API: capabilities ────────────────────────────

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn model_capabilities_reads_max_input_tokens_and_max_tokens() {
            let detail = r#"{"type":"model","id":"claude-sonnet-5-5","display_name":"Claude Sonnet 5.5","created_at":"2026-06-21T00:00:00Z","line":"sonnet","max_input_tokens":1000000,"max_tokens":128000}"#;
            let (provider, fixture, ct) = spawn((200, "{}"), (200, detail)).await;
            let caps = provider
                .model_capabilities("claude-sonnet-5-5")
                .await
                .unwrap();
            assert_eq!(caps.context_window, Some(1_000_000));
            assert_eq!(caps.max_output_tokens, Some(128_000));
            let seen = fixture.seen.lock().unwrap();
            let version = seen[0].get("anthropic-version").unwrap().to_str().unwrap();
            assert_eq!(version, ANTHROPIC_API_VERSION);
            drop(seen);
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn model_capabilities_treats_zero_null_and_old_names_as_unknown() {
            // `0` is the docs' placeholder, `null` is documented, and
            // `context_window` / `max_output_tokens` never existed.
            let detail = r#"{"type":"model","id":"claude-sonnet-5-5","max_input_tokens":0,"max_tokens":null,"context_window":200000,"max_output_tokens":64000}"#;
            let (provider, _fixture, ct) = spawn((200, "{}"), (200, detail)).await;
            let caps = provider
                .model_capabilities("claude-sonnet-5-5")
                .await
                .unwrap();
            assert_eq!(caps.context_window, None);
            assert_eq!(caps.max_output_tokens, None);
            ct.cancel();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn model_capabilities_is_empty_when_the_model_is_unknown() {
            let (provider, _fixture, ct) = spawn(
                (200, "{}"),
                (404, r#"{"error":{"type":"not_found_error"}}"#),
            )
            .await;
            let caps = provider
                .model_capabilities("claude-no-such-model")
                .await
                .unwrap();
            assert_eq!(caps.context_window, None);
            assert_eq!(caps.max_output_tokens, None);
            ct.cancel();
        }
    }
}
