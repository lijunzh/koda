# koda-sandbox

The kernel sandbox of [Koda](https://github.com/lijunzh/koda), the AI coding agent: file-system, network and process limits for the commands Koda runs, enforced by Seatbelt on macOS and bubblewrap on Linux.

What it protects against, and what it doesn't, is in the manual's [sandbox](https://lijunzh.github.io/koda/sandbox.html) chapter.

A `SandboxPolicy` comes from the trust mode, in code. The user's own `config.toml` can open more, by name; a project's files can't. A test fails if anything but the file worker reads a whole policy from data.

**Versioning:** published so that `cargo install koda-cli` builds. It follows
koda-cli's version, and its Rust API makes no semver promise of its own: any
release may change it. The Koda crates pin each other exactly. To embed Koda, use [`koda-client`](https://crates.io/crates/koda-client).

- [User manual](https://lijunzh.github.io/koda/)
- [API docs](https://docs.rs/koda-sandbox)

## License

MIT
