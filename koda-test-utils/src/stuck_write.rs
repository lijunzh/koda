//! A write that never ends, for a test that needs a turn that won't stop.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// In a project with this file, a write begins and never ends.
const STUCK: &str = "writes-get-stuck";
/// What such a write leaves once it has begun.
const BEGUN: &str = "a-write-has-begun";

/// A project whose drive takes writes and doesn't answer. A stop leaves a `Write`
/// that has begun to finish, so a turn that makes one here goes on for ever. The
/// program that writes for Koda is ended with its session.
///
/// It needs the kernel sandbox: without it Koda writes by itself.
#[derive(Debug)]
pub struct StuckWrites {
    project: PathBuf,
}

impl StuckWrites {
    /// Every write in `project`, by a session of this process or by a `koda`
    /// started with [`Self::worker`] as its `KODA_FS_WORKER_BIN`.
    pub fn in_project(project: &Path) -> Self {
        std::fs::write(project.join(STUCK), "").unwrap();
        koda_sandbox::worker_client::set_worker_binary_for_tests(Self::worker().to_path_buf());
        Self {
            project: project.to_path_buf(),
        }
    }

    /// A worker that answers Koda's first question and nothing after it. In any
    /// other project it is the real one, for the other tests of the process.
    pub fn worker() -> &'static Path {
        static WORKER: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
        let (_dir, script) = WORKER.get_or_init(|| {
            use std::os::unix::fs::PermissionsExt;
            let real = koda_sandbox::worker_client::sandboxed_worker_command()
                .map_or_else(|_| "false".into(), |(program, _)| program);
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("worker");
            // Each message is its length in four bytes, then JSON.
            let ping = 4 + r#"{"kind":"ping"}"#.len();
            let text = format!(
                r#"#!/bin/sh
[ -e {STUCK} ] || exec '{}'
head -c {ping} > /dev/null
printf '\000\000\000\017{{"kind":"pong"}}'
head -c 1 > /dev/null
: > {BEGUN}
exec sleep 600
"#,
                real.display()
            );
            std::fs::write(&script, text).unwrap();
            let executable = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&script, executable).unwrap();
            (dir, script)
        });
        script
    }

    /// Wait until a write has begun.
    pub async fn until_begun(&self) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while !self.project.join(BEGUN).exists() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no write has begun in {}",
                self.project.display()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}
