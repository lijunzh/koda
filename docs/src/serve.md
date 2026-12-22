# Koda as a server

`koda serve --stdio` serves Koda's [client protocol](headless.md#the-client-protocol)
to one program on its stdin and stdout, as `codex app-server` does; `koda serve`
alone serves [several clients on a socket](#the-shared-server). A GUI, an
editor or a script starts sessions, runs turns, steers and stops them, and
answers Koda's approvals and questions. The TUI and `koda exec` speak the same
protocol to a host in their own process.

```bash
koda serve --stdio
koda serve --stdio -c mode=plan --project-root ~/src/app
```

Each message is one line of JSON-RPC 2.0, with `"jsonrpc": "2.0"`, each way.
[`protocol-schema.json`](protocol-schema.json) has every request, response and
notification.

## A session, line by line

The client sends `initialize` first. Koda answers it before reading the next
line, so requests may follow straight behind it:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"my-app","version":"1.0"}}}
{"jsonrpc":"2.0","id":2,"method":"session/start","params":{"model":"claude-haiku"}}
{"jsonrpc":"2.0","id":3,"method":"turn/start","params":{"sessionId":"a3f8bc12-…","input":[{"type":"text","text":"Why does the test fail?"}]}}
```

Koda answers each request by its `id`, and sends notifications as the turn runs:
`turn/started`, items that start, stream and complete, and one `turn/completed`
(see [Notifications](headless.md#notifications)). When it needs an answer it
sends a request of its own, such as `item/toolCall/requestApproval`, and the
turn waits:

```json
{"jsonrpc":"2.0","id":1,"method":"item/toolCall/requestApproval","params":{"sessionId":"a3f8bc12-…","itemId":"call_1","tool":"Write","…":"…"}}
{"jsonrpc":"2.0","id":1,"result":{"decision":"accept"}}
```

The second line is the client's answer, with the request's `id`; Koda numbers
its requests on its own, apart from the client's. Koda reads the answer
while the turn runs, then sends `serverRequest/resolved`. An answer to a
request that is already closed, or that Koda never sent, changes nothing.

`initialize` may also say what the client takes, as Codex's does, for that
connection only. `capabilities.optOutNotificationMethods` names notifications
it never wants, by exact method, such as a client that draws a reply only once
it completes and skips `item/agentMessage/delta`; requests and responses are
always sent. `capabilities.experimentalApi` opts into methods and
notifications still marked experimental: without it, such a method is
refused with `-32600` and "… requires experimentalApi capability", and such a
notification isn't sent. None is experimental yet. `clientInfo.title` is an
optional name to show people.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"my-app","title":"My App","version":"1.0"},"capabilities":{"experimentalApi":true,"optOutNotificationMethods":["item/agentMessage/delta"]}}}
```

`session/start` takes the model, provider and endpoint (`model`,
`modelProvider`, `baseUrl`), so `koda serve` doesn't take `--model`,
`--provider`, `--base-url` or `--resume`. `-c` and the other config flags set
what new sessions start from, as for `koda`. An earlier session is opened
with `session/resume` and its `sessionId`, as Codex's `thread/resume`; it
takes the same fields, and keeps its own provider, its reasoning effort
unless it names another model, and its mode unless `config` names one; a fork
keeps them too. Without a `cwd` it opens in
the folder it was started in, as Codex's does. Once the client has the answer,
a session resumed with its goal active goes on with it, outside Plan, as
Codex's `thread/resume` does.

