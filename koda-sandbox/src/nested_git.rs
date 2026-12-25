//! Repositories inside the folders a command may write, such as every
//! repository in a session opened on the folder that holds them.
//!
//! The project's own `.git` is read-only as a whole. In one further down, git
//! runs hooks, and programs its settings name, outside the sandbox at the
//! user's next `git status` or commit, so a command mustn't write those.
//!
//! On macOS patterns cover those at any depth, there or not yet, as Claude
//! Code's `sandbox-runtime` covers `.git/hooks` and `.git/config`: also what
//! leads git to them from elsewhere, a `.git` that is a file, a worktree's
//! `commondir` and all of `.git/modules`. The rest stays writable, so that a
//! command can commit. The rules name paths, so what holds a protected path
//! can't be renamed either: a repository moved to a temp folder, changed and
//! moved back would get past them.
//!
//! On Linux, where a mount needs something to cover, the repositories already
//! there are looked up, and each `.git` is read-only as a whole. Claude Code
//! covers only the two there as well, and binds the folders above, writable, to
//! hold them in place. A bind follows a link, and a command running beside this
//! one can put a link where a folder was a moment ago: that would open what it
//! leads to, outside the project. A read-only bind opens nothing.
//!
//! What this doesn't close, on either: a bare repository, one kept apart from
//! its `.git` (a link, or `--separate-git-dir`), and a folder that is moved in
//! with a repository of its own; on Linux also a repository put in another
//! one's place. Following a `.git` to where it leads was tried and left out: a
//! command can write what it says, so it would choose what Koda reads and
//! closes.

use crate::policy::SandboxPolicy;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How many folders down every repository is found: `group/sub/repository` is.
const DEPTH: usize = 3;

/// How many files and folders are gone past before the search stops going
/// deeper than [`DEPTH`], so that a project of usual size is searched whole and
/// a very large one costs each command little: 30 to 50 ms on a Mac, against 15
/// for [`DEPTH`] alone.
const ENTRIES: usize = 10_000;

/// At most this many are looked after, those nearest the top first, and
/// repositories before worktrees: bwrap's start grows with the square of the
/// number of mounts. On macOS each is a few rules, and past the limit the
/// patterns hold still.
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

/// The folders in a home folder that macOS asks the user about before a
/// program may look into them, and that hold no project.
#[cfg(target_os = "macos")]
const ASKED_ABOUT: [&str; 10] = [
    "Applications",
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
    "Public",
    ".Trash",
];

/// The `.git` of each repository and worktree below `root`, not its own: down to
/// [`DEPTH`], deeper while no more than `entries` are gone past, and at most
/// [`MOST`]. Also each folder that can't be looked into, which stands for what
/// it may hold: a command could take its own permission away from a folder to
/// hide a repository from the next one. Links aren't followed: what one leads
/// to may be outside. `node_modules` isn't searched, nor is a folder that `skip`
/// names.
fn repositories(root: &Path, entries: usize, skip: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut worktrees = Vec::new();
    let mut past = 0;
    let mut depth = 0;
    let mut level = vec![root.to_path_buf()];
    while !level.is_empty() && found.len() <= MOST && (depth < DEPTH || past < entries) {
        let mut next = Vec::new();
        for folder in level {
            if depth >= DEPTH && past >= entries {
                break;
            }
            let Ok(listed) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in listed.flatten() {
                past += 1;
                let name = entry.file_name();
                let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
                let path = entry.path();
                if !is_folder || name == ".git" || name == "node_modules" || skip(&path) {
                    continue;
                }
                match git_of(&path) {
                    Git::None => {}
                    Git::Repository(git) => found.push(git),
                    Git::Worktree(git) => worktrees.push(git),
                    Git::Shut => {
                        found.push(path);
                        continue;
                    }
                }
                next.push(path);
            }
        }
        level = next;
        depth += 1;
    }
    found.extend(worktrees);
    if found.len() > MOST {
        tracing::warn!(
            "{} holds more than {MOST} git repositories and worktrees: what git runs in some \
             isn't closed to commands, or a command can move them",
            root.display()
        );
        found.truncate(MOST);
    }
    found
}

