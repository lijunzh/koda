# koda-memory

Memory for [Koda](https://github.com/lijunzh/koda), the AI coding agent: the instruction files people write (AGENTS.md, CLAUDE.md), the notes Koda keeps, and the text and file handling of the pipeline that builds memory from past sessions (what of a session a model is given, the prompts, secret redaction, and the folder of generated memory with its checks and its baseline).

See the manual's [memory](https://lijunzh.github.io/koda/memory.html) chapter.

**Versioning:** published so that `cargo install koda-cli` builds. It follows
koda-cli's version, and its Rust API makes no semver promise of its own: a
0.7.x release may change it. The Koda crates pin each other exactly. To embed Koda, use [`koda-client`](https://crates.io/crates/koda-client).

- [User manual](https://lijunzh.github.io/koda/)
- [API docs](https://docs.rs/koda-memory)

## License

MIT
