# Session management

Koda saves every conversation on your machine as it goes, by project.

```bash
koda resume                   # pick from the list
koda resume --last            # the latest one in this project
koda resume a3f8bc "go on"    # by ID; the start of it is enough

koda fork a3f8bc "try it the other way"     # a copy; the original stays as it was
koda archive a3f8bc           # out of the lists, but kept
koda unarchive a3f8bc
```

`koda exec resume` and `koda exec fork` do the same [without the TUI](./headless.md). In the
TUI there are `/resume`, `/fork`, `/archive`, `/rename` and `/new`
([Slash commands](./commands.md#the-session)).

- **A resumed session keeps its model and mode,** whatever you used last. `--mode` and
  `--model` change them.
- **`--last` skips sub-agents' sessions.** Open one by its ID.
- **If the last turn was interrupted,** Koda says so. Type `continue` to pick it up.
- **A session's name** is the start of your first message until you `/rename` it.

## Finding one

In the list, type to search: names, first messages, IDs and dates, then everything said in the
project's sessions, tool calls included.

If nothing has your exact text, Koda looks for less exact matches: the same words joined
differently (`duty_code`, `duty code`), then all the words in one message, then all of them
anywhere in one session.

## Archiving a session

Archiving hides a session from the lists without deleting it. `Tab` in the `/resume` list
shows the archived ones, and opening one there brings it back.

- **An open session is closed first,** and its running turn stopped.
- **Its sub-agents' sessions go with it.** A fork stays.
- **Its own worktree is removed,** unless that would lose uncommitted changes or commits on no
  branch: then Koda refuses and says so.

`/resume delete <id>` deletes one of the project's sessions for good. Bring an archived one back
first.

## A session in its own worktree

`koda --worktree` starts the session in a new git worktree, so that its edits stay apart from
your checkout and from other sessions':

- **Where:** in `~/.config/koda/worktrees/`. Koda prints the path.
- **What:** your project's last commit. Uncommitted changes stay in your checkout.
- **No branch:** make one there before you commit: `git switch -c my-change`.
- **Afterwards** it stays until you archive the session, or remove it with `git worktree
  remove <path>`.

To go on with a conversation in a worktree, fork it there. Commit first what the copy should
see:

```bash
koda fork a3f8bc --worktree "now build it"
```
