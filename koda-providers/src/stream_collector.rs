//! Shared SSE stream collection for LLM providers.
//!
//! All three providers (Anthropic, Gemini, OpenAI-compat) follow the same
//! structural pattern for streaming:
//!
//! 1. Read bytes from the HTTP response
//! 2. Buffer and split into SSE `data:` lines
//! 3. Parse provider-specific JSON into `StreamChunk`s
//! 4. Accumulate tool calls across chunks
//! 5. Emit `Done` with token usage when the stream ends
//!
//! This module extracts steps 1–2 and the finalization into shared code,
//! delegating steps 3–4 to provider-specific `ChunkParser` implementations.

use super::StreamChunk;
use tokio::sync::mpsc;

/// Provider-specific SSE chunk parsing.
///
/// Implementations maintain their own mutable state (tool call accumulators,
/// thinking buffers, tag filters, etc.) and process one SSE data line at a time.
pub trait ChunkParser: Send + 'static {
    /// Process a single SSE data line (`data: ` prefix already stripped).
    /// Returns zero or more chunks to emit immediately.
    fn process_line(&mut self, data: &str) -> Vec<StreamChunk>;

    /// Called on the `[DONE]` sentinel, just before [`finish`](Self::finish), so
    /// a parser can tell it from a connection that closed early.
    fn saw_done(&mut self) {}

    /// Called when the stream ends (`[DONE]` received or connection closed).
    /// Return any buffered chunks (accumulated tool calls, `Done`, etc.).
    fn finish(&mut self) -> Vec<StreamChunk>;
}

/// Result of [`spawn_sse_collector`]: the chunk receiver and a handle
/// that can be [`abort`](tokio::task::JoinHandle::abort)ed to kill the
/// background HTTP read when the caller no longer needs the stream
/// (e.g. user pressed Ctrl+C).
#[derive(Debug)]
pub struct SseCollector {
    /// Channel receiver yielding parsed [`StreamChunk`]s.
    pub rx: mpsc::Receiver<StreamChunk>,
    /// Task handle for the background HTTP reader — call `.abort()`
    /// to immediately close the TCP connection on cancellation.
    pub handle: tokio::task::JoinHandle<()>,
}

/// Spawn a task that reads an SSE byte stream, parses chunks via the given
/// [`ChunkParser`], and sends [`StreamChunk`]s to the returned receiver.
///
/// Handles:
/// - Byte buffering, so a character split across reads survives
/// - SSE line splitting (`\n` delimited)
/// - `data: ` prefix stripping (non-data lines are ignored)
/// - `[DONE]` sentinel (standard SSE terminator used by OpenAI)
/// - Graceful finalization when the stream closes without `[DONE]`
///
/// Call [`SseCollector::handle`]`.abort()` to immediately kill the
/// background reader and close the HTTP connection (#825). Dropping the
/// receiver does the same, so a collector dropped whole (its caller
/// cancelled, or itself dropped) never leaves the server generating.
pub fn spawn_sse_collector(
    response: reqwest::Response,
    parser: Box<dyn ChunkParser + Send>,
) -> SseCollector {
    let (tx, rx) = mpsc::channel(64);
    let handle = tokio::spawn(drive_sse_stream(response.bytes_stream(), parser, tx));
    SseCollector { rx, handle }
}

