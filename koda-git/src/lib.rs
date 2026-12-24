//! # koda-git
//!
//! One way to run `git` for everything Koda runs itself, as Codex's
//! `codex-git-utils` gives its crates one: the git context at session start,
//! a session's `gitInfo` ([`info`]),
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
//!   names, skips Git LFS downloads and never prompts;
//! - for a command that reads or writes the working tree
//!   ([`Operation::WorkingTree`]), turns off every filter driver the
//!   configuration defines.
//!
//! A diff also needs [`DIFF_ARGS`] (`--no-ext-diff --no-textconv`), which git
//! takes as arguments of `diff`, not as configuration.
//!
//! The settings are Codex's (`codex-rs/worktree/src/git.rs`).

pub mod worktree;

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::process::Command;

/// Arguments every `git diff` (and `git show`/`git log -p`) Koda runs takes:
/// no external diff program and no textconv filter.
pub const DIFF_ARGS: [&str; 2] = ["--no-ext-diff", "--no-textconv"];

/// A diff that a program reads, whatever the user's own git config says
/// (`diff.mnemonicPrefix`, `diff.noprefix`, `color.diff=always`): plain
/// `a/` and `b/` paths and no colour.
pub const PLAIN_DIFF_ARGS: [&str; 3] = ["--src-prefix=a/", "--dst-prefix=b/", "--no-color"];

/// The variables a command gets from Koda's environment, where they are set:
/// the user, the locale, where programs and the user's git configuration
/// are, the commit identity, and what git needs to reach a remote, for a
/// partial clone that fetches what it is missing. [`PROXY`] goes with them
/// where it holds no login.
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
    "PATH",
    "TMPDIR",
    "TZ",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_COLLATE",
    "LC_TIME",
    "LD_LIBRARY_PATH",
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
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "SSH_AUTH_SOCK",
];

/// The user's proxy, which a command gets unless its address holds a login
/// (`http://user:password@host`). Git's own `http.proxy` works either way.
const PROXY: &[&str] = &[
    "http_proxy",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
];

/// The configuration every command gets, as `-c` arguments.
const SAFE_CONFIG: [&str; 5] = [
    "safe.bareRepository=explicit",
    "core.hooksPath=/dev/null",
    "core.fsmonitor=",
    "attr.tree=",
    "core.attributesFile=",
];

/// What a command touches, which decides how much is turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Refs, objects and config only (`rev-parse`, `log`, `rev-list`,
    /// `branch -D`): no file in the working tree is read through a filter.
    Metadata,
    /// Reads or writes working-tree files (`status`, `diff`, `add`,
    /// `commit`, `worktree add`, `worktree remove`): the configuration's
    /// filter drivers are turned off as well, which costs one more `git
    /// config` call.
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
        command.envs(config_env(filter_overrides(configured_filters(dir)?)));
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

