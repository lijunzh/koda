# Private folders

By default the model can read any file you can. A private folder is closed to it: no thread
reads or changes what is in one, unless its [project](./projects.md) opens it.

```toml
# ~/.config/koda/config.toml
[folder_access]
"~/notes/family" = "ask"
"~/notes/family/recipes" = "open"
"~/notes/passwords.md" = "deny"
```

| Value | What it means |
|---|---|
| `"ask"` | Closed. A project can open it for its own threads |
| `"deny"` | Closed for good, with all that is in it. No project opens it |
| `"open"` | Open, for one inside a closed folder |

A path is a folder or a file, from `/` or `~/`, without patterns. The nearest one above a file
decides. A change holds from the next thing a thread does. Only your own config file counts,
and no tool of the model's can change it while something is closed.

**A project's own list** goes over yours: it can open what you marked `"ask"`, and close more.
Programs that speak to [`koda serve`](./serve.md) set it, as `folderAccess` in `project/create`
and `project/update`. The desktop app has no switch for it yet.

## What is closed

- **The file tools** (`Read`, `Write`, `Edit`, `Grep`, `Glob`, `List`) and files you mention
  with `@`. A search leaves out what is closed. That includes an open folder inside a closed
  one, which the model finds only by its path.
- **Commands,** in the [sandbox](./sandbox.md) and out of it. One you let out of the sandbox runs
  in another that closes little else: private folders, Koda's settings, and ways to have
  another program act for it, such as Docker, `launchctl`, Apple events or `sudo`. Run what
  needs those in a terminal. With no sandbox on your machine, no command runs.
- **Sub-agents and scheduled jobs.** They have what their thread or project has.
- **Git in that repository.** Its history holds every version of every file, so all of its
  `.git` is closed, also to `git status` and `git commit`. The same folder in the repository's
  other worktrees is closed too.
- **Most of Koda's own folder,** `~/.config/koda`: its logs, the prompts you typed and backups of
  its database can quote what is private.
- **Threads that could read more.** A thread that had a folder open can quote it, so threads that
  have it closed can't search or read that one, even after it has moved to another project.
  Threads from before you made the list count as such. A message from one asks you first.

A thread doesn't start work in a folder that is closed to it.

## What isn't

- **[MCP servers](./mcp.md)** run as ordinary programs with your full access. One that reads
  files reads private ones too.
- **Copies elsewhere:** a clone of the repository, a backup, another program's logs, or a second
  name for the file (a hard link). List those folders as well.
- **What was read before.** It stays in that thread, and with its provider.
- **A background command that was started** while the folder was open.
- **Other computers.** A command outside the sandbox can use `ssh`, also to reach this one if
  you let it log in here.
- **What a command leaves for later.** One that you let out of the sandbox can write a file that
  your shell or another program runs afterwards.
- **You.** The desktop app shows you every file, and lines you comment on or paste go to the
  model.

If a path in the list is gone, Koda says so when it starts. If the list can't be read, nothing
runs until it can.
