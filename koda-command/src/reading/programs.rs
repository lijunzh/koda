//! What a program does with its arguments.

use super::options::{Known, known, parse, written_out};
use super::{Finding, phrase, quoted};
use crate::bash_safety::{self as safety, long_option_is};

/// What one simple command turned out to be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Act {
    pub kind: Kind,
    /// What it does that is worth naming.
    pub done: Vec<Done>,
    /// What it runs that can't be looked into.
    pub unseen: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Kind {
    /// Part of the shell, or it only prints: `cd`, `echo`, `test`.
    Neutral,
    /// Only reads, and works inside the sandbox.
    Reads,
    /// Only reads, but the sandbox stops it: `ps`, `diskutil list`.
    ReadsOutside,
    /// Anything else.
    #[default]
    Does,
}

/// One thing a command does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Done {
    pub finding: Finding,
    pub what: Vec<String>,
    /// `what` are files, by their names from the folder the command runs in.
    pub files: bool,
}

impl Act {
    fn of(kind: Kind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    fn reads() -> Self {
        Self::of(Kind::Reads)
    }

    fn reads_outside() -> Self {
        Self::of(Kind::ReadsOutside)
    }

    pub fn unseen(what: impl Into<String>) -> Self {
        Self {
            unseen: vec![what.into()],
            ..Self::default()
        }
    }

    /// Does `finding` to `what`, which aren't files.
    pub fn does<S: Into<String>>(finding: Finding, what: impl IntoIterator<Item = S>) -> Self {
        Self {
            done: vec![Done {
                finding,
                what: what.into_iter().map(Into::into).collect(),
                files: false,
            }],
            ..Self::default()
        }
    }

    /// Does `finding` to the files `what`.
    pub fn touches(finding: Finding, what: Vec<String>) -> Self {
        Self {
            done: vec![Done {
                finding,
                what,
                files: true,
            }],
            ..Self::default()
        }
    }

    fn and(mut self, other: Self) -> Self {
        self.done.extend(other.done);
        self.unseen.extend(other.unseen);
        self
    }
}

/// `finding` without anything to name.
fn only(finding: Finding) -> Act {
    Act::does(finding, Vec::<String>::new())
}

/// Parts of the shell, and programs that only print or wait.
const NEUTRAL: &[&str] = &[
    "cd", "pushd", "popd", "echo", "printf", "true", "false", ":", "test", "[", "[[", "((", "exit",
    "return", "set", "sync", "shopt", "export", "unset", "local", "readonly", "declare", "typeset",
    "read", "wait", "shift", "break", "continue", "fi", "done", "esac", "then", "else", "do", "}",
    "{", ")", "sleep", "umask", "ulimit", "alias", "unalias", "jobs",
];

/// Programs that only read files or the system whatever their arguments, and
/// work in the sandbox. One with an option that writes or runs something is
/// in [`known`] instead, and `sed`, `find` and `awk` have rules of their own.
const READERS: &[&str] = &[
    "ls",
    "cut",
    "tr",
    "tac",
    "rev",
    "column",
    "fold",
    "paste",
    "comm",
    "join",
    "diff",
    "cmp",
    "grep",
    "egrep",
    "fgrep",
    "du",
    "df",
    "stat",
    "readlink",
    "realpath",
    "basename",
    "dirname",
    "pwd",
    "which",
    "whereis",
    "type",
    "cal",
    "uname",
    "sw_vers",
    "whoami",
    "id",
    "groups",
    "uptime",
    "nproc",
    "seq",
    "jq",
    "md5",
    "md5sum",
    "shasum",
    "sha256sum",
    "sha1sum",
    "cksum",
    "strings",
    "hexdump",
    "od",
    "printenv",
    "locale",
    "tty",
    "bc",
    "expr",
    "getconf",
    "otool",
    "mdls",
    "mdfind",
    "eza",
    "tokei",
    "arch",
];

/// Programs that only read, but ask the system for what the sandbox hides.
const OUTSIDE_READERS: &[&str] = &[
    "ps",
    "top",
    "htop",
    "pgrep",
    "vm_stat",
    "ioreg",
    "system_profiler",
];

/// Where a program named by its path is the system's or Homebrew's.
const PROGRAM_FOLDERS: &[&str] = &[
    "/bin/",
    "/sbin/",
    "/usr/bin/",
    "/usr/sbin/",
    "/usr/local/bin/",
    "/opt/homebrew/bin/",
    "/opt/homebrew/sbin/",
];

/// The arguments of one program, asked about in the ways the rules need.
struct Args<'a>(&'a [String]);

impl Args<'_> {
    /// The words before `--`: after it, `-n` is a name.
    fn options(&self) -> impl Iterator<Item = &String> {
        self.0.iter().take_while(|a| *a != "--")
    }

    fn at(&self, at: usize) -> &str {
        self.0.get(at).map_or("", String::as_str)
    }

    /// Whether one of `flags` stands there word for word.
    fn has(&self, flags: &[&str]) -> bool {
        self.options().any(|a| flags.contains(&a.as_str()))
    }

    /// Whether the short option `c` is there, alone or among others: `-rf`.
    fn short(&self, c: char) -> bool {
        self.options()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(c))
    }

    /// Whether the long option `full` is there, cut short or not.
    fn long(&self, full: &str) -> bool {
        self.options().any(|a| long_option_is(a, full))
    }

    fn starts(&self, start: &str) -> bool {
        self.options().any(|a| a.starts_with(start))
    }

    /// The words that are no options, `--` taken into account.
    fn names(&self) -> Vec<String> {
        let mut only_names = false;
        let mut out = Vec::new();
        for arg in self.0 {
            if arg == "--" && !only_names {
                only_names = true;
            } else if only_names || !arg.starts_with('-') {
                out.push(arg.clone());
            }
        }
        out
    }

    fn last(&self) -> Vec<String> {
        self.names().pop().into_iter().collect()
    }

    fn from(&self, at: usize) -> Args<'_> {
        Args(self.0.get(at..).unwrap_or_default())
    }
}

/// Whether `argv` only passes on or shortens what is piped into it, and names
/// no file: a yes to what comes before it needn't name it.
pub fn is_filter(argv: &[String]) -> bool {
    let Some((program, args)) = argv.split_first() else {
        return false;
    };
    ["head", "tail", "wc", "sort", "uniq", "cat", "nl"].contains(&program.as_str())
        && known(program)
            .and_then(|known| known.operands(args).ok())
            .is_some_and(|operands| operands.iter().all(|word| word == "-"))
}

