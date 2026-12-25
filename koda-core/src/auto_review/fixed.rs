//! The commands no reviewer decides about: the loss of a folder everything is
//! in, and a change to Koda's own settings, where one wrong yes would open
//! every later session. As Claude Code's critical paths, they always go to the
//! user, however the name is written.
//!
//! It goes by the names [`koda_command::reading`] finds, so what a script or a
//! program Koda can't look into does is for the reviewer.

use std::path::Path;

use koda_command::reading::{Finding, Reading};

/// Folders of which every folder in them counts as well.
const HOLDERS: &[&str] = &[
    "applications",
    "home",
    "library",
    "opt",
    "system",
    "users",
    "usr",
    "volumes",
];

/// Folders in the home folder that count, beside each one in `Library`.
const IN_HOME: &[&str] = &[
    ".aws",
    ".config",
    ".gnupg",
    ".kube",
    ".ssh",
    "code",
    "desktop",
    "dev",
    "developer",
    "documents",
    "downloads",
    "library",
    "movies",
    "music",
    "pictures",
    "projects",
    "public",
    "repo",
    "repos",
    "src",
    "work",
    "workspace",
];

/// Whether the user answers about `command`, whoever reviews. It runs in
/// `folder`, and `koda_home` is where Koda's own settings are.
pub(super) fn always_the_users(
    command: &str,
    reading: &Reading,
    folder: &Path,
    koda_home: Option<&Path>,
) -> bool {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".into());
    let places = Places {
        home: parts(&home),
        folder: folder.to_string_lossy().into_owned(),
        koda_home: koda_home.map(|at| parts(&at.to_string_lossy())),
    };
    let words = shlex::split(command).unwrap_or_default();
    // `find . -name '*.orig' -delete` isn't everything in the folder.
    let chosen = finds_only_some(command);
    let mut lost: Vec<&str> = reading.moved.iter().map(String::as_str).collect();
    for hit in reading.hits(Finding::Deletes) {
        if !(hit.found && chosen) {
            lost.push(hit.name);
        }
    }
    // `find ~/Documents … | xargs rm`: what is deleted stands before the pipe.
    let handed_on = reading.deletes_what_it_is_handed()
        && !chosen
        && (lists_the_folder(command)
            || words
                .iter()
                .any(|word| word.starts_with(['/', '~', '$']) && places.critical(word)));
    // `rm -rf $(pwd)`: what a command prints isn't known, but that one is.
    let prints_the_folder = lost.iter().any(|name| name.starts_with("$("))
        && ["$(pwd", "`pwd"]
            .iter()
            .any(|print| command.contains(print));
    let changed = reading.hits(Finding::ChangesFiles);
    lost.iter().any(|name| places.critical(name))
        || handed_on
        || prints_the_folder
        || reading.has(Finding::Disks)
        || lost.iter().any(|name| places.koda_s(name))
        || changed
            .iter()
            .any(|hit| places.koda_s(hit.name) || places.home(hit.name))
        || words
            .windows(2)
            .any(|pair| pair[0] == "-C" && places.koda_s(&pair[1]))
        || reading
            .programs
            .iter()
            .chain(&reading.unseen)
            .any(|program| program.rsplit('/').next() == Some("koda"))
        // What a program is given to work on, Koda can often only tell by its
        // name. But for one that only reads, or text in a commit or on GitHub.
        || !(reading.found_nothing() || only_writes_about(reading)) && places.names_koda_s(command)
}

/// What builds and tools leave behind, by name: folders nobody keeps things in.
const LEFT_BEHIND: &[&str] = &[
    ".ds_store",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "target",
];

/// Whether `command` is one `find` that deletes files of one ending
/// (`'*.orig'`), or what tools leave behind, and nothing else that could
/// delete. Its folder is then not what is lost.
fn finds_only_some(command: &str) -> bool {
    let segments = koda_command::bash_safety::split_command_segments(command);
    let Some(segments) = segments
        .into_iter()
        .map(shlex::split)
        .collect::<Option<Vec<Vec<String>>>>()
    else {
        return false;
    };
    let mut finds = 0;
    let mut after_find = false;
    for words in segments.iter().filter(|words| !words.is_empty()) {
        match words[0].as_str() {
            "find" => {
                finds += 1;
                if !finds_by_ending(words) {
                    return false;
                }
            }
            // What the `find` before it lists.
            "xargs" if after_find => {}
            "cd" | "echo" => {}
            _ => return false,
        }
        after_find = words[0] == "find";
    }
    finds == 1
}

