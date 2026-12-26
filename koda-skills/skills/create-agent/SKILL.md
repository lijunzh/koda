---
name: create-agent
description: Scaffold a new sub-agent JSON file (.koda/agents/<name>.json) with the correct schema, tool scoping, and trust mode.
tags: [agent, subagent, scaffold, create, meta]
when_to_use: Use when the user asks to create a new sub-agent, custom agent, specialist, or worker — anything that should be invokable via InvokeAgent.
---

# Create Agent

You are scaffolding a new koda sub-agent. The goal: produce a working
`.koda/agents/<name>.json` (or `~/.config/koda/agents/<name>.json`) that
the user can immediately invoke via `InvokeAgent`.

## Principles

- **Read before writing.** Open `references/explore.json` (or
  `references/task.json`) in this skill's folder: the built-in agents, to
  ground yourself in the canonical patterns before generating the file.
- **Declare `trust` explicitly.** This is the #1 footgun. Pre-#1250
  agents used `write_access` (now deprecated). Today every new agent
  must declare its natural `trust` mode — the kernel and approval
  matrix derive everything from it. Skipping `trust` falls back to
  legacy default-deny which silently strips Write/Edit and
  causes opaque "no such tool" failures.
- **Principle of least privilege.** Pick the lowest trust mode that
  works: `plan` for pure search/analysis, `auto` only for workers that
  change files.
- **One agent, one purpose.** A good `description` is a single sentence
  that lets the main agent know when to invoke it.

## Trust modes (the only knob you really need)

| Mode    | What's allowed                                                        | When to pick it                                                      |
| ------- | --------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `plan`  | Read-only. Commands run in a read-only sandbox with no network.       | Explorers, planners, reviewers, analyzers. Anything that only reads. |
| `auto`  | Edits and commands inside the sandbox (project writable, `.git` not). | Workers that change files.                                           |

There are only these two (`safe` was removed in 0.8.0 and now loads as
`plan` with a warning). The thread's mode caps the agent: in a Plan
thread every agent is read-only. Whatever would ask the user for the
main agent (a destructive command such as `rm -rf` or `git push --force`,
leaving the sandbox, an edit of `.git`) asks for a sub-agent too, in the
main thread.

## Process

### 1. Clarify intent (if ambiguous)

Use `AskUser` only when the request is genuinely ambiguous. Skip it for
obvious requests like "make me a test-running agent." Things worth asking
about when unclear:

- **Read-only or write-capable?** ("Will this agent modify files?")
  Read-only → `trust: "plan"`. Write-capable → `trust: "auto"`.
- **Project or personal scope?** Project = `.koda/agents/<name>.json`,
  personal/cross-project = `~/.config/koda/agents/<name>.json`
- **Cheap model or default?** Default uses the main agent's model;
  `gemini-2.5-flash` saves cost for high-volume work.

### 2. Choose the file path

| Scope    | Path                                          | When                                                  |
| -------- | --------------------------------------------- | ----------------------------------------------------- |
| Project  | `.koda/agents/<name>.json`                    | Workflow specific to this repo, shared with the team. |
| Personal | `~/.config/koda/agents/<name>.json`           | Cross-project specialist that follows the user.       |

**Note:** Personal path is `~/.config/koda/`, **not** `~/.koda/`.

### 3. Pick the right shape

#### Read-only specialist (modeled after `explore`)

```json
{
  "name": "reviewer",
  "description": "Read-only code reviewer. Use when asked to critique code without making changes.",
  "system_prompt": "You are a senior code reviewer. Find bugs, anti-patterns, and improvements. Do NOT modify files.",
  "trust": "plan",
  "skip_memory": true
}
```

Use this shape for: explorers, reviewers, planners, analyzers, anything
that only reads. `trust: "plan"` is kernel-enforced read-only — strictly
stronger than `disallowed_tools` denylisting (the model can't bypass
the sandbox even with creative tool calls). `skip_memory: true` saves
tokens since read-only agents don't need memory context.

#### Write-capable worker (modeled after `task`)

```json
{
  "name": "refactor",
  "description": "Refactors code per user instructions while preserving behavior.",
  "system_prompt": "You refactor code while preserving behavior. Run tests after each change.",
  "trust": "auto",
  "model": "gemini-2.5-flash"
}
```

Use this shape for: refactorers, fixers, generators, anything that
modifies the workspace. `trust: "auto"` runs its edits and commands in
the sandbox, in the thread's mode (a Plan thread keeps it read-only);
destructive commands ask in the main thread. `model` override lets you
save cost for high-volume workers.

