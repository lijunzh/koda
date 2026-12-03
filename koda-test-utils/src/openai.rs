//! A scripted OpenAI-compatible model, for tests that run Koda against a
//! real HTTP server: replies built from streamed chunks, a server that plays
//! them in order, and what it was sent. One copy, as Codex's
//! `core_test_support::responses` is, in place of one per test file.
//!
//! ```rust,ignore
//! use koda_test_utils::openai::{model, text, tool_call, chat_requests};
//!
//! let server = model(vec![tool_call("call_1", "Read", json!({"file_path": "a"})), text("Done.")]).await;
//! // … run Koda against `server.url()` …
//! assert_eq!(chat_requests(&server).await.len(), 2);
//! ```

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::network::{FakeLlmServer, Request, ResponseTemplate};

/// A streamed reply made of `chunks`, ended by `[DONE]`.
pub fn sse(chunks: &[Value]) -> ResponseTemplate {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body)
}

/// The line every compaction summary request carries, at the start of
/// its instruction.
pub const SUMMARY_INSTRUCTION: &str = "CRITICAL: Respond with TEXT ONLY. Do NOT call any tools.";

/// Whether `body`, a chat request, asks for a compaction summary. The
/// summary goes as the conversation with the instruction after it, streamed
/// like any turn, or after a context overflow as one message of text; the
/// instruction is in both.
pub fn is_summary_request(body: &Value) -> bool {
    body["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|m| {
            m["content"]
                .as_str()
                .is_some_and(|text| text.contains(SUMMARY_INSTRUCTION))
        })
    })
}

/// A summary reply to `body`, `prompt` tokens in and `completion` out:
/// streamed when the request streams, else one JSON reply.
pub fn summary_reply(body: &Value, text: &str, prompt: u32, completion: u32) -> ResponseTemplate {
    if body["stream"] == json!(true) {
        return sse(&[
            json!({"choices": [{"delta": {"content": text}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
            usage(prompt, completion),
        ]);
    }
    ResponseTemplate::new(200)
        .insert_header("content-type", "application/json")
        .set_body_string(
            json!({
                "id": "c", "object": "chat.completion", "model": "stub",
                "choices": [{"index": 0, "finish_reason": "stop",
                             "message": {"role": "assistant", "content": text}}],
                "usage": {"prompt_tokens": prompt, "completion_tokens": completion},
            })
            .to_string(),
        )
}

/// Whether `body`, a chat request, is a sub-agent's: it offers tools, and
/// `InvokeAgent` isn't among them (a sub-agent can't start one; the main
/// agent always can). A sub-agent streams like the main agent, so this is
/// how a stub tells their calls apart.
pub fn is_sub_agent_request(body: &Value) -> bool {
    body["tools"].as_array().is_some_and(|tools| {
        !tools.is_empty()
            && !tools
                .iter()
                .any(|t| t["function"]["name"] == "InvokeAgent" || t["name"] == "InvokeAgent")
    })
}

/// `message`, an assistant message as a non-streamed reply carries it
/// (`content` and/or `tool_calls`), as a streamed reply.
pub fn sse_message(message: &Value, prompt: u32, completion: u32) -> ResponseTemplate {
    let mut chunks = Vec::new();
    if let Some(text) = message["content"].as_str() {
        chunks.push(json!({"choices": [{"delta": {"content": text}}]}));
    }
    let calls = message["tool_calls"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for (index, call) in calls.iter().enumerate() {
        chunks.push(json!({"choices": [{"delta": {"tool_calls": [{
            "index": index,
            "id": call["id"],
            "type": "function",
            "function": {
                "name": call["function"]["name"],
                "arguments": call["function"]["arguments"],
            },
        }]}}]}));
    }
    let finish = if calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    chunks.push(json!({"choices": [{"delta": {}, "finish_reason": finish}]}));
    chunks.push(usage(prompt, completion));
    sse(&chunks)
}

/// The usage chunk a stream ends with.
pub fn usage(prompt: u32, completion: u32) -> Value {
    json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": completion}})
}

/// A streamed text reply in one delta: 200 tokens in, 20 out.
pub fn text(reply: &str) -> ResponseTemplate {
    text_in(&[reply])
}

/// A streamed text reply in `pieces`, one delta each.
pub fn text_in(pieces: &[&str]) -> ResponseTemplate {
    let mut chunks: Vec<Value> = pieces
        .iter()
        .map(|p| json!({"choices": [{"delta": {"content": p}}]}))
        .collect();
    chunks.push(json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}));
    chunks.push(usage(200, 20));
    sse(&chunks)
}

/// A streamed reply that calls one tool: 100 tokens in, 10 out.
pub fn tool_call(id: &str, name: &str, args: Value) -> ResponseTemplate {
    tool_calls(&[(id, name, args)])
}

/// A streamed reply that calls several tools at once.
pub fn tool_calls(calls: &[(&str, &str, Value)]) -> ResponseTemplate {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, (id, name, args))| {
            json!({
                "index": index,
                "id": id,
                "type": "function",
                "function": {"name": name, "arguments": args.to_string()},
            })
        })
        .collect();
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": calls}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
        usage(100, 10),
    ])
}

/// A model server that answers each chat request with the next of
/// `replies`, then with "(no more replies)".
pub async fn model(replies: Vec<ResponseTemplate>) -> FakeLlmServer {
    let server = FakeLlmServer::spawn().await;
    let queue = Mutex::new(VecDeque::from(replies));
    server
        .mount_fn("POST", r".*/chat/completions$", move |_| {
            queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| text("(no more replies)"))
        })
        .await;
    server
}

/// The chat requests `server` received, as JSON, in order.
pub async fn chat_requests(server: &FakeLlmServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .iter()
        .filter(|r: &&Request| r.url.path().ends_with("/chat/completions"))
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}