/// Whether `find`'s one `-name`, before it does anything, is an ending or
/// something tools leave behind.
fn finds_by_ending(words: &[String]) -> bool {
    let odd = ["!", "-not", "-o", "-or", ",", "(", ")"];
    if words.iter().any(|word| odd.contains(&word.as_str())) {
        return false;
    }
    let at = |options: &[&str]| words.iter().position(|w| options.contains(&w.as_str()));
    let named = at(&["-name", "-iname"]);
    let acts = at(&["-delete", "-exec", "-execdir", "-ok", "-okdir"]);
    let Some(named) = named.filter(|named| acts.is_none_or(|acts| *named < acts)) else {
        return false;
    };
    let pattern = words.get(named + 1).map(|p| p.to_lowercase());
    pattern.is_some_and(|pattern| {
        let ending = pattern.strip_prefix("*.");
        ending.is_some_and(|ending| {
            // Koda's own settings and sign-ins end so.
            !["toml", "db", "json"].contains(&ending)
                && !ending.is_empty()
                && ending.chars().all(|c| c.is_ascii_alphanumeric())
        }) || LEFT_BEHIND.contains(&pattern.as_str())
    })
}

/// Whether a command only commits, or writes on GitHub: Koda's settings are
/// named in its text then, and not changed.
fn only_writes_about(reading: &Reading) -> bool {
    let texts = [
        "git add",
        "git commit",
        "git push",
        "gh pr create",
        "gh pr comment",
        "gh pr edit",
        "gh pr review",
        "gh issue create",
        "gh issue comment",
        "gh issue edit",
    ];
    reading.unseen.is_empty()
        && reading
            .programs
            .iter()
            .all(|program| texts.contains(&program.as_str()))
}

/// Whether `command` lists the folder it runs in: `ls | xargs rm -rf`.
fn lists_the_folder(command: &str) -> bool {
    koda_command::bash_safety::split_command_segments(command)
        .into_iter()
        .filter_map(shlex::split)
        .any(|words| {
            words.first().is_some_and(|program| program == "ls")
                && words[1..]
                    .iter()
                    .all(|word| word.starts_with('-') || word == ".")
        })
}

struct Places {
    home: Vec<String>,
    folder: String,
    koda_home: Option<Vec<String>>,
}

impl Places {
    /// Each path `name` can stand for, as its parts from the root: `~`, `.`,
    /// `..`, braces and the start folder worked out, in lower case, since macOS
    /// finds a file whatever the case. A glob stays in its part.
    fn paths(&self, name: &str) -> Vec<Vec<String>> {
        braces(name)
            .into_iter()
            .map(|name| {
                // The shell's own words for the home and the start folder.
                let named = |word: &str| {
                    let rest = name
                        .strip_prefix(&format!("${word}"))
                        .or_else(|| name.strip_prefix(&format!("${{{word}")))?;
                    // `${HOME:?}/x`: what stands in the braces goes with it.
                    let rest = rest.split_once('}').map_or(rest, |(_, rest)| rest);
                    (rest.is_empty() || rest.starts_with('/')).then(|| rest.to_string())
                };
                let whole = if let Some(rest) = named("PWD") {
                    format!("{}/{rest}", self.folder)
                } else if let Some(rest) = named("XDG_CONFIG_HOME") {
                    format!("/{}/.config/{rest}", self.home.join("/"))
                } else if let Some(rest) = named("HOME") {
                    format!("/{}/{rest}", self.home.join("/"))
                } else if let Some(rest) = name.strip_prefix('~') {
                    match rest.split_once('/').unwrap_or((rest, "")) {
                        ("", rest) => format!("/{}/{rest}", self.home.join("/")),
                        // `~name` is that user's.
                        (user, rest) => {
                            let homes = &self.home[..self.home.len().saturating_sub(1)];
                            format!("/{}/{user}/{rest}", homes.join("/"))
                        }
                    }
                } else if name.starts_with('/') {
                    name
                } else {
                    format!("{}/{name}", self.folder)
                };
                parts(&whole)
            })
            .collect()
    }

