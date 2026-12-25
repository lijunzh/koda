//! Commands the user allowed for good in one repository: a permission
//! prompt's "don't ask again in this repository".
//!
//! Claude Code keeps such a rule per repository (`.claude/settings.local.json`
//! at its root), and Codex for every project (`~/.codex/rules/default.rules`).
//! Koda's are per repository, in the user's own `config.toml`:
//!
//! ```toml
//! [sandbox.commands]
//! "/home/me/koda" = ["git commit *", "git push"]
//! ```
//!
//! Not in the project, where a sandboxed command could add one. A rule only
//! ever answers the question whether a command may leave the sandbox, and
//! [`crate::trust`] never asks it about a command that deletes, forces a push
//! or takes administrator rights.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// What ends a rule that covers every command starting with its words.
const ANY: &str = "*";

/// `[sandbox.commands]` as this process last read or wrote it.
fn remembered() -> &'static RwLock<BTreeMap<String, Vec<String>>> {
    static RULES: OnceLock<RwLock<BTreeMap<String, Vec<String>>>> = OnceLock::new();
    RULES.get_or_init(Default::default)
}

/// Replace what every session in the process knows of the commands allowed
/// for good, after `[sandbox.commands]` was read or written.
pub fn remember(rules: BTreeMap<String, Vec<String>>) {
    if let Ok(mut known) = remembered().write() {
        *known = rules;
    }
}

/// A rule for `words`: the command itself, or with `any` every command that
/// starts so.
pub(crate) fn rule(words: &[String], any: bool) -> Option<String> {
    let mut rule = shlex::try_join(words.iter().map(String::as_str)).ok()?;
    if any {
        rule.push(' ');
        rule.push_str(ANY);
    }
    Some(rule)
}

/// Whether every command that starts with `start`, allowed for `repository`,
/// covers `argv`: not when its other words make it something else.
pub(crate) fn start_covers(start: &[String], argv: &[String], repository: Option<&Path>) -> bool {
    koda_command::reading::lasting::covers(start, argv, &|name| {
        repository.is_some_and(|at| has_remote(at, name))
    })
}

/// The most that is read of a repository's settings, and of its index (about a
/// million files).
const MAX_TEXT: u64 = 1024 * 1024;
const MAX_INDEX: u64 = 128 * 1024 * 1024;

/// The file at `path`, when it is one and no larger than `most`. A sandboxed
/// command can put a pipe there, which would never end, or a file without end.
fn bytes_of(path: &Path, most: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let refused = |why| std::io::Error::new(std::io::ErrorKind::InvalidData, why);
    let mut options = std::fs::File::options();
    options.read(true);
    // Opening a pipe waits for its other end.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(refused("not a file"));
    }
    let mut bytes = Vec::new();
    file.take(most + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        return Err(refused("too large"));
    }
    Ok(bytes)
}

