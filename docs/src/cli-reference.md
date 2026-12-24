# CLI reference

`koda` opens the TUI, `koda "prompt"` opens it with a first prompt, and
`koda exec "prompt"` runs one prompt, prints the reply and exits.

This is what `koda --help` prints. `koda <command> --help` has each command's
own.

```text
{{#include ../../koda-cli/tests/snapshots/help.snap}}
```

## Commands

| Command | Also takes | More |
|---|---|---|
| `koda exec [PROMPT]` | `--json`, `--json-deltas`, `-o`/`--output-last-message FILE`, `--output-schema FILE`; `-` or no prompt reads stdin, and beside a prompt what is piped in [goes with it](./headless.md) | [Headless mode](./headless.md) |
| `koda exec resume`, `koda exec fork` | A session's ID or its start; `resume` also takes `--last` | [Headless mode](./headless.md#resuming-and-forking) |
| `koda resume`, `koda fork` | A session's ID or its start, or `--last`; with neither, a list opens | [Sessions](./sessions.md) |
| `koda archive`, `koda unarchive` | A session's ID or its start | [Archiving](./sessions.md#archiving-a-session) |
| `koda mcp list`, `get`, `add`, `remove`, `login`, `logout` | `add`: `--env KEY=VALUE`, `--url URL`, `--bearer-token-env-var VAR`; `list` and `get`: `--json`; `login`: `--scopes` | [MCP servers](./mcp.md) |
| `koda serve` | `--stdio`, `--listen URL`, `--start`, `--running-turns wait\|stop`, `--stop`, `--managed`, `--install`, `--uninstall` | [The background server](./background-server.md), [Koda as a server](./serve.md) |
| `koda app` | | [The desktop app](./desktop-app.md) |

## Which command takes which flag

- **`koda`, `exec`, `resume` and `fork`** take the flags above, but `exec` not
  `--no-daemon` or `--remote`, since it runs without the server. A resumed
  session keeps its provider, so `--provider` changes nothing there, and
  `--worktree` is refused.
- **`koda serve`** takes the ones that set a config value, not `--model`,
  `--provider`, `--base-url` or `--resume`: its client names each session's
  model.
- **`archive`, `unarchive`, `mcp` and `app`** take `-c`, and the first two
  `--no-daemon` and `--remote`.
- **`-C DIR` goes before** `archive`, `unarchive` and `mcp`: `koda -C ~/src/app
  mcp list`.
- **A flag before `exec`** carries over to it. One before a command that can't
  use it is an error, but before `app` it is ignored.

## Notes

- **`--model`** with an alias (`claude-sonnet`) picks the provider too. A model
  ID goes to the provider in use as it is, so name that as well:
  `-m claude-sonnet-5-6 --provider anthropic`. See [Model
  aliases](./providers.md#model-aliases).
- **`--reasoning-effort`:** without it, a Claude model runs at its own default:
  `medium` for Fable 5.2 and the 5.5 and 5.6 models, `high` for older Fables and
  the 5.0 models. A level the model doesn't take is refused.
- **A flag beats `-c`,** and `-c` beats `config.toml`, for the same setting
  ([Configuration](./configuration.md#precedence)). Neither is saved.
