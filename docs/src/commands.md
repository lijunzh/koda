# Slash commands

Type `/` in the input box for the list. The desktop app has the same commands, but for
[a few](./desktop-conversation.md#commands-and-skills).

## The thread

| Command | What it does |
|---|---|
| `/new`, `/clear` | Start a new thread with the same model and mode |
| `/resume [id or name]` | Open an earlier thread. Alone, it lists them: type to search, `Ctrl+A` archives, `Tab` shows the archived ones |
| `/resume delete <id>` | Delete a thread for good |
| `/rename [name]` | Name this thread |
| `/fork` | Copy this thread and go on in the copy |
| `/archive` | Put this thread away and quit |
| `/exit`, `/quit` | Quit |

More in [Threads](./threads.md). The start of an ID is enough.

## The work

| Command | What it does |
|---|---|
| `/plan [prompt]` | Switch to [Plan](./approval.md#planning-before-changing-anything), and send the prompt |
| `/goal [objective]` | Work on something until it's done ([below](#goal)) |
| `/review [branch \| commit \| instructions]` | Have the changes reviewed ([below](#review)) |
| `/diff [review \| commit]` | List the uncommitted changes, have Koda review them, or have it write a commit message |
| `/rewind [n]` | Go back to before an earlier prompt ([below](#rewind)) |
| `/side [question]`, `/btw` | Ask something [on the side](./tui.md#side-conversations) |
| `/stop`, `/clean` | Stop every background command and agent |
| `/init` | Have the model write an `AGENTS.md` for the project |
| `/copy [n]` | Copy Koda's last reply, or the nth from last |

## The model and its context

| Command | What it does |
|---|---|
| `/model [name]` | Pick a model of this provider. It becomes the default for new threads, unless you pick it with `s`, or the [agent](./configuration.md#precedence) you run as names its own `base_url` and `model` |
| `/provider [name or URL]` | Pick another provider's model. That starts a new thread |
| `/key`, `/keys` | Save an API key, for a provider or for web search |
| `/context [all]` | Show what fills the context window |
| `/compact` | [Summarize](./context.md) the older part of the conversation now |
| `/status` | Show the thread's ID, model, mode, sandbox and instruction files |

## What Koda has

| Command | What it does |
|---|---|
| `/memory` | Show the [instruction files](./memory.md) in use |
| `/schedule` | List the [scheduled jobs](./scheduled-jobs.md). In the desktop app, the **Scheduled** page |
| `/schedule run`, `pause`, `resume` or `remove <name>` | Run a job now, pause it, let it run again, or remove it (terminal) |
| `/skills [query]` | List the [skills](./skills.md) |
| `/agents` | List the [agents](./agents.md) |
| `/mcp [verbose \| reconnect]` | Show the [MCP servers](./mcp.md), or take changes to them |
| `/help` | List the commands |
| `/feedback` | Save a report to attach to an issue ([below](#feedback)) |

## How a turn is shown

| Command | What it does |
|---|---|
| `/verbose [on \| off]` | Show every step in full, as `Ctrl+O` does |
| `/focus [on \| off]` | Show a finished turn as its prompt, one line and the answer. New threads keep the choice |
| `/expand [n]` | Show the full output of the last tool call, or the nth from last |
| `/vim` | Turn [vim editing](./tui.md#vim-mode) on or off |

## `/goal`

A goal keeps Koda working, turn after turn, until it's achieved:

```text
/goal Migrate every handler to the new API and get the tests passing
/goal                  ← show it: its status, tokens and time
/goal pause            ← and /goal resume
/goal budget 500k      ← limit the tokens it may use
/goal clear
```

It stops when the model marks it complete or blocked, when you pause or clear it, when its
budget is used up, when a turn fails, or when three turns in a row get nothing done.
Stopping a turn with `Esc` pauses it. Text you send meanwhile joins the running turn.

**Give a big goal a budget.** A model that keeps working without marking the goal complete
goes on. `max_goal_token_budget` in `config.toml` sets a limit for every goal. After eight
turns in a row that run no tool, because it called none or every call was refused, Koda puts
the goal on hold until your next message.

While a background command or agent runs, the goal waits for it, and Koda checks in after
30 minutes (`goal_checkin_minutes`). In Plan, a goal starts no turns. `goals = false` turns
goals off.

### Who decides it's done

The working model does, after checking its own work against the goal. With `goal_judge =
"evaluator"` in `config.toml`, a separate check reads the conversation after each turn and
decides. It can't run anything, so it goes by what the conversation shows, such as test
output. An [agent](./agents.md#choosing-tools) that doesn't have `UpdateGoal` is always
checked this way.

## `/review`

A separate reviewer reads the changes in Plan, without your conversation, and lists the
bugs they introduce, ranked P0 to P3. You can then say "fix the P1". It asks you nothing
and has no web access, whichever agent the thread runs.

| You type | It reviews |
|----------|------------|
| `/review` | The uncommitted changes, new files included |
| `/review main` | The changes since the branch left `main` |
| `/review a1b2c3d` | One commit |
| `/review focus on error handling` | Whatever you describe |

`review_model` in `config.toml` picks the model.

## `/rewind`

Alone, it lists the prompts you sent; pick one to take it and everything after it out of
the conversation. `/rewind 2` takes out the last two turns. Files stay as they are. It
can't go back past a compaction, or run while a turn does.

## `/feedback`

Saves a report as a `.zip` in `~/.config/koda/feedback/` and prints its path. Nothing is
sent. It asks what kind of report it is, whether to include logs and the thread's
history, and for a note.

With logs, the file can hold your prompts, commands and tool output, so look through it
before you share it. API keys in your environment are left out.