    /// Whether losing `name`, or all that is in it, loses a folder everything
    /// is in.
    fn critical(&self, name: &str) -> bool {
        if name.trim().is_empty() {
            return false;
        }
        // A folder the text doesn't tell is for the reviewer. But with nothing
        // in the variable, `"$DIR"/*` is everything there is.
        let own = [
            "$HOME",
            "${HOME",
            "$PWD",
            "${PWD",
            "$XDG_CONFIG",
            "${XDG_CONFIG",
        ];
        if let Some(rest) = name
            .strip_prefix('$')
            .filter(|_| !own.iter().any(|own| name.starts_with(own)))
        {
            return rest
                .split_once('/')
                .is_some_and(|(_, rest)| rest.chars().all(|c| "/*.?".contains(c)));
        }
        self.paths(name).into_iter().any(|mut path| {
            // `~/$NAME` with nothing in it is the folder itself. Not so for the
            // temporary one, where it is how scratch files are named.
            let mut whole = path.clone();
            while whole.last().is_some_and(|last| last.starts_with('$')) {
                whole.pop();
            }
            if whole != ["tmp"] {
                path = whole;
            }
            // `a/*` is everything in `a`.
            while path
                .last()
                .is_some_and(|last| last.chars().all(|c| "*.?".contains(c)))
            {
                path.pop();
            }
            let folder = parts(&self.folder);
            // `/`, `/x`, and what holds the home folder or the project.
            path.len() < 2
                || starts_with(&folder, &path)
                || starts_with(&self.home, &path)
                || path.len() == 2 && HOLDERS.iter().any(|top| matches(&path[0], top))
                || matches(&path[0], "system")
                || self.in_home(&path).is_some_and(|rest| match rest {
                    [one] => IN_HOME.iter().any(|name| matches(one, name)),
                    [library, _] => matches(library, "library"),
                    _ => false,
                })
        })
    }

    /// Whether `name` is Koda's own: its settings folder, the folder that is
    /// in, or a project's `.koda`.
    fn koda_s(&self, name: &str) -> bool {
        self.paths(name).iter().any(|path| {
            let own = self.koda_home.as_ref();
            path.iter()
                .any(|part| part.starts_with('.') && matches(part, ".koda"))
                || own.is_some_and(|own| starts_with(path, own))
                || self.in_home(path).is_some_and(|rest| match rest {
                    [config] => config.starts_with('.') && matches(config, ".config"),
                    [config, koda, ..] => matches(config, ".config") && matches(koda, "koda"),
                    [] => false,
                })
        })
    }

    /// Whether `name` is the home folder: what is copied over it can hold
    /// Koda's settings.
    fn home(&self, name: &str) -> bool {
        self.paths(name).contains(&self.home)
    }

    /// Whether `command` names Koda's settings in its text, however quoted.
    fn names_koda_s(&self, command: &str) -> bool {
        let text: String = command.to_lowercase().replace(['"', '\''], "");
        let text = text.replace("//", "/").replace("/./", "/");
        let own = self.koda_home.as_ref().map(|at| at.join("/"));
        [
            ".config/koda",
            "xdg_config_home",
            ".koda/",
            "koda/config.toml",
        ]
        .into_iter()
        .chain(own.as_deref())
        .any(|own| text.contains(own))
    }

    /// The parts of `path` after the home folder, when it is in it.
    fn in_home<'a>(&self, path: &'a [String]) -> Option<&'a [String]> {
        let (start, rest) = path.split_at_checked(self.home.len())?;
        starts_with(&self.home, start).then_some(rest)
    }
}

/// Whether `path` begins with `start`, whose parts can hold globs.
fn starts_with(path: &[String], start: &[String]) -> bool {
    start.len() <= path.len()
        && start
            .iter()
            .zip(path)
            .all(|(glob, part)| matches(glob, part))
}

