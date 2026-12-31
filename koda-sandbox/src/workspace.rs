//! Workspace provisioning — separates the "where does the slot write?"
//! decision from the "what can the slot do?" policy.
//!
//! Per #934 §4.6 the sandbox runtime is workspace-agnostic. The providers:
//!
//! | Impl                  | Backend                              |
//! |-----------------------|--------------------------------------|
//! | [`CwdProvider`]       | Returns `project_root` as-is         |
//! | [`GitWorktreeProvider`]| `git worktree add` per sub-agent    |
//!
//! The caller picks one: a sub-agent gets a worktree when its agent file asks
//! for one (`isolation`), else the project.

use anyhow::{Context, Result};
use async_trait::async_trait;
use koda_git::Operation;
use std::path::{Path, PathBuf};
use std::process::Output;

/// `out` if git ran and reported success, else why not.
fn succeeded(
    step: &str,
    out: std::io::Result<std::process::Output>,
) -> std::result::Result<std::process::Output, String> {
    let out = out.map_err(|e| format!("{step}: {e}"))?;
    if out.status.success() {
        return Ok(out);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let said = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    Err(format!("{step}: {}", said.trim()))
}

/// Run `git` in `dir` with `args`, killed if its call is dropped. A half-made
/// worktree isn't cleaned up.
///
/// These run outside the sandbox on a tree the sub-agent wrote, so nothing it
/// wrote may decide what they execute: [`koda_git`] turns off hooks (a
/// relative `core.hooksPath` finds hooks inside the worktree, and
/// `--no-verify` only skips some), the fsmonitor and, for working-tree
/// commands, filter drivers. A project's own hooks, `post-checkout`
/// included, don't run here.
async fn git(dir: &Path, operation: Operation, args: &[&str]) -> std::io::Result<Output> {
    koda_git::tokio_command(dir, operation)
        .await?
        .args(args)
        .output()
        .await
}

// ── Trait ────────────────────────────────────────────────────────────────────

/// Workspace lifecycle: provision before a sub-agent starts, release after.
///
/// `slot_id` is supplied by the caller so providers can name their backing
/// storage deterministically (e.g. `~/.koda/worktrees/<slot_id>`).
#[async_trait]
pub trait WorkspaceProvider: Send + Sync {
    /// Provision a writable view for a new slot. Returns the path the
    /// slot should treat as its writable root.
    async fn provision(&self, slot_id: &str) -> Result<PathBuf>;

    /// Release on slot drop. Returns `Some(hint)` when there are unsaved
    /// changes worth surfacing to the user.
    async fn release(&self, slot_id: &str, path: &Path) -> Result<Option<String>>;
}

// ── CwdProvider ──────────────────────────────────────────────────────────────

/// No-op provider: hands back the project root unchanged. Suitable for:
///
/// - Read-only slots (plan/explore/verify personas)
/// - Trust-mode `Auto` on non-git projects
/// - Any scenario where copy-on-write isn't worth the latency
#[derive(Debug, Clone)]
pub struct CwdProvider {
    project_root: PathBuf,
}

impl CwdProvider {
    /// Construct a provider rooted at the given project directory.
    pub fn new(project_root: impl Into<PathBuf>) -> Self {
        Self {
            project_root: project_root.into(),
        }
    }
}

#[async_trait]
impl WorkspaceProvider for CwdProvider {
    async fn provision(&self, _slot_id: &str) -> Result<PathBuf> {
        Ok(self.project_root.clone())
    }

    async fn release(&self, _slot_id: &str, _path: &Path) -> Result<Option<String>> {
        Ok(None)
    }
}

// ── GitWorktreeProvider ───────────────────────────────────────────────────────

/// Isolated workspace via `git worktree add`.
///
/// Each slot gets its own branch (`koda/wt/<agent>-<short-id>`) and a
/// matching worktree directory at `<worktrees root>/agents/<repository
/// name>/<slot_id>`, the root being Koda's `worktrees` folder in its config
/// directory. Outside the repository, as Codex keeps its worktrees, so
/// nothing a repository commits (a symlinked `.koda`, say) decides where a
/// worktree, and the sub-agent's write access, goes.
///
/// ## Release behaviour
///
/// | Worktree state | Action                                               |
/// |----------------|------------------------------------------------------|
/// | Clean, no new commits | `git worktree remove --force`; delete ephemeral branch |
/// | Clean, with commits | `git worktree remove --force`; **keep branch**; return hint |
/// | Dirty          | `git add -A && git commit`; `git worktree remove --force`; **keep branch**; return hint |
/// | Can't tell or can't save | Leave the worktree where it is; return a hint naming it |
///
/// Release isn't bounded. A slow save can outlast the turn's five seconds after
/// a cancel, which drops it partway. The worktree then stays at the path
/// announced when it was provisioned, and git's own `worktree list` names it.
///
/// The branch is the permanent record of what the sub-agent did. Users
/// can inspect, merge, or discard it at their discretion:
///
/// ```text
/// Review:  git diff main...koda/wt/<agent>-<id>
/// Merge:   git merge koda/wt/<agent>-<id>
/// Discard: git branch -D koda/wt/<agent>-<id>
/// ```
///
/// ## Outside git
///
/// If `git` is not in `PATH` or the project is not a git repo, `provision`
/// fails. A caller picks this provider because it needs the isolation, so
/// handing back the project would quietly remove it.
#[derive(Debug, Clone)]
pub struct GitWorktreeProvider {
    project_root: PathBuf,
    worktrees_root: PathBuf,
    agent_name: String,
}

impl GitWorktreeProvider {
    /// Create a provider that will issue worktrees of `project_root` under
    /// `worktrees_root`, an absolute folder outside the project.
    ///
    /// `agent_name` is used for the human-readable branch prefix.
    pub fn new(
        project_root: impl Into<PathBuf>,
        worktrees_root: impl Into<PathBuf>,
        agent_name: impl Into<String>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            worktrees_root: worktrees_root.into(),
            agent_name: agent_name.into(),
        }
    }

    // ── helpers ──────────────────────────────────────────────────────────────

    /// Sanitise `agent_name` for use in a git branch segment.
    ///
    /// Git branch names can contain most characters but not spaces,
    /// `~`, `^`, `:`, `?`, `*`, `\`, `..`, or leading `-`. We replace
    /// anything outside `[a-zA-Z0-9._-]` with `-` and strip leading `-`.
    fn safe_agent(&self) -> String {
        let sanitised: String = self
            .agent_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let trimmed = sanitised.trim_matches('-');
        if trimmed.is_empty() {
            "agent".to_string()
        } else {
            // Cap at 30 chars so the full branch name stays reasonable.
            trimmed.chars().take(30).collect()
        }
    }

    /// Build the branch name for a given slot.
    fn branch_name(&self, slot_id: &str) -> String {
        let short = slot_id
            .char_indices()
            .nth(8)
            .and_then(|(i, _)| slot_id.get(..i))
            .unwrap_or(slot_id);
        format!("koda/wt/{}-{short}", self.safe_agent())
    }

    /// `true` when git is reachable and the project is inside a git repo.
    async fn is_git_repo(&self) -> bool {
        let Ok(out) = git(
            &self.project_root,
            Operation::Metadata,
            &["rev-parse", "--is-inside-work-tree"],
        )
        .await
        else {
            return false;
        };
        out.status.success()
    }

    /// Path of the worktree directory for a given slot.
    fn worktree_path(&self, slot_id: &str) -> PathBuf {
        let repository = self
            .project_root
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_else(|| "project".into());
        self.worktrees_root
            .join("agents")
            .join(repository)
            .join(slot_id)
    }

    /// Refuse a worktree `path` that doesn't resolve inside the worktrees
    /// root, as Codex checks a managed worktree's real path against its
    /// root before using or removing it.
    fn ensure_inside_root(&self, path: &Path) -> Result<()> {
        anyhow::ensure!(
            self.worktrees_root.is_absolute(),
            "the worktrees folder must be an absolute path: {}",
            self.worktrees_root.display()
        );
        std::fs::create_dir_all(&self.worktrees_root)
            .with_context(|| format!("can't create {}", self.worktrees_root.display()))?;
        let root = self.worktrees_root.canonicalize()?;
        // The nearest folder that exists, resolved: what's below it isn't
        // made yet, so can't lead elsewhere.
        let existing = path
            .ancestors()
            .find(|dir| dir.exists())
            .context("no part of the worktree path exists")?;
        let resolved = existing.canonicalize()?;
        anyhow::ensure!(
            resolved.starts_with(&root),
            "{} resolves to {}, outside {}; Koda won't make or remove a sub-agent's worktree there",
            path.display(),
            resolved.display(),
            root.display()
        );
        Ok(())
    }
}

