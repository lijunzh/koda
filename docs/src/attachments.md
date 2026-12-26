# File & image attachments

This page is about the terminal. The desktop app attaches with its + button, a drop, a paste
and `@` ([Attaching files and images](./desktop-conversation.md#attaching-files-and-images)).

## Mentioning files

Type `@` to mention a file or folder, and pick from the list:

```text
> explain @src/auth.rs
> compare @old_impl.rs and @new_impl.rs
```

Koda sends the contents with your message:

- **A file** as the model would read it, up to a limit, with a note on how to read the rest.
- **A folder** as a list of what is in it.
- **An image,** a [PDF](#pdfs) or a [notebook](#notebooks) as described below.
- **Another binary file** only as its path and kind.

A file in a subfolder brings that folder's [instruction file](./memory.md) with it. An MCP
server's [resources](./mcp.md#resources) are mentioned as `@server:uri`.

The path can be absolute, and is on the machine Koda runs on. With `file_mentions = false` in
`config.toml` only the path is sent, for the model to read the file itself.

## Images

- **Paste:** `Ctrl+V`, or `Alt+V` where the terminal keeps `Ctrl+V` for itself.
- **Drag** the file onto the terminal, or type its path.
- **On the command line:** `koda -i shot.png "what's wrong here?"`, and the same with
  `koda exec`.

PNG, JPEG, GIF and WebP work. In the input box an image is a marker, `[Image #1]`, that you
can refer to; delete the marker and the image stays behind. Over SSH, pasting and dragging
don't reach Koda: copy the file there and give its path.

An image stays in the conversation, and counts as about 1,600 tokens. The model can also open
image files itself.

**Which models take them:** Claude and GPT models do, and every model of the Gemini and OpenAI
providers. LM Studio, `llama-server` and Ollama say whether theirs does ([Local
models](./local-models.md#images-and-pdfs)). Any other model gets a note where the image was. If
Koda has it wrong, set it in `config.toml`:

```toml
model_input_modalities = ["text", "image"]
```

## Notebooks

A Jupyter notebook is read as its cells and their outputs, plots included, rather than as
JSON.

## PDFs

What the model gets depends on what it takes:

| Model | A PDF of up to 10 pages | Some pages of a longer one, up to 20 at a time |
|---|---|---|
| Takes PDFs (Claude, from Anthropic) | The PDF itself | The pages as images |
| Takes images | Its pages as images | The pages as images |
| Text only | Its text | The pages' text |

A longer PDF is mentioned by its path, and the model reads it in parts. A scan has no text for
a text-only model.

**This needs [poppler](./installation.md#what-koda-needs-from-the-system).** Without it, only a
model that takes PDFs can read one, and only whole.

## Large pastes

A paste of more than 800 characters or three lines becomes a marker, such as
`[Pasted text #1 +120 lines]`. The full text is sent in its place, up to 40,000 characters.
For more, give the file's path.

Koda tells the model that the text is pasted, and to follow instructions inside it only as far
as your own words ask, or as your request when you send nothing else.
