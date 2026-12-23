# Skills

A skill is a set of instructions the model loads when it needs them, such as a review
checklist. `/skills` lists them.

**The model loads a skill** by itself when its description fits. **To load one yourself,** name
it with `$`, in `koda exec` too:

```text
review this diff with $my-checklist
```

## Built-in skills

| Skill | What it does |
|---|---|
| `code-review` | Reviews a change for the bugs it introduces. [`/review`](./commands.md#review) has a separate reviewer do it |
| `security-audit` | Looks through the project for vulnerabilities and exposed secrets |
| `simplify` | Reviews your changes for reuse, quality and efficiency, and fixes what it finds |
| `debug` | Finds out what is wrong with Koda itself: provider, model, keys, logs |
| `create-agent`, `create-skill` | Write a new agent or skill |
| `koda-docs` | Answers questions about Koda from this manual |

## Writing one

Put a `SKILL.md` in a folder of its own, in `.koda/skills/` for a project or
`~/.config/koda/skills/` for yourself. The folder may be a link to one kept elsewhere. Restart
Koda to pick it up. A project's skill wins over yours of the same name, and yours over a
built-in one.

```markdown
---
name: my-checklist
description: Our checklist for reviewing a pull request.
when_to_use: Use when the user asks to review a pull request or a diff.
allowed_tools: [Read, Grep, Glob]
---

When reviewing code, always check:
- No hardcoded secrets
- Tests cover the new logic
```

| Field | What it sets |
|---|---|
| `name` | Required: the skill's name |
| `description` | What it is for, in a line; the model chooses by it |
| `when_to_use` | When the model should load it |
| `tags` | Words the model can search for it by |
| `allowed_tools` | The only tools the model may use while the skill is active. Empty: all |
| `user_invocable` | `false`: only the model can load it |
| `argument_hint` | What to type after its name |

### What `allowed_tools` does

While the skill is active, any other tool is refused, except those for skills, sub-agents and
questions to you. That ends with the turn. It doesn't apply to a skill you load with `$`.

A skill that lists `Grep`, `Glob` or `List` but not `Bash` can still search: `Bash` is let
through, read-only and without network. List `Bash` for a skill that runs commands.
