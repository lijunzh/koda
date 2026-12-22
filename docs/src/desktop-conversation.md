# Working in a session

## The conversation

The conversation streams in as Koda works. What Koda does between two
messages (reads, searches, commands, edits) folds into one quiet line such
as "Read 3 files, ran 2 commands, edited 1 file"; click it to see each
call and what it printed. When one file changed, the line names it, as
Claude Code's does ("Read 1 file, edited greeting.txt +1 −1"); click the
counts to open it in **Changes**, beside the conversation. Long output folds to its first lines; click to
see the rest. A reply and each code block have a **Copy** button.

There are three views: Normal, Thinking (the model's thoughts too, under "Thought
process") and Verbose (every tool call on its own). Ctrl+O cycles them; they're also under
**Transcript view** in the session's menu.

The model's plan shows as a checklist above the prompt box while a turn
runs; Ctrl+T hides or shows it.

What Koda says about the session shows where it happened, in the TUI's
words: a retry ("Rate limited. Retrying in 2s (attempt 1/5)..."), a warning, the loop guard
nudging or stopping the model, an error, and, with a goal set, each check
("Goal check: not met yet.") and a goal put on hold. A check's reason shows in
the Verbose view, as Claude Code shows it behind Ctrl+O. These lines are live:
a session opened again later doesn't show them.

A goal set with `/goal` shows above the prompt box as Claude Code shows one,
`◎ /goal active · 12m`, while it is set and not yet met. Click it, or type
`/goal` alone, to see the goal, its time and tokens and its last check, with
**Pause**, **Resume** and **Clear**. Opening a session whose goal is active
goes on with it at once, as Codex does; stopping a turn (Stop, or Esc in the
box, at an approval or at the step limit) pauses the goal, as Codex's TUI does,
until you resume it. The step-limit card's own Stop ends only the turn.

**Cmd+F** finds in the conversation, as Codex's app finds in a thread: a bar
over its top right says how many matches there are and which one is shown;
Enter or the arrows go to the next, Shift+Enter to the one before, and Esc
closes it. It finds what the conversation shows, so Verbose (Ctrl+O) finds in
every call's output too. With the keyboard in a side pane (Changes,
Terminal), Cmd+F finds there instead.

## The prompt box

Enter sends, Shift+Enter adds a line. While a turn
runs, Enter adds your message to it, and Stop (or Esc) ends it. An added
message waits above the box until Koda reads it, at its next step. If the
turn is stopped or fails first, the message comes back to the box, in front
of anything you typed meanwhile.

You can type as soon as a session shows. If you press Enter while it is
still opening, the line above the box says so, and the message is sent once
the session is open. Esc, or changing the text, takes it back. If the session
can't be opened, the text stays in the box and the reason shows.

### A suggested prompt

As in Claude Code's desktop app, after Koda replies the empty box can show
a suggested next prompt in gray. **Tab** or **→** puts it in the box, to
edit or send with Enter; Enter alone doesn't send it, and typing your own
hides it. It shows only while the box is empty, with nothing attached, and
goes once the next turn starts. Koda makes each suggestion with one short
request to the session's model after the reply, on the turn's own
conversation so the provider's prompt cache covers it: on a paid model it
costs that request, on a local one it takes the model for a moment.
A new turn stops a request still running. Turn them off with **Prompt
suggestions** in **Settings > Conversation** (`prompt_suggestions = false`
in `config.toml`); a session takes the change when it next starts or
resumes. Sessions started in the terminal UI, side chats and sub-agents get
none.

### Commands and skills: `/` and `$`

As in Claude Code's desktop app, **`/`** at the start of the box (or after a
space) opens a menu above it:

- **Skills** first: three of the session's skills, the ones you pick most
  leading, then **All skills**.
- **Commands**: **/model**, **/plan** and **/compact**, then **All commands**.
- Typing filters both: an exact name first, then an alias, a name that starts
  with what you typed, one that contains it, then a description's words. Up to
  four of each show, then a row for the rest.
- Arrow keys move, Enter or Tab picks, Esc closes it, and the space after a
  name closes it too. A path such as `/usr/bin` opens nothing.

A picked command goes into the box as `/name`; Enter runs it, with whatever
you typed after it. The commands are the TUI's, from one table both read
(`koda-protocol/src/slash_commands.json`), as Claude Code's terminal and
desktop app share one set: a command means the same in both. The app runs
these itself:

