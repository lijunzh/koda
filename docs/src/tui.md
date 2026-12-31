# The terminal interface

`koda` opens a full-screen interface: the conversation, the input box under it, and a
status bar with the [mode](./approval.md), the [sandbox](./sandbox.md), the model and how
much context is left. Type a message and press `Enter`.

`?` on an empty prompt shows the keys, and `/help` the [commands](./commands.md).

## What a turn shows

The steps between your prompt and the answer are folded, so the answer is easy to
find:

```text
  ∴ Thought for 12s (ctrl+o to show thinking)
● Read 3 files, searched 2 patterns, ran 4 commands (ctrl+o to expand)
● Bash cargo test
  │ running 42 tests …
  ───
  All tests pass. The parser now …
```

Commands that change something show their first lines, those that failed their last ones
too, and edits show their whole diff.

- **`Ctrl+O`** shows every step in full, and back.
- **A click** on a row opens just that one. From the keyboard, `F4` picks a row,
  `↑`/`↓` move, `Enter` opens it and `Esc` leaves.
- **[`/focus`](./commands.md#how-a-turn-is-shown)** folds a finished turn to its prompt,
  one line and the answer.

While a turn runs, a line above the input says what Koda is doing, with the model's
plan under it.

## While Koda works

- **`Enter`** sends your message into the running turn, with the files and skills it
  mentions and its images. The model reads it at its next step, which is how to correct it
  midway.
- **`Tab`** queues it for after the turn. `Alt+Up` takes the last queued message back.
- **`Esc`** stops the turn. What it hadn't read and what you queued come back to the input
  box.
- **Commands** that start a turn of their own, such as `/compact` and `/review`, wait for
  its end. `/stop`, `/side` and `/goal` run at once; others don't run during a turn.

The `Next` and `Queued` previews show messages of up to 80 characters in full.
For longer messages, they show the first 79 characters followed by `…`.
Only the preview is shortened.

**When the model asks a question** with choices, pick one with `↑`/`↓` and `Enter`, or press
its number. To answer in your own words, start typing. `Esc` stops the turn. When it asks to
read something in a [private folder](./private-folders.md#opening-one-thing-to-one-thread),
only its three answers count, and `Esc` keeps it closed. The same goes for the question whether a
thread may read [the Mac's calendar, mail and messages](./mac-apps.md), where `Esc` is a no for this time.

**The panel above the status bar** lists running sub-agents and background commands.
`↓` on an empty prompt goes into it: `x` stops a row, and `Enter` opens a sub-agent's own
thread, where what you type goes to it. `Ctrl+C` on an empty prompt comes back.

## Going back

`Esc` twice on an empty prompt, or [`/rewind`](./commands.md#rewind), lists the prompts you
sent. `Enter` takes the one you pick, and everything after it, out of the conversation and
puts it back in the input box. Files stay as they are; use git to undo changes.

## Side conversations

`/side` asks a question about the work without adding it to the thread:

```text
/side which file held the retry settings?
```

It knows the whole conversation and can look things up, but is told to change nothing
unless you ask it to.
The main thread goes on, even in the middle of a turn. `Ctrl+C` on an empty prompt goes
back, and the side conversation is deleted.

## Keys

| Key | What it does |
|-----|--------|
| `Enter` | Send the message |
| `Shift+Enter`, `Alt+Enter` | A new line. Some terminals pass on only `Alt+Enter` |
| `Tab` | Complete a command, a file or a skill; during a turn, queue the message |
| `/`, `@`, `$` | A list of commands, files, or skills |
| `Shift+Tab` | Switch between Auto and Plan |
| `Esc` | Stop the turn. With no turn running, clear the input, unless vim's Normal mode is on |
| `Esc Esc` | On an empty prompt: go back to an earlier one |
| `↑/↓` | In an empty box: your earlier prompts. In a message: move the cursor |
| `Ctrl+R` | Search your earlier prompts |
| `Ctrl+O` | Every step in full, or folded |
| `Ctrl+T` | During a turn: hide or show the plan |
| `Ctrl+X` | Allow the command that [was held back](./approval.md#the-second-model) last, once |
| `F4` | Open one folded row |
| `PgUp/PgDn`, `Home` | Scroll the conversation; `Home` goes to the top |
| `Ctrl+L`, `End` | Jump to the bottom |
| `Ctrl+V`, `Alt+V` | Paste an [image](./attachments.md#images) |
| `Ctrl+C` | Stop the turn. With no turn running, clear the input; twice quits |
| `Ctrl+D` | On an empty prompt: quit |
| `?` | On an empty prompt: show the keys |

While a turn runs, the keys for scrolling and for earlier prompts don't work, and the lists of
commands, files and skills don't open. The mouse wheel scrolls at any
time.

The keys that answer an approval are in [Trust modes](./approval.md#answering).

### Vim mode

`/vim` turns vim editing on in the input box, for this thread. `vim_mode_default = true`
under `[tui]` in `config.toml` starts every thread with it. `Esc` goes to Normal mode.
It has the basics only:

| Keys | What they do |
|------|--------|
| `i` `a` `I` `A` `o` `O` | Back to typing |
| `h` `j` `k` `l` `w` `b` `e` `0` `$` | Move |
| `x`, `D`, `C`, `dd`, `d` and a move | Delete; `C` then lets you type |
| `yy`, `Y`, `y` and a move, `p` | Copy, and paste after the cursor |

There is no undo, and no counts, text objects or `:` commands.

## Notifications

When a turn ends, an approval waits or the model asks a question, and the terminal isn't
in front, Koda tells you: with a desktop notification in Ghostty, iTerm2, Kitty, Warp and
WezTerm, and with the bell elsewhere.

```toml
[tui]
notifications = true                  # or false, or a list of events
notification_method = "auto"          # or "osc9", "osc777", "bel"
notification_condition = "unfocused"  # or "always"
```

The events are `agent-turn-complete`, `approval-requested` and `user-input-requested`.

If nothing comes, your terminal may not report when it loses focus: set
`notification_condition = "always"`. In tmux, add `set -g focus-events on` and `set -g
allow-passthrough on` to `~/.tmux.conf`. In iTerm2, turn on its alerts under Settings →
Profiles → Terminal.
