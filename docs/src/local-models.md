# Local models

Koda can run on a model on your own machine, with no API key and no cost per token, and the
conversation stays there. You need a machine that holds the model in memory: an Apple Silicon Mac
with plenty of it, or a Linux machine with a GPU.

## One command: `koda --oss`

Install llama.cpp once, then start Koda:

```bash
brew install llama.cpp
koda --oss
```

Koda downloads a model, starts llama.cpp's server with it, runs your thread on it, and stops
it when you quit. `koda exec --oss` works too, and `koda resume --oss` for a thread that ran on
that model.

| Machine | Model | Download |
|---|---|---|
| A Mac with 128 GB or more | Qwen3.8-Flash-Next | about 105 GB |
| Any other | LFM3-1.7B: a quick try, too small for real coding | about 1.1 GB |

- **Another model:** set `oss_model` in `config.toml` to a Hugging Face `<repo>:<quant>` or the
  path of a `.gguf` file. On Linux, choose one that fits your GPU's memory.
- **Where it goes:** the Hugging Face cache, `~/.cache/huggingface/hub/`. A model LM Studio has
  downloaded is used where it is.
- **On a busy GPU it doesn't start** (macOS), since two large models can run the Mac out of
  memory. Koda says what it found. `oss_check_gpu = false` turns the check off.
- **A second `koda --oss`** joins the running server, and the last one to quit stops it.

To use LM Studio or Ollama instead: `koda --oss --local-provider lm-studio`, or set
`oss_provider`.

## Your own server

Start the server with a large context window, then point Koda at it:

```bash
llama-server -m model.gguf --jinja -c 131072 -ngl 999
koda --provider llama-cpp
```

| Server | Provider | Address Koda tries |
|---|---|---|
| llama.cpp's `llama-server` | `llama-cpp` | `http://localhost:9931/v1` |
| LM Studio | `lm-studio` | `http://localhost:1234/v1` |
| Ollama | `ollama` | `http://localhost:11434/v1` |
| vLLM | `vllm` | `http://localhost:8000/v1` |

For another address, add [`--base-url`](./providers.md#any-openai-compatible-server), or save it in
`config.toml`. llama.cpp before October 2026 listens on 8080: start it with `--port 9931`.

**In the desktop app,** the models of every server that runs are in the model menu under **More
models**. If none runs, the menu has the commands that start one.

**`llama serve`** without a model offers every model llama.cpp has downloaded, and loads one when you
use it.

**Give it enough context.** Koda's prompt and tools take about 12,000 tokens before your first
message. Use at least 16,384, and 65,536 or more for real work. Without `-c`, `llama-server` takes
the model's own size, or as much of it as fits in memory, which can be too little.

**In LM Studio,** save the context length as the model's default load setting; otherwise it may
load with far less. Load the model before you start Koda, or name it with `--model`: Koda takes the
first one the server lists.

**With a remote model in one thread:** [Mixing local and remote models](./mixing-models.md).

## Choosing a model

From Koda's own [evals](https://github.com/lijunzh/koda-evals), coding tasks in Rust and Python,
on Apple Silicon in November 2026. Local models change monthly, so take this as a start.

| Model | Size | Result |
|---|---|---|
| **Qwen3.8-Flash-Next** | 125B, 6B active | 30 of 31 tasks |
| **Ornith-1.5-35B-A3B** | 35B, 3B active | 79 of 93 runs |
| **Qwen3.8-27B** | 27B | Works, but slow at its highest effort |

A model of 1 to 3B can answer questions but won't finish coding tasks.

`--effort` is passed to the server, and it depends on the model whether it has an effect. Higher
is better on hard tasks and much slower.

## Images and PDFs

A local model gets images, and PDF pages, only if the server says it takes them:
`llama-server` when started with the model's vision projector (`--mmproj`), LM Studio and
Ollama for a model with vision. If yours doesn't say, set `model_input_modalities`
([Images](./attachments.md#images)).

## What to expect

- **Slower turns:** minutes where a hosted model takes seconds.
- **Koda skips tool calls written as plain text.** A reply that explains how to use tags such as
  `<tool_call>` and `<tool_use>` is shown in full.
- **A reply that repeats itself is stopped,** and the model asked to go on. After five in a row
  the turn ends.
- **A reply is cut at 32,768 tokens,** or at the context window if that is smaller, and the model
  asked to go on. `model_max_output_tokens` changes that.
- **A short `AGENTS.md` works better** ([Memory](./memory.md#keep-it-short)).
- **Some things still leave your machine:** see [Privacy & data](./privacy.md).
