# Thread management

Koda saves every conversation on your machine as it goes, by project.

| Command | What it does |
|---|---|
| `koda resume` | Pick from the list |
| `koda resume --last` | The latest one in this project |
| `koda resume a3f8bc "go on"` | By ID; the start of it is enough |
| `koda fork a3f8bc "try it the other way"` | A copy; the original stays as it was |
| `koda archive a3f8bc` | Out of the lists, but kept |
| `koda unarchive a3f8bc` | Back in the lists |

`koda exec resume` and `koda exec fork` do the same [without the TUI](./headless.md). In the
TUI there are `/resume`, `/fork`, `/archive`, `/rename` and `/new`
([Slash commands](./commands.md#the-thread)).

- **A resumed thread keeps its model and mode,** whatever you used last. `--mode` and
  `--model` change them.
- **The start of an ID** finds the threads of the folder you are in. For one of another
  folder, give the whole ID.
- **`--last` skips sub-agents' threads.** Open one by its ID.
- **If the last turn was interrupted,** Koda says so. Type `continue` to pick it up.
- **A thread's name** is the start of your first message until you `/rename` it.

## Finding one

In the list, type to search: names, first messages, IDs and dates, then everything said in the
project's threads, tool calls included.

If nothing has your exact text, Koda looks for less exact matches: the same words joined
differently (`duty_code`, `duty code`), then all the words in one message, then all of them
anywhere in one thread.

## Archiving a thread

Archiving hides a thread from the lists without deleting it. `Tab` in the `/resume` list
shows the archived ones, and opening one there brings it back.

- **An open thread is closed first,** and its running turn stopped.
- **Its sub-agents' threads go with it.** A fork stays.
- **Its own worktree is removed,** unless that would lose uncommitted changes or commits on no
  branch: then Koda refuses and says so. One with a submodule checked out is kept, as git keeps
  it; `git worktree remove --force <path>` removes it, and the submodule's repository with it.

`/resume delete <id>` deletes one of the project's threads for good. Bring an archived one back
first.

## A thread in its own worktree

`koda --worktree` starts the thread in a new git worktree, so that its edits stay apart from
your checkout and from other threads':

- **Where:** in `~/.config/koda/worktrees/`. Koda prints the path.
- **What:** your project's last commit. Uncommitted changes stay in your checkout.
- **No branch:** make one there before you commit: `git switch -c my-change`.
- **Afterwards** it stays until you archive the thread, or remove it with `git worktree
  remove <path>` (`--force` for one with a submodule, which deletes the submodule's repository).

To go on with a conversation in a worktree, fork it there. Commit first what the copy should
see:

```bash
koda fork a3f8bc --worktree "now build it"
```
