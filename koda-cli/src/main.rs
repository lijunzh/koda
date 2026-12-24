//! Koda 🐻 — binary entry point.
//!
//! All logic lives in [`koda_cli::run()`]. This file is intentionally thin
//! so that `koda-cli` can be tested as a library without pulling in the
//! binary's argument parsing context.

fn main() -> anyhow::Result<()> {
    // Before anything else: until this has run, the keys the user exported
    // can be read from outside this process.
    // SAFETY: `main` has started no thread yet.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    unsafe {
        koda_sandbox::starting_env::hide()
    };
    // Started as `ugrep` or `bfs`, `koda` is that program, as Claude Code's
    // executable is (koda-search).
    koda_search::dispatch();
    // Then, before any thread starts: `koda` also runs the sandbox's
    // helpers, as Codex's binary does, so every install has them.
    koda_sandbox::dispatch_helpers();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(koda_cli::run())
}
