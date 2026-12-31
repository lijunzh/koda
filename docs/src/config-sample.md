# Sample config.toml

Every setting Koda reads from `~/.config/koda/config.toml`. All of it is commented out, because
Koda runs without the file; each comment says what happens when a setting is unset. Copy what
you want to change. [Configuration](./configuration.md) says what wins over the file.

```toml
# ── Model ──────────────────────────────────────────────────────────────

# The provider a new thread starts with: anthropic, openai, gemini, groq,
# grok, deepseek, mistral, minimax, openrouter, together, fireworks,
# lm-studio, ollama, vllm or llama-cpp. Unset: lm-studio on this machine.
# model_provider = "anthropic"

# Its model: an alias, such as claude-opus, or a model id. Without
# model_provider it does nothing. Unset: the provider's default.
# model = "claude-opus"

# How hard the model thinks. Claude: low, medium, high, xhigh or max. Other
# servers may ignore it. Unset: a level that suits the model.
# model_reasoning_effort = "high"

# The context window in tokens. Unset: what the server reports, else Koda's
# table.
# model_context_window = 131072

# What the model takes: "text", "image", "pdf". Unset: what the server
# reports, else Koda's table.
# model_input_modalities = ["text", "image"]

# The most tokens one reply may use. Unset: the model's default; 32,768 for a
# local server, or its context window if that is smaller.
# model_max_output_tokens = 32768

# Sampling temperature, 0.0 to 2.0. Unset: the model's default.
# model_temperature = 0.2

# A thinking budget in tokens, for Gemini models only.
# model_thinking_budget = 8192

# ── Local model (koda --oss) ───────────────────────────────────────────

# llama-cpp (Koda starts and stops the server), lm-studio or ollama (Koda
# connects to the one running). Unset: llama-cpp.
# oss_provider = "llama-cpp"

# The model for llama.cpp: a Hugging Face <repo>:<quant>, or the path of a
# .gguf file. Unset: Qwen3.8-Flash-Next on a Mac with 128 GB, else a small
# one to try.
# oss_model = "ornith-ai/Ornith-1.5-35B-A3B-GGUF:Q4_K_M"

# macOS: don't start a model while the GPU is busy. Unset: true.
# oss_check_gpu = false

# ── Threads ───────────────────────────────────────────────────────────

# The mode a new thread starts in: auto or plan. Unset: auto.
# mode = "plan"

# The agent threads run as. Unset: default.
# agent = "default"

# Text added to the end of the system prompt. Unset: none.
# developer_instructions = "Answer in British English."

# The folder you keep notes in. Threads are told where it is, and writing
# there asks. Absolute, or starting with "~/". Unset: none.
# notes_vault = "~/notes"

# false sends only the path of a file you mention, not its contents.
# Unset: true.
# file_mentions = false

# false gives the model Grep, Glob and List instead of searching with grep
# and find through Bash. Unset: true.
# shell_search = false

# false stops the model adding a line about Koda to commits and pull
# requests. Unset: true.
# commit_attribution = false

# false stops the desktop app suggesting your next prompt, which takes one
# short request after each turn. Unset: true.
# prompt_suggestions = false

# Who answers in Auto when a command wants to leave the sandbox or could lose
# work: "auto_review", a second Claude model that checks it for about a cent,
# or "user", you. Works with Claude models. Unset: "auto_review".
# approvals_reviewer = "user"

# The model /review runs on. Unset: the thread's.
# review_model = "claude-haiku-5-5"

# ── Limits ─────────────────────────────────────────────────────────────

# Compact once a request reaches this many tokens; never past 90% of the
# window. Unset: at 85%.
# model_auto_compact_token_limit = 300000

# Compact as soon as a reply is in, once this share (1-100) of the window is
# used. Unset or 0: before the next model call instead.
# model_post_turn_compact_threshold_percent = 85

# The most tokens one turn may spend, at least 20000. Unset: no limit.
# turn_token_budget = 200000

# Web searches a thread may make, and how many it gets back per hour.
# Unset: 200, and 100 an hour in a thread you attend, else 0.
# max_web_searches_per_thread = 200
# web_search_refills_per_hour = 100

# Minutes a background command may run in a thread nobody attends, such as
# koda exec. 0: no limit. Unset: 10.
# background_time_limit_minutes = 30

# ── Goals (/goal) ──────────────────────────────────────────────────────

# false turns goals off. Unset: true.
# goals = false

# Who decides a goal is done: "self", the working model, or "evaluator", a
# check after each turn. Unset: "self".
# goal_judge = "evaluator"

# The most tokens a goal may use, and the budget of one set without.
# Unset: no limit.
# max_goal_token_budget = 2000000

# Minutes a goal waits for background work before Koda checks in on it.
# 0: never. Unset: 30.
# goal_checkin_minutes = 60

# ── Background server ──────────────────────────────────────────────────

# Seconds an approval or a question waits for a window to answer it, before
# the answer is no. Unset: 86400, a day.
# approval_wait_timeout_secs = 3600

# Seconds a thread with no window and nothing running stays open.
# Unset: 60.
# thread_unload_delay_secs = 86400

# Seconds the server waits for background work when a newer Koda takes over,
# 0 to 300. Unset: 60.
# shutdown_grace_secs = 300

# Also write the log to koda.log in this folder. A relative path is under
# ~/.config/koda/. Unset: no file.
# log_dir = "logs"

# ── Providers ──────────────────────────────────────────────────────────
# One table for each provider, under its exact id: lm-studio, not lmstudio.

# [model_providers.llama-cpp]
# Its address. Unset: the provider's usual one.
# base_url = "http://127.0.0.1:9931/v1"
# Retries after a request fails, up to 100. Unset: 4.
# request_max_retries = 4
# Retries for a reply that breaks off, up to 100. Unset: 5.
# stream_max_retries = 5
# Milliseconds a reply may go silent. 0: no limit. Unset: 5 minutes, or 30
# for a provider without an API key.
# stream_idle_timeout_ms = 1800000

# ── MCP servers ────────────────────────────────────────────────────────
# `koda mcp add` writes these for you. The MCP page explains each setting.

# A server Koda starts:
# [mcp_servers.playwright]
# command = "npx"
# args = ["-y", "@playwright/mcp"]
# cwd = "/path/to/folder"
# env = { DEBUG = "0" }
# env_vars = ["GITHUB_TOKEN"]
# enabled_tools = ["navigate", "click", "screenshot"]
# disabled_tools = ["close"]
# startup_timeout_sec = 30
# tool_timeout_sec = 120
# tool_input_schema_max_bytes = 5000
# omit_tools_from = ["deferred"]
# required = true

# A server over HTTP:
# [mcp_servers.docs]
# url = "https://mcp.example.com/mcp"
# bearer_token_env_var = "DOCS_MCP_TOKEN"
# http_headers = { "X-Team" = "platform" }
# scopes = ["read"]

# ── TUI ────────────────────────────────────────────────────────────────

# [tui]
# Colour in code and diffs. Unset: true.
# syntax_highlight = false
# How a turn is shown: "default", "verbose" (every step in full) or "focus"
# (one line and the answer). Unset: "default".
# view_mode = "focus"
# Start with vim editing on. Unset: false.
# vim_mode_default = true
# Notify when a turn ends or Koda waits for you: true, false, or some of
# "agent-turn-complete", "approval-requested", "user-input-requested".
# Unset: true.
# notifications = ["approval-requested", "user-input-requested"]
# "auto", "osc9", "osc777" or "bel". Unset: "auto".
# notification_method = "bel"
# "unfocused" or "always". Unset: "unfocused".
# notification_condition = "always"

# ── Sandbox ────────────────────────────────────────────────────────────

# [sandbox]
# Let commands reach the hosts on your own network that you allowed and, on
# macOS, any port on this machine. Unset: false.
# allow_local_binding = true

# Hosts commands reach without asking ("allow"), or never ("deny").
# [sandbox.network.domains]
# "github.com" = "allow"
# "api.github.com" = "allow"

# Commands that leave the sandbox without asking, by repository: word for
# word, or with " *" at the end every command that starts so, for the few
# commands the manual lists under "Not being asked again".
# [sandbox.commands]
# "/home/you/project" = ["git commit *", "git push"]

# ── Private folders ────────────────────────────────────────────────────

# Folders and files closed to every thread whose project doesn't open them:
# "ask" for one that a project can open and a thread can ask you for, "deny" for one
# that stays closed, and "open" for one inside a closed folder.
# [folder_access]
# "~/notes/family" = "ask"
# "~/notes/passwords.md" = "deny"

# ── The Mac's calendar, mail and messages ──────────────────────────────

# What threads may read of the Mac's own apps. Reading only.
# [mac_apps]
# Ask before a thread first reads each. An app can have an `ask` of its own.
# ask = true

# [mac_apps.calendar]
# enabled = true
# Only these are read. The account tells two of one name apart.
# calendars = [{ name = "Family", account = "iCloud" }]

# [mac_apps.mail]
# enabled = true
# accounts = [{ name = "iCloud", address = "me@example.com" }]

# [mac_apps.messages]
# enabled = true
# ask = false    # allowed in all threads

# ── Memory from past threads ──────────────────────────────────────────
# Experimental and unfinished: nothing uses the summaries yet.

# [memories]
# Summarize earlier threads in the background, one model call each.
# Unset: false.
# generate_memories = true
# The model for it. Unset: the thread's.
# extract_model = "claude-haiku-5-5"
# Threads to summarize at a time (1-128). Unset: 2.
# max_threads_per_startup = 2
# How many days back to look (0-90). Unset: 10.
# max_thread_age_days = 10
# Hours a thread must have been left alone (1-48). Unset: 6.
# min_thread_idle_hours = 6
# Minutes Koda must have been idle, on a local model (1-1440). Unset: 15.
# local_idle_minutes = 15
# Days an unused summary is kept (0-365). Unset: 30.
# max_unused_days = 30
# These three are accepted but do nothing yet.
# use_memories = true
# consolidation_model = "claude-haiku-5-5"
# max_raw_memories_for_consolidation = 256
```
