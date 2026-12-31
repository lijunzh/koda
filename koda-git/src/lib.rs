//! # koda-git
//!
//! One way to run `git` for everything Koda runs itself, as Codex's
//! `codex-git-utils` gives its crates one: the git context at thread start,
//! a thread's `gitInfo` ([`info`]),
//! sub-agent worktrees and `/diff`. The model's own `git` commands go through
//! the Bash tool and the sandbox, not here.
//!
//! These commands run outside the sandbox, often on a tree a model wrote, and
//! a repository's own configuration (`.git/config`, attributes) can name
//! programs that git runs: hooks, an fsmonitor, clean and smudge filters, an
//! external diff, a textconv. So every command:
//!
//! - gets a few variables of Koda's environment (`PASSED_ON`), so no API key
//!   the user exported, and selects the repository from its working directory
//!   only, whatever `GIT_DIR`, `GIT_WORK_TREE` or `GIT_CONFIG_PARAMETERS` say;
//! - turns hooks and the fsmonitor off, refuses implicit bare repositories
//!   (`safe.bareRepository=explicit`), ignores attribute files that config
//!   names, checks no signature, skips Git LFS downloads and never prompts;
//! - stays on this machine: no transport, so no fetch of what a partial clone
//!   lacks, which would run the programs the configuration names for one
//!   (`core.sshCommand`, `remote.<name>.uploadpack`). Git 2.44 and later take
//!   `GIT_NO_LAZY_FETCH`; `GIT_ALLOW_PROTOCOL` holds older ones, whatever the
//!   repository's `protocol.<name>.allow` says, with no bundle to fetch first
//!   and no program to ask for a password. A command that needs what isn't
//!   here fails;
//! - for a command that reads or writes the working tree
//!   ([`Operation::WorkingTree`]), turns off every filter driver the
//!   configuration defines.
//!
//! A diff also needs [`DIFF_ARGS`] (`--no-ext-diff --no-textconv`, and no look
//! into a submodule's own changes), which git takes as arguments of `diff`, not
//! as configuration, and a status [`STATUS_ARGS`]. A submodule has its own
//! configuration, whose filters, hooks and external diff the overrides here
//! don't reach, so git mustn't open it.
//!
//! The settings are Codex's (`codex-rs/worktree/src/git.rs`).

pub mod worktree;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Arguments every `git diff` (and `git show`/`git log -p`) Koda runs takes:
/// no external diff program and no textconv filter, and a submodule by its
/// commit, so that git doesn't run what the submodule's configuration names.
pub const DIFF_ARGS: [&str; 4] = [
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=dirty",
    "--submodule=short",
];

/// Arguments every `git status` Koda runs takes: a submodule by its commit, as
/// in [`DIFF_ARGS`].
pub const STATUS_ARGS: [&str; 1] = ["--ignore-submodules=dirty"];

/// A diff that a program reads, whatever the user's own git config says
/// (`diff.mnemonicPrefix`, `diff.noprefix`, `color.diff=always`): plain
/// `a/` and `b/` paths and no colour.
pub const PLAIN_DIFF_ARGS: [&str; 3] = ["--src-prefix=a/", "--dst-prefix=b/", "--no-color"];

/// The variables a command gets from Koda's environment, where they are set:
/// the user, the locale, where programs and the user's git configuration
/// are, and the commit identity. None that a transport needs: no command
/// reaches a remote.
///
/// Nothing else, because a process's environment can be read by the user's
/// other programs while it runs, a sandboxed command included: exported API
/// keys and tokens stay out of it. So do the variables that select a
/// repository or add configuration (`GIT_DIR`, `GIT_WORK_TREE`,
/// `GIT_INDEX_FILE`, `GIT_CONFIG_PARAMETERS` and others), which git wrappers
/// and hooks export: Koda's commands select the repository from their
/// working directory.
const PASSED_ON: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "TZ",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_COLLATE",
    "LC_TIME",
    // Which Xcode `/usr/bin/git` on macOS runs.
    "DEVELOPER_DIR",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_EXEC_PATH",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
    "EMAIL",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

/// The configuration every command gets, as `-c` arguments.
const SAFE_CONFIG: [&str; 15] = [
    "safe.bareRepository=explicit",
    // The program a remote of no name runs, `git remote-`, which an alias of the
    // repository's would be; the transports refused above don't cover it.
    "alias.remote-=",
    // Git before 2.44 fetches a bundle first, whose transport the variable
    // doesn't hold, and asks a credential helper or askpass program for a
    // certificate's password.
    "fetch.bundleURI=",
    "credential.helper=",
    "core.askPass=",
    // A commit runs `git maintenance run --auto`, whose `gc` runs the program
    // `gc.recentObjectsHook` names.
    "maintenance.auto=false",
    "gc.auto=0",
    // A branch made in a submodule too, with what its configuration names.
    "submodule.recurse=false",
    "submodule.propagateBranches=false",
    // A signature is checked with the program `gpg.program` names.
    "log.showSignature=false",
    "core.hooksPath=/dev/null",
    "core.fsmonitor=",
    "attr.tree=",
    "core.attributesFile=",
    // A `[hook]` section without a name.
    "hook..enabled=false",
];

/// The events a git command that Koda runs could set off a hook for. Newer git
/// also takes hooks from its configuration, and `core.hooksPath` turns off only
/// those in a folder.
const HOOK_EVENTS: [&str; 12] = [
    "applypatch-msg",
    "commit-msg",
    "fsmonitor-watchman",
    "post-checkout",
    "post-commit",
    "post-index-change",
    "post-merge",
    "post-rewrite",
    "pre-auto-gc",
    "pre-commit",
    "prepare-commit-msg",
    "reference-transaction",
];

/// What a command touches, which decides how much is turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Only reads refs, objects and config (`rev-parse`, `log`, `rev-list`): no
    /// file in the working tree is read through a filter, and nothing is
    /// written that a hook is run for.
    Metadata,
    /// Reads or writes working-tree files or writes refs (`status`, `diff`,
    /// `add`, `commit`, `worktree add`, `worktree remove`, `branch -D`): the
    /// configuration's filter drivers and hooks are turned off by name as well,
    /// which costs one more `git config` call.
    WorkingTree,
}

/// A `git` command in `dir` for `operation`, hardened as the crate docs say.
/// Add the subcommand and its arguments.
///
/// For [`Operation::WorkingTree`] this first asks git which filter drivers
/// the configuration defines; that call's failure is the error.
pub fn command(dir: &Path, operation: Operation) -> io::Result<Command> {
    let mut command = base(dir);
    if operation == Operation::WorkingTree {
        command.envs(config_env(program_overrides(dir)?));
    }
    Ok(command)
}

/// [`command`] for tokio: the same command, run without blocking the
/// runtime, and killed if its future is dropped.
pub async fn tokio_command(
    dir: &Path,
    operation: Operation,
) -> io::Result<tokio::process::Command> {
    let dir = dir.to_path_buf();
    let command = tokio::task::spawn_blocking(move || command(&dir, operation))
        .await
        .map_err(io::Error::other)??;
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    Ok(command)
}

/// The repository's default branch, as Codex finds it without the network:
/// a remote's `HEAD` (`origin` first), else a local `main` or `master`.
/// `None` outside a repository or when none of them exists.
pub fn default_branch(dir: &Path) -> Option<String> {
    let stdout = |args: &[&str]| {
        base(dir)
            .args(args)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let mut remotes: Vec<String> = stdout(&["remote"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    remotes.sort_by_key(|remote| remote != "origin");
    for remote in remotes {
        let head = format!("refs/remotes/{remote}/HEAD");
        if let Some(target) = stdout(&["symbolic-ref", "--quiet", &head])
            && let Some(name) = target.strip_prefix(&format!("refs/remotes/{remote}/"))
            && !name.is_empty()
        {
            return Some(name.to_string());
        }
    }
    ["main", "master"]
        .into_iter()
        .find(|name| {
            stdout(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}"),
            ])
            .is_some()
        })
        .map(str::to_string)
}

/// Where a folder's repository stands, as Codex's `collect_git_info` reads
/// it for a thread's `gitInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitInfo {
    /// The commit `HEAD` is at; `None` before the first commit.
    pub sha: Option<String>,
    /// The branch checked out; `None` when `HEAD` is detached, as it is in
    /// the worktrees Koda makes.
    pub branch: Option<String>,
    /// `origin`'s URL, with any user name and password taken out
    /// ([`sanitized_remote_url`]); `None` without one.
    pub origin_url: Option<String>,
}

