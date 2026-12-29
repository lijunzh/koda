# Privacy & data

Koda has **no telemetry**. It collects no usage data, crash reports or analytics.

## What leaves your machine

- **To the provider you chose:** the conversation, with the files, command output and web
  pages in it, and the events, emails and messages it read if you let it read [the Mac's
  calendar, mail and messages](./mac-apps.md). With a
  local model, that stays on your machine.
- **To sites and MCP servers,** when the model calls `WebFetch`, `WebSearch` or an MCP tool, or
  a command reaches the network.
- **To crates.io,** to see whether a newer Koda is out, and with an Anthropic key to
  Anthropic, for its newest models. `koda --oss` downloads its model from Hugging Face, and so
  does the desktop app the one for [dictation](./desktop-conversation.md#dictating-a-prompt),
  once you agree.

Two things you may not expect:

- **The model can read your other threads** (`SearchThreads`, `ReadThread`). So a thread on
  a hosted provider can send there what was said in one on a local model. Threads in a
  [project](./projects.md#what-other-threads-can-read) are closed to those outside it, unless
  you open it. To close a folder to the model, make it a [private
  folder](./private-folders.md), and see there what that doesn't cover.
- **`[memories] generate_memories`,** off by default, sends the text of earlier threads to the
  provider of the current one ([Memory from past
  threads](./memory.md#memory-from-past-threads)).

To see each request, write it to [a log file](./troubleshooting.md#the-log):
`RUST_LOG=koda_providers=trace koda -c log_dir=logs`.

## What stays on your machine

What you say when you dictate a prompt is turned into text on your Mac, and Koda keeps no
recording of it.

Everything Koda keeps is in `~/.config/koda` ([the files](./configuration.md#files)). Threads
and saved API keys are in one SQLite database, `db/koda.db`, which only you can read. Settings are
in `config.toml`, without API keys. The desktop app has a folder of its own,
`~/Library/Application Support/Koda`, for its settings and what its
[Browser](./desktop-conversation.md#what-the-browser-keeps) saves.

## Deleting it

`/resume delete <id>` deletes one of this project's threads, though not the one you are in, or an
archived one until you bring it back. Its text is erased from the database; in one of more than
128 MB, scraps can stay until something is written over them. What you typed stays in
`history.jsonl`, and what a scheduled job found with the job. Its lines in the log go within ten
days. **Settings > API
keys** in the desktop app deletes a single key.

For the rest, close the desktop app and every Koda window, or they start the server again. Run
`koda serve --stop`, then what you need of these. There is no copy elsewhere, so they can't be
undone:

| What goes | Command |
|---|---|
| Every thread, and the saved API keys | `rm ~/.config/koda/db/koda.db*` |
| The log | `rm ~/.config/koda/db/logs_1.db*` |
| Log files, if you had them written to `logs` | `rm -r ~/.config/koda/logs` |
| Summaries of past threads, if you turned them on | `rm ~/.config/koda/db/memories_1.db*` |
| What you typed, in the TUI and the app | `rm ~/.config/koda/history.jsonl` |
| Images you pasted into the app | `rm -r "$TMPDIR/koda-app-pasted"` |
| Reports that `/feedback` saved | `rm -r ~/.config/koda/feedback` |
| Sign-ins to MCP servers | `rm -r ~/.config/koda/mcp_oauth` |
| The model for dictation, which the app then asks to download again | `rm -r ~/.config/koda/dictation` |
| The desktop app's settings and saved cookies | `rm -r ~/Library/"Application Support"/Koda` |