/// Read `response`'s SSE data lines to its end, giving each to `on_data`,
/// which returns `false` to stop. For a one-off request that reads its reply
/// whole; dropping the future closes the connection.
pub(crate) async fn read_sse_data(
    response: reqwest::Response,
    mut on_data: impl FnMut(&str) -> bool,
) -> reqwest::Result<()> {
    use futures_util::StreamExt;

    let mut bytes = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(read) = bytes.next().await {
        buffer.extend_from_slice(&read?);
        while let Some(end) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(data) = line.trim().strip_prefix("data:")
                && !on_data(data.trim_start())
            {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Inner driver: read SSE lines from a byte stream and dispatch to the parser.
///
/// Separated from [`spawn_sse_collector`] so the same logic can be tested
/// with any byte stream without needing a real HTTP response.
///
/// # Error handling
///
/// A clean stream end (no more bytes, or `[DONE]` sentinel) calls `parser.finish()`
/// to emit `Done` with accumulated token usage.
///
/// A byte-stream error (network drop, connection reset, timeout) emits
/// `StreamChunk::NetworkError` instead of calling `finish()`. So does a parser
/// that reports a failure in-band: the stream stops there. The caller is
/// responsible for discarding any partial response — see `collect_stream()`.
async fn drive_sse_stream<S, B, E>(
    byte_stream: S,
    mut parser: Box<dyn ChunkParser + Send>,
    tx: mpsc::Sender<StreamChunk>,
) where
    S: futures_util::Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    use futures_util::StreamExt;

    let mut byte_stream = std::pin::pin!(byte_stream);
    // Bytes, not text: a read can end inside a character, so decoding waits
    // for a complete line.
    let mut buffer: Vec<u8> = Vec::new();
    let mut network_err: Option<String> = None;

    'read: loop {
        // A dropped receiver ends the read, as Codex's `process_sse` returns
        // once `tx_event` is closed: nobody will read what comes, and
        // returning drops the body, which closes the connection, so the
        // server stops generating. A local server otherwise went on to the
        // output cap (minutes, on its one slot) after a turn or compaction
        // was cancelled. Checked first, and while the body is quiet too, as
        // it is while the server reads a long prompt.
        let chunk_result = tokio::select! {
            biased;
            () = tx.closed() => return,
            next = byte_stream.next() => match next {
                Some(chunk_result) => chunk_result,
                None => break 'read,
            },
        };
        match chunk_result {
            Err(e) => {
                network_err = Some(e.to_string());
                break 'read;
            }
            Ok(bytes) => {
                buffer.extend_from_slice(bytes.as_ref());
            }
        }

        while let Some(line_end) = buffer.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&buffer[..line_end])
                .trim()
                .to_string();
            buffer.drain(..=line_end);

            // SSE spec: space after colon is optional ("data: x" and "data:x" are equivalent)
            let data = if let Some(d) = line.strip_prefix("data: ") {
                d
            } else if let Some(d) = line.strip_prefix("data:") {
                d
            } else {
                continue;
            };

            // Standard SSE terminator (OpenAI convention)
            if data.trim() == "[DONE]" {
                parser.saw_done();
                for chunk in parser.finish() {
                    if tx.send(chunk).await.is_err() {
                        return;
                    }
                }
                return;
            }

            for chunk in parser.process_line(data) {
                let failed = matches!(chunk, StreamChunk::NetworkError(_));
                // The receiver went while the chunk waited for room.
                if tx.send(chunk).await.is_err() || failed {
                    return;
                }
            }
        }
    }

    if let Some(err) = network_err {
        // Network drop — do NOT call parser.finish() to avoid emitting a
        // synthetic Done that would make the partial response look complete.
        let _ = tx.send(StreamChunk::NetworkError(err)).await;
    } else {
        // Stream ended without [DONE] (Anthropic, Gemini) — flush remaining.
        // A parser whose format has a terminal event reports a missing one here.
        for chunk in parser.finish() {
            let _ = tx.send(chunk).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TokenUsage;

    /// Trivial parser that echoes each line as a TextDelta.
    struct EchoParser {
        line_count: usize,
    }

    impl EchoParser {
        fn new() -> Self {
            Self { line_count: 0 }
        }
    }

    impl ChunkParser for EchoParser {
        fn process_line(&mut self, data: &str) -> Vec<StreamChunk> {
            self.line_count += 1;
            vec![StreamChunk::TextDelta(data.to_string())]
        }

        fn finish(&mut self) -> Vec<StreamChunk> {
            vec![StreamChunk::Done(TokenUsage {
                completion_tokens: self.line_count as i64,
                ..Default::default()
            })]
        }
    }

    /// Drive a parser through raw SSE text without an HTTP response.
    /// Used for unit-testing parsers in isolation.
    async fn drive_parser(parser: Box<dyn ChunkParser>, sse_text: &str) -> Vec<StreamChunk> {
        let mut parser = parser;
        let mut chunks = Vec::new();

        for line in sse_text.lines() {
            let trimmed = line.trim();
            // Mirror the real SSE parser: accept both `data: ` and `data:`
            let data = if let Some(d) = trimmed.strip_prefix("data: ") {
                d
            } else if let Some(d) = trimmed.strip_prefix("data:") {
                d
            } else {
                continue;
            };
            if data.trim() == "[DONE]" {
                chunks.extend(parser.finish());
                return chunks;
            }
            chunks.extend(parser.process_line(data));
        }
        chunks.extend(parser.finish());
        chunks
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_basic_sse_parsing() {
        let sse = "data: hello\ndata: world\n";
        let chunks = drive_parser(Box::new(EchoParser::new()), sse).await;

        assert_eq!(chunks.len(), 3); // 2 deltas + Done
        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "hello"));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == "world"));
        assert!(matches!(&chunks[2], StreamChunk::Done(u) if u.completion_tokens == 2));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_done_sentinel_triggers_early_finish() {
        let sse = "data: first\ndata: [DONE]\ndata: should-not-appear\n";
        let chunks = drive_parser(Box::new(EchoParser::new()), sse).await;

        assert_eq!(chunks.len(), 2); // 1 delta + Done
        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "first"));
        assert!(matches!(&chunks[1], StreamChunk::Done(u) if u.completion_tokens == 1));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_non_data_lines_are_ignored() {
        let sse = "event: message_start\ndata: payload\n: comment\nretry: 5000\n";
        let chunks = drive_parser(Box::new(EchoParser::new()), sse).await;

        assert_eq!(chunks.len(), 2); // 1 delta + Done
        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "payload"));
    }

    /// SSE spec allows `data:` without a trailing space.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_data_without_space_parsed() {
        let sse = "data:hello\ndata:world\n";
        let chunks = drive_parser(Box::new(EchoParser::new()), sse).await;

        assert_eq!(chunks.len(), 3); // 2 deltas + Done
        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "hello"));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == "world"));
    }

    /// A read can end anywhere, including inside a character. Every split of
    /// a line holding 2-, 3- and 4-byte characters must decode to the same text.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_split_inside_a_character_survives() {
        let text = "é 界 🐻";
        let sse = format!("data: {text}\n");
        let bytes = sse.as_bytes();
        for split in 1..bytes.len() {
            let reads: Vec<Result<Vec<u8>, String>> =
                vec![Ok(bytes[..split].to_vec()), Ok(bytes[split..].to_vec())];
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            drive_sse_stream(
                futures_util::stream::iter(reads),
                Box::new(EchoParser::new()),
                tx,
            )
            .await;
            let first = rx.recv().await.unwrap();
            assert!(
                matches!(&first, StreamChunk::TextDelta(t) if t == text),
                "split at byte {split}: {first:?}"
            );
        }
    }

    /// One byte per read, the worst case for a tool call's arguments.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_single_byte_reads_keep_tool_arguments_exact() {
        let sse = "data: {\"path\":\"日本語.txt\"}\n";
        let reads: Vec<Result<Vec<u8>, String>> =
            sse.as_bytes().iter().map(|b| Ok(vec![*b])).collect();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        drive_sse_stream(
            futures_util::stream::iter(reads),
            Box::new(EchoParser::new()),
            tx,
        )
        .await;
        let first = rx.recv().await.unwrap();
        assert!(
            matches!(&first, StreamChunk::TextDelta(t) if t == "{\"path\":\"日本語.txt\"}"),
            "{first:?}"
        );
    }

    /// Mixed `data: ` and `data:` lines should both be parsed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_data_mixed_space_variants() {
        let sse = "data: with-space\ndata:no-space\n";
        let chunks = drive_parser(Box::new(EchoParser::new()), sse).await;

        assert_eq!(chunks.len(), 3);
        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "with-space"));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == "no-space"));
    }

    // ── Anthropic parser fixture tests ────────────────────────────

    use crate::anthropic::AnthropicChunkParser;

    /// The final delta as the API docs show it: output tokens only.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_anthropic_delta_with_output_tokens_only() {
        let sse = r#"data: {"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":1}}}