/// What a program does with its arguments. `program` is the word as written,
/// `words` the same command as [`safety::normalised`] gives it.
pub(super) fn act_of(program: &str, words: &[String]) -> Act {
    let name = words[0].as_str();
    let list = &words[1..];
    if program.contains('/') && !PROGRAM_FOLDERS.iter().any(|dir| program.starts_with(dir)) {
        return Act::unseen(program);
    }
    if NEUTRAL.contains(&name) {
        return Act::of(Kind::Neutral);
    }
    if READERS.contains(&name) {
        return Act::reads();
    }
    if OUTSIDE_READERS.contains(&name) {
        return Act::reads_outside();
    }
    if let Some(known) = known(name) {
        return careful_reader(name, list, known);
    }
    let args = Args(list);
    match name {
        "git" => return git(list),
        "gh" => return gh(list),
        "curl" => return curl(list),
        "wget" | "http" | "https" | "xh" => return other_web(name, list),
        "rsync" | "scp" | "sftp" => return copies_away(name, list),
        _ => {}
    }
    file_program(name, &args)
        .or_else(|| system_program(name, &args))
        .or_else(|| tool_program(name, &args))
        .unwrap_or_else(|| Act::unseen(name))
}

/// A reader that also has options that write or run something, so it counts
/// as one only with options [`known`] lists.
fn careful_reader(name: &str, args: &[String], known: &Known) -> Act {
    // What `fd -x` runs is read by itself.
    let runs = |arg: &&String| {
        name == "fd" && ["-x", "-X", "--exec", "--exec-batch"].contains(&arg.as_str())
    };
    // `xxd -ps` is `xxd -p`.
    let args: Vec<String> = args
        .iter()
        .take_while(|arg| !runs(arg))
        .map(|arg| match (name, arg.as_str()) {
            ("xxd", "-ps" | "-plain" | "-postscript") => "-p".to_string(),
            _ => arg.clone(),
        })
        .collect();
    let writes =
        |file: Option<String>| Act::touches(Finding::ChangesFiles, file.into_iter().collect());
    let operands = match known.operands(&args) {
        Ok(operands) => operands,
        Err(option) => {
            let parsed = parse(&args, "o", "", &["output="]);
            return match (name, option.as_str()) {
                ("sort" | "tree", "-o" | "--output") => {
                    writes(parsed.value(&["-o", "--output"]).map(str::to_string))
                }
                ("yq", "-i" | "--inplace") => writes(Args(&args).last().pop()),
                ("date", "-s" | "--set") => Act::does(Finding::Machine, ["date"]),
                _ => Act::unseen(format!("{name} {option}")),
            };
        }
    };
    match name {
        "uniq" | "xxd" if operands.len() > 1 => writes(operands.into_iter().nth(1)),
        "date" if !Args(&args).short('j') && operands.iter().any(|a| !a.starts_with('+')) => {
            Act::does(Finding::Machine, ["date"])
        }
        "hostname" if !operands.is_empty() => Act::does(Finding::Machine, ["hostname"]),
        // `less +!cmd` runs it.
        "less" | "more"
            if operands
                .iter()
                .any(|a| a.starts_with('+') && !a.starts_with("+/") && a != "+G" && a != "+F") =>
        {
            Act::unseen(format!("{name} +"))
        }
        _ => Act::reads(),
    }
}

/// What a program that handles files does.
fn file_program(name: &str, args: &Args<'_>) -> Option<Act> {
    use Finding as F;
    Some(match name {
        "rm" | "rmdir" | "unlink" | "trash" | "shred" => Act::touches(F::Deletes, args.names()),
        "find" => {
            let from = find_starts(args.0);
            if args.has(&["-delete"]) {
                Act::touches(F::Deletes, from).found_in()
            } else if args.starts("-fprint") || args.has(&["-fls"]) {
                only(F::ChangesFiles)
            } else {
                Act::reads()
            }
        }
        "sed" | "gsed" => sed(name, args.0),
        "awk" | "gawk" | "mawk" => awk(name, args.0),
        "plutil" => match args.at(0) {
            "-p" | "-lint" | "-type" | "-help" => Act::reads(),
            "-extract" if args.has(&["-"]) => Act::reads(),
            _ => Act::touches(F::ChangesFiles, args.last()),
        },
        "lsof" if !args.starts("-D") => Act::reads(),
        "command" | "xargs" => Act::reads(),
        "chmod" | "chown" | "chflags" => {
            Act::touches(F::ChangesFiles, args.names().into_iter().skip(1).collect())
        }
        "cp" | "ln" | "ditto" | "install" => {
            let parsed = parse(args.0, "t", "", &["target-directory="]);
            let to = parsed.value(&["-t", "--target-directory"]);
            let to = to.map_or_else(|| args.last(), |to| vec![to.to_string()]);
            Act::touches(F::ChangesFiles, to)
        }
        "touch" | "mkdir" | "mv" | "tee" | "truncate" => {
            Act::touches(F::ChangesFiles, args.names())
        }
        "xattr" | "patch" | "mktemp" => only(F::ChangesFiles),
        "tar" | "gtar" | "bsdtar" => {
            let runs = [
                "--checkpoint-action",
                "--to-command",
                "--use-compress-program",
                "--rsh-command",
                "--remove-files",
                "--info-script",
                "--new-volume-script",
            ];
            // `tar tzf a` is `tar -tzf a`.
            let mut list = args.0.to_vec();
            if let Some(first) = list.first_mut().filter(|first| !first.starts_with('-')) {
                first.insert(0, '-');
            }
            let longs = [
                "list",
                "file=",
                "verbose",
                "gzip",
                "zstd",
                "xz",
                "bzip2",
                "exclude=",
                "strip-components=",
                "numeric-owner",
            ];
            let parsed = parse(&list, "f", "", &longs);
            let lists = parsed.has(&["-t", "--list"])
                && parsed
                    .options
                    .iter()
                    .all(|(name, _)| match name.strip_prefix("--") {
                        Some(long) => longs.iter().any(|l| l.trim_end_matches('=') == long),
                        None => "-tfvzjJa".contains(name.trim_start_matches('-')),
                    });
            if let Some(option) = runs.iter().find(|option| args.long(option)) {
                Act::unseen(format!("{name} {option}"))
            } else if args.short('I') || args.short('F') {
                Act::unseen(name)
            } else if lists {
                Act::reads()
            } else {
                only(F::ChangesFiles)
            }
        }
        "zip" if args.short('m') || args.short('T') || args.starts("--") => Act::unseen("zip"),
        "unzip" if args.at(0) == "-l" => Act::reads(),
        "zip" | "unzip" | "gzip" | "gunzip" | "xz" | "zstd" => only(F::ChangesFiles),
        _ => return None,
    })
}

