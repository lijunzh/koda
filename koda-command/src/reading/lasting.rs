//! Which commands a yes to "every command that starts so" covers.
//!
//! The words after an allowed start are free, and some of them change what
//! the command is: `git fetch --upload-pack=…` runs a program, a `git push`
//! to an address goes to another place, `make -C ../b` works in another folder.
//! And some programs run whatever they are given: `timeout`, `ssh`, `find`,
//! `docker run`. So only the commands named here can be allowed by their
//! start: a few of `git`'s with options from a list, and the usual ones that
//! build, test, install and open pull requests, unless a word leads out of the
//! folder or Koda reads something in the command that its start doesn't have.
//! Any other is allowed word for word.

use super::options::Known;

/// The `git` subcommands a start can be allowed for, with the options that
/// leave them what they are.
const GIT: &[(&str, Known)] = &[
    (
        "add",
        Known {
            flags: "AfNnuv",
            values: "",
            attached: "",
            longs: &[
                "all",
                "dry-run",
                "force",
                "intent-to-add",
                "renormalize",
                "update",
                "verbose",
            ],
        },
    ),
    (
        "commit",
        Known {
            flags: "aeinoqsvz",
            values: "Ccm",
            attached: "Su",
            longs: &[
                "all",
                "allow-empty",
                "allow-empty-message",
                "amend",
                "author=",
                "cleanup=",
                "date=",
                "dry-run",
                "fixup=",
                "gpg-sign",
                "include",
                "message=",
                "no-edit",
                "no-gpg-sign",
                "no-verify",
                "only",
                "quiet",
                "reset-author",
                "reuse-message=",
                "short",
                "signoff",
                "squash=",
                "status",
                "trailer=",
                "verbose",
            ],
        },
    ),
    (
        "fetch",
        Known {
            flags: "aknPpqtv",
            values: "j",
            attached: "",
            longs: &[
                "all",
                "deepen=",
                "depth=",
                "dry-run",
                "jobs=",
                "no-recurse-submodules",
                "no-tags",
                "progress",
                "prune",
                "prune-tags",
                "quiet",
                "shallow-since=",
                "tags",
                "unshallow",
                "verbose",
            ],
        },
    ),
    (
        "pull",
        Known {
            flags: "npqtv",
            values: "j",
            attached: "r",
            longs: &[
                "all",
                "autostash",
                "depth=",
                "ff",
                "ff-only",
                "jobs=",
                "no-edit",
                "no-ff",
                "no-rebase",
                "no-tags",
                "progress",
                "prune",
                "quiet",
                "rebase",
                "tags",
                "verbose",
            ],
        },
    ),
    (
        "push",
        Known {
            flags: "nquv",
            values: "o",
            attached: "",
            longs: &[
                "all",
                "atomic",
                "dry-run",
                "follow-tags",
                "no-verify",
                "porcelain",
                "progress",
                "push-option=",
                "quiet",
                "set-upstream",
                "tags",
                "verbose",
            ],
        },
    ),
];

/// The other commands a start can be allowed for: a program and its
/// subcommands, or none for a program whose every use is of one kind.
const OTHERS: &[(&str, &[&str])] = &[
    (
        "cargo",
        &[
            "add", "bench", "build", "check", "clippy", "doc", "fetch", "fmt", "nextest", "run",
            "test", "update",
        ],
    ),
    ("npm", &["add", "ci", "i", "install", "run", "test"]),
    ("pnpm", &["add", "i", "install", "run", "test"]),
    ("yarn", &["add", "install", "run", "test"]),
    ("bun", &["add", "install", "run", "test"]),
    ("go", &["build", "get", "mod", "test", "vet"]),
    ("swift", &["build", "package", "test"]),
    ("uv", &["add", "lock", "sync"]),
    ("pip", &["install"]),
    ("pip3", &["install"]),
    ("brew", &["install", "upgrade"]),
    ("gh", &["issue", "pr", "run"]),
    ("make", &[]),
    ("just", &[]),
    ("pytest", &[]),
    ("tox", &[]),
    ("xcodebuild", &[]),
];