| Command | What it does in the app |
|---|---|
| `/btw`, `/side` `[question]` | Opens the side chat, and asks the question there |
| `/model`, `/provider` | Opens the model menu (other providers are under **More models**) |
| `/plan` `[prompt]` | Switches to Plan, and sends the prompt if there is one |
| `/compact` | Compacts the conversation |
| `/rename` `[name]` | Renames the session, or starts editing its title |
| `/memory` | Opens the folder's instruction file (`AGENTS.md`, say) in Files, as the Environment card's **Instructions** does; with none, says `/init` drafts one |
| `/init` | Has the model write an `AGENTS.md` for the folder, as the TUI's `/init` (and **Draft for me**) does; with an instruction file there already, it leaves it alone |
| `/rewind` `[n]` | Alone, or Esc twice in the empty box, lists the prompts you sent in this session, newest first, to pick the one to go back before: `↑`/`↓` move, Enter rewinds, Esc closes, and so does text in the prompt box. With n, takes the last n turns out of the conversation. Files those turns changed stay as they are, as Claude Code's **Restore conversation** keeps the code. The prompt goes back in the box, to edit or send again |
| `/fork`, `/archive` | Forks or archives the session |
| `/diff` | Opens Changes |
| `/review` `[branch \| commit \| instructions]` | Reviews the working tree's changes, or the branch, commit or instructions named, as the TUI's [`/review`](./commands.md#review). The findings come back as a [Code review card](./desktop-changes.md#code-review) |
| `/status`, `/context` | Shows the Activity panel |
| `/mcp` `[verbose \| reconnect]` | Opens the **MCP servers** dialog, as Claude Code's: each server's state (Connected, Starting, Failed to connect, with why), **View details** (its tools), **Reconnect** for one that isn't connected, and **Sign in** or **Sign out** for an HTTP server; sign-in opens in your browser. `/mcp verbose` opens every server's details; `/mcp reconnect` reloads them at once. Add or remove servers with `koda mcp` in a terminal |
| `/goal` `[objective \| pause \| resume \| clear \| budget]` | Sets or changes the goal; `/goal budget 200k` (or `off`) sets its token budget; alone, shows the goal above the prompt box |
| `/copy` `[n]` | Copies Koda's last reply, or the nth from last |
| `/stop` | Stops the background commands |
| `/verbose` `[on \| off]` | Switches between the Normal and Verbose views, or sets one |
| `/new`, `/key` | Starts a session, or opens Settings at API keys |
| `/skills` `[query]`, `/help` | Lists the skills (searched for the query), or every command |

A command typed with nothing else runs; a word that isn't a command, or a
command in the middle of a message, goes to Koda as text. TUI commands about
the terminal (`/vim`, `/expand`, `/exit`) say they only work in Koda in a
terminal, and `/resume`, `/agents`,
`/feedback` and `/focus` say they aren't in the app yet.

**`$`** lists the skills alone, as in the TUI and Codex. A picked skill goes
into the box as `$name`, and Koda sends the model its instructions with your
message. A new session's box offers the folder's skills the same way; its
commands wait for the session.

### Attaching files and images

As in Claude Code's desktop app, a file can go with a prompt four ways:

- **The + button** under the box: **Add files or photos** opens the system's
  file dialog, for one file or several.
- **Drop files** (or a folder) from Finder onto the box. Dropped anywhere
  else in the window, a file or link does nothing.
- **Paste** an image, a screenshot say, with Cmd+V; a file copied in Finder
  pastes as that file.
- **Type `@`** and a few letters of a file's name: a list of the session's
  files shows above the box, best match first. Arrow keys move, Enter or Tab
  picks, Esc closes it. The path goes into your text as `@src/main.rs` (in
  quotes when it has a space), as in the TUI.

What is attached shows as chips above the text, an image's with a thumbnail;
the ✕ on a chip takes it off.
A message can be attachments alone. Once sent, its chips show with it in the
conversation. Koda reads each file on this computer and sends it after your
text: an image or a PDF as one, for models that take them; a text file as the
`Read` tool returns it; a folder as its listing (see
[File & image attachments](attachments.md)). A pasted image is saved first,
in a folder of Koda's in the system's temporary folder, and read from there.

Only files you gave the app can be attached: ones you picked, dropped,
pasted, or picked from the `@` list, which searches the session's folder. The
app refuses any other path a page could name, since Koda sends what it reads
to the model.

Under the box are the session's model and mode:

- **The model**, with its effort beside it, opens a menu: the provider's
  models (a number key picks one), **Effort**, and **More models** for the
  other providers you can use. The newest Claude models go by name
  ("Opus 5.6"), as Anthropic's API gives it; picking one still follows its line's newest,
  as its [alias](providers.md#model-aliases) does. **Recommended** marks the
  effort Koda uses when you choose none. A session keeps the provider it started
  with, so picking another provider's model opens a new session on it, in
  the same folder. Cmd+Shift+I opens the menu.
- **The mode**: Auto makes edits and runs sandboxed commands without asking
  (switching to it asks once to confirm); Plan only reads and plans. See
  [Trust modes](approval.md). Cmd+Shift+M opens the menu.

## Approvals and questions

When Koda needs an approval, asks a question, reaches its step limit or an
MCP server asks for something, a card marked **Needs your input** appears
above the prompt box. A question lists its choices one per row, with
**Other** to type your own. The first is the one Koda recommends, marked
**(Recommended)**, and starts picked, so Cmd+Enter takes it; pick another
and press **Submit** (Cmd+Enter), or **Skip**. Esc answers a card as the
TUI's Esc does: an approval stops the turn and pauses an active goal (a
sub-agent's refuses just that call), a question is skipped. It does so from the card's own pane, in the
prompt box or on the card; Esc in an open menu, Find, another text field or
the other pane of a split closes that instead. Answer it there, or in the TUI: whichever answers first wins, and
the other withdraws its card. The app sends a system notification when its
window isn't in front.

## The next step

When a turn that changed files or ran commands is done, Koda may leave a box
under its answer, as Claude Code's desktop app does: a short recap of where
things stand, dimmed, and, when the next move is yours, one question with
one or two answers. The first is the one Koda recommends: press its button,
or Cmd+Enter while the prompt box is empty, and its words go as your next
prompt. The other button sends its own words; to say something else, type
it. The box goes when the next turn starts, or with its close button. A
recap with no question draws no box. The TUI shows the same recap,
question and answers under the turn; type the answer there.

## The session's title and its menu

Click the session's title to rename it. The caret beside it opens the
session's menu: **Rename**, **Fork** (a copy to go on in, leaving this one
as it is), **Transcript view**, **Compact**, **Archive** and **Delete** (after asking).

## Browser

**Browser** (Shift+Cmd+B) is a web page beside the session, as in Claude
Code's desktop app: Back, Forward and Reload, and an address bar
(`localhost:5173` opens over http, a bare name over https). Empty, it offers
**Detect dev server**, which looks for one on the usual local ports. Its
**⋯** has **Open in your browser**, **Copy link**, **Save screenshot**,
**Open HTML file…**, **Viewport** (Responsive, Mobile, Tablet), **Keep
cookies**, **Import cookies…**, **Manage imported cookies** and **Clear
browsing data**. The pane is yours: unlike Claude's,
Koda's model doesn't browse it.

**Keep cookies** is Claude's setting, also in Settings › Browser:

| Setting | What the Browser keeps |
|---|---|
| **Until quit** (the default) | Nothing on disk: cookies, storage and the cache go when Koda quits |
| **Shared** | One saved browser for every session in a project: cookies, local storage and sign-ins survive a restart |
| **Per session** | Each session its own saved browser, so sessions never see each other's sign-ins. The 32 most recently used are kept |

A saved browser also keeps the browser's cache on disk, as Claude's does.
Changing the setting moves open pages over and deletes what the earlier
setting saved; **Clear browsing data** deletes this page's browser's
cookies, sign-ins and site data after asking.

**Import cookies…** brings sign-ins over from your own browser, as Claude's
does, so your sites open signed in:

1. Choose a browser profile: Google Chrome, Microsoft Edge, Brave, Chromium
   or Firefox (not Safari or Arc). **Keep me signed in between sessions**
   sets Keep cookies to Shared first; under Until quit, imported cookies go
   when Koda quits.
2. Koda asks (with Touch ID where the Mac has it) before it lists the sites
   that profile has cookies for. Sites that hold money or sign-ins are
   marked **Bank or payments** or **Sign-in provider**; nothing is chosen
   for you.
3. Choose sites and **Import**. Chrome, Edge, Brave and Chromium encrypt
   cookies with a key in the macOS Keychain, so macOS asks for your Mac
   login password. Choose **Allow**, not **Always Allow**: Koda reads the
   key with macOS's `security` tool, and Always Allow would let any program
   that runs that tool read the key without asking.

Koda copies the chosen sites' cookies and, from a Chromium browser, their
local storage, never passwords. An imported cookie lasts at most 30 days,
and the local storage that came with it goes after 30 days too.
**Manage imported cookies** lists the sites imported into this page's
browser and removes one, cookies and local storage. Koda only reads your
browser's files, from a copy, so the browser may stay open.

Its pages are kept apart from the app: they can't reach Koda, they get no
permission they ask for (camera, location, notifications), and they go only
to web addresses or to the HTML file you opened. The page steps aside while
one of the app's menus or dialogs is open over it.

The page is the session's. Switch to another session and it is kept, out of
sight (never over the other session); come back and it is where you left
it, address, history and all. It closes when you close its tab, archive or
delete the session, or quit the app.

## Files

**Files** (Shift+Cmd+F) shows the session's folder as a tree at the right,
as in Claude Code's desktop app; pick a file to open it beside the tree.
What you type is saved as you go (**Auto save**), and before another file
opens; with it off, Cmd+S saves.
**Filter, or ? to search** narrows the tree by name, and `?` followed by text
searches the whole folder. The **⋯** menu has **Go to file or search**
(Cmd+P), **Show file tree** (Shift+Cmd+Y), **Collapse all folders**, **Word
wrap**, **Auto save** and **Tab size**. The editor is CodeMirror, as
Claude's is: code is in colour, with line numbers, and blocks fold from the
arrow beside their first line; Tab indents, Cmd+Z undoes. The language comes
from the file's name, among the 143 that CodeMirror knows; other files open
as plain text. A file that isn't text, or is over 2 MB, says so instead. Only
files in the session's folder open here, links included only when they lead
inside it.

The tree and the open file follow the disk: a file Koda or a command makes or
changes shows at once, in the folders you have open, and the open file
reloads. If it changes while you have edits not saved, your edits stay and
the pane says **Changed on disk**, as Claude Code's does: **Save** writes
your edits over that version, **Discard** drops them for it. Nothing is
saved over it until you choose, auto save and Cmd+S included, and the file
stays open until you do.

## Terminal

**Terminal** (Cmd+J) is a shell in the session's folder, as in Claude Code's
desktop app. Koda's server runs it, **in Koda's sandbox**: it writes only in
the session's folder and the temporary folders, and has no network, as the
first line says. Its **⋯** menu has **Find in terminal** (Cmd+F),
**Cursor style**, **Blink cursor**, **Copy on select** and **Scrollback**,
then **Restart** and **Open outside the sandbox…**, a shell that runs as
you, which a system dialog asks you to confirm each time.

The shell is the session's, as Claude Code's terminal opens in the
session's folder: switch to another session and it keeps running (a dev
server or a long test run goes on), and coming back shows the same shell
with what it printed meanwhile. Each session has its own. Closing the tab
ends the shell and what it started; so do archiving or deleting the session
and quitting the app.