data: {"type":"message_delta","delta":{"stop_reason":"max_tokens","stop_sequence":null},"usage":{"output_tokens":15}}
data: {"type":"message_stop"}
"#;
        let chunks = drive_parser(Box::new(AnthropicChunkParser::new()), sse).await;

        match chunks.last() {
            Some(StreamChunk::Done(usage)) => {
                assert_eq!(usage.prompt_tokens, 100);
                assert_eq!(usage.completion_tokens, 15);
                assert_eq!(usage.stop_reason, "max_tokens");
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn test_anthropic_error_event_fails_the_stream() {
        let mut parser = AnthropicChunkParser::new();
        let chunks = parser.process_line(
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        );
        assert!(
            matches!(&chunks[..], [StreamChunk::NetworkError(e)]
                if e.contains("overloaded_error") && e.contains("Overloaded")),
            "{chunks:?}"
        );
    }

    #[test]
    fn test_anthropic_stream_cut_before_message_stop_fails() {
        let mut parser = AnthropicChunkParser::new();
        parser.process_line(r#"{"type":"message_start","message":{"usage":{"input_tokens":5}}}"#);
        assert!(
            matches!(&parser.finish()[..], [StreamChunk::NetworkError(_)]),
            "a stream with no message_stop must not finish cleanly"
        );
    }

    /// Nothing after a failure reaches the caller: the last line here would
    /// otherwise produce another delta and a `Done`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_collector_stops_at_a_failure_from_the_parser() {
        struct Failing;
        impl ChunkParser for Failing {
            fn process_line(&mut self, data: &str) -> Vec<StreamChunk> {
                if data == "bad" {
                    vec![StreamChunk::NetworkError(data.to_string())]
                } else {
                    vec![StreamChunk::TextDelta(data.to_string())]
                }
            }
            fn finish(&mut self) -> Vec<StreamChunk> {
                vec![StreamChunk::Done(TokenUsage::default())]
            }
        }
        let reads: Vec<Result<&str, String>> = vec![Ok("data: ok\ndata: bad\ndata: late\n")];
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        drive_sse_stream(futures_util::stream::iter(reads), Box::new(Failing), tx).await;
        let mut chunks = Vec::new();
        while let Some(chunk) = rx.recv().await {
            chunks.push(chunk);
        }
        assert!(
            matches!(
                &chunks[..],
                [StreamChunk::TextDelta(_), StreamChunk::NetworkError(_)]
            ),
            "{chunks:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_anthropic_text_stream() {
        let sse = r#"data: {"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":50}}}
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":" world"}}
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":0,"output_tokens":42,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}
data: {"type":"message_stop"}
"#;
        let chunks = drive_parser(Box::new(AnthropicChunkParser::new()), sse).await;

        // Should produce: TextDelta("Hello"), TextDelta(" world"), Done
        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "Hello"));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == " world"));
        match &chunks[2] {
            StreamChunk::Done(u) => {
                assert_eq!(u.prompt_tokens, 100);
                assert_eq!(u.completion_tokens, 42);
                assert_eq!(u.cache_read_tokens, 50);
                assert_eq!(u.stop_reason, "end_turn");
            }
            other => panic!("Expected Done, got {:?}", other),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_anthropic_thinking_stream() {
        let sse = r#"data: {"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Let me think..."}}
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Answer"}}
data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":0,"output_tokens":20,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}
data: {"type":"message_stop"}
"#;
        let chunks = drive_parser(Box::new(AnthropicChunkParser::new()), sse).await;

        assert!(matches!(&chunks[0], StreamChunk::ThinkingDelta(t) if t == "Let me think..."));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == "Answer"));
        assert!(matches!(&chunks[2], StreamChunk::Done(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_anthropic_tool_use_stream() {
        let sse = r#"data: {"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}
data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tc_1","name":"read_file","input":{}}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}
data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"main.rs\"}"}}
data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"input_tokens":0,"output_tokens":15,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}
data: {"type":"message_stop"}
"#;
        let chunks = drive_parser(Box::new(AnthropicChunkParser::new()), sse).await;

        match &chunks[0] {
            StreamChunk::ToolCalls(tcs) => {
                assert_eq!(tcs.len(), 1);
                assert_eq!(tcs[0].id, "tc_1");
                assert_eq!(tcs[0].function_name, "read_file");
                assert_eq!(tcs[0].arguments, r#"{"path":"main.rs"}"#);
            }
            other => panic!("Expected ToolCalls, got {:?}", other),
        }
        assert!(matches!(&chunks[1], StreamChunk::Done(u) if u.stop_reason == "tool_use"));
    }

    // ── Gemini parser fixture tests ──────────────────────────────

    use crate::gemini::GeminiChunkParser;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_gemini_text_stream() {
        let sse = r#"data: {"candidates":[{"content":{"parts":[{"text":"Hello"}]},"finishReason":null}],"usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":5,"cachedContentTokenCount":0,"thoughtsTokenCount":0}}
data: {"candidates":[{"content":{"parts":[{"text":" world"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":10,"cachedContentTokenCount":0,"thoughtsTokenCount":0}}
"#;
        let chunks = drive_parser(Box::new(GeminiChunkParser::new()), sse).await;

        assert!(matches!(&chunks[0], StreamChunk::TextDelta(t) if t == "Hello"));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == " world"));
        match &chunks[2] {
            StreamChunk::Done(u) => {
                assert_eq!(u.prompt_tokens, 50);
                assert_eq!(u.completion_tokens, 10);
                assert_eq!(u.stop_reason, "stop"); // normalized to lowercase
            }
            other => panic!("Expected Done, got {:?}", other),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_gemini_thinking_stream() {
        let sse = r#"data: {"candidates":[{"content":{"parts":[{"text":"Reasoning...","thought":true}]}}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":5,"cachedContentTokenCount":0,"thoughtsTokenCount":5}}
data: {"candidates":[{"content":{"parts":[{"text":"Answer"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":10,"cachedContentTokenCount":0,"thoughtsTokenCount":5}}
"#;
        let chunks = drive_parser(Box::new(GeminiChunkParser::new()), sse).await;

        assert!(matches!(&chunks[0], StreamChunk::ThinkingDelta(t) if t == "Reasoning..."));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == "Answer"));
        match &chunks[2] {
            StreamChunk::Done(u) => {
                assert_eq!(u.thinking_tokens, 5);
            }
            other => panic!("Expected Done, got {:?}", other),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_gemini_tool_call_stream() {
        let sse = r#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"list_files","args":{"dir":"."}}},{"functionCall":{"name":"read_file","args":{"path":"x"}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":5,"cachedContentTokenCount":0,"thoughtsTokenCount":0}}
"#;
        let chunks = drive_parser(Box::new(GeminiChunkParser::new()), sse).await;

        match &chunks[0] {
            StreamChunk::ToolCalls(tcs) => {
                assert_eq!(tcs.len(), 2);
                assert_eq!(tcs[0].function_name, "list_files");
                assert_eq!(tcs[1].function_name, "read_file");
            }
            other => panic!("Expected ToolCalls, got {:?}", other),
        }
    }

    // ── OpenAI parser fixture tests ─────────────────────────────

    use crate::openai_compat::OpenAiChunkParser;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_openai_text_stream() {
        // Note: StreamTagFilter holds back up to MAX_TAG_LEN (16) bytes to detect
        // <think> tags spanning chunks. Short deltas get buffered until flush.
        let long_text = "This is a long enough text to exceed the tag buffer threshold!!";
        let sse = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{long_text}\"}},\"finish_reason\":null}}],\"usage\":null}}\n\
             data: {{\"choices\":[{{\"delta\":{{\"content\":\" end\"}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":50,\"completion_tokens\":10}}}}\n\
             data: [DONE]\n"
        );
        let chunks = drive_parser(Box::new(OpenAiChunkParser::new()), &sse).await;

        // Collect all text deltas
        let text: String = chunks
            .iter()
            .filter_map(|c| match c {
                StreamChunk::TextDelta(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(text.contains(long_text));
        assert!(text.contains(" end"));

        match chunks.last().unwrap() {
            StreamChunk::Done(u) => {
                assert_eq!(u.prompt_tokens, 50);
                assert_eq!(u.completion_tokens, 10);
                assert_eq!(u.stop_reason, "stop");
            }
            other => panic!("Expected Done, got {:?}", other),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_openai_reasoning_stream() {
        let sse = r#"data: {"choices":[{"delta":{"reasoning_content":"Let me think..."},"finish_reason":null}],"usage":null}
data: {"choices":[{"delta":{"content":"Answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"completion_tokens_details":{"reasoning_tokens":3}}}
data: [DONE]
"#;
        let chunks = drive_parser(Box::new(OpenAiChunkParser::new()), sse).await;

        assert!(matches!(&chunks[0], StreamChunk::ThinkingDelta(t) if t == "Let me think..."));
        assert!(matches!(&chunks[1], StreamChunk::TextDelta(t) if t == "Answer"));
        match &chunks[2] {
            StreamChunk::Done(u) => {
                assert_eq!(u.thinking_tokens, 3);
            }
            other => panic!("Expected Done, got {:?}", other),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_openai_tool_call_stream() {
        let sse = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read","arguments":""}}]},"finish_reason":null}],"usage":null}
data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"f\":\"a\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5}}
data: [DONE]
"#;
        let chunks = drive_parser(Box::new(OpenAiChunkParser::new()), sse).await;

        match &chunks[0] {
            StreamChunk::ToolCalls(tcs) => {
                assert_eq!(tcs.len(), 1);
                assert_eq!(tcs[0].id, "call_1");
                assert_eq!(tcs[0].function_name, "read");
                assert_eq!(tcs[0].arguments, r#"{"f":"a"}"#);
            }
            other => panic!("Expected ToolCalls, got {:?}", other),
        }
        assert!(matches!(&chunks[1], StreamChunk::Done(u) if u.stop_reason == "tool_calls"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_openai_length_normalized_to_max_tokens() {
        let sse = r#"data: {"choices":[{"delta":{"content":"x"},"finish_reason":"length"}],"usage":null}
data: [DONE]
"#;
        let chunks = drive_parser(Box::new(OpenAiChunkParser::new()), sse).await;

        match &chunks.last().unwrap() {
            StreamChunk::Done(u) => {
                assert_eq!(u.stop_reason, "max_tokens");
            }
            other => panic!("Expected Done, got {:?}", other),
        }
    }
}
