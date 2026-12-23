# koda-core

The engine of [Koda](https://github.com/lijunzh/koda), the AI coding agent: the agent loop, the built-in tools, approval, compaction and sub-agents.

`koda-server` drives it through `EngineCommand` and `EngineEvent`. The manual's [How Koda works](https://lijunzh.github.io/koda/how-koda-works.html) says what it does.

**Versioning:** published so that `cargo install koda-cli` builds. It follows
koda-cli's version, and its Rust API makes no semver promise of its own: any
release may change it. The Koda crates pin each other exactly. To embed Koda, use [`koda-client`](https://crates.io/crates/koda-client).

- [User manual](https://lijunzh.github.io/koda/)
- [API docs](https://docs.rs/koda-core)

## License

MIT