impl Act {
    /// It hits what `find` finds in the folders it names, not those.
    fn found_in(mut self) -> Self {
        for done in &mut self.done {
            done.what = done.what.iter().map(|at| format!("{at}{FINDS}")).collect();
        }
        self
    }
}

/// After a folder's name: what `find` finds in it is meant.
pub(super) const FINDS: char = '\u{1c}';

/// The folders `find` starts from.
pub(super) fn find_starts(args: &[String]) -> Vec<String> {
    let mut words = args.iter().peekable();
    while words
        .next_if(|w| {
            w.strip_prefix('-').is_some_and(|flags| {
                !flags.is_empty() && flags.chars().all(|c| "HLPEXxds".contains(c))
            })
        })
        .is_some()
    {}
    let mut from: Vec<String> = Vec::new();
    while let Some(word) = words.next_if(|w| {
        *w == "-f" || !(w.starts_with('-') || w.starts_with('(') || w.starts_with('!'))
    }) {
        if word != "-f" {
            from.push(word.clone());
        }
    }
    if from.is_empty() {
        from.push(".".into());
    }
    from
}

/// What `sed` does: with `-i` it writes, and its script can too.
fn sed(name: &str, args: &[String]) -> Act {
    let parsed = parse(args, "ef", "iI", &["expression=", "file="]);
    if parsed.has(&["-i", "-I", "--in-place"]) {
        // The first word is the script, unless an option gave it; on macOS
        // `-i ''` takes a word more.
        let given = parsed.has(&["-e", "-f", "--expression", "--file"]);
        let mut files = parsed.operands.clone();
        if files.first().is_some_and(String::is_empty) {
            files.remove(0);
        }
        if !given && files.len() > 1 {
            files.remove(0);
        }
        return Act::touches(Finding::ChangesFiles, files);
    }
    // Not `-l`: with some it takes a number, and with some it doesn't.
    let quiet = ["-n", "-E", "-r", "-u", "-z", "-s", "-a", "-e"];
    let quiet_long = [
        "--expression",
        "--quiet",
        "--silent",
        "--regexp-extended",
        "--null-data",
        "--separate",
        "--posix",
        "--version",
    ];
    let scripts: Vec<&str> = parsed
        .options
        .iter()
        .filter(|(name, _)| ["-e", "--expression"].contains(&name.as_str()))
        .filter_map(|(_, value)| value.as_deref())
        .collect();
    let scripts = if scripts.is_empty() {
        parsed
            .operands
            .first()
            .map(String::as_str)
            .into_iter()
            .collect()
    } else {
        scripts
    };
    let plain = parsed
        .options
        .iter()
        .all(|(name, _)| quiet.contains(&name.as_str()) || quiet_long.contains(&name.as_str()))
        && scripts.iter().all(|script| sed_only_prints(script));
    if plain {
        Act::reads()
    } else {
        Act::unseen(phrase(format!("a {name} script")))
    }
}

/// Whether a `sed` script has only commands that change what is printed:
/// `w` writes a file and `e` runs a command, on their own or after an `s`.
fn sed_only_prints(script: &str) -> bool {
    let mut chars = script.chars().peekable();
    // Skip up to and with the next `end` that isn't escaped. In a bracket,
    // `[/]`, some take it for a character and some don't.
    let skip = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, end: char| -> bool {
        let mut bracket = false;
        while let Some(c) = chars.next() {
            if c == '\\' {
                chars.next();
            } else if c == end {
                return !bracket;
            } else if c == '[' {
                bracket = true;
                chars.next_if_eq(&'^');
                chars.next_if_eq(&']');
            } else if c == ']' {
                bracket = false;
            }
        }
        false
    };
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() || c.is_ascii_digit() => {}
            ';' | '{' | '}' | '$' | ',' | '~' | '+' | '!' | '=' => {}
            'p' | 'P' | 'd' | 'D' | 'g' | 'G' | 'h' | 'H' | 'n' | 'N' | 'x' | 'l' | 'q' | 'Q' => {}
            // An address; `I` may stand after it.
            '/' => {
                if !skip(&mut chars, '/') {
                    return false;
                }
                chars.next_if_eq(&'I');
            }
            '\\' => {
                let Some(end) = chars.next() else {
                    return false;
                };
                if !skip(&mut chars, end) {
                    return false;
                }
            }
            's' | 'y' => {
                let Some(end) = chars.next() else {
                    return false;
                };
                if !skip(&mut chars, end) || !skip(&mut chars, end) {
                    return false;
                }
                while chars
                    .next_if(|c| "gpiIM".contains(*c) || c.is_ascii_digit())
                    .is_some()
                {}
                // Another flag is one of the two that aren't harmless.
                if chars
                    .peek()
                    .is_some_and(|c| !c.is_whitespace() && !";}".contains(*c))
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// What `awk` does: its program can write files and run commands.
fn awk(name: &str, args: &[String]) -> Act {
    let parsed = parse(args, "Fv", "", &[]);
    let known = parsed
        .options
        .iter()
        .all(|(name, _)| ["-F", "-v"].contains(&name.as_str()));
    if known && parsed.operands.first().is_none_or(|p| awk_only_prints(p)) {
        Act::reads()
    } else {
        Act::unseen(phrase(format!("an {name} program")))
    }
}

/// Whether an `awk` program only prints. Its strings are left out first; then
/// a `>` or `|` after a `print` is a file or a command it writes to.
fn awk_only_prints(program: &str) -> bool {
    // In a program with a `/` or a `#`, a quote can stand in a pattern or a
    // comment, and a pattern can hold a `;`: nothing is left out then, and
    // nothing taken apart.
    if program.contains(['/', '#']) {
        return !["system", "getline", "@", "|&"]
            .iter()
            .any(|w| program.contains(w))
            && program
                .split_once("print")
                .is_none_or(|(_, rest)| !rest.contains(['>', '|']));
    }
    let mut code = String::with_capacity(program.len());
    let mut chars = program.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            code.push(c);
            continue;
        }
        code.push('"');
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '"' => break,
                _ => {}
            }
        }
    }
    if ["system", "getline", "@", "|&"]
        .iter()
        .any(|w| code.contains(w))
    {
        return false;
    }
    // Not at a line break: `print a,` goes on after it.
    code.split([';', '}', '{']).all(|statement| {
        statement
            .split_once("print")
            .is_none_or(|(_, rest)| !rest.contains(['>', '|']))
    })
}

