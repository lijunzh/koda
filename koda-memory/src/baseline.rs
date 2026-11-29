//! The memory folder's baseline: what the folder held when the last
//! consolidation succeeded, kept so the next one can be given exactly
//! what changed since. Codex keeps the same thing the same way
//! (`codex-rs/git-utils/src/baseline.rs`): a git repository in the folder
//! with one commit and no history, made anew after every success. It is
//! not a record of memory and can't bring anything back. The design is
//! Codex's (at 065e18b040, Apache-2.0; see NOTICE); the code is Koda's,
//! over the `git` command.
//!
//! - **[`diff`]** compares the folder with the baseline: the files added,
//!   changed and deleted, and a unified diff. No difference means there is
//!   nothing to consolidate.
//! - **[`reset`]** makes the folder as it is the new baseline, after a
//!   consolidation whose result was checked.
//! - **[`ensure`]** keeps a baseline that can be used and replaces any
//!   other with an **empty** one, so every file in the folder shows as
//!   added and is looked at again.
//!
//! **An interrupted reset is never trusted.** A baseline counts only with
//! its version marker, a file in `.git`. The marker is removed before the
//! old baseline is, and written after the new one is complete, so
//! whatever a crash leaves between the two has no marker, and the next
//! run starts from an empty baseline. A `.git` that is a file or a link,
//! or whose `HEAD` can't be read, is replaced the same way.
//!
//! Where Codex builds its commit with a git library, Koda runs `git`,
//! through [`koda_git`]: hooks, an fsmonitor and filter drivers are off,
//! and every command names the folder's own `.git` and work tree, so git
//! never goes looking for a repository above the folder (a home folder
//! under version control, say). The user's global ignore file is not
//! read: the baseline holds what is in the folder. A file over 10 MiB is
//! left out, as Codex leaves it, and a baseline that holds one that has
//! since grown past that is replaced by an empty one.
//!
//! Every call here runs under the folder's workspace lock
//! ([`crate::consolidation::WorkspaceLock`]), its only caller's, so the
//! baseline needs no lock of its own; Codex's has one because its memory
//! imports use the baseline too.
//!
//! Blocking: call it off the async runtime's threads.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The baseline's version marker, in `.git`.
const VERSION_FILE: &str = "koda-baseline-version";

/// What the marker holds.
const VERSION: &[u8] = b"1\n";

/// A file larger than this is left out of the baseline: Codex's bound.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// The index a diff is built in, in `.git`, so the baseline's own stays
/// as the reset left it.
const DIFF_INDEX: &str = "koda-diff-index";

/// One file that differs from the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// `A` added, `M` changed, `D` deleted, as git says it.
    pub status: char,
    /// The file, relative to the folder.
    pub path: String,
}

/// How the folder differs from its baseline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BaselineDiff {
    /// The files that differ.
    pub changes: Vec<Change>,
    /// The differences as a unified diff.
    pub unified_diff: String,
}

impl BaselineDiff {
    /// Whether anything differs.
    pub fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }
}

/// A git command on the folder's own repository and nothing else.
fn git(root: &Path) -> Result<Command> {
    let mut command = koda_git::command(root, koda_git::Operation::WorkingTree)
        .context("couldn't run git, which the memory baseline needs")?;
    command
        .arg("--git-dir")
        .arg(root.join(".git"))
        .arg("--work-tree")
        .arg(root)
        // What is in the folder, whatever the user's own git ignores or
        // rewrites.
        .args(["-c", "core.excludesFile="])
        .args(["-c", "core.autocrlf=false"])
        .args(["-c", "core.quotePath=false"])
        .args(["-c", "core.fileMode=false"])
        .args(["-c", "advice.detachedHead=false"]);
    Ok(command)
}

