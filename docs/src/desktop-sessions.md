# Sessions and the window

## The top bar

The window opens at 1200 by 800 the first time (smaller if the screen is),
as Claude Code's desktop app does, and after that where you left it, at the
size you left it, maximized or not. If that place is on a display no longer
connected, it opens at the first size again.

The top bar drags the window; on a Mac the window's own buttons sit
in it. Beside them are three of the app's: hide or show the session list
(Cmd+B), and **Back** and **Forward** (Cmd+[ and Cmd+]), which step
through the sessions you were in, in the order you used them, as a
browser does with pages. Moving to another pane of a split view and
opening the new-session screen count too. The app remembers whether the
list was hidden.

## The session list

The session list, on the left, shows every folder's sessions, the most
recently active first. A small spinner marks a session whose turn is
running, and *needs you* one that waits for an approval or an answer. The
list stays current when the TUI or another window starts, renames or
deletes a session. Hover a session for its **…** menu (or right-click it):
open it, open it in split view, rename, fork,
[archive](#archiving-a-session) or delete it.

**Search** narrows the list by name as you type. From the second
character it also looks through what was said: under the names that match,
**In conversations** lists the sessions in which you, Koda or a tool call
used the text, each with the words around the first place it occurs. The
text is looked for as written first, letters in either case; when no
session has it, Koda looks for the same words with other spacing, `_` or
`-` between them, then for all the words in one message, then for all of
them anywhere in a session ([how](./sessions.md)), and marks the words it
found. What tools returned and Koda's thinking aren't searched. Click a
result to open the session at that place. While [**Archived**](#archiving-a-session) is showing, Search
looks through the archived sessions instead.

Renaming, forking and deleting are also in the menu beside the session's
title ([Working in a session](./desktop-conversation.md#the-sessions-title-and-its-menu)).
Delete asks first, and can't be undone; archive can.

## Starting a session

**New session** (Cmd+N) opens an empty session with the prompt box. Under
the box, pick the folder Koda works in (one you've used before, or
**Open folder…**), the model and the mode. The session starts with your
first prompt. A session always works in the folder it started in.

In a git repository, **Worktree** sits beside the folder, off at first, as
Claude Code's toggle does. Turned on, the session works in a checkout of its
own, so the folder's files stay as they are: a detached copy of the
repository's `HEAD` in Koda's worktrees folder (`~/.config/koda/worktrees`),
as `koda --worktree` makes one. Make a branch there before you commit; Koda
or you can.

The model menu also lists other providers' models under **More models**, so
a new session can start on any provider you've set up.

## Side by side

To work in two sessions at once, Option-click a session in the list, choose
**Open in split view** from its menu, or drag it onto the window. Each pane
is a full session: its own conversation, prompt box and Changes pane. The
pane you're not working in steps back a little. Clicking a session in the
list opens it in the pane you last used; a session that's already open goes
to its pane. ✕, or Cmd+Ctrl+W, takes a session out of split view. Up to four
sessions fit side by side.

## Archiving a session

**Archive**, in a session's **…** menu or the menu beside its title, puts a
session away without deleting it. It leaves the session list, here and in
the TUI, and its pane closes. Archiving doesn't wait: a turn running in the
session stops, saved as interrupted. The sessions of its sub-agents go with
it, and so do its Terminal shell and Browser page, whether or not it is on
screen; deleting a session closes them too.

A session with a worktree of its own loses it when archived, as in Claude
Code's app: one with nothing to lose is removed at once (files git ignores
don't count). One with uncommitted changes, or with commits on no branch
(the worktree is detached, so a commit there is kept only by a branch), asks
first, in a system dialog that says which, and **Archive anyway** removes it
with them. To keep the work, cancel, put it on a branch (`git switch -c
<name>` in the worktree, then commit) and archive again. Brought back, the
session works in the repository's folder.

A fork of a worktree session works in the same worktree, which stays while
either goes on, as Claude Code keeps a worktree another session is still
in: archiving one leaves the worktree, with any changes in it, to the
other, and only archiving the last asks about its changes and removes it.
A side chat doesn't hold the worktree: archiving its session closes it.

**Archived**, under Search, shows the sessions put away, the most recent
hundred. Click one to read it: its conversation and changes show, with
**Unarchive** where the prompt box would be. **Unarchive** (there, in the
session's menu, or in its **…** menu in the Archived list) brings it back
to the session list, ready to go on. Click **Archived** again to return to
the session list.

`koda archive` and `koda unarchive` do the same from a terminal
([Sessions](./sessions.md#archiving-a-session)).

## With the terminal

The app and the TUI show the same sessions, through the same
[background server](./background-server.md). A session started in the app
is in `koda resume`'s list; one started in the TUI appears in the app's
list as it starts. Both can have one session open at once, and each shows
what happens in the other.
