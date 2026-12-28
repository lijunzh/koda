//! Where `Write` and `Edit` write: through a worker in the kernel sandbox,
//! as Codex's `apply_patch` writes through its sandboxed filesystem helper.
//! In a thread with closed folders ([`crate::closed_folders`]) `Grep`, `Glob`
//! and `List` look through the same worker, which can't see into them.
//!
//! The file tools check a path before writing it (`safe_resolve_path`, then
//! `koda_sandbox::fs::verify_mutation_safe`), but a check made in Koda's own
//! process can't hold until the write: a background command, sandboxed but
//! still able to change the project, can swap a folder on the way for a link
//! to `~/Library/LaunchAgents` once the check passed, and a write by name
//! from Koda's unsandboxed process then lands there. Codex closes this by
//! running the write itself in the sandbox (`exec-server/src/fs_sandbox.rs`,
//! `file_system_for_writes`): the kernel checks every path the write
//! touches, when it touches it. Koda does the same with `koda-fs-worker`,
//! which `koda` runs itself ([`koda_sandbox::worker::FS_WORKER_ARG1`]).
//!
//! Three routes, as Codex's orchestrator takes them
//! (`core/src/tools/orchestrator.rs`, `core/src/tools/runtimes/apply_patch.rs`):
//!
//! - **No sandbox on this machine:** the write runs in Koda's process, as
//!   before, as Codex writes directly when its sandbox is bypassed. The
//!   symlink check still refuses a path that is, or goes through, a link
//!   out of the allowed folders; with no sandbox, every edit asks first.
//! - **The call's own sandbox:** a write the call's policy covers goes to a
//!   worker under the policy a command run in the same mode gets
//!   ([`super::ToolRegistry::policy_in`], with the notes vault once granted).
//!   One worker serves every write under one policy ([`WriteSandbox`]);
//!   Codex starts a helper per request. A write it refuses fails.
//! - **Approved outside the sandbox:** a call the person approved for where
//!   it writes (the notes vault before a "this thread" answer, `.git`,
//!   `.koda/agents`) runs once under the policy widened with the file's
//!   folder as a writable root, its `.git` kept read-only, as Codex adds the
//!   parent of each path a patch writes outside the writable roots
//!   (`write_permissions_for_paths`). If that sandbox still refuses, as it
//!   does where the policy keeps a folder read-only, the write runs again
//!   outside the sandbox without asking again, as Codex retries an approved
//!   call without its sandbox (`escalate_on_failure`, `retry_preapproved`).

use crate::closed_folders::Closed;
use koda_sandbox::SandboxPolicy;
use koda_sandbox::fs::{
    Entry, FileSystem, FsError, FsResult, GrepMatch, Metadata, SandboxedFileSystem, is_refused,
};
use std::path::{Path, PathBuf};

/// The most workers a registry keeps, one per policy. A thread uses one or
/// two (Auto, and Auto with the notes vault granted); a mode switch adds
/// another.
const MAX_WORKERS: usize = 4;

/// The sandboxed workers a registry's writes go through, one per project
/// root and policy, started on the first write that needs one.
#[derive(Default)]
pub(crate) struct WriteSandbox {
    workers: tokio::sync::Mutex<Vec<(PathBuf, SandboxPolicy, SandboxedFileSystem)>>,
}

impl WriteSandbox {
    /// The worker for `policy` in `root`, started if there is none yet.
    async fn worker(
        &self,
        root: &Path,
        policy: &SandboxPolicy,
    ) -> anyhow::Result<SandboxedFileSystem> {
        let mut workers = self.workers.lock().await;
        if let Some(i) = workers
            .iter()
            .position(|(r, p, _)| r == root && p == policy)
        {
            // Most recently used last, so the oldest goes first.
            let entry = workers.remove(i);
            let fs = entry.2.clone();
            workers.push(entry);
            return Ok(fs);
        }
        let fs = SandboxedFileSystem::spawn_in_sandbox(root, policy).await?;
        if workers.len() >= MAX_WORKERS {
            workers.remove(0);
        }
        workers.push((root.to_path_buf(), policy.clone(), fs.clone()));
        Ok(fs)
    }

    /// Drop the worker for `policy` in `root`, which stopped answering.
    async fn forget(&self, root: &Path, policy: &SandboxPolicy) {
        self.workers
            .lock()
            .await
            .retain(|(r, p, _)| !(r == root && p == policy));
    }
}

