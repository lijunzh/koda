# Sample config.toml

Every setting Koda reads from `~/.config/koda/config.toml`, in one file you
can copy. Everything is commented out: Koda runs without a config file, and
each comment says what happens when a setting is unset. Uncomment the ones you
want.

You rarely need to write this file by hand: `/model` and `/provider` save
your choices in it, and `koda mcp add` adds servers, keeping your comments.
`-c key=value` overrides any key for one run, and `--model`, `--mode` and the
other flags win over both. See [Configuration](./configuration.md) for the
order, and [Environment variables](./environment.md) for what stays in the
environment: API keys and a few others.

A key Koda doesn't know gets a warning at startup naming it and the file
(`Unknown key `model_temperatur` …; Koda ignores it`), so a typo shows. An
unknown key in `-c` stops the run instead.

```toml
# ~/.config/koda/config.toml

# ── Model ──────────────────────────────────────────────────────────────

# The model a new session starts with: an alias that follows the newest
# model in its line (claude-opus, claude-sonnet, claude-haiku,
# claude-fable), or a model id.
# Unset: Claude Sonnet, through Anthropic.
# model = "claude-opus"

# The provider: anthropic, openai, gemini, groq, grok, deepseek, mistral,
# minimax, openrouter, together, fireworks, lm-studio, ollama, vllm or
# llama-cpp. Unset: the model alias's provider, else anthropic.
# model_provider = "anthropic"

# Reasoning effort. Claude: low, medium, high, xhigh or max. Other servers
# get it as `reasoning_effort`, which they may ignore.
# Unset: the level Claude Code uses for the model.
# model_reasoning_effort = "high"

# The context window in tokens, for a server that doesn't report its own.
# Unset: what the server reports, else Koda's table for the model.
# model_context_window = 131072

# What the model takes besides text, over the server's answer and Koda's
# table: for a local vision model whose server doesn't say. Values: "text",
# "image", "pdf".
# Unset: what the server reports, else Koda's table (text only for an
# unknown model).
# model_input_modalities = ["text", "image"]

# The most tokens one reply may use.
# Unset: Koda's default for the model; 32,768 for a local server.
# model_max_output_tokens = 32768

# Sampling temperature, 0.0 to 2.0. Unset: the model's default.
# model_temperature = 0.2

# A thinking budget in tokens, for Gemini models only; Claude uses
# model_reasoning_effort.
# model_thinking_budget = 8192

# ── Local model (koda --oss) ───────────────────────────────────────────

# The local provider --oss uses: llama-cpp (Koda starts and stops its
# server), lm-studio or ollama (Koda connects to the one running).
# Unset: llama-cpp.
# oss_provider = "llama-cpp"

# The model --oss runs on llama.cpp: a Hugging Face <repo>:<quant>, or the
# path of a .gguf file. Unset: Qwen3.8-Flash-Next on a Mac with 128 GB,
# else (Linux included) the 1 GB LFM3-1.7B quick try.
# oss_model = "ornith-ai/Ornith-1.5-35B-A3B-GGUF:Q4_K_M"

# macOS: refuse to start a model while the GPU is busy (another model
# server, a model loaded in LM Studio, or the GPU in use). Unset: true.
# oss_check_gpu = false

# ── Sessions ───────────────────────────────────────────────────────────

# The trust mode a new session starts in: auto or plan.
# Unset: auto.
# mode = "plan"

# The agent sessions run: a built-in (default, task, explore) or the name
# of a JSON file in .koda/agents/ or ~/.config/koda/agents/.
# Unset: default.
# agent = "default"

# Compact as soon as a turn's last reply is in, once this share (1-100) of
# the context window is used. Unset or 0: off; Koda still compacts at 85%
# before a model call.
# model_post_turn_compact_threshold_percent = 85

# Compact once a request reaches this many tokens (Codex's setting), never past
# 90% of the window. Unset: Koda compacts at 85%. The app's Context card sets it.
# model_auto_compact_token_limit = 300000

# false sends an @-mentioned file's path only, for the model to read
# itself, as Codex does. Unset: true, the file's contents are sent.
# file_mentions = false

# Have the model end its commit messages with
# `Co-authored-by: Koda <noreply@lijunzhu.info>` and add a "Generated with
# Koda" line to its pull requests, as Codex does. Unset: true.
# commit_attribution = false

# false turns goals off: no GetGoal, CreateGoal or UpdateGoal for the
# model, and no turns Koda starts on a goal by itself (/goal). Unset: true.
# goals = false

# false brings back the Grep, Glob and List tools; on by default, the model
# searches with grep and find through Bash, which run the ugrep and bfs
# built into koda, as in Claude Code. Unset: true.
# shell_search = false

# false stops the suggested next prompt the desktop app shows after a reply,
# as Claude Code's prompt suggestions: one short request to the model after
# each of your turns. Read as a session starts or resumes. Unset: true.
# prompt_suggestions = false

# Who decides a goal is achieved: "self", the working model after its
# completion audit, as in Codex, or "evaluator", a check after each turn
# that reads the conversation, as in Claude Code. Unset: "self".
# goal_judge = "evaluator"

# Minutes a goal waits on running background work before Koda checks in
# on it (later check-ins wait twice as long, up to four times this). 0
# turns check-ins off. Unset: 30, as Claude Code's.
# goal_checkin_minutes = 60

# The most tokens any goal may use, and the budget of a goal set without
# one, as Codex's max_goal_token_budget. Unset: no limit.
# max_goal_token_budget = 2000000

# Minutes a background command may run in a session nobody attends
# (koda exec), as Claude Code's time limit in claude -p; the model's
# timeout can ask for up to 2 hours. 0 turns the limit off. Unset: 10.
# background_time_limit_minutes = 30

# The model /review runs on, as Codex's review_model. Unset: the
# session's own model.
# review_model = "claude-haiku-5-5"

# The folder you keep notes in, such as an Obsidian vault. Sessions are
# told where it is; writing there asks first, and "this session" covers
# the whole vault. Absolute, or starting with "~/". Unset: none.
# notes_vault = "~/notes"

# Text added to the end of the system prompt, as Codex's developer
# instructions. Unset: none.
# developer_instructions = "Answer in British English."

# Tokens one turn may spend, sub-agents included: input not read from the
# cache, plus output. Near it the model is told to wrap up; at it the turn
# stops. At least 20000. Unset: no limit.
# turn_token_budget = 200000

# WebSearch calls a session may make, shared by its sub-agents, as Claude
# Code caps them. Unset: 200.
# max_web_searches_per_session = 200

# WebSearch calls the budget gets back per hour. Unset: 100 in a session
# you attend, 0 in one nobody does (koda exec).
# web_search_refills_per_hour = 100

# How long a request (an approval, a question, the loop cap) waits for a
# client on the shared server (`koda serve`) before Koda answers no.
# Unset: 86400, a day.
# approval_wait_timeout_secs = 3600

# How long a session on the shared server stays open with no client and
# nothing running (no turn, no request waiting, no background agent or
# command), as Codex's `thread_unload_delay_secs`. Closing it stops its
# goal. Unset: 60.
# session_unload_delay_secs = 86400

# How long the shared server, making way for a newer Koda, waits for its
# sessions' background agents and commands, as Codex's daemon's
# `shutdownGraceSeconds`; running turns are waited for as long as they
# take. 0 to 300; 0 stops once turns have ended. Agents still running go
# on in the new server. Unset: 60.
# shutdown_grace_secs = 300

# Also write the log to <log_dir>/koda.log, at RUST_LOG's level. "~/" is
# your home folder; a relative path is under ~/.config/koda/.
# Unset: only the log database (see the Debugging chapter).
# log_dir = "logs"

# ── Providers ──────────────────────────────────────────────────────────
# One table per provider id, with its endpoint and its retries.

# [model_providers.llama-cpp]
# The server's address. Unset: the provider's default
# (llama-cpp: http://localhost:8080/v1, lm-studio: http://localhost:1234/v1).
# base_url = "http://127.0.0.1:8080/v1"
# Retries after a request fails with a rate limit, server error or network
# error (at most 100; 0 turns them off). Unset: 4.
# request_max_retries = 4
# Retries for a reply whose stream fails partway (at most 100). Unset: 5.
# stream_max_retries = 5
# Milliseconds a reply may go silent before the connection counts as lost;
# 0 turns the limit off. Unset: 300000 (5 minutes), or 1800000 (30 minutes)
# for a provider without an API key, such as a local server.
# stream_idle_timeout_ms = 1800000

# ── MCP servers ────────────────────────────────────────────────────────
# Every new session starts these; `/mcp reconnect` brings open sessions in
# line. `koda mcp add` writes them for you.

# A server Koda starts as a command (stdio):
# [mcp_servers.playwright]
# command = "npx"
# args = ["-y", "@playwright/mcp"]
# env = { DEBUG = "0" }                       # variables set for it
# env_vars = ["GITHUB_TOKEN"]                 # passed on from Koda's environment;
#                                             # unset: only HOME, PATH and a few more
# cwd = "/path/to/folder"                     # unset: where Koda was started
# enabled_tools = ["navigate", "click", "screenshot"]   # only these, or:
# disabled_tools = ["close"]                  # all but these (enabled_tools wins)
# startup_timeout_sec = 30                    # unset: 30
# tool_timeout_sec = 120                      # unset: 120
# tool_input_schema_max_bytes = 5000          # unset: 5000; larger schemas shrink
# omit_tools_from = ["deferred"]              # send its tools up front always
# required = true                             # unset: false; true: a session
#                                             # doesn't start without it

# A server over HTTP:
# [mcp_servers.docs]
# url = "https://mcp.example.com/mcp"
# bearer_token_env_var = "DOCS_MCP_TOKEN"     # the variable holding its token
# http_headers = { "X-Team" = "platform" }    # sent with every request
# scopes = ["read"]                           # what `koda mcp login` asks for;
#                                             # unset: all the server offers

# ── TUI ────────────────────────────────────────────────────────────────

# [tui]
# Colour code blocks and diffs. Unset: true.
# syntax_highlight = false
# Notify when a turn ends, a tool call waits for approval or the model asks
# a question. Unset: true. Or only some of them:
# notifications = ["approval-requested", "user-input-requested"]
# How: a desktop notification (OSC 9) in Ghostty, iTerm2, Kitty, Warp and
# WezTerm, the bell elsewhere. Unset: "auto". Or "osc9", "osc777", "bel".
# notification_method = "bel"
# When: only while the terminal isn't focused. Unset: "unfocused". Or "always".
# notification_condition = "always"
# The view a session starts in: "default" (unset), "verbose" (every step in
# full, as Ctrl+O) or "focus" (a finished turn as prompt, one line, answer).
# /focus saves it.
# view_mode = "focus"

# ── Sandbox ────────────────────────────────────────────────────────────

# [sandbox]
# macOS: let commands listen on any local port and reach any port on
# localhost, not only the servers Koda started. Unset: false.
# allow_local_binding = true

# [sandbox.network.domains]
# Hosts sandboxed commands reach without asking ("allow") or never reach
# ("deny"), as Codex's network.domains. GitHub asks unless allowed here.
# "github.com" = "allow"
# "api.github.com" = "allow"
```

## A starting point

Most people need two or three lines. For Claude with a key in your
environment, nothing at all. For a local model on `llama-server`:

```toml
model_provider = "llama-cpp"

[model_providers.llama-cpp]
base_url = "http://127.0.0.1:8080/v1"
```

To start each session in Plan, which only looks until you switch to Auto, and
to see files you mention only by path:

```toml
mode = "plan"
file_mentions = false
```