#[async_trait]
impl WorkspaceProvider for GitWorktreeProvider {
    async fn provision(&self, slot_id: &str) -> Result<PathBuf> {
        // Reject slot_ids that could escape the worktrees directory.
        if slot_id.is_empty() || slot_id.contains('/') || slot_id.contains('\\') {
            anyhow::bail!("Invalid slot_id for worktree: {slot_id:?}");
        }

        if !self.is_git_repo().await {
            anyhow::bail!("{} is not a git repository", self.project_root.display());
        }

        let wt_path = self.worktree_path(slot_id);
        let branch = self.branch_name(slot_id);
        self.ensure_inside_root(&wt_path)?;

        // Reuse on resume (idempotent).
        if wt_path.exists() {
            tracing::debug!("Reusing existing worktree: {}", wt_path.display());
            return Ok(wt_path);
        }

        std::fs::create_dir_all(wt_path.parent().unwrap_or(&self.project_root))
            .context("Failed to create the worktrees folder")?;

        let out = git(
            &self.project_root,
            Operation::WorkingTree,
            &[
                "worktree",
                "add",
                "--no-checkout",
                "-b",
                &branch,
                &wt_path.to_string_lossy(),
                "HEAD",
            ],
        )
        .await
        .context("Failed to spawn git worktree add")?;

        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            anyhow::bail!("git worktree add failed: {stderr}");
        }
        // The files, by a command whose filters are looked up in the worktree:
        // its configuration can include more for it than the project's shows.
        let reset = [
            "--work-tree=.",
            "reset",
            "-q",
            "--hard",
            "--no-recurse-submodules",
        ];
        let out = git(&wt_path, Operation::WorkingTree, &reset)
            .await
            .context("Failed to spawn git reset")?;
        if !out.status.success() {
            // Half made, it would be taken for the helper's checkout next time.
            let path = wt_path.to_string_lossy();
            let remove = ["worktree", "remove", "--force", &path];
            let _ = git(&self.project_root, Operation::WorkingTree, &remove).await;
            let delete = ["branch", "-D", &branch];
            let _ = git(&self.project_root, Operation::WorkingTree, &delete).await;
            let stderr = String::from_utf8_lossy(&out.stderr);
            anyhow::bail!("git reset in the new worktree failed: {stderr}");
        }

