# Mixing local and remote models

A session stays on the provider it started with: picking another provider's model starts a new
session. To use both in one session, give a [custom agent](./agents.md) a provider of its own. The
main model hands it work and gets its answer back.

## A remote session with a local agent

The main model plans and decides, and a model on your machine does the reading. Start the local
server ([Local models](./local-models.md)), then save this as
`~/.config/koda/agents/local-reader.json`:

```json
{
  "name": "local-reader",
  "description": "Reads files on the local model and reports what they say",
  "system_prompt": "You read the files you are asked about and report what they say, with file names. You change nothing.",
  "trust": "plan",
  "provider": "lm-studio",
  "model": "qwen3.8-flash-next"
}
```

Then ask for it by name:

```text
Use the local-reader agent to read every .md file here and give me each service's retry limit.
```

`model` is the ID the server lists. `"trust": "plan"` lets the agent only read.

## A local session with a remote agent

The other way round: the work stays on the local model, and a hosted one is asked when you want a
second opinion. The provider needs its [API key](./providers.md).

```json
{
  "name": "second-opinion",
  "description": "Checks a plan or an answer on a hosted model",
  "system_prompt": "You check the work you are given. Say what is wrong or missing, and nothing else.",
  "trust": "plan",
  "skip_memory": true,
  "provider": "anthropic",
  "model": "claude-haiku-5-5"
}
```

```text
Ask the second-opinion agent whether this plan misses anything.
```

With `skip_memory`, Koda doesn't send your [instruction files](./memory.md) to the agent's provider.
The agent can still read them, as any file.

## Good to know

- **Put the file in your own agents folder.** In a project's `.koda/agents/`, `provider` and
  `base_url` are ignored, and `model` with them. A project's agent of the same name wins over yours,
  and runs on the session's provider.
- **`model` is an ID or an [alias](./providers.md#model-aliases)** such as `claude-haiku`. An alias
  needs its own provider: with another one, the agent doesn't start.
- **A server at another address:** the agent uses the `base_url` that `config.toml` has for its
  provider. For a different one, give `base_url` in the agent's file, such as
  `"base_url": "http://192.168.1.20:9931/v1"`.
- **Name the agent in your prompt.** A model seldom hands work over by itself.
- **Expect to wait.** A local model can take minutes to answer, and the turn waits for it unless the
  agent runs [in the background](./tools.md#background-agents). Give its server a [large enough
  context window](./local-models.md#your-own-server).
- **The main model may check the answer itself,** and so read some of the same files.

## What leaves your machine

- **With a remote main model,** everything in the main session goes to its provider: your prompts,
  what it reads or runs itself, and the local agent's answers. What only the agent reads stays on
  your machine, but for what its answer says about it, and what it sends out itself through web
  search, a web page, an MCP tool or a command.
- **With a remote agent,** its provider gets the task as the main model wrote it, and everything the
  agent reads or runs. Koda's own prompt goes along, with the folder's path and the names of your
  skills. Without `"skip_memory": true` it also gets your instruction files, the
  project's `AGENTS.md` and your own.

An agent doesn't keep a file from the main model, which can read it too. See
[Privacy & data](./privacy.md).
