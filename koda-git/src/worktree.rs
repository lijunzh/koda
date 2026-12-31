//! Managed worktrees, as Codex makes them (`codex-rs/worktree`): a thread
//! in a checkout of its own, outside the repository, so nothing a
//! repository commits (a symlinked folder, say) decides where it goes.
//!
//! - **Where:** `<root>/<4 hex>/<repository name>`, `root` being Koda's
//!   `worktrees` folder in its config directory. The bucket keeps two
//!   checkouts of one repository apart. On macOS the root holds a
//!   `.metadata_never_index` file, so Spotlight leaves the copies alone.
//! - **What:** the source's `HEAD`, detached (no branch is made). Git adds
//!   the worktree without checking files out; Koda pins `core.worktree` in
//!   the new worktree's own config, then checks the files out with every
//!   filter turned off ([`crate::Operation::WorkingTree`]).
//! - **Whose:** the thread that runs in it is recorded in the worktree's
//!   git metadata (`koda-session.json`), as Codex records its thread; a
//!   fork working in it takes it over when that thread is archived or
//!   deleted ([`hand_over`]).
//! - **Removal** is the user's: `git worktree remove <path>`, which refuses
//!   a checkout with changes, or archiving the last thread working in it,
//!   which also refuses one whose commits are on no branch
//!   ([`commits_on_no_branch`]).

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::{Operation, command};

/// A worktree Koda made for a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktree {
    /// The checkout.
    pub root: PathBuf,
    /// Where the thread works: the source's folder, inside the checkout.
    pub cwd: PathBuf,
    /// The repository it came from.
    pub source_root: PathBuf,
    /// The commit it starts at.
    pub head_sha: String,
}

/// The file in a worktree's git metadata that names its thread.
const OWNER_FILE: &str = "koda-session.json";

/// Held while `git worktree add` runs, so Koda's worktrees made at the
/// same time (`koda exec fork --worktree` runs started side by side) are
/// added one at a time. Every worktree of a repository has its folder's
/// name, so git names their admin folders in `.git/worktrees/` `proj`,
/// `proj1`, … as it adds them, and two adds at once can trip over each
/// other's half-written entry ("failed to read
/// .git/worktrees/proj1/commondir"), about 3 times in 200 when 4 run at
/// once. A lock file in `root`, Koda's worktrees folder, released when the
/// returned file drops. Codex's `create` takes no lock.
pub fn adding_lock(root: &Path) -> io::Result<std::fs::File> {
    std::fs::create_dir_all(root)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".adding.lock"))?;
    file.lock()?;
    Ok(file)
}