/// What a folder has of git's.
enum Git {
    None,
    /// A `.git` folder.
    Repository(PathBuf),
    /// A `.git` file, as a worktree and a submodule have.
    Worktree(PathBuf),
    /// No telling: it is the user's own, and closed to them.
    Shut,
}

fn git_of(folder: &Path) -> Git {
    use std::io::ErrorKind::PermissionDenied;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes());
    // SAFETY: `access` reads a string that ends, for the time of the call.
    let shut =
        path.is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::X_OK) } != 0);
    let git = folder.join(".git");
    match git.symlink_metadata() {
        Err(e) if !shut && e.kind() != PermissionDenied => Git::None,
        Ok(found) if !shut && found.is_dir() => Git::Repository(git),
        Ok(found) if !shut && found.is_file() => Git::Worktree(git),
        Ok(_) if !shut => Git::None,
        // Someone else's stays closed: a command can't open it either.
        _ => {
            // SAFETY: `getuid` takes nothing and can't fail.
            let me = unsafe { libc::getuid() };
            match folder.symlink_metadata() {
                Ok(found) if found.uid() == me => Git::Shut,
                _ => Git::None,
            }
        }
    }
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
/// In a session on the user's `home` the search leaves out the folders macOS
/// asks about ([`ASKED_ABOUT`]), and above it there is none. The patterns hold
/// there too, and only moving a whole repository out and back isn't refused.
#[cfg(target_os = "macos")]
pub(crate) fn seatbelt_rules(policy: &SandboxPolicy, project_root: &Path, home: &Path) -> String {
    use std::fmt::Write as _;
    let mut rules = String::from("; \u{2500}\u{2500} repositories inside \u{2500}\u{2500}\n");
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let git = any_spelling(".git");
    for root in roots(policy, project_root) {
        let any_git = format!("{}/(.*/)?{git}", pattern(&root));
        let mut patterns = vec![format!("{any_git}$")];
        patterns.extend(closed_in(&any_git));
        let search = home == root || !home.starts_with(&root);
        let found = if search {
            let asked_about = |path: &Path| {
                root == home
                    && path.parent() == Some(&root)
                    && ASKED_ABOUT.iter().any(|name| path.ends_with(name))
            };
            repositories(&root, ENTRIES, asked_about)
        } else {
            Vec::new()
        };
        for closed in patterns {
            let closed = format!("^{closed}");
            if fits(&closed) {
                let _ = writeln!(rules, "(deny file-write* (regex #\"{closed}\"))");
            } else {
                tracing::warn!(
                    "the sandbox can't name {}: hooks and settings of repositories in it \
                     aren't closed to commands",
                    root.display()
                );
            }
        }
        for folder in holders(&root, &found) {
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

/// What git runs, or finds what it runs by, in the repository's own folder that
/// `git` is the pattern of: its hooks, its settings and the two files that name
/// another folder for them, there and in a worktree's folder, and submodules
/// whole. The rest of a worktree's folder is its index and its log.
#[cfg(target_os = "macos")]
fn closed_in(git: &str) -> Vec<String> {
    let names = ["config", "config.worktree", "commondir", "gitdir"].map(any_spelling);
    let [hooks, modules, worktrees] = ["hooks", "modules", "worktrees"].map(any_spelling);
    let mut closed = vec![
        format!("{git}/{hooks}(/|$)"),
        format!("{git}/{modules}(/|$)"),
        format!("{git}/{worktrees}(/[^/]+)?$"),
    ];
    for name in names {
        closed.push(format!("{git}/{name}$"));
        closed.push(format!("{git}/{worktrees}/[^/]+/{name}$"));
    }
    closed
}

/// A pattern for every spelling of `name` that the Mac's disk takes for it: in
/// either case, and with the three letters that Unicode folds into its own, such
/// as the long s. A command could make `hooks` by such a name where a repository
/// has none, and git would find it.
#[cfg(target_os = "macos")]
fn any_spelling(name: &str) -> String {
    let mut pattern = String::new();
    let mut rest = name;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("fi") {
            pattern.push_str("([fF][iI]|\u{fb01})");
            rest = after;
            continue;
        }
        match c {
            's' => pattern.push_str("([sS]|\u{17f})"),
            'k' => pattern.push_str("([kK]|\u{212a})"),
            c if c.is_ascii_lowercase() => {
                pattern.extend(['[', c, c.to_ascii_uppercase(), ']']);
            }
            c => pattern.extend(['\\', c]),
        }
        rest = rest.strip_prefix(c).unwrap_or_default();
    }
    pattern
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

/// What bwrap is to bind read-only, after the binds that make folders writable:
/// each `.git`, a worktree's file included.
#[cfg(target_os = "linux")]
pub(crate) fn read_only(policy: &SandboxPolicy, project_root: &Path) -> Vec<PathBuf> {
    roots(policy, project_root)
        .iter()
        .flat_map(|root| repositories(root, ENTRIES, |_| false))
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
        for at in ["", "one", "group/two", "one/vendor/three", "a/b/c/d/deep"] {
            repository(&root.join(at));
        }
        repository(&root.join("one/node_modules/package"));
        std::fs::create_dir(root.join("worktree")).unwrap();
        std::fs::write(root.join("worktree/.git"), "gitdir: ../one/.git").unwrap();
        std::fs::create_dir_all(root.join("half-made/.git")).unwrap();
        // Left out by name.
        repository(&root.join("Documents"));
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

        let mut found = repositories(&root, ENTRIES, |path| path.ends_with("Documents"));
        for at in ["shut", "blind", "own/.git"] {
            mode(at, 0o700);
        }
        // SAFETY: `getuid` takes nothing and can't fail.
        if unsafe { libc::getuid() } == 0 {
            return; // Nothing is closed to root.
        }
        found.sort();
        let expected = [
            "a/b/c/d/deep/.git",
            "blind",
            "group/two/.git",
            "half-made/.git",
            "hidden/.git",
            "one/.git",
            "one/vendor/three/.git",
            "own/.git",
            "shut",
            "worktree/.git",
        ];
        assert_eq!(found, expected.map(|git| root.join(git)));
        #[cfg(target_os = "macos")]
        holds_what_is_above(&root, &found);
    }

    #[cfg(target_os = "macos")]
    fn holds_what_is_above(root: &Path, found: &[PathBuf]) {
        let held: Vec<_> = holders(root, found).into_iter().collect();
        let expected = [
            "a",
            "a/b",
            "a/b/c",
            "a/b/c/d",
            "a/b/c/d/deep",
            "a/b/c/d/deep/.git",
            "blind",
            "group",
            "group/two",
            "group/two/.git",
            "half-made",
            "half-made/.git",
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
            "worktree",
            "worktree/.git",
        ];
        assert_eq!(held, expected.map(|folder| root.join(folder)));
    }

    /// Past the limits a repository goes before a worktree, and before one
    /// further down; three folders down all are found, however much is there.
    #[test]
    fn keeps_repositories_before_worktrees_and_near_ones_before_deep_ones() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for n in 0..=MOST {
            let worktree = root.join(format!("worktree-{n}"));
            std::fs::create_dir(&worktree).unwrap();
            std::fs::write(worktree.join(".git"), "gitdir: x").unwrap();
        }
        repository(&root.join("a/b/three"));
        repository(&root.join("a/b/c/four"));
        let found = repositories(root, 1, |_| false);
        assert_eq!(found.len(), MOST);
        assert!(found.contains(&root.join("a/b/three/.git")));
        assert!(!found.contains(&root.join("a/b/c/four/.git")));
        let found = repositories(root, ENTRIES, |_| false);
        assert!(found.contains(&root.join("a/b/c/four/.git")));
    }

    /// In a session on the home folder what is found is held in place too, but
    /// nothing looks into the folders macOS asks the user about.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_home_folder_is_searched_but_for_what_macos_asks_about() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        for at in ["repo/one", "Documents/two", "repo/Documents/three"] {
            repository(&home.join(at));
        }
        let mut policy = SandboxPolicy::strict_default();
        policy.fs.allow_write = vec![home.clone().into()];
        let rules = seatbelt_rules(&policy, &home, &home);
        let held = |at: &str| rules.contains(&format!("^{}$", pattern(&home.join(at))));
        assert!(held("repo/one") && held("repo/Documents/three"), "{rules}");
        assert!(!held("Documents/two"), "{rules}");
        // Nor above it.
        let above = home.join("repo");
        let rules = seatbelt_rules(&policy, &home, &above);
        assert!(!rules.contains(&pattern(&home.join("repo/one"))), "{rules}");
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
