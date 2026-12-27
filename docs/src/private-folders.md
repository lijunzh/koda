# Private folders

By default the model can read any file you can. A private folder is closed to it: no thread
reads or changes what is in one, unless its [project](./projects.md) opens it.

In the desktop app, **Settings > Private folders** has the list: add a folder, choose **Ask me**
or **Never**, or take it off again. It is in `config.toml`, where you can write it too:

```toml
# ~/.config/koda/config.toml
[folder_access]
"~/notes/family" = "ask"
"~/notes/family/recipes" = "open"
"~/notes/passwords.md" = "deny"
```

| Value | What it means |
|---|---|
| `"ask"` (**Ask me**) | Closed. A project can open it for its own threads, and [a thread can ask you](#opening-one-thing-to-one-thread) for something in it |
| `"deny"` (**Never**) | Closed for good, with all that is in it. No project opens it, and no thread asks |
| `"open"` | Open, for one inside a closed folder |

A path is a folder or a file, from `/` or `~/`, without patterns. The nearest one above a file
decides. An open folder counts only by its real path: one that is a link, or behind a link, stays
closed unless the closed folder is behind the same one, and only Koda's log says so. A change
holds from the next thing a thread does. Only your own config file counts, and no tool of the
model's can change it while something is closed.

**A project's own list** goes over yours: it can open what you marked `"ask"`, and close more.
It is on the project's page in the desktop app, under **Settings**. Programs that speak to
[`koda serve`](./serve.md) set it as `folderAccess` in `project/create` and `project/update`.

## What is closed

- **The file tools** (`Read`, `Write`, `Edit`, `Grep`, `Glob`, `List`) and files you mention
  with `@`. A search leaves out what is closed. On macOS that includes an open folder inside a
  closed one, which the model finds only by its path.
- **Commands,** in the [sandbox](./sandbox.md) and out of it. One you let out of the sandbox runs
  in another, which lets it write everywhere else and reach every host, but closes private
  folders and Koda's settings. With no sandbox on your machine, no command runs.
  - **It can't have another program act for it,** since that would read the folder for it: no
    Docker, `launchctl`, `systemd-run`, Apple events or `sudo`. On macOS it also can't run
    `ps`, `top` or `pgrep`, use the clipboard, start a sandbox of its own, as Homebrew and
    Swift do for a build, or connect to a Unix socket other than `ssh-agent`'s. So it can't
    sign with `gpg`, or test with a database that listens on one. While an `ssh-agent` runs it
    can't write to `/usr/local/lib` either, from where the agent would load a program, so
    `npm install -g` may fail there. Run what needs those in a terminal.
  - **On Linux this holds in the sandbox too,** and closes your folder in `/run/user`, where
    programs keep their sockets. If your `TMPDIR` or project is in there, the rest is closed.
- **Sub-agents and scheduled jobs.** They have what their thread or project has.
- **Koda's own settings:** `config.toml`, the global `AGENTS.md`, and your agents and skills. A
  thread that has a folder closed can't change them, also not with your yes.
- **Git in that repository.** Its history holds every version of every file, so all of its
  `.git` is closed, also to `git status` and `git commit`. The same folder in the repository's
  other worktrees is closed too.
- **Every worktree Koda made for another thread or sub-agent,** of any repository, since it can
  be a copy of a private folder.
- **Most of Koda's own folder,** `~/.config/koda`: its logs, the prompts you typed and backups of
  its database can quote what is private.
- **Threads that could read more.** A thread that had a folder open can quote it, so threads that
  have it closed can't search or read that one, even after it has moved to another project. Of
  its scheduled jobs they see the name and time, not the instructions, and can't change or run
  them.
  Threads from before you made the list count as such. A message from one asks you first.

A thread doesn't start work in a folder that is closed to it.

## Opening one thing to one thread

When its work needs something in a folder marked `"ask"`, the model can ask you to open it: up
to ten files, or one folder. The question names them and says why, and which model on whose
servers will read them. Only you can answer it, in Auto too. Where nobody is there, as in a
scheduled job or `koda exec`, it stays closed.

| Your answer | What it opens |
|---|---|
| **Open once** | Until this turn ends, to Koda's own file tools. No command reads it, since one could run on after the turn |
| **Open for this thread** | Until the thread closes or Koda restarts, to commands in the sandbox too |
| **Keep closed** | Nothing |

Either way it is read-only, and a command you let out of the sandbox doesn't get it, as that
can send it anywhere. In an opened folder, a folder that your list closes by itself stays
closed, and so does the `.git` of every repository that is in it then. To take back what you
opened for a thread, close the thread, or mark the folder **Never** and leave it so. Sub-agents don't get it.
If you switch the thread to another model, that one reads on. From then on the thread counts as
one that could read it, so threads that can't don't read that thread. What it writes elsewhere,
such as a summary in an open folder, any thread can read.

## What isn't

- **[MCP servers](./mcp.md)** run as ordinary programs with your full access. One that reads
  files reads private ones too.
- **Copies elsewhere:** a clone of the repository, a backup, another program's logs, or a second
  name for the file (a hard link). List those folders as well. So with a repository that keeps
  its data apart, with no `.git` in the folder, as some do for dotfiles.
- **A worktree you made elsewhere** of a repository that lies inside a private folder. List it,
  too.
- **What was read before.** It stays in that thread, and with its provider.
- **A background command that runs already.** It keeps to the list as it was when it started. So it
  reads a folder you close later, and a copy you make in a new worktree meanwhile. On Linux it
  can also read a closed file, or the whole folder, that you or an editor replace while it runs.
- **Servers and other computers.** A command outside the sandbox can reach a server on this one,
  such as Jupyter or a Docker that listens on a port, and use `ssh`, also to log in here if you
  allow that. On Linux a command, also in the sandbox, can connect to a program's socket, but for
  those in `/run/user` and those of Docker and the like.
- **What a command leaves for later.** One that you let out of the sandbox can write a file that
  your shell or another program runs afterwards.
- **You.** The desktop app shows you every file, and lines you comment on or paste go to the
  model.

**On Linux, some links stop every command,** since nothing keeps a command from replacing one: a
link that leads to a private folder, or a `.git` that is a link, in a folder you can write. The
message names it. Put what it leads to in its place, or list the folder by its real path.

If a path in the list is gone, Koda says so when it starts. If the list can't be read, as after a
mistake in `config.toml`, no thread starts work until it can, and in one that works already only
MCP tools run.
