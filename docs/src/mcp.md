# MCP servers (Model Context Protocol)

Koda can connect to external **MCP servers** as a client, expanding its toolset
with anything exposed over the MCP protocol — Playwright for browser automation,
database drivers, Slack, internal APIs, and more.

## Quick start

Servers are managed from a terminal with `koda mcp`, as Codex's are with
`codex mcp`. Every new session starts the stored servers; an open TUI session
takes a change on `/mcp reconnect`.

```text
# Add a stdio server (Koda starts the command)
koda mcp add playwright -- npx -y @playwright/mcp

# Add a stdio server with environment variables
koda mcp add db-tools --env DSN=postgresql://localhost/mydb -- uvx koda-db

# Add an HTTP server whose bearer token is in $MY_API_TOKEN
koda mcp add my-api --url https://api.example.com/mcp --bearer-token-env-var MY_API_TOKEN

# List the stored servers, or show one (both take --json)
koda mcp list
koda mcp get playwright

# Remove a server
koda mcp remove playwright
```

In the TUI:

```text
/mcp              # this session's servers, their status and tools
/mcp verbose      # the same, with each server's config and tool descriptions
/mcp reconnect    # take added, removed and changed servers; retry failed ones
```

## `koda mcp`

`koda mcp add <name> -- <command> [args...]` adds a **stdio** server: Koda
spawns `<command>` with the arguments and talks to it over stdin/stdout.
`--env KEY=VALUE` (repeatable) sets environment variables for it.

`koda mcp add <name> --url <url>` adds an **HTTP** server (MCP Streamable
HTTP). `--bearer-token-env-var <VAR>` names the environment variable holding
its bearer token.

Adding a name that exists replaces that server. `list` hides environment
values (`KEY=*****`); `--json` shows the stored config.

**Name rules:** letters, digits, hyphens, and underscores only (`[a-zA-Z0-9_-]`).
Double-underscore (`__`) is reserved as Koda's internal tool-routing separator
and is not allowed.

### A server's environment

A stdio server doesn't inherit Koda's environment. As in Codex, it gets
`HOME`, `PATH`, `SHELL`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`
and `TZ`; the variables that name a file of extra certificate authorities
(`SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`, `CURL_CA_BUNDLE`,
`NODE_EXTRA_CA_CERTS`, `GIT_SSL_CAINFO`, `CARGO_HTTP_CAINFO`, `PIP_CERT`,
`BUNDLE_SSL_CA_CERT` and `NPM_CONFIG_CAFILE`); and what its config gives it:

```toml
[mcp_servers.github]
command = "github-mcp"
env = { LOG_LEVEL = "info" }     # set to this value
env_vars = ["GITHUB_TOKEN"]      # passed on from Koda's environment
```

`env_vars` keeps a secret out of the file. Name there anything else the server
reads from your shell: a token, `HTTPS_PROXY`, `SSH_AUTH_SOCK`,
`XDG_CONFIG_HOME`, or `DISPLAY` for one that opens a window on Linux. Codex's
table form, `{ name = "GITHUB_TOKEN" }`, works too, but not its
`source = "remote"`.

The value is the one in the environment of Koda's server, which is [that of
whatever started it](./background-server.md#things-to-know): one that launchd
or the desktop app started has almost nothing from your shell. A variable not
set there is left out, with a warning in Koda's log. A key saved with `/key`
isn't in the environment, so it isn't passed on. Set these with `env`.

### Bearer tokens

The token stays in the environment: Koda stores only the variable's name, as
Codex's `bearer_token_env_var` does, and reads it when the server starts. A
named variable that isn't set fails the server with that reason. Tokens stored
by Koda 0.6 (`/mcp add-http --token`) aren't read; Koda logs a warning for
such a server (see [Upgrading to 0.7](./upgrading-0.7.md#projects-and-agents)).

### Signing in with OAuth

A hosted server that signs you in through a browser (Notion, Linear, Sentry
and others) takes `koda mcp login`, as `codex mcp login` does:

```bash
koda mcp add notion --url https://mcp.notion.com/mcp
koda mcp login notion
```

Koda finds the server's authorization server, registers itself as a client
where the server allows it, and opens the sign-in page; if no browser opens,
it prints the address. When you approve, the browser comes back to a
one-time listener on `127.0.0.1` and Koda stores the tokens in
`~/.config/koda/mcp_oauth/<name>-<hash>.json`, readable by you only and
blocked to the model's commands, as the API keys are. The sign-in is the
server's at its address, as in Codex: change a server's `url`, or reuse its
name for another, and it needs signing in again. Later connections send the
access token and refresh it when it expires. Open sessions reconnect to their
servers once you're signed in.

By default Koda asks for every scope the server advertises, as Codex does.
To ask for fewer, name them: `koda mcp login notion --scopes read,search`, or
put `scopes = ["read", "search"]` in the server's `[mcp_servers.<name>]`
table. `--scopes` wins over the table. The server's docs say what each scope
allows.

`koda mcp logout <name>` forgets the tokens. It doesn't withdraw the access
at the service: to do that, remove Koda in the service's own settings.
`koda mcp list` shows each HTTP server's auth: `OAuth`, `Bearer token`, or `-`
for neither. A server that answers 401 fails with "run `koda mcp login
<name>`", which `koda exec` prints on stderr, `/mcp` shows, and the model is
told when it asks for the server. A configured bearer token wins over a
sign-in. Over the protocol, `mcpServer/oauth/login` answers with the page to
open and sends `mcpServer/oauthLogin/completed` when the browser comes back.

> **Security note:** Bearer tokens sent over plaintext `http://` are logged as
> a warning. Use `https://` in production. Koda also refuses a server URL
> whose host is `localhost` or an address that isn't public (SSRF protection;
> the list is in [Fetching pages](./tools.md#fetching-pages)), and follows only same-origin
> `307`/`308` redirects. A redirect to another host, port or scheme fails the
> connection instead of sending the token and custom headers there.

## `/mcp` in the TUI

`/mcp` lists the session's servers: connected, starting, failed (with the
reason) or not started, each with its tools. `/mcp verbose` adds the server's
command or URL and what each tool does. The status bar's `⚡connected/total`
pill follows the servers as they start.

