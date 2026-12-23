# The background server

Your sessions don't run in the terminal window you type in. They run in
**one background process per user, `koda serve`**. The TUI is a window onto
it, and so are a second TUI and other programs such as the desktop app. This
is how Codex's TUI uses its background server and how Docker's command line
uses its daemon.

```text
 koda (a TUI)  ─┐
 koda (another) ─┼── ~/.config/koda/serve/koda.sock ──▶ koda serve ──▶ the model's API
 other clients ─┘
```

`koda serve` holds what is happening: the open sessions, their running turns,
the approvals waiting for an answer, and the MCP servers. It stores every
session in Koda's database (`~/.config/koda/db/`), so a session outlives the
window, the server and a restart of the Mac.

## You rarely need to manage it

- **It starts on its own.** The first `koda` that finds no server starts one
  in the background. Every later `koda` joins it.
- **No window owns it.** Closing a window, or the terminal it ran in, stops
  nothing: a turn that was running goes on, and an approval it was waiting
  for waits for whoever opens the session next (`koda resume`).
- **It stops on its own** once it has had no window and no work for ten
  minutes.
- **It follows upgrades.** After `brew upgrade koda`, the next `koda` you run
  replaces the older server: at once if nothing runs in it, otherwise after
  asking whether to wait for the working sessions (a turn, or background
  agents or commands, running; background work gets a minute, or what
  `shutdown_grace_secs` in `config.toml` says) or stop them. Background agents still running when it stops go on in the new
  server, in their own conversations; background commands stop, and the
  model is told. See
  [One version, and updates](./serve.md#one-version-and-updates).

A server that [a service manager runs](./serve.md#koda-serve---managed)
doesn't stop on its own, and after an update or a crash the service manager
starts the next one: see [Always on](#always-on).

## Always on

On a Mac that should have its server at all times, such as one that runs
agents while you're away, let macOS keep it running:

```bash
koda serve --install
```

launchd then starts the server when you log in, and again after a crash or an
update; it never stops for being idle. `koda` and the desktop app use it as
they use the one they would start.

- **After `brew upgrade koda`** the next `koda` you run asks the server to make
  way, as always, and launchd brings it back as the new version. That can
  take ten seconds, launchd's limit on starting a program again.
- **A server already running** when you install goes on; the service takes
  over once it stops.
- **`koda serve --stop`** stops it until you next log in or a `koda` needs it.
  `koda serve --uninstall` stops it and removes the service. Do that before
  you uninstall koda. Both end running turns.
- **Its environment** is the few variables launchd sets, with the `PATH`, the
  locale and `XDG_CONFIG_HOME` of the shell you installed it from. Save API
  keys with `/key`: a key that exists only in a shell doesn't reach it. After
  a change to your `PATH`, uninstall it and install it again.
- **After a restart of the Mac** it starts once you're logged in, so a Mac
  nobody sits at needs automatic login (System Settings, Users & Groups).
- **Sessions with no window** still close after a minute with nothing going
  on. `session_unload_delay_secs` in `config.toml` keeps them open longer, so
  a goal waiting for its next turn goes on.
- **Network access:** a sandboxed command that needs a host waits for you to
  allow it. List the hosts it may reach without you in
  [`[sandbox.network.domains]`](./sandbox.md#allowing-or-denying-hosts-in-your-config).
- **Folders macOS protects** (Documents, Desktop, Downloads, network volumes):
  a program launchd runs is subject to macOS's privacy settings, and access
  you gave your terminal may not cover it. If the server can't read one,
  allow `koda` under Privacy & Security in System Settings.
- **Its messages** are in `~/.config/koda/serve/serve.log`, if it doesn't
  start; everything else is in `koda-logs`.

The service is `~/Library/LaunchAgents/io.github.lijunzh.koda.serve.plist`.
On Linux, have your service manager run
[`koda serve --managed`](./serve.md#koda-serve---managed).

## Sessions on the server

A session is in one of three states, which every window can see:

| State | Meaning |
|---|---|
| Stored (`notLoaded`) | Only in the database. Opening it loads it |
| Open, idle (`idle`) | Loaded in the server, nothing running |
| Working (`active`) | A turn is running, or it waits for an approval or an answer |

- **Opening** a session (`koda resume`, `/resume`, or a click in another
  client) loads it if it is stored, or joins it if it is already open,
  showing everything so far, a turn halfway through included.
- **A session closes** a minute after the last window leaves it and nothing
  is going on in it: no turn running, no approval or question waiting, no
  background agent or background command running. A turn, a background
  agent and a background command run to their end with no window open, and
  the minute counts from when the last of them ends. A goal waiting for its
  next turn stops when the session closes; to keep it going with no window
  open, as on an always-on machine, set `session_unload_delay_secs` (a day
  is `86400`) and keep the server [always on](#always-on): the one
  `koda` starts stops after ten minutes with no window and no work, closing
  its sessions.
- **An approval nobody answers** is refused after a day
  (`approval_wait_timeout_secs`).
- **An archived session** (`koda archive <id>`) is stored but left out of the
  lists, and can't be opened until `koda unarchive <id>`. Archiving one that
  is open closes it for every window, stopping its turn
  ([Archiving a session](./sessions.md#archiving-a-session)).

**The same session in two windows** (two TUIs, or the TUI and the app):
both show everything as it happens.

- **Approvals:** each one appears in both. The first answer counts, and the
  other window's prompt goes away.
- **Turns:** one turn runs at a time. A new turn sent from the other window
  while one runs is refused.
- **Settings:** changing the model or the mode in one window changes it for
  the session, so the other window shows it too.
- **Runs outside the server:** `koda exec`, `koda --no-daemon` and
  `koda --oss` each run in their own process. Only one process may write a
  session at a time, so one of these can't open a session the server has
  open, and the server can't open one they have.

## Commands

| To | Run |
|---|---|
| Start it, or check that it runs your version | `koda serve --start` |
| Stop it | `koda serve --stop` |
| Keep it running, from login on (macOS) | `koda serve --install` |
| Undo that | `koda serve --uninstall` |
| Run it in this terminal, to watch it | `koda serve` (Ctrl+C stops it) |
| See whether one is running | `pgrep -fl "koda serve"` |
| Read what it logged | `koda-logs --follow` |
| Work without it | `koda --no-daemon` |

**`koda serve --start`** starts a server if none answers, or replaces an older
one, then prints one line of JSON and exits. `status` says what it found:
`alreadyRunning`, `started` or `restarted`. When an older server still has
sessions working it changes nothing and says `busy`: run it again with
`--running-turns wait` or `--running-turns stop`. The full list is in
[`koda serve --start`](./serve.md#koda-serve---start).

**`koda serve --stop`** stops every running turn (each is saved as
interrupted) and closes every window's connection. Sessions stay stored and
open again as they were. A `koda` window still open reconnects and starts a
new server, so quit the windows first if you want it to stay stopped. The
command is done once the server it stopped has gone, whether or not a window
has started the next one by then.

**`koda serve`** in a terminal runs the server there, with no idle exit,
until Ctrl+C. Only one server can own the socket, so stop the background one
first.

**`koda-logs`** reads the log database the server writes to:
`--follow` keeps printing new lines, `--level warn` shows only problems, and
`--session <id> --sessionless` shows one session's lines with the server's
own. See [The log](./troubleshooting.md#the-log).

**There is no status command yet.** `pgrep` shows whether a server process
runs; it also lists servers that tests or another `--listen` socket started,
each with its socket in its command line. `koda serve --start` reports the
version of the one at your socket, but starts one if none answers.

## Things to know

- **API keys:** the server has the environment of whatever started it. A key
  saved with `/key` works everywhere; a key that exists only in one shell's
  environment reaches the server only if that shell started it. To give a
  running server a new environment, `koda serve --stop`, then run `koda` from
  that shell; one that's [always on](#always-on) gets its environment when you
  install it.
- **Config changes:** `-c` values, and flags that set one (`--mode`,
  `--reasoning-effort`, `--agent`, …), can't change the running server's
  config, so a `koda` given one runs in its own process instead. Changes saved
  to `config.toml` (`/model`, `/provider`, `koda mcp add`) reach new
  sessions on the server; open sessions pick up MCP changes after
  `/mcp reconnect`.
- **If the server dies** while a window is open, the window reconnects for
  two minutes, starting a new server when none answers, and reopens its
  session. A turn that was running when the server died is saved as
  interrupted.
- **Another socket:** `koda serve --listen unix://PATH` runs a server
  elsewhere, and `koda --remote unix://PATH` uses it. Koda doesn't start or
  replace a server it was pointed at.
- **Privacy:** the socket is readable by you only, and commands Koda runs in
  its sandbox can't connect to it.

For programs that talk to the server directly, the protocol is in
[Koda as a server](./serve.md).
