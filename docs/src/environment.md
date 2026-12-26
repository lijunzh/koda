# Environment variables

Koda's settings are in [`config.toml`](./config-sample.md). The environment holds API keys,
your proxy, logging and where Koda's folder is. A variable for a setting, such as
`KODA_MODEL`, does nothing.

## API keys

| Provider | Variable |
|---|---|
| Anthropic | `ANTHROPIC_API_KEY` |
| OpenAI | `OPENAI_API_KEY` |
| Google Gemini | `GEMINI_API_KEY` |
| Groq | `GROQ_API_KEY` |
| Grok / xAI | `XAI_API_KEY` |
| DeepSeek | `DEEPSEEK_API_KEY` |
| Mistral | `MISTRAL_API_KEY` |
| MiniMax | `MINIMAX_API_KEY` |
| OpenRouter | `OPENROUTER_API_KEY` |
| Together AI | `TOGETHER_API_KEY` |
| Fireworks AI | `FIREWORKS_API_KEY` |
| A server of your own that wants a key | `KODA_API_KEY` |
| Brave Search, for [web search](./tools.md#web-search) | `BRAVE_API_KEY` |

You don't need these, but for `KODA_API_KEY`: `/key` saves a key in Koda's database. A variable
wins over a saved key if it was there when [Koda's
server](./background-server.md#things-to-know) started.

## The rest

| Variable | Effect |
|---|---|
| `XDG_CONFIG_HOME` | Koda's folder is `$XDG_CONFIG_HOME/koda`. Unset: `~/.config/koda` |
| `HTTPS_PROXY`, `HTTP_PROXY` | Koda reaches model providers through this proxy, except on your own machine |
| `NO_PROXY` | Hosts that Koda reaches without the proxy, with commas: `llm.example.com,192.168.0.0/16` |
| `PROXY_USER`, `PROXY_PASS` | The proxy's user and password, if its address has none |
| `KODA_ACCEPT_INVALID_CERTS=1` | Accept any certificate from a provider on `localhost`, such as a server with a self-signed one |
| `RUST_LOG` | How much goes into the [log file](./troubleshooting.md#the-log), such as `debug`, if you set `log_dir` |
| `RUST_BACKTRACE=1` | A backtrace if Koda crashes |

## What commands see

A command the model runs doesn't get your environment. It gets a fixed set: your user and
locale, `PATH`, `TERM`, the temporary folder, and for some tools their own, such as `CARGO_HOME`
for `cargo` and the `GIT_*` identity for `git`. API keys and tokens aren't among them, so `env`
can't bring one into the conversation.

**Your proxy's address,** which may hold a password, isn't either. In the
[sandbox](./sandbox.md#reaching-a-host) a command goes through Koda's own proxy, which goes
through the one in `HTTPS_PROXY` if that names a host and a port and needs no login. A command you
let run outside the sandbox gets the address whole. No command gets `PROXY_USER` or `PROXY_PASS`.

[MCP servers](./mcp.md#a-servers-environment) don't get your environment either, nor do `git`,
where Koda runs it for itself, the [desktop app](./desktop-app.md) when `koda app` opens it, and
the `llama-server` of [`koda --oss`](./local-models.md). That one gets the settings of llama.cpp
and the GPU libraries, and `HF_TOKEN` and your proxy if it asks Hugging Face for the model.

**On macOS, a command can read the environment of your other programs,** in the sandbox too. So a
key is in reach if you exported it in the shell you started another program from, or passed it to
an MCP server with `env` or `env_vars`. The same goes for an `HF_TOKEN` that `llama-server` got,
and for a program you start in the desktop app's Terminal outside the sandbox, which has the
environment of Koda's server. A key saved with `/key` is in no environment.
