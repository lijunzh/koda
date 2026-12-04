# The desktop app

<img src="./assets/koda-logo.png" alt="The app's icon: a bear's paw print" width="96">

Koda's desktop app is a window onto the same [background server](background-server.md)
as the TUI. A session is in both at once: start it in the app, go on in the
terminal with `koda resume`, or the other way round. The app follows Claude
Code's desktop app in what you see and do, and Codex in how it talks to the
server.

It runs on Apple Silicon Macs.

| Page | What it covers |
|---|---|
| This page | Installing and opening the app, updates, and what it doesn't do yet |
| [Your first session](./desktop-quickstart.md) | A walk through one task, from opening the app to reviewing the changes |
| [Sessions and the window](./desktop-sessions.md) | The session list, starting a session, the top bar, split view and archive |
| [Working in a session](./desktop-conversation.md) | The conversation, the prompt box, the model and mode, approvals, and the two panels |
| [Reviewing changes](./desktop-changes.md) | The Changes pane and commenting on lines |
| [Settings and shortcuts](./desktop-settings.md) | Theme, notifications and every keyboard shortcut |

## Install and open it

```bash
brew install koda
koda app
```

There's nothing to download or drag into Applications. `koda app` puts the
app in `~/Applications/Koda.app` (your own Applications folder, not the
system's `/Applications`) the first time, says so, and opens it. After that
you can open it from Launchpad, Spotlight or the Dock like any app.

After each `brew upgrade koda`, the open app offers to restart into the new
version, and `koda app` installs it too, so the app and `koda` are always one
version ([Updates and the server](#updates-and-the-server)).

The app is signed ad hoc, not with an Apple Developer ID. macOS opens it
because `koda app` installs it; a copy downloaded with a browser would be
quarantined and refused.

The app carries its own `koda`, and uses it to start the background server
when none is running, just as `koda` does. It reads your login shell's `PATH`,
so the commands Koda runs find the same tools as in your terminal. It never
reads your API keys or config: keys are set in Settings' **API keys** (or
`koda`'s `/key`), and providers with `koda` (`/provider`).

## Updates and the server

The app and the server must be one version. After `brew upgrade koda`, the
app that is open says so: a banner reads "Koda 0.8.5 is installed; this
window is 0.8.4", with **Restart now** and **Later**. You can go on working
in the meantime; Later puts the banner away until a newer Koda still is
installed. The app looks when it starts, when its window comes to the front
(at most every ten seconds) and every hour, by asking the `koda` on your shell's
`PATH` for its version.

**Restart now** quits the app and runs `koda app`, which puts the new app in
`~/Applications` and opens it. The new app then replaces the older server:

- With no turn running, at once. Other windows open on the old server, the
  TUI's included, say Koda was updated and ask to be started again.
- With turns running, it asks whether to wait for them or stop them, and
  says in how many sessions they run.

Running `koda app` yourself does the same, except for quitting: the open app
comes to the front with its banner, and Restart now opens the new one. If a
newer `koda` replaces the server first (you started the TUI, say), the app
can't go on with it: it says Koda was updated, and offers Restart now.

What the server says that belongs to no session shows in a banner over
the sessions until you dismiss it: a problem in `config.toml` (an unknown
key, say, with the file and line), a Claude model this Koda doesn't support
yet, and how an MCP sign-in ended. A dismissed one doesn't come back while
the app runs.

If the server goes away, the app reconnects on its own and starts a new
server if none answers. Once it is back, each open session joins again, as
Codex's TUI does: the conversation catches up, and an approval or question
still waiting shows again. A Terminal shell ends with the connection (Restart
starts another), and Files reads the folder again. Closing the app stops nothing: a running turn goes
on in the server, and you can open it again in the app or the TUI. See
[The background server](background-server.md) for the whole picture.

## What it doesn't do yet

- Run on Intel Macs, Linux or Windows.
