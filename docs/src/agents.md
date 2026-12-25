# Custom agents

An agent is a persona with its own instructions, tools and settings. When you, a skill or
the project's instructions ask for it, the model hands work to one as a **sub-agent,**
which has its own context and returns only its answer. You can also run a whole session as
one, with `koda --agent <name>`. `/agents` lists them.

| Built-in agent | What it is for |
|-----------|------------------------------------------------------------|
| `default` | The main agent |
| `task` | A sub-agent that can change files |
| `explore` | A sub-agent that only reads |

## Writing one

Put a JSON file in `.koda/agents/` for a project, or `~/.config/koda/agents/` for
yourself. The file is `<name>.json`; a name is letters, digits, `-` and `_`. A
project's agent wins over yours of the same name, and yours over a built-in one.

```json
{
  "name": "testgen",
  "description": "Writes tests in the project's own style",
  "system_prompt": "You write tests. Match the project's existing patterns.",
  "trust": "auto",
  "allowed_tools": ["Read", "Write", "Edit", "Bash"]
}
```

## Agent fields

| Field | What it sets |
|-------|-------------|
| `name`, `system_prompt` | Required: the agent's name and its instructions |
| `description` | What it is for, in a line; the model picks an agent by it |
| `trust` | What it may do **as a sub-agent**: `"auto"`, or `"plan"` to only read. Without it the agent runs in Auto, and has `Write` or `Edit` only if `allowed_tools` names them. Any other value counts as `"plan"` |
| `allowed_tools` | The only tools it has, MCP tools included, [by name](#naming-tools). Empty: all of them |
| `disallowed_tools` | Tools it doesn't have, even if `allowed_tools` names them |
| `isolation` | `"worktree"`: work in a git worktree of its own and leave the result on a branch |
| `max_iterations` | How many steps it may take (200). At the limit its answer comes back marked partial |
| `skip_memory` | `true`: leave out the project's and your [instructions](./memory.md) |
| `model`, `reasoning_effort`, `max_tokens`, `temperature`, `thinking_budget`, `max_context_tokens` | Model settings. Unset, it uses the session's |
| `provider`, `base_url` | Its own provider, by its name in the [`--provider` column](./providers.md). With a name Koda doesn't know the agent doesn't start. For another OpenAI-compatible server, give `base_url`, `model` and the provider it is like, such as `llama-cpp`. Without one, Koda [goes by the address](./providers.md#any-openai-compatible-server). Only in your own agents folder: in a project's file these are ignored, and `model` with them, since they decide where your API key goes. Examples: [Mixing local and remote models](./mixing-models.md) |

**`koda --agent` runs where the file says.** An agent with a `provider` or `base_url` uses
them, and its `model`, whatever your `config.toml` has as its choice. `--provider`,
`--base-url` and `--model` win over the file.

**`trust` doesn't set the mode of `koda --agent`.** A session you run as an agent has the
session's mode, Auto unless you say otherwise. For a read-only one, add `--mode plan`.
But an agent whose file has no `trust` lacks `Write` and `Edit` there too, unless
`allowed_tools` names them.

### Choosing tools

- **To let an agent only read,** use `"trust": "plan"`. Leaving out `Write` and `Edit`
  isn't enough: `Bash` can still write the project. That combination is right for an
  agent that runs tests but shouldn't edit code.
- **To let it search,** give it `Bash`, or `Grep`, `Glob` and `List`.
- **`allowed_tools` leaves out Koda's own tools too,** and the agent can't use what it
  isn't offered. Name the ones it needs:

| Without | The agent can't |
|---------|-----------------|
| `ActivateSkill` | Load [skills](./skills.md) by itself. One you name with `$` still loads |
| `ListSkills` | Search for a skill its prompt doesn't list |
| `InvokeAgent` | Start sub-agents. No sub-agent can, with or without it |
| `WriteStdin` | Read what a background command prints, or type into it |
| `RecallContext` | Look up the part of a long result that was cut |
| `UpdateGoal` | Mark a [goal](./commands.md#goal) done. A check after each turn decides instead |
| `WrapUp` | Leave the next-step box |

### Naming tools

An entry in either list is a tool's exact name, and it stands for the whole tool:

- **Capitals count:** `Bash`, not `bash`. When an entry in `disallowed_tools` names no
  tool, it denies nothing, and Koda warns you as the agent starts, with the right name
  if it can tell. An MCP tool's name isn't checked: its server may not be connected.
- **What is in brackets doesn't narrow it.** `Bash(git push *)` is all of `Bash`,
  whether you allow it or deny it. Only `InvokeAgent(explore)` in `allowed_tools` gives
  nothing: Koda can't limit which agents a session starts.
- **Denying `Bash` takes `Monitor` too,** which also runs commands. The agent then can't
  search either, unless `allowed_tools` names `Grep`, `Glob` or `List`, or
  `shell_search` is off. Denying `InvokeAgent` takes `SpawnAgent`, the same tool by
  another name, and the reverse.
- **An MCP server's tools go by the server's name.** `github__create_issue` is one tool
  and `github__*` all of them. `mcp__*` is every server's, in `disallowed_tools` only.
  Claude Code's names, such as `mcp__github`, work too. The three tools that read MCP
  resources belong to no server: `ListMcpResources`, `ListMcpResourceTemplates` and
  `ReadMcpResource`.

An agent with none of a server's tools isn't given the server's instructions either.

**A sub-agent whose `allowed_tools` names no tool it can have doesn't start,** and the
main agent is told which entries are wrong. If its own `disallowed_tools` takes away all
it allows, it runs without tools. So does a session you run as such an agent.

## What a sub-agent may do

- **The same rules hold as for the main agent.** What would [ask
  you](./approval.md#what-asks-in-auto) asks in your session, naming the agent. `Esc`
  there refuses that one call, and the agent goes on. A yes for the session covers
  the main agent too, and the reverse.
- **It never has more than its session.** In a Plan session every sub-agent only
  reads, whatever its file says. If you switch to Plan while one runs in the
  background, its next call is held to Plan; switching back restores its own mode.
- **It can't** start sub-agents of its own, ask you questions, watch a command with
  `Monitor`, or use the tools for goals and other sessions.
- **It works in the project,** beside the main agent, unless it has a worktree. A
  worktree is a fresh checkout of `HEAD`, without your uncommitted changes. When the
  agent is done, Koda commits what it left, removes the worktree and tells you the
  branch.

Sub-agents can run [in the background](./tools.md#background-agents), up to 6 at once.