/// Run `command`, and return what it printed. An error says what git
/// said.
fn run(mut command: Command, what: &str) -> Result<String> {
    let output = command
        .output()
        .with_context(|| format!("couldn't run git to {what}"))?;
    if !output.status.success() {
        bail!(
            "git couldn't {what}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether the folder has a baseline that can be used: a real `.git`
/// folder with the marker, whose one commit can be read.
fn usable(root: &Path) -> bool {
    let git_dir = root.join(".git");
    let real_folder = std::fs::symlink_metadata(&git_dir).is_ok_and(|meta| meta.is_dir());
    if !real_folder || std::fs::read(git_dir.join(VERSION_FILE)).ok().as_deref() != Some(VERSION) {
        return false;
    }
    git(root).is_ok_and(|mut command| {
        command.args(["rev-parse", "--verify", "--quiet", "HEAD^{tree}"]);
        command.output().is_ok_and(|output| output.status.success())
    })
}

/// Remove whatever is at `.git`. The marker goes first: a removal cut
/// short must not leave a baseline that looks whole.
fn discard(root: &Path) -> Result<()> {
    let git_dir = root.join(".git");
    match std::fs::symlink_metadata(&git_dir) {
        Ok(meta) if meta.is_dir() => {
            match std::fs::remove_file(git_dir.join(VERSION_FILE)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            std::fs::remove_dir_all(&git_dir)?;
        }
        Ok(_) => std::fs::remove_file(&git_dir)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// The files in the folder too large for the baseline, as pathspecs that
/// leave them out, and their paths relative to the folder.
fn oversized(root: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let mut paths = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if entry.file_name() != ".git" {
                    folders.push(entry.path());
                }
            } else if kind.is_file() && entry.metadata()?.len() > MAX_FILE_BYTES {
                let path: PathBuf = entry.path();
                if let Ok(relative) = path.strip_prefix(root) {
                    paths.push(relative.to_string_lossy().into_owned());
                }
            }
        }
    }
    let specs = paths
        .iter()
        .map(|path| format!(":(exclude,literal){path}"))
        .collect();
    Ok((specs, paths))
}

/// Stage everything in the folder but the files too large, into the
/// index `command` names.
fn stage(mut command: Command, excluded: &[String]) -> Result<()> {
    command.args(["add", "--all", "--force", "--", "."]);
    command.args(excluded);
    run(command, "read the memory folder").map(|_| ())
}

/// What a new baseline holds.
enum Contents {
    /// Nothing: every file in the folder is then an addition.
    Empty,
    /// The folder as it is.
    Current,
}

fn reset_to(root: &Path, contents: Contents) -> Result<()> {
    discard(root)?;
    let mut init = git(root)?;
    init.args(["init", "--quiet"]);
    run(init, "start the memory baseline")?;
    if matches!(contents, Contents::Current) {
        let (excluded, _) = oversized(root)?;
        stage(git(root)?, &excluded)?;
    }
    let mut commit = git(root)?;
    commit
        .args(["-c", "user.name=Koda", "-c", "user.email=koda@localhost"])
        .args(["-c", "commit.gpgSign=false"])
        .args(["commit", "--quiet", "--allow-empty", "--no-verify"])
        .args(["--message", "Koda memory baseline"]);
    run(commit, "record the memory baseline")?;
    // Last: only a baseline that is complete is marked.
    std::fs::write(root.join(".git").join(VERSION_FILE), VERSION)?;
    Ok(())
}

/// Keep the folder's baseline if it can be used; otherwise replace it
/// with an empty one, so everything in the folder is looked at again.
pub fn ensure(root: &Path) -> Result<()> {
    if usable(root) {
        return Ok(());
    }
    reset_to(root, Contents::Empty)
}

/// Make the folder as it is the baseline.
pub fn reset(root: &Path) -> Result<()> {
    reset_to(root, Contents::Current)
}

/// How the folder differs from its baseline. A baseline that can't be
/// used is replaced by an empty one first ([`ensure`]).
pub fn diff(root: &Path) -> Result<BaselineDiff> {
    ensure(root)?;
    let (excluded, large) = oversized(root)?;
    // A file the baseline holds that has grown too large can't be
    // compared: start from an empty baseline, as Codex does.
    if !large.is_empty() {
        let mut tracked = git(root)?;
        tracked.args(["ls-tree", "-r", "--name-only", "-z", "HEAD"]);
        let tracked = run(tracked, "list the memory baseline")?;
        if tracked
            .split('\0')
            .any(|path| large.iter().any(|l| l == path))
        {
            reset_to(root, Contents::Empty)?;
        }
    }
    let index = root.join(".git").join(DIFF_INDEX);
    let _ = std::fs::remove_file(&index);
    let with_index = |args: &[&str]| -> Result<Command> {
        let mut command = git(root)?;
        command.env("GIT_INDEX_FILE", &index).args(args);
        Ok(command)
    };
    let staged = stage(with_index(&[])?, &excluded);
    let compared = staged.and_then(|()| {
        let names = run(
            with_index(&[
                "diff",
                "--cached",
                "--no-renames",
                "--name-status",
                "-z",
                "HEAD",
            ])?,
            "compare the memory folder with its baseline",
        )?;
        let mut command = with_index(&["diff", "--cached", "--no-renames", "--no-color"])?;
        command.args(koda_git::DIFF_ARGS).arg("HEAD");
        let unified_diff = run(command, "compare the memory folder with its baseline")?;
        // `-z`: a status, a NUL, a path, a NUL.
        let mut fields = names.split('\0');
        let mut changes = Vec::new();
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            let Some(status) = status.chars().next() else {
                continue;
            };
            changes.push(Change {
                // A change of a file's kind is a change.
                status: if status == 'T' { 'M' } else { status },
                path: path.to_string(),
            });
        }
        Ok(BaselineDiff {
            changes,
            unified_diff,
        })
    });
    let _ = std::fs::remove_file(&index);
    compared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("memories_v2");
        std::fs::create_dir_all(root.join("session_summaries")).unwrap();
        (dir, root)
    }

    fn changed(root: &Path) -> Vec<(char, String)> {
        let diff = diff(root).unwrap();
        diff.changes
            .into_iter()
            .map(|change| (change.status, change.path))
            .collect()
    }

    /// A folder with no baseline is all additions; once it is the
    /// baseline nothing differs; then an added, a changed and a deleted
    /// file each show, with the changed lines in the diff.
    #[test]
    fn the_diff_is_what_changed_since_the_last_reset() {
        let (_dir, root) = folder();
        std::fs::write(root.join("memory_summary.md"), "v1\nold line\n").unwrap();
        std::fs::write(root.join("session_summaries/a.md"), "about a\n").unwrap();
        std::fs::write(root.join("session_summaries/b.md"), "about b\n").unwrap();
        assert_eq!(
            changed(&root),
            [
                ('A', "memory_summary.md".to_string()),
                ('A', "session_summaries/a.md".to_string()),
                ('A', "session_summaries/b.md".to_string()),
            ]
        );
        reset(&root).unwrap();
        assert_eq!(diff(&root).unwrap(), BaselineDiff::default());
        assert!(!diff(&root).unwrap().has_changes());

        std::fs::write(root.join("memory_summary.md"), "v1\nnew line\n").unwrap();
        std::fs::remove_file(root.join("session_summaries/a.md")).unwrap();
        std::fs::write(root.join("session_summaries/c.md"), "about c\n").unwrap();
        let diff = diff(&root).unwrap();
        let changes: Vec<(char, &str)> = diff
            .changes
            .iter()
            .map(|change| (change.status, change.path.as_str()))
            .collect();
        assert_eq!(
            changes,
            [
                ('M', "memory_summary.md"),
                ('D', "session_summaries/a.md"),
                ('A', "session_summaries/c.md"),
            ]
        );
        for line in ["-old line", "+new line", "-about a", "+about c"] {
            assert!(
                diff.unified_diff.contains(line),
                "{line}: {}",
                diff.unified_diff
            );
        }
        // Comparing leaves the baseline as it was.
        assert_eq!(changed(&root).len(), 3);
        assert!(!root.join(".git").join(DIFF_INDEX).exists());
    }

    /// A baseline is trusted only whole. One whose marker is missing (a
    /// reset cut short), a `.git` that is a file or holds no commit, or a
    /// marker of another version: each is replaced by an empty baseline,
    /// so every file is an addition again.
    #[test]
    fn a_baseline_that_is_not_whole_is_replaced_by_an_empty_one() {
        let (_dir, root) = folder();
        let file = root.join("session_summaries/a.md");
        std::fs::write(&file, "about a\n").unwrap();
        let all_added = [('A', "session_summaries/a.md".to_string())];
        let marker = root.join(".git").join(VERSION_FILE);

        reset(&root).unwrap();
        assert!(changed(&root).is_empty());
        // A reset that stopped after its commit and before its marker.
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(changed(&root), all_added);
        assert_eq!(
            std::fs::read(&marker).unwrap(),
            VERSION,
            "an empty baseline, marked"
        );

        reset(&root).unwrap();
        std::fs::write(&marker, "0\n").unwrap();
        assert_eq!(changed(&root), all_added, "another version's baseline");

        reset(&root).unwrap();
        std::fs::remove_dir_all(root.join(".git/refs")).unwrap();
        std::fs::remove_file(root.join(".git/HEAD")).unwrap();
        assert_eq!(changed(&root), all_added, "no commit to read");

        discard(&root).unwrap();
        std::fs::write(root.join(".git"), "gitdir: /somewhere/else\n").unwrap();
        assert_eq!(changed(&root), all_added, "a .git that is a file");
        assert!(root.join(".git").is_dir());

        // And a usable one is kept as it is.
        reset(&root).unwrap();
        ensure(&root).unwrap();
        assert!(changed(&root).is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "about a\n");
    }

    /// The folder's baseline is its own: a repository above the folder is
    /// neither read nor written, whatever state the folder's is in.
    #[test]
    fn a_repository_above_the_folder_is_left_alone() {
        let (dir, root) = folder();
        let parent = dir.path();
        let outer = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(parent)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgSign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        outer(&["init", "--quiet"]);
        std::fs::write(parent.join("outer.txt"), "outer\n").unwrap();
        outer(&["add", "outer.txt"]);
        outer(&["commit", "--quiet", "--message", "outer"]);
        let head = outer(&["rev-parse", "HEAD"]);
        let status = outer(&["status", "--porcelain", "--untracked-files=no"]);

        std::fs::write(root.join("memory_summary.md"), "v1\n").unwrap();
        assert_eq!(changed(&root), [('A', "memory_summary.md".to_string())]);
        reset(&root).unwrap();
        assert!(changed(&root).is_empty());
        discard(&root).unwrap();
        assert_eq!(changed(&root).len(), 1);

        assert_eq!(outer(&["rev-parse", "HEAD"]), head);
        assert_eq!(
            outer(&["status", "--porcelain", "--untracked-files=no"]),
            status,
            "nothing staged or changed above"
        );
    }
}
