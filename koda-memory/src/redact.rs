//! Secrets taken out of text before it is kept as memory.
//!
//! A session's rows can hold a key someone pasted or a command printed.
//! What the memory pipeline sends to its model, and what that model writes
//! back, passes through [`redact_secrets`] first, as Codex's does through
//! its sanitizer. Best effort, by the shape of well-known secrets: it
//! knows nothing of a secret that looks like any other word.
//!
//! The patterns are Codex's (`codex-rs/secrets/src/sanitizer.rs`, at
//! 065e18b040, Apache-2.0; see NOTICE): `sk-` keys, AWS access key ids,
//! bearer tokens, and what is assigned to a name such as `api_key`,
//! `token`, `secret` or `password`. Koda widens three of them, since
//! Codex's miss the commonest shapes: its `sk-` pattern takes the dashes
//! and underscores current keys have (`sk-ant-…`, `sk-proj-…`); keys of
//! the other providers Koda runs on, and GitHub's tokens, are known by
//! their prefixes; and an assigned name may be part of a longer one
//! (`DB_PASSWORD=`, `GITHUB_TOKEN=`) or a quoted key (`"api_key": "…"`).

use regex::Regex;
use std::sync::LazyLock;

/// What a secret is replaced with: Codex's placeholder.
pub const REDACTED: &str = "[REDACTED_SECRET]";

fn pattern(source: &str) -> Regex {
    Regex::new(source).unwrap_or_else(|e| panic!("invalid secret pattern `{source}`: {e}"))
}

/// `Bearer <token>`, in any case, on one line.
static BEARER_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i:\bBearer)[ \t]+[A-Za-z0-9._~+/-]{16,}=*"));

/// Keys written whole, by their prefix: OpenAI's, Anthropic's,
/// OpenRouter's and DeepSeek's `sk-`, Groq's `gsk_`, xAI's `xai-`,
/// Google's `AIza`, GitHub's tokens and AWS access key ids.
static KEYS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\bsk-[A-Za-z0-9_-]{20,}|\bgsk_[A-Za-z0-9]{20,}|\bxai-[A-Za-z0-9]{20,}|\bAIza[A-Za-z0-9_-]{35}|\bgh[pousr]_[A-Za-z0-9]{36,}|\bgithub_pat_[A-Za-z0-9_]{22,}|\bAKIA[0-9A-Z]{16}\b",
    )
});

/// `api_key = …`, `token: …`, `secret="…"`, `DB_PASSWORD=…`,
/// `"api_key": "…"`: a value of eight characters or more assigned to a
/// name that holds one of those words. The name, the sign and the quotes
/// stay.
static SECRET_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)\b([A-Za-z0-9_.-]*(?:api[_-]?key|token|secret|password|passwd)[A-Za-z0-9_]*)(["']?\s*[:=]\s*)(["']?)[^\s"']{8,}"#,
    )
});

/// `text` with what reads as a secret replaced by [`REDACTED`].
pub fn redact_secrets(text: &str) -> String {
    let text = BEARER_TOKEN.replace_all(text, format!("Bearer {REDACTED}"));
    let text = KEYS.replace_all(&text, REDACTED);
    let text = SECRET_ASSIGNMENT.replace_all(&text, format!("${{1}}${{2}}${{3}}{REDACTED}"));
    text.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each kind of secret goes, with the words around it kept; text that
    /// only looks like one stays as it is.
    #[test]
    fn secrets_are_replaced_and_ordinary_text_is_kept() {
        let r = REDACTED;
        for (text, expected) in [
            // Provider keys.
            (
                "export OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwx now".to_string(),
                format!("export OPENAI_API_KEY={r} now"),
            ),
            (
                "key sk-proj-abcdefghij_klmnopqrst-uvwxyz0123456789".to_string(),
                format!("key {r}"),
            ),
            (
                "sk-ant-api03-abcdefghijklmnopqrstuvwxyz_0123456789-AA.".to_string(),
                format!("{r}."),
            ),
            (
                "gsk_abcdefghijklmnopqrstuvwxyz0123456789".to_string(),
                r.to_string(),
            ),
            (
                "xai-abcdefghijklmnopqrstuvwxyz0123456789".to_string(),
                r.to_string(),
            ),
            (
                "AIzaSyA-abcdefghijklmnopqrstuvwxyz01234 used".to_string(),
                format!("{r} used"),
            ),
            (
                "ghp_abcdefghijklmnopqrstuvwxyz0123456789".to_string(),
                r.to_string(),
            ),
            (
                "github_pat_11ABCDEFG0abcdefghijkl_mnopqrstuvwxyz".to_string(),
                r.to_string(),
            ),
            // An AWS access key id.
            (
                "aws_access_key_id AKIAABCDEFGHIJKLMNOP ok".to_string(),
                format!("aws_access_key_id {r} ok"),
            ),
            // Bearer tokens, in any case, with what follows kept.
            (
                "Authorization: Bearer abcdefghijklmnop.qrstuv; echo done".to_string(),
                format!("Authorization: Bearer {r}; echo done"),
            ),
            (
                "authorization: bEaReR\tabcdefghijklmnop".to_string(),
                format!("authorization: Bearer {r}"),
            ),
            // Assignments keep the name, the sign and the quote.
            (
                "password = \"hunter2hunter2\"".to_string(),
                format!("password = \"{r}\""),
            ),
            ("api-key: abcdefgh".to_string(), format!("api-key: {r}")),
            ("TOKEN=abcd1234efgh".to_string(), format!("TOKEN={r}")),
            ("secret:'s3cr3tvalue'".to_string(), format!("secret:'{r}'")),
            // A name inside a longer one, and a quoted key.
            (
                "DB_PASSWORD=correcthorsebattery\nok".to_string(),
                format!("DB_PASSWORD={r}\nok"),
            ),
            (
                "env GITHUB_TOKEN: abcdefgh12345678 set".to_string(),
                format!("env GITHUB_TOKEN: {r} set"),
            ),
            (
                r#"{"client_secret": "abcdefgh1234", "id": 7}"#.to_string(),
                format!(r#"{{"client_secret": "{r}", "id": 7}}"#),
            ),
            (
                "https://example.com/cb?access_token=abcdefgh1234".to_string(),
                format!("https://example.com/cb?access_token={r}"),
            ),
            // Not secrets.
            (
                "Bearer of good news".to_string(),
                "Bearer of good news".to_string(),
            ),
            (
                "Bearer abcdefghijklmno".to_string(),
                "Bearer abcdefghijklmno".to_string(),
            ),
            (
                "the task-list-of-twenty-something-items".to_string(),
                "the task-list-of-twenty-something-items".to_string(),
            ),
            ("sk-short".to_string(), "sk-short".to_string()),
            ("password: short".to_string(), "password: short".to_string()),
            (
                "the token limit is 70%".to_string(),
                "the token limit is 70%".to_string(),
            ),
            (
                "max_tokens = 4096".to_string(),
                "max_tokens = 4096".to_string(),
            ),
            (
                "secret: the plan first".to_string(),
                "secret: the plan first".to_string(),
            ),
            (
                "AKIAABCDEFGHIJKLMNOPQ".to_string(),
                "AKIAABCDEFGHIJKLMNOPQ".to_string(),
            ),
        ] {
            assert_eq!(redact_secrets(&text), expected, "{text}");
        }
    }
}
