# Working in the app

## The conversation

What Koda does between two messages folds into one line, such as "Read 3 files, ran
2 commands, edited 1 file", or what a single command did. Click it to see each call and what it printed; click a
file's counts to see its change. Ctrl+O cycles three views: Normal, Thinking (with
the model's reasoning) and Verbose (every call).

While a turn runs, the model's plan shows above the prompt box. ⌘F finds in the
conversation.

A thread that finishes while you are elsewhere, in another thread or another app,
has a blue dot in the list. When you come back to it, a **New** line shows where what
you haven't seen begins. Your next prompt puts it away.

## The prompt box

Enter sends and Shift+Enter adds a line. While a turn runs, Enter adds your message to
it, with its files, images, `@` mentions and skills: Koda reads it at its next step, and
leaves out an image it can't read by then, telling the model so. ⌘↵ queues it for after
the turn instead, and ↑ in the empty box takes it back. A command that starts a turn of its
own, such as `/compact` or `/review`, is queued on Enter, too. During a compaction or a review
Enter queues too. Stop or Esc ends the turn. The messages it didn't get to come back to
the box, with what was attached to them.

Under the box are the thread's folder (where the pane is wide enough), its **model** with its effort, and its
**mode**. A thread keeps its provider, so another provider's model opens a new
thread. Switching to Auto asks once to confirm.

The small meter beside them fills with the thread's context. Click it to see what
takes the space, to set where Koda compacts by itself, or to **Compact thread** now, once no turn runs.

### Commands and skills

**`/`** at the start of the box lists your skills and the commands. They are the
TUI's [slash commands](./commands.md), and mean the same here. Some open what the
app has for them:

- `/diff` opens Changes (instead of `/diff review`, use `/review`), `/memory` the
  folder's [instructions](#the-panes), `/key` the settings, and `/mcp` a dialog with
  each server's state, tools and sign-in.
- `/context` opens the context meter, and `/status` the Activity panel.
- `/resume` goes to the thread list's search.
- On **New thread**, `/key`, `/new`, `/resume`, `/help`, `/skills`, `/model`, `/provider`
  and `/plan` work before the thread starts. `/plan` with a prompt starts it in Plan. The
  others say that they need a thread.