/// One call's view of the file system: reads in Koda's process, writes
/// through the sandbox (see the module docs), and nothing of what is closed.
pub(crate) struct CallFileSystem<'a> {
    /// Reads, and writes when there is no sandbox: the registry's own.
    pub base: &'a dyn FileSystem,
    /// The registry's workers.
    pub sandbox: &'a WriteSandbox,
    /// The project the call runs in.
    pub project_root: &'a Path,
    /// The sandbox policy a command run by this call would get.
    pub policy: &'a SandboxPolicy,
    /// What is closed to the thread, as `policy` has it too.
    pub closed: Option<&'a Closed>,
    /// The person approved this call for where it writes, somewhere
    /// `policy` doesn't cover: its write may widen the sandbox, then leave
    /// it ([`write_escalates`]).
    pub escalate: bool,
}

/// Whether a `Write` or `Edit` the dispatcher passed with `confirmed` writes
/// where only that approval lets it: somewhere that always asks (`.git`,
/// `.koda/agents`, `.koda/skills`, Koda's settings), or the notes vault
/// while the vault isn't in the call's sandbox (`vault_in_policy`). In the
/// project or a temp folder the approval says nothing about the sandbox, so
/// a write the sandbox refuses there stays refused.
pub(crate) fn write_escalates(
    tool_name: &str,
    args: &serde_json::Value,
    project_root: &Path,
    notes_vault: Option<&Path>,
    confirmed: bool,
    vault_in_policy: bool,
) -> bool {
    use crate::trust::EditTarget;
    confirmed
        && match crate::trust::edit_target(tool_name, args, project_root, notes_vault) {
            EditTarget::Free => false,
            EditTarget::AsksEveryTime => true,
            EditTarget::NotesVault(_) => !vault_in_policy,
        }
}

/// `policy` with the folder `path` is in as a writable root, its `.git`
/// read-only ([`crate::sandbox::with_writable_vault`]), as Codex grants the
/// parent of a path an approved patch writes outside the writable roots.
fn widened_for(policy: &SandboxPolicy, path: &Path) -> SandboxPolicy {
    let folder = path.parent().unwrap_or(path);
    crate::sandbox::with_writable_vault(policy, &crate::trust::resolve_through_links(folder))
}

/// What the model is told when the sandbox refuses a write.
fn refused(path: &Path, error: &FsError) -> FsError {
    FsError::PolicyDenied {
        message: format!(
            "the sandbox refused to write {} ({error}). The path resolves outside the \
             folders this thread may write, or into one it keeps read-only, such as \
             .git: a folder on the way may have been replaced by a link.",
            path.display()
        ),
    }
}

impl CallFileSystem<'_> {
    /// Ask the worker in the call's own sandbox, starting it again once if it
    /// stopped answering.
    async fn ask<T, F>(&self, ask: impl Fn(SandboxedFileSystem) -> F) -> FsResult<T>
    where
        F: Future<Output = FsResult<T>>,
    {
        let start = || self.sandbox.worker(self.project_root, self.policy);
        let couldnt_start = |e: anyhow::Error| FsError::PolicyDenied {
            message: format!("Couldn't set up the sandbox for this call, so it didn't run: {e:#}"),
        };
        // On Linux what is closed is covered as the worker starts: one kept from an
        // earlier call would see a folder that has come, or come back, since.
        if cfg!(target_os = "linux") && self.closed.is_some() {
            let fresh = SandboxedFileSystem::spawn_in_sandbox(self.project_root, self.policy);
            return ask(fresh.await.map_err(couldnt_start)?).await;
        }
        match ask(start().await.map_err(couldnt_start)?).await {
            Err(FsError::Transport { message }) => {
                tracing::warn!("file worker stopped ({message}); starting another");
                self.sandbox.forget(self.project_root, self.policy).await;
                ask(start().await.map_err(couldnt_start)?).await
            }
            other => other,
        }
    }

    /// Write through the call's own sandbox.
    async fn write_sandboxed(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        let write = |worker: SandboxedFileSystem| async move { worker.write(path, content).await };
        let result = self.ask(write).await;
        result.map_err(|e| if is_refused(&e) { refused(path, &e) } else { e })
    }

    /// What is closed, where the kernel can keep a search out of it.
    fn searches_sandboxed(&self) -> bool {
        self.closed.is_some() && crate::sandbox::is_available()
    }

    /// Whether a search may give `path` back: not what is closed, nor what `Read`
    /// refuses whatever is closed ([`crate::sandbox::is_fully_denied`]).
    /// Without a sandbox this is all that keeps it out of what is closed; no
    /// command runs then that could put a link in the way meanwhile.
    fn is_open(&self, path: &Path) -> bool {
        self.closed.is_none_or(|closed| !closed.closes(path))
            && !crate::sandbox::is_fully_denied(path)
    }

    /// An approved write outside the call's sandbox: once under the policy
    /// widened with the file's folder, then, if that sandbox refuses it or
    /// can't start, outside the sandbox.
    async fn write_approved(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        let widened = widened_for(self.policy, path);
        let attempt = match SandboxedFileSystem::spawn_in_sandbox(self.project_root, &widened).await
        {
            Ok(worker) => worker.write(path, content).await,
            Err(e) => Err(FsError::Transport {
                message: format!("{e:#}"),
            }),
        };
        match attempt {
            Err(e) if is_refused(&e) || matches!(e, FsError::Transport { .. }) => {
                tracing::info!(
                    "sandbox refused the approved write of {} ({e}); writing outside it",
                    path.display()
                );
                // The approval was for where it writes, not for what is closed.
                if !self.is_open(path) || self.closed.is_some_and(|closed| closed.holds(path)) {
                    return Err(refused(path, &e));
                }
                self.base.write(path, content).await
            }
            other => other,
        }
    }
}