`session/start` also takes the session's folder and its own config, as
Codex's `thread/start` does: `cwd`, an absolute path to an existing folder
(the server's own when left out), and `config`, a map of dotted keys to
values, as `-c` sets them for that session only (`{"mode": "plan"}`).
`session/resume` takes it too; one that joins a session already open ignores
what it names, as Codex does for a thread with a client or a turn. A key
Koda doesn't know, or a folder that isn't one, is refused. So one shared
server serves every project. `session/fork` takes both for the copy, which
belongs to its `cwd`. Without one the copy opens in the source's folder, as
Codex's `thread/fork` takes the source thread's cwd: a worktree session's
copy works in the same worktree, which then stays while either goes on
(`session/archive`), and a source whose folder is gone is refused, as
`session/resume` refuses it.

With `"worktree": true`, a new session works in a worktree of its own, as
`koda --worktree` does: a detached checkout of the repository's `HEAD` that
`cwd` is in, in Koda's worktrees folder, as Codex's worktrees are, and the
session is recorded as its owner. Its `cwd` is the checkout's. A folder
outside a git repository, or a repository with no commit, is refused. Codex
makes its worktrees in its clients; Koda's server makes them, so the desktop
app's Worktree toggle needs no git of its own.

## What a prompt is

`turn/start` takes `input`, the prompt as a list of parts in the order the user
composed it, as Codex's `input` and the Agent Client Protocol's prompt are:

```json
{"jsonrpc":"2.0","id":4,"method":"turn/start","params":{"sessionId":"a3f8bc12-…","input":[
  {"type":"text","text":"Compare @src/lib.rs with this screenshot"},
  {"type":"mention","name":"lib.rs","path":"src/lib.rs"},
  {"type":"localImage","path":"/tmp/shot.png"},
  {"type":"skill","name":"review-checklist","path":"/home/me/.koda/skills/review-checklist/SKILL.md"}
]}}
```

The parts are Codex's `UserInput`, with its names:

- **`text`**, with optional `text_elements` (spans the client drew as something
  else, each `byteRange` and `placeholder`), kept for the client and not sent
  to the model.
- **`image`**, a `url`: a `data:` URL with base64 content. Codex also takes an
  `https` URL or an uploaded file; Koda doesn't.
- **`localImage`**, a `path` on the server's machine, read under the `Read`
  tool's rules.
- **`skill`**, a `name` and `path` as `skills/list` gives them (see
  [Named skills](#named-skills)).
- **`mention`**, a `name` to show and a `path`: a file or folder the user
  named with `@`, or `server:uri` for an MCP resource. Koda reads it on its own
  machine, under the `Read` tool's rules, and sends the model its contents (see
  [File & image attachments](./attachments.md#mentioning-files)), as Claude
  Code includes an `@` file. This is Koda's meaning: Codex's `mention` names an
  app, plugin or thread, and Codex leaves a file as a path in the text.

The model is sent one message, as before the list: the text parts in order, a
blank line between, with each mention's contents and each skill's instructions
after them, and the images, which go before the text for Claude (as Anthropic
recommends) and after it for an OpenAI-compatible model. Images aren't placed
between text parts. The `userMessage` item keeps the parts as sent, in
`content`. `turn/steer` takes
the same list, but only `text` parts: steering reaches the model as text.

## Finding files to mention

`fuzzyFileSearch`, Codex's method, finds the files and folders a client offers
for an `@` mention, so the client never walks the project itself:

```json
{"jsonrpc":"2.0","id":7,"method":"fuzzyFileSearch","params":{"query":"auth","roots":["/home/me/app"],"cancellationToken":"composer"}}
{"jsonrpc":"2.0","id":7,"result":{"files":[{"root":"/home/me/app","path":"src/auth.rs","match_type":"file","file_name":"auth.rs","score":65645,"indices":[4,5,6,7]}]}}
```

Only the `roots` are searched, and they must be absolute paths. Hidden files
are included and links followed; inside a git repository, what `.gitignore`
ignores is left out. A file whose own name matches ranks above one that matches
only by its folders. At most 50 matches come back, best first, equal scores by
path, with `match_type` `file` or `directory` and `indices`, the matched
characters in `path`, for highlighting. The result fields keep Codex's
snake_case names. An empty `query` or no `roots` finds nothing. A request with
the same `cancellationToken` as one still running cancels it, and the earlier
one answers with no files: send one token per text box, a request per
keystroke. Koda's TUI fills its `@` list this way.


## A folder's changes

`gitDiffToRemote`, Codex's method, answers with what a folder's working tree
changes against the closest commit a remote has: `sha`, the commit, `diff`,
a unified diff with `a/` and `b/` paths (untracked files that aren't ignored
are added), and `baseRef`, the remote branch the commit is on (`origin/main`),
which Codex's answer lacks. Koda compares with the branch's fork point rather
than the remote branch's tip, and with `HEAD` when no remote branch has a
commit in `HEAD`'s history. Every git command runs hardened: no hooks,
fsmonitor, filters, external diff or textconv of the repository's own run,
and nothing reaches the network.

```json
{"jsonrpc":"2.0","id":8,"method":"gitDiffToRemote","params":{"cwd":"/home/me/app"}}
```

## Running a command for the client

`command/exec` runs a command outside any session, as Codex's does; the
desktop app's Terminal pane runs its shell with it. `command` is the program
and its arguments; `cwd` an absolute folder; `env` variables to set (`null`
unsets one). The answer comes when it exits: `exitCode` (124 when the time
limit stopped it, -1 for a signal), and `stdout` and `stderr` unless they were
streamed.

- **In a terminal:** with `tty`, a `processId` of the client's choosing and an
  optional `size` (`rows`, `cols`), its output comes as
  `command/exec/outputDelta` (`processId`, `stream`, `deltaBase64`,
  `capReached`) to this connection only; `command/exec/write` types into it
  (`deltaBase64`), `command/exec/resize` resizes it and
  `command/exec/terminate` stops it and what it started. `streamStdin` and
  `streamStdoutStderr` do the same without a terminal.
- **Limits, Codex's:** ten seconds unless `timeoutMs` or `disableTimeout`
  (a terminal's client sends that), and 1 MiB per stream unless
  `outputBytesCap` or `disableOutputCap`.
- **In the sandbox,** as Codex's runs in the user's: Koda's sandbox for `cwd`,
  as an Auto session's commands get it (writes there and in the temporary
  folders; no network, though every local port when the config file sets
  [`[sandbox] allow_local_binding`](./sandbox.md)), without the model's time
  limit.
  `sandboxPolicy: {"type": "dangerFullAccess"}` runs it as you; Koda takes no
  other policy and no `permissionProfile`.
- **This connection's:** a `processId` names a process on the connection that
  started it, and its processes stop when the connection closes. A host in
  the client's own process (`--no-daemon`) refuses `command/exec`.

## Files

The client's own file operations, as Codex's `fs/*`, on absolute paths, as
you: the desktop app's Files pane uses them. `fs/readDirectory` gives a
folder's entries (`fileName`, `isDirectory`, `isFile`, a link counted as what
it leads to); `fs/readFile` a file's bytes as `dataBase64`; `fs/writeFile`
replaces them (making the file); `fs/getMetadata` says what a path is, its
times and size. Like Codex's, they run outside the sandbox: they are your own
edits, not the model's. Koda doesn't serve `fs/createDirectory`, `fs/remove`
or `fs/copy` yet.

`fs/watch` (`watchId`, `path`) tells the connection that asked when a file, or
what is directly in a folder, changes: an `fs/changed` notification with the
`watchId` and the `changedPaths`, sorted, gathered over 200 ms, as Codex's. A
watch isn't recursive, and its id is the connection's: a second watch with the
same id is refused, and the watches end when the connection closes.
`fs/unwatch` (`watchId`) stops one; no `fs/changed` for it follows the answer.
Unlike Codex's, a path whose folder doesn't exist is refused. Watches need the
shared server (`koda serve`).

## Named skills

A `$name` in `input` that names a skill loads it, as Codex reads `$` mentions:
Koda sends the model the skill's `SKILL.md` after the text, in Codex's
`<skill>` block (`<name>`, `<path>`, then the instructions). A `skill` part
does the same for a skill picked without `$name` in the text; its `name`
decides. A model-only skill isn't loaded, and a
`$name` that names no skill, or a common shell variable such as `$PATH`, stays
text.

## Listing sessions

`session/list` gives the stored sessions, as Codex's `thread/list` does:

```json
{"jsonrpc":"2.0","id":6,"method":"session/list","params":{"cwd":"/Users/me/project","sortKey":"updated_at","limit":20}}
```

- **`cwd`** is one folder or a list of them; without it, every folder's
  sessions. Name a folder as its sessions report it (`cwd`): links aren't
  followed.
- **`sourceKinds`** picks how the sessions came to be: `cli` (the terminal
  UI), `exec` (`koda exec`), `appServer` (another client of the server),
  `subAgent` (a session's sub-agent) and `unknown` (from before this was
  recorded). Without it, the ones a person started: `cli`, `appServer` and
  `unknown`. A session started with `ephemeral`, such as the TUI's side
  conversations and reviews, is never listed.
- **`parentSessionId`** lists the sub-agents' sessions that session
  started, as Codex's `parentThreadId`, whatever their source unless
  `sourceKinds` narrows them.
- **`modelProviders`** keeps the sessions of those providers.
- **`archived`**, when `true`, gives only archived sessions. Without it, or
  with `false`, only the ones that aren't, as Codex's `thread/list`.
- **`searchTerm`** keeps the sessions whose `name` or `preview` contains the
  text, as Codex's `thread/list` takes it. ASCII letters match in either
  case, other letters only as written; Codex's match case exactly. What was
  said in a session is searched with `session/search`, below.
- **`sortKey`** is `created_at` (the default) or `updated_at`, and
  **`sortDirection`** `desc` (the default, newest first) or `asc`.
- **`limit`** is 50 without one. Pass the answer's `nextCursor` as `cursor`,
  with the same filters and order, for the next page; it is absent on the
  last. A cursor names the page's last session, so a session made meanwhile
  doesn't shift the next page.

Each session has its `id`, `name`, `preview` (the start of its first prompt),
`createdAt` and `updatedAt` in Unix seconds, `cwd`, the `model` and `modelProvider`
it last ran with, `mode`, where it came from (`source`, `originator`, the
name its client gave in `initialize`, `forkedFromId` and `parentSessionId`),
for a sub-agent's session `agentRole`, the agent it runs (`explore`,
`task`, ...), as Codex's `Thread.agentRole`, and its `status`, as Codex's
`Thread.status`: `{"type": "notLoaded"}` for a
stored session that isn't open, `{"type": "idle"}`, or `{"type": "active",
"activeFlags": […]}` while a turn runs or an answer is waited on, with
`waitingOnApproval` (a tool call's approval, the loop cap, an MCP server's
request) and `waitingOnUserInput` (the model's question) among the flags. A
sub-agent's session is `active` while its run goes on in the session that
started it, with no flags, and `notLoaded` otherwise; no
`session/status/changed` follows it.

Every client hears `session/started`, `session/name/updated`,
`session/deleted`, `session/archived`, `session/unarchived` and
`session/status/changed` for every session, as Codex
sends them to every connection, so a list a client shows stays right when
another client makes, renames, archives or deletes a session, and shows what
each is doing. `koda exec --json` leaves `session/status/changed` out. A session's turns and requests go only to the clients that
have it open.

## Searching sessions

`session/search` finds the stored sessions in which something was said, as
Codex's `thread/search` does:

```json
{"jsonrpc":"2.0","id":7,"method":"session/search","params":{"searchTerm":"retry budget","cwd":"/Users/me/project"}}
{"jsonrpc":"2.0","id":7,"result":{"data":[{"session":{"id":"<id>","name":"Fix the retries","status":{"type":"notLoaded"}},"snippet":"... so the retry budget is spent before the first ...","turnId":"<turn>","itemId":"<item>","matched":"assistant"}]}}
```

- **`searchTerm`** is required: text, with no wildcards, looked for as
  written first. Letters match in either case. Spaces around it are
  dropped; an empty one, or one over 1000 characters, is refused with
  `-32600`.
- **What is searched:** what the user typed, what the model answered, and
  each tool call's name and arguments, so a command or a path is found.
  The term has to occur inside one of those texts. The files, images and
  skills sent with a prompt aren't searched, nor is the model's reasoning.
- **When no session has the term as written, it is loosened,** a step at a
  time, and the first step that finds any session gives the whole answer,
  so one answer never mixes them:
  1. the term's parts in order inside one text, with any run of white
     space, `_` and `-` between each two: `duty_code` finds "duty code"
     and "duty-code". The parts are what those separators leave of the
     term; this step needs two.
  2. all of its words inside one text, in any order. The words are its
     parts of two characters or more, each once; this step and the next
     need two.
  3. all of its words somewhere in the session's texts.

  A word matches inside a longer one, as the term does. There is no
  stemming, no list of common words and no ranking: the order is the
  list's. `includeToolOutput` decides what is searched at every step.
- **`includeToolOutput`**, when `true`, also searches what tools returned
  (file contents, command output). It is off without it: a term found only
  there is seldom what the session was about.
- **One result per session:** its first match, in the order things were
  said. `snippet` is the text around it, as Codex cuts it: up to 48
  characters before and 96 after, runs of spaces and line breaks as one
  space, `...` at an end that was cut. `turnId` and `itemId` say where the
  match is, as `session/turns/list` names them, and `matched` which of the
  item's texts it is: `user`, `assistant`, `toolCall` or `toolOutput`.
  `session` is the session as `session/list` gives it.
- **A looser match's place** is the first text that matches: the snippet
  is cut around the term's parts where they are in order (step 1), and
  around the first of its words in that text otherwise. For words spread
  over a session (step 3) it is the first text with any of them. So a
  snippet needn't hold the term as it was sent, and a client that marks
  the match looks for the parts or the words when the term isn't there.
  The answer doesn't say which step it came from; it can be told from the
  snippet.
- **Which sessions:** `cwd`, `sourceKinds` and `archived` filter as they do
  on `session/list`, with the same defaults: every folder, the sessions a
  person started, and not the archived ones. A session started with
  `ephemeral` is never found. Every provider's sessions are searched.
- **Order and pages:** `sortKey`, `sortDirection` and `cursor` work as on
  `session/list`; results aren't ranked. `limit` is 25 without one, at most
  100. Pass `nextCursor` as `cursor`, with the same term, filters and
  order, for the next page. The cursor carries the step the first page
  was found by, and the pages after it go on by that step; with another
  term it is refused.

An open session is searched as far as it has got: the items that have
completed. A session from before Koda stored turns (0.6.4 and earlier) is
searched as `session/read` gives it, and there a user message is the text
the model read, the files attached to it included.

The request, `snippet`, the order and the paging follow Codex. Four things
are Koda's own: `cwd`, which Codex's `thread/search` doesn't take;
`includeToolOutput`; where the match is (`turnId`, `itemId`, `matched`),
since Codex returns the snippet alone; and the looser steps, since Codex
looks for the term as written only. Koda added them after a model searched
once for words a session had in another order, was told nothing mentions
them, and asked the user. Codex's streamed variant
(`thread/search/stream`) and its cancel request are left out. Nothing is
indexed: the server looks through the stored sessions each time, as Codex
looks through its rollout files.

## Archiving a session

`session/archive` puts a stored session away and `session/unarchive` brings
it back, as Codex's `thread/archive` and `thread/unarchive` do:

```json
{"jsonrpc":"2.0","id":7,"method":"session/archive","params":{"sessionId":"<id>"}}
{"jsonrpc":"2.0","id":7,"result":{}}
{"jsonrpc":"2.0","method":"session/archived","params":{"sessionId":"<id>"}}

{"jsonrpc":"2.0","id":8,"method":"session/unarchive","params":{"sessionId":"<id>"}}
{"jsonrpc":"2.0","id":8,"result":{"session":{"id":"<id>","status":{"type":"notLoaded"}}}}
{"jsonrpc":"2.0","method":"session/unarchived","params":{"sessionId":"<id>"}}
```

- **An archived session** is left out of `session/list` unless `archived` is
  `true`. `session/read`, `session/turns/list` and `session/fork` still work
  on it (the fork isn't archived). `session/resume` is refused with
  `-32600`: "session ID is archived. Run `koda unarchive ID` to unarchive it
  first.", with the session's ID.
- **An open session is closed first,** whatever it is doing, in every
  client: its running turn stops (`turn/completed`, `interrupted`), the
  requests waiting in it are withdrawn (`serverRequest/resolved`), and it
  becomes `notLoaded` (`session/status/changed`). No client stays
  subscribed to it. Then `session/archived` follows.
- **A session's own worktree** (one `worktree` or `koda --worktree` made)
  is removed as it is archived, as Claude Code's desktop app removes an
  archived session's, and the session then works in the repository's
  folder. With uncommitted changes (ignored files don't count) or commits
  that no branch, remote branch or tag holds (the worktree is detached, so
  nothing else keeps them), archiving is refused (`-32600`, with `data`
  `{"worktreeChanges": true, "worktree": path, "uncommittedChanges": bool,
  "commitsOnNoBranch": n}`, `n` `null` when git couldn't count them) unless
  `discardWorktreeChanges` is `true`, which removes it with them. It is
  checked again once the session has closed, so what a turn wrote as it
  stopped counts too, and without `discardWorktreeChanges` the worktree is
  removed without `--force`. While another session works in the worktree
  (recorded in it or a folder inside it, not archived, and neither a
  sub-agent's nor ephemeral: a fork made without `cwd`), it stays, as Claude
  Code keeps a worktree another session is still in: nothing is checked or
  discarded, and the newest such session is recorded as its owner, so
  archiving the last of them removes it with these checks; `session/delete`
  hands it over the same way. Ephemeral sessions open in it (side chats) are
  closed before it is removed. Once removed, every session recorded in it
  works in the repository's matching folder.
- **Sub-agents' sessions** (the ones whose `parentSessionId` leads to it)
  are archived and unarchived with it. Every client hears one
  `session/archived` or `session/unarchived` for each session changed, the
  session's own first. Forks aren't touched.
- **`session/unarchive`** answers with the session as `session/read` gives
  it, and doesn't open it: `session/resume` does.
- **Refused with `-32600`:** archiving an archived session ("session ID is
  archived"), unarchiving one that isn't ("session ID is not archived"), an
  ID that names no session, and a session another process is writing.

The `Session` object has no archived field, as Codex's `Thread` has none: a
client knows from the list it asked for and from the two notifications.

## A session's earlier turns

`session/resume`, Codex's `thread/resume`, reopens a stored session and returns all its turns,
and `session/read` with `includeTurns` reads them without opening it. A client
that shows only recent turns, such as a phone or a long session, pages them
with `session/turns/list`, as Codex's `thread/turns/list` does:

```json
{"jsonrpc":"2.0","id":7,"method":"session/turns/list","params":{"sessionId":"a3f8bc12-…","limit":10}}
```

The answer's `data` has up to `limit` turns (25 without one, at most 100),
newest first, each with its items. An item is flat, as Codex's `ThreadItem`:
the item's own fields (`type`, `id`, …) with `startedAtMs` and `completedAtMs`
beside them. A sub-agent's steps aren't among them: they are its own session's
turns ([Sub-agents](#sub-agents)). A turn still running is `inProgress`, with
the items it has so far as its clients were told of them: those that
completed, and those still open, a message with its text so far and a tool
call still running, as a client joining the session gets it and as Codex's
`thread/read` merges a thread's active turn. `session/read` gives the same. Pass `nextCursor` as `cursor` for the next older page;
it is absent on the last. `"sortDirection": "asc"` pages from the oldest
instead. `backwardsCursor`, with the other direction, reads back from a page's
first turn, that turn included, to catch what changed in a turn that was
running. Cursors are opaque, and one whose turn is gone is refused.

## Sub-agents

A sub-agent (`InvokeAgent`, or a background agent) runs in a session of its
own, as a Codex sub-agent runs in a thread of its own. Each run is a turn of
that session, sent under the session's own `sessionId` to every client of
the session that started it: no client subscribes to it, as Codex subscribes
a parent's connections to a new child thread.

- **Its turn** opens with `turn/started` and the prompt it was given as a
  `userMessage`, then its items as any turn's, its usage
  (`session/tokenUsage/updated` for its session), and `turn/completed`. A
  blocking sub-agent's turn has the id of the `InvokeAgent` call that started
  it, so a client can show its steps under that call; a background agent's
  runs outlive their call and have ids of their own.
- **The `InvokeAgent` call** completes with `receiverSessionIds`, the
  sessions of the sub-agents it ran, as Codex's `collabAgentToolCall` names
  its receiver threads. A background agent's session is on its entry in
  `session/backgroundTerminals/list` (`sessionId`), once its run has one.
- **Its approvals** are asked in the session that started it, naming it:
  `agent` has its `name`, a background agent's `id`, and its `sessionId`.
- **Its usage** also counts in the starting session's `total` and `byAgent`.
- **Steering and stopping it,** as Codex's `turn/steer` and `turn/interrupt`
  reach a child thread: `turn/steer` to its session hands the text to its
  run, which reads it at its next step (a `userMessage` in its turn shows
  it arrived); `turn/interrupt` to its session stops it alone, and the call
  that started a blocking one answers that it was stopped. Both are refused
  (`-32600`) once no run goes on in that session. Its session isn't opened
  for them: it runs in the session that started it, which has to be open.
- **Read back:** `session/read` of its session gives its turns, its last
  one still `inProgress` while its run goes on, with its items so far, the
  ones still open included (a reply with its text so far, a call waiting on
  an approval), as reading an open session gives its running turn. A
  client that comes to a running sub-agent late reads it so, then follows
  the rest live, as Codex's TUI backfills a child thread with `thread/read`;
  neither Codex nor Claude Code replays a child's history to it;
  `session/list` with `parentSessionId` lists a session's sub-agents, each
  `active` while its run goes on and with its `agentRole`, as Codex's TUI
  rebuilds its agent list from the server. The session they started keeps
  only its calls.
- **Not opened on its own:** `session/resume` of a sub-agent's session is
  refused (`-32600`) while the session that started it is open, since that
  session runs it, now or when its model messages it again: opened, it
  would have a second engine on the same history, marking the running turn
  interrupted, and its messages would still go to the parent's clients.
  Once the parent has closed, it opens as any stored session.

## A session's goal

`session/goal/set` gives an open session a goal Koda keeps working on, as
Codex's `thread/goal/set` does; `session/goal/get` reads it and
`session/goal/clear` removes it:

```json
{"jsonrpc":"2.0","id":8,"method":"session/goal/set","params":{"sessionId":"a3f8bc12-…","objective":"Get the test suite passing","tokenBudget":500000}}
```

With no goal, an `objective` starts one, `active` unless `status` says
otherwise. With one, the fields given change it: `status` (`active` resumes,
`paused` stops), `tokenBudget` (`null` removes the limit) or `objective`, which
the running turn is told before its next step. While the goal is `active` and
the session is idle, Koda starts a turn on it by itself: `turn/started` with no
`turn/start` before it, and no `userMessage` item. `session/goal/updated`
reports every change, by a client, by the model's `CreateGoal` or `UpdateGoal`
(with the `turnId`), or by Koda as a turn ends: its `tokensUsed` and
`timeUsedSeconds`, or a new status (`complete`, `blocked`, `budgetLimited`).
`session/goal/cleared` follows a clear.

With `goal_judge = "evaluator"`, a check after each turn on an active goal
decides, except while background work goes on or its end is still to be told,
and `session/goal/judged` reports what it found, with the `turnId`:
`verdict` `met` (the goal is then `complete`), `notYet` (the next turn takes the
`reason` as guidance) or `impossible` (the goal is then `blocked`):

```json
{"jsonrpc":"2.0","method":"session/goal/judged","params":{"sessionId":"a3f8bc12-…","turnId":"7c1e…","verdict":"notYet","reason":"The tests haven't been run."}}
```

After eight of Koda's goal turns in a row that call no tool, Koda holds the
goal, as Claude Code stops such a loop: `session/goal/held` (Koda's own) says
so, with the `turnId` and `turns`, and the goal, still active, goes on as after
an interrupt (below).

```json
{"jsonrpc":"2.0","method":"session/goal/held","params":{"sessionId":"a3f8bc12-…","turnId":"7c1e…","turns":8}}
```

An interrupt ends the turn, not the goal, but no turn starts on the goal by
itself after it, as in Claude Code: the goal goes on once the next `turn/start`
turn ends, or at once after a `session/goal/set` (such as `status: "active"`).
`turn/start` during one of Koda's own turns is refused as during any turn: send
`turn/steer` instead.

## A suggested next prompt

After a user's turn ends with a reply, in a session a client of the server
started, `session/promptSuggestion` (Koda's own, as Claude Code's prompt
suggestions) brings what the user may type next, with the `turnId` of the
turn it follows. It comes after `turn/completed`, from one short request on
the turn's conversation; a turn that starts first drops it, and none comes
for a side chat, a sub-agent or a session the terminal UI started.
`prompt_suggestions = false` in `config.toml` stops it for sessions that
start or resume after.

```json
{"jsonrpc":"2.0","method":"session/promptSuggestion","params":{"sessionId":"a3f8bc12-…","turnId":"7c1e…","suggestion":"Run the tests"}}
```

## Reviewing changes

`review/start` reviews the session's changes as a turn of the session, as
Codex's `review/start` does (with `sessionId` for `threadId`). `target` says
what: `{"type": "uncommittedChanges"}`, `{"type": "baseBranch", "branch":
"main"}` (Koda finds the merge base), `{"type": "commit", "sha": "a1b2c3d",
"title": "Fix the parser"}` or `{"type": "custom", "instructions": "..."}`.
`delivery` may be left out or `"inline"`, Codex's only value. An empty branch,
sha or instructions is refused with Codex's errors (`"branch must not be
empty"`), and so is a review while a turn runs (`"a turn is already
running"`). The answer is the turn in progress and `reviewSessionId`, the
session named:

```json
{"jsonrpc":"2.0","id":5,"method":"review/start","params":{"sessionId":"S","target":{"type":"uncommittedChanges"}}}
{"jsonrpc":"2.0","id":5,"result":{"turn":{"id":"T","status":"inProgress","error":null,"usage":null,"durationMs":null},"reviewSessionId":"S"}}
```

The turn opens with an `enteredReviewMode` item whose `review` names the
target (`current changes`, `commit a1b2c3d: Fix the parser`). A reviewer runs
Codex's rubric on `review_model` (else the session's model) without the
session's conversation, in Plan mode with nothing that asks; its tool calls
arrive in the turn after the `enteredReviewMode` item, as Codex forwards its
reviewer's, and its own text isn't sent. The turn ends with an
`exitedReviewMode` item whose `review` is the findings as text, in Codex's
words, then an `agentMessage` saying the same. The session's history keeps
the review as Codex's does, a user message with the findings and that
answer, so the next `turn/start` can ask to fix one. The turn can't be
steered (`"cannot steer a review turn"`); `turn/interrupt` stops it, and the
history then says the review was interrupted.