`/mcp reconnect` has the open session take the stored servers again: it starts
servers added with `koda mcp add`, stops removed ones, restarts changed ones,
and retries ones that failed. During a turn, the turn keeps its servers and
the change applies when it ends. Codex's TUI has no reconnect; it gets fresh
servers from a new chat (`/new`).

`/mcp add` and `/mcp remove` print the `koda mcp` command to run.

## Servers that ask you for input

A server may stop in the middle of a tool call to ask you something
(MCP's elicitation): a form of a few fields, or a page to visit. Koda tells
every server it can do both, as Codex and Claude Code do.

In the TUI the question dialog asks the form's fields one at a time, in
the order of their names: type a value and press Enter. A choice or a yes/no
shows numbered options; an empty answer takes the field's default or skips a
field that isn't required. For a page, visit it and press Enter. `Esc`
cancels a form and declines a page, as in Codex, and the tool goes on without
your answer; stopping the turn cancels either. `koda exec` has nobody to ask, so it declines. Over
the protocol the request is `mcpServer/elicitation/request` (Codex's name),
answered with `accept` and the fields' values, `decline` or `cancel`.

## Tool naming

MCP tools appear in Koda's tool registry as `<server>__<tool>`. For example,
a tool named `navigate` on the `playwright` server becomes `playwright__navigate`.

The model can call these tools directly. No extra configuration is required.

## Which tools ask

An MCP tool runs in its server, outside Koda's sandbox, so its server's
annotations decide whether it asks, as in Codex:

| The server marks the tool | Auto | Plan |
|---------------------------|------|------|
| `readOnlyHint: true` | ✅ runs | ✅ runs |
| `destructiveHint: false` and `openWorldHint: false` | ✅ runs | ❌ refused |
| `destructiveHint: true` | ⏸ asks | ❌ refused |
| anything else, no annotations included | ⏸ asks | ❌ refused |

"This session" on the question covers the same call again. `koda exec`
refuses a tool that would ask, as Codex's `exec` does.

## Resources

A server can offer resources: an issue, a schema, a document. Mention one
with `@server:uri`, as in Claude Code, and Koda reads it and sends it with
your message:

```text
> suggest a fix for @github:issue://123
> compare @postgres:schema://users with @docs:file://database/user-model
```

Typing `@` lists the connected servers' resources after skills and files,
matched on the URI and the resource's name. A resource's text is sent marked
as data, as a tool's result is, cut at 100,000 characters; an image is sent
as an image; other binary content is named, not sent. MCP Apps pages
(`ui://`) aren't listed. A mention whose server isn't one of the session's
connected servers, or whose part after the colon has no `://`, is read as a
file path.

The model can reach resources too, with Codex's three tools, offered
whenever the session has an MCP server: `ListMcpResources` lists them,
`ListMcpResourceTemplates` lists the URI templates that take parameters, and
`ReadMcpResource` reads one by server and URI. All three are read-only, so
they run without asking in every mode; what they read is marked as the
server's, as a tool result is.

## Tool filtering

A server's stored config can limit which tools it exposes. No command sets
these fields yet; a client sets them with `config/batchWrite` at
`mcp_servers.<name>`, in Codex's shape:

```json
{
  "command": "npx",
  "args": ["-y", "@playwright/mcp"],
  "enabled_tools": ["navigate", "click", "screenshot"]
}
```

`enabled_tools` is an allowlist; `disabled_tools` is a denylist. If both are
set, `enabled_tools` wins.

## Large tool lists

Every tool a server offers reaches the model, which costs context on every
turn. Koda keeps that in check as Codex does:

- **A Claude model finds MCP tools on demand.** On Claude Haiku, Sonnet and
  Opus 4.5 and later, and every Claude 5 model, MCP tools go behind the Claude
  API's [tool search](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-search-tool):
  the model sees Koda's own tools and a search tool, and loads an MCP tool's
  definition when a task needs it. The system prompt names the servers whose
  tools it can search for. Any other model, local ones included, gets every
  tool up front, as Codex's models without tool search do.
- **A large input schema is shrunk.** Past 5,000 bytes, Codex's limit, a
  tool's input schema loses, in order and only while it's still too big: its
  inner descriptions, its `$defs`, objects nested three levels or deeper, and
  `anyOf` / `oneOf` / `allOf`. Its top-level arguments always stay.

Two per-server settings, Codex's:

| Setting | Default | What it does |
|---------|---------|--------------|
| `omit_tools_from` | none | `["deferred"]` sends this server's tools up front even to a model with tool search, for a few tools the model needs often |
| `tool_input_schema_max_bytes` | 5000 | The size, in bytes of compact JSON, past which a tool's input schema is shrunk |

## Transport reference

| Transport | How it works | When to use |
|-----------|-------------|-------------|
| `stdio`   | Koda spawns a child process and communicates over stdin/stdout | Local tools, CLI-wrapped servers |
| `http`    | Koda connects to a running HTTP endpoint (MCP 2025-03-26 spec) | Remote or shared servers, cloud APIs |

Both transports start with the `initialize` handshake and offer MCP
2025-11-25. Servers on an older version (back to 2024-11-05) answer with
their own and Koda uses it. Koda doesn't use the stateless
`server/discover` lifecycle from MCP 2026-07-28 yet.

## Timeouts

| Setting | Default | Description |
|---------|---------|-------------|
| `startup_timeout_sec` | 30 s | Time allowed for the server to respond to `initialize` |
| `tool_timeout_sec` | 120 s | Time allowed for a single tool call to complete, not counting the time you take to answer a form the server shows |

## Persistence

Servers live in `~/.config/koda/config.toml` as `[mcp_servers.<name>]`
tables, as in Codex's `config.toml`. `koda mcp add` and `koda mcp remove`
write them there, keeping the file's comments, and you can edit them by
hand; every new session reads the file, and `/mcp reconnect` brings open
sessions in line. `/mcp verbose` names the file each server comes from. A
server Koda can't start (both a `command` and a `url`, say) is reported at
startup and skipped. Servers that earlier versions stored in the database
move into the file on the first start.

An HTTP server's table can also carry `http_headers`, sent with every
request, as Codex's does:

```toml
[mcp_servers.docs]
url = "https://mcp.example.com/mcp"
bearer_token_env_var = "DOCS_MCP_TOKEN"
http_headers = { "X-Team" = "platform" }
```

## Startup

Each session starts its servers in the background when it opens, as Codex
does. A turn waits for any server still starting (each for up to its
`startup_timeout_sec`), so its tools include every server that connects. A
server whose config has `required: true` must start: opening the session fails
when it doesn't, so `koda exec` exits with the reason. Clients follow each
startup through the `mcpServer/startupStatus/updated` notification.

## Servers for one run (`--mcp-config`)

`--mcp-config` adds servers for one run, headless or in the TUI, without
saving them. It takes a path to a JSON file, or the JSON itself when the
value starts with `{`, in the shape Claude Code and Qwen Code use:

```json
{"mcpServers": {
  "mail":  {"command": "mail-mcp", "args": ["--read-only"], "env": {"MAIL_DIR": "./mail"}},
  "notes": {"type": "http", "url": "https://notes.example.com/mcp",
            "headers": {"Authorization": "Bearer sk-…"}}
}}
```

```bash
koda exec "Anything in my inbox?" --mcp-config mcp.json
```

- A stdio server takes `command`, and optionally `args`, `env`, `envVars`
  ([`env_vars`](#a-servers-environment)) and `cwd`.
  An HTTP server takes `url`, and optionally `headers`; `type` (`stdio` or
  `http`) is optional. SSE servers aren't supported.
- `startupTimeoutSec`, `toolTimeoutSec`, `enabledTools` and `disabledTools`
  work as in [Timeouts](#timeouts) and [Tool filtering](#tool-filtering).
  Fields Koda doesn't know are ignored.
- The flag is repeatable. A later server wins a name clash, and a flag's
  server replaces a stored one of the same name for this run.
- The servers are this run's `-c mcp_servers.<name>` values, as Codex
  takes a run's servers, so nothing is written to `config.toml`. `/mcp`
  shows them while the run lasts.
- A value Koda can't read or use stops the start with an error, rather
  than running without the servers you asked for.

The caller names these servers for this one run, so they connect without a
prompt, as with Claude Code's and Qwen Code's `--mcp-config`. Koda doesn't
read a project's `.mcp.json`: a file in a repository someone else wrote
would need folder trust first.

## Server-supplied instructions

The MCP spec lets each server return a free-form `instructions` string in
its `initialize` response telling the model how to use it best — for
example, *"Prefer locator-based queries over CSS selectors"* for a
Playwright server, or *"Always use parameterized queries"* for a Postgres
server.

Koda puts every server's instructions once in the system prompt, in a
section after its own, as Claude Code does:

```
# MCP Server Instructions

The following MCP servers have provided instructions for how to use their tools and resources:

## playwright
Prefer locator-based queries over CSS selectors.

## postgres
Always use parameterized queries.
```

Codex makes them the description of the server's tool group (a
`namespace` in OpenAI's Responses API), and when its tools are found on
demand lists them in its tool search's description. The APIs Koda calls
(Anthropic Messages, Chat Completions, Gemini) take a flat list of tools,
with no group to describe, and a Claude model's tool search is the API's
own. The system prompt is the one place the model always sees them, once,
whether a server's tools are listed up front or found on demand.

### What this means for users

- **Zero token cost when no server sends instructions.** The section is
  left out.
- **No config required.** If you've added a server with `koda mcp add`, its
  instructions reach the model the next turn after it connects.
- **Hot-reload friendly.** A server added or removed mid-session, then
  taken with `/mcp reconnect`, reaches the model in the next turn. A turn
  that starts while servers are connecting waits for them, as Codex waits
  for its tool list.
- **A change doesn't cost the conversation's prompt cache on a Claude
  model.** There the section stays as the conversation began with it, and a
  server that connects or goes away later is told to the model in a note
  after your next prompt, with the servers' instructions as they are then.
  The server's tools, and the tools that list and read MCP resources, are
  found through tool search, so the tools sent up front don't change either.
  The one exception is the first server you configure in a session that
  started with none: the search tool joins the tool list then, once. On
  other models a server's tools are listed up front, so a server that
  connects mid-session changes the start of the request.
- **Sub-agents** get the same section, with the same servers' tools.
- **Context:** the Context card counts them under **MCP server
  instructions**.

### What this means for MCP server authors

- The `instructions` field in your `InitializeResult` reaches the model
  verbatim, once per request, under `## <your server's name>`. Treat it
  like a short README aimed at the LLM, and keep it short: it is in every
  request of every session that has your server.
- Each tool's description starts with `[MCP:<server>]`, and the tools are
  named `<server>__<tool>`, so the model can tie the instructions to them.

### Security note

Server-supplied `instructions` are untrusted content from the perspective
of the user's session — they originate from whoever runs the MCP server,
like the tools' own descriptions. Koda passes them through verbatim, under
the server's name, after its own instructions, as Claude Code does. Review
what a server sends (`/mcp`) before granting `Auto` mode.

Tool results get the same treatment: what an MCP tool returns, error text
included, reaches the model between external-content markers with a note
that it is data, not a message from you (see [Tools](tools.md#external-content)).

**Koda's sandbox doesn't cover MCP servers.** A stdio server is a program Koda
starts on your machine as each session opens. It runs with your access, not in
the sandbox. API keys you exported aren't in its
[environment](#a-servers-environment) unless you name them, but it can read
your files, those that hold keys included. What Koda asks about is a tool
call, not what the server does by itself. Add only servers you would install
and run yourself.

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| Server shows **failed** on `/mcp` | Check the command/URL (`koda mcp get <name>`), then `/mcp reconnect` |
| Tools not appearing after `koda mcp add` | An open session takes it on `/mcp reconnect`; a server slower than `startup_timeout_sec` fails — `/mcp reconnect` retries it |
| A stdio server misses a token or setting from your shell | Name the variable in its [`env_vars`](#a-servers-environment), or set it with `env` if Koda's server doesn't have it either (launchd or the desktop app started it) |
| `__` in server name rejected | Use `-` instead: `my-server` not `my__server` |
| HTTP server SSRF error | Private/loopback URLs are blocked — use a public or VPN-accessible URL |
