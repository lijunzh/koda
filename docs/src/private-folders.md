# Private folders

By default the model can read any file you can. A private folder is closed to it: no thread
opens or changes the files in one, unless its [project](./projects.md) opens it, or you let the
thread read something there.

**It keeps the folder closed, not what is in it a secret.** The same words can stand elsewhere:
in git's history, in an earlier thread, in a copy. And a command that you approve can have
another program, such as Docker, read the folder for it. [What it doesn't
protect](#what-it-doesnt-protect) has the list.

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
  - **On macOS some programs don't work there,** also after your yes: `sudo`, `ps`, `top` and
    `pgrep`, the clipboard, Apple events, and what starts a sandbox of its own, as Homebrew
    and Swift do for a build. Run those in a terminal.
  - **On Linux a command in the sandbox doesn't reach Docker, your service manager and the like,**
    and your folder in `/run/user` is closed to it. If your `TMPDIR` or project is in there, the
    rest is closed. It can connect to another program's socket elsewhere.
  - **On macOS a command can learn about a file there,** if it knows its name: that it exists, its
    size, dates, owner and permissions, and where a link leads. Git needs that, or it would take
    the private files for deleted. What is in them, and which files there are, stays closed.
- **Some of git, in a repository with a private folder in it.** It can't read or change those files.
  - **On macOS** a commit of all changes fails when you changed one of them. A checkout that has
    another version of one goes through and leaves yours as it was, which git then shows as changed.
    A merge or a rebase stops, and can leave some of its other files in the project.
  - **On Linux** git can't tell that they are there, and would commit that they are deleted. So its
    own folder is read-only: no commit, `git add`, new branch or fetch, also when git ignores the
    private file. That holds for all of the repository's worktrees if the private folder is in the
    main one. If it is in a linked worktree, only that one can't commit.

  Do that in a terminal.
- **Sub-agents and scheduled jobs.** They have what their thread or project has. A thread can't
  change or run a job whose project opens a folder that is closed to the thread.
- **Koda's own settings:** `config.toml`, the global `AGENTS.md`, and your agents and skills. A
  thread that has a folder closed can't change them, also not with your yes.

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
closed. To take back what you opened for a thread, close the thread, or mark the folder
**Never** and leave it so. Sub-agents don't get it. If you switch the thread to another model, that one reads on.

## What it doesn't protect

- **Git's history.** It holds every version of every file, also of those in a private folder that
  is in the repository. A command such as `git show` or `git log -p` reads it, and Koda doesn't
  ask. To close the history too, put the repository's `.git` on the list; git then doesn't work
  there at all.
- **Threads.** What one has read, others can [search and read](./projects.md#what-other-threads-can-read)
  there, and it can tell them in a message. So with threads from before you made the list. To
  keep one from the others, give it a project that isn't open to them, or delete it.
- **Copies:** another checkout of the repository, also one Koda makes for a thread or a sub-agent
  that works in a [worktree](./threads.md#a-thread-in-its-own-worktree); a clone, a backup, a second name for the file (a
  hard link). List those folders as well.
- **The prompts you typed,** which can quote a file, and [a log you have Koda
  write](./troubleshooting.md#the-log) with `log_dir`. The prompts are in
  `~/.config/koda/history.jsonl`. Koda's saved keys, sign-ins, threads and own log there are always
  closed to commands and file tools.
- **Commands that you approve.** One that you let out of the sandbox can ask a program that isn't
  held to the list, as Docker, which can open any folder, or your service manager on Linux. In
  Auto the [second model](./approval.md) can give that yes in your place. It can also reach a server
  on this computer, use `ssh`, and write a file that your shell runs later.
- **[MCP servers](./mcp.md).** They run as ordinary programs with your full access. One that reads
  files reads private ones too.
- **What was read before.** It stays in that thread, and with its provider.
- **A background command that runs already.** It keeps to the list as it was when it started. So it
  reads a folder you close later. On Linux it
  can also read a closed file, or the whole folder, that you or an editor replace while it runs.
- **You.** The desktop app shows you every file, and lines you comment on or paste go to the
  model.

**On Linux, some links stop every command,** since nothing keeps a command from replacing one: a
link that leads to a private folder, in a folder you can write. The message names it. Put what it leads to in its place, or list the folder by its real path.

If a path in the list is gone, Koda says so when it starts. If the list can't be read, as after a
mistake in `config.toml`, no thread starts work until it can, and in one that works already only
MCP tools run.
