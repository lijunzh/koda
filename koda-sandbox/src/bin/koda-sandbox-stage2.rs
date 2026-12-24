//! `koda-sandbox-stage2` — what bwrap runs in the sandbox before every
//! command, and which then becomes it.
//!
//! See `koda_sandbox::stage2` (Linux-only module) for what it does. This file
//! is just the binary shim.
//!
//! Installed Koda doesn't use this binary: `koda` runs stage 2 itself
//! when its first argument is `koda_sandbox::stage2::STAGE2_ARG1` (see
//! `koda_sandbox::dispatch_helpers`), as Codex's binary runs its sandbox
//! helpers, because the release archives and `cargo install` carry only
//! `koda`. This binary stays for test binaries, which aren't `koda`.

#[cfg(target_os = "linux")]
fn main() {
    // Read argv as raw OsStrings — the user command may contain bytes
    // that aren't valid UTF-8 (e.g. filenames in unusual encodings).
    koda_sandbox::stage2::main(std::env::args_os().collect());
}

#[cfg(not(target_os = "linux"))]
fn main() {
    // Stage 2 is Linux-only — the bwrap kernel-enforced egress proxy
    // doesn't run anywhere else. We still build a stub on macOS so
    // `cargo build --workspace` works without per-target plumbing.
    eprintln!("koda-sandbox-stage2: Linux only (this build target lacks bwrap support).");
    std::process::exit(1);
}
