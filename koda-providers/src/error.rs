//! Typed provider failures.
//!
//! An HTTP failure is classified once, here, from its status, headers and
//! body. The retry and recovery code in `inference.rs` then matches on
//! `ProviderErrorKind` instead of searching the message. Overflow and
//! image rejection still come from the body text, since providers state them
//! no other way; the text matching lives only in this file.
//!
//! The message keeps the shape `"<provider> API returned <status>: <body>"`.

use reqwest::header::HeaderMap;
use std::time::Duration;

/// What went wrong, as far as the caller needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderErrorKind {
    /// 429 or Anthropic's 529: the same request can work after a wait.
    RateLimited,
    /// Any other 5xx.
    ServerError,
    /// No HTTP response came back: timeout, reset, DNS, TLS.
    Network,
    /// The request is too large for the model's window.
    ContextOverflow,
    /// The longest reply asked for is larger than the model's window (vLLM).
    /// The prompt itself may fit.
    ReplyLimit,
    /// The model or endpoint refuses image input.
    ImageRejected,
    /// Anything else, such as auth, a bad request, or an exhausted quota.
    /// Sending the same request again won't help.
    Other,
}

impl ProviderErrorKind {
    /// Whether the same request is worth sending again after a wait.
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::RateLimited | Self::ServerError | Self::Network)
    }
}

/// A failed provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    /// What went wrong.
    pub kind: ProviderErrorKind,
    /// The wait the server asked for, if it named one.
    pub retry_after: Option<Duration>,
    /// The model's window, if the refusal of a request stated it.
    pub context_limit: Option<usize>,
    /// The HTTP status, if there was a response.
    status: Option<u16>,
    message: String,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

impl ProviderError {
    /// Classify a non-2xx response. `status_text` is what the message shows,
    /// such as `503 Service Unavailable`.
    pub fn from_response(
        provider_name: &str,
        status: u16,
        status_text: &str,
        headers: &HeaderMap,
        body: &str,
    ) -> Self {
        let message = format!("{provider_name} API returned {status_text}: {body}");
        let kind = classify(status, body);
        Self {
            kind,
            retry_after: retry_after(headers).or_else(|| google_retry_delay(body)),
            context_limit: matches!(
                kind,
                ProviderErrorKind::ContextOverflow | ProviderErrorKind::ReplyLimit
            )
            .then(|| context_limit(body))
            .flatten(),
            status: Some(status),
            message,
        }
    }

    /// Say `hint` after the message, if the server refused the request for
    /// its key or the lack of one.
    pub(crate) fn hint_if_unauthorized(&mut self, hint: &str) {
        if self.status == Some(401) {
            self.message = format!("{}\n{hint}", self.message.trim_end());
        }
    }

    /// A request that got no HTTP response.
    pub fn network(message: String) -> Self {
        Self {
            kind: ProviderErrorKind::Network,
            retry_after: None,
            context_limit: None,
            status: None,
            message,
        }
    }

    /// A request that could not be built, so it never left.
    pub fn request(message: String) -> Self {
        Self {
            kind: ProviderErrorKind::Other,
            retry_after: None,
            context_limit: None,
            status: None,
            message,
        }
    }

    /// Whether an overflow counts the longest reply asked for on top of the
    /// prompt, which may fit: vLLM before 0.32 says "you requested 20000
    /// output tokens and your prompt contains at least 9000 input tokens".
    pub fn counts_the_reply(&self) -> bool {
        self.message.contains("output tokens and your prompt")
    }

    /// The provider failure behind `err`, if it is one.
    pub fn of(err: &anyhow::Error) -> Option<&Self> {
        err.chain().find_map(|cause| cause.downcast_ref())
    }

    /// The kind of `err`, treating anything else as [`ProviderErrorKind::Other`].
    pub fn kind_of(err: &anyhow::Error) -> ProviderErrorKind {
        Self::of(err).map_or(ProviderErrorKind::Other, |e| e.kind)
    }
}

