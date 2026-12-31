# Koda as a server

Another program can drive Koda: a GUI, an editor, a script. It speaks Koda's
**client protocol,** JSON-RPC 2.0 with one message per line. The TUI, the
desktop app and `koda exec` use the same protocol.

| Command | Serves |
|---|---|
| `koda serve --stdio` | One client, on stdin and stdout |
| `koda serve` | Several clients at once, on a Unix socket: the [background server](./background-server.md) that the TUI and the app share |

**The reference is [`protocol-schema.json`](protocol-schema.json).** It has every
method and notification, with each field described, and is generated from
Koda's code. This page covers what no single method says: the order of
messages, who gets them, and what happens when things go wrong.

## A thread, line by line

The client sends `initialize` first. It needn't wait for the answer:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"my-app","version":"1.0"}}}
{"jsonrpc":"2.0","id":2,"method":"thread/start","params":{"model":"claude-haiku"}}
{"jsonrpc":"2.0","id":3,"method":"turn/start","params":{"threadId":"a3f8bc12-…","input":[{"type":"text","text":"Why does the test fail?"}]}}
```

Koda answers each request by its `id`, and sends notifications as the turn
runs. When it needs an answer, it sends a request of its own and the turn
waits. The second line here is the client's answer:

```json
{"jsonrpc":"2.0","id":1,"method":"item/toolCall/requestApproval","params":{"threadId":"a3f8bc12-…","itemId":"call_1","tool":"Write","…":"…"}}
{"jsonrpc":"2.0","id":1,"result":{"decision":"accept"}}
```

Koda numbers its requests apart from the client's. `koda serve` takes `-c` and
the flags that set a config value; the client names each thread's model,
provider and folder in `thread/start`.

## What there is

| Methods | For |
|---|---|
| `thread/start`, `thread/resume`, `thread/fork`, `thread/unsubscribe` | Opening and leaving a thread |
| `thread/list`, `thread/search`, `thread/read`, `thread/turns/list` | Finding and reading stored ones, without opening them |
| `thread/name/set`, `thread/archive`, `thread/unarchive`, `thread/delete`, `thread/revert` | Managing them |
| `turn/start`, `turn/steer`, `turn/interrupt`, `review/start`, `thread/compact/start` | Running turns |
| `thread/settings/update`, `thread/goal/set`, `thread/context/read`, `thread/backgroundTerminals/list` | An open thread's settings, goal, context and background work |
| `project/list`, `project/read`, `project/create`, `project/update`, `project/move`, `project/delete`, `thread/metadata/update` | [Projects](./projects.md), and which one a thread is in |
| `job/list`, `job/create`, `job/update`, `job/delete`, `job/run`, `job/runs/list` | [Scheduled jobs](./scheduled-jobs.md) and their runs |
| `config/read`, `config/batchWrite`, `modelProvider/list`, `model/list`, `skills/list`, `agent/list`, `mcpServerStatus/list` | What Koda is set up with |
| `fuzzyFileSearch`, `gitDiffToRemote`, `fs/readFile`, `fs/watch`, `command/exec` | What a client needs around the conversation |
| `dictation/read`, `dictation/model/download`, `dictation/model/cancel`, `dictation/start`, `dictation/appendAudio`, `dictation/finish`, `dictation/cancel` | Turning speech into text on this computer |

`fs/*` and `command/exec` are the client's own actions, not the model's. The
file methods act as the user, outside the sandbox; a command runs inside it
unless the client asks otherwise. `command/exec`, `fs/watch`, `serve/stop`
and `dictation/*` work only on the shared server. `dictation/model/updated` goes to every
client, and the words (`dictation/updated`, `dictation/completed`) only to the one that
dictates.

## Turns and items

- **A turn** is one prompt and everything Koda does for it. It opens with
  `turn/started` and ends with exactly one `turn/completed`, however it went.
- **Items** are its parts: messages, reasoning, tool calls, compactions. Each
  starts (`item/started`), may stream, and completes (`item/completed`), once.
- **One turn at a time.** `turn/start` is refused while one runs; `turn/steer`
  adds to it.
- **Koda starts turns itself** when a [goal](./commands.md#goal) is active, a
  background command or agent ends, or a monitor reports. There is then a
  `turn/started` that no `turn/start` asked for.
- **A sub-agent's work is a turn of its own thread,** sent under that
  thread's `threadId` to every client of the thread that started it. The
  `InvokeAgent` call names the thread in `receiverThreadIds`. While it runs,
  its thread can be read, steered and interrupted, but not resumed: it runs in
  its parent.

## Approvals and questions

Four requests wait for the client: `item/toolCall/requestApproval`,
`item/tool/requestUserInput`, `turn/loopCap/requestDecision` and
`mcpServer/elicitation/request`. On the shared server each goes to every client
of the thread; the first answer counts, and `serverRequest/resolved` tells the
others to drop their prompt. An answer to a request that is closed changes
nothing.

A thread started with `approvalPolicy: never` has nobody to ask, and Koda
answers for it, as in [`koda exec`](./headless.md#what-runs-without-asking).

## Reading what you don't know

- **Skip a notification or an item type you don't know.** New ones appear
  without notice.
- **Never skip a request:** Koda waits for the answer. Refuse one you can't
  handle.
- **Stop on a version you don't support.** The protocol has no version of its
  own; Koda's, in `initialize`'s `serverInfo.version`, says which one it
  speaks. Any release may change it.

`initialize` can name notifications the client never wants
(`capabilities.optOutNotificationMethods`), such as
`item/agentMessage/delta`.

## Errors

| The client sends | Koda answers |
|------------------|--------------|
| A line that isn't JSON, or isn't UTF-8 | `-32700`, with `"id": null` |
| JSON that isn't a JSON-RPC message, or a batch (an array) | `-32600`, with the message's `id` when it has one |
| A request before `initialize`, or a second `initialize` | `-32600`, `Not initialized` or `Already initialized` |
| A method Koda doesn't have | `-32601` |
| Parameters that don't fit | `-32602` |
| A request that can't be done now, such as one for a thread that isn't open | An error that says so; nothing else is affected |
| A message over 64 MiB | `-32600`, with `"id": null`, and the connection ends |

**Read promptly.** Messages wait in order until the client reads them, and
Koda's turns don't wait for the client. On stdio the queue grows without
limit. On the shared server, a client with 4,096 messages waiting is
disconnected; its threads go on, and it can come back to them.

## The shared server

Its socket is `~/.config/koda/serve/koda.sock`, or the one `--listen
unix://PATH` names. Only its owner can connect. `nc -U
~/.config/koda/serve/koda.sock` is enough to try it.

- **Who hears what:** a thread's messages go to the clients that started,
  forked or resumed it. Starting, naming, archiving and deleting a thread,
  `thread/status/changed` and `thread/summary/updated` go to every client, so a
  list stays right.
- **Coming back:** `thread/resume` on an open thread joins it. The answer has
  the running turn as it stands; the token counts, the plan, the diff and any
  waiting request follow, then everything new, once. After a restart, such
  as an update, the server opens threads with an interrupted background agent by
  itself; until one is open,
  resuming it is refused with "Try again in a moment".
- **Leaving:** a client that disconnects or sends `thread/unsubscribe` stops
  nothing. A thread with no client closes a minute after the last of its work
  ends: no turn, no waiting request, no background agent or command. (On stdio,
  `thread/unsubscribe` closes the thread at once and stops its turn.)
- **Unanswered requests** are answered no after a day.
- **One writer:** a thread is open in one Koda process at a time. Opening,
  renaming or deleting it from another is refused with "thread … already has
  an active writer"; reading it works.

`thread_unload_delay_secs` and `approval_wait_timeout_secs` in
[`config.toml`](./config-sample.md) change the minute and the day.

## Ending

`koda serve --stdio` stops when stdin closes, when stdout breaks, or on Ctrl+C,
`SIGTERM` or `SIGHUP` (its terminal closed). The shared server stops on those signals, `koda serve --stop` or
`serve/stop`. Either way running turns end `interrupted`, threads stay stored,
and the process exits 0. After a crash, a turn that was running reads as
`interrupted`.

## One version, and updates

**A client and its server must run the same version of Koda.** If
`serverInfo.version` isn't the client's own:

- **The server is newer:** Koda was updated. Don't use the server, and don't stop
  it. Ask the user to start the client again.
- **The server is older:** replace it. `koda serve --start`, below, does all of
  this for you.

To replace it over the protocol, send `serve/stop` with `forUpdate` (your
version) and `ifIdle`. If threads are working, it answers how many and changes
nothing: ask the user, then send it again with `forUpdate` and `afterTurns` to
wait for the work, or `forUpdate` alone to stop it. With `restarts: true` in the
answer, a service manager starts the new server: wait for it, and start none.

While it waits, the server refuses new turns with "Server is draining; retry
after reconnecting". Every client hears `serve/updating` before it stops. Running
turns are waited for as long as they take. Background work gets a minute
(`shutdown_grace_secs`). Background agents cut off then go on in the next server;
background commands stop, and the model is told.

Only `initialize`, `serve/stop` and `serve/updating` stay the same from one
version to the next.

### `koda serve --start`

Run the `koda` of your client's version. It makes sure a server of that version
answers, starting or replacing one, then prints one JSON object and exits:

| `status` | Exit | Meaning |
|---|---|---|
| `alreadyRunning` | 0 | A server of this version was running |
| `started` | 0 | None answered, so one was started |
| `restarted` | 0 | An older one was replaced |
| `busy` | 1 | An older one has `working` threads, and nothing changed. Ask the user, then run it again with `--running-turns wait` or `--running-turns stop`. With `draining: true`, only `wait` is left |
| `newerServer` | 1 | Koda was updated: start the updated one |
| `failed` | 1 | It couldn't be reached or started |

Every answer has `socketPath` and `cliVersion`, `serverVersion` when a server
answered, and `message` to show a person when it isn't ready. A server gets 30
seconds to answer. It keeps the environment of whatever started it.

### `koda serve --managed`

For a server that a service manager keeps running. It never stops for being
idle, and its exit code says whether to start it again:

| Exit | Meaning |
|---|---|
| 0 | It was stopped. Leave it stopped |
| 75 | It made way for a newer Koda, or another server had the socket. Start it again |
| Anything else, or a signal | It failed. Start it again |

In a systemd unit that is `Restart=on-failure`. On macOS, [`koda serve
--install`](./background-server.md#always-on) sets it up. Give the service a path
to `koda` that stays the same across updates.