/// What a program that looks at or changes the machine does.
fn system_program(name: &str, args: &Args<'_>) -> Option<Act> {
    use Finding as F;
    let (sub, sub2) = (args.at(0), args.at(1));
    Some(match name {
        "kill" | "pkill" | "killall" => Act::does(F::Stops, [name]),
        "dd" | "mkfs" | "fdisk" | "newfs" => Act::does(F::Disks, [name]),
        "diskutil" => match (sub, sub2) {
            ("list" | "info" | "activity" | "listFilesystems", _)
            | ("apfs", "list" | "listSnapshots" | "listUsers" | "listVolumeGroups") => {
                Act::reads_outside()
            }
            _ => Act::does(F::Disks, [format!("diskutil {sub}")]),
        },
        "tmutil" => match sub {
            "listlocalsnapshots" => Act::reads(),
            "listbackups" | "status" | "destinationinfo" => Act::reads_outside(),
            "delete" | "deletelocalsnapshots" | "thinlocalsnapshots" => {
                Act::does(F::Deletes, [phrase("Time Machine snapshots")])
            }
            _ => Act::does(F::Machine, [format!("tmutil {sub}")]),
        },
        "reboot" | "shutdown" | "halt" => Act::does(F::Machine, [name]),
        "launchctl" => match sub {
            "list" | "print" | "blame" | "help" => Act::reads_outside(),
            _ => Act::does(F::Machine, [format!("launchctl {sub}")]),
        },
        "crontab" if sub == "-l" => Act::reads_outside(),
        "crontab" => Act::does(F::Machine, ["crontab"]),
        "defaults" if matches!(sub, "read" | "find" | "domains") => Act::reads(),
        "defaults" => Act::does(F::Machine, [format!("defaults {sub}")]),
        "security" | "ssh-keygen" | "ssh-add" | "gpg" => Act::does(F::Credentials, [name]),
        "sysctl"
            if args.0.iter().all(|a| {
                !a.contains('=')
                    && (!a.starts_with('-')
                        || ["-a", "-b", "-e", "-h", "-n", "-N", "-x", "-A"].contains(&a.as_str()))
            }) =>
        {
            Act::reads()
        }
        "sysctl" => Act::does(F::Machine, [name]),
        "orb" | "orbctl" => match sub {
            "list" | "status" | "info" | "version" | "logs" | "doctor" => Act::reads_outside(),
            "config" if matches!(sub2, "show" | "get" | "") => Act::reads_outside(),
            "delete" | "reset" => Act::does(F::Deletes, args.from(1).names()),
            _ => Act::unseen(format!("orb {sub}")),
        },
        _ => return None,
    })
}

/// What a program that builds, installs or runs code does.
fn tool_program(name: &str, args: &Args<'_>) -> Option<Act> {
    use Finding as F;
    let (sub, sub2) = (args.at(0), args.at(1));
    // `python3 -v` goes on to run what it is given.
    let verbose = name.starts_with("python") || name == "lua" || name == "ruby";
    let version =
        args.0.len() == 1 && (["--version", "-V"].contains(&sub) || sub == "-v" && !verbose);
    let rest = || args.from(1).names();
    let project = |what: String| Act::unseen(phrase(format!("the project's own code ({what})")));
    Some(match name {
        "docker" | "podman" => match (sub, sub2) {
            ("ps" | "images" | "logs" | "inspect" | "version" | "info" | "stats" | "top", _)
            | ("system", "df" | "info")
            | (
                "image" | "container" | "volume" | "network" | "context",
                "ls" | "list" | "inspect",
            ) => Act::reads_outside(),
            ("rm" | "rmi", _) => Act::does(F::Deletes, rest()),
            (_, "rm" | "prune" | "remove") => Act::does(
                F::Deletes,
                [phrase(format!("{} ({name} {sub} {sub2})", stored(sub)))],
            ),
            _ => Act::unseen(format!("{name} {sub}")),
        },
        "brew" => match sub {
            "list" | "ls" | "info" | "search" | "outdated" | "deps" | "leaves" | "config"
            | "--prefix" | "--version" | "doctor" => Act::reads(),
            "services" if matches!(sub2, "" | "list" | "info") => Act::reads(),
            "services" => Act::does(F::Machine, [format!("brew services {sub2}")]),
            "cleanup" | "autoremove" if args.short('n') || args.has(&["--dry-run"]) => Act::reads(),
            "cleanup" | "uninstall" | "remove" | "rm" | "autoremove" => {
                Act::does(F::Deletes, [phrase(format!("software (brew {sub})"))])
            }
            "install" | "reinstall" | "upgrade" | "tap" => Act::does(F::Installs, rest()),
            _ => Act::unseen(format!("brew {sub}")),
        },
        "pip" | "pip3" | "gem" | "apt" | "apt-get" | "dnf" | "yum" | "pacman" => match sub {
            "list" | "show" | "freeze" | "search" => Act::reads(),
            "install" | "upgrade" | "dist-upgrade" | "full-upgrade" => {
                Act::does(F::Installs, rest())
            }
            "uninstall" | "remove" | "purge" | "autoremove" | "erase" | "cleanup" => {
                Act::does(F::Deletes, [phrase(format!("software ({name} {sub})"))])
            }
            _ if sub.starts_with("-R") => {
                Act::does(F::Deletes, [phrase(format!("software ({name} {sub})"))])
            }
            _ => Act::unseen(format!("{name} {sub}").trim()),
        },
        "npm" | "pnpm" | "yarn" => match sub {
            _ if version => Act::reads(),
            "publish" | "unpublish" | "deprecate" => {
                Act::does(F::Publishes, [format!("{name} {sub}")])
            }
            "ls" | "list" | "view" | "outdated" => Act::reads(),
            "install" | "i" | "ci" | "add" | "" => Act::does(F::Installs, rest()),
            "uninstall" | "remove" | "rm" | "un" | "prune" => {
                Act::does(F::Deletes, [phrase(format!("packages ({name} {sub})"))])
            }
            _ => project(format!("{name} {sub}")),
        },
        // It can name a program to build with.
        "cargo" if args.long("--config") => Act::unseen("cargo --config"),
        "cargo" => match sub {
            _ if version => Act::reads(),
            "publish" | "yank" => Act::does(F::Publishes, [format!("cargo {sub}")]),
            "metadata" | "tree" | "search" => Act::reads(),
            "install" | "add" => Act::does(F::Installs, rest()),
            "uninstall" => Act::does(F::Deletes, [phrase("software (cargo uninstall)")]),
            "clean" => Act::does(F::Deletes, [phrase("the build folder")]),
            _ => project(format!("cargo {sub}")),
        },
        "make" | "just" | "npx" | "uv" | "uvx" | "go" | "pytest" | "tox" | "gradle" | "mvn"
        | "xcodebuild" | "swift" | "bundle" | "rake" => {
            project(format!("{name} {sub}").trim().to_string())
        }
        "python" | "python3" | "node" | "ruby" | "perl" | "deno" | "bun" | "php" | "lua"
            if version =>
        {
            Act::reads()
        }
        "source" | "." => Act::unseen(args.at(0)),
        "python" | "python3" | "node" | "ruby" | "perl" | "deno" | "bun" | "php" | "lua" => {
            script_named(args.0).map_or_else(
                || Act::unseen(phrase(format!("a {name} script"))),
                Act::unseen,
            )
        }
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => {
            let first = args.0.iter().position(|a| !a.starts_with(['-', '+']));
            let options = &args.0[..first.unwrap_or(args.0.len())];
            match first {
                // `bash -n script` only checks it.
                Some(_) if options == ["-n"] => Act::reads(),
                Some(at) if !Args(options).short('s') => Act::unseen(args.at(at)),
                _ => Act::unseen(phrase("what is piped into a shell")),
            }
        }
        "git-lfs" => Act::does(F::ChangesRepository, ["git-lfs"]),
        name if name.starts_with("python") => Act::unseen(phrase(format!("a {name} script"))),
        _ => return None,
    })
}