- `/review` brings its findings as a card ([below](#code-review)).

`/vim`, `/expand` and `/exit` work only in the terminal. The app has no `/feedback` or
`/focus`.

**`$`** lists the skills alone.

### Commenting on a reply or a file

Select words in one of Koda's replies, or lines of a file in **Files**, and click
**Comment** beside them.

- **Enter** adds the comment to the prompt box. Several can wait there, and they go with
  your next message, ahead of what you type.
- **⌘↵** sends the comments with what's in the prompt box unless that's a command. While a
  turn runs, they are added to it. In a Files window whose thread isn't on screen, they
  wait instead.
- A click elsewhere keeps what you wrote; Esc drops it.
- Click a waiting comment to go back to its words and edit it, or **×** to remove it.

Koda gets each one as the words you selected, then your comment. One on a file starts
with its path and lines, as they are in the file when the message goes. If those lines
changed, or can't be told from others like them, it has the ones they were, marked
"changed since". It quotes at most the first 60,
or only the words you chose when the lines are very long. Lines you type with `> ` in front
are a quote too.

### Attaching files and images

- **The + button** under the box opens the file dialog.
- **Drop** files or a folder on the box.
- **Paste** an image, or a file copied in Finder.
- **Type `@`** and part of a name to pick a file from the thread's folder.

Each shows as a chip above the text. What the model gets is the same as in the TUI
([File & image attachments](./attachments.md)).

### Dictating a prompt

Click the microphone in the box or press **⌘D**, and talk, in English. The words appear
as you speak; the gray ones may still change. ⌘D again, the gray square or a click on the
words stops it and leaves them in the box to edit. **Enter** sends them, and **Esc** drops
them. What you type ends it, too, and goes behind the words. A pause doesn't stop it. A
minute without words does, and so do ten minutes in all, another text field, and closing or
minimizing the window. The words stay then, too. **It keeps listening while you are in
another app.**

- **The first time,** Koda asks before it downloads the model for it, OpenAI's Whisper
  (1.1 GB, once). A download that breaks off goes on from there; **Cancel** removes what
  came.
- **Your voice stays on this Mac.** Koda turns it into text itself and keeps no
  recording. The text goes to your model's provider when you send it, as if typed.
- **Memory:** about 1.9 GB while you dictate and for five minutes after, and for five
  minutes once the model was downloaded.
- **Check the names before you send.** Koda usually writes those of your
  [project](./projects.md), its folder and parts, and the files that git tracks as they are
  spelled: say "request cards dot TSX" for `RequestCards.tsx`. It also knows some that many
  projects use, such as Claude Code. Others come out as they sound, and a name can be wrong.
  On **New thread**, pick the folder first, so that Koda knows its names.
- **The model is told** that a prompt was dictated, so that it takes a word that sounds
  like another for the one that fits. It can still guess wrong, and doesn't always say so.
  When the [second model](./approval.md#the-second-model) checks a risky command, it is
  told as well, but goes by your words as they are written: one that fits them only if a
  word was misheard is held back. It isn't told where your words are
  passed on: for a goal, in a [scheduled job's](./scheduled-jobs.md) run and in a thread
  that gets a message from another. There it has them as written, too.
- **The microphone** is the one chosen in macOS, unless you pick another under
  **Settings > Conversation**. Its name shows while you talk. If yours isn't connected,
  Koda says so and uses the one from macOS.
- **macOS asks once** whether Koda may use the microphone, and may ask again after an
  update. If you said no, turn Koda on under **System Settings > Privacy & Security >
  Microphone**.

It needs macOS 13.3 or later, and Koda from Homebrew or a [release
archive](./installation.md), with `koda-dictation` beside `koda`. Without that, the box has
no microphone. What counts is the `koda` that started the background server: if that was
another one, such as Cargo's, run `koda serve --stop` and open the app again.

### A suggested prompt

After a reply, the empty box can show a suggested next prompt in gray. **Tab** or
**→** puts it in the box; typing your own hides it. Each one costs a short request
to the thread's model. **Settings > Conversation** turns them off, as
`prompt_suggestions = false` in `config.toml` does.

## Approvals and questions

A card marked **Needs your input** appears above the prompt box when Koda needs an
approval, asks a question, reaches its step limit, or an MCP server wants something.
A question's choices each say what Koda will do. Click one to answer, or press its letter
or number while the keyboard isn't in a text box, or type your own under **Something else**. The one
Koda recommends comes first with a badge, and ⌘↵ takes it. **Skip**, or Esc, lets Koda go on
without an answer. An approval is answered the same way: it says [what
Koda reads in the command](./approval.md#what-a-prompt-tells-you), with **Show the command**
below, and marks no answer when that can do harm. Esc on an approval stops the turn. A sub-agent's
approval is refused alone, and **View agent** beside its name shows what it is doing.

If the thread is open in the TUI too, the first answer counts. A system
notification tells you when the app isn't in front, or when you have left the thread for
another.

### The next step

After a turn that changed something, Koda may leave a short recap and, when the next
move is yours, one question with a button or two. A button sends its words as your
next prompt; to say something else, type it. The box goes when the next turn starts.

## Reviewing changes

**Changes** (⇧⌘D) shows what your working tree changes against the closest commit a
remote has: on a branch, the whole branch's work; on `main` with nothing unpushed,
your uncommitted changes. What commands and sub-agents changed is there too. It
shows up to 2,000 new files, or 4 MiB of them, and says how many it leaves out. The menu
at the top switches to one turn's own edits. Outside a git repository, that is all
it has.

To ask for a change, hover a line, click **+** beside its number and write a comment.
**Send** gives Koda all your comments as one message, each with its file and line.
Comments you write in **Files** [wait in the prompt box](#commenting-on-a-reply-or-a-file) instead.

### Code review

`/review` has a reviewer look at the working tree, a branch, a commit, or whatever you
describe. The findings arrive as a **Code review** card. **Walk through in changes**
steps through them beside the code, where **Fix this one** asks Koda to fix a finding
and **Dismiss** sets it aside. **Apply fixes** asks for all that are left.

## The panes

The side panel (⌘.) holds panes as tabs, for each thread its own. A pane behind
another keeps running.

| Pane | What it is |
|---|---|
| **Changes** | The working tree's changes, above |
| **Browser** | A web page beside the thread, for a dev server or an HTML file. Only you use it; the model doesn't |
| **Files** | The thread's folder as a tree, with an editor that saves as you type. A Markdown file opens [as a page to read](#reading-notes). It follows the disk; if a file changes under your edits, you choose which to keep. Pictures show, but not SVG drawings, which open as text. Other binary files, and text over 2 MB, open in their own app or show in Finder |
| **Terminal** | A shell in the thread's folder, inside Koda's [sandbox](./sandbox.md) with no network. **⋯ > Open outside the sandbox…** gives you a normal one, after asking |
| **Side chat** | A question about the thread that isn't added to it, like the TUI's [`/side`](./tui.md#side-conversations). Closing its tab deletes it |
| **Background tasks** | Commands and sub-agents, running and finished. Click a command to see what it prints, as it comes, and to stop it. Click a sub-agent to see its work and talk to it |
| **Plan** | The plan that Plan mode proposed, with **Implement this plan?** |

Drag tabs to reorder them. The Terminal, Browser and Side chat can be minimized to a
corner; Changes, Files and the Terminal can pop out into a window.

**The Activity panel** (the button at the top right) shows the thread's folder and
branch and its MCP servers, and once there are any, the changes and what runs in the
background: click a task to open it in the side panel.

**Instructions,** in that panel, opens the folder's
[instruction file](./memory.md) in a window to edit. Where there is none,
**Draft for me** has Koda write one from the folder's files. **Personal instructions**
there are your own, for every folder. Text you haven't saved is still there when you
open the window again.

A pull request that Koda opens on github.com with `gh pr create` is at the top of the
Changes card, with the state of its checks. Click it to open it in your browser. Its title and checks are read with
the [GitHub CLI](https://cli.github.com), `gh`, so that has to be installed and signed in.

### Reading notes

A Markdown file opens in Files as a page, under **Preview**. **Source** shows it as it is
written, to edit it or comment on its lines.

- **Links between notes** work as in Obsidian: `[[Note]]`, `[[Note#Heading]]` and
  `[[Note|other words]]` find the note by its name, anywhere in the vault the file is
  in. Without a vault, Koda looks in the file's repository, or else in the thread's folder. It
  never looks outside the thread's folder.
  A link to a note that isn't there is dashed; a click says so and makes no file.
- **Back** (⌥⌘←) and **Forward** (⌥⌘→) go over the files you opened, to where you were on
  the page.
- **Contents:** a note with three headings or more, not counting its title, has a mark for each at
  its left edge, and the one you are reading is in colour. Point at the marks for the list, and
  click a heading to go there. The keyboard gets there with Tab, or **⋯ > Contents**.
- **Find** (⌘F) looks in the page or in the source, and in any other text file. Enter or ⌘G
  goes to the next match, with ⇧ to the one before. A folded callout opens for a match in it.
- **Callouts** (`> [!warning] Title`) have Obsidian's kinds, and fold with `-` or `+`.
- **Properties** at the top are a short list. A wide table scrolls sideways.
- **Pictures** in the thread's folder show in place (`![[Plan.png]]`, or `|300` after the name
  for its width). Click one to see it larger. One on the web is a link that opens in your browser:
  a note loads nothing by itself. An SVG is a card, like other files.
- **Other files** (`![[Report.pdf]]`) are a card. A click opens a document, video or sound in the
  app you have for it in Applications, and shows anything else in Finder.
- **In an Obsidian vault,** highlights (`==words==`) are marked, in another colour when they begin
  with a dot of it, as `==🟢 words==`. Comments (`%%words%%`) are left out, also over several
  lines; one without an end shows as written. A line ends on the page where it ends in the file,
  unless the vault has **Strict line breaks** on. The vault has to be the thread's folder or in
  it.
- **In other files** these signs show as they are, and the lines of a paragraph are joined, as
  Markdown has it.
- **`<br>`** is a line break in any of them.
- Math, diagrams and other HTML show as they are written.

### What the Browser keeps

**Keep cookies,** in its **⋯** menu and in Settings:

- **Until quit,** the default: nothing is saved.
- **Shared:** one saved browser for all of a project's threads.
- **Per thread:** each thread its own; the 32 most recent are kept.

**Import cookies…** copies sign-ins from Chrome, Edge, Brave, Chromium or Firefox, for
the sites you choose. Passwords are never copied, and an imported cookie lasts at most
30 days. When macOS asks for the key to a browser's cookies, choose **Allow**, not
**Always Allow**, which would let other programs read that key too.
