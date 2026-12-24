---
name: debug
description: Diagnose Koda itself: the provider and model it uses, API errors, tools not working, unexpected behaviour.
tags: [debug, diagnostics, troubleshooting, config]
when_to_use: Use when Koda is misbehaving: the wrong provider or model, API errors, tools not working, unexpected behaviour. Not for debugging the user's own code.
argument_hint: [issue description, e.g. "API calls are failing with 401"]
user_invocable: true
---

# Debug: Diagnose Koda Issues

Help the user diagnose a problem with Koda. The issue is in their message;
if they didn't describe one, look for anything wrong in the steps below.
Work through them, run each check, and report what you found. A check that
passes is still worth reporting.

Diagnose only: don't change a file or a setting until the user has agreed to
the fix.

Below, `<config>` is `$XDG_CONFIG_HOME/koda`, which is `~/.config/koda` unless
that variable is set.

Two limits apply to every command you run here, by design:

- **Commands never see API keys.** Koda keeps them out of the environment of
  the commands it runs, so don't test a key with `env` or `curl`: it will
  look missing even when it works.
- **The sandbox blocks `<config>/db`**, where Koda keeps its log and keys. A
  command that reads it, such as `koda-logs`, has to run outside the sandbox,
  which asks the user first. If they'd rather not, give them the command to
  run in their own shell and ask for the output.

## Step 1: The log

Koda logs every line to `<config>/db/logs_1.db`, filed by session.
`koda-logs` reads it:

```bash
# Warnings and errors from the last two hours
koda-logs --level warn --since 2h

# The newest lines, every session
koda-logs --backfill 50
```

If `config.toml` sets `log_dir`, the same lines are also in
`<log_dir>/koda.log` (a relative `log_dir` is under `<config>`), which you
can `Read` without leaving the sandbox.

## Step 2: Provider, model and settings

Ask the user for `/status`'s output: the session's model, provider and
endpoint, mode, sandbox and the instruction files loaded. Then read the
config:

```bash
cat <config>/config.toml 2>/dev/null || echo "(no config.toml: using defaults)"
```

Check:

- `model_provider` and `model`: what the user expects?
- `[model_providers.<id>] base_url`: right for a local server (LM Studio,
  llama.cpp, Ollama, vLLM)?
- A setting that looks mistyped or misplaced.

## Step 3: API keys

A key comes from the shell environment (`ANTHROPIC_API_KEY`,
`OPENAI_API_KEY` and so on), or from `/key`, which saves it in Koda's
database; a variable set in the shell wins over a saved key. You can't see
either. If an error points at the key (401, 403), tell the user to check it
with `/key`, or in their own shell outside Koda, for example:

```bash
curl -s -o /dev/null -w "%{http_code}\n" \
  -H "x-api-key: $ANTHROPIC_API_KEY" -H "anthropic-version: 2023-06-01" \
  https://api.anthropic.com/v1/models
```

- 401: wrong or missing key
- 403: the key has no access to that model
- 000 or connection refused: network, a wrong `base_url`, or a VPN

## Step 4: Agents, skills and instructions

```bash
ls <config>/agents/ 2>/dev/null || echo "(no user agents)"
ls <config>/skills/ 2>/dev/null || echo "(no user skills)"
ls .koda/agents/ .koda/skills/ 2>/dev/null
wc -l <config>/AGENTS.md AGENTS.md AGENTS.override.md CLAUDE.md 2>/dev/null
```

Read any agent or skill that bears on the issue. A request carries at most
32,768 characters of instructions; a very large `AGENTS.md` is cut.

## Step 5: Summarise

1. **Root cause** (if found): be specific.
2. **Fix**: the exact command or change.
3. **If unresolved**, what to collect next:
   - a log file at debug level, from the user's shell:
     `RUST_LOG=koda_core=debug koda -c log_dir=logs`, then
     `<config>/logs/koda.log`;
   - `/feedback`, which writes a report to `<config>/feedback/`.

The manual's [Troubleshooting](https://lijunzh.github.io/koda/troubleshooting.html)
page says what the main log lines mean and what to put in a bug report.
