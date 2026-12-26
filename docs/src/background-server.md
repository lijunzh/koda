# The background server

Your threads don't run in the terminal window you type in. They run in **one
background process per user, `koda serve`**, and the TUI and the desktop app are
windows onto it. So a thread goes on when its window closes, and can be open in
two windows at once.

```text
 koda (a TUI)    ─┐
 koda (another)  ─┼── ~/.config/koda/serve/koda.sock ──▶ koda serve ──▶ the model's API
 the desktop app ─┘
```

## You rarely need to manage it

- **It starts on its own,** with the first `koda` or app that finds none.
- **It stops on its own** after ten minutes with no window and no work. An active
  [scheduled job](./scheduled-jobs.md) keeps it running.
- **It follows upgrades.** After `brew upgrade koda`, the next `koda` replaces the
  older server. If threads are working, it asks first: wait for them, or stop
  them. Windows still open on the old one ask to be started again.
- **It comes back.** If the server dies while a window is open, the window
  reconnects for two minutes, starting a new server if none answers. A turn that
  was running is saved as interrupted.

| To | Run |
|---|---|
| Start it, or check that it runs your version | `koda serve --start` |
| Stop it, and every running turn | `koda serve --stop` |
| Keep it running from login on (macOS) | `koda serve --install` |
| Undo that | `koda serve --uninstall` |
| See whether one is running | `pgrep -fl "koda serve"` |
| Read what it logged | `koda-logs --follow` |
| Work without it | `koda --no-daemon` |

A window still open starts a new server after `--stop`, so close the windows
first. `koda serve` alone runs one in this terminal, until Ctrl+C.

## Threads on the server

- **Opening a thread** joins it if it is open, in the middle of a turn included,
  or loads it if it is stored.
- **A thread closes** a minute after its last window leaves and its work ends: no
  turn, no question waiting, no background agent or command. A goal waiting for
  its next turn stops then. `thread_unload_delay_secs` in `config.toml` makes the
  minute longer.
- **An approval nobody answers** is refused after a day.

**The same thread in two windows** shows everything in both. An approval
appears in each, and the first answer counts. One turn runs at a time. Changing
the model or the mode changes it for both.

**Runs outside the server:** `koda exec`, `koda --no-daemon` and `koda --oss` each
have their own process, and so does a `koda` given `-c` or a flag that sets a config
value, such as `--mode`. Only one process can have a thread open, so these can't
open one that the server has, nor the other way round.

## Always on

On a Mac that should have its server at all times, such as one that runs agents
while you're away:

```bash
koda serve --install
```

launchd then starts the server when you log in, and again after a crash or an
update. It never stops for being idle.

- **API keys:** save them with `/key`. The server gets the `PATH`, locale and
  `XDG_CONFIG_HOME` of the shell you installed it from, and nothing else of it, so a
  key that exists only in a shell doesn't reach it. After a change to your `PATH`,
  uninstall and install it again.
- **Keep goals going:** with no window open, a thread still closes after its
  minute. Set `thread_unload_delay_secs` higher (a day is `86400`).
- **Network access** waits for you to allow a host. List the ones it may reach
  without you in
  [`[sandbox.network.domains]`](./sandbox.md#allowing-or-denying-hosts-in-your-config).
- **After a restart of the Mac** it starts once you're logged in, so a Mac nobody
  sits at needs automatic login.
- **Folders macOS protects** (Documents, Desktop, Downloads, network volumes) may
  need `koda` allowed under Privacy & Security in System Settings.
- **`koda serve --stop`** stops it until your next login, or until a `koda` needs
  it. Uninstall the service before you uninstall Koda.
- **If it doesn't start,** see `~/.config/koda/serve/serve.log`.

On Linux, have your service manager run [`koda serve
--managed`](./serve.md#koda-serve---managed).

## Things to know

- **API keys:** the server has the environment of whatever started it. A key saved
  with `/key` works everywhere. To give a running server a new environment, stop
  it, then run `koda` from the shell that has it.
- **Config changes** saved to `config.toml` reach new threads, but for [a few
  that wait for a new server](./configuration.md#how-the-file-is-read). Open ones
  take changes to MCP servers after `/mcp reconnect`.
- **Another socket:** `koda serve --listen unix://PATH` runs a server elsewhere, and
  `koda --remote unix://PATH` uses it. Koda doesn't start or replace that one.
- **Privacy:** only you can connect to the socket, and commands in the sandbox
  can't.

Programs that talk to the server are covered in [Koda as a server](./serve.md).
