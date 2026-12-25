# Context management

A model sees a fixed number of tokens at once, its context window. The status bar shows how
much is left, not counting Koda's own prompt and tools. `/context` shows what fills it.

## Compaction

When a request would use **85%** of the window, Koda compacts the conversation first:

- **The newest part stays** as it is: about 30% of the history, and at least four messages.
- **The model summarizes the rest.** The newest of your own messages in it are kept word for
  word, up to 4,000 characters.

`/compact` does it now, before a large piece of work for instance. `Esc` stops it and leaves
everything as it was. The replaced messages stay in the database, so nothing is lost from the
session's record, and the model can look something up there with `RecallContext`.

**To compact sooner,** give a number of tokens. Lower sends less with each request, but
summarizes earlier. Koda never waits past 90% of the window:

```toml
model_auto_compact_token_limit = 300000
```

The desktop app sets it behind the context meter, under the prompt box.

**To compact as soon as a reply is in,** instead of when the next turn starts, give a share of
the window:

```toml
model_post_turn_compact_threshold_percent = 85
```

## The size of the window

Koda takes the first of these: `--max-context-tokens`, the agent's `max_context_tokens`,
`model_context_window` in `config.toml`, what the server reports, and its own table of models.

Set it yourself if a local server doesn't report its window; the table assumes 128,000 for a
model it doesn't know. If a server refuses a request and names its limit, Koda adopts that.