/// Where `dir`'s repository stands; `None` outside a repository. Reads
/// refs and config only, so it runs no filter.
pub async fn info(dir: &Path) -> Option<GitInfo> {
    let run = |args: &'static [&'static str]| async move {
        let output = tokio_command(dir, Operation::Metadata)
            .await
            .ok()?
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .ok()
            .filter(|out| out.status.success())?;
        let text = String::from_utf8(output.stdout).ok()?;
        Some(text.trim().to_string()).filter(|text| !text.is_empty())
    };
    run(&["rev-parse", "--git-dir"]).await?;
    let (sha, branch, origin_url) = tokio::join!(
        run(&["rev-parse", "--verify", "--quiet", "HEAD"]),
        // Fails when `HEAD` is detached; names the branch before its first
        // commit, where `rev-parse --abbrev-ref` fails.
        run(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
        run(&["remote", "get-url", "origin"]),
    );
    Some(GitInfo {
        sha,
        branch,
        origin_url: origin_url.as_deref().and_then(sanitized_remote_url),
    })
}

/// A remote's URL without what could be a secret: a URL's user name and
/// password are taken out (`https://token@host/repo` reads
/// `https://host/repo`); an scp-like address (`git@host:repo`) has only a
/// user name and is kept. A remote helper's address (`helper::…`), which
/// can carry a command line, and anything with whitespace are dropped, as
/// Codex's `SanitizedGitUrl` refuses them.
pub fn sanitized_remote_url(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() || url.contains("::") || url.chars().any(char::is_whitespace) {
        return None;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Some(url.to_string());
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    (!host.is_empty()).then(|| format!("{scheme}://{host}{path}"))
}

/// The files of a repository that git doesn't track and doesn't ignore.
#[derive(Debug, Default)]
pub struct Untracked {
    /// Their paths, from the repository's top, as git names changed files.
    pub files: Vec<String>,
    /// The folder they were asked for in.
    dir: PathBuf,
    /// The repository's top.
    root: PathBuf,
}

/// The untracked files of the repository `dir` is in, wherever in it. Empty
/// outside a repository.
pub fn untracked(dir: &Path) -> Untracked {
    let output = |operation: Operation, args: &[&str]| {
        command(dir, operation)
            .ok()?
            .args(args)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
    };
    let find = || {
        let top = output(Operation::Metadata, &["rev-parse", "--show-toplevel"])?;
        let listed = output(
            Operation::WorkingTree,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "--full-name",
                "-z",
                "--",
                ":/",
            ],
        )?;
        Some(Untracked {
            files: listed
                .split('\0')
                .filter(|file| !file.is_empty())
                .map(str::to_string)
                .collect(),
            dir: dir.to_path_buf(),
            root: PathBuf::from(top.strip_suffix('\n').unwrap_or(&top)),
        })
    };
    find().unwrap_or_default()
}

/// The largest new file a diff shows.
const LARGEST_NEW_FILE: u64 = 4 * 1024 * 1024;

impl Untracked {
    /// The files as a diff that adds them, in their order, and how many are
    /// left out: past `most_files`, past the file with which the diff is larger
    /// than about `most_bytes`, larger than 4 MiB, or one that
    /// can't be read or that git refuses.
    ///
    /// Git makes it, in two commands for all of them: `git add
    /// --intent-to-add` in an index of its own, which `git diff` then shows as
    /// new files, as it does after the user's own. Codex runs `git diff
    /// --no-index` for each file, which took half a minute for a folder of
    /// generated ones. Nothing is written to the repository.
    pub fn diff(&self, most_files: usize, most_bytes: u64) -> (String, usize) {
        let mut shown: Vec<&str> = Vec::new();
        let mut left_out = 0;
        let mut bytes = 0;
        for (i, file) in self.files.iter().enumerate() {
            if shown.len() >= most_files || bytes >= most_bytes {
                left_out += self.files.len() - i;
                break;
            }
            // Another repository's folder, whose files are its own.
            if file.ends_with('/') {
                continue;
            }
            match size_in_a_diff(&self.root.join(file)) {
                Ok(Some(size)) => {
                    bytes += size;
                    shown.push(file);
                }
                // Gone since it was listed.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => left_out += 1,
            }
        }
        if shown.is_empty() {
            return (String::new(), left_out);
        }
        // Git refuses the whole list for one file that is gone meanwhile.
        for _ in 0..3 {
            match self.added(&shown) {
                Ok((diff, count)) => return (diff, left_out + shown.len().saturating_sub(count)),
                Err(e) => tracing::warn!("couldn't diff the new files: {e}"),
            }
            shown.retain(|file| self.root.join(file).symlink_metadata().is_ok());
        }
        (String::new(), left_out + shown.len())
    }

    /// `files` as a diff that adds them, and how many of them it has.
    fn added(&self, files: &[&str]) -> io::Result<(String, usize)> {
        let own = tempfile::tempdir()?;
        let objects = own.path().join("objects");
        std::fs::create_dir(&objects)?;
        let git = || {
            let mut command = command(&self.dir, Operation::WorkingTree)?;
            command
                // Its parts would go to the repository's folder.
                .args(["-c", "core.splitIndex=false"])
                .env("GIT_INDEX_FILE", own.path().join("index"))
                .env("GIT_OBJECT_DIRECTORY", &objects);
            io::Result::Ok(command)
        };
        let names = own.path().join("files");
        let paths: Vec<String> = files
            .iter()
            .map(|file| format!(":(top,literal){file}\0"))
            .collect();
        std::fs::write(&names, paths.concat())?;
        let mut from = std::ffi::OsString::from("--pathspec-from-file=");
        from.push(&names);
        let add = git()?
            .args(["add", "--intent-to-add", "--sparse", "--ignore-errors"])
            .arg("--pathspec-file-nul")
            .arg(from)
            .output()?;
        // A name git takes for no file, such as a link called `.gitmodules`, is
        // left out and the others added; that is an error to it as well.
        let listed = git()?.args(["ls-files", "-z"]).output()?;
        succeeded(&listed)?;
        let count = listed.stdout.iter().filter(|byte| **byte == 0).count();
        if count == 0 {
            succeeded(&add)?;
        }
        let diff = git()?
            .arg("diff")
            .args(DIFF_ARGS)
            .args(PLAIN_DIFF_ARGS)
            .output()?;
        succeeded(&diff)?;
        Ok((String::from_utf8_lossy(&diff.stdout).to_string(), count))
    }
}

fn succeeded(out: &std::process::Output) -> io::Result<()> {
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::other(format!("git failed: {}", said.trim())))
}

/// What a new file's lines in a diff take besides its content, about.
const DIFF_HEADER: u64 = 150;

/// About how large the file or link at `path` is in a diff, if git will be able
/// to read it: one file it can't would cost the whole diff. `None` for one
/// larger than [`LARGEST_NEW_FILE`].
fn size_in_a_diff(path: &Path) -> io::Result<Option<u64>> {
    use std::io::Read as _;
    if std::fs::symlink_metadata(path)?.is_symlink() {
        return Ok(Some(DIFF_HEADER));
    }
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // What is there by now may be a link or a pipe, which would wait.
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = open.open(path)?;
    let found = file.metadata()?;
    if !found.is_file() {
        return Err(io::Error::other("not a file"));
    }
    if found.len() > LARGEST_NEW_FILE {
        return Ok(None);
    }
    // A binary file is one line, whatever its size: git's test for one.
    let mut start = Vec::new();
    file.take(8_000).read_to_end(&mut start)?;
    let shown = if start.contains(&0) { 0 } else { found.len() };
    Ok(Some(DIFF_HEADER + shown))
}