/// Whether a failed stream is final, so reconnecting can't help.
///
/// A stream fails with a message, not a status: a dropped connection, a
/// stream that stopped short, or the provider's in-band error. All of those
/// are worth another try except a rejection of the request itself, which
/// would come back the same. Anthropic's in-band error types and OpenAI's
/// codes are the ones named here; Codex stops on the same set.
pub fn stream_error_is_final(message: &str) -> bool {
    let msg = message.to_lowercase();
    is_overflow(&msg)
        || is_quota_exhausted(&msg)
        || msg.contains("authentication_error")
        || msg.contains("permission_error")
        || msg.contains("invalid_request_error")
        || msg.contains("not_found_error")
        || msg.contains("invalid_api_key")
        || msg.contains("model_not_found")
        || msg.contains("invalid_prompt")
        // Google's, as `status`.
        || ["invalid_argument", "permission_denied", "unauthenticated", "not_found"]
            .iter()
            .any(|status| msg.contains(&format!("gemini stream error: {status}")))
}

fn classify(status: u16, body: &str) -> ProviderErrorKind {
    let body = body.to_lowercase();
    match status {
        429 | 529 if is_quota_exhausted(&body) => ProviderErrorKind::Other,
        429 | 529 => ProviderErrorKind::RateLimited,
        413 => ProviderErrorKind::ContextOverflow,
        // Not on a bare 5xx. LM Studio answers an overflow with a bare `500`
        // HTML page, and the same page for failures that aren't about size.
        // Compacting on it would throw away history for nothing. Codex and
        // Claude Code draw the same line. Koda avoids that overflow by
        // counting against the window LM Studio loaded
        // (`loaded_context_length`, see `providers::openai_compat`).
        _ if is_overflow(&body) => ProviderErrorKind::ContextOverflow,
        _ if body.contains(VLLM_REPLY_LIMIT) => ProviderErrorKind::ReplyLimit,
        500..=599 => ProviderErrorKind::ServerError,
        _ if is_image_rejection(&body) => ProviderErrorKind::ImageRejected,
        _ => ProviderErrorKind::Other,
    }
}

/// vLLM's refusal of a `max_tokens` above the window, which follows:
/// "max_tokens=32768 cannot be greater than max_model_len=16384."
const VLLM_REPLY_LIMIT: &str = "cannot be greater than max_model_len=";

/// The billing limit, not a throttle: it resets in hours, if at all. `body` is
/// lowercase.
///
/// Gemini says "check your plan and billing details" for any limit, one per
/// minute as well: there the limit's `quotaId`, such as
/// `GenerateRequestsPerDayPerProjectPerModel-FreeTier`, tells which it is, or
/// else that it says when to try again.
fn is_quota_exhausted(body: &str) -> bool {
    static PER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#""quotaid"\s*:\s*"[^"]*per(day|minute)"#).unwrap()
    });
    let limits = |per: &str| PER.captures_iter(body).any(|found| &found[1] == per);
    if body.contains("insufficient_quota") || limits("day") {
        return true;
    }
    body.contains("billing") && !limits("minute") && google_retry_delay(body).is_none()
}

/// How long Gemini says to wait: its 429 has no `retry-after` header, but a
/// `RetryInfo` in the body (`"retryDelay": "2s"`), and "Please retry in 2.1s."
/// or "853.4ms" in the message. A second at the least, or each try is spent
/// before the limit lifts.
fn google_retry_delay(body: &str) -> Option<Duration> {
    static DELAYS: std::sync::LazyLock<[regex::Regex; 2]> = std::sync::LazyLock::new(|| {
        [
            regex::Regex::new(r#"(?i)"retryDelay"\s*:\s*"(\d+(?:\.\d+)?)(m?s)""#).unwrap(),
            regex::Regex::new(r"(?i)please retry in (\d+(?:\.\d+)?)(m?s)\b").unwrap(),
        ]
    });
    DELAYS
        .iter()
        .filter_map(|re| re.captures(body))
        .filter_map(|found| {
            let number: f64 = found[1].parse().ok()?;
            let milliseconds = found[2].eq_ignore_ascii_case("ms");
            Duration::try_from_secs_f64(if milliseconds {
                number / 1000.0
            } else {
                number
            })
            .ok()
        })
        .max()
        .map(|delay| delay.max(Duration::from_secs(1)))
}

/// Common patterns across providers:
/// - Anthropic: "prompt is too long", "input is too long"
/// - OpenAI: "maximum context length exceeded", "context_length_exceeded"
/// - llama.cpp: "exceeds the available context size" (`exceed_context_size_error`)
/// - Gemini: "The input token count (N) exceeds the maximum number of tokens allowed (N)."
///
/// "Too long" counts only where it is said of the request: a tool's name can be
/// too long as well, and compacting for that loses history for nothing.
fn is_overflow(body: &str) -> bool {
    static TOO_LONG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let what = r"\b(prompt|inputs?|context|conversation|history|messages?|request|sequence)\b";
        regex::Regex::new(&format!(r"{what}[^.:]{{0,40}}\btoo long")).unwrap()
    });
    TOO_LONG.is_match(body)
        || body.contains("context_length_exceeded")
        || body.contains("maximum context length")
        || body.contains("token limit")
        || body.contains("exceeds the model")
        || body.contains("request too large")
        || body.contains("exceeds the available context size")
        || (body.contains("input token count") && body.contains("exceeds the maximum number"))
        || body.contains("exceed_context_size_error")
}