## Background commands

A command the model starts with `Bash` `background: true` outlives its turn;
`session/backgroundTerminals/list`, `terminate` and `clean` list and stop them.
When one exits by itself, Koda tells the model, as Claude Code does: its
command, exit code, run time and last lines, at the running turn's next step,
or in a turn Koda starts for it when the session is idle (`turn/started` with
no `turn/start` before it). `session/backgroundTerminals/exited` reports it,
with the `turnId` of the turn that tells the model:

```json
{"jsonrpc":"2.0","method":"session/backgroundTerminals/exited","params":{"sessionId":"a3f8bc12-…","turnId":"7c1e…","data":[{"processId":"5821","command":"cargo test","exitCode":0}]}}
```

A process a client or Koda stopped isn't reported. While a process or an agent
the model started is running, Koda starts no turn on the session's goal by
itself. Its end does, and so does a client stopping it: the goal's next turn
says what was stopped. A check-in follows if the goal waits past
`goal_checkin_minutes`.

### Told as it changes

A client needn't list again to stay current. Each time what `list` would
answer changes (a process or background agent starts or ends, an agent's
session, mode or wait for an approval changes, `waiting` flips),
`session/backgroundTerminals/changed` carries the whole answer, as Claude
Code's `background_tasks_changed` carries its live set: replace what you
had with it. A burst of changes sends one. It is also sent to a client right
after it joins an open session (`session/resume`), after the answer, so a
client that comes back learns what runs without waiting for the next change,
as Claude Code sends its live set to a host that initializes again. Codex has
no notification for its background terminals.

