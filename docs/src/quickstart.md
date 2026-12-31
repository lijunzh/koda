# Quickstart

A first thread, start to finish. It assumes Koda is [installed](./installation.md). Any
project works; a git repository makes reviewing the change easier.

## 1. Open Koda in your project

```bash
cd ~/src/my-project
koda
```

The first time, choose a provider and paste its API key. Koda keeps the key on your machine and
won't ask again.

## 2. Give Koda the project's instructions

```text
/init
```

The model reads the project and writes an `AGENTS.md`: what the project is, how to build and
test it, and its conventions. Koda sends that file with every request from then on. Read it,
cut what isn't true or isn't needed, and commit it; short is better
([Memory](./memory.md#keep-it-short)).

## 3. Ask a question

```text
> how does a request get from the HTTP handler to the database?
```

You see each step as the model takes it, then the answer. Mention a file with `@` to hand it
over directly: `@src/db.rs why is this query slow?`

## 4. Plan a change

For anything bigger than a small fix, plan first:

```text
/plan add a --dry-run flag to the import command
```

In Plan the model only looks. It asks what it can't find out, and proposes a plan. Say yes,
and Koda switches to Auto and starts on it; say no, and tell it what to change.

## 5. Let it make the change

In **Auto**, edits and commands run without asking, inside the [sandbox](./sandbox.md). A
destructive command such as `rm -rf`, and one that has to leave the sandbox, such as `git
commit`, go to [a second model](./approval.md#the-second-model) when you use Claude, and to
you otherwise ([what asks](./approval.md#what-asks-in-auto)). When Koda asks, `y` runs it,
`n` doesn't, and `f` tells the model why not ([all the keys](./approval.md#answering)).

The model usually builds and tests what it changed; if it doesn't, ask it to.

## 6. Review it

`/diff` lists the changes, `/review` has a separate reviewer look for bugs in them, and
`/diff commit` has the model write a commit message. Koda changes files in place, so you can
also read the diff in your own tools.

## 7. Come back later

Quit with `/exit`, or `Ctrl+C` twice. The [thread](./threads.md) is saved:

| Command | What it does |
|---|---|
| `koda resume --last` | Opens the latest thread in this project |
| `koda resume` | Lets you pick one from the list |

`/new` starts a fresh conversation without leaving Koda.

## 8. Run it without the TUI

For scripts and CI, `koda exec` runs one prompt and exits ([Headless mode](./headless.md)):

```bash
koda exec "update the changelog for the --dry-run flag"
koda exec --mode plan "review the uncommitted changes"
```

Next: [How Koda works](./how-koda-works.md), the [commands](./commands.md) and the
[keys](./tui.md#keys).
