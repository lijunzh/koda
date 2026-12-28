# Trust modes

Koda's [sandbox](./sandbox.md) decides what runs without asking. What stays inside
it runs; what needs more asks you first. The **trust mode** picks the sandbox.
`Shift+Tab` switches between the two modes, and the status bar shows which is on. A turn
that is running keeps the mode it started in; `Esc` stops it.

| Mode | What it does |
|------|--------------|
| **Auto** (the default) | Edits files and runs commands without asking, in a sandbox that can write the project |
| **Plan** | Only looks. Commands run in a sandbox that can't write the project and has no network; edits are refused |

`--mode` or `mode` in `config.toml` picks the mode a thread starts in.

## What asks in Auto

| What the model wants to do | Auto | Plan |
|------|------|------|
| Read a file, anywhere on the machine but Koda's own keys and sign-ins and your [private folders](./private-folders.md) | runs | runs |
| Read something in a [private folder](./private-folders.md#opening-one-thing-to-one-thread) marked `"ask"` | **asks** | **asks** |
| Read [the Mac's calendar, mail and messages](./mac-apps.md), if you turned that on | **asks**, once in a thread for each | **asks**, once in a thread for each |
| Edit a file in the project or a temporary folder | runs | refused |
| Run a command inside the sandbox | runs | runs, read-only and offline |
| A **destructive** command | **a second model checks it** | refused |
| A command outside the sandbox | **a second model checks it** | refused |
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

The [second model](#the-second-model) works with Claude models on Anthropic's API. With any
other, or with it turned off, these two ask you.

**With no sandbox on the machine** (Linux without bubblewrap, say), nothing holds a
command. Auto then asks before every command and edit, and Plan refuses commands.

## The second model

In Auto, a second Claude model looks at each command that would leave the sandbox or could
lose work, before it runs. It decides whether the command does what you asked for:

- **If it does, the command runs** without asking you. The conversation says "Approved by
  the second model", with its reason.
- **If it doesn't, the command doesn't run.** The conversation says "Held back by the second
  model", and Koda is told why. It finds another way, does without, or asks you; what you
  answer counts the next time it tries. A command you said no to yourself is never checked
  again before you say something else: Koda asks you.
- **You can allow it anyway, once.** The desktop app shows it above the prompt box with
  **Allow once** and **Leave it**; in the terminal, `Ctrl+X` allows the last one shown. Koda
  doesn't wait for that. Allowed, it runs that same command again. Your next prompt puts the
  offer away. In a thread you close, it stays for a day. What a sub-agent was held back
  from isn't offered: it goes on without, or reports it.
- **If the check fails** or takes longer than 15 seconds, the command is held back too.
- **It checks [scheduled jobs](./scheduled-jobs.md#what-a-run-may-do) as well:** Koda makes
  or changes one without asking only if your words ask for it. So it is with a
  [message to another thread](./projects.md#messages-between-threads) of the same project.
- **After 3 commands held back in a row,** or 20 in a thread, you are asked about the next
  one yourself.

It goes by what you wrote in the prompt box, the command, and what Koda reads in it. A
passage you quote from a reply doesn't count as yours, nor does a line that starts with
`> ` or what was piped in beside a `koda exec` prompt. Text you paste does when you ask Koda
to act on it, or send nothing else; in the desktop app, for a short paste in the terminal,
and in a terminal that doesn't mark pastes, Koda can't tell it from what you typed. It
doesn't see files, web pages or what commands print, so that text planted there can't talk
to it. Deleting, forcing a push, merging, publishing, `sudo` and signing in take more than a
general request: you have to have asked for that very thing.

**Two things it never decides:** deleting a folder everything is in, such as your home
folder, Documents or the project itself, and changing Koda's own settings. A command that
does either always asks you. What a script does inside, Koda can't read; there the second
model decides.

**It can be wrong.** What it lets through runs with your full access, as after a yes of
yours, but that it can't open your [private folders](./private-folders.md) itself.

**It costs money:** one short request to Claude Sonnet for each check, about a cent, or up to
three in a very long thread, on the same key as the thread. With a `base_url` of your own
the thread's model does the check.

**To turn it off** and be asked yourself, click **Approve for me** in the desktop app's Mode
menu, or set this in `config.toml`:

```toml
approvals_reviewer = "user"   # default: "auto_review"
```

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

In the terminal, a request that comes while you type waits until you have paused for a second,
and a letter answers it only without Ctrl, Alt or Cmd.

| Key | What it does |
|-------|-------------------------------------------------------------------|
| `y` | Yes, this once |
| `s` | Yes, and don't ask again this thread for the same kind of thing |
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
then asks again at once, in open threads too. A command kept there always leaves the
sandbox in that repository, with your full access. A kept `git commit`, `push`, `pull` or
`fetch` also runs the repository's hooks there, and a kept `cargo test` its code.

**No lasting yes covers these:** whatever Koda marks with ⚠, destructive commands, MCP tools, and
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

A thread keeps its mode when you resume it.

## The notes vault

`notes_vault` in `config.toml`, or **Settings > Notes** in the desktop app, names the
folder you keep notes in, such as an Obsidian vault. Every thread is told where it
is: to search it before asking you about something you may have written down, and to
read its `AGENTS.md` before writing there.

Reading it needs nothing. The first edit there asks:

- **`y`** writes that one file.
- **`s`** allows the whole vault for the thread, for edits and for commands. Its `.git`
  still asks every time.

A thread started inside the vault works on it as its project.

## Without anyone to ask

[`koda exec`](./headless.md#what-runs-without-asking) refuses what would ask. A
[sub-agent](./agents.md#what-a-sub-agent-may-do) asks in the thread that started it.
