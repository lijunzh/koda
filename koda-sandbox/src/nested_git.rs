//! Repositories inside the folders a command may write, such as every
//! repository in a session opened on the folder that holds them.
//!
//! The project's own `.git` is read-only as a whole. In one further down, git
//! runs hooks, and programs its settings name, outside the sandbox at the
//! user's next `git status` or commit, so a command mustn't write those.
//!
//! On macOS the rule is that of Claude Code's `sandbox-runtime`: a pattern
//! covers `.git/hooks` and `.git/config` at any depth, there or not yet, and
//! the rest stays writable, so that a command can commit. The rules name
//! paths, so what holds a protected path can't be renamed either: a repository
//! moved to a temp folder, given a hook and moved back would get past them.
//!
//! On Linux, where a mount needs something to cover, the repositories already
//! there are looked up, a few folders deep, and each `.git` is read-only as a
//! whole. Claude Code covers only the two there as well, and binds the folders
//! above, writable, to hold them in place. A bind follows a link, and a
//! command running beside this one can put a link where a folder was a moment
//! ago: that would open what it leads to, outside the project. A read-only
//! bind opens nothing.
//!
//! What this doesn't close: on macOS a worktree's `.git` file and a
//! submodule's settings, as in Claude Code; on Linux a copy of a repository
//! put in its place.

use crate::policy::SandboxPolicy;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How many folders down a repository is looked for: `group/sub/repository`
/// is found.
const DEPTH: usize = 3;

/// At most this many are looked after, those nearest the top first: bwrap's
/// start grows with the square of the number of mounts. On macOS each is a few
/// rules, and past the limit the patterns hold still.
const MOST: usize = 300;

/// The folders whose repositories are looked after: the session's own and the
/// policy's writable ones, resolved, without those inside another. Not a temp
/// folder everyone shares, where tests and tools make repositories of their
/// own.
fn roots(policy: &SandboxPolicy, project_root: &Path) -> BTreeSet<PathBuf> {
    if policy.fs.allow_git_config {
        return BTreeSet::new();
    }
    let shared: Vec<PathBuf> = ["/tmp".into(), "/var/tmp".into(), std::env::temp_dir()]
        .iter()
        .filter_map(|dir: &PathBuf| dir.canonicalize().ok())
        .collect();
    let allowed = policy.fs.allow_write.iter().map(|root| root.as_path());
    let all: Vec<PathBuf> = std::iter::once(project_root)
        .chain(allowed)
        .filter_map(|root| root.canonicalize().ok())
        .filter(|root| !shared.contains(root))
        .collect();
    let inside = |root: &PathBuf| all.iter().any(|o| o != root && root.starts_with(o));
    all.iter().filter(|r| !inside(r)).cloned().collect()
}

/// The `.git` folders of the repositories below `root`, not its own, down to
/// [`DEPTH`] and at most [`MOST`], and each folder that can't be looked into,
/// which stands for what it may hold: a command could take its own permission
/// away from a folder to hide a repository from the next one. Links aren't
/// followed: what one leads to may be outside. `node_modules` isn't searched.
fn repositories(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut level = vec![root.to_path_buf()];
    for _ in 0..DEPTH {
        let mut next = Vec::new();
        for folder in level {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name == ".git" || name == "node_modules" {
                    continue;
                }
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    match holds_repository(&entry.path()) {
                        Some(true) => found.push(entry.path().join(".git")),
                        Some(false) => {}
                        None => {
                            found.push(entry.path());
                            continue;
                        }
                    }
                    next.push(entry.path());
                }
            }
        }
        if found.len() > MOST {
            tracing::warn!(
                "{} holds more than {MOST} git repositories: the hooks and settings of some \
                 aren't closed to commands, or a command can move them",
                root.display()
            );
            found.truncate(MOST);
            break;
        }
        level = next;
    }
    found
}