#[async_trait::async_trait]
impl FileSystem for CallFileSystem<'_> {
    async fn read(&self, path: &Path, max_bytes: Option<usize>) -> FsResult<Vec<u8>> {
        let Some(closed) = self.closed else {
            return self.base.read(path, max_bytes).await;
        };
        let (closed, path) = (closed.clone(), path.to_path_buf());
        let read = tokio::task::spawn_blocking(move || closed.read(&path)).await;
        let mut bytes = read.map_err(|e| FsError::Transport {
            message: format!("read spawn_blocking join error: {e}"),
        })??;
        bytes.truncate(max_bytes.unwrap_or(usize::MAX));
        Ok(bytes)
    }

    async fn write(&self, path: &Path, content: &[u8]) -> FsResult<usize> {
        if !crate::sandbox::is_available() {
            return self.base.write(path, content).await;
        }
        if self.escalate {
            self.write_approved(path, content).await
        } else {
            self.write_sandboxed(path, content).await
        }
    }

    async fn edit(
        &self,
        path: &Path,
        old_string: &str,
        new_string: &str,
        all: bool,
    ) -> FsResult<usize> {
        let original = String::from_utf8(self.read(path, None).await?)
            .map_err(|e| FsError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
        let count = original.matches(old_string).count();
        if count == 0 {
            return Err(FsError::EditNotFound {
                path: path.to_path_buf(),
            });
        }
        let (replaced, count) = if all {
            (original.replace(old_string, new_string), count)
        } else {
            (original.replacen(old_string, new_string, 1), 1)
        };
        self.write(path, replaced.as_bytes()).await?;
        Ok(count)
    }

    async fn glob(&self, pattern: &str, root: &Path) -> FsResult<Vec<PathBuf>> {
        if self.searches_sandboxed() {
            let glob =
                |worker: SandboxedFileSystem| async move { worker.glob(pattern, root).await };
            return self.ask(glob).await;
        }
        let mut found = self.base.glob(pattern, root).await?;
        found.retain(|path| self.is_open(path));
        Ok(found)
    }

    async fn grep(
        &self,
        pattern: &str,
        root: &Path,
        include: Option<&str>,
    ) -> FsResult<Vec<GrepMatch>> {
        if self.searches_sandboxed() {
            let grep = |worker: SandboxedFileSystem| async move {
                worker.grep(pattern, root, include).await
            };
            return self.ask(grep).await;
        }
        let mut found = self.base.grep(pattern, root, include).await?;
        // Once for each file: its matches come one after the other.
        let mut last: Option<(PathBuf, bool)> = None;
        found.retain(|found| match &last {
            Some((path, open)) if *path == found.path => *open,
            _ => {
                let open = self.is_open(&found.path);
                last = Some((found.path.clone(), open));
                open
            }
        });
        Ok(found)
    }

    async fn list(&self, path: &Path, recursive: bool, most: usize) -> FsResult<Vec<Entry>> {
        if self.searches_sandboxed() {
            let list = |worker: SandboxedFileSystem| async move {
                worker.list(path, recursive, most).await
            };
            return self.ask(list).await;
        }
        let mut found = self.base.list(path, recursive, most).await?;
        // That a closed folder is there may be seen, as in the sandbox.
        found.retain(|entry| {
            entry
                .path
                .parent()
                .is_none_or(|folder| self.is_open(folder))
        });
        Ok(found)
    }

    async fn stat(&self, path: &Path) -> FsResult<Metadata> {
        self.base.stat(path).await
    }
}
