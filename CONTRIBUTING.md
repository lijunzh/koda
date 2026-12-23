# Contributing to Koda

[docs/src/development.md](docs/src/development.md) has the full workspace tree,
the release checklist, and how CI works.

## Quick Start

```bash
git clone https://github.com/lijunzh/koda.git
cd koda
cargo build
cargo install --locked cargo-nextest
cargo nextest run --workspace
cargo test --workspace --doc
```

CI runs tests with [cargo-nextest](https://nexte.st), which runs every test in
its own process and tests from all binaries at once; `.config/nextest.toml`
holds its settings. Plain `cargo test` still works, one binary at a time.

## Local checks (one-time setup)

Activate the pre-push hook to catch `fmt` and `clippy` failures before they
hit CI:

```bash
git config core.hooksPath .githooks
```

The hook runs:
1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`

That's it — typical wall-clock is ~6–35s depending on cache warmth. CI runs
everything else (`cargo check`, full test matrix on Linux + macOS, `cargo doc`,
`cargo audit`).

> **`--no-verify` is for genuine WIP pushes only** (draft PR, CI debugging,
> mid-refactor checkpoint). Using it on a branch you intend to merge defeats
> the hook entirely — CI will catch what you skipped, usually at the worst
> time.

## What fits Koda

Koda is a coding agent shaped for one person, its author. A change fits when it
keeps to these:

- **Built for one person.** What Koda does is compiled in; endpoints, models
  and keys are data. A new flag or setting needs a case that a code change
  can't meet, and a feature nobody uses is deleted.
- **Simple enough for one person to own.** One cohesive file beats two halves
  that must be read together, a trait needs a second real implementation, and
  code copied from another agent is read in full and adapted.
- **The model drives.** The engine runs tools and hands back what they say. It
  doesn't plan, decide or check on the model's behalf, or work around one
  model's mistakes.
- **Follow the peers.** The engine and the protocol follow Codex; what you see
  follows Claude Code. A difference needs a reason.

## Reporting Issues

The easiest contribution is
[reporting a bug](https://github.com/lijunzh/koda/issues/new).
[Debugging a run](docs/src/debugging.md) shows how to triage a run from its logs,
what to put in the report, and how to reproduce a bug without an API key.

Issues are for bug reports and feature requests. Koda's design discussion
happens in the maintainer's own notes, not in the issue tracker.

## License

[MIT](LICENSE)