```json
{"jsonrpc":"2.0","method":"session/backgroundTerminals/changed","params":{"sessionId":"a3f8bc12-…","data":[],"waiting":true,"agents":[{"agentId":"a1b2c3d4e5f6","agentName":"explore","prompt":"Find the retries","startedAt":1796573190617,"sessionId":"6cbd…","mode":"auto"}]}}
```

A background agent's end comes as it happens, before the `changed` that drops
it, as Claude Code's `task_notification` comes before its
`background_tasks_changed`: `session/backgroundTerminals/agentEnded` with its
`status`, `completed`, `failed` or `stopped` (by the model, a client or
Koda), and its session. The model is told of a finish at its next step, or in
a turn Koda starts for it; a stopped agent isn't told. Codex's nearest is the
`subAgentActivity` item it adds to the parent thread.

```json
{"jsonrpc":"2.0","method":"session/backgroundTerminals/agentEnded","params":{"sessionId":"a3f8bc12-…","agentId":"a1b2c3d4e5f6","agentName":"explore","agentSessionId":"6cbd…","status":"completed"}}
```

`list`'s `waiting` says whether Koda will start a turn by itself for the
model's background commands: one is running, or has ended and the model hasn't
been told yet. Processes an ordinary command left running are listed but don't
count. `koda exec` waits while it's true, as `claude -p` waits for background
work. In a session started with `approvalPolicy: never`, which nobody attends,
background commands have a time limit, as Claude Code's do in an unattended
session: `background_time_limit_minutes` (10 by default), or the `timeout`
the model passes, up to 2 hours. Koda stops a command at its limit and tells
the model, which can start it again with a longer `timeout`.