/// Make a worktree of the repository `source_cwd` is in, at its `HEAD`,
/// under `root`, as Codex's `WorktreeManager::create` does.
pub fn create(root: &Path, source_cwd: &Path) -> io::Result<ManagedWorktree> {
    if !root.is_absolute() {
        return Err(io::Error::other(
            "the worktree folder must be an absolute path",
        ));
    }
    std::fs::create_dir_all(root)?;
    let root = &root.canonicalize()?;
    let source_cwd = source_cwd.canonicalize()?;
    let source_root = PathBuf::from(stdout(
        &source_cwd,
        Operation::Metadata,
        ["rev-parse", "--show-toplevel"],
    )?)
    .canonicalize()?;
    let relative = source_cwd
        .strip_prefix(&source_root)
        .map_err(|_| io::Error::other("the folder is outside its repository"))?
        .to_path_buf();
    let name = source_root
        .file_name()
        .ok_or_else(|| io::Error::other("the repository's folder has no name"))?
        .to_os_string();
    let head_sha = stdout(
        &source_root,
        Operation::Metadata,
        ["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"],
    )
    .map_err(|e| io::Error::other(format!("the repository has no commit to start from: {e}")))?;

    let checkout = allocate(root, &name)?;
    let added = adding_lock(root).and_then(|_lock| {
        run(
            &source_root,
            Operation::WorkingTree,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--detach"),
                OsStr::new("--no-checkout"),
                checkout.as_os_str(),
                OsStr::new(&head_sha),
            ],
        )
    });
    if let Err(e) = added {
        remove_empty_bucket(&checkout);
        return Err(e);
    }
    // Only the new worktree's config: the source's settings stay as they
    // are, and `core.worktree` holds the files where they belong even when
    // per-worktree config is off.
    let populated = stdout(
        &checkout,
        Operation::Metadata,
        [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "config.worktree",
        ],
    )
    .and_then(|config| {
        run(
            &checkout,
            Operation::Metadata,
            [
                OsStr::new("config"),
                OsStr::new("--file"),
                OsStr::new(&config),
                OsStr::new("core.worktree"),
                checkout.as_os_str(),
            ],
        )?;
        run(
            &checkout,
            Operation::WorkingTree,
            [
                OsStr::new("--work-tree=."),
                OsStr::new("reset"),
                OsStr::new("--hard"),
                OsStr::new("--no-recurse-submodules"),
                OsStr::new(&head_sha),
            ],
        )
    });
    if let Err(e) = populated {
        roll_back(&source_root, &checkout);
        return Err(e);
    }
    let cwd = join_within(&checkout, &relative);
    let inside = cwd
        .canonicalize()
        .is_ok_and(|cwd| cwd.is_dir() && cwd.starts_with(&checkout));
    if !inside {
        roll_back(&source_root, &checkout);
        return Err(io::Error::other(format!(
            "{} isn't in the commit the worktree starts at",
            relative.display()
        )));
    }
    Ok(ManagedWorktree {
        root: checkout,
        cwd,
        source_root,
        head_sha,
    })
}

/// Record `thread_id` as the thread working in `checkout`. Binding the
/// same thread again changes nothing; another thread's record stays.
pub fn bind_thread(checkout: &Path, thread_id: &str) -> io::Result<()> {
    if thread_id.is_empty() {
        return Err(io::Error::other("no thread id to record"));
    }
    let path = owner_path(checkout)?;
    if let Some(existing) = owner(checkout)? {
        return if existing == thread_id {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "the worktree already belongs to thread {existing}"
            )))
        };
    }
    let record = serde_json::json!({ "version": 1, "ownerSessionId": thread_id });
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    io::Write::write_all(&mut file, record.to_string().as_bytes())
}

/// Record `to` in place of `from` as the thread working in `checkout`,
/// for a worktree another thread goes on using when `from` is archived or
/// deleted: whoever archives the last of them removes it. Refused unless
/// `from` is the thread recorded. The record is replaced whole, by a
/// rename, so a reader sees one owner or the other.
pub fn hand_over(checkout: &Path, from: &str, to: &str) -> io::Result<()> {
    if to.is_empty() {
        return Err(io::Error::other("no thread id to record"));
    }
    match owner(checkout)? {
        Some(existing) if existing == from => {}
        Some(existing) => {
            return Err(io::Error::other(format!(
                "the worktree belongs to thread {existing}, not {from}"
            )));
        }
        None => return Err(io::Error::other("the worktree has no thread recorded")),
    }
    let path = owner_path(checkout)?;
    let next = path.with_extension("json.next");
    let record = serde_json::json!({ "version": 1, "ownerSessionId": to });
    std::fs::write(&next, record.to_string())?;
    std::fs::rename(&next, &path)
}

/// The thread recorded for `checkout`, if any.
pub fn owner(checkout: &Path) -> io::Result<Option<String>> {
    let path = owner_path(checkout)?;
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let record: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
    match (
        record["version"].as_u64(),
        record["ownerSessionId"].as_str(),
    ) {
        (Some(1), Some(id)) if !id.is_empty() => Ok(Some(id.to_string())),
        _ => Err(io::Error::other(format!(
            "{} isn't a thread record",
            path.display()
        ))),
    }
}