        tracing::info!(
            "Provisioned worktree {} (branch {branch})",
            wt_path.display()
        );
        Ok(wt_path)
    }

    async fn release(&self, slot_id: &str, path: &Path) -> Result<Option<String>> {
        // Never remove the project itself.
        if path == self.project_root {
            return Ok(None);
        }

        if !path.exists() {
            return Ok(None);
        }

        let branch = self.branch_name(slot_id);

        // Removing a worktree is `--force`, so anything short of "clean" or
        // "saved" has to leave it where it is. A submodule's changes aren't
        // looked at, and `git add` would run what its configuration names.
        let root = path.to_path_buf();
        let submodules =
            tokio::task::spawn_blocking(move || koda_git::has_checked_out_submodules(&root));
        if submodules.await.unwrap_or(true) {
            return Ok(Some(
                self.kept_hint(path, "a submodule is checked out in it"),
            ));
        }
        let is_dirty = match self.has_changes(path).await {
            Ok(is_dirty) => is_dirty,
            Err(reason) => return Ok(Some(self.kept_hint(path, &reason))),
        };

        if is_dirty {
            // Auto-commit so the work is preserved on the branch.
            if let Err(reason) = self.save_changes(path).await {
                return Ok(Some(self.kept_hint(path, &reason)));
            }
        }

        // The sub-agent may have committed for itself, and removing the branch
        // would lose that, so a clean tree doesn't prove there's nothing to keep.
        let has_commits = match self.has_new_commits(&branch).await {
            Ok(has_commits) => has_commits,
            Err(reason) => return Ok(Some(self.kept_hint(path, &reason))),
        };

        if has_commits {
            // Remove the worktree dir but keep the branch.
            self.remove_worktree(path).await;

            let hint = format!(
                "🌿 Sub-agent '{}' left changes on branch {branch}\n\
                 Review:  git diff HEAD...{branch}\n\
                 Merge:   git merge {branch}\n\
                 Discard: git branch -D {branch}",
                self.agent_name
            );
            tracing::info!("Worktree committed to branch {branch}");
            return Ok(Some(hint));
        }

        // Nothing of its own — remove worktree and ephemeral branch.
        self.remove_worktree(path).await;
        let _ = git(
            &self.project_root,
            Operation::WorkingTree,
            &["branch", "-D", &branch],
        )
        .await;

        tracing::info!("Removed clean worktree for slot {slot_id}");
        Ok(None)
    }
}

