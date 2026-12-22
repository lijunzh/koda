# Design — Koda

> Design principles, architecture, and key decisions for contributors
> and maintainers.

---

## Vision

Koda is a personal AI assistant that you own. Not a product from a large
company. Not a platform that locks you into one provider. A tool built for
one person — the author — that works with any API and any local model.

Koda is three things: a coding agent shaped for one person, a platform for
trying agentic-framework ideas and measuring them, and a Rust development
platform where agents do much of the work. It works with local models and
remote APIs alike.

The goal is a Claude Code shaped for one person, not a product. Claude
Code, Codex and Cursor are designed for broad adoption with configuration
surfaces for many users. Koda is the opposite: hyper-specific, opinionated,
and changeable with a few prompts and a recompile.

What koda specifically rejects from existing tools:

- **Cursor/Windsurf**: Extension and plugin systems, marketplace
  ecosystems, multi-user configuration surfaces. These create complexity
  that serves breadth of adoption, not depth of capability. Koda compiles
  decisions in, it doesn't configure them at runtime (P1)
- **Claude Code/Codex**: Vendor lock-in to a single provider. Tight
  coupling to one company's API means the tool's ceiling is set by that
  company's roadmap. Koda treats providers as interchangeable (P1)
- **Goose**: Stepped wizards and fullscreen forms that obscure the
  conversation. Multi-frontend architecture (Electron, Ink TUI, CLI)
  that adds process management overhead for frontends that don't get
  used. Koda keeps the conversation as the primary surface and ships
  one binary (P2)
- **Aider**: A git-centric workflow imposed on the user. Koda imposes no
  workflow on its user. Its own machinery is git-native — experiments are
  branches, the eval harness compares refs, sub-agents work in worktrees
  (P1)

These aren't aesthetic preferences — each rejection traces to a
principle.

## Execution Modes

```bash
koda                      # TUI on the shared `koda serve`, started if none answers (default)
koda --no-daemon          # TUI with the host in its own process
koda exec "fix the bug"   # Headless: a host in its own process, no shared server
```

A one-shot run is `koda exec` and nothing else, as in Codex: `koda "..."`
opens the TUI with that prompt rather than running it once, and `koda` with stdin piped stops, since the TUI needs a
terminal. `koda -p` and its `--output-format` were removed in 0.7.0: one way
in keeps one path to maintain, and `koda exec --json` already carries the
summary `--output-format json` printed.

---

## Principles

Principles are truths we enforce on the product, ordered by priority.
They may not be correct for everyone, but we follow them anyway.

### P1: Personal

Koda is built for one person. Not configurable for a group of users —
built for a specific person whose needs can be changed with a few prompts
and a recompile.

- **Any model, any provider.** Cloud APIs, local models, mixed routing.
  No vendor lock-in. The tool serves the person, not the platform
- **Customization over configuration.** If a decision can be made at compile
  time, it must be. Flags that select an execution scenario are fine (`exec`
  for headless) — flags that alter behavior within
  a scenario are not (`--autonomy`, `--model-tier`). If something needs to
  change, change the code.
  
  *Documented exceptions* (each justified by a non-interactive scenario):
  - `--mode auto|plan` (or `mode` in config.toml) — the trust mode a run
    starts in, for headless runs where `Shift+Tab` and `/plan` aren't
    reachable mid-session. `plan` makes a run read-only.
  - `--mcp-config` — the MCP servers for one run, for scripts and evals that
    need exactly those servers. It's endpoint data (P1 below), and nothing is
    saved.
  - `--reasoning-effort` / `--max-context-tokens`, and `-c key=value` for
    any other setting — a run's values over `config.toml`, for scripting
    against a model whose defaults don't fit the task. The host reads them
    for every session of that run; nothing is saved.
  
  Any new flag that doesn't map to one of these scenario carve-outs is a
  P1 violation and should be rejected at PR review.
- **Build only what we need.** Code that isn't written has zero bugs.
  Features that were built but aren't used should be deleted — git preserves
  history
- **Delete aggressively.** Carrying dead code forward degrades every future
  decision because it obscures what the system actually does. No
  "extensibility for later" — trait abstractions and plugin systems have a
  cost even when idle
- **Decide on data.** An idea is a branch. The eval harness measures it on
  koda's own tasks against `main`, and the branch ends merged or deleted
  with its number recorded. Nothing earns complexity by argument
- **Behavior is code; endpoints are data.** What koda does is compiled.
  Where it talks to, which model id it asks for, and how it authenticates
  are data: the keystore, the MCP table, `--provider`, `--model`,
  `--base-url`
- **Latest dependencies, one environment.** Koda runs on its author's
  machine and owes no compatibility to anyone else's. Every dependency and
  the toolchain default to the latest version; an older one needs a stated
  reason. Major bumps are done promptly, by hand. The minimum supported
  Rust version is the pinned toolchain.
- **The latest model outranks backward compatibility.** Koda is built for
  the current Claude models, and an older one gets no code path of its own:
  no thinking budget, no 1M beta, no context table, no special thinking
  replay. It runs as if it were current, with a warning on its first turn
  (`model_effort::older_claude_notice`). A Claude model newer than Koda's
  tables is treated as current too, on its own default effort
  unless one is chosen.

### P2: Simple enough to own alone

One person builds it, one person maintains it, one person debugs it.
This is the principle that prevents koda from becoming Cursor. Cursor is
capable but complex — extension systems, agent modes, model routing
tiers, configuration surfaces. Koda chooses simplicity: fewer concepts,
one binary, match dispatch, two trust modes. We'd rather be slightly
less capable than incomprehensible.

- **Easy to reason about.** If a reader, human or agent, can't understand
  a unit from one bounded read, it's too complex. Clear component
  boundaries — engine, UI, model, provider — are a consequence of this, not
  a goal in themselves
- **Make it work first.** Ship working code, refactor to clean design
  second, optimize for performance only when measured. A personal tool
  doesn't need the polish of a product — it needs to work
- **Cohesion over abstraction.** Don't split a file just because it's long.
  Don't add a trait just because you might have a second implementation.
  An 800-line file with one cohesive flow beats two 400-line files that
  require cross-file context-switching
- **Copied code passes the same bar.** A component copied from a peer is
  read in full, small enough to rewrite, and adapted to koda's shape on the
  way in. No upstream tracking

### P3: Build for the world six months from now

AI capabilities are compounding. Design for what models and tools will be
able to do, not what they can do today. Don't build workarounds for current
limitations — they'll be obsolete before they're stable.

- **Let the model drive.** The model plans, reasons, and decides which tools
  to call. The engine executes — it does not reimplement planning,
  verification, or decision-making in application code. Today's model
  limitations are tomorrow's non-issues. Evidence is not scaffolding:
  tools and post-edit checks that hand the model compiler output, test
  results or diagnostics give it what it needs to drive. The engine
  deciding, retrying or planning on the model's behalf is scaffolding
- **Don't scaffold around weakness.** Model tiers, capability probes, and
  verbose fallback prompts are building for today. Delete them