## Errors

| The client sends | Koda answers |
|------------------|--------------|
| A line that isn't JSON, or isn't UTF-8 | `-32700`, with `"id": null` |
| JSON that isn't a JSON-RPC message, or a batch (an array) | `-32600`, with the message's `id` when it has one |
| A request before `initialize`, or a second `initialize` | `-32600`, `Not initialized` or `Already initialized` |
| An experimental method without `experimentalApi` | `-32600`, `… requires experimentalApi capability` |
| A method Koda doesn't have | `-32601` |
| Parameters that don't fit | `-32602` |
| A request about a session that isn't open, or a turn that isn't running | an error that says so; nothing else is affected |
| A notification | nothing: Koda defines none from the client |
| A message over 64 MiB | `-32600`, with `"id": null`, and the connection ends |

Codex drops a line it can't parse, with no answer. Koda answers it, as JSON-RPC
says to, since it keeps `"jsonrpc"` so that standard libraries can be used.

64 MiB is the limit Codex's WebSocket transport has (tungstenite's default): a
pasted image in base64 fits, and a client that never sends a newline can't make
Koda read without end.

## When the client reads slowly

Messages wait in a queue until the client reads them, in order; none is
dropped, and Koda's turns don't wait for the client. Codex's stdio does the
same. The queue grows only while the client lags, so read stdout promptly, on
its own thread or task if your program blocks elsewhere.

