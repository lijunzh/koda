//! [`SandboxedFileSystem`]: writes through a file worker in the kernel
//! sandbox ([`WorkerClient`]). It can't do more: Koda reads and searches in
//! its own process.
//!
//! The client takes one request at a time, so it is behind a
//! `tokio::sync::Mutex`, and several calls can share one worker.

use crate::fs::{FsError, FsResult};
use crate::ipc::{ErrorCode, Request, Response};
use crate::worker_client::WorkerClient;
use anyhow::Result;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex;

/// A worker in the sandbox to write through.
///
/// Cheap to clone — the clone shares the same worker connection.
#[derive(Clone)]
pub struct SandboxedFileSystem {
    client: Arc<Mutex<WorkerClient>>,
}

impl SandboxedFileSystem {
    /// Spawn a worker inside the kernel sandbox, under `policy` for a
    /// project at `project_root` ([`WorkerClient::spawn_sandboxed`]). What
    /// it writes, the kernel checks as it would a command's writes: a write
    /// it refuses comes back as an [`FsError::Io`] of kind
    /// `PermissionDenied` ([`is_refused`]).
    pub async fn spawn_in_sandbox(
        project_root: &Path,
        policy: &crate::policy::SandboxPolicy,
    ) -> Result<Self> {
        let client = WorkerClient::spawn_sandboxed(project_root, policy).await?;
        Ok(Self {
            client: Arc::new(Mutex::new(client)),
        })
    }

    /// Overwrite `path` with `content`, making its folders if they are missing;
    /// how many bytes were written.
    pub async fn write(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        let write = Request::Write {
            path: path.to_path_buf(),
            content: content.to_vec(),
        };
        let (code, message) = match self.client.lock().await.request(&write).await? {
            Response::Write { bytes_written } => return Ok(bytes_written),
            Response::Error { code, message } => (code, message),
            Response::Pong => (ErrorCode::Protocol, "a pong for a write".to_string()),
        };
        Err(match code {
            ErrorCode::PolicyDenied => FsError::PolicyDenied { message },
            ErrorCode::Io => FsError::Io(std::io::Error::other(message)),
            ErrorCode::PermissionDenied => FsError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                message,
            )),
            ErrorCode::Protocol => FsError::Transport { message },
        })
    }
}

/// Whether `error` is the operating system refusing the operation, which
/// for a worker in the sandbox means the sandbox refused it.
pub fn is_refused(error: &FsError) -> bool {
    matches!(error, FsError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
}
