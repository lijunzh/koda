# Context management

Every provider has a context window limit (measured in tokens). The status
bar shows how much of it is left (e.g. `66% context left`), as Codex does:
the last model call's tokens against the window, with about 12,000 tokens
of system prompt and tool definitions left out of both, so it reads 100%
at the start. It moves when a call returns, since only then does the
provider say what the call used.

## What fills the window

`/context` in the TUI, and the Context card in the desktop app, break the
window down by category: messages, Koda's tools, MCP tools, the system
prompt, skills, memory files and MCP server instructions, with the
autocompact buffer (the 15% Koda keeps free by compacting at 85%) and the
free space. See [`/context`](./commands.md#the-model-and-its-context). Clients read it
with `session/context/read`.

## Auto-compact

When usage reaches **85%**, Koda automatically compacts the session:

1. The newest 30% of the history by size stays as it is (at least 4 messages)
2. The rest is summarised by the model, and your own messages from that part
   are kept word for word beside the summary. The model is asked for the
   summary after the conversation itself, with the same instructions, tools
   and effort, as Codex asks, so a model server reuses what it has already
   read instead of reading the whole conversation again. It is told which
   newest messages stay, so its summary needn't repeat them, and it may not
   call the tools (except on Anthropic, where barring them would lose the
   cache, the instruction alone asks). If that request would leave the
   reply less than 8K tokens, if the server refuses it as too long, or if
   its reply has no summary (empty, a tool call in its place, or cut off
   with no more room to ask again), the older part goes as text instead:
   oldest messages dropped until it fits beside a quarter of the window
   (4K to 32K tokens) kept for thinking and the summary
3. The old messages are archived in the DB and the summary takes their place
4. A status line appears: `📦 Context at 85% — compacting...`

Usage is Koda's estimate, raised when the provider's last count came in higher,
so the percentage can jump after a reply.

Auto-compact is skipped if there are pending tool calls (it waits for the
turn to finish cleanly).

### Where it compacts

Koda compacts once a request would use 85% of the window. To compact sooner,
set `model_auto_compact_token_limit`, Codex's setting, to a number of tokens;
Koda never waits past 90% of the window, as Codex doesn't:

```toml
# ~/.config/koda/config.toml
model_auto_compact_token_limit = 300000
```

The desktop app's Context card sets it, as Claude Code's does: **Auto-compact
at** offers Auto (Koda's 85%), the whole window, and the three steps below it
(500K, 400K and 300K for a 1M window). A choice at or under what is already
used would compact at once and can't be picked. Sessions that are open take
the change at once, or when their turn ends. Lower sends less with each
request; older messages are summarized sooner.

### Compacting after a turn

Auto-compact runs before a model call, so a reply that fills the context is
compacted when the next turn starts. To compact as soon as the reply is in,
set `model_post_turn_compact_threshold_percent` in your config file to the
usage, from 1 to 100, past which a turn compacts after its final reply, before
it ends:

```toml
# ~/.config/koda/config.toml
model_post_turn_compact_threshold_percent = 85
```

It is off by default, as Codex's `model_post_turn_compact_threshold_percent`
is. It doesn't run when the turn was stopped or you typed while the reply
streamed, and a failure keeps the reply.

After a pause of 5 minutes or more, Koda also clears old tool results from the
context. This makes no model call.

## Manual compact

Run `/compact` at any time to compact early, e.g. before starting a large
refactor so you have the full context window available. It runs like a turn:
Esc stops it and leaves the history as it was.

## The stored record

`/compact` keeps the replaced messages in the database, marked as compacted,
and Koda never rewrites a stored message, so a session's record is what the
model saw and said. Deleting a session from `/resume` removes it with its
messages.