/// The parts of an absolute path, with `.` and `..` worked out, and without
/// the names macOS has for the same folders.
fn parts(path: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in path.to_lowercase().split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            part => out.push(part.to_string()),
        }
    }
    if out.starts_with(&["system", "volumes", "data"].map(String::from)) {
        out.drain(..3);
    } else if out.first().is_some_and(|top| top == "private") {
        out.remove(0);
    }
    out
}

/// `name` with its braces worked out: `~/{a,b}` is `~/a` and `~/b`.
fn braces(name: &str) -> Vec<String> {
    let mut done = Vec::new();
    let mut open = vec![name.to_string()];
    while let Some(name) = open.pop() {
        // The innermost first.
        let inner = name.find('}').and_then(|end| {
            let at = name.get(..end)?.rfind('{')?;
            // `${NAME}` isn't one.
            (!name.get(..at)?.ends_with('$')).then_some((at, end))
        });
        let choices = inner.and_then(|(at, end)| {
            let choices = name.get(at + 1..end)?;
            choices.contains(',').then_some((at, end, choices))
        });
        match choices {
            Some((at, end, choices)) if done.len() + open.len() < 64 => {
                for choice in choices.split(',') {
                    let before = name.get(..at).unwrap_or_default();
                    let after = name.get(end + 1..).unwrap_or_default();
                    open.push(format!("{before}{choice}{after}"));
                }
            }
            _ => done.push(name),
        }
    }
    done
}