/// The documented rejection messages from OpenAI-compatible servers (LM
/// Studio, Ollama), the OpenAI API, and Gemini. "image" alone is too broad,
/// so it needs a support-denial word beside it.
fn is_image_rejection(body: &str) -> bool {
    let denied = body.contains("support") || body.contains("not") || body.contains("unavailable");
    (body.contains("image") && (body.contains("support") || body.contains("invalid")))
        || (body.contains("vision") && denied)
        || (body.contains("multimodal") && denied)
}

/// The server's context window, when its refusal of a request states one:
/// - llama.cpp: `{"error":{"type":"exceed_context_size_error","n_ctx":4096,…}}`
/// - OpenAI and vLLM: "This model's maximum context length is 8192 tokens."
/// - vLLM, for the reply asked for: "…cannot be greater than max_model_len=8192."
///
/// `None` when no limit is stated (Anthropic's "prompt is too long",
/// LM Studio) or the number is zero.
fn context_limit(body: &str) -> Option<usize> {
    static PATTERNS: std::sync::LazyLock<[regex::Regex; 5]> = std::sync::LazyLock::new(|| {
        [
            regex::Regex::new(r#""n_ctx"\s*:\s*(\d+)"#).unwrap(),
            regex::Regex::new(r"maximum context length is (\d+)").unwrap(),
            regex::Regex::new(r"available context size \((\d+) tokens\)").unwrap(),
            regex::Regex::new(r"cannot be greater than max_model_len=(\d+)").unwrap(),
            regex::Regex::new(r"input token count.*maximum number of tokens allowed \((\d+)\)")
                .unwrap(),
        ]
    });
    PATTERNS
        .iter()
        .find_map(|re| re.captures(body)?.get(1)?.as_str().parse::<usize>().ok())
        .filter(|&n| n > 0)
}

/// `retry-after-ms` (OpenAI), then `retry-after` in seconds. The HTTP-date
/// form of `retry-after` is ignored, and the caller's backoff applies.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let number = |name: &str| {
        headers
            .get(name)?
            .to_str()
            .ok()?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    number("retry-after-ms")
        .map(|ms| Duration::from_secs_f64(ms / 1000.0))
        .or_else(|| number("retry-after").map(Duration::from_secs_f64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProviderErrorKind::*;

    fn error(status: u16, body: &str) -> ProviderError {
        ProviderError::from_response("LLM", status, &status.to_string(), &HeaderMap::new(), body)
    }

    #[test]
    fn the_status_decides_where_it_can() {
        assert_eq!(error(429, "slow down").kind, RateLimited);
        assert_eq!(error(529, "overloaded").kind, RateLimited);
        for status in [500, 502, 503, 504, 520] {
            assert_eq!(error(status, "").kind, ServerError, "{status}");
        }
        assert_eq!(error(413, "").kind, ContextOverflow);
        for status in [400, 401, 403, 404] {
            assert_eq!(error(status, "nope").kind, Other, "{status}");
        }
    }

    #[test]
    fn a_number_in_the_body_is_not_a_status() {
        // Matching text for `500` read these as server errors.
        assert_eq!(error(400, "max_tokens must be under 8500").kind, Other);
        assert_eq!(
            error(401, "request 5002 to http://127.0.0.1:14290 denied").kind,
            Other
        );
    }

    #[test]
    fn an_exhausted_quota_is_not_retried() {
        assert_eq!(error(429, r#"{"code":"insufficient_quota"}"#).kind, Other);
        assert_eq!(error(429, "check your billing details").kind, Other);
    }

    /// Gemini's 429 speaks of billing for each of its limits.
    #[test]
    fn a_gemini_limit_per_minute_is_waited_out_and_one_per_day_isnt() {
        let limit = |per: &str| {
            format!(
                r#"{{"error": {{"code": 429, "message": "You exceeded your current quota, please check your plan and billing details. Please retry in 2.1s.", "status": "RESOURCE_EXHAUSTED", "details": [{{"@type": "type.googleapis.com/google.rpc.QuotaFailure", "violations": [{{"quotaId": "GenerateRequestsPer{per}PerProjectPerModel-FreeTier"}}]}}, {{"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "2s"}}]}}}}"#
            )
        };
        let minute = error(429, &limit("Minute"));
        assert_eq!(minute.kind, ProviderErrorKind::RateLimited);
        // The longer of the two, or the wait ends before the limit does.
        assert_eq!(minute.retry_after, Some(Duration::from_millis(2100)));
        assert_eq!(error(429, &limit("Day")).kind, ProviderErrorKind::Other);
        assert!(!stream_error_is_final(&limit("Minute")));
        assert!(stream_error_is_final(&limit("Day")));
        // Named, it needs no wait; and a wait is a second at the least.
        let named = r#"billing "quotaId": "GenerateRequestsPerMinutePerProject""#;
        assert_eq!(error(429, named).kind, ProviderErrorKind::RateLimited);
        let short = error(
            429,
            r#"billing. Please retry in 853.4ms. "retryDelay": "0s""#,
        );
        assert_eq!(short.kind, ProviderErrorKind::RateLimited);
        assert_eq!(short.retry_after, Some(Duration::from_secs(1)));
        // A request that Gemini refuses comes back the same, and one that is too
        // long says by how much.
        assert!(stream_error_is_final(
            "Gemini stream error: INVALID_ARGUMENT: no"
        ));
        assert!(!stream_error_is_final(
            "Gemini stream error: UNAVAILABLE: busy"
        ));
        let long = "The input token count (1100000) exceeds the maximum number of tokens \
                    allowed (1048576).";
        assert_eq!(error(400, long).kind, ProviderErrorKind::ContextOverflow);
        assert_eq!(error(400, long).context_limit, Some(1_048_576));
        // Another setting that is too large isn't the conversation's length.
        let other = "thinking_budget exceeds the maximum number of tokens allowed (24576).";
        assert_ne!(error(400, other).kind, ProviderErrorKind::ContextOverflow);
        // Without a limit's name or a wait, it is what it says.
        let bare = "You exceeded your current quota, please check your plan and billing details.";
        assert_eq!(error(429, bare).kind, ProviderErrorKind::Other);
    }

    #[test]
    fn overflow_is_read_from_the_body() {
        for body in [
            "prompt is too long",
            "context_length_exceeded: max 200000 tokens",
            "maximum context length exceeded",
            "request exceeds the model's input limit",
        ] {
            assert_eq!(error(400, body).kind, ContextOverflow, "{body}");
        }
    }

    /// It would replace the conversation with a summary, and be refused again.
    #[test]
    fn a_name_that_is_too_long_is_no_overflow() {
        for body in [
            r#"{"error":{"message":"Invalid 'tools[30].function.name': string too long. Expected a string with maximum length 64, but got a string with length 71 instead.","type":"invalid_request_error","param":"tools[30].function.name","code":"string_above_max_length"}}"#,
            "tools.3.name: too long",
        ] {
            assert_eq!(error(400, body).kind, Other, "{body}");
        }
        let anthropic = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#;
        for body in [
            anthropic,
            "Input is too long for requested model.",
            "The input token count is too long",
        ] {
            assert_eq!(error(400, body).kind, ContextOverflow, "{body}");
        }
    }

    /// llama-server's body for a 6,052-token request against `-c 4096`.
    const LLAMA_CPP_OVERFLOW: &str = r#"{"error":{"code":400,"message":"request (6052 tokens) exceeds the available context size (4096 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":6052,"n_ctx":4096}}"#;

    #[test]
    fn the_context_limit_comes_from_an_overflow() {
        let cases = [
            (LLAMA_CPP_OVERFLOW, Some(4096)),
            (
                "request (6052 tokens) exceeds the available context size (8192 tokens)",
                Some(8192),
            ),
            (
                "This model's maximum context length is 32768 tokens. However, you requested more",
                Some(32768),
            ),
            ("prompt is too long", None),
            ("context_length_exceeded", None),
            (r#"context_length_exceeded {"n_ctx":0}"#, None),
        ];
        for (body, want) in cases {
            let err = error(400, body);
            assert_eq!(err.kind, ContextOverflow, "{body}");
            assert_eq!(err.context_limit, want, "{body}");
        }
    }

    /// vLLM 0.35's body for a reply limit above the window: not an overflow,
    /// which would compact a conversation that fits.
    #[test]
    fn a_reply_limit_above_the_window_states_it() {
        let err = error(
            400,
            r#"{"error":{"message":"max_tokens=32768 cannot be greater than max_model_len=16384. Please request fewer output tokens. (parameter=max_tokens, value=32768)","type":"BadRequestError","param":"max_tokens","code":400}}"#,
        );
        assert_eq!(err.kind, ReplyLimit);
        assert_eq!(err.context_limit, Some(16384));
    }

    #[test]
    fn lm_studio_bare_500_is_a_server_error_not_an_overflow() {
        let page = "<!DOCTYPE html><html><body><pre>Internal Server Error</pre></body></html>";
        let err = error(500, page);
        assert_eq!(err.kind, ServerError);
        assert_eq!(err.context_limit, None);
    }

    #[test]
    fn an_image_rejection_is_read_from_the_body() {
        for body in [
            "This model does not support image input",
            "image input is not supported",
            "vision is not supported on this model",
            "multimodal content is not supported",
        ] {
            assert_eq!(error(400, body).kind, ImageRejected, "{body}");
        }
    }

    #[test]
    fn the_message_keeps_its_shape() {
        let err = ProviderError::from_response(
            "Gemini",
            503,
            "503 Service Unavailable",
            &HeaderMap::new(),
            "busy",
        );
        assert_eq!(
            err.to_string(),
            "Gemini API returned 503 Service Unavailable: busy"
        );
    }

    #[test]
    fn retry_after_is_read_from_the_headers() {
        let delay = |name: &'static str, value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(name, value.parse().unwrap());
            ProviderError::from_response("LLM", 429, "429", &headers, "").retry_after
        };
        assert_eq!(delay("retry-after", "7"), Some(Duration::from_secs(7)));
        assert_eq!(
            delay("retry-after", "1.5"),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            delay("retry-after-ms", "250"),
            Some(Duration::from_millis(250))
        );
        assert_eq!(delay("retry-after", "Wed, 21 Oct 2026 07:28:00 GMT"), None);
        assert_eq!(delay("retry-after", "-1"), None);
    }

    #[test]
    fn of_finds_the_error_through_context() {
        use anyhow::Context;
        let err: anyhow::Result<()> = Err(error(503, "busy").into());
        let err = err.context("LLM inference failed").unwrap_err();
        assert_eq!(ProviderError::kind_of(&err), ServerError);
        assert_eq!(ProviderError::kind_of(&anyhow::anyhow!("500 boom")), Other);
    }

    #[test]
    fn only_a_rejected_request_is_final_in_a_stream() {
        for message in [
            "Anthropic stream error: overloaded_error: Overloaded",
            "Anthropic stream error: api_error: boom",
            "Anthropic stream ended before message_stop",
            "OpenAI-compatible stream ended before a finish_reason or [DONE]",
            "OpenAI-compatible stream error: worker failed",
            "error decoding response body",
            // LM Studio's shared cache filled up under several requests:
            // the request fits on its own, so it is worth sending again.
            "OpenAI-compatible stream error: Context size has been exceeded.",
        ] {
            assert!(!stream_error_is_final(message), "{message}");
        }
        for message in [
            "Anthropic stream error: authentication_error: bad key",
            "Anthropic stream error: invalid_request_error: nope",
            "OpenAI-compatible stream error: context_length_exceeded",
            "OpenAI-compatible stream error: insufficient_quota",
        ] {
            assert!(stream_error_is_final(message), "{message}");
        }
    }
}