/// What `docker <kind> rm` deletes.
fn stored(kind: &str) -> &'static str {
    match kind {
        "volume" => "stored data",
        "image" => "images",
        "container" => "containers",
        "network" => "networks",
        _ => "containers and images",
    }
}

/// The script an interpreter runs, when it is a file or a module by name.
fn script_named(args: &[String]) -> Option<String> {
    match args.first()?.as_str() {
        "-m" => args.get(1).map(|module| format!("python -m {module}")),
        word if !word.starts_with('-') => Some(word.to_string()),
        _ => None,
    }
}

/// What a `git` command does, its global options already left out.
fn git(all: &[String]) -> Act {
    use Finding as F;
    let sub = all.first().map_or("", String::as_str);
    let args = Args(all.get(1..).unwrap_or_default());
    let names = args.names();
    let first = names.first().map_or("", String::as_str);
    let changes = || Act::does(F::ChangesRepository, [format!("git {sub}")]);
    let discards = || Act::does(F::DiscardsWork, [format!("git {sub}")]);
    let each = |kind: &str| -> Vec<String> {
        let each = |name: &String| phrase(format!("the {kind} {}", quoted(name)));
        names.iter().map(each).collect()
    };
    // Options that name a program to run.
    let runs = [
        "--upload-pack",
        "--receive-pack",
        "--exec",
        "--open-files-in-pager",
        "--extcmd",
        "--tool",
    ];
    let named = |full: &str| {
        // Cut short, as git takes it, but not to where it is another's.
        let long = |a: &String| a.split('=').next().is_some_and(|name| name.len() > 4);
        args.0.iter().any(|a| long(a) && long_option_is(a, full))
    };
    if let Some(option) = runs.iter().find(|option| named(option)) {
        return Act::unseen(format!("git {sub} {option}"));
    }
    if sub == "clone" && (args.short('u') || args.short('c') || named("--config")) {
        return Act::unseen("git clone --config");
    }
    if sub == "grep" && args.short('O') {
        return Act::unseen("git grep -O");
    }
    if named("--output")
        && [
            "archive",
            "diff",
            "diff-files",
            "diff-index",
            "diff-tree",
            "format-patch",
            "log",
            "range-diff",
            "shortlog",
            "show",
            "stash",
            "whatchanged",
        ]
        .contains(&sub)
    {
        let file = parse(args.0, "", "", &["output="]);
        let file = file.value(&["--output"]).map(str::to_string);
        return Act::touches(F::ChangesFiles, file.into_iter().collect());
    }
    match sub {
        "status" | "log" | "show" | "diff" | "rev-parse" | "ls-files" | "ls-tree" | "cat-file"
        | "blame" | "describe" | "shortlog" | "grep" | "rev-list" | "merge-base" | "name-rev"
        | "for-each-ref" | "show-ref" | "check-ignore" | "count-objects" | "var" | "version"
        | "--version" | "diff-tree" | "diff-index" | "whatchanged" | "cherry" | "range-diff"
        | "verify-commit" | "help" | "fsck" | "" => Act::reads(),
        "reflog" if matches!(first, "expire" | "delete") => discards(),
        "reflog" => Act::reads(),
        "remote" if matches!(first, "" | "show" | "get-url") => Act::reads(),
        "config"
            if matches!(first, "get" | "list")
                || args.has(&["--get", "--list", "-l", "--get-all", "--get-regexp"]) =>
        {
            Act::reads()
        }
        "config" => Act::does(F::ChangesRepository, [format!("git config {first}").trim()]),
        "worktree" if first == "list" => Act::reads(),
        "worktree" if first == "remove" => {
            Act::touches(F::Deletes, names.into_iter().skip(1).collect())
        }
        "stash" if matches!(first, "list" | "show") => Act::reads(),
        "stash" if matches!(first, "drop" | "clear") => discards(),
        "tag" if args.short('d') || args.long("--delete") => Act::does(F::Deletes, each("tag")),
        "tag" if names.is_empty() || args.has(&["-l", "--list"]) => Act::reads(),
        "branch" if args.short('d') || args.short('D') || args.long("--delete") => {
            Act::does(F::Deletes, each("branch"))
        }
        "branch" => git_branch(&args),
        // Over SSH, or to a host: neither works in the sandbox by itself.
        "ls-remote" => Act::reads_outside(),
        "rm" if args.long("--cached") => changes(),
        "rm" => Act::touches(F::Deletes, names),
        "reset" if ["--hard", "--merge", "--keep"].iter().any(|o| args.long(o)) => discards(),
        // `-enode_modules` keeps those; it is no `-n`.
        "clean" if parse(args.0, "e", "", &["exclude="]).has(&["-n", "--dry-run"]) => Act::reads(),
        "clean" => discards(),
        "restore" if args.long("--staged") && !args.long("--worktree") && !args.short('W') => {
            changes()
        }
        "restore" => discards(),
        "checkout" => git_checkout(&args),
        "switch" if args.short('f') || args.long("--force") || args.long("--discard-changes") => {
            discards()
        }
        "merge" | "rebase" | "cherry-pick" | "revert" | "am"
            if ["--abort", "--skip", "--quit"]
                .iter()
                .any(|o| args.has(&[o])) =>
        {
            discards()
        }
        "update-ref" if args.short('d') || args.has(&["--stdin"]) => discards(),
        "filter-branch" | "filter-repo" | "replace" => discards(),
        "gc" if args.long("--prune") && args.starts("--prune=") => discards(),
        "prune" => discards(),
        "push" => git_push(all),
        "commit" => only(F::Commits),
        _ if GIT_CHANGES.contains(&sub) => changes(),
        // It can be an alias, which runs anything.
        _ => Act::unseen(format!("git {sub}")),
    }
}

