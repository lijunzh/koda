# Privacy & data

Koda has **no telemetry**. It collects no usage data, crash reports or analytics.

## What leaves your machine

- **To the provider you chose:** the conversation, with the files, command output and web
  pages in it. With a local model, that stays on your machine.
- **To sites and MCP servers,** when the model calls `WebFetch`, `WebSearch` or an MCP tool, or
  a command reaches the network.
- **To crates.io,** to see whether a newer Koda is out, and with an Anthropic key to
  Anthropic, for its newest models. `koda --oss` downloads its model from Hugging Face.

Two things you may not expect:

- **The model can read your other sessions** (`SearchSessions`, `ReadSession`). So a session on
  a hosted provider can send there what was said in one on a local model.
- **`[memories] generate_memories`,** off by default, sends the text of earlier sessions to the
  provider of the current one ([Memory from past
  sessions](./memory.md#memory-from-past-sessions)).

To see each request, write it to [a log file](./troubleshooting.md#the-log):
`RUST_LOG=koda_providers=trace koda -c log_dir=logs`.

## What stays on your machine

Everything Koda keeps is in `~/.config/koda` ([the files](./configuration.md#files)). Sessions
and saved API keys are in one SQLite database, `db/koda.db`, which only you can read. Settings are
in `config.toml`, without API keys. Only what the desktop app's
[Browser](./desktop-conversation.md#what-the-browser-keeps) saves is elsewhere, in
`~/Library/Application Support/Koda`.

## Deleting it

`/resume delete <id>` deletes one of this project's sessions, though not the one you are in, or an
archived one until you bring it back. Its lines in the log go within ten days. For the rest, close
Koda and stop its server first:

```bash
koda serve --stop
rm ~/.config/koda/db/koda.db*       # every session, and the saved API keys
rm ~/.config/koda/db/logs_1.db*     # the log
rm ~/.config/koda/db/memories_1.db* # summaries of past sessions, if you turned them on
rm ~/.config/koda/history.jsonl     # what you typed in the TUI
rm -r ~/.config/koda/feedback       # reports that /feedback saved
rm -r ~/.config/koda/mcp_oauth      # sign-ins to MCP servers
```

There is no copy elsewhere, so this can't be undone. To delete a single API key, use **Settings >
API keys** in the desktop app.