/// The managed worktree `folder` is in, when it is one Koda made under
/// `root` (its worktrees folder) for thread `thread_id`, as the record
/// in its git metadata says: what [`remove`] takes. `None` for any other
/// folder, a checkout of the user's own among them.
pub fn of_thread(root: &Path, folder: &Path, thread_id: &str) -> Option<ManagedWorktree> {
    let root = root.canonicalize().ok()?;
    let folder = folder.canonicalize().ok()?;
    if !folder.starts_with(&root) {
        return None;
    }
    let checkout = PathBuf::from(
        stdout(
            &folder,
            Operation::Metadata,
            ["rev-parse", "--show-toplevel"],
        )
        .ok()?,
    )
    .canonicalize()
    .ok()?;
    if !checkout.starts_with(&root) || owner(&checkout).ok()?.as_deref() != Some(thread_id) {
        return None;
    }
    // The repository it was added from: its common git folder's parent.
    let common = stdout(
        &checkout,
        Operation::Metadata,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    let source_root = PathBuf::from(common).parent()?.canonicalize().ok()?;
    let head_sha = stdout(&checkout, Operation::Metadata, ["rev-parse", "HEAD"]).ok()?;
    Some(ManagedWorktree {
        root: checkout,
        cwd: folder,
        source_root,
        head_sha,
    })
}

/// `folder/within`, and `folder` itself when `within` is empty: `join` would
/// leave a slash at its end, and lists compare folders as text.
pub fn join_within(folder: &Path, within: &Path) -> PathBuf {
    if within.as_os_str().is_empty() {
        folder.to_path_buf()
    } else {
        folder.join(within)
    }
}

/// Whether `checkout` has work git would lose on removal: changes to
/// tracked files, or untracked files that aren't ignored. Ignored files
/// (build output, `.env`) don't count, as Claude Code's desktop app doesn't
/// count them before deleting a thread's worktree.
pub fn has_changes(checkout: &Path) -> io::Result<bool> {
    // A submodule's own changes aren't looked at, so one checked out counts.
    Ok(changed_files(checkout)? || crate::has_checked_out_submodules(checkout))
}

/// Whether `checkout`'s own files changed, as [`has_changes`] counts them,
/// leaving its submodules out.
pub fn changed_files(checkout: &Path) -> io::Result<bool> {
    let status = stdout(
        checkout,
        // It reads the files, through the repository's own filters otherwise.
        Operation::WorkingTree,
        [
            "status",
            "--porcelain",
            "--untracked-files=normal",
            crate::STATUS_ARGS[0],
        ],
    )?;
    Ok(!status.is_empty())
}

/// How many commits `checkout`'s `HEAD` holds that no branch, remote branch
/// or tag does. A worktree Koda makes is detached, so a commit made in it is
/// on no branch until someone makes one, and once the worktree is removed
/// nothing points at it and git's next gc drops it; `git worktree remove`
/// doesn't look, even without `--force`. Claude Code counts a worktree's new
/// commits as work before removing it, as it counts changed files.
pub fn commits_on_no_branch(checkout: &Path) -> io::Result<u64> {
    let count = stdout(
        checkout,
        Operation::Metadata,
        [
            "rev-list",
            "--count",
            "HEAD",
            "--not",
            "--branches",
            "--remotes",
            "--tags",
        ],
    )?;
    count
        .parse()
        .map_err(|e| io::Error::other(format!("git rev-list gave {count:?}: {e}")))
}

/// Remove `worktree`: its checkout, and git's record of it in the source
/// repository. `force` discards what [`has_changes`] reports; without it, a
/// checkout with changes is refused. Neither looks at
/// [`commits_on_no_branch`]: a caller that would keep them checks first.
///
/// The check is Koda's own: git's would run a status inside the checkout
/// and its submodules, with filters their own configuration names.
pub fn remove(worktree: &ManagedWorktree, force: bool) -> io::Result<()> {
    // A checkout that is gone holds nothing; git drops its record.
    if !force && worktree.root.exists() && has_changes(&worktree.root)? {
        return Err(io::Error::other(format!(
            "{} has changes, or a submodule checked out",
            worktree.root.display()
        )));
    }
    let args = [
        OsStr::new("worktree"),
        OsStr::new("remove"),
        OsStr::new("--force"),
        worktree.root.as_os_str(),
    ];
    run(&worktree.source_root, Operation::WorkingTree, args)?;
    remove_empty_bucket(&worktree.root);
    Ok(())
}

/// `checkout`'s own git metadata folder, where its record goes.
fn owner_path(checkout: &Path) -> io::Result<PathBuf> {
    let dir = stdout(
        checkout,
        Operation::Metadata,
        ["rev-parse", "--path-format=absolute", "--git-dir"],
    )?;
    Ok(PathBuf::from(dir).join(OWNER_FILE))
}

/// A new, empty bucket under `root` for a checkout named `name`.
fn allocate(root: &Path, name: &OsStr) -> io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    #[cfg(target_os = "macos")]
    std::fs::write(root.join(".metadata_never_index"), b"")?;
    for attempt in 0u32..=u16::MAX as u32 {
        let bucket = root.join(format!("{:04x}", random_u16(attempt)));
        match std::fs::create_dir(&bucket) {
            Ok(()) => return Ok(bucket.join(name)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free worktree folder left"))
}

/// A random 16-bit number, from the standard library's randomly seeded
/// hasher.
fn random_u16(salt: u32) -> u16 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u32(salt);
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    hasher.finish() as u16
}

/// Undo a worktree that couldn't be finished. It's new and holds nothing of
/// anyone's, so `--force` loses nothing.
fn roll_back(source_root: &Path, checkout: &Path) {
    let _ = run(
        source_root,
        Operation::WorkingTree,
        [
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--force"),
            checkout.as_os_str(),
        ],
    );
    remove_empty_bucket(checkout);
}

/// Remove `checkout`'s bucket if it's empty.
fn remove_empty_bucket(checkout: &Path) {
    if let Some(bucket) = checkout.parent() {
        let _ = std::fs::remove_dir(bucket);
    }
}

/// Run git; its failure, with git's message, is the error.
fn run<I, S>(dir: &Path, operation: Operation, args: I) -> io::Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = command(dir, operation)?.args(args).output()?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(io::Error::other(format!(
            "git failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Run git and return its output, trimmed.
fn stdout<I, S>(dir: &Path, operation: Operation, args: I) -> io::Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = run(dir, operation, args)?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A repository with a commit and a subfolder, and a root for worktrees.
    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("proj");
        fs::create_dir_all(repo.join("sub")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("sub/a.txt"), "one\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let root = tmp.path().join("config/worktrees");
        (tmp, repo.canonicalize().unwrap(), root)
    }

    /// Looking for unsaved work runs no program that the repository's config
    /// names, and a worktree of the whole repository has a folder without a
    /// slash at its end: threads are found by its text.
    #[test]
    fn looking_for_changes_runs_no_filter_and_the_folder_has_no_slash() {
        let (tmp, repo, root) = setup();
        let marker = tmp.path().join("ran");
        let clean = format!("touch '{}'; cat", marker.display());
        git(&repo, &["config", "filter.x.clean", &clean]);
        let made = create(&root, &repo).unwrap();
        assert!(!made.cwd.as_os_str().to_string_lossy().ends_with('/'));
        fs::write(made.root.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        fs::write(made.root.join("sub/a.txt"), "two\n").unwrap();
        assert!(has_changes(&made.root).unwrap());
        assert!(!marker.exists());
    }

    #[test]
    fn a_worktree_is_a_detached_checkout_outside_the_repository() {
        let (_tmp, repo, root) = setup();
        let wt = create(&root, &repo.join("sub")).unwrap();
        let root = root.canonicalize().unwrap();
        assert!(wt.root.starts_with(&root), "{wt:?}");
        assert!(!wt.root.starts_with(&repo), "{wt:?}");
        assert_eq!(wt.root.file_name().unwrap(), "proj");
        assert_eq!(wt.root.parent().unwrap().parent().unwrap(), root);
        assert_eq!(wt.cwd, wt.root.join("sub"));
        assert_eq!(fs::read_to_string(wt.cwd.join("a.txt")).unwrap(), "one\n");
        assert_eq!(wt.head_sha, git(&repo, &["rev-parse", "HEAD"]));
        assert_eq!(wt.source_root, repo);
        // Detached: no branch was made.
        assert_eq!(
            git(&wt.root, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "HEAD"
        );
        assert_eq!(git(&repo, &["branch", "--list"]).lines().count(), 1);
        // The source's own config is untouched.
        assert!(git(&repo, &["config", "--list", "--local"]).contains("core.bare=false"));
        assert!(!git(&repo, &["config", "--list", "--local"]).contains("core.worktree"));
        #[cfg(target_os = "macos")]
        assert!(root.join(".metadata_never_index").exists());
    }

    /// A thread's worktree is found by its folder and owner; one with
    /// changes says so, ignored files don't count, and removal takes the
    /// checkout and git's record of it.
    #[test]
    fn a_threads_worktree_is_found_checked_and_removed() {
        let (_tmp, repo, root) = setup();
        let wt = create(&root, &repo.join("sub")).unwrap();
        assert_eq!(of_thread(&root, &wt.cwd, "s1"), None, "no owner yet");
        bind_thread(&wt.root, "s1").unwrap();
        let found = of_thread(&root, &wt.cwd, "s1").expect("its worktree");
        assert_eq!(
            (found.root.clone(), found.source_root.clone()),
            (wt.root.clone(), repo.clone())
        );
        assert_eq!(found.cwd, wt.cwd);
        assert_eq!(of_thread(&root, &wt.cwd, "s2"), None, "another thread's");
        assert_eq!(
            of_thread(&root, &repo, "s1"),
            None,
            "the user's own checkout"
        );

        assert!(!has_changes(&wt.root).unwrap());
        fs::write(wt.root.join(".gitignore"), "build/\n").unwrap();
        assert!(has_changes(&wt.root).unwrap(), "an untracked file counts");
        git(&wt.root, &["add", ".gitignore"]);
        git(&wt.root, &["commit", "-q", "-m", "ignore"]);
        fs::create_dir_all(wt.root.join("build")).unwrap();
        fs::write(wt.root.join("build/out"), "x").unwrap();
        assert!(!has_changes(&wt.root).unwrap(), "an ignored file doesn't");
        fs::write(wt.cwd.join("a.txt"), "two\n").unwrap();
        assert!(has_changes(&wt.root).unwrap());

        assert!(
            remove(&found, false).is_err(),
            "git keeps changes without force"
        );
        remove(&found, true).unwrap();
        assert!(!wt.root.exists());
        assert!(!git(&repo, &["worktree", "list"]).contains(&*wt.root.to_string_lossy()));
    }

    /// A commit made in the detached worktree is on no branch, and counts
    /// until a branch (or a tag) holds it; the source's own branches don't.
    #[test]
    fn a_commit_in_a_worktree_counts_until_a_branch_holds_it() {
        let (_tmp, repo, root) = setup();
        let wt = create(&root, &repo).unwrap();
        assert_eq!(commits_on_no_branch(&wt.root).unwrap(), 0, "only main's");
        // A commit in the source's branch isn't the worktree's.
        fs::write(repo.join("b.txt"), "b\n").unwrap();
        git(&repo, &["add", "b.txt"]);
        git(&repo, &["commit", "-q", "-m", "source"]);
        assert_eq!(commits_on_no_branch(&wt.root).unwrap(), 0);

        for n in 1..=2 {
            fs::write(wt.root.join("c.txt"), format!("{n}\n")).unwrap();
            git(&wt.root, &["add", "c.txt"]);
            git(&wt.root, &["commit", "-q", "-m", "work"]);
            assert_eq!(commits_on_no_branch(&wt.root).unwrap(), n);
        }
        assert!(
            !has_changes(&wt.root).unwrap(),
            "committed: status is clean"
        );
        // A lightweight tag, whatever the user's config says about signing.
        git(&wt.root, &["-c", "tag.gpgSign=false", "tag", "kept"]);
        assert_eq!(
            commits_on_no_branch(&wt.root).unwrap(),
            0,
            "a tag holds them"
        );
        git(&wt.root, &["tag", "-d", "kept"]);
        git(&wt.root, &["switch", "-q", "-c", "my-change"]);
        assert_eq!(
            commits_on_no_branch(&wt.root).unwrap(),
            0,
            "a branch holds them"
        );
    }

    #[test]
    fn two_worktrees_of_one_repository_get_their_own_folders() {
        let (_tmp, repo, root) = setup();
        let a = create(&root, &repo).unwrap();
        let b = create(&root, &repo).unwrap();
        assert_ne!(a.root, b.root);
        assert_eq!(a.cwd, a.root);
    }

    /// Several at once, as `koda exec fork <id> --worktree` runs started
    /// side by side make them: each gets its own checkout.
    #[test]
    fn worktrees_made_at_the_same_time_each_get_a_checkout() {
        let (_tmp, repo, root) = setup();
        let made: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| create(&root, &repo)))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut roots = Vec::new();
        for wt in made {
            let wt = wt.expect("a worktree failed when made alongside others");
            assert_eq!(
                fs::read_to_string(wt.cwd.join("sub/a.txt")).unwrap(),
                "one\n"
            );
            roots.push(wt.root);
        }
        roots.sort();
        roots.dedup();
        assert_eq!(roots.len(), 4);
    }

    #[test]
    fn a_thread_is_recorded_once() {
        let (_tmp, repo, root) = setup();
        let wt = create(&root, &repo).unwrap();
        assert_eq!(owner(&wt.root).unwrap(), None);
        bind_thread(&wt.root, "s-1").unwrap();
        bind_thread(&wt.root, "s-1").unwrap();
        assert_eq!(owner(&wt.root).unwrap().as_deref(), Some("s-1"));
        assert!(bind_thread(&wt.root, "s-2").is_err());
        // The record sits in git's metadata, not in the checkout, under the
        // name older worktrees have it: renamed, they would have no owner.
        assert!(!wt.root.join(OWNER_FILE).exists());
        let record = git(&wt.root, &["rev-parse", "--git-path", "koda-session.json"]);
        let record = std::fs::read_to_string(wt.root.join(record.trim())).unwrap();
        assert!(record.contains(r#""ownerSessionId":"s-1""#), "{record}");
        assert_eq!(git(&wt.root, &["status", "--porcelain"]), "");
    }

    /// The thread recorded hands the worktree over to another, which
    /// then finds it as its own; only the one recorded can.
    #[test]
    fn a_worktree_is_handed_over_by_its_owner_only() {
        let (_tmp, repo, root) = setup();
        let wt = create(&root, &repo.join("sub")).unwrap();
        assert!(hand_over(&wt.root, "s-1", "s-2").is_err(), "nobody owns it");
        bind_thread(&wt.root, "s-1").unwrap();
        assert!(hand_over(&wt.root, "s-3", "s-2").is_err(), "not the owner");
        hand_over(&wt.root, "s-1", "s-2").unwrap();
        assert_eq!(owner(&wt.root).unwrap().as_deref(), Some("s-2"));
        assert!(of_thread(&root, &wt.cwd, "s-2").is_some());
        assert_eq!(of_thread(&root, &wt.cwd, "s-1"), None);
        assert_eq!(git(&wt.root, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_repository_without_a_commit_makes_no_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("empty");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        let root = tmp.path().join("worktrees");
        let err = create(&root, &repo).unwrap_err().to_string();
        assert!(err.contains("no commit"), "{err}");
        // Nothing left behind.
        assert!(fs::read_dir(&root).map(|d| d.count()).unwrap_or(0) <= 1);
    }

    #[test]
    fn a_folder_outside_a_repository_makes_no_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(create(&tmp.path().join("w"), tmp.path()).is_err());
        assert!(create(Path::new("relative"), tmp.path()).is_err());
    }
}
