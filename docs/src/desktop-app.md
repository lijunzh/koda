# The desktop app

<img src="./assets/koda-logo.png" alt="The app's icon: a bear's paw print" width="96">

Koda's desktop app shows the same sessions as the TUI, in a window: both work on
one [background server](./background-server.md). Start a session in the app and
go on with `koda resume` in a terminal, or the other way round. It runs on Apple
Silicon Macs.

This page covers installing, sessions and settings. [Working in the
app](./desktop-conversation.md) covers the conversation, the panes and reviewing
changes.

## Install and open it

```bash
brew install koda
koda app
```

The first time, `koda app` puts Koda.app in `~/Applications`, your own
Applications folder, and opens it. After that, open it like any app.

The app uses the provider, model and keys that `koda` has. If you haven't set up
any, save a key under **Settings > API keys** and pick a model under the prompt
box. [Local models](./local-models.md) are there too, under **More models**, once their
server runs. If it isn't at its usual address, set that in [`config.toml`](./providers.md)
or with `koda`.

## Your first session

1. On **New session**, pick the folder Koda works in, under the prompt box.
2. Leave the mode at **Auto**, or pick **Plan** to see a plan first ([Trust
   modes](./approval.md)).
3. Type what you want and press Enter.
4. When a card says **Needs your input**, answer it.
5. Press ⇧⌘D to see what changed.

Closing the app stops nothing: the turn goes on in the background server.

## Sessions

The list on the left has every folder's sessions, the most recently active first.
A spinner marks one that is working, and *needs you* one that waits for an answer.
A session's **…** menu opens it in split view, renames, forks, archives or deletes
it.

- **Search** looks at names as you type, and from the second character at what was
  said, too ([how it matches](./sessions.md)).
- **Worktree,** beside the folder of a new session in a git repository, gives the
  session a checkout of its own ([Sessions](./sessions.md#a-session-in-its-own-worktree)).
- **Split view:** up to four sessions side by side. Option-click one in the list, or
  drag it onto the window.
- **Archive** puts a session away without deleting it, and stops a turn that is
  running. **Archived**, under Search, has it; **Unarchive** brings it back. If the
  session has a worktree of its own with work that would be lost, the app asks
  first.

## Settings

⌘, opens them:

| Section | What it sets |
|---|---|
| Appearance | The theme and the transcript's width |
| Conversation | The view a conversation opens in, and [suggested prompts](./desktop-conversation.md#a-suggested-prompt) |
| Notes | Your [notes vault](./approval.md#the-notes-vault) |
| Permissions | The commands that may [leave the sandbox without asking](./approval.md#not-being-asked-again), by repository, and the hosts that commands may or may not reach for good. **Remove** makes Koda ask again: about a command at once, about a host in new sessions |
| API keys | A key for each provider, and Brave Search for `WebSearch`. A saved key is never shown again |
| Browser | What the [Browser](./desktop-conversation.md#the-panes) keeps, and importing cookies |
| Desktop app | Notifications, keeping the computer awake, and the versions |
| Keyboard shortcuts | The list below |

A model or effort you pick under the prompt box becomes the default for new
sessions, in the TUI too. The rest of Koda's settings are in
[`config.toml`](./configuration.md).

### Keyboard shortcuts

| Keys | What they do |
|---|---|
| ⌘/ | Show keyboard shortcuts |
| ⌘N | New session |
| ⌘, | Settings |
| ⌘B | Hide or show the sidebar |
| ⌘[ ⌘] | Back and Forward |
| Enter | Send, add text to the running turn or queue files, mentions and skills |
| Shift Enter | A new line in the prompt |
| Esc | Stop the turn; close a menu |
| ⌘⇧I | The model menu |
| ⌘⇧M | The mode menu |
| Ctrl O | Cycle Normal, Thinking, Verbose |
| Ctrl T | Hide or show the plan |
| ⌘. | Hide or show the side panel |
| ⌘⇧D | Open Changes in the side panel |
| ⇧⌘B | Open the Browser |
| ⇧⌘F | Open Files |
| ⌘J | Open the Terminal |
| ⌘; | Open a side chat |
| ⌘F | Find in the conversation; in a side pane (Changes, Terminal), find there |
| ⇧⌘Y | Show or hide the Changes pane's file list |
| ⌥ click | Open a session in split view |
| ⌘⌃W | Take the session out of split view |
| ⌘↵ | Send comments; submit an answer |

## Updates and the server

The app and the server are always one version. After `brew upgrade koda`, an open
app says that a newer Koda is installed, with **Restart now** and **Later**. If
sessions are working, it asks whether to wait for them or stop them.

If the server goes away, the app reconnects and starts a new one if none answers.
Your sessions open again where they were. A shell in the Terminal ends with the
connection.

The app reads your login shell's `PATH`, so commands find the same tools as in your
terminal. Of your shell's variables it reads nothing else, so save API keys in
Settings.

The app is signed ad hoc, without an Apple Developer ID. macOS opens it because
`koda app` installs it; a copy downloaded with a browser would be refused.