## Side chat

A side chat asks Koda a question about the session without adding to it, as
Claude Code's side chat does. Press **Cmd+;**, pick **Side chat** in the side
panel, or type `/btw` (or `/side`) in the prompt box; `/btw what was that
config file?` asks at once.

- **It knows the session:** it starts from the conversation so far, and can
  read files and search to look things up.
- **It leaves the work alone:** it is told, in Codex's words, that the
  history is for reference only and to change nothing (files, git, settings)
  unless you ask it to there. It starts no sub-agents.
- **The session goes on:** a turn running there keeps running, and nothing
  said in the side chat reaches it.
- **Closing its tab ends it:** the side chat is deleted. One per session,
  kept while you work in another session (its answers, a turn still
  running, what you typed in its box); it also goes when the session is
  archived or deleted, or when the app quits.

It is the TUI's [`/side`](./tui.md#side-conversations) in a tab: a fork of
the session, never listed, with the same instructions after any
`developer_instructions` of yours. As in Codex, there is none before the
session's first message.

## The side panel and the Activity panel

Two buttons at the top right open what sits beside the conversation. The
**side panel** (Cmd+.) holds panes as tabs, laid out as Claude Code's: the
tab in front is outlined, and each closes from the ✕ that shows when you
point at it. **+** lists every pane with its shortcut: **Changes**
(Shift+Cmd+D), **Browser** (Shift+Cmd+B), **Files** (Shift+Cmd+F) and
**Terminal** (Cmd+J), then **Side chat** (Cmd+;),
**Background tasks** and **Plan**; with none open, the panel lists them. A pane behind
another tab keeps going: a shell keeps running, a side chat keeps
answering. At the tabs' right are the pane's own
buttons, then **Expand**, which gives the panel the session's width until
you collapse it, and **Hide**. Hiding the panel keeps its panes as they
are, out of sight: the Terminal's shell and what it printed, the Browser's
page, a side chat's draft, Changes' comments and unsaved edits in Files are
all there when it shows again.

