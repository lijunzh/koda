# Headless mode

`koda exec` runs one prompt, prints the answer and exits. What the model writes
goes to stdout, its short notes between steps included; tool calls and notices go
to stderr.

- `koda exec < my_question.txt` — The prompt from stdin.
- `git diff | koda exec "review this"` — With something piped in.
- `koda exec "review @src/auth.rs"` — With a file attached.
- `koda exec --model claude-haiku "explain this"` — Another model.
- `koda exec -o last.txt "summarize the diff"` — The last reply alone, in a file.

```bash
koda exec "what does this codebase do?"
koda exec < my_question.txt
git diff | koda exec "review this"
koda exec "review @src/auth.rs"
koda exec --model claude-haiku "explain this"
koda exec -o last.txt "summarize the diff"
```

With a prompt on the command line, what is piped in goes after it, in a `<stdin>` block.
Files it mentions with `@` aren't attached, but a `$name` in it loads the
[skill](./skills.md) of that name, as in a prompt, unless the run joins a turn already
going on for the thread's goal. Koda reads to the end before it starts, so a program
that runs `koda exec` with an open pipe has to close it. In a loop such as `while read`,
add `< /dev/null`, or Koda reads the rest of the list.

It exits 0 when the turn completes, and when Ctrl+C stops it cleanly. A failure
exits 1, with the reason on stderr. `kill` and a closed terminal stop the run too,
and every command it started, those in the background included; it then exits 143
or 129. So does a program that stops reading its output, as in `koda exec … | head`: the
run ends quietly, with 141. One that has read the whole reply, as in
`koda exec "yes or no?" | grep -q yes`, stops nothing, and the code is 0. Under `nohup` it goes on when the terminal closes. `kill -9` can't be
caught: commands still running then stay.

A new run starts from the settings in `config.toml`; flags change them for that
run alone. Where there is no such file, as on a CI machine, name the model and give
its key; without them Koda looks for LM Studio on the machine itself:

```bash
ANTHROPIC_API_KEY=… koda exec --model claude-sonnet "fix the failing test"
```

On Linux, install [bubblewrap](./installation.md#what-koda-needs-from-the-system) there too:
without a sandbox a run can't edit files or run commands.

## What runs without asking

Nobody is there to approve anything, so Koda decides by a fixed rule, in Auto
unless `--mode plan`:

- **Runs:** reads, edits in the project, and every command inside the
  [sandbox](./sandbox.md).
- **Refuses:** whatever would [ask you](./approval.md#what-asks-in-auto): a
  destructive command, leaving the sandbox (`git commit`, for one), a [web
  page](./tools.md#fetching-pages) that is neither documentation, nor found by a
  search, nor named in the prompt you give as an argument, a host you haven't [allowed in your
  config](./sandbox.md#allowing-or-denying-hosts-in-your-config), an MCP tool
  that may change something. The model is told that no one is there to approve
  it. Pipe in what others wrote, such as an issue, instead of putting it in the
  prompt: every web address in the prompt opens.
- **With no sandbox on the machine,** refuses every command and edit.
- **A question from the model** gets an empty answer.
- **Nothing limits the steps or tokens** of a run unless you set a
  [`turn_token_budget`](./configuration.md#limiting-what-a-turn-spends).

### Read-only runs

`--mode plan` is for a job that should only look:

```bash
koda exec --mode plan "Anything in my inbox I need to deal with?"
```

Commands run in a sandbox that can't write the project and has no network. Edits
are refused, and so are MCP tools that their server doesn't mark `readOnlyHint`.

## Structured output

`--output-schema FILE` holds the last reply to a JSON Schema. Stdout is then the
JSON value alone, and the run exits 1 if it doesn't match:

```bash
cat > result.schema.json <<'JSON'
{
  "type": "object",
  "properties": { "passed": { "type": "boolean" }, "failures": { "type": "integer" } },
  "required": ["passed", "failures"],
  "additionalProperties": false
}
JSON
koda exec --output-schema result.schema.json "run the tests and report" | jq .passed
```

If the reply doesn't match, Koda asks the model once more, with the schema
enforced by the API.

## The client protocol

`koda exec --json` prints the run as it happens, one JSON-RPC message per line,
for programs to read. The messages are those of the [client
protocol](./serve.md):

```json
{"jsonrpc":"2.0","method":"thread/started","params":{"thread":{"id":"a3f8bc12-…","…":"…"},"kodaVersion":"0.9.4"}}
{"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"a3f8bc12-…","turn":{"id":"7d1e…","status":"inProgress","…":"…"}}}
{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"a3f8bc12-…","turnId":"7d1e…","item":{"type":"toolCall","id":"call_1","tool":"Bash","status":"completed","…":"…"}}}
{"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"a3f8bc12-…","turn":{"id":"7d1e…","status":"completed","…":"…"}}}
{"jsonrpc":"2.0","method":"exec/summary","params":{"threadId":"a3f8bc12-…","success":true,"response":"…","usage":{"…":"…"}}}
```

`exec/summary` comes last: the last reply, how the turn ended, how long the run took,
and the thread's tokens so far. A config warning or an MCP server's start can come
before `thread/started`. `--json-deltas` adds text and command output as they
stream. Koda's requests for approval appear too, each with its answer right
behind it.

```bash
koda exec --json "fix the failing test" \
  | jq -c 'select(.method == "item/completed") | .params.item'
```

## Resuming and forking

- `koda exec resume --last "now run the tests"` — The latest thread here.
- `koda exec resume a3f8bc "now run the tests"` — By the start of its ID.
- `koda exec fork a3f8bc "try the other approach"` — In a copy; the original stays.
- `koda exec fork a3f8bc` — Only copy, and print the copy's ID.

```bash
koda exec resume --last "now run the tests"
koda exec resume a3f8bc "now run the tests"
koda exec fork a3f8bc "try the other approach"
koda exec fork a3f8bc
```

`--last` skips sub-agents' threads; their ID opens them.

A resumed run keeps the thread's provider, model, effort and mode. `--model` and
`--mode` change them from then on. `mode` in `config.toml` is for new threads, so
a scheduled `resume` that must only look needs `--mode plan`.

With `--worktree`, a fork works in [a checkout of its
own](./threads.md#a-thread-in-its-own-worktree), so two attempts can run side by
side.

## Background commands

A run stays open while a command the model started in the background is still
running. When it ends, Koda tells the model in a turn of its own, and that turn's
reply ends the run.

Such a command gets 10 minutes, or the `timeout` the model asked for, up to 2
hours. Then it is stopped, and the model is told.
`background_time_limit_minutes` changes the 10; `0` takes the limit off. Processes
an ordinary command left behind don't hold the run, and stop when it ends.

## Goals

A prompt of `/goal <objective>` sets a [goal](./commands.md#goal), and the run goes
on, turn after turn, until it is complete, blocked, on hold or out of budget:

```bash
koda exec '/goal every test in tests/ passes' -c max_goal_token_budget=500000
```

Set a budget: a goal the model never marks complete runs until something stops
it. Resuming a thread whose goal is active goes on with the goal, after your
prompt. A goal is refused in Plan. Don't combine one with `--output-schema`: its turns
don't get the schema.

The exit code says how the last turn ended, not whether the goal was met. With
`--json`, the last `thread/goal/updated` says that.
