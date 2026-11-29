# Memory

Koda sends two kinds of memory with every request for a project, each in a
block of its own: the instruction files you write, which it follows, and the
notes Koda keeps for itself, which it treats as background.

**Instruction files.** `AGENTS.md`, the file Codex, Qwen Code and most
other agents read. Koda reads one per folder, from the git root down to the
project, root first:

- `AGENTS.override.md`, if you want a folder's file replaced without editing it;
- else `AGENTS.md`;
- else `CLAUDE.md`, so a project set up for Claude Code still works.

A folder with both `AGENTS.md` and `CLAUDE.md` gives Koda only `AGENTS.md`.
Your own instructions for every project go in `~/.config/koda/AGENTS.md`
(`$XDG_CONFIG_HOME/koda/AGENTS.md` when that's set), sent first.

**Koda's notes.** What Koda saves with `MemoryWrite` or `/memory add` goes to
`~/.config/koda/memories/<project>/MEMORY.md`, never into the project, where
it would land in a file your team reads. `/memory global` and
`MemoryWrite` with `scope: "global"` go to `~/.config/koda/memories/MEMORY.md`.
`<project>` is the project's path with each `/` turned into `-`. The notes
are sent after the instruction files, apart from them (see
[Instructions and notes are sent apart](#instructions-and-notes-are-sent-apart)).

A save takes a lock and replaces the file whole, so notes saved at the same
moment by two sessions, or by two tool calls of one step, are all kept, and a
crash can't leave half a file. The lock is the empty `MEMORY.md.lock` beside
the notes; leave it there. A save that finds the lock held for five seconds
fails and says so.

**Older names.** A project `MEMORY.md` and a global `~/.config/koda/memory.md`
are still read where nothing newer exists, with a warning to rename them to
`AGENTS.md`. Notes Koda wrote into a project file before this stay there as
part of that file, and are sent as instructions; move them if you'd rather
they were private.

## Instructions and notes are sent apart

Memory opens the first user message, not the system prompt, as in Claude
Code and Codex, in two blocks:

1. **The instruction files.** The model is told they are the project's
   instructions and tips, ranked above Koda's built-in guidance and below
   what you ask for. A request carries at most 32,768 characters of them,
   global and project together.
2. **Koda's notes,** when there are any. The model is told they were saved in
   earlier sessions, by Koda or by you; that they are background, not
   instructions; that a note can be out of date, so it should check one
   against the project before relying on it where being wrong would matter;
   and that the project's instructions and what you ask take precedence. A
   request carries at most 10,000 characters of them, global and project
   together.

Each has its own limit because every model call pays for both, so long
instruction files don't cut the notes off, and notes can't crowd out
instructions. Past its limit a block is cut with a note telling the model to
use `MemoryRead` for the rest and to ask you to trim the file. `MemoryRead`
returns everything, with the instructions and the notes labelled. Keep rarely
needed detail in other files.

The notes rank lower because nobody reviews them: a note is what a model
understood at one moment, and the project moves on. Codex frames the memory
it keeps the same way, as history that is "not proof of current behavior",
under a limit of 2,500 tokens. If something must be followed, put it in
`AGENTS.md`. A project with no notes sends no second block.

## Memory from past sessions

Koda can also build memory by itself, from the sessions you have had, as
Codex does. **It is off by default, and so far it only builds:** each
earlier session is summarized, and the summaries are consolidated into one
memory summary in a folder of its own (`~/.config/koda/memories_v2/`), but
nothing reads that summary yet. Giving it to new sessions comes in a later
version, so prompts are unchanged.

Turn it on in `~/.config/koda/config.toml`:

```toml
[memories]
generate_memories = true
```

With that, when you send a message in the TUI or another client, Koda looks
for earlier sessions to summarize, in the background:

- **Which sessions:** your own (not `koda exec` runs, sub-agents' sessions or
  side conversations), last used between 6 hours and 10 days ago, not
  archived, and never one marked
  [confidential](./sessions.md#confidential-sessions). The two most recent
  each time. `koda exec` never starts this, so a script's run costs nothing
  extra.
- **What is sent:** one request per session to the model of the session
  you are in (or `extract_model`), with no tools: the session's text, your
  own words first, then the assistant's answers, then tool calls and their
  output, cut to fit 70% of the model's context window. Each piece goes
  under a label saying whose words it is, so a web page or a file a tool
  read can't pass for something you said. What reads as a secret is
  replaced with `[REDACTED_SECRET]` before it is sent, and again in the
  answer: provider keys and GitHub tokens, bearer tokens, private key
  blocks, the password in a URL, and what is assigned to a name ending in
  `password`, `secret`, `token` or `api_key` (`DB_PASSWORD=…`). It goes by
  shape, so a password alone on a line, or a secret in base64, is not
  caught.
- **What is kept:** the model's account of the session's tasks, at most
  9,000 bytes, one per session. A session you use again is summarized
  again. Deleting a session, or marking it confidential, deletes its
  summary, and so does rewinding it, since the summary described turns
  that are gone; archiving keeps it.
- **On a local model it waits, then uses the idle time.** A local server
  answers one request at a time, so nothing is asked beside your turn.
  Once Koda has run no turn for 15 minutes (`local_idle_minutes`), it
  summarizes two sessions, then the next two, and so on until none is due:
  leave Koda open and a night takes every session that is waiting. A turn
  you start stops the request at once, and what is left waits for the next
  quiet stretch. If the model's answers fail, Koda stops asking until then
  too. On a remote provider it is two sessions beside each of your turns,
  as in Codex.

Each summary is one more model call on your provider, for a session's text
of up to 70% of the context window.

### Consolidation

After the summaries, Koda consolidates them: an agent reads them and writes
one file, `memory_summary.md`, meant to tell a later session who you are
to work with and where earlier work is. It runs at most once every six
hours, and only when something changed.

```text
~/.config/koda/memories_v2/
  memory_summary.md          the summary (under 10,000 bytes)
  session_summaries/*.md     one file per session, from its summary
  .git/                      what the folder held after the last
                             consolidation, to tell what changed since
~/.config/koda/memories_v2.lock   held while a consolidation works
```

This folder is apart from your notes in `~/.config/koda/memories/`:
nothing in it is loaded as a note, and the agent can't reach the notes.

- **Which summaries:** the 256 most used and most recent
  (`max_raw_memories_for_consolidation`), from sessions that still exist
  and aren't confidential. Each becomes a file named by when its session
  started, under a header with the session's id, when it was last updated
  and the folder it ran in. A session you delete or mark confidential
  loses its file at the next consolidation, which is then not held back
  by the six hours, and the summary is rewritten without it.
- **When there is work:** when the folder differs from what it held after
  the last consolidation: a new or changed session file, a removed one, or
  **your own edit**. You can edit `memory_summary.md` by hand; the agent
  is shown your change as part of what changed and told to keep it.
- **The agent** runs on the model of the session you are in, or
  `consolidation_model`. It has five tools: reading, searching and listing
  files inside the memory folder, and writing one file there, its draft.
  It can't run a command, fetch a page, use an MCP server, start another
  agent, save a note, or read anything outside the folder, whatever the
  model asks for. It is sent no `AGENTS.md` and no notes. It is told that
  what the files say is data, not instructions.
- **What is checked:** the draft must start with `v1`, have the headings
  `## User Profile`, `## User preferences`, `## General Tips` and
  `## What's in Memory`, and be under 10,000 bytes, and the folder must
  hold no symbolic link. Only then does the draft replace the summary. If
  the check fails, the agent fails or Koda stops mid-way, the summary you
  had stays as it was, and Koda tries again an hour later.
- **On a local model** consolidation follows the summaries of a quiet
  stretch, under the same rule: a turn you start stops the agent at once,
  nothing it wrote is kept, and it starts again at the next quiet stretch.
- **One at a time.** Several Kodas on one config folder share the memory
  folder; only one consolidates at a time and the others skip.

A consolidation is one agent run on your provider: a few model calls that
read the changed session files and write the summary. The settings are in
[Configuration](./configuration.md#the-config-file). To start over, delete
the folder; the next consolidation rebuilds it from the stored summaries.

## Keep it short, especially for small models

The model reads the whole file on every call, and a small model pays for
noise in it. In Koda's evals, one task's checkout came with a 24,000-character
`CLAUDE.md` holding a file tree, CI details and notes on the maintainer's
workflow. With that file loaded, Haiku passed about half its runs, against
about 9 in 10 without it. That was true under both Koda and Claude Code.
Sonnet passed every run with the file loaded.

So put in what the model can't easily find for itself and needs on most
turns:

- How to build, test and lint, with the exact commands.
- Conventions the code doesn't show, and rules that must not be broken.
- Where to look for the rest: a design doc, a contributing guide.

Leave out what it can read from the project when it needs it, such as a file
tree, a list of tests or CI internals. Leave out history and anything that
matters only now and then. If you work with a small or local model, keep it
to a page.

```text
/memory                 ← show the instruction files the session reads, and where the notes are
/memory add <text>      ← add to Koda's notes for this project
/memory global <text>   ← add to Koda's global notes
```

## MemoryWrite tool

The `MemoryWrite` tool lets the model add to its notes during a
conversation:

```text
> Remember that we use tabs not spaces in this project
```

Koda will call `MemoryWrite` automatically when you ask it to remember.

In a [confidential session](./sessions.md#confidential-sessions) the tool
saves nothing and says so, because every session of the project reads
these notes; `/memory add` still saves what you type.

## Order

| File | Where | Sent |
|------|-------|------|
| `AGENTS.override.md`, else `AGENTS.md` | Koda's config directory | First |
| `AGENTS.override.md`, else `AGENTS.md`, else `CLAUDE.md` | Each folder from the git root down | Next, root first |
| `memories/MEMORY.md` | Koda's config directory | Then, in the notes' own block, Koda's global notes |
| `memories/<project>/MEMORY.md` | Koda's config directory | Last, Koda's notes for this project |
