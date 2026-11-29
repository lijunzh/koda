# Privacy & data

Koda has **zero telemetry**. No usage data, crash reports, or analytics
are collected or transmitted anywhere.

## What stays local

- Conversations are stored **only** on your machine: in your local SQLite
  database, and in the log when you turn it up to debug level
- API keys are stored locally in the same database (file mode 0600)
- Your settings (model choice, provider endpoints, MCP servers) are in
  `~/.config/koda/config.toml`, also readable by you only. It holds no API
  keys
- Koda sends data only to the provider you chose, and to the sites and MCP
  servers its tools reach when the model calls `WebFetch`, `WebSearch` or an
  MCP tool. A page `WebFetch` fetches goes to the provider too, for a
  separate model call to read (Haiku on a Claude model)
- The model can search and read your other sessions (`SearchSessions`,
  `ReadSession`), so a session on a remote provider can send there what an
  earlier session said, one that ran on a local model included. A session
  you mark [confidential](./sessions.md#confidential-sessions) is given
  only to [local models](./sessions.md#what-counts-as-a-local-model) (LM
  Studio, Ollama, vLLM or llama.cpp on your own machine or network); its
  forks and a session that reads it are marked too, its sub-agents run
  only on such a model or its own, and its model saves no notes. A model on
  a remote provider is told of it only an id, a date and, once you have
  accepted one, its [brief](./sessions.md#the-brief): one line a local
  model drafted or you wrote. The mark
  isn't encryption: the session stays in the database as plain text
- With `[memories] generate_memories` on (it is off by default), Koda sends
  the text of your earlier sessions to the provider of the session you are
  in, one request per session, to have each summarized, and keeps the
  summaries in a database file of their own, `db/memories_1.db` (see
  [Memory from past sessions](./memory.md#memory-from-past-sessions)). A
  confidential session is never sent for this, to any model, and what looks
  like a key, a token or a password is taken out first, by its shape: one
  with nothing to mark it isn't caught. The summaries are then consolidated
  by an agent on the same provider, which reads them (not the sessions)
  and writes one summary to `memories_v2/`; it can read and write nothing
  outside that folder and has no network or command tools. A session you
  delete or mark confidential afterwards is taken out at the next
  consolidation; until that runs, its file in `memories_v2/session_summaries/`
  and what the summary says of it are still on disk
- Version checks query crates.io only (no Koda-specific server)
- With an Anthropic key, the Claude aliases ask Anthropic's Models API for the
  newest model ids
- You can audit every byte sent to the model: `RUST_LOG=koda_providers=trace`
  logs each request body (see [Debugging a run](./debugging.md))

## Database location

```text
~/.config/koda/db/koda.db
```

The database is a standard SQLite file. You can inspect it with any
SQLite browser or the `sqlite3` CLI.

## Deleting your data

```bash
# Delete all sessions
rm ~/.config/koda/db/koda.db

# Delete the summaries of past sessions (there only with [memories] on).
# With Koda stopped, and with SQLite's files beside it (-wal, -shm):
rm ~/.config/koda/db/memories_1.db*

# Delete the memory consolidated from them
rm -r ~/.config/koda/memories_v2 ~/.config/koda/memories_v2.lock

# Delete what you typed (the TUI's ↑ / ↓ history)
rm ~/.config/koda/history.jsonl

# Or selectively from the TUI
/resume delete <id>
```

There is no cloud backup. Deleted data is gone.
