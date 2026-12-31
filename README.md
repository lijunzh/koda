<p align="center">
  <img src="https://raw.githubusercontent.com/lijunzh/koda/main/docs/src/assets/koda-logo.png" alt="Koda's logo: a bear's paw print" width="128">
</p>

# Koda

[![CI](https://github.com/lijunzh/koda/actions/workflows/ci.yml/badge.svg)](https://github.com/lijunzh/koda/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/koda-cli.svg)](https://crates.io/crates/koda-cli)
[![Docs](https://img.shields.io/badge/docs-lijunzh.github.io%2Fkoda-blue)](https://lijunzh.github.io/koda/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://github.com/lijunzh/koda/blob/main/LICENSE)

<!-- The manual's first page shows the text between these two marks. -->
<!-- ANCHOR: intro -->
**Koda is an open-source AI coding agent that keeps its commands in a sandbox,
whichever model you use.** It reads and edits your project and runs commands, on
macOS and Linux: in the terminal, in a desktop app (Apple Silicon Macs) or from a
script.

- **Sandboxed from the first run.** Inside the sandbox a command can change your
  project and the temporary folders, not your other files, and reaches no website you
  haven't allowed. The operating system enforces that.
  See [what it protects against, and what it
  doesn't](https://lijunzh.github.io/koda/sandbox.html#what-it-protects-against).
- **Your choice of model.** Claude, OpenAI, Gemini and [eight more hosted
  providers](https://lijunzh.github.io/koda/providers.html), or your own
  llama.cpp, LM Studio, Ollama or vLLM server.
- **Fewer interruptions.** Edits and commands inside the sandbox run without asking.
  A command that reaches for a new website asks you. One that has to leave the
  sandbox, or could lose work, goes to [a second
  model](https://lijunzh.github.io/koda/approval.html#the-second-model) if you use
  Claude through Anthropic's API, and to you otherwise.
- **No telemetry, no Koda account.** Threads, settings and keys stay on your
  machine. The conversation, with the files the model reads, goes to the provider you
  choose, or [stays with you on a local
  model](https://lijunzh.github.io/koda/privacy.html).
<!-- ANCHOR_END: intro -->

<img src="https://raw.githubusercontent.com/lijunzh/koda/main/docs/src/assets/koda-terminal.png" alt="Koda in a terminal: it fixed a failing test, and asks before its download reaches a website" width="800">

## Try it

With Homebrew, on an Apple Silicon Mac or Linux:

```bash
brew tap lijunzh/koda
brew install koda
```

With Cargo and the current stable Rust, also on an Intel Mac:

```bash
cargo install koda-cli --locked
```

Linux also needs bubblewrap for the sandbox (`apt install bubblewrap`). Then run
`koda` in a project.

The first run asks for a provider and its API key. Without a key, `koda --oss`
downloads a local model and runs it with llama.cpp (`brew install llama.cpp`). On
most machines that is a small one, to see how Koda works; [real coding needs a
bigger one](https://lijunzh.github.io/koda/local-models.html).

| More ways to start | |
|---|---|
| `koda "why do the auth tests fail?"` | With a prompt |
| `koda resume --last` | In this project's latest thread |
| `koda exec "fix the failing test"` | Without the terminal UI, for scripts and CI |
| `koda app` | The desktop app (Apple Silicon Macs, installed with Homebrew) |

[Installation](https://lijunzh.github.io/koda/installation.html) has release
binaries, PDF support and updating.

## Why not Claude Code or Codex?

If you have a Claude or ChatGPT plan and are happy with its models, use theirs:
Koda needs an API key or a local model, and is younger and smaller. Koda is for you
if you want a sandbox that is on by default and a wide choice of models, Claude
included.

| | Koda | Claude Code | Codex |
|---|---|---|---|
| Commands sandboxed by default | Yes | No, [you turn it on](https://code.claude.com/docs/en/sandboxing) | Yes |
| Models | 11 hosted providers and local servers | Claude | OpenAI's, local ones through Ollama or LM Studio, and others that support the Responses API |
| Open source | MIT | No | Apache 2.0 |

As of December 2026.

## Why Koda exists

Koda began as a way to run coding agents on local models and learn how they work.
It is also meant to be an agent that no model company controls: use their APIs if
you like, and switch when you want to, with your threads and settings still on your
own machine.

## Help build it

Koda has one maintainer, and both a terminal UI and a desktop app to keep up with. It
won't get there without help:

- **Use it, and [report what
  breaks](https://github.com/lijunzh/koda/issues/new?template=bug_report.md).** That
  helps as much as code.
- **Pick up a [good first
  issue](https://github.com/lijunzh/koda/labels/good%20first%20issue).** Most name the
  file to start in and the test to add, and no test needs an API key.
- **Send your agent.** Issues and pull requests written by AI are welcome when they
  [show that they
  work](https://github.com/lijunzh/koda/blob/main/CONTRIBUTING.md#working-with-ai-agents).

[CONTRIBUTING.md](https://github.com/lijunzh/koda/blob/main/CONTRIBUTING.md) has the
rest.

## Documentation

- [**User manual**](https://lijunzh.github.io/koda/)
- [**Changelog**](https://github.com/lijunzh/koda/blob/main/CHANGELOG.md)

## Crates

`koda-cli` is the program. The others are its parts, published so it can be;
their APIs aren't stable before 1.0.

| Crate | What it is |
|---|---|
| [koda-cli](https://crates.io/crates/koda-cli) | The `koda` program: the command line, `koda exec` and `koda serve` |
| [koda-tui](https://crates.io/crates/koda-tui) | The TUI that `koda` opens |
| [koda-client](https://crates.io/crates/koda-client) | The client API. Start here to embed Koda |
| [koda-protocol](https://crates.io/crates/koda-protocol) | The client protocol: JSON-RPC 2.0 messages and their types |
| [koda-server](https://crates.io/crates/koda-server) | Koda's host: threads, settings and MCP, behind the protocol |
| [koda-core](https://crates.io/crates/koda-core) | The engine: the agent loop, tools, approval and compaction |
| [koda-providers](https://crates.io/crates/koda-providers) | Model providers and the model tables |
| [koda-oss](https://crates.io/crates/koda-oss) | `koda --oss`: a local model on llama.cpp |
| [koda-sandbox](https://crates.io/crates/koda-sandbox) | The kernel sandbox |
| [koda-command](https://crates.io/crates/koda-command) | Shell command classification |
| [koda-search](https://crates.io/crates/koda-search) | The `grep` and `find` that Koda's shell gives the model |
| [koda-git](https://crates.io/crates/koda-git) | Running `git` so that a repository's config can't run programs |
| [koda-mcp](https://crates.io/crates/koda-mcp) | The MCP client |
| [koda-skills](https://crates.io/crates/koda-skills) | Skills: finding and loading `SKILL.md` files |
| [koda-memory](https://crates.io/crates/koda-memory) | Instruction files (`AGENTS.md`, `CLAUDE.md`) |
| [koda-config](https://crates.io/crates/koda-config) | `config.toml`: reading, checking and editing it |
| [koda-state](https://crates.io/crates/koda-state) | Stored threads and the log database |

## License

MIT
