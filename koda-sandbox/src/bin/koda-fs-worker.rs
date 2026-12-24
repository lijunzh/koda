//! `koda-fs-worker`: the file worker ([`koda_sandbox::worker`]) as a program of
//! its own, on its stdin and stdout.
//!
//! `Write` and `Edit` write through the worker inside the kernel sandbox. An
//! installed Koda runs it itself (`koda_sandbox::worker::FS_WORKER_ARG1`); this
//! binary is for a program that can't, such as another crate's test binary.

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("KODA_FS_WORKER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    koda_sandbox::worker::run_stdio().await
}