/// Whether `folder` holds a repository; `None` if it, or its `.git`, is the
/// user's own and closed to them.
fn holds_repository(folder: &Path) -> Option<bool> {
    use std::io::ErrorKind::PermissionDenied;
    use std::os::unix::fs::MetadataExt as _;
    // SAFETY: `getuid` takes nothing and can't fail.
    let me = unsafe { libc::getuid() };
    // Someone else's stays closed: a command can't open it either.
    let mine = |path: &Path| path.symlink_metadata().is_ok_and(|found| found.uid() == me);
    let git = folder.join(".git");
    let closed = {
        use std::os::unix::ffi::OsStrExt as _;
        let path = std::ffi::CString::new(folder.as_os_str().as_bytes());
        // SAFETY: `access` reads a string that ends, for the time of the call.
        path.is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::X_OK) } != 0)
    };
    match git.symlink_metadata() {
        _ if closed => return if mine(folder) { None } else { Some(false) },
        Err(e) if e.kind() == PermissionDenied => {
            return if mine(folder) { None } else { Some(false) };
        }
        // A worktree's `.git` is a file, and git's to rewrite.
        Ok(found) if found.is_dir() => {}
        _ => return Some(false),
    }
    // Any of them, or no telling, so that a command can't hide a repository
    // from the next one by moving its `HEAD` away for a moment.
    let parts = ["HEAD", "config", "hooks"];
    Some(
        parts
            .iter()
            .any(|part| git.join(part).try_exists().unwrap_or(true)),
    )
}

/// The folders from below `root` down to each of `repositories`, its `.git`
/// included, outermost first: what mustn't be renamed.
#[cfg(target_os = "macos")]
fn holders(root: &Path, repositories: &[PathBuf]) -> BTreeSet<PathBuf> {
    repositories
        .iter()
        .flat_map(|git| git.ancestors().take_while(|folder| *folder != root))
        .map(Path::to_path_buf)
        .collect()
}

/// Seatbelt's rules, to go after every rule that allows a write.
///
/// `home` is where no search is made, nor above it: reading the folders
/// there makes macOS ask the user about their documents and photos. The
/// patterns hold there too, and only moving a whole repository out and back
/// isn't refused.
#[cfg(target_os = "macos")]
pub(crate) fn seatbelt_rules(policy: &SandboxPolicy, project_root: &Path, home: &Path) -> String {
    use std::fmt::Write as _;
    let mut rules = String::from("; \u{2500}\u{2500} repositories inside \u{2500}\u{2500}\n");
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    for root in roots(policy, project_root) {
        let below = format!("{}/(.*/)?", pattern(&root));
        // In either case: the disk usually takes `.GIT` for `.git`.
        let git = r"\.[gG][iI][tT]";
        let hooks = "[hH][oO][oO][kK][sS]";
        let config = r"[cC][oO][nN][fF][iI][gG](\.[wW][oO][rR][kK][tT][rR][eE][eE])?";
        // Names the folder git takes the other two from. Only a worktree's
        // own folder, further down, has one.
        let common = "[cC][oO][mM][mM][oO][nN][dD][iI][rR]";
        let closed = format!("^{below}{git}/({hooks}(/|$)|({config}|{common})$)");
        let folders = format!("^{below}{git}$");
        if !fits(&closed) || !fits(&folders) {
            tracing::warn!(
                "the sandbox can't name {}: hooks and settings of repositories in it aren't \
                 closed to commands",
                root.display()
            );
            continue;
        }
        let _ = write!(
            rules,
            "(deny file-write* (regex #\"{closed}\"))\n\
             (deny file-write-unlink (require-all (vnode-type DIRECTORY) \
             (regex #\"{folders}\")))\n"
        );
        if home.starts_with(&root) {
            continue;
        }
        for folder in holders(&root, &repositories(&root)) {
            // As a pattern, which can name a folder with brackets.
            let folder = format!("^{}$", pattern(&folder));
            if fits(&folder) {
                let _ = writeln!(
                    rules,
                    "(deny file-write-unlink (require-all (vnode-type DIRECTORY) \
                     (regex #\"{folder}\")))"
                );
            }
        }
    }
    rules
}

/// Whether a profile can hold `pattern`: one string in it that is longer than
/// `sandbox-exec` reads (1,025 bytes), or that ends early, and no command runs.
#[cfg(target_os = "macos")]
fn fits(pattern: &str) -> bool {
    pattern.len() <= 900 && !pattern.contains(['"', '\0', '\n'])
}