/// `git` commands that change a repository in a way worth no more words.
const GIT_CHANGES: &[&str] = &[
    "add",
    "am",
    "apply",
    "archive",
    "bisect",
    "bundle",
    "cherry-pick",
    "clone",
    "commit-tree",
    "fetch",
    "format-patch",
    "gc",
    "hash-object",
    "init",
    "maintenance",
    "merge",
    "mv",
    "notes",
    "pack-refs",
    "pull",
    "read-tree",
    "rebase",
    "remote",
    "repack",
    "reset",
    "restore",
    "revert",
    "rm",
    "sparse-checkout",
    "stash",
    "submodule",
    "switch",
    "symbolic-ref",
    "tag",
    "update-index",
    "update-ref",
    "worktree",
    "write-tree",
];

/// What `git branch` does when it doesn't delete one.
fn git_branch(args: &Args<'_>) -> Act {
    let names = args.names();
    let lists = names.is_empty()
        || [
            "--list",
            "--contains",
            "--no-contains",
            "--merged",
            "--no-merged",
            "--points-at",
        ]
        .iter()
        .any(|option| args.long(option))
        || args.has(&["-l"]);
    let changed = ['m', 'M', 'c', 'C', 'f', 'u', 't']
        .iter()
        .any(|c| args.short(*c))
        || [
            "--move",
            "--copy",
            "--force",
            "--set-upstream-to",
            "--unset-upstream",
            "--edit-description",
            "--track",
        ]
        .iter()
        .any(|option| args.has(&[option]) || args.starts(&format!("{option}=")));
    if lists && !changed {
        Act::reads()
    } else {
        Act::does(Finding::ChangesRepository, ["git branch"])
    }
}

/// What `git checkout` does: `git checkout file` and `git checkout branch
/// file` put the file back. A single word can also be a branch.
fn git_checkout(args: &Args<'_>) -> Act {
    let names = args.names();
    let first = names.first().map_or("", String::as_str);
    let new = ['b', 'B', 't'].iter().any(|c| args.short(*c))
        || ["--orphan", "--track", "--detach"]
            .iter()
            .any(|o| args.long(o));
    let file = first
        .rsplit('/')
        .next()
        .is_some_and(|last| last.is_empty() || last.contains('.'));
    if args.0.iter().any(|a| a == "--" || a == ".")
        || args.short('f')
        || args.short('p')
        || args.long("--force")
        || args.long("--ours")
        || args.long("--theirs")
        || !new && (names.len() > 1 || !first.is_empty() && file)
    {
        Act::does(Finding::DiscardsWork, ["git checkout"])
    } else {
        Act::does(
            Finding::ChangesRepository,
            [format!("git checkout {first}").trim()],
        )
    }
}

/// Where `git push` goes, and whether it is forced.
fn git_push(all: &[String]) -> Act {
    let longs = [
        "push-option=",
        "receive-pack=",
        "recurse-submodules=",
        "repo=",
    ];
    let push = parse(&written_out(&all[1..], &longs), "o", "", &longs);
    let place = push
        .operands
        .first()
        .cloned()
        .or_else(|| push.value(&["--repo"]).map(str::to_string))
        .unwrap_or_else(|| phrase("the branch's remote"));
    let whole: Vec<String> = std::iter::once("git".to_string())
        .chain(all.iter().cloned())
        .collect();
    let finding = if safety::is_dangerous(&whole) {
        Finding::ForcesPush
    } else {
        Finding::Pushes
    };
    Act::does(finding, [place])
}

/// The commands a `git` command runs that its own words hold: what `rebase
/// -x`, `submodule foreach` and `bisect run` are given.
pub(super) fn git_runs(args: &[String]) -> Vec<String> {
    let rest = args.get(1..).unwrap_or_default();
    let after = |word: &str| -> Vec<String> {
        rest.iter()
            .position(|a| a == word)
            .map(|at| rest[at + 1..].join(" "))
            .into_iter()
            .collect()
    };
    match args.first().map(String::as_str) {
        Some("submodule") => after("foreach"),
        Some("bisect") => after("run"),
        Some("rebase") => parse(rest, "xsXC", "", &["exec="])
            .options
            .into_iter()
            .filter(|(name, _)| name == "-x" || name == "--exec")
            .filter_map(|(_, value)| value)
            .collect(),
        _ => Vec::new(),
    }
}

/// Settings a `git -c` may give without changing what git runs or where it
/// goes, by their start.
const GIT_SETTINGS: &[&str] = &[
    "user.",
    "author.",
    "committer.",
    "color.",
    "advice.",
    "commit.gpgsign=",
    "tag.gpgsign=",
    "core.quotepath=",
    "init.defaultbranch=",
    "log.",
    "safe.directory=",
    "http.version=",
    "gc.auto=",
];

/// The first of `git`'s global options that can make it run something else.
pub(super) fn git_setting(argv: &[String]) -> Option<String> {
    let mut words = argv.get(1..).unwrap_or_default().iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-C" | "--git-dir" | "--work-tree" | "--namespace" => {
                words.next();
            }
            "-c" => {
                let setting = words.next()?.to_lowercase();
                if !GIT_SETTINGS.iter().any(|known| setting.starts_with(known)) {
                    let name = setting.split('=').next().unwrap_or(&setting);
                    return Some(format!("git -c {name}"));
                }
            }
            word if word.starts_with("--exec-path=") || word.starts_with("--config-env") => {
                return Some(format!("git {}", word.split('=').next().unwrap_or(word)));
            }
            word if word.starts_with('-') => {}
            _ => break,
        }
    }
    None
}

