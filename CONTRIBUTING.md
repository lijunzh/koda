# Contributing to Koda

Bug reports, fixes and ideas are welcome.

- **A bug:** open a [bug
  report](https://github.com/lijunzh/koda/issues/new?template=bug_report.md).
  [Troubleshooting](docs/src/troubleshooting.md#report-a-bug) says what helps.
- **A new direction for Koda:** open a [feature
  request](https://github.com/lijunzh/koda/issues/new?template=feature_request.md)
  before you build it, so it can be talked through first.

## Where to start

Issues marked [`good first
issue`](https://github.com/lijunzh/koda/labels/good%20first%20issue) or [`help
wanted`](https://github.com/lijunzh/koda/labels/help%20wanted) are open to
anyone; the first kind is easier. Say on the issue that you're taking it, so
nobody does it twice, and start right away. For anything larger than a small
fix, say there how you'd go about it and wait for an answer first. Koda has one
maintainer, so an answer on an issue can take a week or two.

**A security problem** goes to a private report, not an issue:
[SECURITY.md](SECURITY.md) says how.

## Build and test

```bash
git clone https://github.com/lijunzh/koda.git
cd koda
cargo build
cargo install --locked cargo-nextest
cargo nextest run --workspace      # every test but the doc tests
cargo test --workspace --doc       # the doc tests
```

rustup installs the pinned toolchain by itself; you also need a C and C++
compiler, and CMake on a Mac. No test needs an API key or a model: they script
a mock provider or a stub server (`koda-test-utils`).

- **One test file:** `cargo nextest run -p koda-core -E
  'test(/^suite::thread_test::/)'`. The integration tests of `koda-core` and
  of `koda-cli` are one binary each, with a module per file in `tests/suite/`.
- **`koda-core` or `koda-server` alone:** run `cargo build -p koda-sandbox
  --bins` first. `Write` and `Edit` go through a helper program it builds.
- **Linux tests from a Mac** need a virtual machine, not Docker, whose default
  security profile blocks the namespaces bubblewrap uses.

## Before you push

```bash
git config core.hooksPath .githooks    # once
```

The hook then runs `cargo fmt --all --check` and `cargo clippy --workspace
--all-targets -- -D warnings`. CI runs the rest, on Linux and macOS. Four of
its checks catch people out:

- **`koda-tui` and `koda-cli` can't use `koda-core`.** They reach the engine
  through the client protocol; add a request to it instead.
- **The protocol's schema is generated.** After changing a type in
  `koda-protocol`, run `KODA_UPDATE_PROTOCOL_SCHEMA=1 cargo test -p koda-protocol
  --lib schema`.
- **`koda --help` has a snapshot.** The failing test prints the command that
  updates it.
- **`koda-server/mac` is signed as it was.** macOS gives its permissions to that
  program by its contents, so CI fails when it comes out differently and names the
  new signature. If you meant to change it, put that in `SIGNED_AS`
  (`koda-server/build.rs`) and say in the changelog that people allow Koda again.

If users will notice the change, say so in `CHANGELOG.md` and in the manual
(`docs/src/`). The [site](https://lijunzh.github.io/koda/) shows the manual of the
latest release, so your change appears there with the next one.

## Finding your way

The [README](README.md#crates) says what each crate is. The desktop app is in
`apps/desktop`, an Electron app apart from the Rust workspace: `npm ci`, then
`npm test`, and `npm start` to open it.

## License

[MIT](LICENSE)
