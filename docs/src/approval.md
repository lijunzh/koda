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

## What a prompt tells you

For a command, the question and the reason are the model's words. Below them, Koda says
what it reads in the command itself:

- **⚠ in red:** what can do harm. It deletes, uses `sudo`, forces a push, sends data to
  another machine, publishes, changes disks, sign-ins or how the computer runs. When the
  reason leaves out a delete or `sudo`, the line says so.
- **What else it does:** it commits, pushes, posts on GitHub, installs, works on another
  computer, or changes files, with their names.
- **What Koda can't look into:** a script, the project's own code, a program or an option
  it doesn't know, a variable that decides what programs run.
- **The programs it runs,** and whether that is outside the sandbox.

"Found nothing that deletes, changes files or uses `sudo`" means that Koda knows every
program in the command, with the options it is given, and none of them does such work. It reads the text and doesn't
run it, so it is a help and no guarantee. The command itself is behind `c`, or **Show the
command** in the desktop app.

## Answering

| Key | What it does |
|-------|-------------------------------------------------------------------|
| `y` | Yes, this once |
| `s` | Yes, and don't ask again this session for the same kind of thing |
| `a` | Yes, and never ask again: for these commands in this repository, or for a [host](./sandbox.md#reaching-a-host) |
| `c` | Print the command in the conversation |
| `n` | No. The model goes on and tries something else |
| `f` | No, and tell the model why |
| `Esc`, `Ctrl+C` | No, and stop the turn |

In the desktop app a click or the answer's letter does the same. `Cmd+Enter` takes the
marked answer; where Koda found something that can do harm, none is marked.

### Not being asked again

`s` and `a` show only where they can cover something definite:

- **A command outside the sandbox,** as the prompt shows it. A yes to `git commit …`
  covers every later `git commit`, whatever its message says in quotes; one without `…`
  covers only that exact command.
- **Few commands get a `…`:** `git add`, `commit`, `fetch`, `pull` and `push`, `gh` for pull
  requests, issues and runs, and the usual ones that build, test and install (`cargo`,
  `npm`, `go`, `make`, `pip` and the like). Any other is allowed word for word, since its
  other words can make it do anything.
- **What `…` leaves out.** Those `git` commands ask again with an option Koda doesn't know to
  be harmless, or with an address instead of one of the repository's remotes. The others ask
  again when a word leads out of the folder (`..`, a path from `/`), to an address or another
  repository, or to settings of its own (`--config`).
- **Commands joined** by `&&`, `||`, `;`, `|` or a line break, outside the sandbox: each
  command in it, up to five. The prompt lists them, but for a `head`, `tail` or `sort` that
  only shortens what the others print. A later joined command runs without asking when each
  of its commands is covered. Nothing is offered when an entry is longer than 56 characters
  or has other than ASCII ones, which the prompt might not show whole.
- **A host or a web site:** that host or site.
- **An edit in the notes vault,** with `s` only: the whole vault, but for its `.git`.
- **With no sandbox,** with `s` only: that exact command, or that file.

**The yes belongs to the repository the command works in:** the project's, or the one it
changes to first, as in `cd ~/code/app && git push`. Its worktrees count as the same
repository. Outside a repository, only `s` is offered, and nothing for `git`. In one with
submodules, or whose git settings include another file, `git` asks each time: what they name
can run programs.

`a` keeps the commands in your own config file, never in the project:

```toml
# ~/.config/koda/config.toml
[sandbox.commands]
"/home/you/code/app" = ["git commit *", "git push"]
```

The desktop app lists them under **Settings > Permissions**, where you can remove one; Koda
then asks again at once, in open sessions too. A command kept there always leaves the
sandbox in that repository, with your full access. A kept `git commit`, `push`, `pull` or
`fetch` also runs the repository's hooks there, and a kept `cargo test` its code.

**These ask every time:** whatever Koda marks with ⚠, destructive commands, MCP tools, and
edits of `.git`, `.koda/agents` or `.koda/skills`. So does a command outside the sandbox
that writes to a file with `>`, sets a variable, uses a wildcard, a bracket, `$`, a
backtick, `\`, `~` (but for the folder it changes to first), `^`, `#` or a single `&`
outside quotes, `$` or a backtick in double quotes, `if`, a loop or `eval`, changes the
shell (`export`, `alias`, `source`), or changes the folder a second time.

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
