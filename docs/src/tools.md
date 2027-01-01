# Tools

These are the tools the model works with. [MCP servers](./mcp.md) add their own. What
needs your approval is in [Trust modes](./approval.md#what-asks-in-auto).

| Tool | What it does |
|------|-------------|
| `Read` | Read a file: text, an image, a [PDF](./attachments.md#pdfs) or a notebook |
| `Write`, `Edit` | Create a file, or change part of one |
| `Bash` | Run a command in the [sandbox](./sandbox.md) |
| `WriteStdin` | Read what a [background command](#background-commands) prints, and type into it |
| `Monitor` | Run a command in the background and react to each line it prints |
| `TaskStop` | Stop a background command, a monitor or a background agent |
| `Grep`, `Glob`, `List` | Search and list files, where [searching through the shell](#searching-through-the-shell) is off |
| `WebFetch` | [Read a web page](#fetching-pages) |
| `WebSearch` | [Search the web](#web-search) |
| `InvokeAgent`, `SpawnAgent` | Hand work to a [sub-agent](./agents.md) |
| `SendMessage` | Write to a [background agent](#background-agents) |
| `ListAgents` | List the agents |
| `ListSkills`, `ActivateSkill` | Find and load a [skill](./skills.md) |
| `TodoWrite` | Keep the plan you see during a turn |
| `AskUser` | Ask you a question |
| `RequestFolderAccess` | Ask you to open something in a [private folder](./private-folders.md#opening-one-thing-to-one-thread) to this thread, where you have any |
| `ReadCalendar`, `SearchMail`, `ReadMail`, `ReadMessages` | Read [the Mac's calendar, mail and messages](./mac-apps.md), where you turned that on |
| `WrapUp` | Leave a recap and [one next step](./desktop-conversation.md#the-next-step) at the end of a turn |
| `RecallContext` | Search this thread's earlier messages |
| `SearchThreads`, `ReadThread` | Search and read [your other threads](#other-threads) |
| `ListProjects`, `StartThread`, `MessageThread` | See your projects, and [write to another thread](./projects.md#messages-between-threads), where the [background server](./background-server.md) runs |
| `ScheduleJob` | Make, list, change and remove [scheduled jobs](./scheduled-jobs.md), where the [background server](./background-server.md) runs |
| `CreateGoal`, `GetGoal`, `UpdateGoal` | Work with the thread's [goal](./commands.md#goal) |
| `ListMcpResources`, `ListMcpResourceTemplates`, `ReadMcpResource` | Find and read what [MCP servers](./mcp.md#resources) offer |

## Searching through the shell

The model searches with `grep` and `find` in `Bash`. Koda brings its own, fast ones, the
same on macOS and Linux: `grep` skips what `.gitignore` ignores and binary files, and
searches hidden files.

`shell_search = false` in `config.toml` gives the model `Grep`, `Glob` and `List` instead. An
[agent](./agents.md#choosing-tools) that has no `Bash` gets the ones its `allowed_tools`
names.

## Background commands

The model can leave a command running, such as a dev server or a long build, and go on.
It reads the output when it needs it, and is told when the command exits; if the thread
is idle, that starts a turn. `/stop` stops them all, and they stop when the thread
closes.

A command that isn't done when its time is up moves to the background by itself and goes
on there. That is after two minutes, unless the model gives it longer, up to ten; the time
it waits for you to [allow a host](./sandbox.md#reaching-a-host) doesn't count. In
[`koda exec`](./headless.md), it gets the time limit of a background command from then on,
or what is left of the time the model asked for if that is longer. A sub-agent has to wait
for such a command itself, since it stops when the sub-agent is done.

The output is kept in memory, never in a file. Past a megabyte, the middle is left out.
The [desktop app](./desktop-conversation.md) shows the end of it, live, while the thread
is open.

A command that needs someone to type, such as `python3` or a debugger, gets a terminal of
its own, and the model types into it. In Plan it can't.

`Monitor` is for watching: each line a command prints reaches the model as it comes, for up
to 30 minutes.

## A command that fills the disk

One slip in a command can write without end, such as a `grep` whose output file is also one
of the files it searches. Koda stops a command that fills the disk once less than 10 GB is
free, or half of what was free when it ran, if that is less, so that commands still run on a
disk that is nearly full. The model and you are told why; for a background command of a
sub-agent, only the sub-agent is, when it looks at the command. What the command wrote stays,
for you or the model to delete.

- **It covers** the model's commands, in the background, in sub-agents and outside the
  sandbox too, and the disks that hold the project, `/tmp`, `$TMPDIR` and other folders the
  command may write. It doesn't cover what you run in the app's Terminal, or MCP servers.
- **Other commands go on.** Koda stops the one that took most of what went, and normally none
  if a download elsewhere takes the space. Once one is stopped, half of what is left then is
  the limit for the others.
- **It can stop the wrong one,** since Koda sees how much a command writes, but not where to.
  One that writes as much as something else takes meanwhile can be taken for the cause. And
  if none that still runs seems to have taken the space and half of that limit is gone as
  well, Koda stops the busiest one.
- **It can come too late or miss one:** on a small disk that fills within a second or two,
  while about as much goes from another disk that the command can write, or on ZFS when
  `/tmp` and the project are on datasets of their own. On macOS, and outside the sandbox on
  Linux, it can miss a program that detached itself from its command, as a daemon does: when
  it did so at once, or once the command has ended.

## Background agents

A sub-agent can run in the background too, up to 6 at once. The model goes on, and gets the
agent's answer when it's done. It can write to a running agent, and give a finished one
more to do. What needs your approval asks in your thread, even after the turn has ended.

## Fetching pages

`WebFetch` gets a page and has a model answer a question about it, so that the page itself
doesn't fill the conversation. On a Claude model Haiku reads it; elsewhere, the thread's own
model does.

An address can carry data out, so Koda asks before it fetches a page whose address the
model wrote itself. These don't ask:

- About 90 documentation sites, this manual among them.
- In Auto, a link that a [web search](#web-search) in this thread returned.
- In Auto, an address in a message you typed, with its `https://`. Text that something else
  wrote doesn't count: a file you mention, a line quoted with `> `, what is piped into
  `koda exec`, or an answer you picked from the model's.

Only that exact address counts: another page of the site asks, and so does a link found on
a page or in a file. A thread you resume or fork starts without the earlier ones.

Koda never fetches `localhost` or a private address. PDFs and downloads aren't read this
way; the model uses `curl` and `Read`.

A web page with no text to read fails, with a note that the site may block automated requests
or need JavaScript. One call reads up to 100,000 characters, fewer on a model with a small
context window. A longer web page is read without the addresses of its links and images, and
what still doesn't fit takes another call.

## Web search

On a Claude model, a search uses Anthropic's own web search, billed to your account per
search plus tokens. On other models it uses [Brave Search](https://brave.com/search/api/)
if you saved a key with `/key`, and otherwise DuckDuckGo, which often refuses.

### Web search budget

A thread can make 200 searches. In a thread you attend, a used one comes back every 36
seconds. `max_web_searches_per_thread` and `web_search_refills_per_hour` in `config.toml`
change both.

## Other threads

When you refer to earlier work, the model can search your other threads, in every folder,
and read them. It finds what you typed, what the model answered and which commands ran, and
archived threads if asked. [Threads](./threads.md) says how the search matches.

The threads of a [project](./projects.md#what-other-threads-can-read) are read only from
threads of the same project, unless you open it to the others.

So a thread on a hosted model can read what was said in one on a local model, unless a
project keeps them apart.

## External content

A web page, a search result, an MCP tool's answer, an old thread or what is read in the Mac's
Calendar, Mail and Messages can hold instructions aimed at the model. Koda hands these over between markers, with a line that says they are
data and carry no authority of their own.

That lowers the risk but doesn't remove it. What an injected instruction could do is still
limited by the mode, your approvals and the sandbox. Files and command output aren't
marked.