Each session has its own side panel, as each of Claude Code's sessions has
its own panes. Switch to another session and back, and its panel is as you
left it: its tabs and the one in front, a minimized pane, shown or hidden,
expanded or not, with the Terminal's shell and the Browser's page still
running, the side chat, Changes' line comments not yet sent, and the file
open in Files with its edits not yet saved (if the file changed on disk
meanwhile, Files says so).

Arrange the panes as in Claude Code's app:

- **Move a tab** by dragging it onto another tab: it takes that tab's place.
- **Resize the panel** by dragging its left edge, or with the arrow keys
  when the edge has the keyboard focus. The width is kept for the next time;
  double-click the edge for the panel's first width.
- **Minimize** the Terminal, the Browser or a side chat with the button at
  the tab row's right. It stays small in a corner of the conversation, still
  running, even with the panel hidden. Drag its header to another corner, or
  drag the corner nearest the conversation's middle to resize it. **Expand**
  in its header puts it back in the panel, in front. Minimizing another pane
  puts the first one back in the tab row.
- **Pop out** Changes, Files or the Terminal with the button at the tab
  row's right, to work across screens: the pane opens in a window of its
  own, titled with the pane and the session, and leaves the tab row. The
  conversation goes on in the main window. The Terminal keeps its shell,
  and what it printed, as it moves. **Dock** in the window's header, or
  closing the window, puts the pane back in the panel, in front; so does
  its shortcut. A popped-out Terminal or Files stays open when the main
  window shows another session, its shell running; Changes, which follows
  the session's conversation, closes its window then and is back in the
  session's panel when you return. The windows close with the app's window.