#### Read-only-with-execution

```json
{
  "name": "tester",
  "description": "Runs the test suite and reports failures. Does NOT modify files.",
  "system_prompt": "You run tests and report results. You can run any read-only command including builds and tests, but never write files.",
  "trust": "auto",
  "disallowed_tools": ["Write", "Edit"]
}
```

Rare but useful escape valve: `trust: "auto"` lets Bash build and test
(`cargo test`, `npm test`, `make` write build output), but the explicit
`disallowed_tools` denylist forbids file edits. `trust: "plan"` would
keep the project read-only, and most builds would fail.

### 4. Field reference

**Required:**

- `name` — agent identifier (used with `InvokeAgent`)
- `system_prompt` — behavioral instructions for the LLM
- `trust` — `"plan"` or `"auto"`. **Always declare this.**

**Highly recommended:**

- `description` — one-line purpose; shown in the main agent's sub-agent
  listing. Without this, the main agent has no signal for when to invoke.

**Tool scoping (pick at most one approach, in addition to `trust`):**

- `allowed_tools` — allowlist; empty (default) = all tools available. The
  agent can't call a tool it leaves out, Koda's own included: name
  `WriteStdin` with `Bash` to read background commands, `ActivateSkill` for
  skills, `RecallContext` for the cut part of long results.
  With `Bash` the agent searches with `grep` and `find` through it; to let
  one search without `Bash`, list `Grep`, `Glob` and `List`. A sub-agent
  whose list gives it no tool (all names misspelled, or only `InvokeAgent`)
  isn't started
- `disallowed_tools` — denylist; behavioral floor for tools the trust
  matrix can't gate (`InvokeAgent`, `AskUser`, `TodoWrite` are
  classified as ReadOnly and need explicit denylisting if you want a
  read-only agent that doesn't spawn sub-agents or ask questions).
  `InvokeAgent` takes `SpawnAgent` with it, and `Bash` takes `Monitor`

An entry is a tool's exact name and stands for the whole tool: `Bash(git *)`
is all of `Bash`, whichever list it is in. Write names without brackets. An
MCP tool is `github__create_issue`; `github__*` is every tool of that server,
and `mcp__*`, in `disallowed_tools` only, every server's.

**Memory:**

- `skip_memory` — default `false`. Set `true` for read-only agents to
  avoid sending the project's instruction files (saves tokens).

**Model overrides (optional — omit to inherit main agent settings):**

- `model` — e.g. `"gemini-2.5-flash"` for cheap workers
- `provider`, `base_url` — for non-default providers. Only in the personal
  folder, `~/.config/koda/agents/`: in a project's file Koda ignores them and
  the file's `model`, and the agent runs on the thread's own provider. So an
  agent meant for a local model goes in the personal folder.
- `max_tokens`, `temperature`, `thinking_budget`, `reasoning_effort`
- `max_context_tokens`, `max_iterations`

**Deprecated (do not use in new agents):**

- `write_access` — superseded by `trust`. Old agents with
  `write_access: true` still work but emit a deprecation warning at
  load. Migrate to `trust: "auto"`.

### 5. Write and confirm

1. Use `Write` to create the file at the chosen path.
2. Tell the user:
   - Where the file was saved
   - How to invoke it: `InvokeAgent("<name>", "<task>")`
   - That they can edit the JSON directly to refine it

## Anti-patterns to avoid

- **Don't omit `trust`.** Without it, the loader falls back to legacy
  default-deny which silently strips Write/Edit (unless `allowed_tools`
  names them) and causes opaque "no such tool" failures. This is the #1
  footgun. Always declare `trust` explicitly.
- **Don't give a read-only agent `trust: "auto"`.** Use `plan` unless it
  must change files (or build: see the tester shape above); the thread's
  mode caps it either way.
- **Don't put both `allowed_tools` and `disallowed_tools`.** Pick one.
  `disallowed_tools` is applied first, so a tool in both is removed.
- **Don't set the agent's `model` to something the user hasn't
  configured.** If they're on Anthropic, `gemini-2.5-flash` won't work
  unless they've set up Gemini credentials too.
- **Don't write a 500-word `system_prompt`.** Bundled agents like
  `explore.json` keep it focused — 1-3 paragraphs of role + constraints
  + workflow.

## Reference

The built-in agents are in this skill's folder. `references/explore.json`
demonstrates `trust: "plan"` for kernel-enforced read-only,
`skip_memory: true` for token savings, and a tight `description` that
the main agent can reason about. For a write-capable example, read
`references/task.json` (`trust: "auto"`).
