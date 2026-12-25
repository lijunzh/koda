# Providers & model aliases

| Provider | `--provider` | API key | Default model |
|---|---|---|---|
| Anthropic | `anthropic` | `ANTHROPIC_API_KEY` | `claude-sonnet-5-6` |
| OpenAI | `openai` | `OPENAI_API_KEY` | `gpt-6-astra` |
| Google Gemini | `gemini` | `GEMINI_API_KEY` | `gemini-flash-latest` |
| Groq | `groq` | `GROQ_API_KEY` | `llama-3.3-70b-versatile` |
| Grok / xAI | `grok` | `XAI_API_KEY` | `grok-4.7` |
| DeepSeek | `deepseek` | `DEEPSEEK_API_KEY` | `deepseek-chat` |
| Mistral | `mistral` | `MISTRAL_API_KEY` | `mistral-large-latest` |
| MiniMax | `minimax` | `MINIMAX_API_KEY` | `minimax-text-01` |
| OpenRouter | `openrouter` | `OPENROUTER_API_KEY` | `anthropic/claude-sonnet-5.5` |
| Together AI | `together` | `TOGETHER_API_KEY` | `meta-llama/Llama-3.3-70B-Instruct-Turbo` |
| Fireworks AI | `fireworks` | `FIREWORKS_API_KEY` | `accounts/fireworks/models/llama-v3p3-70b-instruct` |
| LM Studio | `lm-studio` | None | The first one the server lists |
| Ollama | `ollama` | None | The first one the server lists |
| vLLM | `vllm` | None | The first one the server lists |
| llama.cpp | `llama-cpp` | None | The first one the server lists |

Pick one with `/provider`, and a model of it with `/model`. `/key` saves an API key. For
servers on your own machine, see [Local models](./local-models.md).

Gemini gets far less testing than Claude; see its
[known limitations](https://github.com/lijunzh/koda/issues/1473).

## Any OpenAI-compatible server

Name the provider it is like, and its address:

```bash
koda --provider llama-cpp --base-url http://192.168.1.20:9931/v1
```

With the address alone, Koda goes by the host: `api.groq.com` is Groq, and gets your Groq key. An
address that belongs to none of the providers above counts as a server of your own, and Koda goes by
the port: 9931 or 8080 is llama.cpp, 11434 Ollama, 8000 vLLM, and any other LM Studio. It gets none
of your providers' keys, only `KODA_API_KEY` if you set that.

**For a gateway that takes a provider's key,** such as OpenAI's, name the provider:

```bash
koda --provider openai --base-url https://gateway.example.com/v1
```

A model alias doesn't name it for an address: `--model claude-opus` needs `--provider anthropic` there.
A saved session doesn't either: to take one to another gateway, `koda fork <id>` with both flags.

In the TUI, `/provider llama-cpp` asks for the address and remembers it; clear it to go back to the
usual one. For a provider that takes a key, set another address by hand, as here. To go
back, remove its `base_url` and start Koda again:

```toml
model_provider = "llama-cpp"

[model_providers.llama-cpp]
base_url = "http://192.168.1.20:9931/v1"
```

## Model aliases

An alias stands for a model, and on the command line for its provider too:

| Alias | Provider | Model |
|-------|----------|----------------|
| `claude-haiku` | Anthropic | `claude-haiku-5-5` |
| `claude-sonnet` | Anthropic | `claude-sonnet-5-6` |
| `claude-opus` | Anthropic | `claude-opus-5-6` |
| `claude-fable` | Anthropic | `claude-fable-5-2` |
| `gemini-flash-lite` | Gemini | `gemini-flash-lite-latest` |
| `gemini-flash` | Gemini | `gemini-flash-latest` |
| `gemini-pro` | Gemini | `gemini-pro-latest` |

**The Claude aliases follow the newest model** of their line: Koda asks Anthropic when it
starts, and the table is what it uses without an answer. An exact model ID, such as
`claude-opus-5-6`, stays what you typed, and Koda tells you when a newer one is out.

**An exact ID doesn't pick a provider.** `koda --model claude-sonnet-5-6` goes to the provider in
use; add `--provider anthropic`, or use the alias.

## Timeouts and retries

These are set per provider, under `[model_providers.<id>]`. The id is the name in the
`--provider` column above, spelled exactly so: `lm-studio`, not `lmstudio`. Koda ignores a table
with any other name, and says so when its server starts. In `-c` it stops the run.

| Setting | Default | What it does |
|---|---|---|
| `request_max_retries` | 4 | Retries after a rate limit, a server error or a network error |
| `stream_max_retries` | 5 | Retries for a reply that breaks off partway |
| `stream_idle_timeout_ms` | 5 minutes, or 30 for a provider without an API key | How long a reply may go silent before Koda gives up on the connection |

A local server sends nothing while it reads a long prompt, which is why it gets longer.
