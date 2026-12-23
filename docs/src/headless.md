# Headless mode

`koda exec` runs one prompt, prints the answer and exits. The reply goes to
stdout; tool calls and notices go to stderr.

```bash
koda exec "what does this codebase do?"
git diff HEAD~1 | koda exec "review this"         # piped input
koda exec - < my_question.txt                     # the prompt from stdin
koda exec "review @src/auth.rs"                   # with a file attached
koda exec --model claude-haiku "explain this"     # another model
koda exec "list exported functions" > out.txt     # only the reply
koda exec -o last.txt "summarize the diff"        # and the last reply to a file
```

It exits 0 when the turn completes, and when Ctrl+C stops it cleanly. A failure
exits 1, with the reason on stderr.

A new run starts from the settings in `config.toml`; flags change them for that
run alone.

## What runs without asking

Nobody is there to approve anything, so Koda decides by a fixed rule, in Auto
unless `--mode plan`:

- **Runs:** reads, edits in the project, and every command inside the
  [sandbox](./sandbox.md).
- **Refuses:** whatever would [ask you](./approval.md#what-asks-in-auto): a
  destructive command, leaving the sandbox (`git commit`, for one), a page off
  the documentation list, a host you haven't [allowed in your
  config](./sandbox.md#allowing-or-denying-hosts-in-your-config), an MCP tool
  that may change something. The model is told that no one is there to approve
  it.
- **With no sandbox on the machine,** refuses every command and edit.
- **A question from the model** gets an empty answer.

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
{"jsonrpc":"2.0","method":"session/started","params":{"session":{"id":"a3f8bc12-…","…":"…"},"kodaVersion":"0.9.4"}}
{"jsonrpc":"2.0","method":"turn/started","params":{"sessionId":"a3f8bc12-…","turn":{"id":"7d1e…","status":"inProgress","…":"…"}}}
{"jsonrpc":"2.0","method":"item/completed","params":{"sessionId":"a3f8bc12-…","turnId":"7d1e…","item":{"type":"toolCall","id":"call_1","tool":"Bash","status":"completed","…":"…"}}}
{"jsonrpc":"2.0","method":"turn/completed","params":{"sessionId":"a3f8bc12-…","turn":{"id":"7d1e…","status":"completed","…":"…"}}}
{"jsonrpc":"2.0","method":"exec/summary","params":{"sessionId":"a3f8bc12-…","success":true,"response":"…","usage":{"…":"…"}}}
```

`session/started` comes first and `exec/summary` last: the reply, how the turn
ended, its time and tokens. `--json-deltas` adds text and command output as they
stream. Koda's requests for approval appear too, each with its answer right
behind it.

```bash
koda exec --json "fix the failing test" \
  | jq -c 'select(.method == "item/completed") | .params.item'
```

## Resuming and forking

```bash
koda exec resume --last "now run the tests"       # the latest session here
koda exec resume a3f8bc "now run the tests"       # by the start of its ID
koda exec fork a3f8bc "try the other approach"    # in a copy; the original stays
koda exec fork a3f8bc                             # only copy, and print the copy's ID
```

A resumed run keeps the session's provider, model, effort and mode. `--model` and
`--mode` change them from then on. `mode` in `config.toml` is for new sessions, so
a scheduled `resume` that must only look needs `--mode plan`.

With `--worktree`, a fork works in [a checkout of its
own](./sessions.md#a-session-in-its-own-worktree), so two attempts can run side by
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
it. Resuming a session whose goal is active goes on with the goal, after your
prompt. A goal is refused in Plan, and a run with `--output-schema` doesn't follow
one.
