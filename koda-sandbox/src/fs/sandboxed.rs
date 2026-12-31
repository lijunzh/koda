//! [`SandboxedFileSystem`]: writes through a file worker in the kernel
//! sandbox ([`WorkerClient`]), and searches in a thread with closed folders.
//! Koda reads in its own process, and searches there where nothing is closed.
//!
//! The client takes one request at a time, so it is behind a
//! `tokio::sync::Mutex`, and several calls can share one worker.

use crate::fs::{Entry, FsError, FsResult, GrepMatch};
use crate::ipc::{ErrorCode, Request, Response};
use crate::worker_client::WorkerClient;
use anyhow::Result;
use std::path::{Path, PathBuf};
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
        match self.ask(&write).await? {
            Response::Write { bytes_written } => Ok(bytes_written),
            other => Err(unasked(&other)),
        }
    }

    /// [`crate::fs::FileSystem::glob`], without what the sandbox closes.
    pub async fn glob(&self, pattern: &str, root: &Path) -> FsResult<Vec<PathBuf>> {
        let glob = Request::Glob {
            pattern: pattern.to_string(),
            root: root.to_path_buf(),
        };
        match self.ask(&glob).await? {
            Response::Paths { paths } => Ok(paths),
            other => Err(unasked(&other)),
        }
    }

    /// [`crate::fs::FileSystem::grep`], without what the sandbox closes.
    pub async fn grep(
        &self,
        pattern: &str,
        root: &Path,
        include: Option<&str>,
    ) -> FsResult<Vec<GrepMatch>> {
        let grep = Request::Grep {
            pattern: pattern.to_string(),
            root: root.to_path_buf(),
            include: include.map(str::to_string),
        };
        match self.ask(&grep).await? {
            Response::Matches { matches } => Ok(matches),
            other => Err(unasked(&other)),
        }
    }

    /// [`crate::fs::FileSystem::list`], without what is in a folder that the
    /// sandbox closes. The folder itself is listed.
    pub async fn list(&self, path: &Path, recursive: bool, most: usize) -> FsResult<Vec<Entry>> {
        let list = Request::List {
            path: path.to_path_buf(),
            recursive,
            most,
        };
        match self.ask(&list).await? {
            Response::Entries { entries } => Ok(entries),
            other => Err(unasked(&other)),
        }
    }

    /// The worker's answer to `request`, an error of its as this side's.
    async fn ask(&self, request: &Request) -> FsResult<Response> {
        let (code, message) = match self.client.lock().await.request(request).await? {
            Response::Error { code, message } => (code, message),
            answer => return Ok(answer),
        };
        Err(match code {
            ErrorCode::PolicyDenied => FsError::PolicyDenied { message },
            ErrorCode::InvalidPattern => FsError::InvalidPattern { message },
            ErrorCode::Io => FsError::Io(std::io::Error::other(message)),
            ErrorCode::PermissionDenied => FsError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                message,
            )),
            ErrorCode::Protocol => FsError::Transport { message },
        })
    }
}

/// An answer to something else than what was asked.
fn unasked(answer: &Response) -> FsError {
    FsError::Transport {
        message: format!("the file worker answered with {answer:?}"),
    }
}

/// Whether `error` is the operating system refusing the operation, which
/// for a worker in the sandbox means the sandbox refused it.
pub fn is_refused(error: &FsError) -> bool {
    matches!(error, FsError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
}