On the shared server's socket (below), a client is let go instead once 4,096
messages wait for it, as Codex lets a socket client go when its queue fills:
what waited is dropped and the connection closes. Its sessions go on; attaching
again reads them and resends any request still waiting.

## Ending

Koda stops when stdin closes, when stdout breaks, or on Ctrl+C or `SIGTERM`
(the client may keep stdin open). Running turns stop, each with one
`turn/completed` (`interrupted`); open requests are closed with
`serverRequest/resolved`; what is queued is written while the pipe takes it;
and the process exits 0. `serve/stop` is refused here, with an error saying
to close stdin: it is for the [shared server](#the-shared-server), and
Codex's stdio app-server, which has no stop request either, ends the same
way.

## The shared server

`koda serve` with no transport flag is the shared server: one Koda that
several clients use at once, on a Unix socket, as
`codex app-server --listen unix://` serves them.

```bash
koda serve                                   # ~/.config/koda/serve/koda.sock
koda serve --listen unix:///tmp/koda/k.sock  # somewhere else
```

Each connection speaks what `--stdio` speaks, one JSON-RPC line each way,
`initialize` first. (Codex frames its socket as WebSocket; Koda's clients are
local programs, so one framing for both transports keeps their code the same,
and `nc -U ~/.config/koda/serve/koda.sock` is enough to try it.)

- **Each client hears its own sessions.** A connection is subscribed to the
  sessions it starts or forks; a session's notifications and requests go to
  its subscribers, and a message that belongs to no session goes to every
  connection.
- **A session outlives its client.** A connection that closes, or sends
  `session/unsubscribe`, leaves its sessions open, and a running turn goes on,
  as do its background agents and commands. A session with no client and
  nothing going on for a minute is closed, as Codex unloads an idle thread:
  nothing going on is no running turn, no request waiting for an answer
  (Codex's thread is active while it waits on an approval), and no
  background agent or command running or with an end not yet told to the
  model (Codex's eviction of a running agent's thread answers `Busy`). The
  minute counts from when the last of these ended, and a session found with
  background work running is looked at again a minute later. Its goal stops
  when it closes. `session_unload_delay_secs` in the config file sets how
  long, as Codex's `thread_unload_delay_secs` does; a server started by the
  TUI still stops after ten minutes with no client and no work, background
  work counted once the session's minute has passed.
- **Attaching.** `session/resume` with the id of a session that's open
  attaches the client to it, as Codex's `thread/resume` subscribes to a loaded
  thread: the answer is the session as it runs, with its turns, and nothing
  starts again. A turn that is running comes as it stands, `inProgress`, with
  its completed items and then the ones still open: a message with its text
  so far, a tool call `inProgress` with the notices sent about it (an open
  item has no `completedAtMs`). The answer's `settings` say what the
  session's turns run with (model and alias, provider and endpoint, effort,
  mode), as `session/settings/updated` does. After it come what the client
  wasn't there to hear: the token counts, the plan and the turn's diff as
  last sent, then the requests still waiting. The client hears nothing of
  the session before the answer, and after it everything that follows,
  once: the session answers at one point in its own stream of messages,
  and the client is subscribed there.
- **One writer per session.** One process writes a session at a time, as
  Codex keeps one writer per thread. While a session is open in one Koda
  process (this server, a `koda exec` run, or a TUI started with
  `--no-daemon` or `--oss`), opening, renaming or deleting it from another
  is refused with `-32600` and "session … already has an active writer";
  `session/read` and `session/turns/list` still read it. The lock files live
  in `session-writer-locks/` beside Koda's database, and a process that ends
  lets its sessions go.
- **Requests wait for a client.** An approval, a question or the loop cap goes
  to every client attached to its session; the first answer counts, and the
  others get `serverRequest/resolved`, so they can drop their prompt. A client
  that attaches later is sent the requests still waiting, after the session.
  One that nobody answers within a day (`approval_wait_timeout_secs`) is
  answered no: the approval is refused, the question gets an empty answer and
  the loop stops.
- **Answers** come back on the connection that asked. Koda takes an answer to
  one of its own requests (an approval, a question) from any connection; the
  first one counts.
- **Private to you.** The socket is readable by its owner only, in a folder
  only you can change; a connection from another user is refused, and a lock
  keeps a second `koda serve` from taking the socket over. A socket left by a
  crashed server is replaced. Sandboxed commands can't connect to it.
- **A client that stops reading is let go** once 4,096 messages wait for it
  (a TUI suspended with Ctrl+Z, a client that hangs), as Codex does, so one
  stuck client can't make the server hold everything.
- **After a crash,** the next server opens a session from what was stored. A
  turn that was running when the server died reads as `interrupted`, and its
  question stays in the conversation.
- **It runs until** Ctrl+C, `SIGTERM` or `koda serve --stop`, then stops
  every session and removes the socket. Its sessions stay stored, and open
  again as they were. Background work still running goes on in the next
  server (below). Over the protocol, `serve/stop` does the same; with
  `ifIdle` it stops only if no session is in use (a client, a running turn or a
  request waiting) and no other client is connected. `serve/stop` is the
  socket server's only: `koda serve --stdio` refuses it, since it has one
  client and stops when that client closes stdin, as Codex's stdio
  app-server does.

## One version, and updates

Every Koda client and the server run the same version: a client uses only a
server whose `serverInfo.version` in the `initialize` answer is its own. Koda
doesn't keep its protocol compatible across versions, so a client of another
app (the desktop app included) follows the same rule:

- **An older server is replaced.** Send `serve/stop` with `forUpdate` (your
  version) and `ifIdle`. Connected clients don't hold it back, since none can
  go on with a server of another version: with no session working it answers
  `{"stopped": true}`, tells every client, and stops; start a server of your
  version once its socket is gone. A session is working while a turn runs in
  it, a request waits for an answer, or background agents or commands it
  started run (the server asks each session, as before closing one nobody
  views): working sessions aren't interrupted unless the user says so, as
  Claude Code's supervisor leaves them alone when it moves sessions to an
  update. With any, it answers `{"stopped": false, "working": N}` and
  changes nothing: ask the user, as Codex's TUI does before a restart that
  may interrupt work, then send `serve/stop` with `forUpdate` and
  `afterTurns` to wait for that work, or with `forUpdate` alone to stop it
  now (turns end `interrupted`, stored; background agents and commands
  stop, and the agents go on in the next server). While it waits it answers `{"draining": true}` and refuses new
  turns (`turn/start`, `review/start`, `session/compact/start`,
  `session/goal/set`) with Codex's error, `"Server is draining; retry after
  reconnecting"`, `data: {"reason": "serverShuttingDown"}`. It stops once
  the last turn has ended and no request waits, and once background work
  has finished and been told to the model, or a minute after it began
  waiting, whichever is first: running turns are waited for as long as they
  take, as the user chose, while background work can run for hours, and the
  agents still running then go on in the next server. `shutdown_grace_secs`
  in the server's config file changes the minute, as Codex's daemon's
  `shutdownGraceSeconds` does: 0 to 300 seconds, where 0 stops as soon as
  the turns have ended; another value stops `koda serve` from starting.
  A server that something outside Koda keeps running
  ([`koda serve --managed`](#koda-serve---managed)) adds `"restarts": true`
  to its answers: wait for the next one at the socket instead of starting
  one. `shutdown_grace_secs` is read when the server starts, from
  `config.toml` (the file a server the TUI or the app starts reads) or
  `-c shutdown_grace_secs=N` on a `koda serve` you run yourself;
  `serve/stop` has no field for it.
- **Background agents cut off go on in the next server.** When a server
  stops (for an update, or stopped) with background agents or commands
  still running, it records them with their session. The next server opens
  each such session as it starts, before it takes clients, with no client,
  and continues each agent in its own conversation, under the same id, told
  Codex's words for a turn its daemon's restart cut off: "The server
  restarted and interrupted the previous turn. Continue the unfinished work
  from the saved conversation. Check the current state before repeating
  actions that may already have completed." Its finish reaches the model as
  any background agent's does, and the session closes by the usual rule
  once nothing goes on. This is Codex's daemon snapshot and continuation,
  and what Claude Code does when a session's process restarts: its
  background agents carry over to the next one. A continued agent runs in
  the mode its calls ran in, never wider, and follows a later switch of the
  session to a stricter mode as any background agent does. One whose
  session now opens in a stricter mode than the agent ran in (Plan, where
  the agent ran in Auto: a client opened it in Plan) isn't continued, as Codex won't
  continue a turn under a changed permission profile; the model is told, as
  of a finished agent, and `SendMessage` to its id continues it in the
  session's mode. Background commands can't move between processes:
  they were stopped, and the model is told so at its next step. A session
  holding only stopped commands isn't opened for them; it is told when it
  next opens. A server from before this release records nothing.
- **A newer server means Koda was updated** while you were running. Don't use
  it, and don't stop or replace it; say the client must be started again.
- **`serve/updating`** goes to every client before the server stops for an
  update: `version` is the one replacing it, and `working` the sessions it
  still waits for (0 when it stops at once). A client of the old version
  can't go on afterwards, so it tells its user to start it again rather than
  reconnecting, and doesn't start a server of its own version in the gap.

Codex drains its app-server in the same way when its manager restarts it onto
a new version (60 seconds, `shutdownGraceSeconds`, for running turns, then it
stops them); its clients use a server of another version and warn. Koda
waits for the user's choice, gives background work Codex's grace
(`shutdown_grace_secs`, 60 seconds by default), and doesn't use a server of
another version.

### `koda serve --start`

A client doesn't have to do all of the above itself: `koda serve --start`
does it, as `koda` does at start-up, and as Codex's apps run
`codex app-server daemon start`. Run the `koda` of your client's version,
with the environment the server should have (it keeps the environment of
whatever starts it). It makes sure a server of its version answers at Koda's
socket (or the one `--listen` names), then prints one JSON object and exits:

| `status` | Exit | Meaning |
|---|---|---|
| `alreadyRunning` | 0 | A server of this version was running |
| `started` | 0 | None answered, so one was started; it stops after ten minutes with no client and no work, unless launchd runs it |
| `restarted` | 0 | An older one was replaced |
| `busy` | 1 | An older one has `working` sessions (a turn, a waiting request, or background agents or commands running), and nothing changed. Ask the user, then run it again with `--running-turns wait` or `--running-turns stop`. `draining: true` means it already waits for them, so only `wait` is left |
| `newerServer` | 1 | Koda was updated since this `koda` was installed: start the updated one |
| `failed` | 1 | It couldn't be reached or started |

Every answer has `socketPath` and `cliVersion`, `serverVersion` when a server
answered (with `newerServer`, it can be the version launchd would start), and
`message` to show a person when it isn't ready. With
`--running-turns wait` it returns once that work has finished (background
work gets `shutdown_grace_secs`, a minute by default) and the new server is
up, which can take as long as the turns do. A server it starts has 30
seconds to answer, as Codex's daemon has; one that exits without answering
is `failed` a few seconds after, and `message` says it exited.

```console
$ koda serve --start
{"cliVersion":"0.8.1","serverVersion":"0.8.1","socketPath":"/Users/me/.config/koda/serve/koda.sock","status":"started"}
```

Where launchd runs Koda's server ([below](#koda-serve---managed)), `--start`
has launchd start it, and starts none of its own. If launchd runs an older
`koda` than this one, it changes nothing and answers `failed`, naming the
one to update; a newer one, `newerServer`. That server doesn't stop for being
idle, and has the environment its property list gives it, not that of the
client that had it started.

No client owns the server: closing one stops nothing, and the last one to go
leaves it to its idle exit.

**What stays the same across versions** is only what two versions need to
speak to each other for this: `initialize` and the `serverInfo.version` in
its answer, `serve/stop` with its fields and answer, and `serve/updating`.
Anything else in the protocol may change in any release, with the client
and server changing together.

### `koda serve --managed`

For a server that a service manager keeps running, as on an always-on Mac:
it never stops for being idle, and its exit code says whether to start it
again.

| Exit | Meaning |
|---|---|
| 0 | Stopped: `koda serve --stop`, `serve/stop`, `SIGTERM` or Ctrl+C. Leave it stopped |
| 75 | It made way for a newer Koda, or waited for another server to go. Start it again |
| Anything else, or a signal | It failed. Start it again |

In a launchd property list that is `KeepAlive` with `SuccessfulExit` false;
in a systemd unit, `Restart=on-failure`. Give it a path to `koda` that stays
the same across updates (`/opt/homebrew/bin/koda`, not the versioned one
behind it), so that it comes back as the new version.

On macOS, clients know the service by its name and socket: a LaunchAgent
`~/Library/LaunchAgents/io.github.lijunzh.koda.serve.plist` whose
`ProgramArguments` have `--listen` and `unix://` with the socket's full path
as two entries. When no server answers there, `koda` and the desktop app have
launchd start it (loading it first if it isn't loaded). Under another service
manager only an update is waited for: after a crash, a `koda` that finds no
server starts one, and the service manager's waits until that one has gone.
A LaunchAgent runs once you're logged in, so an always-on Mac needs automatic
login to have its server back after a restart. Codex's daemon has
no such service: its next client starts it again after a crash or a restart
of the Mac.

[`koda serve --install`](./background-server.md#always-on) writes that
LaunchAgent and loads it.

A managed server that finds another `koda serve` at its socket waits for it
to go, then exits with 75, so that the version installed by then starts.

## The TUI on the shared server

How to think about the server, and the commands to manage it, are in
[The background server](./background-server.md); this section is the detail.

`koda` works on the shared server, as Codex's TUI works on its daemon: it
connects to `~/.config/koda/serve/koda.sock`, and when nothing answers it
starts `koda serve` in the background, which stops once it has had no client
and no work for ten minutes. Your sessions run there, so a TUI you close
leaves the session for the next one: `koda resume` picks it up, and an approval
it was waiting for is still there.

- **Its own process instead** with `--no-daemon`, and for runs the shared
  server can't serve as asked, as Codex's TUI does: `--oss` (its model server
  and key live in that process) and any `-c` value or flag that sets one
  (`--mode`, `--reasoning-effort`, `--agent`, …), since the server reads its
  own config. `koda exec` always runs in its own process.
- **Another server:** `koda --remote unix://PATH` uses the server at that
  socket; it isn't started or replaced.
- **If the server goes away** (it crashed or was stopped while the TUI was
  open), the TUI reconnects, as Codex's TUI does: it tries at once, then after
  1, 2 and 4 seconds, then every 8 seconds, for two minutes, starting Koda's
  own server again when nothing answers (not one given with `--remote`). The
  session opens again where it was, and an approval it was waiting for comes
  back. It opens with the settings it runs with there, its mode among them:
  a mode you switched to that the server hasn't applied isn't shown, as in
  Codex. One sent while the connection was down is lost; one queued behind a
  turn the server kept running still applies when that turn ends. The TUI
  says the server didn't confirm it, and a prompt that set off the reconnect
  waits in the input box for you to check the mode.
  A turn the server kept running is followed again; a turn that was
  running when the server itself stopped ended with it, and the TUI says so.
  A side conversation ends with the connection: the TUI returns to the main
  session, and the side conversation is deleted. A sub-agent's session open
  in the TUI returns to the main session too, and is kept, as leaving it
  keeps it. Ctrl+C quits while it tries. If it gives up, your next
  prompt tries again.
- **After an update,** the first `koda` you run replaces the older server
  (see [One version, and updates](#one-version-and-updates)). Windows that are
  only open don't hold it back. If sessions are working (a turn, or
  background agents or commands, running), it asks: wait for them to finish
  (the default, and what it does with no terminal to ask on; background work
  gets `shutdown_grace_secs`, a minute by default; Ctrl+C leaves, and the
  server restarts after them anyway),
  restart now (turns stop, saved as interrupted, and background work stops),
  or quit and leave it running. The older windows say Koda was updated; once their server
  has gone they ask you to quit and run `koda --resume <id>` rather than
  reconnecting. A `koda` older than the running server doesn't use or replace
  it, and says Koda was updated. A server from before 0.7.13 doesn't know
  this and refuses while other windows are open: `koda` then says to run
  `koda serve --stop` (which stops their turns) and start it again.
- **API keys:** the server has the environment of the shell that started it.
  A key saved with `/key` works for every TUI; one only in a shell's
  environment reaches the server only if that shell started it.