/// Files in `dir`'s working tree that git doesn't track and doesn't ignore,
/// relative to `dir`. Empty outside a repository.
pub fn untracked_files(dir: &Path) -> Vec<String> {
    command(dir, Operation::WorkingTree)
        .ok()
        .and_then(|mut command| {
            command
                .args(["ls-files", "--others", "--exclude-standard", "-z"])
                .output()
                .ok()
        })
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split('\0')
                .filter(|file| !file.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// An untracked `file` as a diff that adds it, as Codex's `/diff` shows
/// one: `git diff --no-index /dev/null <file>`.
pub fn untracked_diff(dir: &Path, file: &str) -> Option<String> {
    let out = command(dir, Operation::WorkingTree)
        .ok()?
        .args(["diff"])
        .args(DIFF_ARGS)
        .args(PLAIN_DIFF_ARGS)
        .args(["--no-index", "--", "/dev/null", file])
        .output()
        .ok()?;
    // 1: the files differ, which they always do here.
    matches!(out.status.code(), Some(0 | 1))
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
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
}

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
    for file in untracked_files(dir) {
        if let Some(added) = untracked_diff(dir, &file) {
            diff.push_str(&added);
        }
    }
    Some(RemoteDiff {
        sha,
        base_ref,
        diff,
    })
}

/// The hardened command without the filter overrides.
fn base(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for name in PASSED_ON {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    for name in PROXY {
        if let Some(value) = std::env::var_os(name)
            && !value.to_string_lossy().contains('@')
        {
            command.env(name, value);
        }
    }
    for setting in SAFE_CONFIG {
        command.args(["-c", setting]);
    }
    command
        .current_dir(dir)
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

/// The filter drivers the configuration in effect in `dir` defines: names
/// from `filter.<driver>.clean`, `.smudge`, `.process` and `.required`.
/// Reading config runs no filter, hook or fsmonitor.
fn configured_filters(dir: &Path) -> io::Result<BTreeSet<String>> {
    let output = base(dir)
        .args([
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            "^filter\\.",
        ])
        .output()?;
    if !output.status.success() {
        // 1: no key matched. Outside a repository git still reads the
        // global and system config, and exits 0 or 1 the same way.
        if output.status.code() == Some(1) {
            return Ok(BTreeSet::new());
        }
        return Err(io::Error::other(format!(
            "git config failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(filter_names(&output.stdout))
}

/// The driver names in `git config --null --name-only` output.
fn filter_names(stdout: &[u8]) -> BTreeSet<String> {
    String::from_utf8_lossy(stdout)
        .split('\0')
        .filter_map(|key| {
            let (driver, attribute) = key.strip_prefix("filter.")?.rsplit_once('.')?;
            (!driver.is_empty() && matches!(attribute, "clean" | "smudge" | "process" | "required"))
                .then(|| driver.to_string())
        })
        .collect()
}

/// Settings that turn each of `filters` off.
fn filter_overrides(filters: BTreeSet<String>) -> Vec<(String, String)> {
    filters
        .into_iter()
        .flat_map(|filter| {
            [
                (format!("filter.{filter}.process"), String::new()),
                (format!("filter.{filter}.clean"), String::new()),
                (format!("filter.{filter}.smudge"), String::new()),
                (format!("filter.{filter}.required"), "false".to_string()),
            ]
        })
        .collect()
}

/// `overrides` as git's environment config (`GIT_CONFIG_COUNT`,
/// `GIT_CONFIG_KEY_<n>`, `GIT_CONFIG_VALUE_<n>`), which takes a driver name
/// whatever characters it holds, unlike `-c`.
fn config_env(overrides: Vec<(String, String)>) -> Vec<(String, String)> {
    if overrides.is_empty() {
        return Vec::new();
    }
    let mut env = vec![("GIT_CONFIG_COUNT".to_string(), overrides.len().to_string())];
    for (index, (key, value)) in overrides.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{index}"), key));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value));
    }
    env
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
            .env("GIT_DIR", "/git-env-test/elsewhere")
            .env("GIT_CONFIG_PARAMETERS", "'git-env-test.x=1'")
            .env("GIT_AUTHOR_NAME", "Git Env Author")
            .env("ALL_PROXY", "http://plain-proxy.invalid:1")
            .output()
            .unwrap();
        let seen = String::from_utf8_lossy(&out.stdout);
        // What it does get shows that git ran and printed its environment.
        assert!(seen.contains("GIT_AUTHOR_NAME=Git Env Author"), "{out:?}");
        assert!(seen.contains("ALL_PROXY=http://plain-proxy"), "{seen}");
        for hidden in ["sk-git-env-test", "git-env-pw", "git-env-test"] {
            assert!(!seen.contains(hidden), "git saw {hidden}: {seen}");
        }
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
        let files = untracked_files(&repo);
        assert!(files.contains(&"new.txt".to_string()), "{files:?}");
        assert!(!files.contains(&"ignored.txt".to_string()), "{files:?}");
        let diff = untracked_diff(&repo, "new.txt").unwrap();
        assert!(diff.contains("+fresh"), "{diff}");
        assert_eq!(ran(&repo), "", "a repository program ran");
    }

    #[test]
    fn filter_names_reads_driver_names_with_dots() {
        let names = filter_names(
            b"filter.lfs.clean\0filter.lfs.smudge\0filter.a.b.process\0filter..clean\0filter.x.other\0",
        );
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            vec!["a.b".to_string(), "lfs".to_string()]
        );
    }

    #[test]
    fn config_env_numbers_each_setting() {
        assert!(config_env(Vec::new()).is_empty());
        let env = config_env(filter_overrides(BTreeSet::from(["lfs".to_string()])));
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
