//! Which commands a yes to "every command that starts so" covers.
//!
//! The words after an allowed start are free, and some of them change what
//! the command is: `git fetch --upload-pack=…` runs a program, `git push
//! <address>` goes to another place, `make -C ../b` works in another folder.
//! So for `git` only options from a list count, and for any other program a
//! word that leads out of the folder or names a program doesn't.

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
            values: "CcFm",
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
                "file=",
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

/// Whether a start allowed for `argv`'s program covers `argv` too, by the
/// words after it. `is_remote` tells whether a name is one of the
/// repository's remotes: git takes any other for an address or a folder.
pub fn stays_what_it_is(argv: &[String], is_remote: &dyn Fn(&str) -> bool) -> bool {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["git", sub, ..] => {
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
            !program.is_empty() && !rest.iter().any(|word| leads_elsewhere(program, word))
        }
    }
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
    out(word)
        || out(value)
        || attached("-C")
        // `-I/usr`, `-f../b`: an option with its value attached.
        || (word.starts_with('-') && word.contains('/'))
        || program == "gh" && attached("-R")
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
        .any(|option| word.starts_with(option))
}
