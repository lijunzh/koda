//! Model context window lookup.
//!
//! Maps model names to their known context window sizes (in tokens).
//! Falls back to a default (128K) for unknown models.
//!
//! Context window size drives:
//! - Output caps (`koda_core::output_caps`) — larger windows get more tool output
//! - Auto-compaction threshold — triggers at 85% of the context window

use crate::provider_catalog::ProviderType;

/// Default context window when the model is unknown.
const DEFAULT_CONTEXT: usize = 128_000;

/// Minimum context window (safety floor for local/unknown models).
const MIN_CONTEXT: usize = 4_096;

/// A Llama that the table doesn't know: a low guess, for a server the user
/// runs, which may have been started with a small window.
const UNKNOWN_LLAMA: usize = 4_096;

/// Look up the context window size for a model by name.
///
/// Matches known models by prefix/pattern. Returns the full context window
/// in tokens. The caller should apply a usage budget (e.g., 95%) to leave
/// room for the response.
///
/// # Examples
///
/// ```
/// use koda_providers::model_context::context_window_for_model;
///
/// assert_eq!(context_window_for_model("claude-sonnet-5-5"), 1_000_000);
/// assert_eq!(context_window_for_model("gpt-4o"), 128_000);
/// assert_eq!(context_window_for_model("gemini-2.5-pro"), 1_048_576);
///
/// // Unknown models get a conservative default:
/// assert_eq!(context_window_for_model("mystery-model"), 128_000);
/// ```
pub fn context_window_for_model(model: &str) -> usize {
    let m = model.to_lowercase();

    // ── Anthropic ─────────────────────────────────────
    // Every current Claude model, 5.x and Fable, has a 1M-token window
    // (checked 2026-10-27 against
    // https://platform.claude.com/docs/en/build-with-claude/context-windows),
    // and Koda is built for the current models: an older one, which has 200K,
    // is warned about and otherwise treated as current. The Models API's
    // `max_input_tokens` replaces this when Koda can read it.
    if m.contains("claude") {
        return 1_000_000;
    }

    // ── OpenAI ────────────────────────────────────────────
    // GPT-6 family (gpt-6-astra, gpt-6.1-sol, gpt-6.1-terra, gpt-6-luna):
    // 1,050,000 tokens per https://developers.openai.com/api/docs/models
    // (checked 2026-10-27).
    if m.starts_with("gpt-6") {
        return 1_050_000;
    }
    if m.starts_with("gpt-4o") || m.starts_with("gpt-4.1") || m.starts_with("chatgpt-4o") {
        return 128_000;
    }
    if m.starts_with("gpt-4-turbo") || m.starts_with("gpt-4-1106") || m.starts_with("gpt-4-0125") {
        return 128_000;
    }
    if m.starts_with("gpt-4") {
        return 8_192;
    }
    if m.starts_with("gpt-3.5-turbo-16k") {
        return 16_384;
    }
    if m.starts_with("gpt-3.5") {
        return 16_384;
    }
    if m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4") {
        return 200_000;
    }

    // ── Google Gemini ─────────────────────────────────────
    if m.contains("gemini-2.5") {
        return 1_048_576;
    }
    if m.contains("gemini-2.0") {
        return 1_048_576;
    }
    if m.contains("gemini-1.5-pro") {
        return 2_097_152;
    }
    if m.contains("gemini-1.5-flash") {
        return 1_048_576;
    }
    if m.contains("gemini") {
        return 1_048_576;
    }

    // ── Grok (xAI) ────────────────────────────────────────
    // Per https://docs.x.ai/docs/models (checked 2026-10-27): grok-4.5,
    // 4.6 and 4.7 have 500K; grok-4.3 and grok-4.20 have 1M.
    if m.starts_with("grok-4.5") || m.starts_with("grok-4.6") || m.starts_with("grok-4.7") {
        return 500_000;
    }
    if m.starts_with("grok-4.3") || m.starts_with("grok-4.20") {
        return 1_000_000;
    }
    if m.starts_with("grok-3") {
        return 131_072;
    }
    if m.starts_with("grok") {
        return 131_072;
    }

    // ── DeepSeek ──────────────────────────────────────────
    // The names of DeepSeek's own API (its price list, 2026-12). Elsewhere the
    // models have longer names, and often a smaller window.
    if ["deepseek-flash", "deepseek-v4-pro", "deepseek-v4-flash"].contains(&m.as_str()) {
        return 1_000_000;
    }
    if m.contains("deepseek") {
        return 128_000;
    }

    // ── Mistral ───────────────────────────────────────────
    if m.contains("mistral-large") {
        return 128_000;
    }
    if m.contains("mistral-medium") {
        return 32_000;
    }
    if m.contains("mistral-small") || m.contains("mistral-7b") {
        return 32_000;
    }
    if m.contains("mixtral") || m.contains("mistral") {
        return 32_000;
    }

    // ── Meta Llama ────────────────────────────────────────
    // Fireworks writes the version as `v3p3`. Llama 4 has at least the
    // default's 128K everywhere; how much more depends on the provider.
    const LLAMA_128K: [&str; 6] = [
        "llama-3.3",
        "llama-3.1",
        "llama-v3p3",
        "llama-v3p1",
        "llama-4",
        "llama4",
    ];
    if LLAMA_128K.iter().any(|name| m.contains(name)) {
        return 128_000;
    }
    if m.contains("llama-3") || m.contains("llama3") || m.contains("llama-v3") {
        return 8_192;
    }
    if m.contains("llama") {
        return UNKNOWN_LLAMA;
    }

    // ── Qwen ──────────────────────────────────────────────
    if m.contains("qwen-2.5") || m.contains("qwen2.5") {
        return 128_000;
    }
    if m.contains("qwen") {
        return 32_000;
    }

    // ── Local / auto-detect ───────────────────────────────
    if m == "auto-detect" {
        return MIN_CONTEXT;
    }

    DEFAULT_CONTEXT
}

