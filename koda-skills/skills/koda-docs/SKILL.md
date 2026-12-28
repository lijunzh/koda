---
name: koda-docs
description: The Koda user manual: commands, the TUI, the desktop app, configuration, providers, threads, trust modes, the sandbox, skills, sub-agents, MCP and troubleshooting.
when_to_use: Use when the user asks how to use Koda or how one of its features behaves, how to configure or troubleshoot it, or where to find a setting. Skip requests to do the work itself.
---

# Koda docs

The Koda user manual is published at https://lijunzh.github.io/koda/. Fetch
the pages the question needs with `WebFetch` and answer from them; say which
page the answer came from. If the manual doesn't cover it, say so rather than
guessing.

## Pages

Getting started:

- https://lijunzh.github.io/koda/introduction.html — what Koda is
- https://lijunzh.github.io/koda/installation.html — installing and updating
- https://lijunzh.github.io/koda/quickstart.html — a first thread
- https://lijunzh.github.io/koda/how-koda-works.html — what happens when you send a message
- https://lijunzh.github.io/koda/cli-reference.html — every command-line flag
- https://lijunzh.github.io/koda/headless.html — `koda exec`, headless and CI runs
- https://lijunzh.github.io/koda/serve.html — Koda as a server

Using Koda:

- https://lijunzh.github.io/koda/tui.html — the terminal interface and its keys
- https://lijunzh.github.io/koda/attachments.html — file and image attachments (`@file`)
- https://lijunzh.github.io/koda/commands.html — slash commands
- https://lijunzh.github.io/koda/approval.html — trust modes and approvals
- https://lijunzh.github.io/koda/sandbox.html — the sandbox and the network proxy
- https://lijunzh.github.io/koda/private-folders.html — folders that threads can't read
- https://lijunzh.github.io/koda/mac-apps.html — reading the Mac's calendar, mail and messages

The desktop app:

- https://lijunzh.github.io/koda/desktop-app.html — installing, threads, settings, shortcuts, updates
- https://lijunzh.github.io/koda/desktop-conversation.html — the conversation, prompt box, approvals, reviewing changes, the panes

Managing threads:

- https://lijunzh.github.io/koda/threads.html — resuming, forking and deleting threads
- https://lijunzh.github.io/koda/background-server.html — the background server
- https://lijunzh.github.io/koda/projects.html — projects: threads that belong together, with a folder and instructions
- https://lijunzh.github.io/koda/scheduled-jobs.html — scheduled jobs: something at a time, or again and again
- https://lijunzh.github.io/koda/context.html — the context window and compaction
- https://lijunzh.github.io/koda/memory.html — instruction files (`AGENTS.md`) and memory from past threads

Configuration:

- https://lijunzh.github.io/koda/providers.html — providers and model aliases
- https://lijunzh.github.io/koda/local-models.html — local models
- https://lijunzh.github.io/koda/configuration.html — `config.toml`, precedence and where Koda keeps its files
- https://lijunzh.github.io/koda/config-sample.html — a sample `config.toml`
- https://lijunzh.github.io/koda/environment.html — environment variables and API keys
- https://lijunzh.github.io/koda/agents.html — custom sub-agents
- https://lijunzh.github.io/koda/mixing-models.html — local and remote models in one thread
- https://lijunzh.github.io/koda/skills.html — skills
- https://lijunzh.github.io/koda/mcp.html — MCP servers

Reference:

- https://lijunzh.github.io/koda/tools.html — every tool the model has
- https://lijunzh.github.io/koda/privacy.html — privacy and local data
- https://lijunzh.github.io/koda/troubleshooting.html — the log, what a run did, crashes, reporting a bug
