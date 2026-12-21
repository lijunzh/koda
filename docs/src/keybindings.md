# Keybindings

## Input

| Key | Action |
|-----|--------|
| `Enter` | Send message, including during inference, when the model gets it in the current turn (slash commands rejected mid-inference — press `Esc` first) |
| `Alt+Enter` | Insert newline (multi-line input) |
| `Tab` | Autocomplete slash commands and `@file` paths; during a turn, with nothing to complete, queue the message for after the turn |
| `Alt+Up` | During a turn, with the input box empty: take the message queued last back into it |
| `Shift+Tab` | Switch the mode: Auto ↔ Plan |
| `↑ / ↓` | Cycle through input history |
| `↓` | On an empty prompt, with sub-agents or background processes running: focus the panel above the status bar. Then `↑`/`↓` move, `Enter` opens a sub-agent's session (what you type goes to it; `Ctrl+C` on an empty prompt returns), `x` stops the row's work, `Esc` leaves; see [the activity overlay](./commands.md) |
| `Ctrl+R` | Reverse history search |
| `Ctrl+O` | Every step in full (each call, its output, the thinking), or folded again (works mid-turn); see [What a turn shows](./tui.md#what-a-turn-shows) |
| `Ctrl+T` | During a turn: hide or show the plan under the status line |
| `F4` | Focus a folded row: then `↑`/`↓` move, `Enter` opens or closes it, `→` opens, `←` closes, `Esc` or `F4` leaves; a click on a row opens or closes it too |
| `Ctrl+V` / `Alt+V` | Paste the image on the clipboard as an `[Image #N]` marker (`Cmd+V` too in iTerm2); see [Images](./attachments.md#images) |

## Navigation

| Key | Action |
|-----|--------|
| `PgUp / PgDn` | Scroll history one page up / down |
| `Home` | Jump to top of history |
| `End` | Jump to bottom (latest output) |
| Mouse scroll | Scroll conversation history |

## Session control

| Key | Action |
|-----|--------|
| `Esc` | Cancel current inference and its sub-agents |
| `Ctrl+C` | Cancel current inference and its sub-agents |
| `Ctrl+D` | Quit koda (on an empty input; a running turn stops first) |

Background processes keep running; `/stop` stops them, during a turn too.
`Esc` and `Ctrl+C` also stop the turn while an approval, a question or the
loop-cap prompt is open. To say no and let the model carry on, press `n` at an
approval, or `f` to tell it why. To skip a question, press `Enter` with no answer.

## Editor (composer)

Deletion chords inside the input composer. The redundant variants exist
so users coming from different terminals / OSes hit a working binding
on the first try, as in Codex's default keymap.

| Key | Action |
|-----|--------|
| `Backspace` &middot; `Shift+Backspace` &middot; `Ctrl+H` | Delete character before cursor |
| `Delete` &middot; `Shift+Delete` &middot; `Ctrl+D`¹ | Delete character after cursor |
| `Alt+Backspace` &middot; `Ctrl+Backspace` &middot; `Ctrl+Shift+Backspace` &middot; `Ctrl+W` | Delete word before cursor |
| `Alt+Delete` &middot; `Ctrl+Delete` &middot; `Ctrl+Shift+Delete` | Delete word after cursor |

¹ `Ctrl+D` deletes a character only when the input has content; on an
empty input it quits koda (see *Session control* above).

## Approval prompt

These keys appear when the agent asks to execute a tool:

| Key | Action |
|-----|--------|
| `y` | Approve this action |
| `s` | Approve, and don't ask again this session for the same kind of call ([what it covers](./approval.md#allow-for-this-session)) |
| `n` | Reject this action |
| `f` | Reject and type written feedback explaining why |
| `Esc` / `Ctrl+C` | Stop the turn; the action does not run |

## Vim mode

Toggle with [`/vim`](./commands.md#vim), or start every session in it
with `vim_mode_default = true` under `[tui]` in `config.toml`, as in
Codex. Once enabled, the input composer behaves like a single-buffer vi.

**Modes:** Insert ↔ Normal (`Esc`). `/vim` turns it on in Normal mode, as
Codex's does; `vim_mode_default` starts a session in Insert mode.

| Mode | Keys | Action |
|------|------|--------|
| Normal | `i`, `a`, `o`, `O`, `I`, `A` | Re-enter Insert at various positions |
| Normal | `h j k l` | Move cursor left/down/up/right |
| Normal | `w`, `b`, `e` | Word forward / back / end-of-word |
| Normal | `0`, `^`, `$` | Beginning of line / first non-blank / end of line |
| Normal | `gg`, `G` | Jump to first / last line |
| Normal | `x`, `dd`, `yy`, `p`, `P` | Delete char / line · yank line · paste after / before |
| Normal | `cc`, `ci<delim>`, `ca<delim>` | Change line / inside / around delimiter |
| Normal | `dw`, `db`, `de`, `d$`, `d0` | Delete by motion |
| Normal | `u`, `Ctrl+R` | Undo · Redo |
| Normal | `:` | (Reserved — no commands wired yet) |

**Caveat:** Vim mode is per-session and the slash command toggles it
on/off; it does not persist across koda restarts. The setting also does
not affect Approval-prompt keys above (those remain `y`/`s`/`n`/`f`/`Esc`).

## Composer key hints

A single-line footer below the input shows context-sensitive key hints
(e.g. `Enter send · Alt+Enter newline · Tab complete`). The hints update
based on whether the input is empty, has content, has an active dropdown,
or is in vim mode.
