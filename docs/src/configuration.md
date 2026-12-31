# Configuration

Settings are in `~/.config/koda/config.toml`. You rarely write it by hand: `/model`, `/provider`,
`koda mcp add` and the desktop app save their changes there. [Sample
config.toml](./config-sample.md) has every setting with its default.

## Precedence

The first of these that sets something wins:

1. **A flag,** such as `--model` or `--mode`
2. **`-c key=value`,** for one run
3. **The agent's file,** if you run as an [agent](./agents.md). But its `model` and `provider`
   give way to a `model_provider` in `config.toml`, unless that is the agent's own provider
   and its file names a `base_url`: the agent then runs there, on its own `model`
4. **`config.toml`**
5. **Koda's defaults**

`-c` takes any key of the file, and saves nothing:

```bash
koda exec -c model_reasoning_effort=high "review auth.rs"
koda -c model_providers.lm-studio.base_url=http://127.0.0.1:1234/v1
```

API keys are never in the file. They come from the [environment](./environment.md#api-keys) or
from `/key`.

## How the file is read

- **An edit applies to the next thread,** but for `[folder_access]` and `[mac_apps]`, which apply
  to the next thing any thread does. `/mcp reconnect` takes changes to MCP servers into an
  open one. Five settings wait for Koda's server to start again (`koda serve --stop`): `agent`,
  `log_dir`, `approval_wait_timeout_secs`, `thread_unload_delay_secs` and `shutdown_grace_secs`.
- **A file that isn't valid stops Koda,** and it says where the mistake is.
- **A key Koda doesn't know** is named in a warning and ignored. In `-c` it stops the run.
- **Koda keeps your comments** when it writes the file, but for those between the entries of
  `[folder_access]`, and makes it readable only by you. If you
  create it yourself and put a token in it, do the same: `chmod 600`.

## Files

Everything of yours is in `~/.config/koda/`:

| Path | Content |
|------|---------|
| `config.toml` | Your settings |
| `AGENTS.md` | Your [instructions](./memory.md) for every project |
| `agents/`, `skills/` | Your [agents](./agents.md) and [skills](./skills.md). Koda writes its own skills to `skills/.system/` |
| `db/koda.db` | Threads and saved API keys |
| `db/logs_1.db` | [The log](./troubleshooting.md#the-log) |
| `history.jsonl` | What you typed, in the TUI and the app. The TUI keeps the newest 500 entries |
| `mcp_oauth/` | [Sign-ins](./mcp.md#signing-in-with-oauth) to MCP servers |
| `serve/` | The [background server](./background-server.md)'s socket and log |
| `dictation/` | The model for [dictation](./desktop-conversation.md#dictating-a-prompt), once you agreed to the download |
| `feedback/` | Reports that [`/feedback`](./commands.md#feedback) saved |
| `reader/` | The small program that reads [the Mac's apps](./mac-apps.md), once you opened **Settings > Mac apps** |
| `worktrees/` | [Worktrees](./threads.md#a-thread-in-its-own-worktree) Koda made |

A project can have its own `AGENTS.md`, `.koda/agents/` and `.koda/skills/`.

## Limiting what a turn spends

`turn_token_budget` is the most tokens one turn may use, sub-agents and compaction included. It
is meant for runs nobody watches:

```bash
koda exec -c turn_token_budget=200000 "…"
```

- **What counts:** input that isn't read from the provider's cache, and output. LM Studio doesn't
  report its cache, so there the whole prompt counts each time.
- **Near the limit,** the model is told to wrap up.
- **At the limit,** the turn stops after the call that reached it, so it can go over by that one
  call, and by what running sub-agents use. `koda exec` then exits with 1. What was done stays,
  and a follow-up starts with a new budget.

The smallest budget is 20,000.