impl GitWorktreeProvider {
    /// Whether the worktree holds anything to save.
    async fn has_changes(&self, path: &Path) -> std::result::Result<bool, String> {
        let args = [&["status", "--short"][..], &koda_git::STATUS_ARGS].concat();
        let status = git(path, Operation::WorkingTree, &args).await;
        let status = succeeded("git status", status)?;
        Ok(!String::from_utf8_lossy(&status.stdout).trim().is_empty())
    }

    /// Whether `branch` holds commits the project's `HEAD` doesn't.
    async fn has_new_commits(&self, branch: &str) -> std::result::Result<bool, String> {
        let commits = git(
            &self.project_root,
            Operation::Metadata,
            &["rev-list", "--max-count=1", &format!("HEAD..{branch}")],
        )
        .await;
        let commits = succeeded("git rev-list", commits)?;
        Ok(!commits.stdout.is_empty())
    }

    /// Commit everything in the worktree to its branch. This is Koda's own save
    /// point, so the project's signing doesn't get a say, and [`git`] has already
    /// turned off its hooks.
    async fn save_changes(&self, path: &Path) -> std::result::Result<(), String> {
        succeeded(
            "git add",
            git(path, Operation::WorkingTree, &["add", "-A"]).await,
        )?;
        let commit_msg = format!("koda: sub-agent '{}' changes", self.agent_name);
        let committed = git(
            path,
            Operation::WorkingTree,
            &[
                "-c",
                "user.name=koda",
                "-c",
                "user.email=koda@localhost",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                &commit_msg,
            ],
        )
        .await;
        succeeded("git commit", committed).map(|_| ())
    }

    /// What to tell the user about a worktree left in place.
    fn kept_hint(&self, path: &Path, reason: &str) -> String {
        tracing::warn!("Kept worktree {}: {reason}", path.display());
        let path = path.display();
        format!(
            "⚠️ Sub-agent '{}' left work that was not committed ({reason}). It's still in {path}\n\
             Save it there, then remove it: git worktree remove --force {path}",
            self.agent_name
        )
    }

