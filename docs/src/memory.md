# Memory

Koda sends the instruction files you write with every request, and the model follows them. It
keeps no notes of its own: what should be remembered goes in one of these files.

| Where | File | Sent |
|---|---|---|
| `~/.config/koda/` | `AGENTS.md`, for every project | First |
| Each folder from the git root down to the one you're in | `AGENTS.md`, else `CLAUDE.md` | Next, the root's first |
| A folder below that | The same | With a file you [mention](./attachments.md#mentioning-files) there, once a thread |

- **`AGENTS.override.md`** replaces the file beside it, without editing that.
- **What you ask for wins** over the files, and the files over Koda's own guidance.
- **An edit counts from your next message.**
- **`/memory`** lists the files in use.

A [notes vault](./approval.md#the-notes-vault), if you set one, isn't sent. The model is told
where it is, to search it when needed.

## Keep it short

The model reads the whole file on every call, and a small model follows a long one worse. In
one of Koda's evals, Haiku passed about half its runs with a 24,000-character file loaded, and
about nine in ten without it.

- **Put in** how to build, test and lint, with the exact commands; conventions the code
  doesn't show; and where to look for the rest.
- **Leave out** what the model can read in the project, such as a file tree, and what matters
  only now and then.

Koda sends at most 32,768 characters of instructions, all files together. It cuts the rest
and tells the model where to read it.

## Memory from past threads

**Experimental, unfinished and off by default.** With `generate_memories = true` under
`[memories]`, Koda has the model summarize your earlier threads in the background.

- **Nothing reads the summaries yet,** so turning it on gains you nothing.
- **It costs model calls, and sends the text of earlier threads** to the provider of the
  current one. What looks like a key or a password is taken out first, by its shape.
- **Some threads are left out:** those of a [project](./projects.md#what-other-threads-can-read)
  that you didn't open to the others, and those that could read a [private
  folder](./private-folders.md).
- **It may change or go away** in any release.
