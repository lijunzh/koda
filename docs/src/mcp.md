# MCP servers

Koda can use tools from **MCP servers**: a browser, a database, Slack, an internal API.
Add them from a terminal:

```text
# A server Koda starts as a program (stdio)
koda mcp add playwright -- npx -y @playwright/mcp

# A server over HTTP, whose token is in $MY_API_TOKEN
koda mcp add my-api --url https://api.example.com/mcp --bearer-token-env-var MY_API_TOKEN

koda mcp list
koda mcp remove playwright
```

Every new thread starts them. An open one takes a change after `/mcp reconnect`. `/mcp`
shows each server's state and tools, and `/mcp verbose` its settings too.

A tool shows up as `<server>__<tool>`, such as `playwright__navigate`. A server's name is
letters, digits, `-` and `_`, without `__`. Models take only those characters, and 64 of
them, in a tool's name. A tool with another name shows up with `_` for the rest or cut
short, and a few letters and digits at its end: `files.read` as `files_read_3f2a91c0`. In
settings and [agents' lists](./agents.md), write its own name.

## Settings

Servers are tables in [`config.toml`](./config-sample.md), which `koda mcp` writes and you
can edit:

| Setting | What it does |
|---|---|
| `command`, `args` | A stdio server's program |
| `cwd` | The folder a stdio server starts in; the thread's folder if you leave it out |
| `url`, `http_headers` | An HTTP server's address, and headers for every request |
| `env`, `env_vars` | A stdio server's [environment](#a-servers-environment) |
| `bearer_token_env_var` | The name of the variable that holds an HTTP server's token |
| `scopes` | What `koda mcp login` asks for |
| `enabled_tools`, `disabled_tools` | Only these tools, and never these. A tool in both isn't offered |
| `required` | `true`: a thread doesn't start without this server |
| `startup_timeout_sec`, `tool_timeout_sec` | How long it may take to start (30), and to answer a call or give a resource (120) |
| `tool_input_schema_max_bytes`, `omit_tools_from` | For servers with many or large tools ([below](#many-tools)) |

### A server's environment

A stdio server doesn't inherit Koda's environment. It gets the basics (`HOME`, `PATH`,
`SHELL`, `USER`, the locale, `TERM`, `TMPDIR`, `TZ`), the variables that name extra
certificate files, and what its settings give it:

```toml
[mcp_servers.github]
command = "github-mcp"
env = { LOG_LEVEL = "info" }     # set to this value
env_vars = ["GITHUB_TOKEN"]      # passed on from Koda's environment
```

Write only names in `env_vars`, never values. A server that needs your proxy or your SSH
agent needs `HTTPS_PROXY` or `SSH_AUTH_SOCK` there. Koda's environment is [that of whatever
started its server](./background-server.md#things-to-know), so a variable from one shell
may not be there; use `env` then. A key saved with `/key` isn't passed on.

### Signing in with OAuth

A hosted server that signs you in through a browser (Notion, Linear, Sentry and others)
takes `koda mcp login`:

```bash
koda mcp add notion --url https://mcp.notion.com/mcp
koda mcp login notion
```

Koda opens the sign-in page and stores the tokens in `~/.config/koda/mcp_oauth/`, readable
by you only and blocked to the model's commands. By default it asks for every scope the
server offers; `--scopes read,search` asks for fewer.

`koda mcp logout notion` forgets the tokens. To withdraw the access itself, remove Koda in
the service's own settings.

## Which tools ask

An MCP tool runs in its server, outside Koda's sandbox. So what the server says about the
tool decides:

| The server marks the tool | Auto | Plan |
|---------------------------|------|------|
| `readOnlyHint: true` | runs | runs |
| `destructiveHint: false` and `openWorldHint: false` | runs | refused |
| anything else, or nothing | asks | refused |

`koda exec` refuses one that would ask.

## Security note

**Koda's sandbox doesn't cover MCP servers.** A stdio server is a program Koda starts on
your machine as each thread opens, and it runs with your access. What Koda asks about is
a tool call, not what the server does by itself. Add only servers you would install and
run yourself.

- **What a server tells the model** is untrusted. Its tools' results are marked as [data,
  not instructions](./tools.md#external-content). Its tools' descriptions, which `/mcp
  verbose` shows, and any `instructions` it sends reach the model as they are, under its
  name.
- **An HTTP server's address can't be** `localhost`, a private IP address, or a name that
  ends in `.local` or `.internal`. Koda refuses to connect.
- **A redirect** to another host fails, so a token never goes there. Use `https://`: over
  `http://` a token travels in the open.

## Resources

A server can offer resources: an issue, a schema, a document. In the terminal, mention one
with `@server:uri`, and Koda sends it with your message:

```text
> suggest a fix for @github:issue://123
```

Typing `@` lists what the connected servers offer. The model can list and read resources
too.

## When a server asks you

A server may ask for something in the middle of a call: a few fields to fill in, or a page
to visit. Koda shows the question; `Esc` declines it, and the tool goes on without an
answer. In `koda exec` it is always declined.

## Many tools

Every tool a server offers costs context. On current Claude models the model finds MCP
tools when it needs them, so they cost little. Other models get every tool up front; use
`enabled_tools` to send fewer.

A tool whose input schema is over 5,000 bytes is shortened (`tool_input_schema_max_bytes`).
`omit_tools_from = ["deferred"]` sends a server's tools up front on Claude, too.

## Servers for one run

`--mcp-config` adds servers for one run, without saving them. It takes a JSON file or the
JSON itself, in the format of `.mcp.json` files:

```bash
koda exec "Anything in my inbox?" --mcp-config '{"mcpServers": {
  "mail":  {"command": "mail-mcp", "args": ["--read-only"], "envVars": ["MAIL_TOKEN"]},
  "notes": {"type": "http", "url": "https://notes.example.com/mcp"}
}}'
```

A server here replaces a saved one of the same name for this run. A value Koda can't use
stops the start; a field it doesn't know is ignored. Koda doesn't read a project's
`.mcp.json` by itself.

## If something doesn't work

| Problem | What to do |
|---------|-----|
| A server shows **failed** in `/mcp` | It gives the reason, with the last lines the server wrote to stderr; the rest is in [Koda's log](./troubleshooting.md). Check it with `koda mcp get <name>`, then `/mcp reconnect` |
| It stopped in the middle of a thread | `/mcp` shows it as failed. `/mcp reconnect` starts it again |
| A new server isn't there | An open thread takes it after `/mcp reconnect` |
| It starts too slowly | Raise `startup_timeout_sec` |
| It misses a token from your shell | Name the variable in [`env_vars`](#a-servers-environment) |
| It answers 401 | Run `koda mcp login <name>`, or check its bearer token |
| It is on `localhost` or a private address | Run it as a stdio server instead |