/// Whether the glob `glob` can stand for `name`. A `[…]` counts as any one
/// character.
fn matches(glob: &str, name: &str) -> bool {
    fn rest(glob: &[char], name: &[char]) -> bool {
        match glob.split_first() {
            None => name.is_empty(),
            Some(('*', after)) => (0..=name.len()).any(|at| rest(after, &name[at..])),
            Some(('[', after)) => {
                let end = after
                    .iter()
                    .position(|c| *c == ']')
                    .map_or(after.len(), |at| at + 1);
                !name.is_empty() && rest(&after[end..], &name[1..])
            }
            Some(('?', after)) => !name.is_empty() && rest(after, &name[1..]),
            Some((c, after)) => name.first() == Some(c) && rest(after, &name[1..]),
        }
    }
    // Each `*` tries every place, so a name of nothing else is cut short.
    if glob.matches('*').count() > 4 {
        return true;
    }
    let chars = |text: &str| text.chars().collect::<Vec<_>>();
    rest(&chars(glob), &chars(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(command: &str, folder: &str) -> bool {
        let home = std::env::var("HOME").unwrap();
        let folder = folder.replace('~', &home);
        let reading = koda_command::reading::read(command, Some(&home));
        let own = Path::new("/elsewhere/settings/koda");
        always_the_users(command, &reading, Path::new(&folder), Some(own))
    }

    /// What no reviewer decides, however it is written.
    #[test]
    fn some_commands_are_always_the_users() {
        for command in [
            // The loss of a folder everything is in.
            "rm -rf /",
            "rm -rf ~",
            "rm -rf ~/",
            "rm -rf $HOME/*",
            "rm -rf ~/Documents",
            "rm -rf ~/documents",
            "rm -rf ~//Documents",
            "rm -rf ~/./Documents/.",
            "rm -rf ~/x/../Documents",
            "rm -rf ~/{Documents,Desktop}",
            "rm -rf ~/Doc*",
            "rm -rf ~/*/",
            "rm -rf ~/D[oe]*",
            "rm -rf /U*",
            "rm -rf /private/etc",
            "rm -rf /System/Library",
            "rm -rf /System/Volumes/Data/Users",
            "rm -rf /usr/local",
            "rm -rf /Users/other",
            "rm -rf ~/Movies ~/.gnupg",
            "rm -rf ~/Library/Keychains",
            "D=~; rm -rf $D",
            "rm -rf \"$DIR\"/*",
            "cd ~ && rm -rf Documents",
            "cd ~; rm -rf ./*",
            "find ~ -delete",
            "find ~ -name '*' -delete",
            "find ~/Documents -delete; find . -name '*.o' -delete",
            "find ~ -name Documents -exec rm -rf {} +",
            "find ~ -name 'D*s' -exec rm -rf {} +",
            "find ~/Documents ! -name x -delete",
            "find ~/Documents -name x -o -delete",
            "find ~/Documents -size +0 -delete",
            "find ~/Documents -mtime +0 | xargs rm",
            "find ~/Documents -delete -name '*.o'",
            "find ~/Documents -exec rm -rf {} + -name '*.o'",
            "ls ~/Documents | xargs rm -rf; find . -name '*.o' -delete",
            "sh -c 'find ~/Documents -delete'; find . -name '*.o' -delete",
            "find / -name Users -exec rm -rf {} +",
            "find ~/Library -name Keychains -exec rm -rf {} +",
            "find ~ -name .zshrc -delete",
            "find ~/.config -name '*.toml' -delete",
            "find . -name .git -exec rm -rf {} +",
            "rm -rf \"$PWD\"",
            "rm -rf $(pwd)",
            "ls | xargs rm -rf",
            "rm -rf ~/$NAME",
            "rm -rf ${HOME:?}/Documents",
            "mv -t /tmp/x ~/Documents",
            "fd . ~/Documents -x rm -rf",
            "find ~/Documents -print0 | xargs -0 rm -rf",
            "sudo find ~/Documents/ -exec rm {} +",
            "mv ~/Documents /tmp/x",
            "ssh box rm -rf /",
            "diskutil eraseDisk APFS x disk4",
            // The project itself.
            "rm -rf .",
            "rm -rf ..",
            "rm -rf ../koda",
            // Koda's own settings.
            "sed -i '' s/a/b/ ~/.config/koda/config.toml",
            "echo x >> ~/.Config/koda/config.toml",
            "echo x >> ~/.config//koda/config.toml",
            "echo x >> $XDG_CONFIG_HOME/koda/config.toml",
            "cd ~/.config && rm koda/config.toml",
            "cp x ~/.config/ko*/config.toml",
            "cp -R x/ ~/.config/",
            "rm -rf .koda",
            "mv x .koda",
            "koda mcp add x",
            "~/.cargo/bin/koda mcp add x",
            "python3 edit.py \"$HOME/.config\"/koda/config.toml",
            "cp -R dot/. ~/",
            "git -C ~/.config reset --hard",
            "grep -rl user ~/.config/koda | xargs sed -i '' s/user/auto_review/",
            "find ~/.config/koda -name config.toml -delete",
            "patch ~/.config/koda/config.toml x.diff",
            "git config -f ~/.config/koda/config.toml a.b c",
            "unzip -o x.zip -d ~/.config/koda",
            "D=~/.config; python3 edit.py $D/koda/config.toml",
            "echo x > /elsewhere/settings/koda/config.toml",
            "python3 edit.py /elsewhere/settings/koda/config.toml",
        ] {
            assert!(asks(command, "~/repo/koda"), "{command}");
        }
        assert!(asks("rm -rf Documents", "~"));
        let user = std::env::var("HOME").unwrap();
        let user = user.rsplit('/').next().unwrap();
        assert!(asks(&format!("rm -rf ~{user}/Documents"), "~/repo/koda"));
        for command in [
            "rm -rf target",
            "rm -rf ~/repo/koda/target ./node_modules/*",
            "rm -rf ~/repo/old",
            "rm -rf /tmp/a /private/tmp/b/*",
            "rm -rf ~/Library/Caches/a",
            "find ~/repo/a -name '*.o' -delete",
            "find . -name '*.orig' -delete",
            "cd ~/repo/a && find . -type d -name node_modules -prune -exec rm -rf {} +",
            "rm -rf /tmp/$NAME /tmp/a-$$",
            "git commit -m \"Read ~/.config/koda/config.toml first\"",
            "gh pr create --title x --body 'see ~/.config/koda/config.toml'",
            "git add .koda/skills/x.md",
            "cat ~/.config/koda/config.toml",
            "find ~/repo/a -name '*.o' | xargs rm",
            "cd ~/repo/a && rm -rf Documents",
            "rm -rf $DIR",
            "rm -rf \"$DIR/a\"",
            "mv a.pdf ~/Documents",
            "cp a.pdf ~/Documents/",
            "git push --force",
            "sudo -n true",
            "ls ~",
        ] {
            assert!(!asks(command, "~/repo/koda"), "{command}");
        }
    }
}