fn text_of(path: &Path) -> std::io::Result<String> {
    let bytes = bytes_of(path, MAX_TEXT)?;
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Whether `repository`'s own settings have a remote called `name`. Read from
/// the file, which no sandboxed command can write. Git takes any other name
/// for a folder, and a push to one runs that folder's hooks.
fn has_remote(repository: &Path, name: &str) -> bool {
    let Ok(config) = text_of(&repository.join(".git/config")) else {
        return false;
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    !name.is_empty()
        && name.chars().all(plain)
        && config
            .lines()
            .any(|line| line.trim() == format!("[remote \"{name}\"]"))
}

/// Whether a rule for `repository` covers `argv`.
pub(crate) fn covers(repository: &Path, argv: &[String]) -> bool {
    let Ok(rules) = remembered().read() else {
        return false;
    };
    let Some(rules) = repository.to_str().and_then(|at| rules.get(at)) else {
        return false;
    };
    rules.iter().any(|rule| {
        let any = rule.strip_suffix(ANY).filter(|rest| rest.ends_with(' '));
        match (any, shlex::split(any.unwrap_or(rule))) {
            // ` *` alone would cover everything.
            (_, None) => false,
            (Some(_), Some(words)) => start_covers(&words, argv, Some(repository)),
            (None, Some(words)) => argv == words,
        }
    })
}

/// The repository `folder` is in, as its main checkout: a worktree counts as
/// the repository it belongs to, as in Claude Code. `None` outside one.
///
/// Read from the files and not by running git, and a worktree only as far as
/// the repository knows it: a sandboxed command can write a `.git` file that
/// names any repository, but not that repository's own list of worktrees.
///
/// `None` too where git would find a bare repository first: a folder with a
/// repository's files in it, whose settings a sandboxed command can write.
pub(crate) fn repository_of(folder: &Path) -> Option<PathBuf> {
    let folder = folder.canonicalize().ok()?;
    let is_bare = |at: &Path| {
        at.join("HEAD").symlink_metadata().is_ok()
            && ["objects", "commondir"]
                .iter()
                .any(|part| at.join(part).exists())
    };
    let root = folder
        .ancestors()
        .find(|at| at.join(".git").exists() || is_bare(at))
        .filter(|at| !is_bare(at))?;
    let git = root.join(".git");
    if git.is_dir() {
        return Some(root.to_path_buf());
    }
    let main = || {
        let file = text_of(&git).ok()?;
        let named = root.join(file.strip_prefix("gitdir:")?.trim());
        let entry = named.canonicalize().ok()?;
        let worktrees = entry
            .parent()
            .filter(|at| at.file_name() == Some("worktrees".as_ref()))?;
        let back = text_of(&entry.join("gitdir")).ok()?;
        let back = entry.join(back.trim()).canonicalize().ok()?;
        let common = worktrees.parent()?;
        (back == git && common.file_name() == Some(".git".as_ref()))
            .then(|| common.parent().map(Path::to_path_buf))?
    };
    // A submodule, or a worktree its repository doesn't know, is its own.
    Some(main().unwrap_or_else(|| root.to_path_buf()))
}

/// Whether `git` in `folder` goes by more than the settings no sandboxed
/// command can write, so that no lasting yes may cover it: they take in
/// another file, there is an old list of remotes, or the repository has others
/// inside it (submodules), whose own settings name programs that a `fetch`, a
/// `pull` or an `add` runs. Read from the files; what can't be read counts.
pub(crate) fn git_goes_further(folder: &Path) -> bool {
    let own = || {
        let folder = folder.canonicalize().ok()?;
        let root = folder.ancestors().find(|at| at.join(".git").exists())?;
        let git = root.join(".git");
        // A worktree's own folder, where its index is.
        let own = if git.is_dir() {
            git
        } else {
            let file = text_of(&git).ok()?;
            root.join(file.strip_prefix("gitdir:")?.trim())
        };
        let common = match text_of(&own.join("commondir")) {
            Ok(at) => own.join(at.trim()),
            Err(_) => own.clone(),
        };
        let settings = match text_of(&common.join("config")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read.ok()?,
        };
        let includes = settings
            .lines()
            .any(|line| line.trim_start().to_lowercase().starts_with("[include"));
        let old_remotes = ["remotes", "branches"].iter().any(|name| {
            std::fs::read_dir(common.join(name)).is_ok_and(|mut entries| entries.next().is_some())
        });
        let others = root.join(".gitmodules").symlink_metadata().is_ok()
            || match bytes_of(&own.join("index"), MAX_INDEX) {
                Ok(index) => holds_repositories(&index).unwrap_or(true),
                // Nothing was ever added.
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            };
        Some(includes || old_remotes || others)
    };
    own().unwrap_or(true)
}

/// Whether git's `index` lists another repository (a submodule): an entry of
/// mode 160000. `None` for one that can't be read, such as a split index.
fn holds_repositories(index: &[u8]) -> Option<bool> {
    let number = |at: usize| -> Option<usize> {
        let bytes = index.get(at..at + 4)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?) as usize)
    };
    if index.get(..4)? != b"DIRC" {
        return None;
    }
    let (version, entries) = (number(4)?, number(8)?);
    let mut at = 12;
    for _ in 0..entries {
        // Ten numbers, the object's name (20 bytes), and the flags.
        let start = at;
        let mode = number(at + 24)?;
        match mode {
            0o160000 => return Some(true),
            0o100644 | 0o100755 | 0o120000 | 0o040000 => {}
            _ => return None,
        }
        let flags = index.get(at + 60..at + 62)?;
        let extended = flags[0] & 0x40 != 0;
        at += if extended { 64 } else { 62 };
        if version == 4 {
            // How much of the last path to drop, then the rest of this one.
            while index.get(at)? & 0x80 != 0 {
                at += 1;
            }
            at += 1;
        }
        at += index.get(at..)?.iter().position(|byte| *byte == 0)?;
        at += 1;
        if version < 4 {
            at = start + (at - start).next_multiple_of(8);
        }
    }
    // What follows, but for the sum at the end: a name, a size and that much.
    // An index split in two (`link`) keeps the other entries elsewhere.
    while at + 20 < index.len() {
        if index.get(at..at + 4)? == b"link" {
            return None;
        }
        at += 8 + number(at + 4)?;
    }
    (at + 20 == index.len()).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &str) -> Vec<String> {
        shlex::split(command).unwrap()
    }

    #[test]
    fn a_rule_covers_its_command_or_what_starts_with_it() {
        let here = Path::new("/r/here");
        remember(BTreeMap::from([(
            "/r/here".to_string(),
            vec![
                "git commit *".to_string(),
                "git push".to_string(),
                "make 'a b'".to_string(),
                " *".to_string(),
                "'open".to_string(),
            ],
        )]));
        for (command, expected) in [
            ("git commit -m x", true),
            ("git commit", true),
            ("git commit-tree x", false),
            ("git commit -t /x", false),
            ("git push", true),
            ("git push origin", false),
            ("make 'a b'", true),
            ("make a b", false),
            ("ls", false),
        ] {
            assert_eq!(covers(here, &words(command)), expected, "{command}");
            assert!(!covers(Path::new("/r/other"), &words(command)), "{command}");
        }
        assert_eq!(
            rule(&words("git commit"), true).as_deref(),
            Some("git commit *")
        );
        assert_eq!(rule(&words("a 'b c'"), false).as_deref(), Some("a 'b c'"));
    }

    fn git(at: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(at)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn a_folder_s_repository_is_the_main_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let repo = top.join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&repo, &["worktree", "add", "-q", "../tree"]);
        assert_eq!(repository_of(&top), None, "no repository");
        assert_eq!(repository_of(&repo.join("src")), Some(repo.clone()));
        assert_eq!(repository_of(&top.join("tree")), Some(repo.clone()));
        // A folder that only claims to be one of its worktrees isn't.
        let fake = top.join("fake");
        std::fs::create_dir(&fake).unwrap();
        std::fs::copy(top.join("tree/.git"), fake.join(".git")).unwrap();
        assert_eq!(repository_of(&fake), Some(fake.clone()));
        // Nor does a bare repository in one, or the `.git` folder, count as it.
        git(&repo, &["init", "-q", "--bare", "src/bare"]);
        assert_eq!(repository_of(&repo.join("src/bare")), None);
        assert_eq!(repository_of(&repo.join("src/bare/refs")), None);
        assert_eq!(repository_of(&repo.join(".git")), None);
        assert_eq!(repository_of(&repo.join("src")), Some(repo.clone()));

        // What git goes by besides its own settings.
        std::fs::write(repo.join("file"), "x").unwrap();
        git(&repo, &["add", "file"]);
        assert!(!git_goes_further(&repo));
        assert!(!git_goes_further(&top.join("tree")));
        assert!(git_goes_further(&top), "no repository");
        for version in ["2", "3", "4"] {
            git(&repo, &["update-index", "--index-version", version]);
            assert!(!git_goes_further(&repo.join("src")), "{version}");
        }
        let other = repo.join("src/other");
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q"]);
        git(&other, &["commit", "-q", "--allow-empty", "-m", "one"]);
        assert!(!git_goes_further(&repo), "not in the index yet");
        for version in ["2", "4"] {
            git(&repo, &["add", "file", "src/other"]);
            git(&repo, &["update-index", "--index-version", version]);
            assert!(git_goes_further(&repo), "{version}");
            git(&repo, &["rm", "-q", "-f", "--cached", "src/other"]);
            assert!(!git_goes_further(&repo), "{version}");
        }
        std::fs::write(repo.join(".gitmodules"), "").unwrap();
        assert!(git_goes_further(&repo));
        std::fs::remove_file(repo.join(".gitmodules")).unwrap();
        std::fs::create_dir_all(repo.join(".git/remotes")).unwrap();
        std::fs::write(repo.join(".git/remotes/origin"), "URL: x").unwrap();
        assert!(git_goes_further(&repo));
        std::fs::remove_dir_all(repo.join(".git/remotes")).unwrap();
        git(&repo, &["config", "include.path", "../x"]);
        assert!(git_goes_further(&repo));
        git(&repo, &["config", "--unset", "include.path"]);
        assert!(!git_goes_further(&repo));

        // A pipe in the place of a file isn't waited for.
        #[cfg(unix)]
        {
            let trap = repo.join("src/trap");
            std::fs::create_dir_all(trap.join(".git")).unwrap();
            for (pipe, folder) in [(trap.join(".git/index"), &trap), (top.join("p"), &top)] {
                let made = std::process::Command::new("mkfifo").arg(&pipe).status();
                assert!(made.unwrap().success());
                assert!(bytes_of(&pipe, 10).is_err());
                assert!(git_goes_further(folder));
            }
        }

        assert!(!has_remote(&repo, "origin"));
        git(
            &repo,
            &["remote", "add", "origin", "https://x.example/a.git"],
        );
        assert!(has_remote(&repo, "origin"));
        for name in ["src", "", "origin\"]", "."] {
            assert!(!has_remote(&repo, name), "{name}");
        }
    }
}
