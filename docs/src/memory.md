# Memory

Koda sends the instruction files you write with every request for a
project, and the model follows them. Koda keeps no notes of its own: as in
Codex, the model has no tool to save them. What should be remembered goes in
an instruction file.

**Instruction files.** `AGENTS.md`, the file Codex, Qwen Code and most
other agents read. Koda reads one per folder, from the git root down to the
project, root first:

- `AGENTS.override.md`, if you want a folder's file replaced without editing it;
- else `AGENTS.md`;
- else `CLAUDE.md`, so a project set up for Claude Code still works.

A folder with both `AGENTS.md` and `CLAUDE.md` gives Koda only `AGENTS.md`.
Your own instructions for every project go in `~/.config/koda/AGENTS.md`
(`$XDG_CONFIG_HOME/koda/AGENTS.md` when that's set; `AGENTS.override.md`
there replaces it), sent first.

**Folders below the project.** A subfolder's instruction file comes with a
file you mention there, as Claude Code adds a mentioned file's `CLAUDE.md`;
see [Mentioning files](./attachments.md#mentioning-files).

**Older names.** A project `MEMORY.md` and a global `~/.config/koda/memory.md`
are not read: rename one that holds instructions to `AGENTS.md`. Nor are the
notes earlier versions kept in `~/.config/koda/memories/`: they stay on disk,
and you can move what is worth keeping into an `AGENTS.md`.

`/memory` lists the instruction files the session reads. In the desktop app
it opens the session folder's file in Files, as the Environment card's
**Instructions** does.

## How instructions are sent

Memory opens the first user message, not the system prompt, as in Claude
Code and Codex. The model is told the files are the project's instructions
and tips, ranked above Koda's built-in guidance and below what you ask for.
When you set a [notes vault](./approval.md#the-notes-vault), a second block
follows: a few lines saying where your notes are, to search them before
asking you, and to read the vault's `AGENTS.md` (named only when there is
one) before writing there. Its contents aren't sent.

A request carries at most 32,768 characters of instructions, global and
project together, because every model call pays for them. Past that the
text is cut with a note telling the model to `Read` the rest and to ask you
to trim the file. Keep rarely needed detail in other files.

The files are read again at the start of each turn, so an edit applies from
the next turn. The model is told of it in a note after your prompt, with the
new text, which replaces what it was given before. The start of the
conversation is left as it was sent, so the provider's prompt cache keeps
the conversation; Codex and Claude Code append a changed file the same way.
After a compaction the conversation opens with the files as they are then.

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
/memory                 ← show the instruction files the session reads
```

## Order

| File | Where | Sent |
|------|-------|------|
| `AGENTS.override.md`, else `AGENTS.md` | Koda's config directory | First |
| `AGENTS.override.md`, else `AGENTS.md`, else `CLAUDE.md` | Each folder from the git root down | Next, root first |
| `AGENTS.override.md`, else `AGENTS.md`, else `CLAUDE.md` | A folder below the project holding a file you mention | With that message, once a session |
