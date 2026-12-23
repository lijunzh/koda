# Skills

Skills are reusable expertise modules — markdown files loaded into the
system prompt on demand.

```text
/skills                  ← list the skills you can pick
/skills security         ← filter by name or description
```

## Loading a skill yourself

As in Codex, name a skill with `$` and Koda loads it with your message:

```text
review this diff with $review-checklist
```

Typing `$` opens a list of skills to pick from, filtered as you type; `@`
lists skills too, before the files, as Codex's does. Picking one puts `$name` in the message.
`$name` typed anywhere in a message works the same way, in `koda exec` too
(quote the prompt with `'…'` so the shell leaves the `$` alone). The model
gets the skill's `SKILL.md` with your message, in a `<skill>` block that names
it and its file. A `$name` that names no skill stays text, and common shell
variables such as `$PATH` and `$HOME` are never read as skills. A model-only
skill (`user_invocable: false`) isn't loaded this way. `allowed_tools` applies
when the model activates a skill with `ActivateSkill`, not to one you load.

`/skills` leaves out model-only skills (`user_invocable: false`). A
`SKILL.md` that can't be loaded, such as one without a `name:` in its
frontmatter, is listed under the skills with the reason.

The model can also activate skills automatically via the `ActivateSkill`
tool when it determines a skill is relevant.

## Creating custom skills

Place a `SKILL.md` file inside a named directory under `.koda/skills/`
(project-local) or `~/.config/koda/skills/` (global). The directory name
becomes the skill name.

The directory can be a link to a folder kept elsewhere, such as a repository
of skills you share with other tools: Koda follows it, as Codex and Claude
Code do. A `SKILL.md` that is itself a link is skipped, as Codex skips one.

```text
.koda/
  skills/
    my-checklist/
      SKILL.md        ← skill content goes here
```

### SKILL.md format

Frontmatter is YAML between `---` fences; the body is the skill prompt:

```markdown
---
name: my-checklist
description: One-line summary shown in ListSkills output.
tags: [review, quality]
when_to_use: Use when the user asks to review a pull request or a diff.
allowed_tools: [Read, Grep, Glob]
user_invocable: true
argument_hint: <file_or_pr_url>
---

# My Review Checklist

When reviewing code, always check:
- [ ] No hardcoded secrets
- [ ] Error handling covers all paths
- [ ] Tests cover the new logic
```

| Field | Required | Description |
|---|---|---|
| `name` | ✔ | Skill identifier (used with `ActivateSkill`) |
| `description` | recommended | One-line summary shown in `ListSkills` |
| `tags` | optional | Tags the model's `ListSkills` searches: `[tag1, tag2]` |
| `when_to_use` | recommended | Guidance for the model on when to activate |
| `allowed_tools` | optional | The only tools the model may call while the skill is active (empty = all) |
| `user_invocable` | optional | `false` = model-only, hidden from `/skills` |
| `argument_hint` | optional | Usage hint (e.g. `<file_path>`) |

> **Note:** Both underscore (`allowed_tools`) and hyphenated (`allowed-tools`)
> field names are accepted for CC compatibility.

### How `allowed_tools` enforcement works

When a skill with `allowed_tools` is activated:

1. **The model is told the scope** — the skill's text ends with the tools it
   may use.
2. **Other tool calls are refused** — a call to a tool that isn't listed (and
   isn't a meta-tool like `ActivateSkill`, `ListSkills`, `ListAgents`,
   `InvokeAgent` or `AskUser`) returns an error naming the tools the skill
   allows, and doesn't run.
3. **A skill that lists `Grep`, `Glob` or `List` and not `Bash` can still
   search.** Koda's search [goes through `Bash`](./tools.md#searching-through-the-shell)
   unless `shell_search = false`, so `Bash` is let through while the skill is
   active, in Plan's read-only sandbox: its commands can't change the project,
   only write temporary files, and have no network. A destructive command,
   one asking to leave the sandbox and a `kill` of a background process Koda
   started are refused, and so is any command on a machine with no sandbox.
   List `Bash` for a skill that runs commands.
4. **Scope clears automatically** when the turn ends, or when a different
   skill without `allowed_tools` is activated.

The tools offered to the model stay the same while a skill is active. Until
December 2026 Koda sent only the listed tools; the tool list leads every request, so
that made the provider read the whole conversation again when the scope
started and when it ended. Neither Codex nor Claude Code changes its tool
list for a skill: Codex's skills name no tools, and Claude Code's
`allowed-tools` pre-approves the tools it names without restricting the
rest. A scope that refuses calls is Koda's own.

Scope transitions are logged as info events (`🔒 scope activated` /
`🔓 scope cleared`).

## Skill lookup order

1. `.koda/skills/` (project-local, highest priority)
2. `~/.config/koda/skills/` (global)
3. Built-in skills bundled with the binary

## Built-in skills

| Skill | What it does |
|---|---|
| `code-review` | Reviews a change (uncommitted, a branch, a commit or a pull request) for bugs it introduces, ranked P0 to P3, as Codex's `review-agent` does. `/review` runs a review as a separate reviewer instead |
| `security-audit` | Looks through the whole project for vulnerabilities and exposed secrets |
| `simplify` | Reviews your changes for reuse, quality and efficiency, then fixes what it finds, as Claude Code's `/simplify` does |
| `debug` | Diagnoses Koda itself: provider, model, keys, logs |
| `create-agent`, `create-skill` | Write a new sub-agent or skill |
| `koda-docs` | Answers questions about Koda from this manual |

As Codex writes its own to `$CODEX_HOME/skills/.system`, Koda writes the
built-in skills' files to `~/.config/koda/skills/.system/` when it starts,
again only when a new version changes them, so each skill has a path and the
files beside it (such as `create-agent`'s example agents) can be read.
Editing a `SKILL.md` there doesn't change the skill: Koda sends its own copy.

Project-local skills shadow global ones with the same name. Skills are found
when Koda starts; restart it to pick up a new one. Clients list them with
`skills/list`, as Codex's do.
