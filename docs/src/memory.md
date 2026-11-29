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
Code and Codex, in two blocks, with a third between them when you set a
[notes vault](./approval.md#the-notes-vault): a few lines saying where your
notes are, to search them before asking you, and to read the vault's
`AGENTS.md` (named only when there is one) before writing there. Its
contents aren't sent.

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
needed detail in other files. Memory doesn't hold your conversations: what
`MemoryRead` returns ends with a line that says so and names
[`SearchSessions`](./tools.md#other-sessions), except to a sub-agent, which
can't search them.

The notes rank lower because nobody reviews them: a note is what a model
understood at one moment, and the project moves on. Codex frames the memory
it keeps the same way, as history that is "not proof of current behavior",
under a limit of 2,500 tokens. If something must be followed, put it in
`AGENTS.md`. A project with no notes sends no second block.

## Memory from past sessions

**Experimental, unfinished and off by default.** Koda has the first part of
Codex's memory pipeline and no more: with `[memories] generate_memories =
true` in `~/.config/koda/config.toml`, it asks the model for a summary of
each of your earlier sessions, in the background, and stores the summaries
in a database file of their own (`~/.config/koda/db/memories_1.db`).

- **Nothing reads the summaries.** The parts that would consolidate them
  into memory files and give those to new sessions are not built, so no
  prompt changes and turning it on gains you nothing yet.
- **It costs model calls and sends your sessions' text.** Each summary is
  one request to the provider of the session you are in, carrying an
  earlier session's text (up to 70% of the model's context window), with
  what looks like a key, a token or a password taken out by its shape.
- **It may change or be removed** in any release, with its setting and its
  file.

Left off, which is how Koda starts, nothing runs, no extra request is made
and no file is written. `rm ~/.config/koda/db/memories_1.db*`, with Koda
stopped, deletes what was collected.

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

## Order

| File | Where | Sent |
|------|-------|------|
| `AGENTS.override.md`, else `AGENTS.md` | Koda's config directory | First |
| `AGENTS.override.md`, else `AGENTS.md`, else `CLAUDE.md` | Each folder from the git root down | Next, root first |
| `memories/MEMORY.md` | Koda's config directory | Then, in the notes' own block, Koda's global notes |
| `memories/<project>/MEMORY.md` | Koda's config directory | Last, Koda's notes for this project |
