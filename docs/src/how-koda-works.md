# How Koda works

Koda is a loop around a model. The model decides what to do; Koda gives it tools, asks you
when an action needs your approval, keeps each command inside a sandbox, and keeps track of
the conversation. Each part has its own chapter.

## The loop

When you send a message, Koda:

1. **Builds the request:** its system prompt, your project's instructions, the conversation
   so far, and the tools the model may call.
2. **Shows the model's reply** as it arrives.
3. **Runs the tools the model asks for.** Your [mode](./approval.md) decides whether a call
   runs, asks you or is refused. Commands and reads that don't ask run at the same time. An
   edit waits for the calls before it, and those after it wait for the edit. The same goes
   for a call to an [MCP tool](./mcp.md) that isn't marked read-only.
4. **Sends the results back** and asks the model again.

This repeats until the model replies without calling a tool, which ends the turn. `Esc` stops
a turn at any point.

## Tools

With its [tools](./tools.md) the model reads, searches and changes files, runs commands,
reads the web, hands work to [sub-agents](./agents.md) and loads [skills](./skills.md).
[MCP servers](./mcp.md) add their own.

## Approval and the sandbox

Every command runs in a [sandbox](./sandbox.md) that the operating system enforces: it can
write only the project and temporary folders, and reaches the network only where you allow
it. Two modes say what happens before that:

- **Auto,** the default, runs edits and commands without asking, except a destructive command
  or one that has to leave the sandbox.
- **Plan** only looks, and proposes a plan for you to approve.

## Context

A model sees a fixed amount of text at once, its context window. Everything counts: Koda's
prompt and tools (about 12,000 tokens), your instructions, the conversation, tool results and
images. When 85% is used, Koda [summarizes](./context.md) the older part.

## Instructions

Your project's `AGENTS.md`, and your own for every project, go with every request
([Memory](./memory.md)).

## Sessions

Every conversation is a [session](./sessions.md), saved on your machine as it goes. You can
resume it, or copy it to try something different.

## One server, several windows

The terminal, the desktop app, `koda exec` and [other programs](./serve.md) are clients of the
same engine, so a run behaves the same however you start it. Your windows share one
[background server](./background-server.md), and a session goes on when its window closes.

Where Koda keeps its files is in [Configuration](./configuration.md#files).
