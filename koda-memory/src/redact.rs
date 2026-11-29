//! Secrets taken out of text before it is kept as memory.
//!
//! A session's rows can hold a key someone pasted or a command printed.
//! What the memory pipeline sends to its model, and what that model writes
//! back, passes through [`redact_secrets`] first, as Codex's does through
//! its sanitizer. Best effort, by the shape of well-known secrets: it
//! knows nothing of a secret that looks like any other word.
//!
//! The patterns start from Codex's (`codex-rs/secrets/src/sanitizer.rs`,
//! at 065e18b040, Apache-2.0; see NOTICE): `sk-` keys, AWS access key ids,
//! bearer tokens, and what is assigned to a name such as `api_key`,
//! `token`, `secret` or `password`. Koda's differ where Codex's miss the
//! commonest shapes or take ordinary code for a secret:
//!
//! - **Keys:** the `sk-` pattern takes the dashes and underscores current
//!   keys have (`sk-ant-…`, `sk-proj-…`), and the keys of the other
//!   providers Koda runs on, and GitHub's tokens, are known by their
//!   prefixes.
//! - **Assignments:** the name may be longer, as long as it ends with the
//!   word (`DB_PASSWORD=`, `client_secret:`, `access_token=`,
//!   `AWS_SECRET_ACCESS_KEY=`), and may be a quoted key (`"api_key":
//!   "…"`). A name that only contains the word isn't one (`max_tokens`,
//!   `token_limit`), the value is on the same line as its sign, and a
//!   value that reads as code is left alone (`Option<String>`,
//!   `read_password()`): a session about code is full of those.
//! - **Private key blocks** (`-----BEGIN … PRIVATE KEY-----`) and the
//!   password in a URL (`scheme://user:password@host`).
//!
//! Not covered: a bare value with nothing to mark it (a password alone on
//! a line, a token in a table), and encodings of a secret (base64, hex).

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
/// `"client_secret": "…"`: a value of eight characters or more assigned,
/// on one line, to a name that ends with one of those words. The name,
/// the sign and the quotes stay.
static SECRET_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"(?i)\b([A-Za-z0-9_.-]*(?:(?:api|secret|access|private|auth|signing|encryption)[_-]?key|token|secret|password|passwd|passphrase))(["']?[ \t]*[:=][ \t]*)(["']?)([^\s"']{8,})"#,
    )
});

/// A value that reads as code, not as a secret: a name followed by what
/// opens a type's parameters, a call, a path or a block.
static CODE_VALUE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z_][A-Za-z0-9_]*(?:<|\(|::|\{)"));

/// A PEM private key, to its end line or, cut short, to the end of the
/// text.
static PRIVATE_KEY_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
    )
});

/// The password in `scheme://user:password@host`.
static URL_PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\b([A-Za-z][A-Za-z0-9+.-]*://[^\s/:@]+:)[^\s/@]+@"));

/// `text` with what reads as a secret replaced by [`REDACTED`].
pub fn redact_secrets(text: &str) -> String {
    let text = PRIVATE_KEY_BLOCK.replace_all(text, REDACTED);
    let text = URL_PASSWORD.replace_all(&text, format!("${{1}}{REDACTED}@"));
    let text = BEARER_TOKEN.replace_all(&text, format!("Bearer {REDACTED}"));
    let text = KEYS.replace_all(&text, REDACTED);
    let text = SECRET_ASSIGNMENT.replace_all(&text, |found: &regex::Captures<'_>| {
        if CODE_VALUE.is_match(&found[4]) {
            found[0].to_string()
        } else {
            format!("{}{}{}{REDACTED}", &found[1], &found[2], &found[3])
        }
    });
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
            // Split so secret scanners don't take the fixture for a real key.
            (
                format!("{}SyA-abcdefghijklmnopqrstuvwxyz01234 used", "AIza"),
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
            // A name that ends with the word, whatever comes before it.
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENGbPxRfiCY".to_string(),
                format!("AWS_SECRET_ACCESS_KEY={r}"),
            ),
            (
                "signing-key: 0123456789abcdef".to_string(),
                format!("signing-key: {r}"),
            ),
            // A private key block, whole or cut short.
            (
                "key:\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNz\nAAAA\n-----END OPENSSH PRIVATE KEY-----\ndone"
                    .to_string(),
                format!("key:\n{r}\ndone"),
            ),
            (
                "-----BEGIN RSA PRIVATE KEY-----\nMIIEow".to_string(),
                r.to_string(),
            ),
            // The password in a URL.
            (
                "DATABASE_URL at postgres://app:s3cr3t@db.internal:5432/app".to_string(),
                format!("DATABASE_URL at postgres://app:{r}@db.internal:5432/app"),
            ),
            // Not secrets.
            ("Bearer of good news".to_string(), "Bearer of good news".to_string()),
            ("Bearer abcdefghijklmno".to_string(), "Bearer abcdefghijklmno".to_string()),
            ("the task-list-of-twenty-something-items".to_string(), "the task-list-of-twenty-something-items".to_string()),
            ("sk-short".to_string(), "sk-short".to_string()),
            ("AKIAABCDEFGHIJKLMNOPQ".to_string(), "AKIAABCDEFGHIJKLMNOPQ".to_string()),
            ("prompt_tokens = usage.prompt_tokens".to_string(), "prompt_tokens = usage.prompt_tokens".to_string()),
            ("tokens: Vec<String>".to_string(), "tokens: Vec<String>".to_string()),
            ("max_tokens = 16384000".to_string(), "max_tokens = 16384000".to_string()),
            ("token_limit = 150_000_000".to_string(), "token_limit = 150_000_000".to_string()),
            ("passwords: [first-entry, second-entry]".to_string(), "passwords: [first-entry, second-entry]".to_string()),
            ("password: Option<String>".to_string(), "password: Option<String>".to_string()),
            ("let password = read_password()?;".to_string(), "let password = read_password()?;".to_string()),
            ("secret: SecretString::new(value)".to_string(), "secret: SecretString::new(value)".to_string()),
            ("The secret:\n\nimplementation detail".to_string(), "The secret:\n\nimplementation detail".to_string()),
            ("password =\n    correcthorsebattery".to_string(), "password =\n    correcthorsebattery".to_string()),
            ("password: short".to_string(), "password: short".to_string()),
            ("http://localhost:8080/path@v2 and git@github.com:org/repo.git".to_string(), "http://localhost:8080/path@v2 and git@github.com:org/repo.git".to_string()),
            ("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----".to_string(), "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----".to_string()),
        ] {
            assert_eq!(redact_secrets(&text), expected, "{text}");
        }
    }
}
