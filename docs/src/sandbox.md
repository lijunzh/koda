# Sandbox

Every command the model runs is held by the operating system's own sandbox: Seatbelt
on macOS, bubblewrap on Linux. In Auto it can write the project; in Plan it can't, and
has no network. What asks to leave it is in [Trust
modes](./approval.md#what-asks-in-auto).

## What it protects against

The sandbox assumes that the model can be wrong, or can follow instructions
hidden in a file or a web page. It trusts you and the operating system's
kernel. It stops a command that tries to:

- **write** outside the project and the temporary folders, or change git's
  settings, Koda's settings, or an agent's or skill's file;
- **reach** a host you haven't allowed, or a service on your machine or your
  network that Koda didn't start;
- **read** the API keys and sign-ins Koda keeps;
- **stop** your other programs, such as a dev server, with `kill` or `pkill`;
- **get more through a sub-agent,** whose sandbox is never wider than its
  thread's.

It doesn't protect against:

- **reading.** A command can read your files, credentials included, and send
  what it read to a host you allowed ([Accepted risk](#accepted-risk)). A folder you list as
  a [private folder](./private-folders.md) is closed, though not every way to its contents;
- **what you approve** to run outside it;
- **MCP servers,** which run as ordinary programs
  ([MCP servers](./mcp.md#security-note));
- **a flaw in Seatbelt or bubblewrap** itself.

## What a command can do

| | In Auto | In Plan |
|---|---|---|
| **Write the project** | Yes, but not `.git`, `.koda/agents` or `.koda/skills`, nor hooks and settings of [repositories in it](#what-a-command-can-do) | No |
| **Write `/tmp` and `$TMPDIR`** | Yes | Yes |
| **Change credentials** such as `~/.ssh` and `~/.gitconfig` | No, not even in a thread on your home folder. On Linux a command there can make a file that is missing | No |
| **Write anywhere else** | No. Your [notes vault](./approval.md#the-notes-vault) once you allow it for the thread | No |
| **Read files** | All but Koda's keys, sign-ins and server socket, and your [private folders](./private-folders.md) | The same |
| **Reach the network** | Through Koda's proxy, to hosts you allow | No |
| **See your environment variables** | A fixed few, such as `PATH` and `HOME`. Koda doesn't pass on API keys or tokens | The same |

Nine things follow that you may notice:

- **Git commits need a yes,** yours or [the second
  model's](./approval.md#the-second-model). `git status`, `diff` and `log` run; `add`,
  `commit` and `checkout` write to `.git`, so the model asks to run them outside.
- **A linked `.koda/agents` or `.koda/skills` closes the folder it leads to** on macOS, also
  when that is your project's own folder of skills. The model asks to change files there.
- **Koda's own `config.toml` is closed also where a link leads to it,** as in a repository
  of dotfiles: commands in a thread there can't change it or the links on the way, and the
  model asks before it does. Koda itself reads and saves it through the link. On Linux the
  folder that such a link is in is read-only for commands. Where that is the folder you
  opened, no command and no file edit runs: open another one, or put what the link leads
  to in its place.
- **In a repository further down, less is closed on macOS.** If you open a folder that
  holds repositories, commits in them and in their worktrees run there. What git runs
  programs from is closed, since it runs them outside the sandbox: `git config`,
  `git remote add`, `git worktree add`, `git init`, `git clone` and work in a submodule
  ask. On Linux all of their `.git` is closed, and commits ask.
  - **Deleting one asks,** too, also as part of a folder above it, such as a build folder
    with fetched sources. Inside the sandbox `rm` removes the rest and leaves its `.git`,
    or on macOS what is closed in it.
  - **On macOS a command can't move one** that Koda finds, nor a folder that holds one, and
    can't make or copy a `.git` there.
  - **The limits:** Koda looks for 300 of them, up to three folders down, and further in a
    folder of usual size. In a thread on your home folder on macOS it doesn't look in
    Desktop, Documents, Downloads and the like. On macOS what git runs programs from is
    closed in the others, too, but a command can move them.
  - **Not covered:** a bare repository, one that keeps its data apart from its `.git`, one
    that a command brings into the folder, on macOS a path of more than about 800
    characters, and on Linux any repository whose `.git` is a link. **To be safest, open one repository at a time:** all of its `.git` is
    closed then.
- **Builds that download ask.** Package caches in your home folder (`~/.cargo`,
  `~/.npm`) are read-only. A build that has everything already runs inside.
- **Commands can't use `tmux` and `screen`,** and so don't reach your sessions there. The model
  asks to run one that needs them outside.
- **On macOS, commands can't** use the clipboard, connect to Docker or `ssh-agent`, or
  run `ps`, `top`, `pgrep` or `pkill`; `lsof` works. On Linux a command can connect to a
  Unix socket it can see.
- **Inside another macOS sandbox there is none of Koda's,** since macOS allows no sandbox
  within a sandbox. Koda then asks before each command and edit. Start it outside, after
  `koda serve --stop`, as a server that was started inside goes on without one.
- **On Linux, commands don't see your processes.** `ps` and `pgrep` list only the
  command's own, or in some containers the container's.

If the proxy itself can't start, commands run with the network open, and Koda logs a
warning. If it runs but a sandbox on Linux can't be connected to it, commands don't run.

### Accepted risk

A command, and Koda's own `Read` tool, can read any file you can, such as
`~/.ssh/id_rsa` or `~/.aws/credentials`. Tools like `gh` and `aws` need to read theirs
to work, and `cat` could do it anyway. So a hidden instruction could get the model to
read a secret. What stands in the way is the network: a command reaches only the hosts
you allowed. The model itself can still send text out without asking: to its provider,
in a web search, in the address of a [documentation page](./tools.md#fetching-pages), a
little by which of the addresses a search found or you gave it opens, and to an MCP
server, through a tool that [doesn't ask](./mcp.md#which-tools-ask) or by reading a
[resource](./mcp.md#resources).

A folder that no thread should read goes on the list of [private
folders](./private-folders.md). That page says what it doesn't protect. If it isn't enough for your work, run Koda in a container that has only the files
you mean to expose.

## Reaching a host

No host is allowed at first, GitHub and the package registries included. The first
time a command reaches for one, Koda asks:

```
  Let Koda's commands reach docs.rs?
  › Changes `page.html`
  › Runs `curl` inside the sandbox
  [y] approve  [s] docs.rs this thread  [a] docs.rs always  [n] reject  [c] command  [f] feedback  [esc] stop
```

`y` lets this connection through, `s` the host on this port for the thread, and `a` the
host for good. `n` stops the command. When several commands run at once, a new host is
refused without asking, because Koda can't tell which one wants it. So is one that a
background command reaches for while no turn runs.

A host you allow for good is open to every later command, also to send something there,
such as a comment with `gh`. The desktop app asks about the thread or for good, and lists
the hosts you settled for good under **Settings > Permissions**.

### Allowing or denying hosts in your config

```toml
# ~/.config/koda/config.toml
[sandbox.network.domains]
"github.com" = "allow"
"*.npmjs.org" = "allow"
"registry-1.docker.io" = "deny"
```

A pattern is a host, or `*.` and a domain, where the `*` is one name: `*.npmjs.org` is
`registry.npmjs.org`, but not `npmjs.org` or `a.b.npmjs.org`. Deny wins. An allowed host
can be reached on any port. An unattended run (`koda exec`) needs its hosts listed here,
since nobody can answer. Only your own config file counts, never a project's.

The proxy takes HTTPS and SOCKS5. Plain `http://` to another machine, `ssh`, and `git`
over SSH don't get through; the model asks to run such a command outside.

### Servers on your machine

A command can reach a server that Koda started in the background, so "start the dev
server, then curl it" works. Every other port on `localhost` is closed. So is your own
network or VPN, even for a host you allowed. On Linux, a server in a command that moved
to the background [at its time limit](./tools.md#background-commands) can't be reached
either. This setting opens it to those, by name and
not by IP address:

```toml
[sandbox]
allow_local_binding = true
```

On macOS it also opens every local port, in Plan too: a command can then talk to any
server on your machine, such as a database, and accept connections. On Linux each command
has a loopback of its own.

## When a command needs to leave the sandbox

The model asks, with its reason. In Auto with a Claude model, [a second
model](./approval.md#the-second-model) answers first. When it's your turn, Koda adds what it
reads in the command itself:

```text
  Push the commit to GitHub?
  why: The push goes over SSH, which the sandbox blocks
  › Pushes to `origin`
  › Runs `git push` outside the sandbox
  [y] push  [s] `git push origin main` this thread  [a] always in project  [n] reject  [c] command  [f] feedback  [esc] stop
```

[What a prompt tells you](./approval.md#what-a-prompt-tells-you) explains the lines.

Only what the sandbox blocks should come to you. When a request also holds several parts
that only read and work inside, such as `ls`, `df` or `git status`, Koda sends it back to
the model once, to run those inside and ask for the rest.

The command then runs with no sandbox, or in one that closes little more than your [private
folders](./private-folders.md) if you listed any. It still sees only [a few of your environment
variables](./environment.md#what-commands-see). Each one asks again, unless you answer `s`
or `a` where the prompt offers it ([Not being asked
again](./approval.md#not-being-asked-again)).

## Platforms

| Platform | Sandbox | Install |
|----------|---------|---------|
| macOS | Seatbelt | Built in |
| Linux | bubblewrap (`bwrap`) | `apt install bubblewrap` |

The TUI's status bar shows 🛡 sandboxed or ⚠ unsandboxed. Without a sandbox, Auto asks
before every command and edit, and Plan refuses commands. If the sandbox can't be set
up for one command, that command is refused.
