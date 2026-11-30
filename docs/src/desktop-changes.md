# Reviewing changes

**Changes** opens as a pane in the side panel (Shift+Cmd+D, the side
panel's list, or a file in the Activity panel's Changes card). In a git
repository it shows everything the working tree changes, as Claude Code's
pane does: the menu at the top reads **origin/main → working tree**, so the
files a command changed (`sed`, a formatter, a script), a sub-agent's edits
and files a command created are all there, as well as Koda's own edits. It
is read again when a turn ends, a moment after Koda edits a file, and when
you come back to the window.

The comparison is with the closest commit a remote has, as Codex's
`gitDiffToRemote` finds it: the branch's fork point from the remote branch
`HEAD` is fewest commits ahead of (`origin` first). So on a branch, the pane
shows the whole branch's work, commits included; on `main` with nothing
unpushed, your uncommitted changes. A repository without a remote compares
with the last commit (**HEAD → working tree**). New files that git doesn't
ignore show as added.

The menu also lists each turn's own edits, the latest first: Koda's Edit and
Write changes in that turn alone, as Codex's turn diff has them. Outside a git
repository, that is all the pane can show.

Each file is a row with its added and removed counts; click the row to fold
it. Unchanged lines between the changes are folded to a count, and a bar at
the left marks each added or removed line.

At the right of the pane's header, as in Claude Code's:

- **Find in changes** (Cmd+F) finds text in the changes, ignoring case, and
  says which match of how many is shown. Enter goes to the next,
  Shift+Enter to the one before; Esc closes it. A folded file opens when a
  match in it comes up.
- **Show files** (Shift+Cmd+Y) shows or hides the file list, a column at the
  right with each changed file and its counts: a new file's name in green, a
  removed one's in red, and the file at the top of the diff marked. A long
  name is cut in the middle so its end shows. Click a file to jump to it,
  unfolded. Under the files, **Turns** lists what the pane can show, **All
  changes** or one turn's own edits, where Claude's lists commits. The list
  shows from the start; the pane remembers if you hide it.
- **⋯** has both of those, **Collapse all files** and **Expand all files**,
  **Word wrap** (on at first) and **Refresh**, which reads the working tree
  again.

To comment, hover a line and click the **+** beside its number. Enter adds
the comment. Cmd+Enter, or **Send**, sends all your comments to Koda as one
message, each with its file, line number and the line itself. If a turn is
running, they're added to it; otherwise they start the next turn.
