# Troubleshooting

Below, `<config>` is `~/.config/koda`, or `$XDG_CONFIG_HOME/koda` when that
variable is set.

## The log

Koda files every line it logs under the thread it belongs to, in
`<config>/db/logs_1.db`. `koda-logs`, installed beside `koda`, reads it, oldest
line first:

| Command | What it does |
|---|---|
| `koda-logs --level warn --since 2h` | Warnings and errors of the last two hours |
| `koda-logs --thread THREAD_ID` | One thread's lines |
| `koda-logs --thread THREAD_ID --threadless` | The same, with startup and the TUI's lines |
| `koda-logs --search "model call" --follow` | Lines with this text, and new ones as they come |

Replace `THREAD_ID` with the actual thread ID.

`--since` accepts a Unix timestamp in seconds or a duration such as `45s`,
`30m`, `2h` or `3d`. For minutes, use `m`. An unsupported unit such as `µ`
returns an error.

It prints the newest 200 matching lines; `--backfill N` changes that. `--thread`
needs the whole ID: `/status` shows it, and `koda exec --json` prints it. Koda
keeps a thread's newest 1,000 lines (10 MiB at most), for ten days, and 64 MiB in
all.

**For a complete record, also write a file:** set `log_dir` in `config.toml`,
or for one run:

```sh
RUST_LOG=koda_core=debug koda -c log_dir=logs
```

The file is `<config>/logs/koda.log`.

`RUST_LOG` sets the file's level, `info` for all of Koda without it. Setting it
replaces that, so name each part you want, separated by commas.
`koda_core=debug` has the system prompt, the tool definitions and what a
compaction sent and got back; `koda_providers=trace` has every request body,
exactly as sent.

API keys are kept out of the log at every level. Your conversation isn't: the
database has parts of it, such as what a compaction summarized, and a file at
`trace` has all of it, with whatever you pasted.

## What a run did

Five lines tell the story of a turn. They hold numbers, not your text. With your
thread ID for `THREAD_ID`:

```sh
koda-logs --thread THREAD_ID --backfill 1000 \
  | grep -E ' (context assembled|model call|compaction|history edited|turn end)'
```

| Line | What it tells you |
|---|---|
| `context assembled` | How full the context window was before a call: `estimated_tokens`, `percent` |
| `model call` | What one call cost and why it stopped: tokens, `elapsed_ms`, `stop_reason`. `model call failed` is a call that returned an error |
| `compaction` | Older messages were replaced. `branch` says with what: `summary` is the normal case, `dropped`, `empty`, `cut_off` and `too_short` mean no summary could be had |
| `history edited` | Stored messages were left out of the request; a warning when text was lost |
| `turn end` | How the turn ended, in `outcome` |

`outcome` is `complete` when the model gave its answer. Otherwise:

| `outcome` | The turn stopped because |
|---|---|
| `iteration_cap` | it reached the step limit and wasn't extended |
| `loop_guard` | the model kept repeating itself |
| `max_tokens` | three replies in a row were cut off at the output limit |
| `token_budget` | it spent its [`turn_token_budget`](./configuration.md#limiting-what-a-turn-spends) |
| `declined` | Claude's safety checks declined the request ([below](#s-safety-checks-declined-this-request)) |
| `cancelled`, `abandoned` | you or a signal stopped it; `abandoned` was still busy five seconds later |
| `aborted`, `error` | a server error, a dropped connection or another failure |
| `stopped` | it ended with no answer and none of the above |

## The model doesn't answer

| The error | What to do |
|---|---|
| Connection refused, at `localhost:1234` | LM Studio isn't running. Koda also looks for it when no provider is set: pick one with `/provider` |
| Connection refused, elsewhere | Start the local server, or [give its address](./providers.md#any-openai-compatible-server) |
| 401 | The key is wrong. Save it again with `/key`, and look for an old one in the [environment](./environment.md#api-keys), which wins |

## Koda crashed

A crash is logged before Koda exits, with the message, the place and the
version:

```sh
koda-logs --target koda_cli::panic --since 1d
```

For a backtrace, make it happen again with `RUST_BACKTRACE=1 koda --no-daemon`,
which runs everything in one process.

Koda restores the terminal when it crashes. If yours is still garbled, that is
a bug worth reporting; this puts it right:

```sh
stty sane && tput cnorm && printf '\033[?1002l\033[?1006l\033[?1004l\033[?2004l\033[?1049l'
```

## "…'s safety checks declined this request"

The Claude API checks requests to some models. When it declines one, the turn
ends with the policy area (`cyber`, for example) and the API's explanation.
Ordinary work is caught at times too. Koda doesn't send the request again or
switch models by itself.

The request stays in the conversation, so the next one may be declined as well:

- `/rewind` to before it, and rephrase;
- `/model` or `/provider`, to go on with another model;
- start a new thread. With `koda exec`, do this instead of resuming.

A compaction or a goal's check can be declined too, and Koda says so. Some areas
are billed even when nothing comes back; see Anthropic's [Refusals and
fallback](https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback).

## Report a bug

Open a [bug
report](https://github.com/lijunzh/koda/issues/new?template=bug_report.md) with
what you did, what you expected and:

- **From the TUI:** the `.zip` that [`/feedback`](./commands.md#feedback) saves.
  Say yes to including logs, if you can.
- **From `koda exec`:** the last line of `koda exec --json` (`exec/summary`), and
  the thread's log: `koda-logs --thread <id> --threadless --backfill 1000`.
- **For a crash:** the crash line, with a backtrace if it happens again.

Both the report and the log can hold your prompts and the files Koda read, so
look through them first. **Never attach `koda.db`:** it holds every thread, and
the API keys you saved with `/key`, in plain text.