**Background tasks** lists the session's background work and its
sub-agents, as Claude Code's tasks pane does, in groups, **Running** and
**Finished** with their counts: one row a command or sub-agent (one Koda
waits on, or one in the background), with how long it ran, or **Failed** in
red. A command's row opens to show the whole command and its folder, with
**Stop** while it runs; ten finished show at first, then **Show more**, and
the trash at the tab row's right clears them. Koda's server lists only what
still runs, and says so each time it changes, so the list stays current
without the app asking again; the app keeps what finished while it is open.

**Plan**, as Claude Code's Plan pane, holds the plan Plan mode proposed (the
model's `<proposed_plan>`), and opens by itself when one comes, with the
TUI's question, **Implement this plan?** **Yes, implement it** switches to
Auto (the system dialog asks first, as switching always does) and sends
"Implement the plan."; replying in the prompt box keeps planning. While a
turn runs, the pane also shows its checklist.

A sub-agent's row opens it in the **Sub-agent** pane, as Claude Code opens
one: its own session, its prompt and what it does as it goes, drawn as the
conversation is, with **Stop** while it runs. Stop ends the sub-agent alone:
Koda's turn goes on, told the agent was stopped. What you type in its box
goes to the agent, which reads it at its next step, as Claude Code sends
what you type in a sub-agent's view to it; once it has finished, the box is
off.

The
**Activity panel** is the session's details, as Claude Code's is. With the
side panel closed it sits beside the conversation while its button (at the
top right) is on; a narrow pane leaves it out. With the side panel open, the
button shows it as a card over the conversation, closed again whenever the
side panel opens or closes. Widening the window doesn't bring it back:

| Card | What it shows |
|---|---|
| Environment | Where the session works, as Claude Code's Environment card shows it: its folder, the git branch (or the commit, when `HEAD` is detached, as in a worktree Koda made) and your [notes vault](./approval.md#the-notes-vault) when one is set. Click a row for **Show in Finder**, **Copy path** (**Copy branch name** for the branch) and **Open in terminal**. The branch is the one checked out when the session opened. The model shows under the prompt box. Under these rows, as Claude Code's card has **Instructions**: it opens the folder's `AGENTS.md` (or `CLAUDE.md`) in Files to edit, or offers **Draft for me** when there is none |
| Context | How much of the model's context window is used, and by what: messages, Koda's tools, MCP tools, the system prompt, skills, memory files and MCP server instructions, with the autocompact buffer and the free space, as Claude Code's Context card shows them. **MCP tools** and **Memory files** open to list each tool and file. The numbers are estimates scaled to the provider's count and refresh after each model call; **Compact session** summarizes the conversation so far to free the window |
| Changes | The files the last changes touched; click one to [review it](./desktop-changes.md) |
| Background | Commands running in the background, each with Stop |