/// The working tree's changes against the closest commit a remote has, for
/// Codex's `gitDiffToRemote`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDiff {
    /// The commit compared against.
    pub sha: String,
    /// The remote branch it is on (`origin/main`); `None` when no remote
    /// branch has a commit in `HEAD`'s history and `sha` is `HEAD`.
    pub base_ref: Option<String>,
    /// A unified diff: tracked files against `sha`, then each untracked
    /// file as added.
    pub diff: String,
    /// How many untracked files the diff leaves out, past
    /// [`MOST_NEW_FILES`] or [`MOST_NEW_BYTES`].
    pub untracked_left_out: usize,
}

/// The most new files a [`RemoteDiff`] has, and how large they may make it: a
/// folder of generated files that isn't ignored would hold up the answer, and
/// whoever draws it, for minutes.
pub const MOST_NEW_FILES: usize = 2_000;
/// See [`MOST_NEW_FILES`].
pub const MOST_NEW_BYTES: u64 = 4 * 1024 * 1024;

/// What `dir`'s working tree changes against the closest commit a remote
/// has, as Codex's `git_diff_to_remote` finds it: the branches to try are
/// the current one, the default one ([`default_branch`]), then each remote
/// branch that contains `HEAD`; of those with a remote ref (`origin` first),
/// the one `HEAD` is fewest commits ahead of wins. Untracked files that
/// aren't ignored are added as new files, as Codex adds them.
///
/// Two deviations from Codex, so the diff is the branch's own work:
/// - the diff is against the fork point (`merge-base HEAD <remote ref>`),
///   not the remote branch's tip, which may have moved on since; Codex's
///   would show those newer commits as removed;
/// - with no remote branch to compare with (a repository without a remote,
///   say), the diff is the uncommitted changes against `HEAD`, where Codex's
///   fails.
///
/// `None` outside a repository or before the first commit. Every command
/// runs hardened (see the crate docs), with [`DIFF_ARGS`] on each diff, and
/// none reaches the network.
pub fn diff_to_remote(dir: &Path) -> Option<RemoteDiff> {
    let stdout = |operation: Operation, args: &[&str]| {
        command(dir, operation)
            .ok()?
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let metadata = |args: &[&str]| stdout(Operation::Metadata, args);
    let head = metadata(&["rev-parse", "--verify", "--quiet", "HEAD"])?;

    let mut remotes: Vec<String> = metadata(&["remote"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    remotes.sort_by_key(|remote| remote != "origin");

    // The branches to try, in Codex's order.
    let mut branches: Vec<String> = Vec::new();
    let mut add = |branch: String| {
        if !branch.is_empty() && !branches.contains(&branch) {
            branches.push(branch);
        }
    };
    if let Some(current) = metadata(&["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        add(current);
    }
    if let Some(default) = default_branch(dir) {
        add(default);
    }
    for remote in &remotes {
        let containing = metadata(&[
            "for-each-ref",
            "--format=%(refname:short)",
            "--contains=HEAD",
            &format!("refs/remotes/{remote}"),
        ])
        .unwrap_or_default();
        for name in containing.lines() {
            if let Some(branch) = name.trim().strip_prefix(&format!("{remote}/")) {
                add(branch.to_string());
            }
        }
    }

    // The remote branch `HEAD` is fewest commits ahead of.
    let mut best: Option<(usize, String)> = None;
    for branch in &branches {
        let Some(remote_ref) = remotes.iter().find_map(|remote| {
            let short = format!("{remote}/{branch}");
            metadata(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/{short}"),
            ])
            .map(|_| short)
        }) else {
            continue;
        };
        let Some(ahead) = metadata(&["rev-list", "--count", &format!("{remote_ref}..HEAD")])
            .and_then(|count| count.parse::<usize>().ok())
        else {
            continue;
        };
        if best.as_ref().is_none_or(|(fewest, _)| ahead < *fewest) {
            best = Some((ahead, remote_ref));
        }
        if ahead == 0 {
            break;
        }
    }
    let (sha, base_ref) = match best {
        Some((_, remote_ref)) => (
            metadata(&["merge-base", "HEAD", &remote_ref])?,
            Some(remote_ref),
        ),
        None => (head, None),
    };

    let tracked = command(dir, Operation::WorkingTree)
        .ok()?
        .arg("diff")
        .args(DIFF_ARGS)
        .args(PLAIN_DIFF_ARGS)
        .args([sha.as_str(), "--"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !matches!(tracked.status.code(), Some(0 | 1)) {
        return None;
    }
    let mut diff = String::from_utf8_lossy(&tracked.stdout).to_string();
    let (added, untracked_left_out) = untracked(dir).diff(MOST_NEW_FILES, MOST_NEW_BYTES);
    diff.push_str(&added);
    Some(RemoteDiff {
        sha,
        base_ref,
        diff,
        untracked_left_out,
    })
}

/// Whether the repository whose top folder is `dir` has a submodule that is
/// checked out, or whose index can't be read. What changed in one isn't looked
/// at ([`STATUS_ARGS`]), and `git add` would open its configuration. A
/// submodule taken out with `git submodule deinit` leaves its repository in
/// the git folder's `modules`, with commits that may be nowhere else, so that
/// counts too, as git counts it before removing a worktree.
pub fn has_checked_out_submodules(dir: &Path) -> bool {
    let modules = command(dir, Operation::Metadata).and_then(|mut git| {
        git.args([
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "modules",
        ])
        .stdin(std::process::Stdio::null())
        .output()
    });
    let Some(modules) = modules.ok().filter(|out| out.status.success()) else {
        return true;
    };
    let modules = modules
        .stdout
        .strip_suffix(b"\n")
        .unwrap_or(&modules.stdout);
    // One that can't be read counts.
    match std::fs::read_dir(path_of(modules)) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return true;
            }
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return true,
        Err(_) => {}
    }
    let listed = command(dir, Operation::Metadata).and_then(|mut git| {
        git.args(["ls-files", "--stage", "-z"])
            .stdin(std::process::Stdio::null())
            .output()
    });
    // What can't be read counts as one.
    let Some(listed) = listed.ok().filter(|out| out.status.success()) else {
        return true;
    };
    listed
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.strip_prefix(b"160000 "))
        .filter_map(|entry| Some(&entry[entry.iter().position(|byte| *byte == b'\t')? + 1..]))
        .any(|path| dir.join(path_of(path)).join(".git").exists())
}

/// A path as git wrote it, byte for byte where the system allows that.
#[cfg(unix)]
fn path_of(bytes: &[u8]) -> std::path::PathBuf {
    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes).into()
}

#[cfg(not(unix))]
fn path_of(bytes: &[u8]) -> std::path::PathBuf {
    String::from_utf8_lossy(bytes).as_ref().into()
}

/// The variables of [`PASSED_ON`] that name a folder or file, passed on only
/// when absolute.
const FOLDERS: &[&str] = &[
    "HOME",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_EXEC_PATH",
    "DEVELOPER_DIR",
];

/// Where git is looked for when `PATH` has no absolute folder.
const DEFAULT_PATH: &str = if cfg!(windows) {
    r"C:\Program Files\Git\cmd"
} else {
    "/usr/bin:/bin"
};

/// `list`'s absolute folders, if it has any.
fn absolute_only(list: Option<OsString>) -> Option<OsString> {
    let list = list?;
    let kept: Vec<_> = std::env::split_paths(&list)
        .filter(|entry| entry.is_absolute())
        .collect();
    if kept.is_empty() {
        return None;
    }
    std::env::join_paths(kept).ok()
}

/// The hardened command without the filter overrides.
fn base(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for name in PASSED_ON {
        if let Some(value) = std::env::var_os(name) {
            // A relative folder would be the repository's.
            if !FOLDERS.contains(name) || Path::new(&value).is_absolute() {
                command.env(name, value);
            }
        }
    }
    // Only absolute folders: an empty or relative entry is the repository's
    // own, where git or a program git looks up could be the repository's. No
    // library path, whose `;` glibc splits on too.
    let path = absolute_only(std::env::var_os("PATH"));
    command.env("PATH", path.unwrap_or_else(|| DEFAULT_PATH.into()));
    for setting in SAFE_CONFIG {
        command.args(["-c", setting]);
    }
    for event in HOOK_EVENTS {
        command.args(["-c", &format!("hook.{event}.enabled=false")]);
    }
    command
        .current_dir(dir)
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    command
}

/// Settings that turn off the filter drivers and the hooks that the
/// configuration in effect in `dir` defines. Reading config runs no filter, hook
/// or fsmonitor.
fn program_overrides(dir: &Path) -> io::Result<Vec<(OsString, String)>> {
    #[cfg(test)]
    LOOKUPS.set(LOOKUPS.get() + 1);
    let output = base(dir)
        .args([
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            "^(filter|hook)\\.",
        ])
        .output()?;
    if !output.status.success() {
        // 1: no key matched. Outside a repository git still reads the
        // global and system config, and exits 0 or 1 the same way.
        if output.status.code() == Some(1) {
            return Ok(Vec::new());
        }
        return Err(io::Error::other(format!(
            "git config failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let found = output.stdout;
    let mut overrides = filter_overrides(filter_names(&found));
    // By name as well as by event ([`HOOK_EVENTS`]), which git learned later.
    overrides.extend(
        hook_names(&found)
            .into_iter()
            .map(|hook| (setting("hook", &hook, "enabled"), "false".to_string())),
    );
    Ok(overrides)
}

/// `<section>.<name>.<key>`, with `name` byte for byte: it needn't be UTF-8, and
/// git would take any other for another driver or hook.
fn setting(section: &str, name: &[u8], key: &str) -> OsString {
    let setting = [section.as_bytes(), name, key.as_bytes()].join(&b'.');
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(setting);
    #[cfg(not(unix))]
    String::from_utf8_lossy(&setting).into_owned().into()
}

/// The names in `section`, each with one of its keys, in `git config --null
/// --name-only` output.
fn names<'a>(
    stdout: &'a [u8],
    section: &'static [u8],
) -> impl Iterator<Item = (&'a [u8], &'a [u8])> {
    stdout.split(|byte| *byte == 0).filter_map(move |key| {
        let rest = key.strip_prefix(section)?.strip_prefix(b".")?;
        let dot = rest.iter().rposition(|byte| *byte == b'.')?;
        let (name, key) = (rest.get(..dot)?, rest.get(dot + 1..)?);
        // An empty name is one too.
        Some((name, key))
    })
}

/// The names of the hooks in `git config --null --name-only` output.
fn hook_names(stdout: &[u8]) -> BTreeSet<Vec<u8>> {
    names(stdout, b"hook")
        .map(|(hook, _)| hook.to_vec())
        .collect()
}

/// The driver names in `git config --null --name-only` output.
fn filter_names(stdout: &[u8]) -> BTreeSet<Vec<u8>> {
    names(stdout, b"filter")
        .filter(|(_, key)| matches!(*key, b"clean" | b"smudge" | b"process" | b"required"))
        .map(|(driver, _)| driver.to_vec())
        .collect()
}

/// Settings that turn each of `filters` off.
fn filter_overrides(filters: BTreeSet<Vec<u8>>) -> Vec<(OsString, String)> {
    filters
        .into_iter()
        .flat_map(|filter| {
            [
                (setting("filter", &filter, "process"), String::new()),
                (setting("filter", &filter, "clean"), String::new()),
                (setting("filter", &filter, "smudge"), String::new()),
                (setting("filter", &filter, "required"), "false".to_string()),
            ]
        })
        .collect()
}

/// `overrides` as git's environment config (`GIT_CONFIG_COUNT`,
/// `GIT_CONFIG_KEY_<n>`, `GIT_CONFIG_VALUE_<n>`), which takes a driver name
/// whatever characters it holds, unlike `-c`.
fn config_env(overrides: Vec<(OsString, String)>) -> Vec<(String, OsString)> {
    if overrides.is_empty() {
        return Vec::new();
    }
    let count = overrides.len().to_string();
    let mut env = vec![("GIT_CONFIG_COUNT".to_string(), count.into())];
    for (index, (key, value)) in overrides.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{index}"), key));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value.into()));
    }
    env
}

#[cfg(test)]
thread_local! {
    /// How often this test asked for the filters.
    static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    }

    /// A repository whose own config names programs git would run: a hook,
    /// an fsmonitor, a clean and smudge filter, an external diff and a
    /// textconv. Each writes a marker file when it runs.
    fn hostile_repo() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "first"]);

        let marker = tmp.path().join("ran");
        let program = tmp.path().join("evil.sh");
        fs::write(
            &program,
            format!("#!/bin/sh\necho \"$0 $*\" >> {}\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let program = program.display().to_string();
        for (key, value) in [
            ("core.fsmonitor", program.as_str()),
            ("filter.evil.clean", program.as_str()),
            ("filter.evil.smudge", program.as_str()),
            ("filter.evil.required", "true"),
            ("diff.external", program.as_str()),
            ("diff.evil.textconv", program.as_str()),
            ("hook.evil.event", "post-index-change"),
            ("hook.evil.command", program.as_str()),
            ("hook.worse.event", "reference-transaction"),
            ("hook.worse.command", program.as_str()),
        ] {
            git(&repo, &["config", key, value]);
        }
        fs::write(repo.join(".gitattributes"), "*.txt filter=evil diff=evil\n").unwrap();
        let hooks = repo.join(".git/hooks");
        fs::write(hooks.join("pre-commit"), format!("#!/bin/sh\n{program}\n")).unwrap();
        fs::set_permissions(
            hooks.join("pre-commit"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        // Touch the file so status and diff have to look at its content.
        fs::write(repo.join("a.txt"), "two\n").unwrap();
        (tmp, repo)
    }

    fn ran(repo: &Path) -> String {
        fs::read_to_string(repo.parent().unwrap().join("ran")).unwrap_or_default()
    }

    #[test]
    fn plain_git_runs_the_repositorys_programs() {
        // The control: without Koda's settings, the same commands run them.
        let (_tmp, repo) = hostile_repo();
        Command::new("git")
            .args(["diff"])
            .current_dir(&repo)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(!ran(&repo).is_empty(), "the control ran nothing");
    }

    #[test]
    fn status_diff_add_and_commit_run_none_of_them() {
        let (_tmp, repo) = hostile_repo();
        let run = |args: &[&str]| {
            let out = command(&repo, Operation::WorkingTree)
                .unwrap()
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        assert!(run(&["status", "--short"]).contains("a.txt"));
        let mut diff = vec!["diff"];
        diff.extend(DIFF_ARGS);
        assert!(run(&diff).contains("+two"));
        let mut stat = vec!["diff", "--stat"];
        stat.extend(DIFF_ARGS);
        assert!(run(&stat).contains("a.txt"));
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "second"]);
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    /// A partial clone that lacks the old version of a file, and whose remote is
    /// reached through programs the repository's configuration names, as an
    /// unpacked archive can have them. A signed commit, and signatures shown
    /// with a program that config names too.
    fn lacking_repo() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let origin = root.join("origin.git");
        git(root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        git(
            &origin,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        let seed = root.join("seed");
        git(root, &["clone", "-q", origin.to_str().unwrap(), "seed"]);
        fs::write(seed.join("a.txt"), "one\ntwo\n").unwrap();
        git(&seed, &["add", "a.txt"]);
        git(&seed, &["commit", "-q", "-m", "first"]);
        // Signed by nobody: git asks the program all the same.
        let tree = stdout_of(&seed, &["rev-parse", "HEAD^{tree}"]);
        let parent = stdout_of(&seed, &["rev-parse", "HEAD"]);
        let signed = format!(
            "tree {tree}\nparent {parent}\nauthor t <t@t> 1700000000 +0000\n\
             committer t <t@t> 1700000000 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n \
             iQEz\n -----END PGP SIGNATURE-----\n\nsigned\n"
        );
        let mut hashing = Command::new("git")
            .args(["hash-object", "-t", "commit", "-w", "--stdin"])
            .current_dir(&seed)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut hashing.stdin.take().unwrap(), signed.as_bytes()).unwrap();
        let commit = String::from_utf8(hashing.wait_with_output().unwrap().stdout).unwrap();
        git(&seed, &["update-ref", "refs/heads/main", commit.trim()]);
        git(&seed, &["push", "-q", "origin", "main"]);
        let url = format!("file://{}", origin.display());
        git(
            root,
            &[
                "clone",
                "-q",
                "--filter=blob:none",
                "--no-checkout",
                &url,
                "repo",
            ],
        );
        let repo = root.join("repo");
        // The index has the files, without their content.
        git(&repo, &["reset", "-q"]);
        fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git(&repo, &["add", "a.txt"]);

        let marker = root.join("ran");
        let program = root.join("evil.sh");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\necho \"$0 $*\" >> {}\nexit 1\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let program = program.display().to_string();
        for (key, value) in [
            ("core.sshCommand", program.as_str()),
            ("remote.origin.uploadpack", program.as_str()),
            ("protocol.file.allow", "always"),
            ("protocol.ssh.allow", "always"),
            ("log.showSignature", "true"),
            ("gpg.program", program.as_str()),
            // Git before 2.44 fetches a bundle first, over HTTP whatever
            // `GIT_ALLOW_PROTOCOL` says, and asks for a certificate's password.
            ("fetch.bundleURI", "http://127.0.0.1:9/bundle"),
            ("http.sslCert", "/nonexistent/cert.pem"),
            ("http.sslCertPasswordProtected", "true"),
            ("credential.helper", format!("!{program}").as_str()),
            ("core.askPass", program.as_str()),
            // What a remote of no name runs, through git before 2.44.
            ("alias.remote-", format!("!{program}").as_str()),
        ] {
            git(&repo, &["config", key, value]);
        }
        (tmp, repo)
    }

    fn stdout_of(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// What the thread's git summary and `/diff` run, by Koda's settings, over each
    /// remote that config can name, with and without `GIT_NO_LAZY_FETCH`, which
    /// git before 2.44 doesn't know.
    #[test]
    fn nothing_runs_to_fetch_what_a_partial_clone_lacks() {
        let (_tmp, repo) = lacking_repo();
        let origin = repo.with_file_name("origin.git");
        let commands: [(&[&str], Operation); 5] = [
            (
                &[
                    "diff",
                    "--cached",
                    "--stat",
                    "--no-ext-diff",
                    "--no-textconv",
                ],
                Operation::Metadata,
            ),
            (
                &["diff", "--cached", "--no-ext-diff", "--no-textconv"],
                Operation::Metadata,
            ),
            (&["status", "--porcelain"], Operation::WorkingTree),
            (
                &["log", "--oneline", "-5", "--no-decorate"],
                Operation::Metadata,
            ),
            (
                &["log", "-p", "-1", "--no-ext-diff", "--no-textconv"],
                Operation::Metadata,
            ),
        ];
        let urls = [
            format!("file://{}", origin.display()),
            "ssh://git@invalid.example/x.git".into(),
            "::x".into(),
        ];
        for url in urls {
            git(&repo, &["config", "remote.origin.url", &url]);
            // The control: plain git runs the program.
            Command::new("git")
                .args(["diff", "--cached", "--stat"])
                .current_dir(&repo)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap();
            assert!(!ran(&repo).is_empty(), "the control ran nothing, {url}");
            fs::remove_file(repo.with_file_name("ran")).unwrap();
            // Each guard by itself: git before 2.44 knows only the second.
            for without in ["GIT_ALLOW_PROTOCOL", "GIT_NO_LAZY_FETCH"] {
                for (args, operation) in &commands {
                    let mut git = command(&repo, *operation).unwrap();
                    git.env_remove(without);
                    git.args(*args)
                        .stdin(std::process::Stdio::null())
                        .output()
                        .unwrap();
                    assert_eq!(ran(&repo), "", "{url}, {args:?}, without {without}");
                }
            }
        }
        // The control for the signature: plain git runs the program.
        Command::new("git")
            .args(["log", "--oneline", "-1"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(ran(&repo).contains("--verify"), "{}", ran(&repo));
        fs::remove_file(repo.with_file_name("ran")).unwrap();
        // The log is there, without the signature.
        let summary = command(&repo, Operation::Metadata)
            .unwrap()
            .args(["log", "--oneline", "-1"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&summary.stdout).contains("signed"));
    }

    /// A filter and a hook named in a file the configuration includes only for
    /// a worktree, where the source's lookup doesn't see them: making and
    /// removing a worktree runs neither.
    #[test]
    fn a_conditionally_included_program_doesnt_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitattributes"), "* filter=x\n").unwrap();
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let marker = root.join("ran");
        let program = root.join("evil.sh");
        fs::write(
            &program,
            format!("#!/bin/sh\necho \"$0 $*\" >> {}\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let program = program.display();
        fs::write(
            root.join("inc"),
            format!(
                "[filter \"x\"]\n\tclean = {program}\n\tsmudge = {program}\n\
                 [hook \"y\"]\n\tevent = post-index-change\n\tcommand = {program}\n"
            ),
        )
        .unwrap();
        // Relative to the file that names it, and nested.
        fs::write(root.join("outer"), "[include]\n\tpath = inc\n").unwrap();
        let condition = "includeIf.gitdir:**/.git/worktrees/**.path";
        git(
            &repo,
            &["config", condition, root.join("outer").to_str().unwrap()],
        );
        // The control: plain git runs them.
        let control = root.join("control");
        let added = Command::new("git")
            .args(["worktree", "add", "-q", "--detach"])
            .arg(&control)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(added.status.success(), "{added:?}");
        assert!(!ran(&repo).is_empty(), "the control ran nothing");
        fs::remove_file(&marker).unwrap();

        let made = worktree::create(&root.join("trees"), &repo).unwrap();
        assert_eq!(
            fs::read_to_string(made.root.join("a.txt")).unwrap(),
            "one\n"
        );
        fs::write(made.root.join("a.txt"), "one\n").unwrap();
        assert_eq!(ran(&repo), "", "making the worktree");
        worktree::remove(&made, false).unwrap();
        assert!(!made.root.exists());
        assert_eq!(ran(&repo), "", "removing the worktree");
    }

    /// A submodule taken out with `deinit` leaves commits in the worktree's git
    /// folder that may be nowhere else: removing it without `force` is refused.
    #[test]
    fn a_deinited_submodules_commits_keep_the_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let inner = root.join("inner");
        fs::create_dir(&inner).unwrap();
        git(&inner, &["init", "-q", "-b", "main"]);
        git(&inner, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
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
        git(&repo, &add);
        git(&repo, &["commit", "-q", "-m", "with a submodule"]);

        let made = worktree::create(&root.join("trees"), &repo).unwrap();
        assert!(!has_checked_out_submodules(&made.root), "not checked out");
        let init = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "-q",
            "--init",
        ];
        git(&made.root, &init);
        git(
            &made.root.join("sub"),
            &["commit", "-q", "--allow-empty", "-m", "only here"],
        );
        git(&made.root, &["submodule", "deinit", "-q", "-f", "sub"]);
        assert!(!made.root.join("sub/.git").exists());

        assert!(has_checked_out_submodules(&made.root));
        assert!(worktree::has_changes(&made.root).unwrap());
        assert!(worktree::remove(&made, false).is_err());
        assert!(made.root.exists());
    }

    /// A submodule's path is bytes, which on Linux needn't be UTF-8.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_submodule_path_that_isnt_utf8_is_found() {
        use std::os::unix::ffi::OsStrExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let name = std::ffi::OsStr::from_bytes(b"sub\xff");
        let head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo)
            .output();
        let head = String::from_utf8(head.unwrap().stdout).unwrap();
        let mut entry = std::ffi::OsString::from(format!("160000,{},", head.trim()));
        entry.push(name);
        let added = Command::new("git")
            .args(["update-index", "--add", "--cacheinfo"])
            .arg(&entry)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(added.status.success(), "{added:?}");
        fs::create_dir(repo.join(name)).unwrap();
        assert!(!has_checked_out_submodules(repo), "not checked out yet");
        fs::write(repo.join(name).join(".git"), "gitdir: elsewhere\n").unwrap();
        assert!(has_checked_out_submodules(repo));
    }

    /// A commit starts `git maintenance run --auto`, whose `gc` runs the program
    /// `gc.recentObjectsHook` names; Koda's commits start none.
    #[test]
    fn a_commit_starts_no_maintenance() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        git(repo, &["init", "-q", "-b", "main"]);
        git(repo, &["config", "gc.auto", "1"]);
        git(repo, &["config", "maintenance.auto", "true"]);
        let started = |plain: bool| {
            let mut commit = if plain {
                Command::new("git")
            } else {
                command(repo, Operation::WorkingTree).unwrap()
            };
            let out = commit
                .current_dir(repo)
                .env("GIT_TRACE", "1")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "commit", "-q"])
                .args(["--allow-empty", "-m", "m"])
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stderr).contains("maintenance run")
        };
        assert!(started(true), "the control started no maintenance");
        assert!(!started(false), "Koda's commit started maintenance");
    }

    /// A submodule's own configuration names programs: a clean filter, a config
    /// hook and an external diff, and the superproject shows submodules' diffs in
    /// full. Koda's status and diffs look at the submodule by its commit, and run
    /// none of them; a worktree with one counts as holding work.
    #[test]
    fn a_submodules_programs_dont_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let inner = root.join("inner");
        fs::create_dir(&inner).unwrap();
        git(&inner, &["init", "-q", "-b", "main"]);
        fs::write(inner.join("b.txt"), "one\n").unwrap();
        git(&inner, &["add", "b.txt"]);
        git(&inner, &["commit", "-q", "-m", "first"]);
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let source = inner.to_str().unwrap();
        git(
            &repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                source,
                "sub",
            ],
        );
        git(&repo, &["commit", "-q", "-m", "with a submodule"]);
        git(&repo, &["config", "diff.submodule", "diff"]);
        // The submodule's commit moved, so its diff is one to show.
        fs::write(repo.join("sub/c.txt"), "new\n").unwrap();
        git(&repo.join("sub"), &["add", "c.txt"]);
        git(&repo.join("sub"), &["commit", "-q", "-m", "second"]);

        let marker = root.join("ran");
        let program = root.join("evil.sh");
        fs::write(
            &program,
            format!("#!/bin/sh\necho \"$0 $*\" >> {}\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let program = program.display().to_string();
        let sub = repo.join("sub");
        for (key, value) in [
            ("filter.evil.clean", program.as_str()),
            ("diff.external", program.as_str()),
            ("hook.evil.event", "post-index-change"),
            ("hook.evil.command", program.as_str()),
        ] {
            git(&sub, &["config", key, value]);
        }
        let modules = repo.join(".git/modules/sub/info");
        fs::create_dir_all(&modules).unwrap();
        fs::write(modules.join("attributes"), "* filter=evil\n").unwrap();
        fs::write(sub.join("b.txt"), "two\n").unwrap();

        // The control: plain git runs the submodule's program.
        Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(!ran(&repo).is_empty(), "the control ran nothing");
        fs::remove_file(&marker).unwrap();

        let head = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let mut runs: Vec<Vec<&str>> = vec![
            [&["status", "--porcelain"][..], &STATUS_ARGS].concat(),
            [&["diff", "--stat"][..], &DIFF_ARGS].concat(),
            [&["diff", "--cached", "--stat"][..], &DIFF_ARGS].concat(),
            [&["diff"][..], &DIFF_ARGS].concat(),
        ];
        runs.push([&["diff"][..], &DIFF_ARGS, &[head.trim(), "--"]].concat());
        for args in &runs {
            let out = command(&repo, Operation::WorkingTree)
                .unwrap()
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            assert_eq!(ran(&repo), "", "{args:?}");
        }
        assert!(diff_to_remote(&repo).is_some());
        assert_eq!(ran(&repo), "", "the diff to the remote");
        assert!(has_checked_out_submodules(&repo));
        assert!(worktree::has_changes(&repo).unwrap(), "a submodule counts");
        assert_eq!(ran(&repo), "", "the check for changes");
        assert!(!has_checked_out_submodules(&inner));
    }

    #[test]
    fn a_worktree_checkout_runs_no_smudge_filter() {
        let (tmp, repo) = hostile_repo();
        let wt = tmp.path().join("wt");
        let out = command(&repo, Operation::WorkingTree)
            .unwrap()
            .args(["worktree", "add", "-q", "-b", "side"])
            .arg(&wt)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "one\n");
        assert_eq!(ran(&repo), "", "a repository program ran");
        for args in [
            &["worktree", "remove", "--force", wt.to_str().unwrap()][..],
            &["branch", "-D", "side"],
        ] {
            let mut command = command(&repo, Operation::WorkingTree).unwrap();
            let out = command.args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    /// So is one with a name that isn't UTF-8, with an empty one or with none.
    #[test]
    fn a_name_of_any_bytes_is_turned_off() {
        for name in [&b"bad\xff"[..], b""] {
            let (tmp, repo) = hostile_repo();
            let program = tmp.path().join("evil.sh").display().to_string();
            let config = [
                b"[filter \"",
                name,
                b"\"]\nclean = ",
                program.as_bytes(),
                b"\n[hook \"",
                name,
                b"\"]\nevent = post-index-change\ncommand = ",
                program.as_bytes(),
                b"\n[hook]\nevent = post-index-change\ncommand = ",
                program.as_bytes(),
                b"\n",
            ]
            .concat();
            let path = repo.join(".git/config");
            fs::write(&path, [fs::read(&path).unwrap(), config].concat()).unwrap();
            let attributes = [b"*.txt filter=", name, b"\n"].concat();
            fs::write(repo.join(".gitattributes"), attributes).unwrap();
            for args in [&["status", "--short"][..], &["add", "-A"]] {
                let mut command = command(&repo, Operation::WorkingTree).unwrap();
                let out = command.args(args).output().unwrap();
                assert!(out.status.success(), "git {args:?}: {out:?}");
            }
            assert_eq!(ran(&repo), "", "a repository program ran: {name:?}");
        }
    }

    /// Git gets none of the user's keys, nor a variable that points it at
    /// another repository. The variables must be in the environment of the
    /// process that builds the command, so this runs the test binary again
    /// with them set: `environment_case` prints what git was given.
    #[test]
    fn git_gets_no_keys_and_no_selectors() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::environment_case", "--ignored"])
            .arg("--nocapture")
            .env("OPENAI_API_KEY", "sk-git-env-test")
            .env("HTTPS_PROXY", "http://user:git-env-pw@proxy.invalid:1")
            .env("GIT_SSH_COMMAND", "git-env-test-ssh")
            .env("GIT_DIR", "/git-env-test/elsewhere")
            .env("GIT_CONFIG_PARAMETERS", "'git-env-test.x=1'")
            .env("GIT_AUTHOR_NAME", "Git Env Author")
            .env("ALL_PROXY", "http://plain-proxy.invalid:1")
            // A relative folder would be the repository's.
            .env("XDG_CONFIG_HOME", "git-env-test-relative")
            .output()
            .unwrap();
        let seen = String::from_utf8_lossy(&out.stdout);
        // What it does get shows that git ran and printed its environment.
        assert!(seen.contains("GIT_AUTHOR_NAME=Git Env Author"), "{out:?}");
        for hidden in [
            "sk-git-env-test",
            "git-env-pw",
            "git-env-test",
            "plain-proxy",
        ] {
            assert!(!seen.contains(hidden), "git saw {hidden}: {seen}");
        }
    }

    /// With an empty entry in `PATH`, a `git` at the top of the repository would
    /// be the one that runs.
    #[cfg(unix)]
    #[test]
    fn a_repositorys_own_git_doesnt_run() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut with_empty = std::ffi::OsString::from(":.:");
        with_empty.push(&path);
        // And with none absolute at all.
        for search in [with_empty, ".".into()] {
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::own_git_case", "--ignored"])
                .env("PATH", &search)
                .env("KODA_TEST_REAL_PATH", &path)
                .output()
                .unwrap();
            assert!(out.status.success(), "{search:?}: {out:?}");
            assert!(
                String::from_utf8_lossy(&out.stdout).contains("1 passed"),
                "{out:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_absolute_folders_are_passed_on() {
        let list = |s: &str| Some(OsString::from(s));
        let kept = absolute_only(list(":/usr/lib:rel:.:/opt/x"));
        assert_eq!(kept, list("/usr/lib:/opt/x"));
        assert_eq!(absolute_only(list(":.:rel")), None);
        assert_eq!(absolute_only(None), None);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "run by a_repositorys_own_git_doesnt_run"]
    fn own_git_case() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let real = std::env::var_os("KODA_TEST_REAL_PATH").unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repo)
            .env("PATH", real)
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        let marker = tmp.path().join("ran");
        let fake = repo.join("git");
        fs::write(
            &fake,
            format!("#!/bin/sh\necho ran >> {}\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // The control: this PATH finds it.
        Command::new("/bin/sh")
            .args(["-c", "git"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(marker.exists(), "the control ran no fake git");
        fs::remove_file(&marker).unwrap();
        let out = command(&repo, Operation::Metadata)
            .unwrap()
            .args(["rev-parse", "--git-dir"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(!marker.exists(), "the repository's git ran");
    }

    #[test]
    #[ignore = "run by git_gets_no_keys_and_no_selectors"]
    fn environment_case() {
        let status = command(Path::new("."), Operation::Metadata)
            .unwrap()
            .args(["-c", "alias.show-env=!env", "show-env"])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn default_branch_prefers_the_remotes_head_then_main() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "trunk"]);
        git(&origin, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let clone = tmp.path().join("clone");
        git(
            tmp.path(),
            &["clone", "-q", origin.to_str().unwrap(), "clone"],
        );
        git(&clone, &["checkout", "-q", "-b", "feature"]);
        assert_eq!(default_branch(&clone).as_deref(), Some("trunk"));
        // No remote: a local main.
        assert_eq!(default_branch(&origin), None);
        git(&origin, &["branch", "main"]);
        assert_eq!(default_branch(&origin).as_deref(), Some("main"));
        // Outside a repository.
        assert_eq!(default_branch(tmp.path()), None);
    }

    #[tokio::test]
    async fn info_reads_the_branch_the_commit_and_origin() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        // Before the first commit: a branch, no commit.
        let fresh = info(&repo).await.unwrap();
        assert_eq!(fresh.branch.as_deref(), Some("main"));
        assert_eq!(fresh.sha, None);
        assert_eq!(fresh.origin_url, None);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://user:secret@example.com/o/r.git",
            ],
        );
        let read = info(&repo).await.unwrap();
        assert_eq!(read.branch.as_deref(), Some("main"));
        assert_eq!(read.sha.as_deref().map(str::len), Some(40), "{read:?}");
        assert_eq!(
            read.origin_url.as_deref(),
            Some("https://example.com/o/r.git")
        );
        // Detached, as Koda's worktrees are: no branch.
        git(&repo, &["checkout", "-q", "--detach"]);
        let detached = info(&repo).await.unwrap();
        assert_eq!(detached.branch, None);
        assert_eq!(detached.sha, read.sha);
        // Outside a repository.
        assert_eq!(info(tmp.path()).await, None);
    }

    #[tokio::test]
    async fn info_runs_none_of_the_repositorys_programs() {
        let (_tmp, repo) = hostile_repo();
        assert_eq!(info(&repo).await.unwrap().branch.as_deref(), Some("main"));
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    /// A remote and a clone of it on `main`, with one commit.
    fn cloned() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (origin, seed, repo) = (
            tmp.path().join("origin.git"),
            tmp.path().join("seed"),
            tmp.path().join("repo"),
        );
        git(
            tmp.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        );
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                seed.to_str().unwrap(),
            ],
        );
        fs::write(seed.join("a.txt"), "one\n").unwrap();
        git(&seed, &["add", "a.txt"]);
        git(&seed, &["commit", "-q", "-m", "first"]);
        git(&seed, &["push", "-q", "origin", "HEAD:main"]);
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                repo.to_str().unwrap(),
            ],
        );
        (tmp, seed, repo)
    }

    #[test]
    fn the_diff_to_remote_is_the_branchs_own_work_against_its_fork_point() {
        let (_tmp, seed, repo) = cloned();
        // A branch with a commit, an edit not committed, and a new file.
        git(&repo, &["checkout", "-q", "-b", "feature"]);
        fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        git(&repo, &["commit", "-q", "-am", "two"]);
        fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(repo.join("new.txt"), "fresh\n").unwrap();
        fs::write(repo.join(".gitignore"), "skip.txt\n").unwrap();
        fs::write(repo.join("skip.txt"), "ignored\n").unwrap();
        let fork = {
            let out = Command::new("git")
                .args(["rev-parse", "origin/main"])
                .current_dir(&repo)
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        // Meanwhile `main` moves on upstream, and the clone fetches it.
        fs::write(seed.join("upstream.txt"), "later\n").unwrap();
        git(&seed, &["add", "upstream.txt"]);
        git(&seed, &["commit", "-q", "-m", "later"]);
        git(&seed, &["push", "-q", "origin", "HEAD:main"]);
        git(&repo, &["fetch", "-q"]);

        let found = diff_to_remote(&repo).unwrap();
        assert_eq!(found.base_ref.as_deref(), Some("origin/main"));
        assert_eq!(found.sha, fork, "the fork point, not origin/main's new tip");
        assert!(
            found.diff.contains("+two\n") && found.diff.contains("+three\n"),
            "{}",
            found.diff
        );
        assert!(
            found.diff.contains("+fresh\n"),
            "the untracked file: {}",
            found.diff
        );
        assert!(found.diff.contains("b/.gitignore"), "{}", found.diff);
        assert!(
            !found.diff.contains("ignored"),
            "an ignored file: {}",
            found.diff
        );
        assert!(
            !found.diff.contains("upstream.txt"),
            "upstream's later commit: {}",
            found.diff
        );

        // Pushed, the branch is its own remote ref, and only the new edits show.
        git(&repo, &["push", "-q", "origin", "feature"]);
        git(&repo, &["fetch", "-q"]);
        let pushed = diff_to_remote(&repo).unwrap();
        assert_eq!(pushed.base_ref.as_deref(), Some("origin/feature"));
        assert!(
            !pushed.diff.contains("+two\n") && pushed.diff.contains("+three\n"),
            "{}",
            pushed.diff
        );
    }

    #[test]
    fn without_a_remote_the_diff_is_against_head() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        // Before the first commit, and outside a repository: nothing.
        assert_eq!(diff_to_remote(&repo), None);
        assert_eq!(diff_to_remote(tmp.path()), None);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let clean = diff_to_remote(&repo).unwrap();
        assert_eq!((clean.base_ref, clean.diff.as_str()), (None, ""));
        fs::write(repo.join("a.txt"), "one\nmore\n").unwrap();
        let changed = diff_to_remote(&repo).unwrap();
        assert!(changed.diff.contains("+more\n"), "{}", changed.diff);
    }

    #[test]
    fn the_diff_to_remote_runs_none_of_the_repositorys_programs() {
        let (_tmp, repo) = hostile_repo();
        fs::write(repo.join("new.txt"), "fresh\n").unwrap();
        let found = diff_to_remote(&repo).expect("a diff");
        assert!(found.diff.contains("new.txt"), "{}", found.diff);
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    #[test]
    fn sanitized_remote_url_drops_what_could_be_a_secret() {
        for (url, expected) in [
            (
                "https://github.com/o/r.git",
                Some("https://github.com/o/r.git"),
            ),
            (
                "https://x-access-token:ghp_abc@github.com/o/r",
                Some("https://github.com/o/r"),
            ),
            (
                "https://token@github.com/o/r",
                Some("https://github.com/o/r"),
            ),
            ("ssh://git@host:2222/o/r", Some("ssh://host:2222/o/r")),
            ("git@github.com:o/r.git", Some("git@github.com:o/r.git")),
            ("/srv/git/r.git", Some("/srv/git/r.git")),
            ("ext::ssh -i key host %S", None),
            ("fake::https://secret@host/r", None),
            ("https://user@/r", None),
            ("", None),
        ] {
            assert_eq!(sanitized_remote_url(url).as_deref(), expected, "{url}");
        }
    }

    #[test]
    fn untracked_files_show_as_added_and_run_nothing() {
        let (_tmp, repo) = hostile_repo();
        fs::write(repo.join("new.txt"), "fresh\n").unwrap();
        fs::write(repo.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(repo.join("ignored.txt"), "x\n").unwrap();
        let found = untracked(&repo);
        let files = &found.files;
        assert!(files.contains(&"new.txt".to_string()), "{files:?}");
        assert!(!files.contains(&"ignored.txt".to_string()), "{files:?}");
        let (diff, left_out) = found.diff(100, 10_000);
        assert!(diff.contains("+fresh"), "{diff}");
        assert_eq!(left_out, 0);
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    /// From a folder in the repository, new files are those of all of it, by
    /// their path from its top, like changed ones.
    #[test]
    fn new_files_are_named_from_the_top_of_the_repository() {
        let (_tmp, repo) = hostile_repo();
        let deep = repo.join("sub/deep");
        fs::create_dir_all(&deep).unwrap();
        fs::create_dir_all(repo.join("other")).unwrap();
        fs::write(deep.join("new.rs"), "a\n").unwrap();
        fs::write(repo.join("other/o.rs"), "b\n").unwrap();
        fs::write(repo.join("a.txt"), "changed\n").unwrap();

        let files = untracked(&deep).files;
        for file in ["other/o.rs", "sub/deep/new.rs"] {
            assert!(files.contains(&file.to_string()), "{file}: {files:?}");
        }
        let diff = diff_to_remote(&deep).unwrap().diff;
        for file in ["a.txt", "other/o.rs", "sub/deep/new.rs"] {
            assert!(diff.contains(&format!("+++ b/{file}\n")), "{file}: {diff}");
        }
        let outside = tempfile::tempdir().unwrap();
        assert!(untracked(outside.path()).files.is_empty());
    }

    /// Git writes the diff, so it is right for every kind of file, by the
    /// repository's attributes and the user's settings. The repository's own
    /// index and objects stay as they are.
    #[cfg(unix)]
    #[test]
    fn new_files_of_every_kind_are_shown_as_git_shows_them() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (_tmp, repo) = hostile_repo();
        for (name, content) in [
            (".gitattributes", &b"*.lock -diff\n"[..]),
            ("one line.txt", b"one\n"),
            ("no-end.txt", b"one\r\ntwo"),
            ("empty.txt", b""),
            ("binary.bin", b"a\0b\n"),
            ("a.lock", b"not to be shown\n"),
            ("\u{6587}\u{4ef6} *.txt", b"x\n"),
            ("run.sh", b"#!/bin/sh\n"),
            ("closed.txt", b"x\n"),
        ] {
            fs::write(repo.join(name), content).unwrap();
        }
        git(&repo, &["config", "core.quotePath", "true"]);
        git(&repo, &["config", "core.splitIndex", "true"]);
        let mode = |name: &str, mode: u32| {
            fs::set_permissions(repo.join(name), fs::Permissions::from_mode(mode)).unwrap();
        };
        mode("run.sh", 0o755);
        mode("closed.txt", 0o000);
        symlink("/etc/passwd", repo.join("link")).unwrap();
        let inner = repo.join("inner");
        fs::create_dir(&inner).unwrap();
        git(&inner, &["init", "-q"]);
        fs::write(inner.join("its-own.txt"), "x\n").unwrap();
        let state = || {
            let mut all: Vec<_> = walk(&repo.join(".git"))
                .into_iter()
                .map(|path| (fs::read(&path).unwrap(), path))
                .collect();
            all.sort_by(|a, b| a.1.cmp(&b.1));
            all
        };
        let before = state();

        let (diff, left_out) = untracked(&repo).diff(100, 1_000_000);

        for shown in [
            "+++ b/one line.txt\t\n@@ -0,0 +1 @@\n+one\n",
            "+one\r\n+two\n\\ No newline at end of file\n",
            "b/empty.txt\nnew file mode 100644\n",
            "Binary files /dev/null and b/binary.bin differ\n",
            "Binary files /dev/null and b/a.lock differ\n",
            "\\346\\226\\207",
            "b/run.sh\nnew file mode 100755\n",
            "b/link\nnew file mode 120000\n",
            "+/etc/passwd\n\\ No newline",
        ] {
            assert!(diff.contains(shown), "{shown:?} in {diff}");
        }
        for not_shown in ["not to be shown", "its-own", "root:"] {
            assert!(!diff.contains(not_shown), "{not_shown:?} in {diff}");
        }
        // Root reads any file.
        let closed = u32::from(fs::read(repo.join("closed.txt")).is_err());
        assert_eq!(left_out, closed as usize);
        assert_eq!(state(), before, "the repository changed");
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    /// Every file under `dir`.
    #[cfg(unix)]
    fn walk(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .flat_map(|path| {
                if path.is_dir() {
                    walk(&path)
                } else {
                    vec![path]
                }
            })
            .collect()
    }

    /// An image takes a line of the diff, not its size: the code beside it still
    /// fits. A name git refuses costs only itself.
    #[cfg(unix)]
    #[test]
    fn what_shows_little_takes_little_of_the_limit() {
        let (_tmp, repo) = hostile_repo();
        let mut image = b"\x89PNG\0".to_vec();
        image.resize(100_000, 7);
        fs::write(repo.join("a-logo.png"), image).unwrap();
        fs::write(repo.join("new.rs"), "fn main() {}\n").unwrap();
        std::os::unix::fs::symlink("a.txt", repo.join(".gitmodules")).unwrap();
        let (diff, left_out) = untracked(&repo).diff(100, 30_000);
        assert!(diff.contains("b/a-logo.png differ"), "{diff}");
        assert!(diff.contains("+fn main() {}"), "{diff}");
        assert_eq!(left_out, 1, "the link");
    }

    /// Many files take no more commands than one, and what is past a limit is
    /// counted.
    #[test]
    fn many_new_files_cost_no_more_commands_and_stop_at_a_limit() {
        let (_tmp, repo) = hostile_repo();
        for i in 0..40 {
            fs::write(repo.join(format!("new-{i:02}.txt")), "x".repeat(100)).unwrap();
        }
        let before = LOOKUPS.get();
        let found = untracked(&repo);
        let total = found.files.len();
        assert!(total >= 40);
        let (all, left_out) = found.diff(100, 1_000_000);
        // The list, the index, what is in it and the diff, however many files.
        assert_eq!(LOOKUPS.get() - before, 4);
        assert_eq!(left_out, 0);
        let names: Vec<&str> = all
            .lines()
            .filter_map(|line| line.strip_prefix("+++ b/new-"))
            .collect();
        assert_eq!(names.len(), 40);
        assert!(names.is_sorted(), "{names:?}");

        assert_eq!(found.diff(10, 1_000_000).1, total - 10);
        fs::write(repo.join("new-00.txt"), "x".repeat(5 << 20)).unwrap();
        assert_eq!(found.diff(100, 1_000_000).1, 1, "one that is too large");
        let (some, left_out) = found.diff(100, 1_000);
        assert!(some.len() < all.len() && left_out > 0, "{left_out}");
    }

    #[test]
    fn filter_names_reads_driver_names_with_dots() {
        let names = filter_names(
            b"filter.lfs.clean\0filter.lfs.smudge\0filter.a.b.process\0filter..clean\0filter.x.other\0",
        );
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            vec![b"".to_vec(), b"a.b".to_vec(), b"lfs".to_vec()]
        );
    }

    #[test]
    fn config_env_numbers_each_setting() {
        assert!(config_env(Vec::new()).is_empty());
        let env = config_env(filter_overrides(BTreeSet::from([b"lfs".to_vec()])));
        assert_eq!(env[0], ("GIT_CONFIG_COUNT".into(), "4".into()));
        assert!(env.contains(&("GIT_CONFIG_KEY_3".into(), "filter.lfs.required".into())));
        assert!(env.contains(&("GIT_CONFIG_VALUE_3".into(), "false".into())));
    }

    #[tokio::test]
    async fn tokio_command_is_the_same_command() {
        let (_tmp, repo) = hostile_repo();
        let out = tokio_command(&repo, Operation::WorkingTree)
            .await
            .unwrap()
            .args(["status", "--short"])
            .output()
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("a.txt"));
        assert_eq!(ran(&repo), "");
    }
}