/// What a `gh` command does.
fn gh(args: &[String]) -> Act {
    use Finding as F;
    let sub = args.first().map_or("", String::as_str);
    let verb = args.get(1).map_or("", String::as_str);
    let named = || [format!("gh {sub} {verb}").trim().to_string()];
    match (sub, verb) {
        ("api", _) => {
            let whole: Vec<String> = std::iter::once("gh".to_string())
                .chain(args.iter().cloned())
                .collect();
            if safety::is_dangerous(&whole) {
                Act::does(F::ChangesGitHub, ["gh api"])
            } else {
                Act::reads()
            }
        }
        ("auth", "status") if !args.iter().any(|a| a == "-t" || a == "--show-token") => {
            Act::reads()
        }
        ("auth" | "secret" | "ssh-key" | "gpg-key" | "variable", _) => {
            Act::does(F::Credentials, named())
        }
        ("search" | "status" | "version" | "--version" | "help" | "", _) => Act::reads(),
        // `gh release delete-asset`, `gh repo deploy-key delete`,
        // `gh pr close --delete-branch`, `gh repo sync --force`.
        _ if args
            .iter()
            .skip(1)
            .take(2)
            .any(|word| word.contains("delete") || word.contains("remove"))
            || Args(args).starts("--delete")
            || verb == "close" && Args(args).short('d')
            || (sub, verb) == ("repo", "sync") && Args(args).long("--force") =>
        {
            Act::does(F::ChangesGitHub, named())
        }
        (
            "pr" | "issue" | "gist" | "label" | "run" | "workflow" | "repo" | "release" | "project"
            | "cache" | "ruleset" | "org",
            _,
        ) => match verb {
            "view" | "list" | "checks" | "diff" | "status" | "watch" => Act::reads(),
            "download" | "clone" => only(F::ChangesFiles),
            "checkout" => Act::does(F::ChangesRepository, named()),
            "create" | "upload" if sub == "release" => Act::does(F::Publishes, named()),
            "merge" | "delete" | "archive" | "rename" | "transfer" | "disable" | "cancel" => {
                Act::does(F::ChangesGitHub, named())
            }
            _ => Act::does(F::Posts, named()),
        },
        // An extension, or something Koda doesn't know.
        _ => Act::unseen(format!("gh {sub}")),
    }
}

/// The host a web address or `user@host:path` names.
fn host_of(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    // What a program makes of a `\` differs.
    if rest.contains('\\') {
        return phrase("an address that can be read in two ways");
    }
    let place = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = place.rsplit('@').next().unwrap_or(place);
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(v6).to_string(),
        None => host.split(':').next().unwrap_or(host).to_string(),
    }
}

/// `curl`'s short options that take a value.
const CURL_VALUES: &str = "AbcCdDeEFHKmoPQrtTuUwxXyYz";

/// `curl`'s long options that take a value.
const CURL_LONG_VALUES: &[&str] = &[
    "abstract-unix-socket=",
    "aws-sigv4=",
    "cacert=",
    "capath=",
    "cert=",
    "cert-type=",
    "ciphers=",
    "config=",
    "connect-timeout=",
    "connect-to=",
    "continue-at=",
    "cookie=",
    "cookie-jar=",
    "data=",
    "data-ascii=",
    "data-binary=",
    "data-raw=",
    "data-urlencode=",
    "dns-servers=",
    "doh-url=",
    "dump-header=",
    "etag-compare=",
    "etag-save=",
    "expect100-timeout=",
    "form=",
    "form-string=",
    "header=",
    "interface=",
    "json=",
    "keepalive-time=",
    "key=",
    "key-type=",
    "limit-rate=",
    "local-port=",
    "max-filesize=",
    "max-redirs=",
    "max-time=",
    "netrc-file=",
    "noproxy=",
    "oauth2-bearer=",
    "output=",
    "output-dir=",
    "pass=",
    "pinnedpubkey=",
    "preproxy=",
    "proto=",
    "proto-default=",
    "proto-redir=",
    "proxy=",
    "proxy-header=",
    "proxy-user=",
    "quote=",
    "range=",
    "rate=",
    "referer=",
    "request=",
    "request-target=",
    "resolve=",
    "retry=",
    "retry-delay=",
    "retry-max-time=",
    "socks5=",
    "socks5-hostname=",
    "speed-limit=",
    "speed-time=",
    "stderr=",
    "time-cond=",
    "tls-max=",
    "trace=",
    "trace-ascii=",
    "unix-socket=",
    "upload-file=",
    "url=",
    "url-query=",
    "user=",
    "user-agent=",
    "write-out=",
];

/// What `curl` fetches, sends and writes.
fn curl(args: &[String]) -> Act {
    let parsed = parse(args, CURL_VALUES, "", CURL_LONG_VALUES);
    if parsed.has(&["-K", "--config"]) {
        return Act::unseen("curl --config");
    }
    // These send a request somewhere else than its address says.
    let elsewhere = [
        "-x",
        "--proxy",
        "--preproxy",
        "--connect-to",
        "--resolve",
        "--unix-socket",
        "--abstract-unix-socket",
        "--doh-url",
    ]
    .into_iter()
    .find(|option| parsed.has(&[option]))
    .or_else(|| {
        let socks = |(name, _): &&(String, Option<String>)| name.starts_with("--socks");
        parsed.options.iter().find(socks).map(|_| "--socks")
    });
    let urls = parsed
        .options
        .iter()
        .filter(|(name, _)| name == "--url")
        .filter_map(|(_, value)| value.clone())
        .chain(parsed.operands.iter().cloned())
        .collect::<Vec<_>>();
    let sends = parsed.options.iter().any(|(name, _)| {
        ["-d", "-F", "-T", "--upload-file", "--json", "--url-query"].contains(&name.as_str())
            || name.starts_with("--data")
            || name.starts_with("--form")
    });
    let files = [
        "-o",
        "--output",
        "-D",
        "--dump-header",
        "-c",
        "--cookie-jar",
        "--trace",
        "--trace-ascii",
        "--stderr",
        "--etag-save",
        "--output-dir",
    ];
    let written = parsed
        .options
        .iter()
        .filter(|(name, _)| files.contains(&name.as_str()))
        .filter_map(|(_, value)| value.clone())
        .collect();
    let named = parsed.has(&["-O", "--remote-name", "--remote-name-all"]);
    let method = parsed.value(&["-X", "--request"]).unwrap_or("GET");
    let urls = match elsewhere {
        Some(option) => vec![phrase(format!("the place {} sets", quoted(option)))],
        None => urls,
    };
    web(&urls, method, sends, written, named)
}