    /// `git worktree remove --force` (its work is committed by now), and
    /// nothing else: a worktree git won't remove stays where it is, named in
    /// the log, as Codex removes only through git.
    async fn remove_worktree(&self, path: &Path) {
        if let Err(e) = self.ensure_inside_root(path) {
            tracing::warn!("Not removing worktree: {e:#}");
            return;
        }
        let out = git(
            &self.project_root,
            Operation::WorkingTree,
            &["worktree", "remove", "--force", &path.to_string_lossy()],
        )
        .await;
        match out {
            Ok(o) if o.status.success() => {}
            Ok(o) => tracing::warn!(
                "Kept worktree {}: git worktree remove failed ({})",
                path.display(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Err(e) => tracing::warn!(
                "Kept worktree {}: could not run git worktree remove ({e})",
                path.display()
            ),
        }
        // Its slot folder's parent is shared; leave it.
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::process::Command;

    // ── CwdProvider ──────────────────────────────────────────────────────────

    #[tokio::test]
    async fn cwd_provider_returns_root_unchanged() {
        let root = PathBuf::from("/tmp/some-project");
        let p = CwdProvider::new(&root);
        assert_eq!(p.provision("slot-1").await.unwrap(), root);
    }

    #[tokio::test]
    async fn cwd_provider_release_is_noop() {
        let p = CwdProvider::new("/tmp/x");
        assert!(
            p.release("slot-1", Path::new("/tmp/x"))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn cwd_provider_provision_is_idempotent() {
        let p = CwdProvider::new("/tmp/x");
        let a = p.provision("slot-1").await.unwrap();
        let b = p.provision("slot-1").await.unwrap();
        assert_eq!(a, b);
    }

    // ── GitWorktreeProvider helpers ───────────────────────────────────────────

    #[test]
    fn safe_agent_strips_bad_chars() {
        let p = GitWorktreeProvider::new("/tmp/proj", "/tmp/wt", "my agent/name!");
        // spaces, slashes, and punctuation become hyphens; trailing hyphens stripped
        assert_eq!(p.safe_agent(), "my-agent-name");
        // all-punctuation collapses to the fallback
        let p2 = GitWorktreeProvider::new("/tmp/proj", "/tmp/wt", "!!!");
        assert_eq!(p2.safe_agent(), "agent");
    }

    #[test]
    fn branch_name_is_readable() {
        let p = GitWorktreeProvider::new("/tmp/proj", "/tmp/wt", "refactor");
        let b = p.branch_name("abcdef1234567890");
        assert_eq!(b, "koda/wt/refactor-abcdef12");
    }

    #[test]
    fn invalid_slot_id_rejected() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let p = GitWorktreeProvider::new("/tmp/x", "/tmp/wt", "agent");
        rt.block_on(async {
            assert!(p.provision("").await.is_err());
            assert!(p.provision("foo/bar").await.is_err());
            assert!(p.provision("foo\\bar").await.is_err());
        });
    }

    // ── GitWorktreeProvider end-to-end (requires git in PATH) ────────────────

    /// A provider for `project`, its worktrees in a folder of their own
    /// outside it, kept alive by the returned guard.
    fn provider(project: &Path, agent: &str) -> (GitWorktreeProvider, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        (
            GitWorktreeProvider::new(project, root.path().join("worktrees"), agent),
            root,
        )
    }

    async fn init_repo(path: &Path) {
        for args in [
            vec!["init"],
            vec![
                "-c",
                "user.name=test",
                "-c",
                "user.email=t@t",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            Command::new("git")
                .args(&args)
                .current_dir(path)
                .output()
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn provision_in_git_repo() {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;

        let (p, _root) = provider(tmp.path(), "my-agent");
        let wt = p.provision("slot-001").await.unwrap();

        assert!(wt.exists());
        assert!(wt.ends_with("slot-001"));
        // Should have a git HEAD inside the worktree
        assert!(
            wt.join(".git").exists() || wt.join("HEAD").exists() || {
                // git ≥2.5 worktrees have a .git file (not dir) pointing at main
                std::fs::read_to_string(wt.join(".git"))
                    .map(|s| s.contains("gitdir"))
                    .unwrap_or(false)
            }
        );
    }

    /// The worktree goes outside the project, under the worktrees root, so a
    /// repository that commits `.koda` as a symlink decides nothing.
    #[tokio::test]
    async fn the_worktree_is_outside_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        init_repo(&project).await;
        std::os::unix::fs::symlink(&elsewhere, project.join(".koda")).unwrap();

        let (p, root) = provider(&project, "agent");
        let wt = p.provision("slot-out").await.unwrap();
        let root = root.path().canonicalize().unwrap();
        assert!(
            wt.canonicalize().unwrap().starts_with(&root),
            "{}",
            wt.display()
        );
        assert!(wt.ends_with("agents/project/slot-out"), "{}", wt.display());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// A worktrees folder that leads outside the root (a symlink planted
    /// there) is refused, for making and for removing.
    #[tokio::test]
    async fn a_worktree_path_that_leaves_the_root_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        init_repo(&project).await;
        let root = tmp.path().join("worktrees");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("agents")).unwrap();

        let p = GitWorktreeProvider::new(&project, &root, "agent");
        let err = p.provision("slot-link").await.unwrap_err();
        assert!(format!("{err:#}").contains("outside"), "{err:#}");
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);

        let target = elsewhere.join("project/slot-link");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), "x").unwrap();
        p.remove_worktree(&p.worktree_path("slot-link")).await;
        assert!(target.join("keep.txt").exists());
    }

    #[tokio::test]
    async fn provision_reuses_existing_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;

        let (p, _root) = provider(tmp.path(), "agent");
        let a = p.provision("slot-reuse").await.unwrap();
        let b = p.provision("slot-reuse").await.unwrap();
        assert_eq!(a, b);
    }

    #[tokio::test]
    async fn release_clean_worktree_removes_it() {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;

        let (p, _root) = provider(tmp.path(), "agent");
        let wt = p.provision("slot-clean").await.unwrap();
        assert!(wt.exists());

        let hint = p.release("slot-clean", &wt).await.unwrap();
        assert!(hint.is_none(), "clean worktree should leave no hint");
        assert!(!wt.exists(), "clean worktree dir should be removed");
    }

    #[tokio::test]
    async fn a_commit_the_sub_agent_made_keeps_its_branch() {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;

        let (p, _root) = provider(tmp.path(), "committer");
        let wt = p.provision("slot-commit").await.unwrap();
        std::fs::write(wt.join("done.txt"), "done").unwrap();
        for args in [
            &["add", "-A"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-m",
                "x",
            ][..],
        ] {
            let out = git(&wt, Operation::WorkingTree, args).await.unwrap();
            assert!(out.status.success(), "{out:?}");
        }

        let hint = p.release("slot-commit", &wt).await.unwrap();

        let branch = p.branch_name("slot-commit");
        let hint = hint.expect("committed work must be reported");
        assert!(hint.contains(&branch), "{hint}");
        assert!(!wt.exists(), "the branch holds the work now");
        let shown = git(
            tmp.path(),
            Operation::Metadata,
            &["show", &format!("{branch}:done.txt")],
        )
        .await
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&shown.stdout), "done");
    }

    #[tokio::test]
    async fn a_branch_with_nothing_new_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;

        let (p, _root) = provider(tmp.path(), "idle");
        let wt = p.provision("slot-idle").await.unwrap();
        assert!(p.release("slot-idle", &wt).await.unwrap().is_none());

        let branches = git(
            tmp.path(),
            Operation::Metadata,
            &["branch", "--list", &p.branch_name("slot-idle")],
        )
        .await
        .unwrap();
        assert!(branches.stdout.is_empty(), "{branches:?}");
    }

    #[tokio::test]
    async fn release_dirty_worktree_commits_and_hints() {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;

        let (p, _root) = provider(tmp.path(), "refactor");
        let wt = p.provision("slot-dirty").await.unwrap();

        // Write a file so the worktree is dirty.
        std::fs::write(wt.join("output.rs"), "// generated").unwrap();

        let hint = p.release("slot-dirty", &wt).await.unwrap();
        let hint = hint.expect("dirty release must return a hint");

        // Worktree dir is gone…
        assert!(!wt.exists(), "worktree dir should be removed after commit");
        // …but the branch exists and the hint is well-formed.
        let branch = "koda/wt/refactor-slot-dir"; // first 8 chars of "slot-dirty"
        assert!(hint.contains(branch), "{hint}");
        assert!(hint.contains("git diff HEAD"), "{hint}");
        assert!(hint.contains("git merge"), "{hint}");
    }

    /// A provisioned worktree holding uncommitted work.
    /// The second guard keeps the worktrees folder.
    async fn dirty_worktree() -> (
        tempfile::TempDir,
        GitWorktreeProvider,
        PathBuf,
        tempfile::TempDir,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;
        let (provider, root) = provider(tmp.path(), "refactor");
        let worktree = provider.provision("slot-dirty").await.unwrap();
        std::fs::write(worktree.join("output.rs"), "// generated").unwrap();
        (tmp, provider, worktree, root)
    }

    /// The work is still on disk, and the hint says where, not that it's saved.
    fn assert_kept(worktree: &Path, hint: Option<String>) {
        let hint = hint.expect("a kept worktree must say so");
        assert!(worktree.join("output.rs").exists(), "work lost: {hint}");
        assert!(hint.contains(&worktree.display().to_string()), "{hint}");
        assert!(hint.contains("not committed"), "{hint}");
        assert!(!hint.contains("git merge"), "{hint}");
    }

    /// The work really is on the branch the hint names.
    async fn assert_saved(repo: &Path) {
        let shown = Command::new("git")
            .args(["show", "koda/wt/refactor-slot-dir:output.rs"])
            .current_dir(repo)
            .output()
            .await
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        assert_eq!(shown.stdout, b"// generated");
    }

    #[tokio::test]
    async fn a_failed_commit_keeps_the_worktree() {
        let (tmp, provider, worktree, _root) = dirty_worktree().await;
        // Git can't move the branch while its ref is locked.
        let lock = tmp
            .path()
            .join(".git/refs/heads/koda/wt/refactor-slot-dir.lock");
        std::fs::write(&lock, "").unwrap();

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();
        assert_kept(&worktree, hint);

        // Nothing was lost, so the next release can still save it.
        std::fs::remove_file(&lock).unwrap();
        let hint = provider.release("slot-dirty", &worktree).await.unwrap();
        assert!(hint.unwrap().contains("git merge"));
        assert!(!worktree.exists());
        assert_saved(tmp.path()).await;
    }

    #[tokio::test]
    async fn a_failed_add_keeps_the_worktree() {
        let (tmp, provider, worktree, _root) = dirty_worktree().await;
        let git_dir = tmp.path().join(".git/worktrees/slot-dirty");
        std::fs::write(git_dir.join("index.lock"), "").unwrap();

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();
        assert_kept(&worktree, hint);
    }

    #[tokio::test]
    async fn a_failed_status_keeps_the_worktree() {
        let (_tmp, provider, worktree, _root) = dirty_worktree().await;
        // Reading as "clean" here would force-remove the work.
        std::fs::write(worktree.join(".git"), "not a pointer").unwrap();

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();
        assert_kept(&worktree, hint);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hooks_and_signing_cannot_refuse_the_save() {
        use std::os::unix::fs::PermissionsExt as _;

        let (tmp, provider, worktree, _root) = dirty_worktree().await;
        let hook = tmp.path().join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        for setting in [["commit.gpgsign", "true"], ["gpg.program", "/no/such/gpg"]] {
            Command::new("git")
                .arg("config")
                .args(setting)
                .current_dir(tmp.path())
                .output()
                .await
                .unwrap();
        }

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();
        assert!(hint.unwrap().contains("git merge"));
        assert!(!worktree.exists());
        assert_saved(tmp.path()).await;
    }

    /// An executable script that leaves `canary` behind if anything runs it.
    #[cfg(unix)]
    fn canary_script(path: &Path, canary: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\ntouch {}\n", canary.display())).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    async fn git_ok(dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .await
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_relative_hooks_path_runs_nothing_koda_does() {
        let outside = tempfile::tempdir().unwrap();
        let canary = outside.path().join("hook-ran");
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;
        git_ok(tmp.path(), &["config", "core.hooksPath", ".githooks"]).await;
        canary_script(&tmp.path().join(".githooks/post-checkout"), &canary);
        git_ok(tmp.path(), &["add", "-A"]).await;
        git_ok(tmp.path(), &["commit", "--no-verify", "-m", "hooks"]).await;
        std::fs::remove_file(tmp.path().join(".githooks/post-checkout")).unwrap();
        git_ok(tmp.path(), &["checkout", "--", ".githooks"]).await;
        assert!(canary.exists(), "git ran no post-checkout hook here");
        std::fs::remove_file(&canary).unwrap();

        let (provider, _root) = provider(tmp.path(), "refactor");
        let worktree = provider.provision("slot-dirty").await.unwrap();
        assert!(!canary.exists(), "provisioning ran a hook");

        // The hooks a child can write, in its own worktree.
        for hook in ["prepare-commit-msg", "post-commit"] {
            canary_script(&worktree.join(".githooks").join(hook), &canary);
        }
        std::fs::write(worktree.join("output.rs"), "// generated").unwrap();
        // `--no-verify` doesn't stop these, so that alone wouldn't be enough.
        git_ok(
            &worktree,
            &["commit", "--allow-empty", "--no-verify", "-m", "control"],
        )
        .await;
        assert!(canary.exists(), "git ran no commit hook here");
        std::fs::remove_file(&canary).unwrap();

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();

        assert!(!canary.exists(), "release ran a hook");
        assert!(hint.unwrap().contains("git merge"));
        assert_saved(tmp.path()).await;
    }

    /// A filter named in a file the repository includes only for a worktree,
    /// which the project's own lookup doesn't see: provisioning runs none.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_filter_included_for_worktrees_runs_nothing_koda_does() {
        let outside = tempfile::tempdir().unwrap();
        let canary = outside.path().join("filter-ran");
        let script = outside.path().join("filter");
        canary_script(&script, &canary);
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;
        std::fs::write(tmp.path().join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
        git_ok(tmp.path(), &["add", "."]).await;
        git_ok(tmp.path(), &["commit", "-q", "-m", "files"]).await;
        let included = outside.path().join("inc");
        let filter = format!("[filter \"x\"]\n\tsmudge = {}\n", script.display());
        std::fs::write(&included, filter).unwrap();
        let condition = "includeIf.gitdir:**/.git/worktrees/**.path";
        git_ok(
            tmp.path(),
            &["config", condition, included.to_str().unwrap()],
        )
        .await;
        let control = outside.path().join("control");
        let control = [
            "worktree",
            "add",
            "-q",
            "--detach",
            control.to_str().unwrap(),
        ];
        git_ok(tmp.path(), &control).await;
        assert!(canary.exists(), "git ran no filter here");
        std::fs::remove_file(&canary).unwrap();

        let (provider, _root) = provider(tmp.path(), "refactor");
        let worktree = provider.provision("slot-x").await.unwrap();

        assert!(worktree.join("a.txt").exists());
        assert!(!canary.exists(), "provisioning ran the filter");
    }

    /// With `submodule.recurse` and `submodule.propagateBranches`, git would make
    /// the worktree's branch in each submodule too, with what its configuration
    /// names; Koda's stays out of them.
    #[cfg(unix)]
    #[tokio::test]
    async fn provisioning_makes_no_branch_in_a_submodule() {
        let outside = tempfile::tempdir().unwrap();
        let inner = outside.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        init_repo(&inner).await;
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path()).await;
        let source = inner.to_str().unwrap();
        let add = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source,
            "sub",
        ];
        git_ok(tmp.path(), &add).await;
        git_ok(tmp.path(), &["commit", "-q", "-m", "sub"]).await;
        git_ok(tmp.path(), &["config", "submodule.recurse", "true"]).await;
        git_ok(
            tmp.path(),
            &["config", "submodule.propagateBranches", "true"],
        )
        .await;
        assert!(
            koda_git::worktree::has_changes(tmp.path()).unwrap(),
            "a submodule counts"
        );

        let (provider, _root) = provider(tmp.path(), "refactor");
        provider.provision("slot-x").await.unwrap();

        let branches = Command::new("git")
            .args(["branch", "--list", "koda/*"])
            .current_dir(tmp.path().join("sub"))
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&branches.stdout), "");
    }

    /// A submodule the sub-agent checked out has its own configuration, which
    /// `git add` would follow; the worktree is kept, unsaved, instead.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_checked_out_submodule_keeps_the_worktree_unsaved() {
        let outside = tempfile::tempdir().unwrap();
        let canary = outside.path().join("filter-ran");
        let script = outside.path().join("filter");
        canary_script(&script, &canary);
        let inner = outside.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        init_repo(&inner).await;
        std::fs::write(inner.join("b.txt"), "one").unwrap();
        git_ok(&inner, &["add", "b.txt"]).await;
        git_ok(&inner, &["commit", "-q", "-m", "b"]).await;
        let (_tmp, provider, worktree, _root) = dirty_worktree().await;
        let source = inner.to_str().unwrap();
        let add = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source,
            "sub",
        ];
        git_ok(&worktree, &add).await;
        let sub = worktree.join("sub");
        let clean = script.to_str().unwrap();
        git_ok(&sub, &["config", "filter.evil.clean", clean]).await;
        std::fs::write(sub.join(".gitattributes"), "* filter=evil\n").unwrap();
        std::fs::write(sub.join("b.txt"), "two").unwrap();
        // The control: plain git runs the submodule's filter.
        git_ok(&worktree, &["add", "-A"]).await;
        assert!(canary.exists(), "git ran no filter here");
        std::fs::remove_file(&canary).unwrap();

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();

        assert!(!canary.exists(), "release ran the submodule's filter");
        assert_kept(&worktree, hint);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_planted_fsmonitor_runs_nothing_koda_does() {
        let outside = tempfile::tempdir().unwrap();
        let canary = outside.path().join("fsmonitor-ran");
        let script = outside.path().join("fsmonitor");
        canary_script(&script, &canary);
        let (tmp, provider, worktree, _root) = dirty_worktree().await;
        git_ok(tmp.path(), &["config", "extensions.worktreeConfig", "true"]).await;
        std::fs::write(
            tmp.path().join(".git/worktrees/slot-dirty/config.worktree"),
            format!("[core]\n\tfsmonitor = {}\n", script.display()),
        )
        .unwrap();
        git_ok(&worktree, &["status"]).await;
        assert!(canary.exists(), "git ran no fsmonitor here");
        std::fs::remove_file(&canary).unwrap();

        let hint = provider.release("slot-dirty", &worktree).await.unwrap();

        assert!(!canary.exists(), "release ran the fsmonitor");
        assert!(hint.unwrap().contains("git merge"));
        assert_saved(tmp.path()).await;
    }

    #[tokio::test]
    async fn outside_git_provision_fails_rather_than_share_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let (p, _root) = provider(tmp.path(), "agent");
        let refused = p.provision("slot-x").await.unwrap_err();
        assert!(
            refused.to_string().contains("not a git repository"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn release_of_the_project_itself_is_a_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let (p, _root) = provider(tmp.path(), "agent");
        let hint = p.release("slot-x", tmp.path()).await.unwrap();
        assert!(hint.is_none());
    }
}
