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
**Koda is an AI coding agent for macOS and Linux.** It reads and edits your
project, runs commands in a kernel sandbox, and works with Claude,
OpenAI-compatible servers and local models. Use it in the terminal, in a
desktop app (Apple Silicon Macs), or from a script.

- **Two modes.** Auto, the default, edits files and runs commands inside the
  sandbox without asking. A destructive command, or one that leaves the
  sandbox, is checked by a second Claude model or asks you, and a host you
  haven't allowed asks. Plan only looks, and proposes a plan.
- **A kernel sandbox around every command:** Seatbelt on macOS, bubblewrap on
  Linux. See [what it protects
  against](https://lijunzh.github.io/koda/sandbox.html#what-it-protects-against).
- **Your choice of model:** [15
  providers](https://lijunzh.github.io/koda/providers.html), local servers
  among them. `koda --oss` starts a [local
  model](https://lijunzh.github.io/koda/local-models.html) for you, with no
  API key.
- **Your data:** sessions, settings and keys stay on your machine, in
  `~/.config/koda`. What you send the model, including the files it reads,
  goes to the provider you choose. No telemetry. See [Privacy &
  data](https://lijunzh.github.io/koda/privacy.html).
<!-- ANCHOR_END: intro -->

## Install

```bash
# Homebrew (Apple Silicon Macs and Linux)
brew tap lijunzh/koda
brew install koda

# Cargo (current stable Rust; also how to install on an Intel Mac)
cargo install koda-cli --locked
```

Linux also needs bubblewrap for the sandbox (`apt install bubblewrap`).
[Installation](https://lijunzh.github.io/koda/installation.html) has the
desktop app, PDF support, building from source and updating.

## Run

```bash
koda                                   # the full-screen TUI
koda "why do the auth tests fail?"     # the TUI, starting with a prompt
koda exec "fix the failing test"       # one prompt without the TUI, for scripts and CI
koda exec < task.md                    # the prompt from a file
koda resume --last                     # pick up this project's latest session
koda --oss                             # a local model, no API key (needs llama.cpp)
koda app                               # the desktop app (Apple Silicon Macs, with Homebrew)
```

The first run asks for a provider and its API key; `/provider` changes them
later. `/help` lists the commands and keys.

## Documentation

- [**User manual**](https://lijunzh.github.io/koda/)
- [**Changelog**](https://github.com/lijunzh/koda/blob/main/CHANGELOG.md)
- [**Contributing**](https://github.com/lijunzh/koda/blob/main/CONTRIBUTING.md)

## Crates

`koda-cli` is the program. The others are its parts, published so it can be;
their APIs aren't stable before 1.0.

| Crate | What it is |
|---|---|
| [koda-cli](https://crates.io/crates/koda-cli) | The `koda` program: the command line, `koda exec` and `koda serve` |
| [koda-tui](https://crates.io/crates/koda-tui) | The TUI that `koda` opens |
| [koda-client](https://crates.io/crates/koda-client) | The client API. Start here to embed Koda |
| [koda-protocol](https://crates.io/crates/koda-protocol) | The client protocol: JSON-RPC 2.0 messages and their types |
| [koda-server](https://crates.io/crates/koda-server) | Koda's host: sessions, settings and MCP, behind the protocol |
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
| [koda-state](https://crates.io/crates/koda-state) | Stored sessions and the log database |

## License

MIT