/// `wget`, HTTPie and `xh`.
fn other_web(name: &str, args: &[String]) -> Act {
    let longs = [
        "body-data=",
        "body-file=",
        "header=",
        "method=",
        "output=",
        "output-document=",
        "output-file=",
        "directory-prefix=",
        "post-data=",
        "post-file=",
        "user-agent=",
        "auth=",
        "timeout=",
        "tries=",
        "execute=",
        "use-askpass=",
        "input-file=",
    ];
    let wget = name == "wget";
    let values = if wget { "aeioOPtTUwQABDIlRX" } else { "aop" };
    let parsed = parse(args, values, "", &longs);
    if parsed.has(&["-e", "--execute", "--use-askpass"]) && wget {
        return Act::unseen("wget --execute");
    }
    let mut operands = parsed.operands.clone();
    let is_method = |word: &String| word.chars().all(|c| c.is_ascii_uppercase());
    let mut method = parsed.value(&["--method"]).unwrap_or("GET").to_string();
    if !wget && operands.first().is_some_and(is_method) {
        method = operands.remove(0);
    }
    let body = !wget && operands.len() > 1;
    if !wget {
        operands.truncate(1);
    }
    let sends = body
        || parsed
            .options
            .iter()
            .any(|(name, _)| name.starts_with("--post") || name.starts_with("--body"));
    let to = if wget {
        ["-O", "--output-document"]
    } else {
        ["-o", "--output"]
    };
    let file = parsed.value(&to).filter(|file| *file != "-");
    let named = wget && parsed.value(&to).is_none() && !parsed.has(&["--spider"]);
    let file = file.map(str::to_string).into_iter().collect();
    web(&operands, &method, sends, file, named)
}

/// What a request to `urls` does. `named` is whether it writes a file named
/// after the address.
fn web(urls: &[String], method: &str, sends: bool, written: Vec<String>, named: bool) -> Act {
    use Finding as F;
    let mut hosts: Vec<String> = Vec::new();
    for url in urls {
        let host = if url.starts_with(super::PHRASE) {
            url.clone()
        } else {
            host_of(url)
        };
        if !host.is_empty() && !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    let method = method.to_uppercase();
    let mut act = if method == "DELETE" {
        let at = |host: &String| phrase(format!("something at {}", super::marked(host)));
        Act::does(F::Deletes, hosts.iter().map(at))
    } else if sends || !["GET", "HEAD", "OPTIONS"].contains(&method.as_str()) {
        Act::does(F::Sends, hosts)
    } else if hosts.is_empty() {
        Act::unseen(phrase("a download"))
    } else {
        Act {
            unseen: hosts
                .iter()
                .map(|host| phrase(format!("a download from {}", super::marked(host))))
                .collect(),
            ..Act::default()
        }
    };
    let written: Vec<String> = written
        .into_iter()
        .filter(|file| file != "-" && file != "/dev/null")
        .collect();
    if !written.is_empty() {
        act = act.and(Act::touches(F::ChangesFiles, written));
    } else if named {
        act = act.and(only(F::ChangesFiles));
    }
    act
}

/// What `rsync`, `scp` and `sftp` do: they send, fetch, or copy here.
fn copies_away(name: &str, args: &[String]) -> Act {
    use Finding as F;
    let (values, longs): (&str, &[&str]) = if name == "rsync" {
        (
            "efTBM",
            &[
                "rsh=",
                "rsync-path=",
                "exclude=",
                "include=",
                "exclude-from=",
                "include-from=",
                "files-from=",
                "filter=",
                "max-size=",
                "min-size=",
                "bwlimit=",
                "timeout=",
                "port=",
                "log-file=",
                "backup-dir=",
                "suffix=",
                "temp-dir=",
                "partial-dir=",
                "link-dest=",
                "compare-dest=",
                "copy-dest=",
                "chmod=",
                "chown=",
                "info=",
                "out-format=",
                "password-file=",
                "address=",
                "block-size=",
                "checksum-choice=",
                "compress-choice=",
                "compress-level=",
                "contimeout=",
                "groupmap=",
                "iconv=",
                "log-file-format=",
                "max-alloc=",
                "max-delete=",
                "modify-window=",
                "only-write-batch=",
                "outbuf=",
                "protocol=",
                "read-batch=",
                "remote-option=",
                "skip-compress=",
                "sockopts=",
                "stop-after=",
                "stop-at=",
                "usermap=",
                "write-batch=",
                "zc=",
                "zl=",
            ],
        )
    } else {
        ("cDFiJloPSXbBR", &[])
    };
    let parsed = parse(args, values, "", longs);
    let plain_ssh = |value: &str| {
        value.split_whitespace().next() == Some("ssh") && !value.to_lowercase().contains("command")
    };
    let runs = parsed.options.iter().any(|(option, value)| {
        let value = value.as_deref().unwrap_or_default();
        match option.as_str() {
            "-e" | "--rsh" => !plain_ssh(value),
            "--rsync-path" => true,
            "-S" | "-F" | "-D" => name != "rsync",
            "-o" => name != "rsync" && !super::reader::ssh_setting_is_harmless(value),
            _ => false,
        }
    });
    let remote = |word: &String| {
        word.contains("://")
            || word
                .split_once(':')
                .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/'))
    };
    let host = |word: &String| match word.split_once("://") {
        Some((_, rest)) => host_of(rest),
        None => host_of(word.split(':').next().unwrap_or(word)),
    };
    let (sources, to) = match parsed.operands.split_last() {
        Some((to, sources)) => (sources, Some(to)),
        None => (&[][..], None),
    };
    if name == "rsync" && parsed.has(&["-n", "--dry-run"]) && !runs {
        return if parsed.operands.iter().any(remote) {
            Act::reads_outside()
        } else {
            Act::reads()
        };
    }
    let mut act = match to {
        // `sftp host` is a session; `sftp host:file` fetches it.
        Some(to) if name == "sftp" => Act::does(F::Sends, [host_of(to)]),
        Some(to) if remote(to) => Act::does(F::Sends, [host(to)]),
        Some(to) => Act::touches(F::ChangesFiles, vec![to.clone()]),
        None => Act::unseen(name),
    };
    for from in sources.iter().filter(|word| remote(word)) {
        act.unseen
            .push(phrase(format!("a download from {}", quoted(&host(from)))));
    }
    let deletes = parsed
        .options
        .iter()
        .any(|(option, _)| option.starts_with("--del"));
    if let Some(to) = to.filter(|_| name == "rsync" && deletes) {
        act = act.and(if remote(to) {
            Act::does(F::Deletes, [to.clone()])
        } else {
            Act::touches(F::Deletes, vec![to.clone()]).inside()
        });
    }
    if parsed.has(&["--remove-source-files"]) {
        act = act.and(Act::touches(F::Deletes, sources.to_vec()));
    }
    if runs {
        act = act.and(Act::unseen(format!("{name} with a program of its own")));
    }
    act
}

impl Act {
    /// It hits files in the folders it names, not those themselves.
    fn inside(mut self) -> Self {
        for done in &mut self.done {
            done.what = done.what.iter().map(|at| format!("{at}{INSIDE}")).collect();
        }
        self
    }
}

/// After a folder's name: files in it are meant.
pub(super) const INSIDE: char = '\u{1b}';