/// A pattern for `path` alone, without its ends.
#[cfg(target_os = "macos")]
fn pattern(path: &Path) -> String {
    let mut pattern = String::new();
    for c in path.to_string_lossy().trim_end_matches('/').chars() {
        let plain = !c.is_ascii() || c.is_ascii_alphanumeric() || "/ -_".contains(c);
        if !plain {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

/// The `.git` folders bwrap is to bind read-only, after the binds that make
/// folders writable.
#[cfg(target_os = "linux")]
pub(crate) fn read_only(policy: &SandboxPolicy, project_root: &Path) -> Vec<PathBuf> {
    roots(policy, project_root)
        .iter()
        .flat_map(|root| repositories(root))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(at: &Path) {
        std::fs::create_dir_all(at.join(".git/hooks")).unwrap();
        std::fs::write(at.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(at.join(".git/config"), "").unwrap();
    }

    #[test]
    fn finds_repositories_below_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for at in ["", "one", "group/two", "one/vendor/three", "a/b/c/deep"] {
            repository(&root.join(at));
        }
        repository(&root.join("one/node_modules/package"));
        std::fs::create_dir(root.join("worktree")).unwrap();
        std::fs::write(root.join("worktree/.git"), "gitdir: ../one/.git").unwrap();
        std::fs::create_dir_all(root.join("half-made/.git")).unwrap();
        std::os::unix::fs::symlink(root.join("one"), root.join("link")).unwrap();
        // One a command hid for the next, in three ways, and a link to one
        // elsewhere.
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |at: &str, mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(root.join(at), mode).unwrap();
        };
        for at in ["shut/inside", "blind/inside", "own"] {
            repository(&root.join(at));
        }
        mode("shut", 0o000);
        mode("blind", 0o600);
        mode("own/.git", 0o000);
        std::fs::create_dir_all(root.join("hidden/.git/hooks")).unwrap();
        std::fs::create_dir(root.join("linked")).unwrap();
        std::os::unix::fs::symlink("../one/.git", root.join("linked/.git")).unwrap();

        let mut found = repositories(&root);
        for at in ["shut", "blind", "own/.git"] {
            mode(at, 0o700);
        }
        // SAFETY: `getuid` takes nothing and can't fail.
        if unsafe { libc::getuid() } == 0 {
            return; // Nothing is closed to root.
        }
        found.sort();
        let expected = [
            "blind",
            "group/two/.git",
            "hidden/.git",
            "one/.git",
            "one/vendor/three/.git",
            "own/.git",
            "shut",
        ];
        assert_eq!(found, expected.map(|git| root.join(git)));
        #[cfg(target_os = "macos")]
        holds_what_is_above(&root, &found);
    }

    #[cfg(target_os = "macos")]
    fn holds_what_is_above(root: &Path, found: &[PathBuf]) {
        let held: Vec<_> = holders(root, found).into_iter().collect();
        let expected = [
            "blind",
            "group",
            "group/two",
            "group/two/.git",
            "hidden",
            "hidden/.git",
            "one",
            "one/.git",
            "one/vendor",
            "one/vendor/three",
            "one/vendor/three/.git",
            "own",
            "own/.git",
            "shut",
        ];
        assert_eq!(held, expected.map(|folder| root.join(folder)));
    }

    /// A profile with a string `sandbox-exec` can't read runs no command.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_long_path_stops_no_command() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let long = "a.".repeat(120);
        let deep = project.join(&long).join(&long);
        repository(&deep);
        repository(&project.join("near"));
        for root in [&project, &deep] {
            let mut policy = SandboxPolicy::strict_default();
            policy.fs.allow_write = vec![root.canonicalize().unwrap().into()];
            let script = "echo ran; echo x > near/.git/hooks/pre-commit";
            let mut command = crate::seatbelt::build_command(script, root, &policy).unwrap();
            let output = command.as_std_mut().output().unwrap();
            assert!(output.stdout.starts_with(b"ran"), "{output:?}");
        }
        assert!(!project.join("near/.git/hooks/pre-commit").exists());
    }

    #[test]
    fn looks_in_writable_folders_but_not_a_shared_temp_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("project/vault")).unwrap();
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec![
            root.join("project/vault").into(),
            root.join("project").into(),
            std::env::temp_dir().into(),
            "/tmp".into(),
        ];
        let own = root.join("own");
        std::fs::create_dir(&own).unwrap();
        let expected = BTreeSet::from([own.clone(), root.join("project")]);
        assert_eq!(roots(&policy, &own), expected);
        policy.fs.allow_git_config = true;
        assert!(roots(&policy, &own).is_empty());
    }
}