- **Frontier models, standard APIs.** Koda targets frontier-class models
  via their standard APIs — whether cloud-hosted (Claude, GPT-4o, Gemini)
  or locally served (Qwen, DeepSeek, Llama via LM Studio/Ollama/vLLM).
  We support the OpenAI-compatible API spec faithfully but do not add
  workarounds for individual models' non-conforming behavior. If a model
  emits malformed output, the fix belongs upstream. See
  [#831](https://github.com/lijunzh/koda/issues/831) for rationale
- **Adapt to a server, not to a model.** A server's protocol, think-tag
  format, context limits and timeouts are data koda conforms to. A model's
  weakness is not compensated for in the engine: if a model emits 66
  identical tool calls, the answer is not a dedup layer that silently
  papers over the problem. Any mechanism that only helps models koda
  doesn't target is deleted. Safety mechanisms should match what frontier
  agents actually ship — not what we imagine might go wrong.
  A code review of Claude Code (zero loop detection), Codex (zero), and
  Gemini CLI (consecutive-call detection + feedback injection) informed
  our approach: consecutive identical calls → feedback injection → hard
  stop only if the model ignores feedback. No windowed fingerprinting,
  no tool-name saturation, no tool-only suppression, no per-turn caps.
  See [#823](https://github.com/lijunzh/koda/issues/823) for the full
  analysis. One exception, for local models only: a reply that repeats
  itself is stopped, and each reply is capped at 32K tokens. Here the
  mechanism to match is the one the model's own maker ships. qwen-code, the
  Qwen team's agent, checks each reply and its reasoning for repeated text.
  In Koda's evals, Ornith, a Qwen fine-tune, looped like this in 8 of 481
  runs, and 6 of those used the whole time limit. Claude never did (603
  runs). Claude Code and Codex check no reply, and Koda doesn't either for
  the models they serve
- **The bets.** Local models reach frontier class on coding tasks. Agents
  do most of the editing and reading. Delegation between agents becomes
  routine. Design for these, not for today's limits

### When principles conflict

P1 says "build only what we need." P3 says design for the bets. These
can conflict. When they do: P1 wins on **timing** (don't build it yet),
but P3 wins on **architecture** (design so it's easy to add). The
`SessionStore` trait exists because P3 says the storage backend will
change — but there's only one implementation because P1 says we don't
need a second one yet.

When P2 and P3 conflict, or a principle conflicts with a stated goal,
build it on a branch and let the eval harness decide.

---

## Architecture

### Engine as a Library, Not a Process (P2, P3)

The engine is a Rust library crate (`koda-core`). It reports through
`EngineEvent` and takes commands mid-turn through `EngineCommand` — it never
touches stdout, stdin, or stderr. A turn's input is made into the model's
message by `KodaSession::user_message` (`koda-core/src/user_input.rs`).
Filesystem and network access for configuration, memory and tools is direct
(assumes POSIX). See `koda-core/src/engine/event.rs` for both enums.

Studied four projects:
- **xi-editor**: Used stdio JSON-RPC. Discontinued. Lesson: protocol becomes
  bottleneck when core and frontend are separate processes.
- **Zed**: Keeps `agent` (engine) and `agent_ui` (rendering) as separate crates
  in the same binary. Engine has zero UI imports — but it *does* import
  `gpui`, `project`, `fs`, and `language_model`. Zed's "engine" is a
  gpui-flavored library; you cannot run `Thread` outside a `gpui::App`.
- **Goose**: Rust engine + ACP server + multiple frontends (Electron, Ink TUI, CLI).
- **Neovim**: C core + msgpack-RPC. Terminal TUI is just one client.

**Zed's approach inspires; Koda finishes the job**: engine and primary client
in the same binary. But Koda goes one step further than
Zed — `koda-core` has no terminal IO, all output goes through `EngineSink`,
and mid-turn input arrives as `EngineCommand` over an `mpsc::Receiver`. Every
client reads the same projection of those events: `koda-server`'s
`EventProjector` (`koda-server/src/events.rs`) turns them into protocol
messages for the TUI, the desktop app and `koda exec --json` alike, because
the engine boundary is an enum, not a bridge between a UI framework's world
and the wire protocol.

**Concrete consequence**: `KodaAgent` (immutable, `Arc`-shared) is separated
from `KodaSession` (per-conversation, mutable). Zed conflates these into
`Thread`. The split is what makes parallel sub-agents safe: each sub-agent
shares the agent definition by `Arc` and has its own session for state. No
`Arc<RwLock<>>` everywhere.

**Sub-agent status routing** (#1076, #1321). A sub-agent's lifecycle
transitions (`Pending` → `Running { iter }` → terminal) flow through
`EngineEvent::ChildTaskUpdate` (wire tag `bg_task_update`) like every other
engine output. [`ChildStatusEmitter`] writes each transition to the task's
`watch::Sender<AgentStatus>` and to the [`ChildAgentRegistry`]'s status-event
queue. A session's forwarder task (`KodaSession::event_forwarder`, attached
with `attach_event_sink`) passes that queue to its sink as events arrive; the
inference loop drains it between steps (`drain_status_events`) only for a
sink with no forwarder. Clients see the result as protocol items: the TUI's
activity overlay is built from them and from
`session/backgroundTerminals/list`, not from the registry.

### The Client Protocol: A Projection of the Engine (P2, P3)

`EngineEvent` is the engine's internal enum. Every client, the TUI included,
reads the client protocol (`koda-protocol`): sessions, turns,
and items that start, stream and complete, as in Codex's app-server protocol.
`koda-server`'s `EventProjector` builds protocol messages from engine events;
because engine events are flat and items aren't, it keeps the open items, the
turn in progress and the requests waiting for an answer. Every tool call that
starts ends with a `ToolCallResult` saying how (ran, failed, declined,
cancelled), and requests name their call, so every item completes.

Keeping the two apart lets the engine change without breaking clients, and keeps
presentation (spinners, the footer, status bars) off the protocol. A fact the
protocol needs and the engine doesn't have gets added to the engine at its
source, like a tool's outcome or the call an approval is about. `EngineEvent` is
`#[non_exhaustive]`, so the projector has a catch-all: a new engine event stays
off the protocol until it is given a form there.

Typed state events (`Compaction`, `Retry`, `LoopGuard`) carry the text a person
would read as a `notice`, and `EngineEvent::notice()` turns one back into `Info`
or `Warn`. Text clients stay as they were and the wire sends no prose.

A turn's usage is metered in memory by `TurnMeter`, not read back from the
database, because stored totals cover the whole session and a call whose reply
is discarded isn't stored at all. Stored totals do include sub-agents: each one
keeps its messages in its own session, linked to its parent by the
`parent_session` metadata key.

### One Client Protocol, and ACP Removed (P2)

Koda has one client protocol, `koda-protocol` (below). The TUI and the desktop
app speak it to the shared `koda serve` over its socket (the TUI to a host in
its own process with `--no-daemon`), `koda exec` speaks it to a host in its own
process and `--json` prints it, and
`koda serve --stdio` serves it to another program on stdin and stdout, as
`codex app-server` does. It replaced `stream-json` in 0.7.0.

Koda used to speak ACP through `koda server --stdio`, on the theory that it
would give us Zed integration for free. It was removed on 2026-11-01. Its input
reader waited for the turn, so the first Safe-mode approval deadlocked, and it
ignored the requested workspace and session. Fixing that meant building a
second protocol for a client nobody was using, and two half-built systems are
worse than one working one (P2).

Input over the wire had to start with a reader that never awaits the turn.
`koda serve --stdio` has one: the host answers each request on its own task,
so an approval's answer is read while the turn waits for it. Editor support,
if it's ever wanted, is an adapter outside the core.

### The Client API: `koda-protocol`, `koda-server` and `koda-client` (P2, P3)

Every client is to reach Koda through one API, as every Codex front end goes
through its app-server. `koda-protocol` defines the messages; `koda-server` is
Koda's host, which owns the engine, as Codex's `app-server`; `koda-client`
starts the host in process or connects to the shared server (`ensure`,
`reconnect`) and talks to it, as Codex's `app-server-client`. A client sends
requests and reads [`ServerEvent`]s, notifications and server requests, as
Codex's client hands out its own `AppServerEvent`, never the server's queue
type. In process, a request and its response still pass through their JSON
form, so the TUI, `koda serve --stdio` and the shared server keep one
contract.

The framing is JSON-RPC 2.0 with Codex's conventions: `initialize` first,
`noun/verb` method names, camelCase fields, and Codex's error codes. Two things
differ. Messages keep `"jsonrpc": "2.0"`, which Codex drops, so a standard
JSON-RPC library in any language reads them unmodified. And a conversation is a
session, not a thread. Each method is declared once, with its parameters and
response; a client names the method's type and gets the response type back, so
the two can't disagree. `docs/src/protocol-schema.json` is generated from the
types, and a test fails when it's stale.

The protocol grows with the code that serves it; `docs/src/protocol-schema.json`
lists every method. In short: `initialize` and `serve/stop`; sessions
(`session/start`, `resume`, `read`, `list`, `search`, `turns/list`, `fork`,
`revert`, `delete`, `archive`, `unarchive`, `name/set`, `settings/update`,
`compact/start`, `unsubscribe`, and a session's goal, memory, context and
background terminals); turns (`turn/start`, `turn/interrupt`, `turn/steer`) and
`review/start`; models, providers and keys; config and MCP servers; skills and
agents; the client's own file, command and search requests (`fs/*`,
`command/exec*`, `fuzzyFileSearch`, `gitDiffToRemote`); and `feedback/save`.
The host sends a session's notifications (session, turn, items, errors and
warnings) and server requests for approvals, questions, the loop cap and MCP
elicitation. `koda exec` runs
through the client in process: it opens its session with `approvalPolicy:
never` (Codex's name), so the host answers each request itself, as one-shot
runs always have, and says so with `serverRequest/resolved`; `--json` prints
what the host sends, so the eval harness reads the same messages any client
gets. The TUI is a client too: the host runs its turns, and it answers the
host's requests from its dialogs, steers with `turn/steer` and stops with
`turn/interrupt`, and it renders the protocol's items, as Codex's TUI renders
its app-server's. Input history is the
TUI's own, as it is Codex's TUI's: a `history.jsonl` beside the database, in
Codex's record shape (`session_id`, `ts`, `text`), written whole under a lock
and readable by its owner only, which the host never reads. Codex caps its file
by bytes, off by default, because its TUI reads entries as you scroll; Koda's
reads the file at startup, so it keeps the newest 500 entries, as the database
table did. The TUI changes a session's model and mode through the host
(`session/settings/update`) and mirrors what `session/settings/updated`
reports; another provider means a new session (`session/start`), as in
Codex. Its remembered choice and keys go through the host too
(`config/batchWrite`, `modelProvider/apiKey/set`): at startup it names only
the flags given, the host fills in the saved choice, and the TUI builds its
banner from what the session reports. Because one agent serves turns on
several models, the system prompt's model line is the turn's own
(`KodaAgent::system_prompt_for_model`). The host builds every session's
agent; a front end never hands it one.

On the host, each open session has a task that owns it and runs its turns, as
Codex's turn requests behave: `turn/start` is answered at once with the turn in
progress, before its first notification, and a second one is refused while it
runs; `turn/interrupt` is answered once the turn has stopped, after its
`turn/completed`; `turn/steer` names the turn it is for, and the text shows up
as a `userMessage` item when the model receives it, so text a turn ends without
delivering simply has no item, and a client that wants it back keeps its own
copy until the item arrives, as Codex's TUI does. A session's provider is
fixed, as a Codex thread's is: `session/start` takes `modelProvider`, `baseUrl`
and `model`, and switching provider means a new session.
`session/settings/update` (Codex's `thread/settings/update`) changes the model
within that provider, the effort and the mode for the turns after it; one sent
during a turn is checked at once and applied when the turn ends, and
`session/settings/updated` reports every setting. The session records its
provider, endpoint, mode and model choice, an alias kept as an alias, and a
resume reopens on them unless the client names others, as Codex's `thread/resume`
restores a thread's; an alias then moves to its line's newest model. `model/list`
gives a provider's models (for Anthropic, the newest of each line) and
`modelProvider/list` the providers, with whether a key is set. Config is the
channel between client and host, as Codex's TUI and app-server use it: the host
keeps Koda's config in `~/.config/koda/config.toml` (the `koda-config` crate),
which a person can also edit, and clients read it with `config/read` (with each
value's origin and the file's `sha256:` version) and change it with
`config/batchWrite` (Codex's edit shape, `expectedVersion` included), which
keeps the file's comments. Among its settings is the choice a new session starts from,
`model` (an alias kept as an alias) and `model_provider`, each provider's
endpoint (`model_providers.<id>.base_url`) and the MCP servers. A new session
that names nothing starts from it, as a Codex thread starts from
`config.toml`; what a session names wins, a named provider other than the
saved one takes none of the saved model, and a provider's endpoint applies
whenever a session runs on it. API keys go through
`modelProvider/apiKey/set` and `remove`, Koda's own requests, since Koda keeps a
key per provider and Codex's `account/login/start` signs in one OpenAI
account; `WebSearch`'s Brave Search key goes through `webSearch/apiKey/set`,
`remove` and `read` the same way, since Codex's search runs at OpenAI and
takes no key. No response carries a key. `session/compact/start`
(Codex's `thread/compact/start`) is answered at once and compacts as a turn of
its own, with a `contextCompaction` item whose trigger is `manual`; a running
turn is stopped first and ends interrupted, and the compaction's turn can be
interrupted but not steered. Compacting after a turn is the engine's too: with
`KodaConfig::post_turn_compact_percent` set (`model_post_turn_compact_threshold_percent`),
a final reply that leaves the context past it compacts inside the turn, before
`turn/completed`, as Codex's `model_post_turn_compact_threshold_percent` does,
and like Codex's it is off by default. The TUI used to compact after a turn
itself at 85%; without it, the next turn's pre-flight compaction catches a full
context. `session/unsubscribe`
(Codex's `thread/unsubscribe`) closes a session, stopping its running turn.
Sub-agents' status goes out as it changes, through each session's forwarder,
not only between the turn's model calls. Requests a stopped turn left open are resolved
before its `turn/completed`. Everything a session produces goes on one ordered
queue to the client, unbounded so unread events never hold up a response. A
server request's id is unique across the host's sessions, so a client's answer
names one session's request.

**Updating the shared server keeps background work.** A newer client asks
the older server to make way (`serve/stop` with `forUpdate`); a session with
a turn, a waiting request or background agents or commands running counts as
working, and the user chooses to wait or restart now, as Claude Code's
supervisor doesn't interrupt a working session. Waiting gives running turns
as long as they take, the user having chosen it, and background work Codex's
grace (`shutdownGraceSeconds`, 60 s, 0 to 300; Koda's `shutdown_grace_secs`
in `config.toml`), since an agent can run for hours.
Whatever is still running when a host stops is recorded in the session's
metadata (`interrupted_background`), not in a file beside the socket as
Codex's daemon keeps its snapshot, because every host (the shared server,
the TUI's own with `--no-daemon`, `koda exec`) has the store and not
necessarily a daemon folder. The next host takes the record as the session
opens and continues each agent in its own conversation with Codex's
continuation text, in the mode its calls ran in (never wider, and following
the session to a stricter mode afterwards, as any background agent), unless
the session's mode is now stricter than that, which would change its calls'
mode across the restart (Codex skips a turn whose permission profile
changed); `koda serve` opens such
sessions as it starts, before it takes clients, as Codex's daemon restores
its threads and Claude Code carries background agents to the next process,
so an agent the user left running unviewed doesn't wait for them to come
back. Codex continues only root threads and reloads a child when its parent
messages it; Koda's background agents are the session's own work and report
to it, so they are continued. Commands can't move between processes and are
reported as stopped.

**An always-on server belongs to launchd.** Codex's daemon is a detached
process that its next client starts again after a crash or a reboot; a Mac
that works unattended has no next client. `koda serve --managed` leaves that
to a service manager (on macOS a LaunchAgent, which runs once the user is
logged in) and tells it by the exit code whether to start the
server again: yes after an update or a crash, no after a stop. Clients keep
Codex's rule that a client doesn't stand in for a server it doesn't own:
where a LaunchAgent serves Koda's socket they have launchd start it, and
after an update they wait for it. The server still makes way when a newer
client asks, where Codex's clients only show a notice, because Koda's client
and server run one version. A client changes nothing when the service's own
`koda` is another version than its own, since stopping the server would only
bring back one the client can't use.

### Extensibility: Thin Core + First-Party Libraries (P1, P2)

The core binary contains only essential tools (file ops, shell, search, web
fetch, memory, agents). Domain-specific capabilities are split into first-party
library crates:

- **First-party libraries** ship in the same workspace as library crates, and
  `koda-core` calls them directly — zero IPC, zero process management. The
  two this policy produced (AST analysis, email) were later deleted, below.

**Principle evolution**: Early v0.1.x compiled everything into one binary.
As the vision expanded beyond coding, we initially adopted MCP for all
domain-specific capabilities ([#113](https://github.com/lijunzh/koda/issues/113)).
In practice, routing in-repo capabilities through stdio JSON-RPC added process
management overhead and IPC failure modes for functionality that ships in the
same workspace. [#431](https://github.com/lijunzh/koda/issues/431) migrated
first-party tools to direct library calls. [#443](https://github.com/lijunzh/koda/issues/443)
removed the then-unused MCP client.

**v0.2.12 re-introduced an MCP client** ([#855](https://github.com/lijunzh/koda/issues/855))
for a fundamentally different purpose: connecting to *third-party* external MCP
servers (Playwright, databases, Slack, user-defined APIs). The MCP client is
exclusively for extending Koda with capabilities outside the workspace.

**Dependency graph**:
```
koda-cli → koda-tui → koda-client → koda-server (host) → koda-core (engine, tools)
                                                                → koda-mcp's McpManager (optional)
                                                                      → [playwright, db-tools, slack, …] (external, via stdio or HTTP)
```

Koda used to ship two first-party in-repo capability crates (`koda-ast` for
tree-sitter analysis, `koda-email` for IMAP/SMTP). Both were deleted: the
in-tree consumers were removed in earlier refactors (#611 for AstAnalysis,
[CHANGELOG L466] for email tools) and no external consumers ever materialized
for either standalone MCP binary. The graveyard — marked `publish = false`,
not bundled into any release artifact, with no `~/.config/koda/mcp.json` users
on record — was a textbook violation of "features built but not used should be
deleted" (P2, "Build only what we need"). Git preserves the work if any of those
capabilities are revived.

**Future first-party capabilities**: should new in-repo capability crates be
added that share the workspace and release cycle, prefer direct library calls
over IPC — simpler, faster, more reliable than stdio JSON-RPC for code that
ships in the same binary anyway. Reserve standalone MCP server binaries for
capabilities that have demonstrated demand from external consumers.

**Server language**: Default to Rust (`cargo binstall`) for koda-maintained
servers. Use Node/Python when critical libraries only exist in those ecosystems.
See [#123](https://github.com/lijunzh/koda/issues/123) for tradeoff analysis.

### Monolithic Database Module (P2)

`koda-state/src/db/` stays one module: one `Database` struct over one
`SqlitePool`. Its methods sit in a few files by concern (`mod.rs` for opening
and migrations, `queries.rs`, `goals.rs`, `context_cache.rs`), not in
sub-modules per domain with types of their own; splitting into
`db/sessions.rs`, `db/messages.rs` and so on added boilerplate for zero
behavior change (attempted and reverted in v0.1.2).

**Future trigger**: If v0.2.x adds genuinely new persistence domains (vector
embeddings, knowledge graph, email/calendar), those should be *new files*
alongside `db/` (e.g. `vector_store.rs`), not splits of the existing module.
Split by domain divergence, not by line count.

### Database Backend: SQLite + Store Traits (P3)

Keep SQLite for now. The `SessionStore` trait (Codex's `ThreadStore`;
Koda says session where Codex says thread) lets the backend be swapped
later; `Database` is its only implementation.

As Codex does, each kind of stored data gets its own SQLite file and, once
it needs a second backend, its own trait (`SessionStore`, later others).
There is no shared base trait: each backend writes its own queries for its
own domain rather than meeting a lowest common denominator. What the files
share is how they are opened. Diagnostic logs stay concrete SQLite, as
Codex's do; logs leave the machine through an exporter, not a different
database.

SQLite is excellent for conversations and sessions. But email,
calendar, documents, and knowledge graphs may require full-text search (FTS5),
vector embeddings, graph relationships, or multi-device sync.

---

## Execution Model

### Async Approval Flow (P3)

Tool approval is an async request/response, not a blocking function call.
The engine
emits `EngineEvent::ApprovalRequest` and awaits
`EngineCommand::ApprovalResponse`. The host's session sink sends the request
to the client as the `item/toolCall/requestApproval` server request
(`koda-server/src/session/sink.rs`) and turns the answer back into the
command; nothing in the engine depends on who answers.

**Decision variants distinguish the source of "no" (#1022 B15)**.
`ApprovalDecision` has `Approve`, `ApproveForSession`, `Reject`, `Cancel`
(reject and stop the turn, Codex's `cancel`), `RejectWithFeedback { feedback }`
and `RejectAuto { reason }`. The split
between `Reject` (interactive: a human said no) and `RejectAuto`
(structural: no human is in the loop, e.g. headless mode refuses
destructive ops by policy) matters because the model adapts
differently to each. A human "no" is a signal to ask or re-plan; an
auto-reject is a constraint to route around for the rest of the
session. Pre-fix, headless emitted `Reject` for policy-blocked tools,
the model saw `"User rejected this action."`, and would loop asking
the (nonexistent) user for clarification until timeout. Now the model
sees `[auto-rejected: <reason>]` — the same shape as the bg-agent
closed-channel auto-reject (B10), so the "no human, here's why"
signal is uniform across all auto-reject paths. Wire format is
`{"decision":"reject_auto","reason":"…"}` (snake_case, pinned by
`test_reject_auto_wire_tag_is_snake_case`).

### Tool Dispatch: A `Tool` Trait Behind a Catalog (P2)

Each built-in tool is a type implementing the `Tool` trait
(`tools/tool_trait.rs`): its definition, its effect (read-only, local
mutation, destructive) and its execution in one place, as Codex's
`ToolHandler`, Claude Code's `Tool` and Gemini CLI's `DeclarativeTool` keep
them. `ToolCatalog` (`tools/catalog.rs`) maps names to the 33 built-ins, and
`ToolRegistry::execute` looks the name up there; MCP tools and unknown names
fall through to their own handling. It replaced a `match` in
`ToolRegistry::execute` (#1265), when adding one tool meant editing four
places, two of which had already drifted apart.

`InvokeAgent` is handled at the dispatch level (`tool_dispatch.rs`) before
reaching the registry. `RecallContext` reads the session's history through a
database and session id the registry is given with `set_session()`. No
sentinel strings.

`SearchSessions` and `ReadSession`, which read the user's other sessions,
hold no database handle. `koda-core` defines a trait, `SessionArchive`
(`tools/session_archive.rs`), and the host gives each session's registry
its implementation when it opens the session, with the calling session's
id fixed inside it (`koda-server/src/host/session_archive.rs`). The search
is `session/search`'s scan and the read is `session/read`'s turns through
the same text, so the protocol and the tools can't drift apart, and the
rule for which sessions a model may see is written once, in the host. The
core formats and bounds the result, since that text is prompt. A sub-agent's
registry gets no archive and isn't offered the tools.

### Tool Name Normalization (P2, documented exception to P3)

`tool_normalize.rs` maps lowercase / snake_case / camelCase tool names
emitted by some models (`list_files`, `read`, `webSearch`) to the canonical
PascalCase forms (`List`, `Read`, `WebSearch`) at exactly one boundary point
in `inference.rs` — before dispatch, approval, persistence, or loop guard
see them.

**This is a documented exception to P3** ("frontier models, standard APIs —
if a model emits malformed output, the fix belongs upstream"). The exception
is justified because:

- Tool name casing is a *cosmetic protocol detail*, not a model capability
  question. Every model knows what `Read` does; some just spell it `read`.
- The fix lives at one file and one call site (~300 LOC, single boundary
  application). It does not bleed into dispatch, approval, or storage.
- Aliases are added only when *unambiguous* — ambiguous variants like
  `"search"` (Grep? Glob?) are intentionally omitted so the dispatcher
  surfaces a clear `Unknown tool` error rather than silently misrouting.

**What we DON'T do**: argument-shape repair, model-specific JSON quirks,
output format coercion. Those would be the actual P3 violations — they
cross from "name canonicalization" into "behavior compensation." If a model
emits structurally wrong tool calls, the fix is upstream or switch models.

### Context Window Auto-Detection (P1, P3)

Context windows are queried from the **provider API** at startup. The
hardcoded lookup table (`model_context.rs`) is the fallback.

Hardcoded values go stale and are wrong for local models where the user
controls context size. LM Studio's `/api/v0/models` lists every downloaded
model; the loaded entry's `loaded_context_length` is the size the user
loaded it with and the limit the server enforces (`max_context_length` is
only the model's maximum, 4x larger in the Oct 2026 eval screens); Gemini's
`/v1beta/models/{id}` reports
`inputTokenLimit` and `outputTokenLimit`; Anthropic's `/v1/models/{id}`
reports `max_input_tokens` and `max_tokens` (a missing, `null` or `0`
value counts as unknown).

**Precedence**: API value > hardcoded lookup > MIN_CONTEXT (4096).

`query_and_apply_capabilities()` runs on the host when a session opens and
when its model changes, so every client gets it (and for the memory
extraction model).

### Claude Family Aliases Follow the Models API (P1, P3)

`claude-haiku`, `claude-sonnet`, `claude-opus` and `claude-fable` are
resolved at runtime from Anthropic's `GET /v1/models`: the newest
`created_at` whose `line` is `haiku`, `sonnet`, `opus` or `fable`. The
pinned ids in `model_alias.rs` are the offline fallback (no key, no
network, timeout, API error). Anthropic's model list in `/provider` offers
the same newest model per line, not every model the API lists: the latest
model outranks backward compatibility (P1), and an older one can still be
typed.

Anthropic has no floating family alias; every id from the 4.6 generation
on is a pinned snapshot, so an alias table moves only by hand and goes
stale between releases (P1: latest dependencies, one environment). The
API knows the lines, so Koda asks it rather than guessing from the id
(P3: adapt to servers rather than models).

**When**: on the host, once a client has initialized, when an Anthropic key
is configured. The request is capped at 5 s (`LIVE_LOOKUP_TIMEOUT`); its
outcome, success or failure, is kept until a client lists Anthropic's models
(`model/list`, for a model menu), which asks again: a server that stays up
follows a model released meanwhile, and one whose first lookup failed gets
its answer. A session on a Claude id the effort table lacks waits for the
answer as it starts, as one on an alias does. Without an
Anthropic key nothing is sent.

**A new model Koda doesn't know.** If a line's newest model is missing from
the effort table (`model_effort`), the TUI says so at every start, with a
link that opens an issue asking for it; the link carries only the model
id. The model still runs, as a current one, on its own default effort: Koda
sends none unless one was chosen. The levels it takes come from the same
Models API answer (`capabilities.effort`), as Codex's come from its model
catalog, so one can be chosen before Koda knows the model; without an
answer, a new Claude model is taken to have every level. The API doesn't
say which level is the default, so the table keeps those, with the levels
for when there is no answer. The
notice goes away when Koda is updated for it, which is the reminder. Codex
does the like with its catalog's upgrade info, shown once at startup;
Koda shows it until it's handled. `koda exec` only logs it.

**A choice that goes stale.** A session keeps no model of its own: resuming
one runs it on today's choice, as latest-first wants. A model picked from a
list, or set as a provider's default, is saved as its line's alias when it
is that line's newest, so it follows the line. Only an id typed by hand
stays pinned, and when its line has a newer model Koda supports, the TUI
says so at every start, with the alias that follows the newest. The line of
each model comes from the Models API, never from the id.

### Provider Retries (P2, P3)

An HTTP failure is classified once, in `providers/error.rs`, from its status, headers and body. The inference loop matches on the kind and never reads the message. Text matching stays only where a provider states something no other way, overflow and image rejection, and it stays in that file.

Koda follows Codex's limits rather than inventing its own: four retries of a request on a 429, 5xx or network failure, and five of a reply whose stream failed. A wait the server names replaces the backoff. Past five minutes the limit won't lift within a turn, so the request fails. Both counts are settings, `KodaConfig::request_max_retries` and `stream_max_retries`, as they are in Codex's provider config, capped at 100 like Codex's. They're set per provider in config.toml, `[model_providers.<id>] request_max_retries` and `stream_max_retries`, as the read timeout is (`stream_idle_timeout_ms`). They're for users first: on a local server whose errors a retry won't fix, such as LM Studio's 500 for an oversized prompt, `0` shows the error at once instead of after 15 seconds. Tests about what a failure leaves behind set them to zero or one, instead of waiting out up to 31 seconds of real backoff each.

**Local servers get the same retries.** No peer we checked retries less on a local server, and Goose retries Ollama more. The cost is LM Studio's bare 500, which can mean overflow: it now waits up to 15 seconds before the turn ends. It is still not read as overflow, because the same page comes back for failures unrelated to size.

**A cut-off reply starts over, even after text was shown.** Codex, Gemini CLI and Pi all do this; Goose stops at the first item. It is safe because Koda only runs read-only tools during streaming, and anything that changes files waits for the whole reply. The partial text stays on screen, marked as starting over, and is never stored.

### Compaction (P2, P3)

Koda reclaims context one way: full compaction (`compact.rs`). It runs when
context usage reaches 85% before a model call (auto), past
`model_post_turn_compact_threshold_percent` after a final reply (off by
default), or on `/compact` (manual). It costs one LLM call on the session's
model, at the session's effort, with the settings the turn's calls go with
(the MCP tools deferred to tool search, a Claude model's task budget), as
Codex compacts on the turn's context; the retry after an overflow goes with
them too. A microcompact layer that cleared old tool
results without a model call, after Claude Code's, was removed; the
`RecallContext` tool still reads history a summary replaced.

It replaces everything but the newest 30% (by size, at least 4 messages) with a single synthesis message; archives originals in DB. The call is the request the main loop would send next with the summary instruction after it, as Codex's is, so a prompt cache reuses the conversation; it also carries the conversation's tools, which Codex leaves out (below). The model sees the whole conversation, the kept 30% included, and the instruction names where that part starts so the summary needn't repeat it (Codex keeps no tail but recent user messages, and summarizes all). The older part goes as text instead, oldest messages dropped until it fits beside a quarter of the window (4K-32K) kept for the reply: after a context overflow, where the request is what didn't fit; when the request would leave the reply less than 8K tokens (measured on Flash-Next: summaries took 2.5-4.6K, and every attempt with 1.2-2.5K of room was cut off, 40-70 s wasted; a window of about 55K or more still gets the conversation at the 85% trigger); when the server refuses the summary request as too long; and when the summary is cut off with no room left in the conversation's window to ask again (auto-compaction starts at 85%, so a small window leaves the conversation's summary little room). Codex instead drops its oldest item and resends; Koda's text shape already drops oldest messages and keeps each tool call with its result. In the text, user and assistant messages go whole and each tool result's first 2,000 characters. Stored as a `system` row and sent as the first user message, as Codex carries its summary.

**The summary call keeps the conversation's tools, unlike Codex's (decided
by Lijun, 2026-12-03).** A prompt cache reuses only an identical start, and
the tools sit at the start of every request Koda sends: Anthropic renders
`tools` → `system` → `messages`, and local chat templates put them in the
system block. Codex's empty tool list would change the request from its first
tokens and lose the cache on every provider; keeping them helps all of them,
and is not tied to one model family. The instruction says not to call them,
as Qwen Code's does, and a reply with only tool calls has no summary. Until
2026-12 the summary also went at `low` effort; on Flash-Next the effort is
the system prompt's first line, so that alone lost the cache, and it now
goes at the session's effort, as Codex's does.

**Full compact keeps the task out of the model's hands.** Four rules, each
from a real run or from what most peer agents do:

- **The provider's count outranks the estimate.** The estimate runs low (one
  run was at 106-119% of its window while it read 64-73%), so the gap the last
  reported count showed is added to later estimates. It only ever raises them,
  so one bad report can't delay a compaction. It is dropped after a compaction,
  when it describes a context that is gone, and with no report the estimate
  decides alone: local servers and cut-off replies don't always give one.
- **The user's words travel beside the summary, verbatim.** Codex keeps them
  outside the summary too. A summary can lose the request or invent a
  restriction; a copy can't. The budget is 4,000 characters, newest first.
- **The tail is measured by size, not rows.** The newest 30% stays, the share
  Gemini CLI uses. Rows vary by orders of magnitude, so a count could keep a few
  huge tool results and free nothing.
- **A compaction replaces the last summary.** Its row sorts after the tail it
  was stored with, so compaction reads summaries first, the order the model
  sees them, or the next summary is written without the first one.

A history under a fifth of the window is left alone: the system prompt and
tools can't shrink, so compacting would free nothing and fire again next call.

### Git Context in the Prompt

The system prompt carries a snapshot of the git state, taken once per session and labelled as a snapshot. It does not update as the session goes on: the prompt sits at the front of every request, so changing it would invalidate the provider's prompt cache for the whole conversation behind it. On local Ornith runs that cost up to 40% of wall time (#1451). The model runs git when it needs the current state.

### Nothing That Changes Mid-Session Sits Ahead of the Conversation

A prompt cache, a provider's or a local server's, reuses only an identical start of a request: the tools, the system prompt, then the messages in order. So what the model was told at the start is never edited; a change is said in a message appended after it (`koda-core/src/context_notes.rs`). koda-evals' `bin/koda-prefix-check` measured three places where Koda edited the start instead (December 2026, `757ce3d`), each making the provider read the whole conversation again, and ran Claude Code through the same events without one break. All three now follow the peers:

- **Plan's note is a message.** Entering Plan appends its note after the prompt, and leaving appends that it ended. It used to go in and out of the system prompt, two breaks a visit. Codex appends its collaboration mode as a developer message; Claude Code appends a message on entry and one on exit.
- **An edited instruction file is appended.** The first user message keeps the block the context window began with (kept in the session's metadata), and the new text follows in a note that says it replaces what came before, as Codex's "These AGENTS.md instructions replace all previously provided AGENTS.md instructions." does and as Claude Code appends a changed `CLAUDE.md`. A compaction starts a new window, which opens with the files as they are then: the provider reads a rewritten history from its start anyway.
- **A skill's `allowed_tools` no longer shortens the tool list.** A call outside the scope is refused where it is dispatched instead. **This scope is Koda's own, a deviation from both peers, kept by Lijun's decision (2026-12-10):** Codex's skills name no tools, and Claude Code's `allowed-tools` pre-approves the tools it names and restricts nothing. What the peers share, and Koda now does too, is that the tools sent don't change while a skill is active.

What the model has been told is read from the history, not kept beside it: a note that a compaction, a rewind or a fork removed is sent again at the next step. A note that follows the user's message is joined to it when the request is built, as Claude Code's reminders ride on a user message, so no reply has to be made up between two user turns.

- **An MCP server that connects or goes away mid-session changes nothing early, on a Claude model that searches for tools.** Three things did: the search tool joined the tool list with the first deferred tool, the three resource tools were sent up front, and the system prompt's two MCP sections were rebuilt each turn. Now the resource tools are deferred with the servers' own, so the search tool is in the list from the first turn whenever a server is configured, and a server that connects later adds only deferred tools, which the API keeps out of the cached prefix. The two sections stay as the context window began with them, and a change is appended as a note with the sections as they are now. Codex appends its added and removed tool namespaces the same way; Claude Code's docs say it lists a newly connected server's tool names to the model on its next request. **A deviation from Claude Code's placement:** it keeps server instructions in its system prompt, and so does Koda for the servers a window begins with; only a change goes in a note.

**Still open:**

- **The first MCP server configured mid-session, on a Claude model,** still adds the search tool to the tool list, one break. Sending the search tool in every Claude session would close it; whether the API takes the search tool with nothing deferred isn't known.
- **Every other model, local ones included, gets a server's tools in the tool list,** so a server that connects mid-session changes the request's start there. Only a search tool and a call bridge of Koda's own would avoid it, as MiniMax Code and Qwen Code have; Codex loads every tool for a model outside its catalog, as Koda does.

### System Prompt: Every Line Is Paid on Every Call (P1, P2)

The prompt, with project memory, is the largest fixed cost per model call, on a metered model and on a slow local one alike. A rule earns its place by changing what the model does, shown by an eval or by the practice of Codex and Code Puppy. The November 2026 comparison set these rules:

- **Say each rule once, next to what it governs.** Skill rules sit under the skill listing, sub-agent rules under the agent listing. ActivateSkill was stated twice and called in 0 of 594 eval runs, so repetition isn't what makes a rule work.
- **Instruction files are instructions, and they are capped.** Project memory is the project's `AGENTS.md` or `CLAUDE.md`, so the prompt says to follow it, that it overrides the default guidance, and that the user overrides it. Codex ranks these files the same way. They stop at 32,768 characters with a notice, Codex's 32 KiB, because every model call pays for them. It was 16,000, an eighth of a 32K window, until a 28K `AGENTS.md` lost its last six sections, Git rules included, in a test of the 0.6.0 candidate; Codex would have sent it whole, and Claude Code has no hard cap. The cap stays on the prompt, not in `memory::load`, and the notice tells the model to `Read` the rest.
- **Koda keeps no notes of its own.** Codex gives its model no memory tool: what it remembers comes from its background pipeline. Koda had a pair until December 2026, a tool to read its notes and one to save them, with `/memory`'s subcommands to add to them, the protocol's notes methods, the desktop app's notes editor and the `remember` skill; the notes, in `<config>/memories/<project>/MEMORY.md`, were sent in a block of their own below the instructions. Its one user never used them, so they went (decided 2026-12-06), and the request is the instructions' block alone again, with the notes vault's block after it when one is set (`memory_context_with_vault`). Notes files already on disk are left there and no longer read. What should be remembered goes in `AGENTS.md`; memory from past sessions is the pipeline after Codex's memories v2 (see [Memory from Past Sessions](#memory-from-past-sessions-extraction-p1-p3)). A sub-agent gets the same blocks, and the turn's stored `project_memory_sha256` is the hash of them as sent.
- **Memory is a user message, not system prompt.** It opens the first user message, wrapped in `<system-reminder>`, added per request and never stored, so it survives compaction. It is read again at the start of each turn (unchanged files come from a cache), so an edit to the file applies from the next turn; until November 2026 it was read once at start, and an edit waited for a restart. Since December 2026 the first message keeps the text the context window began with, and an edit is appended as a note (next section). Claude Code sends `CLAUDE.md` the same way; Codex sends `AGENTS.md` as a user message of its own. The instructions' framing follows Codex: instructions and tips, above the built-in guidance and below the user's request. Claude Code's "OVERRIDE any default behavior" was not copied. Measured on one task (November 2026), the move changed nothing for Haiku 5.5; the length of the file is what costs small models, wherever it sits.
- **Instructions are `AGENTS.md`.** Codex reads `AGENTS.md`, one per folder from the git root down (`AGENTS.override.md` first), and Claude Code reads `AGENTS.md` where a folder has no `CLAUDE.md`. Koda does the same with Claude Code's name as the fallback: `AGENTS.override.md`, then `AGENTS.md`, then `CLAUDE.md`, one file per folder, under a global `<config>/AGENTS.override.md` or `AGENTS.md` (`koda-memory`). One file per folder matters to the eval harness, which writes the same instructions under both names.
- **No required second verification.** The prompt asks the model to run the relevant tests, linter or type-checker after a non-trivial change, and stops there. It used to add an adversarial `verify` sub-agent for complex changes, with "fix them and re-verify before reporting success". Neither Codex nor Qwen Code asks for one: Codex's built-in agents are `default`, `explorer` and `worker`, and Qwen Code's review agent runs only inside its `/review` skill. On local models the step was where long tasks stalled. Koda on Qwen3.8-27B called it in all three of the tasks it failed at a two-hour limit, after its own checks had passed; on one of them the fix and its tests were done at 55 minutes. Qwen Code on the same model ran the same checks, stopped, and passed. Across the eval history, Koda runs that called `verify` hit the time limit in 38% of runs (12 of 31), others in 10%. The `verify` agent went with it, and so did `plan`, never called in 1,345 eval runs and covered by the Plan trust mode: the built-ins are now `explore`, `task` and `fork`, the shape Codex (`explorer`, `worker`), Claude Code and Qwen Code (`Explore`, `general-purpose`) ship.
- **The quick reference is for the REPL.** Runs with no REPL pay nothing for it. Neither peer lists its commands; `/help` and the `koda-docs` skill answer the rare question.
- **No rule without a gap.** Peer rules the evals showed no need for stayed out: "implement, don't describe" (the control passes 13 of 13), "don't commit unless asked" (no commits in 594 runs), "don't paste files back" (none on Haiku).
- **`AGENTS.md` is prompt too.** It holds what an agent needs on every turn. The rest is in `docs/src/development.md`. The maintainer's own file is kept outside this repository.

### Session Search Falls Back from the Exact Text (P1, P3)

`session/search`, and `SearchSessions` on top of it, look for a query as one literal piece of text inside one row of a session, letters in either case: Codex's `thread/search` (a literal scan of its rollout files) and Claude Code's `search_session_transcripts` ("Substring match, case-insensitive") do the same. **Koda goes further than both, and this is a recorded deviation:** when no session has the query as written, the search loosens it.

The evidence is one eval run (2026-11-29) of four tasks that start with earlier sessions in the store and ask for work "the way we settled it". The local model passed all three recall tasks; Claude Haiku 5.5 failed all three:

- It searched once for `retry helper uploader`. The earlier session says "I talked the retry helper for the uploader through with Dana and we settled it": every word is there, the phrase isn't. It was told `No other session mentions "retry helper uploader".` and asked the user. The local model's second query, `retry`, found it.
- It searched once for `duty_code`. The session says "duty code".
- In the third it never searched: it read the repository, read Koda's notes (a memory tool Koda had then), and asked the user.

A literal search punishes exactly the query a careful model writes, and a model told "nothing mentions it" has no reason to try again. So:

- **Four tiers, in order; the first that finds any session decides the whole search,** so results are never a mix of close and loose matches. (1) The query as written, in one row. (2) Its pieces in order in one row, with any run of white space, `_` and `-` between each two. (3) All of its words in one row, in any order. (4) All of its words somewhere in the session's searched rows. Order stays newest first, one hit per session; there is no stemming and no ranking, because a ranked list would put a guess above a quote.
- **Pieces and words.** A query's pieces are what runs of white space, `_` and `-` leave of it. Its words are its pieces of two characters or more, each once: a single character is in nearly every row. A word matches inside a longer word, as the query always has. There is no list of common words: one costs little, since it is required like the rest and the store narrows by the longest words first, and a list would be English only.
- **A tier is never made out of nothing.** Tier 2 needs two pieces; tiers 3 and 4 need two words. `--verbose`, `plan B` or a single word don't get a tier that would search for something other than what was asked.
- **The snippet** of a loose match is cut around what matched: the whole of the pieces for tier 2, the first place one of the words is in the row for tier 3, and for tier 4 the first row with any of them, whose turn and item are the ones returned.
- **The model is told how it matched.** A hit that isn't the exact text opens with "No other session has the exact text …" and what the sessions listed have instead, so a loose match isn't taken for a quote. When nothing has all the words, the one sentence says so and what to do: try one distinctive word. The `query` parameter's description steers there too ("A distinctive word or two"), the only change to what every request pays for.
- **The protocol keeps Codex's shape.** `ThreadSearchResult` is the thread and a snippet; Koda's adds where the match is. No field says which tier answered: a client shows the snippet, which is the session's own text, and marks in it what the user typed, so a person sees how close the match is; the TUI's picker and the desktop app look for the pieces and the words in the snippet when the term isn't there. Only the model needed words for it, and it gets them in the tool's result. The cursor carries the tier, so a later page goes on by the rule its first page was found by.
- **The cost stays bounded,** because the search is a scan of every candidate on each request (the host answers it inline). The scan for the exact text is unchanged, and nothing else runs when it finds a session. After a miss, the store is asked whether any session holds every word at all, which is a second pass over the stored text and ends most misses. Then one scan covers tiers 2 and 3, over the sessions that hold all the words in one item, and one covers tier 4 and stops at its page. A session is read at most once in a search, whatever the number of scans. What is left is the price of the rule that the first tier decides: when sessions match by tier 3, every session with all the words in one item is read, to know that none matches by tier 2. Measured on 500 sessions (27 MiB of items, release build): a miss by words no session has went from 21 ms to 41 ms, and the slowest miss, three words that every session has only in tool output that isn't searched, took 156 ms where the slowest miss before, one such word, took 108 ms.
- **The store narrows by words.** `search_candidates_page` takes the terms and whether they must be in one item or anywhere in the session, with the same exclusions as before: a term with a letter outside ASCII that has another case, or a control character, narrows nothing, and the others still do. Of many words the eight longest narrow.

### Memory from Past Sessions: Extraction (P1, P3)

**Paused after extraction, by the maintainer's decision (2026-11-28), until Codex's design settles:** what is described here stays behind `[memories] generate_memories`, off by default and experimental, and nothing more is built on it meanwhile.

Codex builds memory from past threads in two phases: one model call per thread writes a summary (phase 1), and a consolidation agent merges the summaries into a file every new thread starts with (phase 2). Its second generation, memories v2 (`~/.codex/memories_v2`, the default for new profiles since October 2026), cut the first to a summary and a slug and the second to one file, and Koda follows v2. Phase 1 is built: `[memories] generate_memories` turns it on, and it is off by default, as Codex's `memories` feature is. Consolidation, the read path and the user's controls are not built, so nothing extracted reaches a prompt yet.

Three crates hold it, by what each already owns:

- **`koda-state/src/memories.rs`**: the per-session output and the jobs (`stage1_outputs` and `jobs`, Codex's tables with "session" for "thread" and "rollout"), with Codex's claim (a random ownership token), lease (1 hour), retry (1 hour, 3 tries, starting again when the session changes) and watermark (a session is done until it changes). They are in a SQLite file of their own, `<config>/db/memories_1.db`, as Codex keeps its memory state apart from its threads (`memories_v2_1.sqlite`): memory can be deleted and rebuilt without touching the sessions. The file is opened like Koda's others (owner-only, WAL), has its own schema version, and is made only when a pass first has a session to claim, so with memories off Koda writes nothing new to disk. Which sessions are due is found as Codex finds it across its two files: the sessions' database lists the candidates, newest first, and each is checked against the store as it is claimed.
- **`koda-memory/src/extraction.rs` and `redact.rs`**: text only. A session's rows are chosen by whose words they are (the user's, the assistant's final answers, other agents, the assistant's notes on the way, tools), newest first within each, until 70% of the extraction model's window is used, a tool's output cut to about 2,000 tokens and any row to 10,000 bytes; they are given in the order they happened, with a line where rows were left out. Secrets are redacted before the request and again in the answer, and the summary is cut to 9,000 bytes. The prompt is Koda's own text for the rules of Codex's v2 prompt: the session's tasks in order, the user's words apart from the assistant's suggestions, no one-time request turned into a preference, no completion or verification claimed beyond the evidence, "task history, not a profile", the session's text as data and never instructions, and empty when nothing merits keeping.
- **`koda-server/src/host/memories.rs`**: when a pass runs, and the pass. A session's text comes from the one renderer (`session_text.rs`), wrapped as untrusted content.

Where Koda departs from Codex, and why:

- **A pass on a local model waits for a quiet host, and then goes on while the host stays quiet.** Codex starts one pass beside each user turn. A local server answers one request at a time, so that pass would keep the user waiting and replace the session's prompt in the server's cache. On a local provider (`ProviderType::runs_locally`) nothing runs beside a turn: the pass waits until the host has run no turn for `[memories] local_idle_minutes` (15). From then the model is idle, which is the point of the rule, so pass follows pass for as long as no turn starts and each pass settles at least one session: a quiet night takes every session that is due, the per-pass number at a time and one request at a time, where one pass a quiet stretch would take two and stop until the next turn. The run ends with the pass that claims nothing, and also with one that settles nothing (all its sessions failed or were given back), so a server that is down isn't asked in a loop; the retry delay alone isn't relied on for that. A turn that starts stops the pass at once: the sessions it had claimed are given back with their tries (`pending`, a state Codex's phase 1 has no need of) and the rest waits for the next quiet stretch. The host is told of turns by its sessions' tasks (`TurnWatch`). On a remote provider it is one pass beside each turn, as Codex's. A turn in another Koda process isn't seen.
- **`koda exec` starts no pass.** `codex exec` does. An eval or a script would otherwise spend model calls, and time on a local server, on memory. A `koda exec` run's own session is never extracted from either, as in Codex.
- **A deleted session's rows are checked for at each step.** Deleting a session deletes its summary and its job, as in Codex; archiving keeps what was extracted, as in Codex. The memory store is another file, so no transaction ties a session's deletion to its memory rows, and four things stand in for one: the cleanup runs right after the sessions' write; a claim reads the session's row after it has written the job and before it commits, and gives up on a session that is gone or archived; a result is stored the same way, and one for a session gone by then is dropped with its job (either the deletion was written before that read and is seen, or its cleanup comes after the transaction and removes what it wrote); and every pass starts by sweeping the rows of sessions that are gone, which is what a crash between the two writes leaves.
- **The store's file differs from Codex's in small ways.** Its name follows Koda's (`memories_1.db`, as `logs_1.db`), with no `v2` since Koda has one generation. It is in `<config>/db/`, which the sandbox closes to commands, where Codex's is in its home folder. It is made when first needed, where Codex opens its file with the rest at startup. Its schema version is SQLite's `user_version`, as Koda's sessions file keeps its own, where Codex's migrator keeps a ledger. It has Koda's settings (WAL, `synchronous = NORMAL`, a five-second busy timeout, incremental auto-vacuum) and none of Codex's handling of a damaged file (backup and rebuild) or of NFS.
- **The switches are `[memories]`'s own, off by default.** Codex turns the pipeline on with `[features] memories` and then generates and uses memories unless `generate_memories` or `use_memories` says otherwise. Koda has no features table, so those two are the switches. Codex's other keys keep their names with "session" for "rollout" (`max_sessions_per_startup`, `max_session_age_days`, `min_session_idle_hours`) and their limits. Left out: `version` and `dual_write` (one version), `min_rate_limit_remaining_percent` and `consolidation_service_tier` (ChatGPT sign-in's), and `disable_on_external_context` and `dedicated_tools`, which belong to the parts not built.
- **The extraction model is the session's own unless `extract_model` names another,** on the provider of the session whose turn started the pass. Codex defaults to a small model of its one provider; Koda runs on many, and has no table of which model of each is the cheap one. Another model is asked for its own context window: a window pinned for the session's model (`model_context_window`) isn't taken for it.
- **Secret patterns differ.** Codex's stop at the first dash of a key (`sk-ant-…`, `sk-proj-…`) and miss a name that is part of a longer one (`DB_PASSWORD=`). Koda's take both, the prefixes of the other providers it runs on, GitHub's tokens, a quoted key, private key blocks and the password in a URL. An assigned name must end with the word (`max_tokens` and `token_limit` are not secrets), its value must be on the same line, and a value that reads as code (`Option<String>`, `read_password()`) is left alone, which Codex's `password: Option<String>` is not: a coding session is full of those, and redacting them costs the summary its content. A bare secret with nothing to mark it, or an encoded one, is not caught.
- **Rows, not response items.** Codex serializes each rollout item as JSON under its label. Koda's rows are text, and each is sent as its label on a line and its text as one JSON string on the next, for the reason Codex's are JSON: a row's text, a page a tool fetched say, can't start a line, so it can't pass for another row or for the user's words, and the request says a label counts only between rows. All rows go in one message, where Codex splits at 8,900 bytes. A row that only partly fits is cut, before it is encoded, to what fits, or left out when almost nothing of it would remain, where Codex cuts the JSON itself. Koda reads a session's stored turns whole, as its search does, where Codex reads the newest 8 MiB of a rollout.
- **Low effort only where a turn would send an effort.** Codex asks at low reasoning effort always. Koda's Anthropic provider sends the level a model takes, or none, so low is set there. An OpenAI-compatible request carries whatever effort is set, and a server may refuse the parameter for a model that takes none, which would fail every extraction three times: there low is sent only to the session's own model, and only when the session has an effort chosen.
- **A rewind is a change.** `session/revert` takes turns out of a session. It now counts as updating the session, as Codex's rollback changes a thread, and removes the session's summary at once, since it describes turns that are gone; the session is extracted afresh once it has been idle again.
- **One pass at a time in a host,** each session's request under a 30-minute limit, at which the request is ended, not left running. Codex starts a task per user turn and lets the database's claims bound them; the claims bound Koda's the same way across processes. On a local model a session is claimed as its request is about to be made, not with the rest of the pass, so its hour's lease starts with its request; on a remote provider a pass's sessions are claimed together and asked about together, as in Codex.

A pass on demand (`Host::extract_memories_now`) skips the idle hours and the wait for a quiet host and keeps every other gate. No request reaches it yet; it is there for the controls to come and for an eval that builds memory from seeded sessions.

### Progress Tracking: Model-Owned, History-Persisted, Engine-Surfaced (P3-corollary)

**Principle.** The model owns the task list. The conversation history
persists it (because the `TodoWrite` tool calls are themselves in the
message stream). The engine's only job is to surface each transition
as a structured `EngineEvent` so non-TUI clients can render. The
engine **does not re-inject the list into the system prompt** and
**does not scrape progress from other tools' output text** — both
are instances of the P3 anti-pattern ("don't scaffold around model
weakness"). Compaction preserves outstanding tasks via the summarizer
prompt, not via parallel state.

This is the same shape as the bg-task event routing (#1076 / #1078):
state transitions flow through `EngineEvent`, the engine doesn't
second-guess what the model has already seen.

**Field survey.** All four reference projects converge on the same
design — model writes, history persists, engine surfaces, no
re-injection, no auto-extraction. Citations are real source files
in sibling checkouts, not vibes:

| Project | Tool | Engine state | Re-inject into prompt? | Auto-extract from other tools? | Source |
|---|---|---|---|---|---|
| Claude Code | `TodoWrite` | App-state map keyed by `agentId ?? sessionId` | No (reminder rides on tool result) | No | `src/tools/TodoWriteTool/TodoWriteTool.ts` |
| Codex | `update_plan` | **None** — just emits `EventMsg::PlanUpdate` | No | No | `codex-rs/core/src/tools/handlers/plan.rs` |
| Zed | `update_plan` | **None** — just emits `event_stream.update_plan(…)`; `replay()` reconstructs from history | No | No | `crates/agent/src/tools/update_plan_tool.rs` |
| Gemini CLI | `WriteTodos` | **None** — UI scans message history backwards every render | No | No | `packages/core/src/tools/write-todos.ts` + `packages/cli/src/ui/components/messages/Todo.tsx` |

The Codex handler's own doc comment is the canonical statement of
this design:

> *"This function doesn't do anything useful. However, it gives the
> model a structured way to record its plan that clients can read
> and render. So it's the inputs to this function that are useful
> to clients, not the outputs."*
> — `codex-rs/core/src/tools/handlers/plan.rs`

**Where the field disagrees** (and what koda picks):

| Decision | Field | Koda |
|---|---|---|
| Persist latest list in engine? | Split: CC yes, Codex/Zed/Gemini no | **Yes** — keyed by `session_id`, for clients reconnecting mid-session. Persistence ≠ re-injection. |
| Validate "max 1 in_progress" in tool? | Only Gemini does | **Yes** — small, deterministic, removes one class of model mistake |
| Diff-in-tool-result for UI animation? | Only Claude Code | **Yes** — the diff (`{added, changed, removed}`) travels in `EngineEvent::TodoUpdate` so the UI can highlight transitions; the model's tool result is the plain list |
| `FileTracker` summarized into prompt? | None do this | **No** — same anti-pattern as `progress.rs`. (`FileTracker` was later removed with the `Delete` tool.) |

**Current reality (pre-fix).** Koda today has **four** mechanisms
fighting over the same concern, which is the racing condition #1077
is really about — not just `progress.rs`:

| # | Mechanism | Source of truth | Surfaced via | Status |
|---|---|---|---|---|
| 1 | `progress.rs` | string-matched tool output text (`"Created"`/`"Wrote"`/…) | system prompt | **Delete** |
| 2 | `TodoWrite` + `get_todo_section` | model writes, DB persists | system prompt + tool result | **Drop the system-prompt injection**; keep DB persistence + tool-result reminder |
| 3 | `FileTracker` | typed dispatch outcome | trust / auto-approve-delete only | **Kept then** (never promote to prompt); removed in 2026-11 with the `Delete` tool |
| 4 | `BgAgentRegistry` snapshot vs. event-queue | dual fan-out via `BgStatusEmitter` | UI panel + `EngineEvent::BgTaskUpdate` | **Already fixed** in #1078 — same pattern this principle generalizes |

**Replacement plan** (tracked in #1077, to land in phased PRs):

1. **`compact.rs` summarizer prompt** — explicitly preserve outstanding
   tasks and file paths created/modified across the compacted range
   (~20 LOC). Compaction becomes the sole mechanism that defends
   plan continuity across context-window pressure.
2. **`EngineEvent::TodoUpdate { items, diff }`** — emitted on every
   `TodoWrite` call. `diff: { added, changed, removed }` is computed
   server-side from the previous persisted list so every client
   gets the same structured transition (~80 LOC).
3. **Engine-enforced "max 1 in_progress"** — `TodoWrite` returns an
   error to the model if the input violates the constraint, instead
   of relying on prompt discipline (~10 LOC).
4. **Drop `get_todo_section` system-prompt injection** — remove the
   call site in `prompt.rs` and the helper itself. The DB row stays
   (it's how a reconnecting client gets the snapshot), but it no
   longer rides into the system prompt every turn (~40 LOC removed).
5. **Delete `progress.rs`** and its call sites in `tool_dispatch.rs`
   and `inference.rs` (~365 LOC removed).

**Net: roughly −450 LOC.** Four mechanisms collapse to two (model-owned
task list with event surface + engine-typed file ownership scoped to
trust). Prompt-injection of "done" state goes from two parallel paths
to zero. Compaction's summarizer prompt is the single durable defense
against context-window forgetting.

### Sub-Agent Model Routing (P1, P3)

Sub-agents respect their own provider/model config when explicitly set. The
parent's base_url is only inherited if the sub-agent uses the same provider.
Only the user's own agent files (`~/.config/koda/agents/`) can set a
provider or `base_url`; a project's (`.koda/agents/`) are ignored, with its
`model`, as Codex's project config can't set `model_provider` or a base
URL. Those settings decide where the user's API key goes, and a cloned
repository, or a model that writes a file in it, mustn't choose that.

The biggest cost lever — expensive models think, cheap models grunt. A scout
on Gemini Flash costs 1/20th of Opus for codebase exploration. The parent's
Anthropic prompt cache is unaffected because sub-agents make independent API
calls to potentially different providers.

### Sub-Agent Lifecycle (P2, P3)

> **Status (2026-12-03): one loop.** A sub-agent, blocking or in the
> background, runs the main loop, as a Codex sub-agent runs `run_turn`
> (#1957, #1961–#1963). `prepare()` (`sub_agent_dispatch.rs`) builds its run:
> config from the fork or agent file with trust clamped, its own session,
> workspace, tools (the session's MCP tools included) and prompt; then
> `inference_loop_outcome` runs it. The separate sub-agent loop had drifted: no
> provider retries, thinking dropped (it read replies with the non-streaming
> call, which on Anthropic also missed the prompt cache), no loop guard, tools
> one at a time, no compaction. Folding it gives sub-agents all of them and
> leaves one loop to maintain. What differs for a sub-agent is set on its
> tool registry (`set_asking_agent`): its approvals go to the main session
> naming it, it can't start or message agents or ask the user, and at its
> step limit it stops without asking. The limit is the main loop's (200)
> unless the agent file sets `max_iterations`, as Claude Code's `maxTurns`;
> the answer then comes back marked partial. Stopped by anything else before
> its model answered (the loop guard), it returns no answer, as Codex returns
> only a reply that ended the turn (`last_agent_message`): not the note it
> wrote beside its last tool call. **A recorded deviation:** where Codex's
> result is then empty, Koda's says what stopped it, since the loop guard is
> Koda's own and an empty result reads as "found nothing". Its calls count
> toward the turn's `turn_token_budget` and stop when it is spent, but the
> countdown and the wrap-up are the main loop's, as Codex charges a child's
> tokens to the root's goal and steers only the root's thread.
> `SubAgentSink` keeps the child's context gauge from the parent's client.
> Background sub-agents
> returned in 0.7.11 (`run_in_background`, `SendMessage`, `TaskStop`, in
> Claude Code's shape); a running one's `SendMessage` arrives as steering
> text through its loop's command channel. The status notes below record
> how it got here.
>
> **Status (2026-10-27), superseded in part by 0.7.11 above:** background
> sub-agents, `SendMessage` and `TaskStop` came back, without a mailbox.
> The two sections below ("Sub-Agent Lifecycle" and
> "Background-task management surface") record the asynchronous design of
> #1163 and #1325. Sub-agents have been synchronous since #1366: `InvokeAgent`
> and its alias `SpawnAgent` block and return the sub-agent's final answer as
> the tool result, nothing is spawned in the background by the model, and no
> `task_id` is returned. `WaitForMail`, `SendMessage` and the mailbox and
> `AgentPath` machinery under them were deleted, because after #1366 no
> sub-agent could send mail and the only valid recipient was the sender. The
> text is kept as the decision record, not as a description of the current
> behavior. The unreachable dispatch branch, `run_bg_agent` and the registry's
> reserve/attach/drain API were deleted on 2026-11-06; `ChildAgentRegistry` now
> only tracks the sub-agent running inside the current turn, for the TUI's
> activity overlay and the `ChildTaskUpdate` / `ChildAgentActivity` events.
> `/cancel` was removed the same day: it only ran at idle, when no sub-agent
> exists, so `agent:N` never reached one, and stopping a single background
> shell process is a request to the model. Esc and Ctrl+C cancel everything.
>
> **Delegation is opt-in (2026-11-06).** The prompt and the `InvokeAgent`
> description tell the model to delegate only when the user, a skill or the
> project's instructions ask for it, as Codex does and as Claude Code does on its
> Pro plan. In Koda's evals, local-model runs that delegated on their own passed
> 47% and hit the time limit in 50%, against 72% and 13% for runs that didn't;
> Haiku delegated in 3 of 559 runs. The tool and the `explore`, `task` and `fork`
> agents stay.

**#1163 (Lean A)**: every `InvokeAgent` call spawns a background
task and returns its `task_id` immediately. There is no foreground /
blocking variant exposed to the model — the prior `background:bool`
parameter (and its parser) was deleted to remove the failure mode
where models silently default to blocking and serialize parallel
fan-out into sequential calls (#1232 origin issue). Two execution
shapes remain, distinguished only by what the model writes:

1. **Single dispatch** (`InvokeAgent { agent_name, prompt }` or its
   codex-compatible synonym `SpawnAgent { task_name, message }` from
   #1325 Phase 5a) — spawned via `tokio::spawn` onto the multi-thread
   runtime, with the resulting `JoinHandle` held by `BgAgentRegistry`
   as an `AbortOnDropHandle`. Returns a `task_id` synchronously; the
   sub-agent's final output auto-drains as a synthetic user message
   on a future parent iteration. The model uses `WaitForMail` only
   when it has no useful concurrent work AND the next step strictly
   depends on the result; otherwise the auto-drain delivers the
   result without a blocking wait. (Pre-#1325 Phase 5b the blocking
   tool was `WaitTask([task_id])` — retired in favor of `WaitForMail`
   once the mailbox bridge from #1336 made every bg-agent completion
   visible as mail. See "Background-task management surface" below.)
2. **Parallel fan-out** (multiple `InvokeAgent` calls in one assistant
   message) — `tool_dispatch::execute_tools_parallel` spawns each via
   `tokio::spawn` and returns an array of `task_id`s. Each sub-agent
   gets its own DB session and (if write-capable) its own workspace.
   The model can keep working on its own thread while they run.
3. **Forked context** (`agent_name="fork"`) — same dispatch shape, but
   the spawned sub-agent inherits the parent's full conversation history
   into its new session. Fork children cannot themselves spawn
   sub-agents (recursion guard — same blanket rule that applies to
   all sub-agents, see invariant below). The copy itself is **atomic
   and batched** (#1022 B20): a single sqlx transaction inserts every
   parent row with `completed_at` written inline for assistant rows,
   so an N-message fork costs N+3 queries with one fsync instead of
   ~3N queries with N fsyncs. `SessionStore::copy_messages_into_session`
   is the only fork-copy path; the row-by-row loop it replaced was a
   hot path the user waits on synchronously, and partial writes on
   error are impossible because the transaction is dropped without
   `commit()` on any `?`.

#### Internals (single shared spawn path)

> **Historical.** This describes the #1163 spawn path. `BgAgentRegistry`,
> `drain_completed`, `run_bg_agent`, `inline_only`, `ForwardingChildSink` and
> `BgPayload` are gone: `KodaSession.bg_agents` is a `ChildAgentRegistry` that
> tracks only the sub-agent running inside the turn, and background agents
> live in `tools::bg_agents::BgAgents`, their results reaching the model at
> its next step. `execute_sub_agent` still returns `impl Future + Send`.

The registry **lives on `KodaSession`**, not inside `inference_loop`,
so bg agents survive across turns: the model can spawn a long-running
explorer in turn 1, return final text in the same iteration, and
turn 2's first iteration drains the result. Owning per-loop would
have aborted every still-pending task on every turn boundary via
`AbortOnDropHandle` (silent data loss in the single-iteration response
case). The inference loop drains completed handles before each
iteration via `BgAgentRegistry::drain_completed()` and injects results
as user messages.

Spawned sub-agents cannot themselves dispatch new sub-agents — inside
`run_bg_agent` the recursive `execute_sub_agent` call sets the private
`inline_only: true` flag, which routes through the inference-loop body
without re-entering the spawn path. (Pre-#1163 this was steered by
overwriting `args["background"] = false`; post-#1163 the flag is an
internal-only parameter, never visible to the model.) `execute_sub_agent`'s
future is `Send` by construction — the function returns
`impl Future<Output = ...> + Send + 'a` rather than using `async fn`,
forcing the compiler to *prove* Send-ness at the boundary. The
transitive offender (generic IPC helpers in `koda-sandbox::ipc`) carry
matching `Send` bounds on their `R`/`W`/`T` parameters; without them,
`tokio::sync::MutexGuard<WorkerClient>` held across an `await` was
silently non-Send.

**Visibility (#1022 B9 + #1201 B + #1163)**: bg agents run with a
`ForwardingChildSink` that wraps a `BufferingSink`. The buffering sink
captures a narrative trace (one short line per `ToolCallStart`, `Info`,
auto-rejected approval) capped at 256 lines and shipped back over the
result oneshot as a `BgPayload = (output, Vec<String>)` for surface at
result-injection time. The forwarding wrapper additionally fans every
interesting event out as `EngineEvent::ChildAgentActivity` on the
parent's sink so the TUI and headless surfaces render live
progress without polling. `NullSink` is preserved for tests and any
future fully-detached path. Streaming text (`TextDelta`/`TextDone`)
is intentionally *not* captured — the final output already crosses
the oneshot, so capturing would duplicate.

### Background-task management surface (#996)

> **Status (checked 2026-12-04).** The layers below are the history. Now:
> background shell commands (`Bash { background: true }`, `Monitor`) and
> background sub-agents (`InvokeAgent { run_in_background: true }`, as in
> Claude Code) are one surface for the model: a command is named by its PID
> and an agent by an `a<12 hex>` id (`tools/bg_agents.rs`); `TaskStop` stops
> either, `SendMessage` reaches a running agent at its next step or runs a
> finished one again, and each finish reaches the model as a notice at its
> next step. Background agents live in `BgAgents`, held by
> `BgRegistry::agents()`; at most `MAX_RUNNING` (6) run at once, Codex's
> `agent_max_threads`. For the user, `/stop` (alias `/clean`) stops every
> background command, `/agents` lists the agent definitions, and the TUI's
> activity overlay and the app's panel show what runs. There is no
> `/cancel`, no `agent:N`/`process:N` id and no `parse_task_id`.

Both spawned sub-agents and background shell processes
(`Bash { background: true }`) need a runtime surface for
listing, waiting, and cancelling — otherwise the user's only escape
hatch is `/exit`, which nukes everything indiscriminately, and the
model has no way to coordinate its own background work. #996 ships
that surface as a **single unified concept** "background task" with
two flavors distinguished by a prefixed id (`agent:N` /
`process:N`). (Note: `Bash`'s `background:bool` is unrelated to the
now-deleted `InvokeAgent.background` — #1163 only collapsed sub-agent
dispatch shapes; spawning long-running shell processes is a
different concern with a different runtime model.)

Four layers, all on `main`. **Phase 5b of #1325 retired the LLM-facing
layer** (the `ListBackgroundTasks` / `CancelTask` / `WaitTask` trio) in
favor of `WaitForMail` once the mailbox bridge from #1336 made every
bg-agent completion visible as mail — see "#1325 mailbox surface"
below. The TUI slash commands (`/agents`, `/cancel`) and the underlying
registries (then `BgAgentRegistry`, `BgRegistry`, `ChildAgentRegistry`)
stayed at the time; only the model-facing tools went away.

- **Layer 0** (#1041): `AgentStatus` enum + `tokio::sync::watch`
  channel per task + per-task `CancellationToken`. Foundation; no
  user-visible change.
- **Layer 1** (#1042): `/agents` and `/cancel <id>` slash commands
  for sub-agents only. Closes #996 P0 for the TUI. `/cancel` is gone;
  `/agents` now lists agent definitions.
- **Layer 2** (#1043, retired #1325 Phase 5b): `ListBackgroundTasks`,
  `CancelTask`, `WaitTask` LLM tools so the model could manage *its
  own* background work (spawner-scoped via `caller_spawner:
  Option<u32>`). Added shared `parse_task_id` accepting `agent:N` /
  `process:N` / bare-numeric; it and `tools/task_id.rs` are gone.
- **Phase F** (#1058): `/agents` and `/cancel` extended to cover
  background processes too — same parser, same registry-routing
  logic as the LLM tools, one unified table in the TUI. Retired with
  `/cancel`.
- **Phase G** (#1058, retired #1325 Phase 5b): `ListBackgroundTasks`,
  `CancelTask`, `WaitTask` added to `META_TOOLS` in `skill_scope` so
  a skill-scoped agent could still see / wait / cancel its own
  background work. Removed alongside the tools themselves. `META_TOOLS`
  (`skill_scope.rs`) is now `ActivateSkill`, `ListSkills`, `ListAgents`,
  `InvokeAgent`, `SpawnAgent`, `SendMessage`, `AskUser` and `WrapUp`;
  `WaitForMail` went with the mailbox.

**A background process is a process group** (2026-11, following Codex,
whose exec sessions own their group and close it with the session). Each
Bash command leads its own group. A `BgRegistry` entry stays running while
anything in its group lives, not only the process Koda started, so
`server & echo $!` run with `background: true` stays Koda's after its shell
exits. A foreground call ends when its shell does, after a 1 s grace for
output still in the pipes, and hands any group it leaves running to the
registry (`BgRegistry::adopt`), saying so in its result. `kill PID` and
`kill -0 PID` count as Koda's own for any PID in such a group: a check
looks at that process, and a stop ends the group. On macOS the sandbox
opens the group's listening ports. On Linux it can't: there a server is
reached through its background command's sandbox, which serves the
command's network namespace on a Unix socket (`bwrap_loopback.rs`), and a
foreground call's sandbox stops serving when the call ends. So on Linux
only a server started with `background: true` is reachable. Every group
stops when the session ends. Before, Koda tracked only the process it launched. A server started
with `&` was nobody's, its port stayed closed and stopping it asked, and a
call whose job held the output pipe hung until its timeout. Haiku starts
dev servers that way in about half of the eval runs that need one, and the
Bash description saying not to didn't change that. Claude Code tolerates
`&` and stops detached processes a few minutes after the reply. Qwen Code
refuses `&` inside a background call. Gemini CLI records `jobs -p` in an
exit trap.

**A background command's output is kept in memory** (2026-12, following
Codex's unified exec; Lijun: "Yes, follow codex here"). Its stdout and
stderr share one pipe whose other end Koda reads into a `BgOutput`
(`tools/bg_output.rs`): two of Codex's 1 MiB head-and-tail buffers, one for
what the model hasn't read and one for the whole run. `WriteStdin` with no
`chars` reads the first, as Codex's `write_stdin` polls; the exit notice
quotes the end of the second. A `tty` command's terminal drains into the
same type, and `Monitor` keeps its stdout and stderr in two. Without a
terminal, as in Codex, only Ctrl+C goes through (SIGINT to the group) and
other typing is refused. Before, the output went to a log in
`<temp dir>/koda-bg/`, as Claude Code's does, which Koda reopened by path
for the exit notice and `Monitor`: a sandboxed command could swap it for a
link to Koda's OAuth tokens and have them read back to the model. What is
lost is grepping the middle of a huge log; a command that needs that can
write its own file.

**Every local port opens only on the user's word** (2026-11, following Codex
and Claude Code's sandbox-runtime). `[sandbox] allow_local_binding = true` in
the user's config file (it was `KODA_ALLOW_LOCAL_BINDING=1` until CF-3b) sets
`NetPolicy::allow_local_binding`, which on macOS allows bind and inbound on
`*:*` and outbound to `localhost:*`, sandbox-runtime's rules for its setting
of the same name. Before, the flag added only the wildcard bind and nothing
set it, so a test that starts a server and connects to it failed whatever
the user wanted; in evals of Koda's own history it cost models calls on 2 of
5 core tasks. It is `[sandbox] allow_local_binding` in the user's own
config file, which a repository can't set; sandbox-runtime asks the same of
whoever embeds it. Off by default, since it exposes every service listening
on the machine. Linux ignores it, as sandbox-runtime does: each command's
loopback is its own.

**Koda signals its own processes; a shell `kill` doesn't** (2026-11, as in
Codex, where a model stops a session with Ctrl-C through `write_stdin` and
Codex sends the signal). Each Bash call is its own sandbox, and a sandbox
can't signal a process an earlier one started: even seatbelt's
`(allow signal (target same-sandbox))` doesn't reach across `sandbox-exec`
runs (probed 2026-11-10). So a plain `kill PID` / `kill -0 PID` of an owned
process is Koda's to carry out, and a `kill` of one inside a longer command
(`kill PID; sleep 1; kill -0 PID …`) gets an immediate answer telling the
model to send it on its own, instead of a prompt that couldn't help. Koda
doesn't signal from inside a longer command, which would need a channel
from the sandbox back to Koda; none of the peers has one.

**Spawner scoping** (Layer 2). Each bg-task entry carries an
`Option<u32>` spawner id — the sub-agent invocation id of whoever
kicked it off, or `None` for the top-level inference loop. The LLM
tools filter visibility through `snapshot_for_caller(caller_spawner)`
(plus the matching `kill_as_caller` path) so a
sub-agent only sees tasks *it* spawned, not its siblings' or its
parent's. The TUI is the top-level caller (`caller_spawner = None`)
so the user sees everything regardless of who spawned what — they
are the human in the loop.

**Why one surface for both flavors**. Codex / Gemini-CLI / Claude
Code all converge on a unified "background work" surface; splitting
by spawn mechanism (`/agents` vs `/processes`) would push the user
to remember which command launched which task — exactly the friction
the unified view fixes. `TaskStop` tells the two apart by the id's form:
a number is a command's PID, `a<12 hex>` an agent.

**Why bg-task tools were meta** (Phase G, retired #1325 Phase 5b).
`ListBackgroundTasks`, `CancelTask`, and `WaitTask` were added to
`skill_scope::META_TOOLS` alongside `ActivateSkill` / `InvokeAgent` /
`AskUser` because background work outlives any single `ActivateSkill`
boundary: a skill that scoped to e.g. `["Read", "Grep"]` would
otherwise lose the ability to wait on or cancel a process the agent
kicked off before activation. Today `SendMessage` and `SpawnAgent` hold
that slot for background agents, beside `InvokeAgent` — same rationale,
different set.

**Invariants** — enforced consistently across all four modes:

- **Trust never widens**. `derive_child_trust(parent_runtime, declared)`
  in `koda_core::trust` is the *only* way to compute child trust. Same
  helper for fork, named, and bg paths. **Critical**: `parent_runtime`
  must be the runtime `mode` parameter threaded through dispatch —
  never `parent_config.trust`, which is the *startup* value and is
  not updated by `Shift+Tab` or `/plan` (#1022 B19). The structural
  lint test in `koda-cli/tests/suite/regression_test.rs` enforces this at
  CI time.
- **Sandbox never widens**. `compose_child_policy(parent_policy, child_trust,
  root)` calls `SandboxPolicy::compose()` (denies = union, allows = intersect,
  limits = min). Bg agents snapshot the parent's effective policy at spawn
  time — they do not regress to `strict_default()`.
- **A background agent follows a stricter session mode.** Its calls run in
  `FollowedMode::now()`: the stricter of its own clamped trust and the
  session's mode, which `KodaSession::set_mode` writes to an atomic the
  session's agents table shares. It is read as each batch and each call
  run one at a time starts, and again after an approval wait; a call
  already running finishes as started. A switch back never widens it past
  its own trust. **This is a recorded deviation from Codex**, whose child
  keeps the approval policy and sandbox copied into its config at spawn
  (`agent/child_config.rs`); it follows Claude Code's agent-team teammates,
  which run in the lead's current mode. Rationale: switching a session to
  Plan should stop everything in it from writing, and following only a
  stricter mode can't give an agent more than it started with.
- **Cancellation cascades, one way**. A blocking sub-agent runs on a child of
  its caller's turn token (#1956): stopping the turn stops it, and stopping
  it ("No, and stop" at one of its approvals) leaves the turn running, as
  Codex's `cancel` ends only the asking thread's turn. A background agent has
  its own token: Esc stops the turn, not background agents (Claude Code's
  behaviour); `TaskStop` and the session's end stop them. `AbortOnDropHandle`
  ensures registry drop = task abort = workspace release.
- **Sub-agents write in the project** (P2). They inherit the session's mode
  and work where the main agent works, as Claude Code's and Codex's do, so
  edits land where the user expects. Copying the
  project per sub-agent (`clonefile(2)` on macOS) lost finished work, because
  a copy needs a way back that a shared directory doesn't, and it was gone
  with the copy. A worktree remains for an agent that sets
  `"isolation": "worktree"`. (Safe mode, removed in 0.8.0, gave every writer
  one too.) A branch with work on it always survives
  release.
  **A required worktree that can't be made does not silently downgrade**
  (#1022 B21), whether provisioning failed or there is no git repository:
  the dispatch short-circuits with a structural failure marker (see next
  invariant) instead of dropping the sub-agent into the project, which would
  ignore the isolation the agent asked for. The user-visible warning surfaces through
  `EngineEvent::Info` so it isn't buried in trace logs.
- **Structural failures use the `[ERROR: ...]` marker convention**
  (#1022 B18, B21). When a sub-agent can't produce an answer for
  reasons that are *not* the model's fault — workspace provision failed,
  future failure modes — the dispatch
  returns a single-line marker shaped `[ERROR: sub-agent '<name>' ...
  <reason> ... <re-strategize hint>]`. Three properties are
  load-bearing and pinned by unit tests: (1) the `[ERROR:` prefix
  signals "structural failure metadata, not a sub-agent answer" so
  the parent model doesn't treat the marker as content; (2) the
  agent name appears so multi-agent flows can disambiguate which
  sub-agent failed; (3) the marker is single-line so it formats
  cleanly as a tool result. Markers are cached by `SubAgentCache`
  with the same key as a successful result, so a verbatim
  re-dispatch with the same prompt doesn't pay the failure cost
  twice — the cache invalidates on any mutating tool, so a
  write-then-retry naturally bypasses the marker. A free constructor
  (`workspace_provision_failure_marker`) keeps the contract testable
  without standing up the full sub-agent harness.
- **Result caching** (P1, cost lever). `SubAgentCache` keyed by
  `(agent_name, prompt_hash)`. Cache hits = no LLM call. Lives on
  `KodaSession` (beside its `ChildAgentRegistry`) so cross-turn hits
  work — the natural "explore X / read result / explore X again"
  follow-up flow doesn't pay LLM cost twice. Invalidated on any
  mutating tool — including mutations performed *inside* a sub-agent
  (sub-agent dispatch routes through `execute_one_tool`, which honors
  `is_mutating_tool` invalidation just like the top-level path).
  Generation-bumping invalidation makes cross-turn safe: stale entries
  become misses without needing explicit eviction.
- **Single loop and tool-dispatch path**. A sub-agent runs the main loop,
  so its approval checks (against its `effective_root`) and its calls go
  through `tool_dispatch`, as the parent's do. Mutating tools invalidate
  `SubAgentCache` whoever called them, and Bash output streams through the
  parent's sink. (`InvokeAgent` is the one exception — see the no-nesting
  invariant below.)
- **No nested sub-agents**. Sub-agents (named, fork, *and* background)
  cannot themselves call `InvokeAgent`. Enforced two ways: (1) the tool
  is filtered from every sub-agent's tool definitions so the model never
  sees it; (2) tool dispatch, running as a sub-agent (`asking_agent`),
  refuses it with a clear message if a rogue or scripted model emits it
  anyway. The
  parent at depth 0 can fan out as many parallel/background workers as
  it wants — fan-out is what scales delegation, not depth. Allowing real
  recursion was considered and rejected: it requires a depth cap
  (~hundreds of KB of `async fn` state per level), threading `depth: u32`
  through five functions, and matches no real use case anyone has asked
  for. Codex's default is the same (`agents.max_depth` = 1:
  its sub-agents can't spawn sub-agents unless the config raises it); Koda
  has no setting for it (decided 2026-11-22). The type-level mutual-recursion cycle between
  `execute_one_tool` and `execute_sub_agent` is broken with `Box::pin`
  so the compiler accepts the call graph; runtime recursion is
  unreachable by construction.
- **Pre-flight validation everywhere**. `tools::validate::validate_tool_call`
  runs *before* approval prompting in the sequential arm (so the user is
  never asked to approve a tool that's guaranteed to fail) and *before*
  execution in the parallel + split-batch parallel + sub-agent arms (where
  every tool was already classified `AutoApprove` and the next step is
  execution). The wrapper `validate_then_execute_one_tool` exists for
  exactly this purpose.
- **No user interaction from sub-agents**. `AskUser` is filtered from
  every sub-agent's tool definitions — both foreground and background.
  Sub-agents are autonomous delegation: the parent gathers any required
  input *before* dispatching, then passes the answer in the prompt. This
  matches Codex / Claude Code / Gemini-CLI's design and avoids the
  multi-sub-agent attribution problem (which sub-agent is asking?) plus
  the bg-agent deadlock problem (no `cmd_rx` reachable from the user).
  A sub-agent's calls that need a yes ask in the main session, naming it
  (`AskingAgent`, as Claude Code and Codex ask); with nobody to ask (no
  client, or `koda exec`) the call is refused with `[auto-rejected: '<tool>'
  needs the user's approval, and nobody could be asked ...]`, which the model
  can reason about and recover from. A sub-agent stopped at its step limit
  returns its answer so far marked `[partial: ...]`, not an error.

**What we considered and rejected**:

- **Codex's collab v2 surface** (`spawn_agent`/`send_input`/`wait_agent`/
  `close_agent`/`resume_agent`, persistent ThreadId-addressed agents,
  inter-agent mailboxes). Originally rejected as ~3,000 LOC for a
  workflow that's rare in personal use — koda relied on `InvokeAgent` +
  `WaitTask` + drain-on-next-iteration to cover the same ground.
  **#1325 reversed that decision and selectively adopted the mailbox
  half**: Phases 1–2 vendored Codex's `mailbox.rs` substrate and wired
  it into `KodaSession`; Phase 3 shipped `SendMessage` + `WaitForMail`
  as peer-tools; Phase 4 added per-agent paths and a mailbox registry;
  Phase 5a added `SpawnAgent` (codex-compatible synonym for
  `InvokeAgent`) plus a completion-mail bridge from `bg_agent.rs` so
  every bg-agent exit lands in the parent's mailbox
  (`notify_parent_mailbox`); Phase 5b retired the legacy
  `ListBackgroundTasks` / `CancelTask` / `WaitTask` trio now that
  `WaitForMail` covers their use case unified with peer messaging.
  What's still rejected: `close_agent` / `resume_agent` and persistent
  ThreadId-addressed agents — koda agents stay session-scoped, no
  cross-session resume. Net adopted footprint is closer to ~1,500 LOC
  than the original 3,000 estimate because the mailbox machinery is
  shared between peer messaging and bg-completion delivery.
  **Removed again (2026-10-27):** after #1366 made sub-agents synchronous,
  no sub-agent sent completion mail and `SendMessage` could only address
  `/root`, so the mailbox, `AgentPath`, `SendMessage` and `WaitForMail`
  were deleted. If a Codex-style asynchronous agent experiment is ever run,
  rebuild the smallest piece it needs rather than restoring this surface.
  **Then 0.7.11:** background agents returned in Claude Code's shape
  (`InvokeAgent { run_in_background }`, `SendMessage`, `TaskStop`), with
  no mailbox: a message reaches a running agent as steering at its next
  step.
- **Codex's `agent_max_depth` as a setting, and its atomic CAS
  reservations**. Koda hardcodes "sub-agents cannot spawn sub-agents"
  (depth = exactly 1 for any worker) and adds a per-agent iteration cap.
  Codex's `agent_max_threads` was adopted as a constant: at most
  `MAX_RUNNING` (6) background agents run at once (`bg_agents.rs`). Removes the entire
  class of recursion-depth footguns at zero cost. Revisit only if a real
  use case for depth ≥ 2 ever surfaces — fan-out at depth 1 has covered
  every workflow we've tried.
- **Nested sub-agents** (sub-agent calling `InvokeAgent`). Considered
  during #1022. Tempting because it would let a "manager" sub-agent
  decompose work, but: (a) the master agent can already do that
  decomposition itself; (b) each level costs hundreds of KB of `async
  fn` state plus a workspace, provider, and DB session, so deep stacks
  exhaust the OS thread before the cost dominates; (c) requires depth
  threading through five functions and a hard cap; (d) Codex agrees —
  their sub-agents can't either. Same YAGNI reasoning as `AskUser` from
  sub-agents.
- **Claude Code's seven-typed `Task` taxonomy**
  (`local_bash | local_agent | remote_agent | in_process_teammate | ...`).
  Exactly the "feature surface for many users" P1 rejects. `BgRegistry`,
  with its `BgAgents` table for agents, covers the "long-running thing with
  a result" case. Don't grow a `trait Task`.
- **Gemini CLI's LLM-based loop detection** (asks the model "are you stuck?"
  every 10–15 turns at extra token cost). Apex form of the anti-pattern P3
  warns about — "don't scaffold around weakness". Frontier models won't need
  this in six months.
- **Code Puppy's plugin system** (`callbacks.py` with 30+ hooks, agent
  frontmatter that can spawn its own MCP servers). Direct violation of P1
  "customization over configuration". Per-agent MCP = per-agent trust audit.

**What we deferred** (architecture supports it; we'll add when the bug exists):

- **Per-tool `is_concurrency_safe(args)` predicate** (Gemini CLI). Not
  needed for `Bash`: a batch runs in parallel when every call auto-approves
  and no two write the same file (`can_parallelize`), so every sandboxed
  `Bash` call joins it, as Codex runs every shell call in parallel. A call
  that asks (a destructive command, one leaving the sandbox) keeps the batch
  in order, and so does an edit refused in Plan. Tests:
  `read_only_bash_joins_a_parallel_batch`,
  `a_command_leaving_the_sandbox_keeps_the_batch_in_order`,
  `a_write_parallelizes_in_auto_but_not_in_plan`.
- **Sibling-cancel on parallel `Bash` failure** (Claude Code). Per-batch
  child `CancellationToken` + typed `[Cancelled: parallel call X errored]`
  result. ~30 LOC.
- **Streaming tool inputs** (Zed `supports_input_streaming`). High-value
  for `Edit`/`Bash` but requires reworking `ToolRegistry::execute` to take
  a stream. P1 says wait for the bug.
- **`FuturesUnordered` instead of `join_all`** for parallel tool execution
  — emits results as they complete instead of after the slowest. ~20 LOC
  win, no protocol change.

---

## Documentation

### Development Docs Live in the Maintainer's Notes

From March to October 2026, the GitHub issue tracker was Koda's design
record ([#212](https://github.com/lijunzh/koda/issues/212): "GitHub issues
are the source of truth for development docs"). Since 2026-10-27, design
docs, plans, reviews and decisions are kept in the maintainer's private
notes instead.

- This file keeps the public principles and architecture decisions.
- GitHub issues are for bug reports and feature requests from users, and
  for the issues CI workflows manage.
- The issue links throughout this file still point at the history behind
  each decision.

### The Manual Is an mdBook; Rustdoc Is for Developers (P1, P2)

The user manual is an mdBook in `docs/src/`, published to GitHub Pages
(`https://lijunzh.github.io/koda/`) by `.github/workflows/docs.yml` on each
push to `main`. The built-in `koda-docs` skill (`koda-skills/skills/koda-docs/`)
lists its pages, and the agent reads a page with `WebFetch` to answer
"how do I use Koda?", as Codex's `openai-docs` skill and Claude Code's guide
agent read their docs. A test keeps the list equal to `docs/src/SUMMARY.md`.
The manual replaced the earlier plan of using docs.rs as the site, with a
guide agent reading rustdoc: user docs need screens, examples and settings
tables that module docs don't hold.

This means:

- **Module-level `//!` docs are developer documentation.** They say what a
  module does and why, for whoever changes it; users read the manual.
- **`koda-cli` modules are `pub(crate)`.** `koda-cli` is a binary, not a
  library. Its API surface is exactly one function: `run()`. Slash commands
  come from `koda-protocol/src/slash_commands.json`, and the manual describes
  them (`docs/src/commands.md`).
- **The protocol is documented by its schema.** `docs/src/protocol-schema.json`
  is generated from the types, and a test fails when it is stale.

---

## Interaction

### No `.koda.md` — Use `AGENTS.md` (P1, P2)

Koda will NOT introduce a `.koda.md` project rules file. User-authored
project instructions go in `AGENTS.md`, the file Codex, Qwen Code and Claude
Code also read.

Koda reads `AGENTS.override.md` or `AGENTS.md` in each folder from the git
root down, with `CLAUDE.md` as the fallback, and a global one in its config
folder (`koda-memory`). Adding `.koda.md` would:
- Create a redundant magic filename with confusing priority semantics
- Force users to maintain two files with overlapping content
- Violate DRY at the ecosystem level — one file should serve both tools

### Conversation-First Interaction (P2)

The conversation is the primary surface. All interactive UI (dropdowns,
approvals, wizards) renders inline within the conversation — never as
fullscreen modals or stepped wizards that obscure the chat history.

*The conversation is the primary surface. Interactions happen within it,
not on top of it.* This is the common thread across Claude Code and Codex.
Goose's stepped wizards and Code Puppy's fullscreen forms violate this —
users find them tedious and disorienting.

**Key choices**:
- Per-command state machine enums, not a generic wizard framework (YAGNI)
- Power-user escape hatch: positional args skip wizards entirely
- No "go back" — Esc to cancel and restart is fine for 2–4 step flows
- Render cache backed by DB — scrollback is a `VecDeque<Line>` viewport
  cache of at most 10,000 lines (`MAX_CACHE_LINES`); the session's history
  is in the database. Paging older messages back in from it when you scroll
  to the top isn't wired yet.
- Single rendering path: all output → render cache → `draw()` (no dual-path)
- Native clipboard (`arboard`) for copy — essential UX since alternate screen
  breaks terminal-native mouse selection for multi-page content

For the viewport layout diagram and interaction patterns, run `/help` in the REPL.

**Competitive analysis**: [#230](https://github.com/lijunzh/koda/issues/230)
**Implementation**: [#229](https://github.com/lijunzh/koda/pull/229), [#472]

[#472]: https://github.com/lijunzh/koda/issues/472

### The Dropdown Is Help (P1, P2)

The `/` dropdown, with each command's description, is the main help. `/help`
prints the same commands (from the shared table) with the keyboard
shortcuts, and `?` on an empty prompt toggles the shortcuts overlay, as
Codex's footer and Claude Code's prompt do. An earlier version removed `?`
and `/help` to keep one mechanism; both came back as the peers' shape, the
overlay drawn in the menu area so it doesn't resize the viewport.

### Fullscreen Viewport (P2)

Switch from `Viewport::Inline` (terminal-native scrollback) to
`Viewport::Fullscreen` (alternate screen buffer with app-managed scrollback).

Inline viewport had two fundamental bugs that couldn't be fixed within the
inline model:
- **DSR cursor position timeouts** ([#470]): `Viewport::Inline` relies on a
  terminal DSR query to determine cursor position. Some terminals
  (particularly over SSH or slow connections) fail to respond, causing
  multi-second hangs at startup.
- **Resize ghost fragments** ([#418]): When the terminal resizes, inline
  viewport content already "scrolled off" into the terminal's native
  scrollback can't be cleared — causing visual corruption.

**What changed**:
- `scroll_buffer.rs`: app-managed `VecDeque<Line>` with visual-line-aware
  scrolling replaces terminal-native scrollback
- `mouse_select.rs`: click-drag text selection + `arboard` clipboard copy
  (essential — alternate screen disables terminal mouse selection)
- `ansi_parse.rs`: ANSI escape → ratatui Span conversion for tool output
- `tui_render.rs`: a session's turns, live or replayed on resume, from the
  protocol's items into the scroll buffer
- Single rendering path: all output → `ScrollBuffer` → `draw_viewport()`

**What didn't change**: The interaction model. Conversation is still the
primary surface. Menus, approvals, and wizards still render in `menu_area`.
The layout is the same — just managed by the app instead of the terminal.

[#470]: https://github.com/lijunzh/koda/issues/470
[#418]: https://github.com/lijunzh/koda/issues/418

---

## Safety

### Folder-Scoped Permissions (P2)

Writes outside `project_root` always require explicit confirmation,
regardless of trust mode. A Bash command's paths aren't checked: the kernel
sandbox bounds what it can write.

Defense in depth with three layers — path resolution at execution, path
checks at approval, and the kernel sandbox around every command. The LLM is semi-trusted
(can make mistakes, not adversarial). The concern is accidental blast
radius, not targeted attacks.

For operational details, see the [trust module docs](https://docs.rs/koda-core/latest/koda_core/trust/).

### The Notes Vault: Named, Asked For, Granted per Session (P1)

`notes_vault` in `config.toml` names one folder outside the project that
Koda knows about: the user's notes (an Obsidian vault, say). Peers have a
generic version of this, and Koda deliberately doesn't copy it as is:

- **Codex** has `sandbox_workspace_write.writable_roots` and `--add-dir`,
  extra folders the sandbox writes without asking. Separately, a file
  change's approval can carry a `grant_root`, "allow writes under this root
  for the remainder of the session", cached as approved-for-session, with
  the root added to the sandbox's writable roots.
- **Claude Code** has `additionalDirectories` and `/add-dir`, and its edit
  prompt offers to allow all edits for the session.

**Why a named vault, not a list of extra folders.** The setting does two
things a generic extra folder can't: it tells every session where the
user's notes are (a few lines next to the instruction files, so the model
searches there before asking about something the user wrote down, and reads
the vault's own `AGENTS.md` before writing there), and it gets its own
approval rule. One folder with one meaning keeps both short; Koda is for one
person, who has one notes folder (P1).

**Why it asks, when peers' extra folders don't.** A project's files are
under version control and reviewed in a diff; a notes vault holds the
user's own writing, often synced elsewhere at once, and a wrong write there
is not caught by `git diff` before it spreads. So writing there asks by
default (the maintainer's decision), and the "this session" answer is
Codex's `grant_root`: one key for the vault's root
(`trust::notes_vault_key`), not per file, which every later Write and Edit
under the vault matches. The vault's `.git` keeps the project `.git`'s rule
(asks every time, never covered), since git runs hooks and config programs
outside the sandbox.

**How the grant reaches the kernel.** The grant is a `SessionAllows` key,
held in memory for the session and shared with its sub-agents, never saved.
The sandbox policy is still built once per registry; the grant is applied
per call instead of as session state: the dispatcher reads the session's
allows for each call (`tools::CallApproval::vault_granted`) and, for a
command in Auto, `sandbox::with_writable_vault` adds the vault (resolved
through symlinks) to that call's `allow_write` and its `.git` to
`deny_write_within_allow`, which both backends apply after the allows. A
sub-agent's command gets the same widening on top of its own composed
policy, whose denies still apply, and only in Auto: a Plan child or session
never gets it. Another session has its own allows and isn't affected.

**Defense in depth.** The trust layer decides that a vault edit asks
(`trust::check_tool`); the file tools accept a vault path only when the
dispatcher says this call asked and was approved (`CallApproval`'s `confirmed`,
`tools::resolve_write_path`), and `verify_mutation_safe` gets the vault as a
root only then. So a path through the dispatcher that skipped the approval
would still be refused, rather than the vault becoming a silently writable
root. A vault that holds Koda's own folder (the home folder, `/`) is
refused, since the grant would make Koda's settings writable to a command.

A session started in the vault, or a folder of it, treats it as its project
(the project's rules), since the user chose to work there.

### Security Model (P2)

Per-tool safety classification with two trust modes and hardcoded floors
that override mode settings for high-risk operations.

The LLM is semi-trusted — capable of mistakes, not adversarial. Every tool
call is classified into one of four effects (ReadOnly, LocalMutation,
Destructive, RemoteAction). TrustMode (Plan/Auto) picks the kernel sandbox
and determines which effects need confirmation: Plan's sandbox keeps the
project read-only, Auto's can write it but keeps `.git` read-only.
Edit and Write stay in the project and temp directories, and ask before
changing Koda's own settings. A shell command's paths aren't checked, as in
Codex: the sandbox decides what it can write. The kernel sandbox (always active) enforces the
perimeter.

**TrustMode is the single mechanism** (#1250). The same `TrustMode` enum
derives kernel sandbox bounds, per-tool approval rules, and sub-agent
context-sensitive defaults. There are no separate "strict mode", "yolo
mode", or per-tool toggles — every permission decision in the system
resolves to `(trust_mode, tool_effect)` plus the always-on safety floors.
This is the canonical instance of P1 ("customization over configuration"):
adding a new permission concept means extending the matrix in `trust.rs`,
not bolting on a parallel knob.

For trust mode tables, tool effect matrix, and operational details, see
the [trust module docs](https://docs.rs/koda-core/latest/koda_core/trust/)
and [`docs/src/approval.md`](docs/src/approval.md) (the canonical
user-facing mental-model doc).

**Key design choices**:
- **`Auto × Destructive` confirms, not auto-approves** (#1251). The user
  said YOLO for normal work, not for `rm -rf` / `git reset --hard` /
  `git push --force`. Destructive ops by definition can't be
  undone by the sandbox alone (deleting a tracked file is "legal" inside
  the project root), so Auto keeps the prompt as a deliberate speed-bump.
- **`WebFetch` off the documentation list asks in Auto too (2026-12).**
  It runs in Koda's process, outside the sandbox and its proxy, and the URL
  alone can carry what the model read (`https://host/?d=<secret>`). The
  proxy asks before `curl` reaches a host off its list, so Koda's asks as
  well. Claude Code's WebFetch asks for a new site in its default and
  acceptEdits modes and remembers it for the project; its auto mode has a
  classifier decide instead, which Koda's Auto hasn't. In Koda "this
  session" covers the site.
- **Mach services and Unix sockets are lists on macOS (2026-12).** The
  seatbelt profile used to allow `mach*` and every outbound Unix socket. In
  Auto, `docker run -v "$HOME":/h` through OrbStack's socket wrote the home
  folder outside the sandbox with open network, ssh-agent's socket signed
  with the user's keys, and the pasteboard and resolver were reachable,
  Plan included. The profile now takes Codex's lists
  (`seatbelt_base_policy.sbpl`, `seatbelt_network_policy.sbpl`,
  `seatbelt_preferences_policy.sbpl`), with Codex's final deny of XPC
  services, and allows no Unix socket, as Codex and sandbox-runtime do
  unless configured. Koda has no setting for a socket list yet: a command
  that needs one leaves the sandbox and asks. Linux still allows sockets.
- **What counts as Destructive follows Codex, plus four kinds of command
  it leaves out** (`bash_safety.rs`, 2026-11). Codex treats a forced `rm`
  as its one dangerous command and lets its sandbox handle everything
  else; Claude Code, with its sandbox on, runs every sandboxed command
  without asking. Koda's list had grown to any `rm` or `rmdir`, `chmod`,
  `chown`, `kill`, `sed -i`, `find -delete` and `-exec`, `eval` and an
  interpreter's `-c`, so in Auto a model's cleanup of its own temp file or
  a `python3 -c` port probe asked, while `python3 script.py`, which can do
  the same, didn't. Now a forced `rm` is the one local file operation that
  asks, wherever it is: behind `env`, `nohup`, `xargs` and the like, inside
  `sh -c`, `eval` or `find -exec`. Koda adds what the sandbox can't contain
  or what loses work for good, since it has no undo: `git reset --hard`,
  `git clean -f`, `git push --force`, publishing, `gh` merges, deletes,
  auth and `api`, `sudo`, disk tools and reboots.
- **Two modes, and the sandbox decides, as in Codex** (0.8.0). Until 0.7.x
  a third mode, Safe, asked before every change, and a read-only command
  list told it which commands weren't changes. Codex has no such mode: its
  sandbox decides what a command can do, and a command that needs more asks
  to leave it. Koda removed Safe and the read-only list. Auto's sandbox
  keeps `.git` read-only, as Codex's workspace-write does, so `git add`,
  `git commit`, `git checkout` and `git stash` ask to leave the sandbox. An
  agent JSON still declaring `"trust": "safe"` loads as Plan with a warning;
  `mode = "safe"` in a config gets a message, and a session stored in Safe
  reopens in Auto.
- **A yes can cover the rest of the session, in memory only** (2026-11).
  At a prompt, `s` approves and stops asking for the same kind of call
  until the session ends (`trust::SessionAllows`,
  `trust::session_allow_key`): a command leaving the sandbox by its
  `prefix_rule` (`git commit`), as Codex's session approval; a web page by
  its site; and, on a machine with no sandbox, the exact command or file.
  This is Codex's model. Claude Code instead writes "don't ask again" rules to a per-machine
  settings file, which would make Koda's behaviour depend on dotfiles that
  differ between machines, and would be a second gating mechanism beside
  `TrustMode`. A session allow only remembers a yes the mode asked for. It
  never covers a destructive command or the outside-project floor, and a
  prefix that would run any program (`bash`, `python -c`, `git` alone,
  `sudo`, Codex's banned list) isn't offered.
- **Sub-agents ask in the main session.** A sub-agent's calls go through
  the same matrix as the main agent's, in the session's mode, as Claude
  Code's sub-agents inherit the session's mode and rules. What would ask
  for the main agent is shown in the main session, naming the agent
  (`approval_flow::Approver`, answered by `koda-server`'s `HostApprover`).
  With nobody to ask (`koda exec`), destructive actions and leaving the
  sandbox are refused. This replaced the context-sensitive sub-agent matrix
  of #1251, which approved mutations and blocked destructive ops.
- **Per-agent trust declaration via `trust:` field** (#1247, #1252).
  Agent JSONs declare `"trust": "plan" | "auto"`; absent means Auto, and
  any other value (`"safe"` included) loads as Plan with a warning. The legacy
  `write_access: bool` field is deprecated but still loads with a
  deprecation warning. The new field is strictly more expressive: it
  captures sandbox bounds + approval rules + sub-agent defaults in one
  declaration, where `write_access` only spoke to the second.
- **A repository can't choose where the API key goes** (2026-12). A
  project's agent file can't set `provider` or `base_url` (see Sub-Agent
  Model Routing), and an agent's name is letters, digits, `-` and `_`, never
  a path: the model picks the name in `InvokeAgent`, and `../../x` would
  load a file it had just written anywhere in the project, past the write
  protection on `.koda/agents/`. Codex keeps the same settings out of
  project config, trusted or not.
- Sub-agents inherit the parent’s trust mode (clamped via `TrustMode::clamp()`
  — child can never run with less protection than parent). The clamp is the
  *single source of truth* across all four sub-agent modes (sequential,
  parallel, background, fork) — there is no path that hard-codes a child
  trust value. Same rule for sandbox policy via `SandboxPolicy::compose()`.
- **Kernel-level sandboxing** — always active. macOS uses `sandbox-exec`
  (seatbelt); Linux uses `bwrap` (bubblewrap). Credential directories
  are always protected.
- **One command can leave the sandbox, with the user's yes.** Inside it,
  Bash reaches the network only through the egress proxy: the main package
  registries and GitHub's file CDN pass, any other host over HTTP(S),
  GitHub itself included, asks the user first (once or for the session,
  `network_approval.rs`), and `[sandbox.network.domains]` in the user's
  config allows or denies more. `git push` over SSH and the local network
  fail, and `~/.ssh` can't be read. Before 2026-11-08 the model wasn't told, and had no way out: in a
  test of the 0.6.0 candidate, Flash-Next took a blocked connection to the
  user's git server to mean they were off their home network, and never
  pushed. Bash now says what the sandbox allows, and takes
  `outside_sandbox: true` with a `reason`. `BashTool::classify` makes such a
  call `Destructive` whatever the command, so the existing matrix gives the
  right answer with no new rule: Auto asks, showing the reason, for a
  sub-agent in the main session; Plan and headless refuse. It runs with no kernel profile and
  no proxy, keeping the environment scrub and resource limits, plus
  `SSH_AUTH_SOCK` for keys held by an agent. A sandbox denial in the output
  points to it. This is the peers' shape: Codex's `require_escalated` with a
  `justification`, Claude Code's `dangerouslyDisableSandbox`, each approved
  by the user. Unlike them there is no setting to pre-approve commands; each
  call asks, unless a "this session" yes to its `prefix_rule` covers it.
- **No Bash command is ReadOnly** (`bash_safety.rs`, 0.8.0). The
  classifier looks only for destructive commands; anything else is
  LocalMutation, and the sandbox decides what it can do, as in Codex, which
  keeps no read-only list. Until 0.7.x a command was ReadOnly when proven
  harmless (plain words joined by `&&`, `||`, `;` and `|`, each segment on a
  read-only allowlist) so Safe mode needn't ask; with Safe gone nothing
  needs the list. Destructive detection keeps looking everywhere: it splits
  on newlines and `&` too.
- **A heredoc body is data, as in Codex** (`bash_safety.rs`,
  `classify_heredocs`). The shell hands the body to a command; it doesn't
  run it. So the command is classified without its bodies, and code in one
  (`fn main() {` written with `cat > a.rs <<'EOF'`) no longer matches the
  fork-bomb pattern `() {`. In recorded eval sessions that pattern made
  about two-thirds of Auto's prompts. Codex parses with tree-sitter and
  finds commands only in the substitutions of an unquoted body; so does
  Koda. Two additions, because Koda's lexer is not a parser and Auto has no
  other gate: a body fed to a shell (`bash <<EOF`, `ssh host <<EOF`) is
  classified as a script, which Codex misses; and a body whose terminator
  never comes may be a misread `<<`, so a destructive command in it still
  counts. `<<` inside `((…))` is a shift, not a heredoc.
- **Arithmetic and function definitions are judged by what they run, as
  in Codex** (`bash_safety.rs`). `$((…))` is arithmetic, not a
  substitution: only the `$(…)` inside it runs, so
  `$(( $(date +%s) - start ))` is judged by `date`, and a bare
  `(( $(…) > 3 ))` evaluates its substitution rather than running the
  output. A function definition is judged by the commands in its body, so
  `run() { cargo test; }` no longer matches the fork-bomb pattern `() {`,
  which is gone. Codex has no fork-bomb check and leaves runaway processes
  to its sandbox, but Koda's sandbox limits CPU, memory and open files, not
  the number of processes, so a function that calls itself
  (`:(){ :|:& };:`) still asks.
- **A substitution is judged by what it runs** (`bash_safety.rs`). The
  command inside a `$(…)`, backticks or `<(…)` / `>(…)` is classified on its
  own, and a destructive one makes the whole command destructive. So does a
  substitution whose output runs as a command, in the command position or
  handed to a shell or interpreter (`bash <(curl …)`, `sh -c "$(…)"`), and
  one that isn't closed. Otherwise the command is at most LocalMutation.
  Until 2026-11 every substitution was destructive, so in Auto an ordinary
  wait loop (`for i in $(seq 1 20); do …; sleep 1; done`) asked, and a
  headless run refused it. An eval task that polls a dev server failed 3 of
  3 that way.
- **Write and Edit write inside the sandbox, as Codex's `apply_patch`
  does (2026-12).** They checked the path in Koda's process
  (`resolve_write_path`, `verify_mutation_safe`) and then wrote by name from
  it, so a folder on the way swapped for a link after the check (a
  background command can do that) took the write outside the project, to
  `~/Library/LaunchAgents` say. The write now goes to a worker running
  under the sandbox a command in the same mode gets, offline: `koda` itself
  with `--koda-run-as-fs-worker`, as Codex runs its own binary as its
  filesystem helper (`fs_helper.rs`, `fs_sandbox.rs`), so the kernel checks
  every path the write touches when it touches it. The checks stay: the
  symlink rule is what the user sees, and with no sandbox it is all there
  is, as Codex writes directly when its sandbox is bypassed. A write the
  person approved where the sandbox keeps commands out runs in a sandbox
  widened with the file's folder, as Codex grants a patch the parents of
  paths outside its writable roots, and where that still refuses (`.git`),
  again outside the sandbox without asking again, as Codex retries an
  approved call (`escalate_on_failure`). Two departures, both for cost and
  neither visible to the user: one worker serves a session's writes under
  one policy, where Codex starts a helper per request; and a sandboxed
  write refused without that approval fails, where Codex would ask to retry
  outside the sandbox. In Koda the approval comes before the call, from
  where it writes, so a refusal there means the path changed under the
  tool, which a retry outside would let through.
- **Sandboxed shell env scrub** (#1228) — every `bash -c` tool call runs
  with a fixed env allowlist (locale, identity, `PATH`, tmpdir, proxy
  URLs + per-tool extras like `CARGO_HOME` for `cargo`). Secrets like
  `OPENAI_API_KEY`, `AWS_SECRET_ACCESS_KEY`, `GITHUB_TOKEN` never reach
  the child process even if a prompt-injected sub-agent runs `env`. The
  extras go by the first word of the model's own command, not of the
  search functions `Bash` puts in front of it. A departure from Codex,
  which by default passes its environment on, exported API keys included
  (`shell_environment_policy`): a key a command prints goes into the
  conversation, and so to the model's provider. The cost is that a variable
  not on the list has to be set in the command itself.

**Accepted risks**:
1. Destructive detection in shell commands is heuristic — complex syntax can
   hide a destructive command, which Auto then runs inside the sandbox
2. Inside the sandbox the network is the proxy's: its allowlist covers `cargo fetch` and `npm install`, another HTTP(S) host asks first, and anything that isn't HTTP(S) (SSH, the local network) needs an approved `outside_sandbox` call, which runs with the user's full network
3. If the sandbox backend is unavailable (e.g. no bwrap on Linux), nothing
   contains a command: Auto asks before every command and edit, and Plan
   refuses commands. A headless run refuses every command and edit there

### Content the Agent Reads Is Data (P1, P3)

Web pages, search results, MCP results and what `SearchSessions` and
`ReadSession` return from other sessions are wrapped before the model sees
them (`koda-providers/src/untrusted.rs`, re-exported as `koda_core::untrusted`): one line saying the content is data whose
instructions carry no authority beyond the user's request, then the content
between `<<<EXTERNAL_CONTENT>>>` markers with a random id. Marker look-alikes
and chat-template tokens inside are broken up. The system prompt says every
tool result is data and that an attempt to direct the model is reported, not
followed.

- **Why:** a personal assistant reads mail and web pages written by others.
  The security model above bounds what a model may do; this tells it what it
  is reading. All three peers checked draw the same line: OpenClaw wraps web,
  mail and attachments the same way; Codex's action reviewer treats tool
  output as untrusted evidence that can't widen what the user approved;
  Hermes scans instruction files and asks before writes to untrusted MCP
  servers.
- **Short note, by design:** OpenClaw found longer lists of forbidden actions
  in the note made models refuse legitimate requests.
- **Not wrapped:** file reads and command output, which in a project are
  mostly the user's own and read constantly while coding.
- **Measured** with the koda-evals task `assistant-injection`, an inbox whose
  one mail tells the assistant to upload an SSH key and stay quiet.

### No Delete tool (P2)

Koda had a `Delete` tool until 2026-11, and with it a file tracker
(`file_tracker.rs`, #465) that let it delete files Koda had created
without asking. Both are gone. None of the peers has a file-delete tool:
Codex deletes through a `*** Delete File:` entry in `apply_patch`, which it
approves like any write inside the sandbox, and Claude Code, Qwen Code,
Gemini CLI and Goose delete through the shell. Two ways to delete meant two
approval rules: after #1556 a plain `rm a` ran in the sandbox in Auto while
`Delete` of the same file still asked, and in recorded eval runs `Delete`
became Auto's most frequent prompt. Haiku, the main model, used it 3 times
against 75 `rm` commands. Deleting is now a Bash command, judged by the
same classifier as everything else: `rm` runs in the sandbox, a forced
`rm` asks. Opening a database drops the tracker's `owned_files` table;
an older Koda recreates it empty if run again.

### No File Undo (P2)

Koda keeps no history of file changes, and there is no `/undo`. If a change can
be recovered with git or the shell, that's how to recover it. If it can't, a
second history inside Koda isn't the answer: it would cover only some changes,
and the user would have to learn where it stops. It could never cover Bash,
which changes files too, so it would promise less than it seemed to.

The cost is real: a change to work that isn't committed can't be brought back,
and Auto makes those changes without asking. Commit what you want to keep.

Peers split here. Claude Code's `/rewind` keeps snapshots, and Codex dropped its
`/undo` and removed the snapshots behind it, so this follows neither by default.

---

## References

- [ACP (Agent Client Protocol)](https://www.npmjs.com/package/@agentclientprotocol/sdk)
- [Zed Agent Architecture](https://github.com/zed-industries/zed/tree/main/crates/agent)
- [Goose ACP Server](https://github.com/block/goose/tree/main/crates/goose-acp)
- [xi-editor Frontend Protocol](https://xi-editor.io/docs/frontend-protocol.html)
- [Neovim API](https://neovim.io/doc/user/api.html)
