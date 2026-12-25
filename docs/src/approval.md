# Trust modes

Koda's [sandbox](./sandbox.md) decides what runs without asking. What stays inside
it runs; what needs more asks you first. The **trust mode** picks the sandbox.
`Shift+Tab` switches between the two modes, and the status bar shows which is on. A turn
that is running keeps the mode it started in; `Esc` stops it.

| Mode | What it does |
|------|--------------|
| **Auto** (the default) | Edits files and runs commands without asking, in a sandbox that can write the project |
| **Plan** | Only looks. Commands run in a sandbox that can't write the project and has no network; edits are refused |

`--mode` or `mode` in `config.toml` picks the mode a session starts in.

## What asks in Auto

| What the model wants to do | Auto | Plan |
|------|------|------|
| Read a file, anywhere on the machine but Koda's own keys and sign-ins | runs | runs |
| Edit a file in the project or a temporary folder | runs | refused |
| Run a command inside the sandbox | runs | runs, read-only and offline |
| A **destructive** command | **asks** | refused |
| A command outside the sandbox | **asks** | refused |
| Reach a host you haven't allowed | **asks** | no network |
| Search the web | runs | runs |
| Fetch a web page from a known documentation site | runs | runs |
| Fetch a page [a search found, or whose address you typed](./tools.md#fetching-pages) | runs | **asks** |
| Fetch any other web page | **asks** | **asks** |
| Edit a `.git`, `.koda/agents` or `.koda/skills` in the project | **asks** | refused |
| Edit your [notes vault](#the-notes-vault) | **asks** | refused |
| Edit any other file outside the project, Koda's own settings included | refused | refused |
| Use an MCP tool that may change something ([which ones](./mcp.md#which-tools-ask)) | **asks** | refused |

**Destructive commands** are the ones that can lose work for good, or change
something the sandbox can't hold:

- a forced delete: `rm -f`, `rm -rf`, also inside `find -exec`, `xargs` or `sh -c`;
- `git reset --hard`, `git clean -f`, a forced push, deleting a remote branch;
- `npm publish`, `cargo publish`; `gh` merges and deletes, changes to its sign-in, and
  `gh api` calls that write;
- `sudo` and `su`, disk tools, reboots;
- a script piped into a shell, as in `curl … | sh`.

A plain `rm`, `sed -i` or `chmod` can only touch what the sandbox lets it, so it
runs.

**With no sandbox on the machine** (Linux without bubblewrap, say), nothing holds a
command. Auto then asks before every command and edit, and Plan refuses commands.

## Answering

| Key | What it does |
|-------|-------------------------------------------------------------------|
| `y` | Yes, this once |
| `s` | Yes, and don't ask again this session for the same kind of thing |
| `n` | No. The model goes on and tries something else |
| `f` | No, and tell the model why |
| `Esc`, `Ctrl+C` | No, and stop the turn |

A question about a host also has `a`: allow it [for good](./sandbox.md#reaching-a-host).

### Allow for this session

`s` shows only where it can cover something definite:

- **A command outside the sandbox:** its prefix, as the prompt shows it. A yes to
  `git commit …` covers every later `git commit`, whatever its message says in quotes. A
  prefix that would cover any program (`bash`, `sudo`, `git` alone) isn't offered.
- **Commands joined** by `&&`, `||`, `;`, `|` or a line break, outside the sandbox: each
  command in it, up to five. The prompt lists them. One with `…` covers whatever starts
  that way, one without only that exact command. A later joined command runs without
  asking when each of its commands is covered. `s` doesn't show when an entry is longer
  than 56 characters or has other than ASCII ones, which the prompt might not show whole.
- **A host or a web site:** that host or site.
- **An edit in the notes vault:** the whole vault, but for its `.git`.
- **With no sandbox:** that exact command, or that file.

Outside the sandbox, a command asks every time when it holds a redirect, a wildcard, a
bracket, `$`, a backtick, `\`, `~`, `^`, `#` or a single `&` outside quotes, `$` or a
backtick in double quotes. So does one that sets a variable, changes the shell (`export`,
`alias`, `source`), uses `if`, a loop or `eval`, or joins a `cd` to another folder with
other commands.

Destructive commands, MCP tools, and edits of `.git`, `.koda/agents` or `.koda/skills`
ask every time. Nothing is saved: a new session asks again.

## Planning before changing anything

`/plan`, or `Shift+Tab`, starts Plan. The model explores, asks what it can't find
out, and proposes a plan. Koda then asks **Implement this plan?**

- **Yes, implement it** switches to Auto and starts.
- **No, keep planning** stays in Plan. Typing a reply does the same.

A session keeps its mode when you resume it.

## The notes vault

`notes_vault` in `config.toml`, or **Settings > Notes** in the desktop app, names the
folder you keep notes in, such as an Obsidian vault. Every session is told where it
is: to search it before asking you about something you may have written down, and to
read its `AGENTS.md` before writing there.

Reading it needs nothing. The first edit there asks:

- **`y`** writes that one file.
- **`s`** allows the whole vault for the session, for edits and for commands. Its `.git`
  still asks every time.

A session started inside the vault works on it as its project.

## Without anyone to ask

[`koda exec`](./headless.md#what-runs-without-asking) refuses what would ask. A
[sub-agent](./agents.md#what-a-sub-agent-may-do) asks in the session that started it.