/// Whether `start`, once allowed, covers `argv` too, by the words after it.
/// `is_remote` tells whether a name is one of the
/// repository's remotes: git takes any other for an address or a folder.
pub fn covers(start: &[String], argv: &[String], is_remote: &dyn Fn(&str) -> bool) -> bool {
    if start.is_empty() || !argv.starts_with(start) {
        return false;
    }
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["git", sub, ..] => {
            if start.len() < 2 {
                return false;
            }
            let Some((_, known)) = GIT.iter().find(|(name, _)| name == sub) else {
                return false;
            };
            let Ok(operands) = known.operands(&argv[2..]) else {
                return false;
            };
            if !["fetch", "pull", "push"].contains(sub) {
                return true;
            }
            let (remote, refs) = match operands.split_first() {
                Some((remote, refs)) => (remote, refs),
                None => return true,
            };
            is_remote(remote) && !refs.iter().any(|to| to.starts_with(['+', ':']))
        }
        ["git"] | [] => false,
        [program, rest @ ..] => {
            let listed = OTHERS.iter().any(|(name, subs)| {
                name == program
                    && (subs.is_empty() || start.get(1).is_some_and(|sub| subs.contains(&&**sub)))
            });
            // `npm run` would be every script, `gh pr` a merge too.
            let whole = start.len() > 2
                || !(rest.first() == Some(&"run") && *program != "cargo" || *program == "gh");
            listed
                && whole
                && !rest.iter().any(|word| leads_elsewhere(program, word))
                && reads_the_same(start, argv)
        }
    }
}

/// Whether Koda reads nothing in `argv` that `start` by itself doesn't have.
fn reads_the_same(start: &[String], argv: &[String]) -> bool {
    let read = |words: &[String]| {
        let command = shlex::try_join(words.iter().map(String::as_str)).ok()?;
        Some(super::read(&command, None))
    };
    let (Some(start), Some(whole)) = (read(start), read(argv)) else {
        return false;
    };
    whole.unseen.len() <= start.unseen.len()
        && whole
            .findings
            .iter()
            .all(|(finding, _)| start.has(*finding))
}

/// Whether `argv` works on something other than the repository it runs in, by
/// its own words: `git -C ../b`, `gh pr view -R a/b`.
pub fn names_another_place(argv: &[String]) -> bool {
    argv.split_first().is_some_and(|(program, rest)| {
        if program == "git" {
            return rest.iter().any(|word| {
                word == "-C" || word.starts_with("--git-dir") || word.starts_with("--work-tree")
            });
        }
        rest.iter().any(|word| leads_elsewhere(program, word))
    })
}

/// Whether `word`, after `program`, names a place outside the folder, another
/// repository, or a program or settings to go by.
fn leads_elsewhere(program: &str, word: &str) -> bool {
    let value = word.split_once('=').map_or(word, |(_, value)| value);
    let attached = |option: &str| word.starts_with(option) && !word.starts_with("--");
    let out = |place: &str| {
        place.starts_with(['/', '~'])
            || place.split('/').any(|part| part == "..")
            || place.contains("://")
    };
    if program == "gh" {
        // `-dR a/b`, up to the first that takes the rest for its value:
        // `-bReady`. It takes no option cut short.
        let own = |c: char| "btBFTml".contains(c);
        let repository = !word.starts_with("--")
            && word
                .strip_prefix('-')
                .is_some_and(|flags| flags.chars().take_while(|c| !own(*c)).any(|c| c == 'R'));
        return out(word) || out(value) || repository || word.starts_with("--repo");
    }
    // `-kC`: one of a few, the last with its value.
    let clustered = |c: char| word.starts_with('-') && !word.starts_with("--") && word.contains(c);
    let long = word.split('=').next().unwrap_or(word);
    out(word)
        || out(value)
        || attached("-C")
        || program == "make" && clustered('C')
        // `-I/usr`, `-f../b`: an option with its value attached.
        || (word.starts_with('-') && word.contains('/'))
        || [
            "--config",
            "--cwd",
            "--directory",
            "--exec",
            "--manifest-path",
            "--prefix",
            "--project-directory",
            "--repo",
            "--target-dir",
        ]
        .iter()
        .any(|option| {
            // Cut short too, as `make` and `npm` take it; `cargo`'s
            // `--target` is another option.
            word.starts_with(option)
                || long.len() > 3 && option.starts_with(long) && long != "--target"
        })
}