/// [`context_window_for_model`] for a model at `provider`. A Llama that the
/// table doesn't know gets the default from a provider with an API key: the
/// low guess is less than Koda's own prompt, so Koda would compact at every
/// turn. Llama 2 does have the small window, wherever it runs.
pub fn context_window_at(model: &str, provider: ProviderType) -> usize {
    let m = model.to_lowercase();
    let window = context_window_for_model(&m);
    let guessed = window == UNKNOWN_LLAMA
        && m.contains("llama")
        && !m.contains("llama-2")
        && !m.contains("llama2");
    if guessed && provider.requires_api_key() {
        DEFAULT_CONTEXT
    } else {
        window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_claude_model_is_current_with_1m() {
        for model in [
            "claude-haiku-5-5",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-fable-5-2",
            // A model released after this table, and one from the older
            // line, which Koda warns about and otherwise treats as current.
            "claude-sonnet-7",
            "claude-haiku-4-5",
        ] {
            assert_eq!(context_window_for_model(model), 1_000_000, "{model}");
        }
    }

    #[test]
    fn test_gpt6_models() {
        assert_eq!(context_window_for_model("gpt-6-astra"), 1_050_000);
        assert_eq!(context_window_for_model("gpt-6.1-sol"), 1_050_000);
        assert_eq!(context_window_for_model("gpt-6-luna"), 1_050_000);
    }

    #[test]
    fn test_gpt4o_models() {
        assert_eq!(context_window_for_model("gpt-4o"), 128_000);
        assert_eq!(context_window_for_model("gpt-4o-mini"), 128_000);
        assert_eq!(context_window_for_model("gpt-4.1"), 128_000);
    }

    #[test]
    fn test_gpt4_legacy() {
        assert_eq!(context_window_for_model("gpt-4"), 8_192);
        assert_eq!(context_window_for_model("gpt-4-0613"), 8_192);
    }

    #[test]
    fn test_gpt4_turbo() {
        assert_eq!(context_window_for_model("gpt-4-turbo"), 128_000);
        assert_eq!(context_window_for_model("gpt-4-turbo-preview"), 128_000);
    }

    #[test]
    fn test_o_series() {
        assert_eq!(context_window_for_model("o1"), 200_000);
        assert_eq!(context_window_for_model("o1-preview"), 200_000);
        assert_eq!(context_window_for_model("o3-mini"), 200_000);
        assert_eq!(context_window_for_model("o4-mini"), 200_000);
    }

    #[test]
    fn test_gemini_models() {
        assert_eq!(context_window_for_model("gemini-2.0-flash"), 1_048_576);
        assert_eq!(context_window_for_model("gemini-2.5-pro"), 1_048_576);
        assert_eq!(context_window_for_model("gemini-1.5-pro"), 2_097_152);
    }

    #[test]
    fn test_grok_models() {
        assert_eq!(context_window_for_model("grok-4.7"), 500_000);
        assert_eq!(context_window_for_model("grok-4.5"), 500_000);
        assert_eq!(context_window_for_model("grok-4.3"), 1_000_000);
        assert_eq!(
            context_window_for_model("grok-4.20-0309-reasoning"),
            1_000_000
        );
        assert_eq!(context_window_for_model("grok-3"), 131_072);
    }

    #[test]
    fn test_deepseek() {
        assert_eq!(context_window_for_model("deepseek-chat"), 128_000);
        assert_eq!(context_window_for_model("deepseek-coder"), 128_000);
        assert_eq!(context_window_for_model("deepseek-flash"), 1_000_000);
        assert_eq!(context_window_for_model("deepseek-v4-pro"), 1_000_000);
        assert_eq!(
            context_window_for_model("deepseek/deepseek-v4-pro"),
            128_000
        );
    }

    #[test]
    fn test_llama_models() {
        assert_eq!(context_window_for_model("llama-3.3-70b-versatile"), 128_000);
        assert_eq!(context_window_for_model("llama-3-8b"), 8_192);
        assert_eq!(
            context_window_for_model("accounts/fireworks/models/llama-v3-8b-instruct"),
            8_192
        );
        for model in [
            "meta-llama/llama-4-scout-17b-16e-instruct",
            "meta-llama/Llama-4-Maverick-17B-128E-Instruct-FP8",
            "llama4:scout",
            "accounts/fireworks/models/llama-v3p1-8b-instruct",
            "accounts/fireworks/models/llama-v3p3-70b-instruct",
        ] {
            assert_eq!(context_window_for_model(model), 128_000, "{model}");
        }
    }

    #[test]
    fn an_unknown_llama_gets_the_default_from_a_provider_with_a_key() {
        for model in ["meta-llama/llama-5-70b", "Llama-Guard"] {
            assert_eq!(context_window_at(model, ProviderType::Groq), 128_000);
            assert_eq!(context_window_at(model, ProviderType::Ollama), 4_096);
        }
        // What the table knows is the same everywhere.
        for (model, window) in [
            ("meta-llama/llama-2-70b-chat", 4_096),
            ("llama-3-8b", 8_192),
            ("llama-3.3-70b-versatile", 128_000),
            ("mystery-model", 128_000),
        ] {
            assert_eq!(context_window_at(model, ProviderType::Together), window);
            assert_eq!(context_window_at(model, ProviderType::Vllm), window);
        }
    }

    #[test]
    fn test_auto_detect_is_conservative() {
        assert_eq!(context_window_for_model("auto-detect"), MIN_CONTEXT);
    }

    #[test]
    fn test_unknown_model_gets_default() {
        assert_eq!(
            context_window_for_model("some-random-model"),
            DEFAULT_CONTEXT
        );
    }

    #[test]
    fn test_case_insensitive() {
        assert_eq!(context_window_for_model("Claude-Sonnet-5-5"), 1_000_000);
        assert_eq!(context_window_for_model("GPT-4O"), 128_000);
    }
}
