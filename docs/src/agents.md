# Custom agents

Place JSON files in `.koda/agents/` (project-local) or
`~/.config/koda/agents/` (global; `$XDG_CONFIG_HOME/koda/agents/` when that's
set). A project's agent overrides a global one of the same name, which
overrides a built-in one. A name is letters, digits, `-` and `_`; the file
is `<name>.json`. Koda no longer reads `agents/` at the project root.

A project's agent file can't choose the provider: Koda ignores its
`provider` and `base_url`, and its `model` along with them, and runs the
agent on the session's provider, with a warning in the log. They decide
where your API key is sent, and a repository you cloned shouldn't decide
that; Codex's project config can't set its provider either. An agent that
needs its own provider goes in your own folder.

```json
{
  "name": "testgen",
  "system_prompt": "You are a test generation specialist. When asked to write tests, always use the project's existing test patterns.",
  "model": "gemini-2.5-flash",
  "trust": "auto",
  "allowed_tools": ["Read", "Write", "Edit", "Bash"]
}
```

## Agent fields

| Field | Required | Description |
|-------|----------|-------------|
| `name` | ✓ | Identifier used with `--agent <name>` and `InvokeAgent` |
| `system_prompt` | ✓ | The agent's persona and instructions |
| `trust` | | `"auto"` (write-capable: edits and commands run in the sandbox) or `"plan"` (read-only). An agent that names none runs in Auto, without `Write` and `Edit` unless its `allowed_tools` names them or it has the legacy `write_access: true` (see [Migration](#migration-from-write_access)). The session's mode caps it: in a Plan session every agent is read-only. Any other value, `"safe"` included (removed in 0.8.0), loads as `"plan"` with a warning in the log. See [Trust modes](./approval.md). |
| `isolation` | | `"worktree"` to work in a git worktree of its own and leave the work on a branch. It needs a git repository: without one, the agent doesn't start. By default it writes in the project, as the main agent does. See [Where sub-agents write](sandbox.md#where-sub-agents-write). |
| `model` | | Model alias or ID (defaults to current saved model) |
| `provider`, `base_url` | | The agent's own provider and its address, from your own agents folder only; a project's agent file can't set them (see above). Without them the agent uses the session's. |
| `allowed_tools` | | Subset of tools the agent can call (defaults to all, the session's MCP tools included). An agent with `Bash` searches with `grep` and `find` through it; to let one search without `Bash`, name `Grep`, `Glob` or `List`, which it then has, as in Claude Code ([Searching through the shell](./tools.md#searching-through-the-shell)). |
| `disallowed_tools` | | Tools the agent doesn't get, even if `allowed_tools` names them |
| `max_iterations` | | Step limit: the agent stops there, and as a sub-agent its answer comes back marked partial (default: the main agent's, 200). See [Sub-agent budget](#sub-agent-budget). |
| `skip_memory` | | Skip injecting project/global memory into the prompt (saves tokens for read-only agents) |
| ~~`write_access`~~ | | **Deprecated** — use `trust` instead. Pre-existing JSONs still work; a warning is logged at load. See [Migration from `write_access`](#migration-from-write_access). |

`allowed_tools` and `disallowed_tools` decide which tools the agent's model
is offered, and they hold if it calls another one anyway: the call is refused
with a result that says the tool isn't available, as in Claude Code. If an
agent sets both, `disallowed_tools` is applied first, also as in Claude Code: a
tool in both is removed. An agent with no `trust` that names `Write` or `Edit`
in `allowed_tools` has it, unless its own `disallowed_tools` names it too.

An allowlist leaves out Koda's own tools too, unless you name them, and the
agent can't use what it isn't offered. Without:

- **`Bash`,** it can't search either, unless `allowed_tools` names `Grep`,
  `Glob` or `List`.
- **`ActivateSkill`,** the model can't activate [skills](./skills.md), and its
  prompt doesn't list them. One you name with `$` still loads. `ListSkills`
  searches for one that isn't listed.
- **`InvokeAgent`,** it can't start sub-agents (no sub-agent can).
- **`WrapUp`,** there is no next-step box.
- **`WriteStdin`,** it can't read what a background command prints or type into
  it. In the main session it is still told how the command ended, with its last
  lines.
- **`RecallContext`,** it can't look up the part of a long result that was cut.
- **`UpdateGoal`,** it can't mark a [goal](./commands.md#goal) done, so a check
  after each turn decides, as with `goal_judge = "evaluator"`.

## Three example shapes

The `trust` field is the primary mechanism. Most custom agents fall
into one of three shapes:

### Read-only investigator (Plan trust)

For agents that should only investigate, never modify state:

```json
{
  "name": "auditor",
  "system_prompt": "You audit code for security issues. Read, grep, and report — never modify files.",
  "trust": "plan",
  "skip_memory": true
}
```

`trust: "plan"` makes the kernel sandbox enforce read-only at the
syscall level — strictly stronger than denying `Write`/`Edit` in
`disallowed_tools`, which leaves `Bash` able to write. (`disallowed_tools`
is still the way to keep an agent from tools the mode doesn't gate, like
`WebSearch`.)

### Write-capable worker (Auto trust)

The default shape for agents that need to make changes:

```json
{
  "name": "testgen",
  "system_prompt": "You write tests. Match the project's existing patterns.",
  "trust": "auto",
  "allowed_tools": ["Read", "Write", "Edit", "Bash"]
}
```

Its calls go through the session's rules: its edits and commands run in the
sandbox, and what would ask the main agent (a destructive command, leaving the
sandbox) asks in the main session, naming the agent; see
[Sub-agents ask in the main session](./approval.md#sub-agents-ask-in-the-main-session).

### Read-only with execution escape valve (Auto trust + denied writes)

For agents that need to run tests / inspect runtime state but should
never modify code:

```json
{
  "name": "tester",
  "system_prompt": "You verify behavior by running tests. Never edit source.",
  "trust": "auto",
  "disallowed_tools": ["Write", "Edit"]
}
```

This is **strictly different** from `trust: "plan"`: the agent can't
call `Write` or `Edit`, but its `Bash` commands run in Auto's sandbox, which
can write the project, so `cargo test` and `pytest` can write their build
output. Plan runs `Bash` too, but with the project read-only.

## Migration from `write_access`

The legacy `write_access: bool` field is deprecated. The mapping:

| Old shape                                      | New shape                                         |
|-----------------------------------------------|---------------------------------------------------|
| `{ "write_access": true }`                     | `{ "trust": "auto" }`                              |
| `{ "write_access": false }`                    | `{ "trust": "plan" }`                              |
| `{ "write_access": false, "disallowed_tools": [...] }` | `{ "trust": "plan", "disallowed_tools": [...] }`   |

Pre-existing JSONs without `trust` still work via a back-compat
default-deny: `write_access: false` (or absent) injects
`Write`/`Edit` into `disallowed_tools` at load, except one that
`allowed_tools` names. Adding `trust`
explicitly **skips** the legacy default-deny so an explicit
`trust: "auto"` declaration works cleanly without surprise denials.

A deprecation warning is logged at load when both `trust` and
`write_access: true` appear in the same JSON.

## Sub-agent budget

A sub-agent, waited for or in the background, runs the same loop as the
main agent, as a Codex sub-agent runs its main turn loop, and stops at the
same limit: 200
steps unless its agent file sets `max_iterations`, as Claude Code's
`maxTurns` does:

```json
{
  "name": "quick-look",
  "trust": "plan",
  "max_iterations": 10,
  "...": "..."
}
```

At the limit it stops; nobody is asked to extend it. Its answer so far
comes back to the main agent marked partial:

```text
[partial: sub-agent 'quick-look' stopped at its limit of 10 steps before it finished]
```

Neither Claude Code nor Codex gives sub-agents a smaller default, so Koda
doesn't either (it used 30 steps, with one extra "grace" step, until 0.8.8).

## Using agents

```text
koda --agent testgen     ← run the session as a named agent
/agents                  ← list the available agents
```

The main model dispatches to sub-agents via the `InvokeAgent` tool. Each
sub-agent gets its own tools and session, and starts from the session's
settings, as a Codex sub-agent starts from its parent's: the model and the
window and output cap its server reported, the reasoning effort, and the
config file's settings (the auto-compact limit, developer instructions, the
notes vault, retries and the rest). Its agent file then sets its persona and
whatever model settings it names (`model`, `max_tokens`, `temperature`,
`thinking_budget`, `reasoning_effort`, `max_context_tokens`); an agent on
another model asks that model's server for its window. Its tools include the
session's MCP servers' tools, with each server's instructions in its system
prompt, as Codex's and Claude Code's sub-agents have them; `allowed_tools`
and `disallowed_tools` apply to them too. On a Claude model that searches for
tools, it finds them on demand, as the main session does. Write-capable sub-agents
write in the project unless they ask for a worktree: see [Where sub-agents write](./sandbox.md#where-sub-agents-write).

## Built-in agents

| Agent     | Trust  | Purpose                                                                                                                |
|-----------|--------|------------------------------------------------------------------------------------------------------------------------|
| `default` | auto   | General-purpose coding assistant — the master agent shape                                                              |
| `task`    | auto   | Generic write-capable sub-agent for `InvokeAgent` dispatch                                                             |
| `explore` | plan   | Read-only investigation sub-agent — code review, dependency tracing, audit trails                                      |
