//! What a command does, for the person asked to approve it.
//!
//! An approval prompt has the model's own words for a command, and those can
//! leave something out. [`read`] looks at the command itself: which programs
//! it runs, what it deletes, whether it uses `sudo`, pushes or posts, and
//! what it runs that can't be looked into. [`sent_back`] finds the parts of a
//! command that only read, so that a request to leave the sandbox can be cut
//! down to what has to leave it.
//!
//! It reads text, as [`crate::bash_safety`] does and with the same lexer: a
//! help for the person, not a boundary. So it never says that a command is
//! safe. It says what it found, and a program it doesn't know is named as one
//! ([`Reading::unseen`]) rather than passed over.

use std::collections::HashMap;

use crate::bash_safety::{
    self as safety, Lex, basename, env_split_string, find_exec_commands, is_assignment, normalised,
    script_command, shell_script, split_command_segments, split_substitutions, unwrap_wrappers,
    watch_script,
};

/// How deep a command inside a command is followed (`sh -c "ssh h 'sh -c …'"`).
const MAX_DEPTH: usize = 6;

/// Between a name and the machine it is on, in a finding's list.
const IN_PLACE: char = '\u{1f}';

/// How many names one line lists before it counts the rest.
const MAX_NAMED: usize = 4;

/// Something a command does that the person should know, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Finding {
    /// Takes administrator rights: `sudo`, `su`, `doas`.
    Admin,
    /// Deletes files, folders, branches, containers.
    Deletes,
    /// Sends data to another machine.
    Sends,
    /// Throws away work in a repository that isn't committed.
    DiscardsWork,
    /// Overwrites or deletes what a remote repository holds.
    ForcesPush,
    /// Merges or deletes on GitHub, or writes through its API.
    ChangesGitHub,
    /// Publishes a package or a release.
    Publishes,
    /// Reads or changes a password, a key or a sign-in.
    Credentials,
    /// Changes disks or volumes.
    Disks,
    /// Shuts down or restarts, or changes what the machine runs by itself.
    Machine,
    /// Pushes commits.
    Pushes,
    /// Opens or comments on something on GitHub.
    Posts,
    /// Installs software.
    Installs,
    /// Stops running programs.
    Stops,
    /// Commits.
    Commits,
    /// Changes a repository in another way.
    ChangesRepository,
    /// Creates, moves or changes files.
    ChangesFiles,
}

impl Finding {
    /// Whether it is one to be named as a danger, in colour.
    pub fn is_warning(self) -> bool {
        self <= Self::Machine
    }
}

/// What a command does, as far as its text tells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    /// The programs it runs, by name, in order, without those that only read
    /// or print: `git push`, `orb`.
    pub programs: Vec<String>,
    /// The programs in it that only read or print.
    pub readers: Vec<String>,
    /// What it was found to do, worst first, with what it does it to.
    pub findings: Vec<(Finding, Vec<String>)>,
    /// What it runs that can't be looked into: a script, the project's own
    /// code, a program Koda doesn't know.
    pub unseen: Vec<String>,
    /// The command in steps, one for each statement.
    pub steps: Vec<String>,
}

/// What one simple command turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    /// Part of the shell, or it only prints: `cd`, `echo`, `test`.
    Neutral,
    /// Only reads, and works inside the sandbox.
    Reads,
    /// Only reads, but the sandbox stops it: `ps`, `diskutil list`.
    ReadsOutside,
    /// Does something worth naming.
    Does(Finding, Vec<String>),
    /// Runs something that can't be looked into.
    Unseen(String),
}

/// Read `command`. `home` is the user's home folder, shown as `~`.
pub fn read(command: &str, home: Option<&str>) -> Reading {
    let mut reader = Reader {
        home: home.map(|h| h.trim_end_matches('/').to_string()),
        ..Reader::default()
    };
    reader.script(command, 0);
    let mut findings = reader.findings;
    findings.sort_by_key(|(finding, _)| *finding);
    Reading {
        programs: reader.programs,
        readers: reader.readers,
        findings,
        unseen: reader.unseen,
        steps: statements(command)
            .into_iter()
            .map(|step| step.trim().to_string())
            .filter(|step| !step.is_empty())
            .collect(),
    }
}

impl Reading {
    /// Whether the command was found to do `finding`.
    pub fn has(&self, finding: Finding) -> bool {
        self.findings.iter().any(|(found, _)| *found == finding)
    }

    /// Whether every program in it is known and none was found to change
    /// anything.
    pub fn found_nothing(&self) -> bool {
        self.findings.is_empty() && self.unseen.is_empty()
    }
}

/// One line about a command, for an approval prompt. Names stand in backticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub tone: Tone,
    pub text: String,
}

/// How a [`Line`] is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A danger, to be seen without opening anything.
    Warning,
    /// What it does.
    Plain,
    /// Nothing was found.
    Clear,
}

impl Reading {
    /// The lines an approval prompt shows, dangers first. `outside` is
    /// whether the command leaves the sandbox, `said` the model's own words
    /// for it: a delete or `sudo` they don't mention is pointed out.
    pub fn lines(&self, outside: bool, said: &str) -> Vec<Line> {
        let said = said.to_lowercase();
        let unsaid = |words: &[&str]| {
            if said.is_empty() || words.iter().any(|word| said.contains(word)) {
                ""
            } else {
                ". The reason above doesn't say so"
            }
        };
        let mut lines: Vec<Line> = self
            .findings
            .iter()
            .map(|(finding, what)| {
                let mut text = finding.text(what);
                text.push_str(match finding {
                    Finding::Admin => unsaid(&["sudo", "admin", "root"]),
                    Finding::Deletes => unsaid(&[
                        "delet",
                        "remov",
                        "clean",
                        "clear",
                        "eras",
                        "prun",
                        "uninstall",
                        "rm ",
                    ]),
                    _ => "",
                });
                let tone = if finding.is_warning() {
                    Tone::Warning
                } else {
                    Tone::Plain
                };
                Line { tone, text }
            })
            .collect();
        let plain = |text: String| Line {
            tone: Tone::Plain,
            text,
        };
        if !self.unseen.is_empty() {
            lines.push(plain(format!(
                "Runs {}, which Koda can't look into",
                listed(&self.unseen)
            )));
        }
        let place = if outside {
            "outside the sandbox"
        } else {
            "inside the sandbox"
        };
        let runs = match (self.programs.as_slice(), self.readers.len()) {
            ([], 0) => None,
            ([], _) => Some(format!("Runs {} {place}", listed(&self.readers))),
            (programs, 0) => Some(format!("Runs {} {place}", listed(programs))),
            (programs, 1) => Some(format!(
                "Runs {}, and {}, which only reads, {place}",
                listed(programs),
                listed(&self.readers)
            )),
            (programs, readers) => Some(format!(
                "Runs {}, and {readers} tools that only read, {place}",
                listed(programs)
            )),
        };
        lines.extend(runs.map(plain));
        if self.found_nothing() {
            lines.push(Line {
                tone: Tone::Clear,
                text: "Found nothing that deletes, changes files or uses `sudo`".into(),
            });
        }
        lines
    }

    /// What the button that approves the command says: what a yes does.
    pub fn yes(&self) -> &'static str {
        let only = |allowed: &[Finding]| {
            self.unseen.is_empty() && self.findings.iter().all(|(f, _)| allowed.contains(f))
        };
        let (commits, pushes) = (self.has(Finding::Commits), self.has(Finding::Pushes));
        if self.has(Finding::Deletes) {
            "Yes, delete"
        } else if commits && pushes && only(&[Finding::Commits, Finding::Pushes]) {
            "Yes, commit and push"
        } else if commits && only(&[Finding::Commits]) {
            "Yes, commit"
        } else if pushes && only(&[Finding::Pushes]) {
            "Yes, push"
        } else {
            "Yes, run it"
        }
    }

    /// Whether the command could be asked for again without its `sudo`.
    pub fn can_leave_out_sudo(&self) -> bool {
        self.has(Finding::Admin) && self.programs.len() + self.readers.len() > 1
    }

    /// Whether anything in it was found to be a danger.
    pub fn is_risky(&self) -> bool {
        self.findings
            .iter()
            .any(|(finding, _)| finding.is_warning())
    }
}

impl Finding {
    /// It as a sentence, with what it is done to.
    fn text(self, what: &[String]) -> String {
        let names = listed(what);
        let by = if names.is_empty() {
            String::new()
        } else {
            format!(" ({names})")
        };
        let of = |verb: &str, otherwise: &str| {
            if names.is_empty() {
                format!("{verb} {otherwise}")
            } else {
                format!("{verb} {names}")
            }
        };
        match self {
            Self::Admin => format!("Runs {names}, which takes administrator rights"),
            Self::Deletes => format!("{}. Koda can't bring that back", of("Deletes", "files")),
            Self::Sends => of("Sends data to", "another machine"),
            Self::DiscardsWork => format!("Throws away changes that aren't committed{by}"),
            Self::ForcesPush => of("Overwrites or deletes history on", "a remote"),
            Self::ChangesGitHub => format!("Merges, changes or deletes on GitHub{by}"),
            Self::Publishes => format!("Publishes for others{by}"),
            Self::Credentials => format!("Reads or changes a sign-in or a key{by}"),
            Self::Disks => format!("Changes disks{by}"),
            Self::Machine => format!("Changes how this computer runs{by}"),
            Self::Pushes => of("Pushes to", "a remote"),
            Self::Posts => format!("Posts on GitHub{by}"),
            Self::Installs => of("Installs", "software"),
            Self::Stops => format!("Stops running programs{by}"),
            Self::Commits => "Commits".into(),
            Self::ChangesRepository => format!("Changes the repository{by}"),
            Self::ChangesFiles => of("Changes", "files"),
        }
    }
}

/// `names` as code in a sentence: `` `a`, `b` and `c` ``, the rest counted.
pub fn listed(names: &[String]) -> String {
    let code = |name: &String| {
        let (name, place) = match name.split_once(IN_PLACE) {
            Some((name, place)) => (name, Some(place)),
            None => (name.as_str(), None),
        };
        // Words, with the name in them already marked: "the branch `x`".
        let words = ["the ", "what ", "a ", "an ", "Time Machine "]
            .iter()
            .any(|start| name.starts_with(start));
        let name = if words {
            name.to_string()
        } else {
            format!("`{}`", name.replace('`', "'"))
        };
        match place {
            Some(place) => format!("{name} in `{}`", place.replace('`', "'")),
            None => name,
        }
    };
    let shown: Vec<String> = names.iter().take(MAX_NAMED).map(code).collect();
    match (shown.as_slice(), names.len().saturating_sub(MAX_NAMED)) {
        ([], _) => String::new(),
        ([one], 0) => one.clone(),
        ([first @ .., last], 0) => format!("{} and {last}", first.join(", ")),
        (shown, more) => format!("{} and {more} more", shown.join(", ")),
    }
}

/// The parts of a command that asks to leave the sandbox, told apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentBack {
    /// Only read, and work inside the sandbox.
    pub inside: Vec<String>,
    /// The rest.
    pub outside: Vec<String>,
}

/// How many parts that only read a request may carry along: a `git status`
/// after a `git fetch` isn't worth a round trip.
const MAX_CARRIED: usize = 2;

/// What to do inside the sandbox instead, for a command that asks to leave
/// it with parts that needn't: when nothing in it needs to, or when more than
/// [`MAX_CARRIED`] of its parts only read. `None` when it can be asked about
/// as it is.
///
/// A wrong answer costs the model a step and lets nothing out: the parts it
/// names then run in the sandbox. So it may know programs by a list, which
/// deciding what is allowed may not (see [`crate::bash_safety`]).
pub fn sent_back(command: &str) -> Option<SentBack> {
    let parts = statements(command);
    // Under `set -e`, and after an `exit`, one part decides whether the next
    // one runs: such a script can't be cut up.
    let bound_together = split_command_segments(command).iter().any(|segment| {
        let words: Vec<&str> = segment.split_whitespace().collect();
        match words.as_slice() {
            ["set", options, ..] => options.starts_with('-') && options.contains('e'),
            _ => words.iter().any(|word| {
                matches!(
                    word.trim_matches([';', '}', ')']),
                    "exit" | "return" | "trap"
                )
            }),
        }
    });
    if bound_together {
        return None;
    }
    let mut out = SentBack {
        inside: Vec::new(),
        outside: Vec::new(),
    };
    for part in parts {
        let part = part.trim();
        let mut reader = Reader {
            sandboxed: true,
            ..Reader::default()
        };
        reader.script(part, 0);
        if reader.needs_outside || !reader.findings.is_empty() || !reader.unseen.is_empty() {
            out.outside.push(part.to_string());
        } else if !reader.readers.is_empty() {
            out.inside.push(part.to_string());
        }
    }
    let needless = !out.inside.is_empty() && out.outside.is_empty();
    (needless || out.inside.len() > MAX_CARRIED).then_some(out)
}

/// Goes through a command and the commands inside it.
#[derive(Debug, Default)]
struct Reader {
    home: Option<String>,
    /// For [`sent_back`]: writing in the temporary folder doesn't count.
    sandboxed: bool,
    programs: Vec<String>,
    readers: Vec<String>,
    findings: Vec<(Finding, Vec<String>)>,
    unseen: Vec<String>,
    /// Whether a program in it reads what the sandbox hides.
    needs_outside: bool,
    /// Shell variables with a value that is plain in the text, a `for`'s
    /// several.
    variables: HashMap<String, Vec<String>>,
    /// Where the commands run, when it isn't this machine: `ubuntu`.
    place: Option<String>,
}

fn push_new(list: &mut Vec<String>, item: String) {
    if !item.is_empty() && !list.contains(&item) {
        list.push(item);
    }
}

impl Reader {
    fn find(&mut self, finding: Finding, what: Vec<String>) {
        let what = what.into_iter().map(|name| match &self.place {
            Some(place) => format!("{name}{IN_PLACE}{place}"),
            None => name,
        });
        let at = self
            .findings
            .iter()
            .position(|(found, _)| *found == finding);
        let entry = match at {
            Some(at) => &mut self.findings[at],
            None => {
                self.findings.push((finding, Vec::new()));
                self.findings.last_mut().expect("just pushed")
            }
        };
        for name in what {
            push_new(&mut entry.1, name);
        }
    }

    /// `path` as a person writes it: the home folder is `~`.
    fn shown(&self, path: &str) -> String {
        let homes = [self.home.as_deref(), Some("$HOME"), Some("${HOME}")];
        for home in homes.into_iter().flatten().filter(|h| !h.is_empty()) {
            if let Some(rest) = path.strip_prefix(home)
                && (rest.is_empty() || rest.starts_with('/'))
            {
                return format!("~{rest}");
            }
        }
        path.to_string()
    }

    /// `word` with the variables whose value is in the text put in.
    fn expanded(&self, word: &str) -> Vec<String> {
        for (name, values) in &self.variables {
            for form in [format!("${{{name}}}"), format!("${name}")] {
                let Some(at) = word.find(&form) else {
                    continue;
                };
                // `$d` isn't in `$dir`.
                let after = word.get(at + form.len()..).unwrap_or_default();
                if !form.ends_with('}')
                    && after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                {
                    continue;
                }
                return values
                    .iter()
                    .take(64)
                    .map(|value| word.replacen(&form, value, 1))
                    .collect();
            }
        }
        vec![word.to_string()]
    }

    /// The arguments that aren't options, as shown to a person.
    fn targets(&self, args: &[String]) -> Vec<String> {
        let mut only_names = false;
        let mut out = Vec::new();
        for arg in args {
            if arg == "--" && !only_names {
                only_names = true;
            } else if only_names || !arg.starts_with('-') {
                for value in self.expanded(arg) {
                    // A value can hold a variable itself: `W=$HOME/x`.
                    out.extend(self.expanded(&value).iter().map(|v| self.shown(v)));
                }
            }
        }
        out
    }

    /// Read a whole script: its heredocs, substitutions and commands.
    fn script(&mut self, command: &str, depth: usize) {
        if depth > MAX_DEPTH {
            push_new(&mut self.unseen, "a command nested too deep".into());
            return;
        }
        let (rest, bodies) = safety::without_heredocs(command);
        for body in bodies {
            if body.to_shell {
                self.script(&body.text, depth + 1);
            } else if !body.quoted {
                match safety::heredoc_substitutions(&body.text) {
                    Some(inner) => inner.iter().for_each(|c| self.script(c, depth + 1)),
                    None => push_new(&mut self.unseen, "text with an open `$(`".into()),
                }
            }
        }
        let Some((outer, inner)) = split_substitutions(&rest) else {
            push_new(
                &mut self.unseen,
                "a command whose quotes or brackets don't close".into(),
            );
            return;
        };
        for command in &inner {
            self.script(command, depth + 1);
        }
        if !inner.is_empty() && safety::runs_substitution(&outer) {
            push_new(&mut self.unseen, "what another command in it prints".into());
        }
        for segment in split_command_segments(&outer) {
            self.segment(segment, depth);
        }
    }

    /// Read one simple command, up to a `|`, `;`, `&&` or line break.
    fn segment(&mut self, segment: &str, depth: usize) {
        let (segment, written) = without_redirects(segment);
        for target in written {
            for target in self.targets(std::slice::from_ref(&target)) {
                let scratch = target.starts_with("/tmp/")
                    || target.starts_with("/private/tmp/")
                    || target.starts_with("$TMPDIR");
                if !(self.sandboxed && scratch) {
                    self.find(Finding::ChangesFiles, vec![target]);
                }
            }
        }
        let Some(tokens) = safety::segment_tokens(&segment) else {
            push_new(&mut self.unseen, "a part Koda can't read".into());
            return;
        };
        self.remember_variables(&segment, &tokens);
        self.command(&tokens, depth);
    }

    /// Keep `NAME=value` and `for name in a b c`.
    fn remember_variables(&mut self, segment: &str, tokens: &[String]) {
        if let [first, name, word, values @ ..] = tokens
            && first == "for"
            && word == "in"
        {
            let values = values.iter().flat_map(|v| self.expanded(v)).collect();
            self.variables.insert(name.clone(), values);
            return;
        }
        for word in shlex::split(segment.trim()).unwrap_or_default() {
            if !is_assignment(&word) {
                break;
            }
            if let Some((name, value)) = word.split_once('=')
                && !value.contains(safety::SUBSTITUTION)
            {
                let value = self.expanded(value);
                self.variables.insert(name.to_string(), value);
            }
        }
    }

    /// Read one command given as its words.
    fn command(&mut self, tokens: &[String], depth: usize) {
        if matches!(
            tokens.first().map(String::as_str),
            Some("for" | "select" | "case")
        ) {
            return;
        }
        let from_xargs = tokens
            .iter()
            .any(|t| basename(t) == "xargs" && !t.starts_with('-'));
        let inner = unwrap_wrappers(tokens);
        let Some(first) = inner.first() else {
            // `env` by itself prints the variables.
            if tokens.first().is_some_and(|t| basename(t) == "env") {
                push_new(&mut self.readers, "env".into());
            }
            return;
        };
        let script = match basename(first) {
            "eval" => Some(inner[1..].join(" ")),
            "trap" => inner.get(1).cloned(),
            "env" => env_split_string(inner),
            "watch" => watch_script(inner),
            "script" => script_command(inner),
            _ => shell_script(inner).map(str::to_string),
        };
        if let Some(script) = script {
            if depth < MAX_DEPTH {
                self.script(&script, depth + 1);
            }
            return;
        }
        for command in find_exec_commands(inner) {
            // `{}` is what `find` finds.
            let from = inner.get(1).map_or_else(String::new, |at| self.shown(at));
            let command: Vec<String> = command
                .iter()
                .map(|word| match word.as_str() {
                    "{}" => format!("what `find` finds in `{from}`"),
                    word => word.to_string(),
                })
                .collect();
            self.command(&command, depth + 1);
        }
        if let Some((place, command)) = elsewhere(inner) {
            push_new(&mut self.programs, basename(first).to_string());
            self.needs_outside = true;
            let before = self.place.replace(place);
            match command {
                Elsewhere::Words(words) if !words.is_empty() => self.command(&words, depth + 1),
                Elsewhere::Script(script) if !script.trim().is_empty() => {
                    self.script(&script, depth + 1);
                }
                _ => push_new(&mut self.unseen, "a shell on another machine".into()),
            }
            self.place = before;
            return;
        }
        self.record(inner, from_xargs);
    }

    /// Look at one program and its arguments, and keep what it does.
    fn record(&mut self, argv: &[String], from_xargs: bool) {
        let words = normalised(argv);
        let name = display_name(&words);
        let act = if argv[0].starts_with('$') {
            match self.expanded(&argv[0]).as_slice() {
                [known] if !known.starts_with('$') => {
                    let mut argv = argv.to_vec();
                    argv[0].clone_from(known);
                    return self.record(&argv, from_xargs);
                }
                _ => Act::Unseen(format!("a program named by {}", argv[0])),
            }
        } else {
            act_of(&argv[0], &words)
        };
        match act {
            Act::Neutral => {}
            Act::Reads => push_new(&mut self.readers, name),
            Act::ReadsOutside => {
                self.needs_outside = true;
                push_new(&mut self.programs, name);
            }
            Act::Does(finding, what) => {
                push_new(&mut self.programs, name);
                let mut what = self.targets(&what);
                if from_xargs && what.is_empty() {
                    what.push("what the command before it lists".into());
                }
                self.find(finding, what);
            }
            Act::Unseen(what) => {
                push_new(&mut self.programs, name);
                let what = self.shown(&what);
                push_new(&mut self.unseen, what);
            }
        }
    }
}

/// A command another machine or container runs.
enum Elsewhere {
    Words(Vec<String>),
    /// Handed to a shell there as one line, as `ssh` does.
    Script(String),
}

/// The command `orb`, `ssh` or `docker exec` runs, and where.
fn elsewhere(argv: &[String]) -> Option<(String, Elsewhere)> {
    let program = basename(&argv[0]);
    let mut at = 1;
    let mut place = None;
    let takes_value: &[&str] = match program {
        "orb" | "orbctl" => &["-m", "--machine", "-u", "--user", "-w", "--workdir"],
        "ssh" => &[
            "-p", "-i", "-l", "-o", "-F", "-J", "-L", "-R", "-D", "-W", "-b", "-c", "-E", "-e",
            "-I", "-m", "-O", "-Q", "-S", "-w",
        ],
        "docker" | "podman" => &[
            "-e",
            "--env",
            "-u",
            "--user",
            "-w",
            "--workdir",
            "--env-file",
        ],
        _ => return None,
    };
    if matches!(program, "docker" | "podman") {
        if argv.get(1).map(String::as_str) != Some("exec") {
            return None;
        }
        at = 2;
    }
    while let Some(word) = argv.get(at).filter(|w| w.starts_with('-')) {
        if takes_value.contains(&word.as_str()) {
            if matches!(word.as_str(), "-m" | "--machine") && program.starts_with("orb") {
                place = argv.get(at + 1).cloned();
            }
            at += 1;
        }
        at += 1;
    }
    let rest = argv.get(at..).unwrap_or_default();
    match program {
        "ssh" => {
            let (host, command) = rest.split_first()?;
            Some((host.clone(), Elsewhere::Script(command.join(" "))))
        }
        "docker" | "podman" => {
            let (container, command) = rest.split_first()?;
            Some((container.clone(), Elsewhere::Words(command.to_vec())))
        }
        _ => {
            let command = match rest.first().map(String::as_str) {
                Some("run") => rest.get(1..).unwrap_or_default(),
                // `orb list` and `orb start x` are orb's own.
                Some(own) if ORB_COMMANDS.contains(&own) && place.is_none() => return None,
                _ => rest,
            };
            let place = place.unwrap_or_else(|| "the Linux machine".into());
            Some((place, Elsewhere::Words(command.to_vec())))
        }
    }
}

/// `orb`'s own commands; any other word is a command for the machine.
const ORB_COMMANDS: &[&str] = &[
    "clone", "config", "create", "debug", "default", "delete", "doctor", "export", "help",
    "import", "info", "list", "login", "logout", "logs", "pull", "push", "rename", "report",
    "reset", "restart", "ssh", "start", "status", "stop", "top", "update", "version",
];

/// How a program is named to a person: with its subcommand where that says
/// what it does.
fn display_name(words: &[String]) -> String {
    let word = |at: usize| words.get(at).filter(|w| !w.starts_with('-'));
    let Some(program) = words.first() else {
        return String::new();
    };
    let parts = match program.as_str() {
        "gh" => 3,
        "git" | "cargo" | "npm" | "pnpm" | "yarn" | "docker" | "brew" | "launchctl" | "kubectl"
        | "uv" | "go" => 2,
        _ => 1,
    };
    let mut name = program.clone();
    for part in (1..parts).map_while(word) {
        name.push(' ');
        name.push_str(part);
    }
    name
}

/// Parts of the shell, and programs that only print or wait.
const NEUTRAL: &[&str] = &[
    "cd", "pushd", "popd", "echo", "printf", "true", "false", ":", "test", "[", "[[", "((", "exit",
    "return", "set", "sync", "shopt", "export", "unset", "local", "readonly", "declare", "typeset",
    "read", "wait", "shift", "break", "continue", "fi", "done", "esac", "then", "else", "do", "}",
    "{", ")", "sleep", "umask", "ulimit", "alias", "unalias", "hash", "jobs",
];

/// Programs that only read files or the system, whatever their arguments,
/// and work in the sandbox.
const READERS: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "cut",
    "tr",
    "uniq",
    "nl",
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
    "rg",
    "ag",
    "du",
    "df",
    "stat",
    "file",
    "readlink",
    "realpath",
    "basename",
    "dirname",
    "pwd",
    "which",
    "whereis",
    "type",
    "date",
    "cal",
    "uname",
    "sw_vers",
    "hostname",
    "whoami",
    "id",
    "groups",
    "uptime",
    "arch",
    "nproc",
    "seq",
    "jq",
    "yq",
    "md5",
    "md5sum",
    "shasum",
    "sha256sum",
    "sha1sum",
    "cksum",
    "strings",
    "hexdump",
    "xxd",
    "od",
    "tree",
    "less",
    "more",
    "lsof",
    "printenv",
    "locale",
    "tty",
    "bc",
    "expr",
    "getconf",
    "otool",
    "nm",
    "plutil",
    "mdls",
    "mdfind",
    "fd",
    "bat",
    "eza",
    "tokei",
    "cloc",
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

/// Whether `args` have the short option `c`, alone or among others: `-rf`.
fn short_flag(args: &[String], c: char) -> bool {
    args.iter()
        .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(c))
}

/// What a program does with its arguments. `program` is the word as written,
/// `words` the same command as [`normalised`] gives it.
fn act_of(program: &str, words: &[String]) -> Act {
    let name = words[0].as_str();
    let args = &words[1..];
    if NEUTRAL.contains(&name) || is_assignment(program) {
        return Act::Neutral;
    }
    if program.contains('/') && !PROGRAM_FOLDERS.iter().any(|dir| program.starts_with(dir)) {
        return Act::Unseen(program.to_string());
    }
    if READERS.contains(&name) {
        return Act::Reads;
    }
    if OUTSIDE_READERS.contains(&name) {
        return Act::ReadsOutside;
    }
    match name {
        "git" => return git(args),
        "gh" => return gh(args),
        _ => {}
    }
    file_program(name, args)
        .or_else(|| system_program(name, args))
        .or_else(|| tool_program(name, args))
        .unwrap_or_else(|| Act::Unseen(name.to_string()))
}

/// What a program that handles files does.
fn file_program(name: &str, args: &[String]) -> Option<Act> {
    use Finding as F;
    let has = |flags: &[&str]| args.iter().any(|a| flags.contains(&a.as_str()));
    let short = |c: char| short_flag(args, c);
    let rest = |from: usize| args.get(from..).unwrap_or_default().to_vec();
    let does = |finding: Finding, what: Vec<String>| Act::Does(finding, what);
    Some(match name {
        "sudo" | "su" | "doas" => does(F::Admin, vec![name.into()]),
        "rm" | "rmdir" | "unlink" | "trash" | "shred" => does(F::Deletes, rest(0)),
        "find" => {
            let from = args.first().cloned().into_iter().collect::<Vec<_>>();
            if has(&["-delete"]) {
                does(
                    F::Deletes,
                    from.iter()
                        .map(|at| format!("what `find` finds in `{at}`"))
                        .collect(),
                )
            } else if args.iter().any(|a| a.starts_with("-fprint") || a == "-fls") {
                does(F::ChangesFiles, Vec::new())
            } else {
                Act::Reads
            }
        }
        "sed" | "gsed" => {
            if args
                .iter()
                .any(|a| a.starts_with("-i") || a.starts_with("--in-place"))
            {
                does(F::ChangesFiles, args.last().cloned().into_iter().collect())
            } else {
                Act::Reads
            }
        }
        "awk" | "gawk" | "mawk" => {
            let runs_or_writes = args.iter().any(|a| {
                a.contains("system(")
                    || a.contains("getline")
                    || a.contains("print >")
                    || a.contains("| \"")
            });
            if runs_or_writes || short('f') && !short('F') {
                Act::Unseen(format!("an {name} program"))
            } else {
                Act::Reads
            }
        }
        "sort" if !short('o') && !args.iter().any(|a| a.starts_with("--output")) => Act::Reads,
        "command" | "xargs" => Act::Reads,
        "touch" | "mkdir" | "cp" | "mv" | "ln" | "chmod" | "chown" | "chflags" | "xattr"
        | "install" | "tee" | "truncate" | "ditto" | "patch" | "sort" | "mktemp" => {
            let targets = match name {
                "chmod" | "chown" | "chflags" => args
                    .iter()
                    .filter(|a| !a.starts_with('-'))
                    .skip(1)
                    .cloned()
                    .collect(),
                "cp" | "ln" | "ditto" | "install" => args.last().cloned().into_iter().collect(),
                "patch" | "sort" | "mktemp" | "xattr" => Vec::new(),
                _ => rest(0),
            };
            does(F::ChangesFiles, targets)
        }
        "tar" | "zip" | "unzip" | "gzip" | "gunzip" | "xz" | "zstd" => {
            does(F::ChangesFiles, Vec::new())
        }
        "rsync" | "scp" | "sftp" => {
            match args.iter().find(|a| !a.starts_with('-') && a.contains(':')) {
                Some(remote) => does(
                    F::Sends,
                    vec![remote.split(':').next().unwrap_or(remote).into()],
                ),
                None => does(F::ChangesFiles, args.last().cloned().into_iter().collect()),
            }
        }
        "curl" | "wget" | "http" | "xh" => {
            let host = args
                .iter()
                .find_map(|a| a.split_once("://").map(|(_, rest)| rest))
                .and_then(|rest| rest.split(['/', '?', ':']).next())
                .map(str::to_string);
            let sends = short('d')
                || short('F')
                || short('T')
                || args.iter().any(|a| {
                    ["--data", "--form", "--upload-file", "--json", "--post"]
                        .iter()
                        .any(|f| a.starts_with(f))
                });
            match host {
                Some(host) if sends => does(F::Sends, vec![host]),
                Some(host) => Act::Unseen(format!("a download from {host}")),
                None => Act::Unseen(name.to_string()),
            }
        }
        _ => return None,
    })
}

/// What a program that looks at or changes the machine does.
fn system_program(name: &str, args: &[String]) -> Option<Act> {
    use Finding as F;
    let has = |flags: &[&str]| args.iter().any(|a| flags.contains(&a.as_str()));
    let short = |c: char| short_flag(args, c);
    let sub = args.first().map_or("", String::as_str);
    let sub2 = args.get(1).map_or("", String::as_str);
    let rest = |from: usize| args.get(from..).unwrap_or_default().to_vec();
    let does = |finding: Finding, what: Vec<String>| Act::Does(finding, what);
    Some(match name {
        "kill" | "pkill" | "killall" => does(F::Stops, vec![name.into()]),
        "dd" | "mkfs" | "fdisk" | "newfs" => does(F::Disks, vec![name.into()]),
        "diskutil" => match (sub, sub2) {
            ("list" | "info" | "activity" | "listFilesystems", _)
            | ("apfs", "list" | "listSnapshots" | "listUsers" | "listVolumeGroups") => {
                Act::ReadsOutside
            }
            _ => does(F::Disks, vec![format!("diskutil {sub}")]),
        },
        "tmutil" => match sub {
            "listlocalsnapshots" => Act::Reads,
            "listbackups" | "status" | "destinationinfo" => Act::ReadsOutside,
            "delete" | "deletelocalsnapshots" | "thinlocalsnapshots" => {
                does(F::Deletes, vec!["Time Machine snapshots".into()])
            }
            _ => does(F::Machine, vec![format!("tmutil {sub}")]),
        },
        "reboot" | "shutdown" | "halt" => does(F::Machine, vec![name.into()]),
        "launchctl" => match sub {
            "list" | "print" | "blame" | "help" => Act::ReadsOutside,
            _ => does(F::Machine, vec![format!("launchctl {sub}")]),
        },
        "crontab" if has(&["-l"]) => Act::ReadsOutside,
        "crontab" => does(F::Machine, vec!["crontab".into()]),
        "defaults" if matches!(sub, "read" | "find" | "domains") => Act::Reads,
        "defaults" => does(F::Machine, vec![format!("defaults {sub}")]),
        "security" => does(F::Credentials, vec!["security".into()]),
        "ssh-keygen" | "ssh-add" | "gpg" => does(F::Credentials, vec![name.into()]),
        "open" | "osascript" => Act::Unseen(name.to_string()),
        "sysctl" if !short('w') && !args.iter().any(|a| a.contains('=')) => Act::Reads,
        "orb" | "orbctl" => match sub {
            "list" | "status" | "info" | "version" | "logs" | "doctor" => Act::ReadsOutside,
            "config" if matches!(sub2, "show" | "get" | "") => Act::ReadsOutside,
            "delete" | "reset" => does(F::Deletes, rest(1)),
            _ => Act::Unseen(format!("orb {sub}")),
        },
        _ => return None,
    })
}

/// What a program that builds, installs or runs code does.
fn tool_program(name: &str, args: &[String]) -> Option<Act> {
    use Finding as F;
    let has = |flags: &[&str]| args.iter().any(|a| flags.contains(&a.as_str()));
    let short = |c: char| short_flag(args, c);
    let sub = args.first().map_or("", String::as_str);
    let sub2 = args.get(1).map_or("", String::as_str);
    let rest = |from: usize| args.get(from..).unwrap_or_default().to_vec();
    let does = |finding: Finding, what: Vec<String>| Act::Does(finding, what);
    Some(match name {
        "docker" | "podman" => match (sub, sub2) {
            ("ps" | "images" | "logs" | "inspect" | "version" | "info" | "stats" | "top", _)
            | ("system", "df" | "info")
            | (
                "image" | "container" | "volume" | "network" | "context",
                "ls" | "list" | "inspect",
            ) => Act::ReadsOutside,
            ("rm" | "rmi", _) => does(F::Deletes, rest(1)),
            (_, "rm" | "prune" | "remove") => does(F::Deletes, vec![format!("{name} {sub}")]),
            _ => Act::Unseen(format!("{name} {sub}")),
        },
        "brew" => match sub {
            "list" | "info" | "search" | "outdated" | "deps" | "leaves" | "config" | "--prefix"
            | "--version" | "doctor" => Act::Reads,
            "cleanup" if short('n') || has(&["--dry-run"]) => Act::Reads,
            "cleanup" | "uninstall" | "remove" | "rm" | "autoremove" => {
                does(F::Deletes, vec![format!("brew {sub}")])
            }
            _ => does(F::Installs, rest(1)),
        },
        "pip" | "pip3" | "gem" | "apt" | "apt-get" | "dnf" | "pacman" => match sub {
            "list" | "show" | "freeze" | "search" => Act::Reads,
            _ => does(F::Installs, rest(1)),
        },
        "npm" | "pnpm" | "yarn" => match sub {
            "publish" => does(F::Publishes, vec![format!("{name} publish")]),
            "ls" | "list" | "view" | "outdated" => Act::Reads,
            "install" | "i" | "ci" | "add" | "" => does(F::Installs, rest(1)),
            _ => Act::Unseen(format!("the project's own code ({name} {sub})")),
        },
        "cargo" => match sub {
            "publish" | "yank" => does(F::Publishes, vec![format!("cargo {sub}")]),
            "metadata" | "tree" | "search" | "--version" => Act::Reads,
            "install" | "add" => does(F::Installs, rest(1)),
            "clean" => does(F::Deletes, vec!["the build folder".into()]),
            _ => Act::Unseen(format!("the project's own code (cargo {sub})")),
        },
        "make" | "just" | "npx" | "uv" | "uvx" | "go" | "pytest" | "tox" | "gradle" | "mvn"
        | "xcodebuild" | "swift" | "bundle" | "rake" => Act::Unseen(format!(
            "the project's own code ({})",
            format!("{name} {sub}").trim()
        )),
        "python" | "python3" | "node" | "ruby" | "perl" | "deno" | "bun" | "php" | "lua"
        | "source" | "." => match args.iter().find(|a| !a.starts_with('-')) {
            _ if has(&["--version", "-V", "-v"]) => Act::Reads,
            Some(script) if !short('c') && !short('e') => Act::Unseen(script.clone()),
            _ => Act::Unseen(format!("a {name} script")),
        },
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => {
            match args.iter().find(|a| !a.starts_with('-')) {
                // `bash -n script` only checks it.
                Some(_) if short('n') => Act::Reads,
                Some(script) => Act::Unseen(script.clone()),
                None => Act::Unseen("what is piped into a shell".into()),
            }
        }
        "git-lfs" => does(F::ChangesRepository, vec!["git-lfs".into()]),
        name if name.starts_with("python") => Act::Unseen(format!("a {name} script")),
        _ => return None,
    })
}

/// What a `git` command does, its global options already left out.
fn git(args: &[String]) -> Act {
    use Finding as F;
    let sub = args.first().map_or("", String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    let has = |flags: &[&str]| rest.iter().any(|a| flags.contains(&a.as_str()));
    let names = || {
        rest.iter()
            .filter(|a| !a.starts_with('-'))
            .cloned()
            .collect::<Vec<_>>()
    };
    let short = |c: char| {
        rest.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(c))
    };
    let whole: Vec<String> = std::iter::once("git".to_string())
        .chain(args.iter().cloned())
        .collect();
    match sub {
        "status" | "log" | "show" | "diff" | "rev-parse" | "ls-files" | "ls-tree" | "cat-file"
        | "blame" | "describe" | "shortlog" | "grep" | "rev-list" | "merge-base" | "name-rev"
        | "for-each-ref" | "show-ref" | "check-ignore" | "count-objects" | "var" | "version"
        | "--version" | "diff-tree" | "diff-index" | "whatchanged" | "cherry" | "range-diff"
        | "verify-commit" | "help" => Act::Reads,
        "fsck" => Act::Reads,
        "reflog" if !has(&["expire", "delete"]) => Act::Reads,
        "remote" if rest.is_empty() || has(&["-v", "show", "get-url"]) => Act::Reads,
        "config"
            if has(&[
                "--get",
                "--list",
                "-l",
                "get",
                "list",
                "--get-all",
                "--get-regexp",
            ]) =>
        {
            Act::Reads
        }
        "worktree" | "stash"
            if matches!(rest.first().map(String::as_str), Some("list" | "show")) =>
        {
            Act::Reads
        }
        "tag" if rest.is_empty() || has(&["-l", "--list"]) => Act::Reads,
        "branch" if names().is_empty() || has(&["--list", "-l", "--contains", "--merged"]) => {
            Act::Reads
        }
        // Over SSH, or to a host: neither works in the sandbox by itself.
        "ls-remote" => Act::ReadsOutside,
        "worktree" if has(&["remove"]) => Act::Does(F::Deletes, names().split_off(1)),
        "branch" if short('d') || short('D') || has(&["--delete"]) => Act::Does(
            F::Deletes,
            names()
                .iter()
                .map(|b| format!("the branch `{b}`"))
                .collect(),
        ),
        "tag" if short('d') || has(&["--delete"]) => Act::Does(
            F::Deletes,
            names().iter().map(|t| format!("the tag `{t}`")).collect(),
        ),
        "rm" => Act::Does(F::Deletes, rest.to_vec()),
        "reset" if has(&["--hard", "--merge", "--keep"]) => {
            Act::Does(F::DiscardsWork, vec!["git reset".into()])
        }
        "clean" if !(short('n') || has(&["--dry-run"])) => {
            Act::Does(F::DiscardsWork, vec!["git clean".into()])
        }
        "restore" => Act::Does(F::DiscardsWork, vec!["git restore".into()]),
        "checkout" if has(&["--", ".", "-f", "--force"]) => {
            Act::Does(F::DiscardsWork, vec!["git checkout".into()])
        }
        "stash" if has(&["drop", "clear"]) => Act::Does(F::DiscardsWork, vec!["git stash".into()]),
        "push" => {
            let to = names();
            let place = to
                .first()
                .cloned()
                .unwrap_or_else(|| "the branch's remote".into());
            if safety::is_dangerous(&whole) {
                Act::Does(F::ForcesPush, vec![place])
            } else {
                Act::Does(F::Pushes, vec![place])
            }
        }
        "commit" => Act::Does(F::Commits, Vec::new()),
        "" => Act::Reads,
        _ => Act::Does(F::ChangesRepository, vec![format!("git {sub}")]),
    }
}

/// What a `gh` command does.
fn gh(args: &[String]) -> Act {
    use Finding as F;
    let sub = args.first().map_or("", String::as_str);
    let verb = args.get(1).map_or("", String::as_str);
    let named = || vec![format!("gh {sub} {verb}").trim().to_string()];
    match (sub, verb) {
        ("api", _) => {
            let whole: Vec<String> = std::iter::once("gh".to_string())
                .chain(args.iter().cloned())
                .collect();
            if safety::is_dangerous(&whole) {
                Act::Does(F::ChangesGitHub, vec!["gh api".into()])
            } else {
                Act::Reads
            }
        }
        ("auth", "status") if !args.iter().any(|a| a == "-t" || a == "--show-token") => Act::Reads,
        ("auth" | "secret" | "ssh-key" | "gpg-key" | "variable", _) => {
            Act::Does(F::Credentials, named())
        }
        ("search" | "status" | "version" | "--version" | "help" | "", _) => Act::Reads,
        (_, "view" | "list" | "checks" | "diff" | "status" | "watch") => Act::Reads,
        (_, "download" | "clone" | "checkout") => Act::Does(F::ChangesFiles, Vec::new()),
        ("release", "create" | "upload") => Act::Does(F::Publishes, named()),
        (_, "merge" | "delete" | "archive" | "rename" | "transfer" | "disable" | "cancel") => {
            Act::Does(F::ChangesGitHub, named())
        }
        (
            "pr" | "issue" | "gist" | "label" | "run" | "workflow" | "repo" | "release" | "project",
            _,
        ) => Act::Does(F::Posts, named()),
        _ => Act::Unseen(named().remove(0)),
    }
}

/// `segment` without its redirects, and the files they write.
fn without_redirects(segment: &str) -> (String, Vec<String>) {
    let lexed = safety::lex(segment);
    let mut rest = String::with_capacity(segment.len());
    let mut written = Vec::new();
    let code = |k: usize, wanted: char| {
        lexed
            .get(k)
            .is_some_and(|&(_, c, kind)| kind == Lex::Code && c == wanted)
    };
    let mut k = 0;
    while k < lexed.len() {
        let (_, c, kind) = lexed[k];
        // `$((a > b))` and `[[ a > b ]]` compare; nothing marks them here, and
        // naming a file too many is the safe side.
        let opens = kind == Lex::Code && (c == '>' || c == '<' || (c == '&' && code(k + 1, '>')));
        if !opens {
            rest.push(c);
            k += 1;
            continue;
        }
        // The descriptor before it: `2>`.
        if rest.ends_with(|d: char| d.is_ascii_digit()) {
            let word_start = rest.trim_end_matches(|d: char| d.is_ascii_digit());
            if word_start.is_empty() || word_start.ends_with([' ', '\t']) {
                rest.truncate(word_start.len());
            }
        }
        let writes = !(c == '<' && !code(k + 1, '>'));
        k += 1;
        while code(k, '>') || code(k, '<') || code(k, '|') || code(k, '&') {
            k += 1;
        }
        while code(k, ' ') || code(k, '\t') {
            k += 1;
        }
        let mut target = String::new();
        while let Some(&(_, c, kind)) = lexed.get(k) {
            if kind == Lex::Code && (c.is_whitespace() || "<>()".contains(c)) {
                break;
            }
            // The quotes themselves are `Code`; what is in them is not.
            if !(kind == Lex::Code && (c == '"' || c == '\'')) {
                target.push(c);
            }
            k += 1;
        }
        rest.push(' ');
        let harmless = target.is_empty()
            || target == "-"
            || target.chars().all(|c| c.is_ascii_digit())
            || matches!(
                target.as_str(),
                "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty"
            );
        if writes && !harmless {
            written.push(target);
        }
    }
    (rest, written)
}

/// `command` cut into its statements at each `;`, line break and `&` that
/// isn't inside a loop, a condition, a group or a heredoc. One that doesn't
/// close comes back whole.
fn statements(command: &str) -> Vec<String> {
    let lexed = safety::lex(command);
    let mut out = Vec::new();
    let mut statement = String::new();
    let mut word = String::new();
    // Whether the next word is a command's first, where a keyword counts.
    let mut at_start = true;
    let mut depth = 0i32;
    let mut in_body = false;
    let mut k = 0;
    while k < lexed.len() {
        let (_, c, kind) = lexed[k];
        if in_body && kind != Lex::Heredoc {
            in_body = false;
            if depth == 0 {
                out.push(std::mem::take(&mut statement));
                at_start = true;
            }
        }
        in_body = in_body || kind == Lex::Heredoc;
        let next = lexed.get(k + 1).copied();
        let breaks = kind == Lex::Code && (c.is_whitespace() || ";|&()".contains(c));
        if breaks {
            if !word.is_empty() {
                let keyword = std::mem::take(&mut word);
                if at_start {
                    depth += match keyword.as_str() {
                        "for" | "while" | "until" | "select" | "if" | "case" | "{" => 1,
                        "done" | "fi" | "esac" | "}" => -1,
                        _ => 0,
                    };
                }
                at_start = matches!(
                    keyword.as_str(),
                    "do" | "then" | "else" | "elif" | "!" | "{" | "time" | "while" | "until" | "if"
                );
            }
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if ";|&()\n".contains(c) {
                at_start = true;
            }
            let redirect = |c: Option<char>| matches!(c, Some('>' | '<'));
            let previous = k.checked_sub(1).map(|k| lexed[k].1);
            let single_and = c == '&'
                && next.map(|n| n.1) != Some('&')
                && previous != Some('&')
                && !redirect(previous)
                && !redirect(next.map(|n| n.1));
            let before_body = next.is_some_and(|n| n.2 == Lex::Heredoc);
            if depth == 0 && !before_body && (c == ';' || c == '\n' || single_and) {
                if single_and {
                    statement.push('&');
                }
                out.push(std::mem::take(&mut statement));
                k += 1;
                continue;
            }
        } else if kind == Lex::Code || kind == Lex::Quoted || kind == Lex::Escaped {
            word.push(c);
        }
        if kind != Lex::Comment {
            statement.push(c);
        }
        k += 1;
    }
    if at_start && matches!(word.as_str(), "done" | "fi" | "esac" | "}") {
        depth -= 1;
    }
    out.push(statement);
    if depth != 0 {
        return vec![command.to_string()];
    }
    out.retain(|s| !s.trim().is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(command: &str) -> Vec<(Finding, Vec<String>)> {
        read(command, Some("/Users/me")).findings
    }

    /// What a command is found to do, and to what, through the wrappers,
    /// variables, loops and shells it can stand in.
    #[test]
    fn a_command_s_dangers_are_named_with_what_they_hit() {
        use Finding::{
            Admin, ChangesFiles, ChangesGitHub, Commits, Credentials, Deletes, DiscardsWork, Disks,
            ForcesPush, Installs, Machine, Posts, Publishes, Pushes, Sends, Stops,
        };
        type Expected = [(Finding, &'static [&'static str])];
        let cases: &[(&str, &Expected)] = &[
            ("rm -rf build", &[(Deletes, &["build"])]),
            ("/bin/rm -rf /Users/me/x", &[(Deletes, &["~/x"])]),
            (
                "D=$HOME/.cache/x; rm -rf -- \"$D\"",
                &[(Deletes, &["~/.cache/x"])],
            ),
            (
                "for d in a b; do rm -r \"$d/target\"; done",
                &[(Deletes, &["a/target", "b/target"])],
            ),
            ("rm -rf $UNKNOWN", &[(Deletes, &["$UNKNOWN"])]),
            ("if [ -d a ]; then rm -f a; fi", &[(Deletes, &["a"])]),
            ("sh -c 'rm -f a'", &[(Deletes, &["a"])]),
            ("echo $(rm -f a)", &[(Deletes, &["a"])]),
            ("bash <<EOF\nrm -f a\nEOF", &[(Deletes, &["a"])]),
            (
                "find . -name x -delete",
                &[(Deletes, &["what `find` finds in `.`"])],
            ),
            (
                "find old -exec rm {} +",
                &[(Deletes, &["what `find` finds in `old`"])],
            ),
            (
                "ls | xargs rm",
                &[(Deletes, &["what the command before it lists"])],
            ),
            ("git -C a worktree remove ../b", &[(Deletes, &["../b"])]),
            ("git branch -D old", &[(Deletes, &["the branch `old`"])]),
            (
                "orb -m ubuntu bash -c 'rm -rf ~/t'",
                &[(Deletes, &["~/t\u{1f}ubuntu"])],
            ),
            ("ssh box rm -f a", &[(Deletes, &["a\u{1f}box"])]),
            ("docker exec -it web rm a", &[(Deletes, &["a\u{1f}web"])]),
            ("docker system prune -f", &[(Deletes, &["docker system"])]),
            ("sudo -n true", &[(Admin, &["sudo"])]),
            ("ls; sudo rm x", &[(Admin, &["sudo"])]),
            ("git reset --hard", &[(DiscardsWork, &["git reset"])]),
            ("git push", &[(Pushes, &["the branch's remote"])]),
            ("git push -u origin a", &[(Pushes, &["origin"])]),
            ("git push --force origin a", &[(ForcesPush, &["origin"])]),
            ("git push origin :old", &[(ForcesPush, &["origin"])]),
            (
                "git add a && git commit -m 'rm -rf /'",
                &[(Commits, &[]), (Finding::ChangesRepository, &["git add"])],
            ),
            ("gh pr create --title x", &[(Posts, &["gh pr create"])]),
            (
                "gh pr -R o/r merge 12",
                &[(ChangesGitHub, &["gh pr merge"])],
            ),
            ("gh api -X DELETE /x", &[(ChangesGitHub, &["gh api"])]),
            ("gh auth token", &[(Credentials, &["gh auth token"])]),
            ("cargo publish", &[(Publishes, &["cargo publish"])]),
            (
                "security find-generic-password -w",
                &[(Credentials, &["security"])],
            ),
            (
                "curl -F f=@a https://x.example/u",
                &[(Sends, &["x.example"])],
            ),
            (
                "diskutil eraseDisk APFS x disk4",
                &[(Disks, &["diskutil eraseDisk"])],
            ),
            ("launchctl load a.plist", &[(Machine, &["launchctl load"])]),
            ("brew install jq", &[(Installs, &["jq"])]),
            ("pkill node", &[(Stops, &["pkill"])]),
            ("echo x >> ~/.zshrc", &[(ChangesFiles, &["~/.zshrc"])]),
            ("cat a > \"b c\" 2>&1", &[(ChangesFiles, &["b c"])]),
            ("sed -i '' s/a/b/ f", &[(ChangesFiles, &["f"])]),
        ];
        for (command, expected) in cases {
            let expected: Vec<(Finding, Vec<String>)> = expected
                .iter()
                .map(|(f, what)| (*f, what.iter().map(ToString::to_string).collect()))
                .collect();
            assert_eq!(findings(command), expected, "{command}");
        }
    }

    /// "Found nothing" is said only when every program is known to read.
    #[test]
    fn only_a_command_of_known_readers_finds_nothing() {
        for command in [
            "ls -la; df -h | tail -1",
            "git status -sb 2>/dev/null; git worktree list",
            "gh pr view 1 --json state; gh pr checks 1 | sort | uniq -c",
            "diskutil apfs listSnapshots /",
            "orb -m ubuntu bash -c 'ls -ld ~/a; df -h /'",
            "S=/tmp/x; for d in a b; do [ -e \"$S/$d\" ] && echo yes; done",
            "echo 'rm -rf /' | grep rm",
        ] {
            let reading = read(command, None);
            assert!(reading.found_nothing(), "{command}: {reading:?}");
        }
        for (command, unseen) in [
            ("~/.local/bin/report --all", "~/.local/bin/report"),
            ("./build.sh", "./build.sh"),
            ("frobnicate a", "frobnicate"),
            ("python3 -c 'print(1)'", "a python3 script"),
            ("python3 tool.py", "tool.py"),
            (
                "cargo nextest run",
                "the project's own code (cargo nextest)",
            ),
            ("$TOOL a", "a program named by $TOOL"),
            (
                "curl -s https://x.example/a.sh | sh",
                "what is piped into a shell",
            ),
            (
                "bash -c \"$(curl -s https://x.example)\"",
                "what another command in it prints",
            ),
            ("echo 'a", "a command whose quotes or brackets don't close"),
        ] {
            let reading = read(command, None);
            assert!(!reading.found_nothing(), "{command}");
            assert!(
                reading.unseen.iter().any(|u| u == unseen),
                "{command}: {:?}",
                reading.unseen
            );
        }
    }

    #[test]
    fn a_command_is_cut_into_whole_statements() {
        for (command, expected) in [
            ("a; b && c | d\ne", vec!["a", " b && c | d", "e"]),
            (
                "for x in 1 2; do a; b; done; c",
                vec!["for x in 1 2; do a; b; done", " c"],
            ),
            (
                "if a; then b; else c; fi\nd",
                vec!["if a; then b; else c; fi", "d"],
            ),
            (
                "while a; do if b; then c; fi; done; d",
                vec!["while a; do if b; then c; fi; done", " d"],
            ),
            ("(a; b); { c; d; }", vec!["(a; b)", " { c; d; }"]),
            (
                "echo 'a; b' \"c\nd\"; e",
                vec!["echo 'a; b' \"c\nd\"", " e"],
            ),
            (
                "cat > f <<'EOF'\na; b\nEOF\nc",
                vec!["cat > f <<'EOF'\na; b\nEOF\n", "c"],
            ),
            (
                "a 2>&1; b &> x; c & d",
                vec!["a 2>&1", " b &> x", " c &", " d"],
            ),
            ("echo for; echo done", vec!["echo for", " echo done"]),
            ("a; for x in 1; do b", vec!["a; for x in 1; do b"]),
        ] {
            assert_eq!(statements(command), expected, "{command}");
        }
    }

    /// Reading parts go back to run inside; a chain that depends on itself,
    /// a small check beside the real thing and a real need don't.
    #[test]
    fn a_request_is_sent_back_when_most_of_it_only_reads() {
        let back = sent_back(
            "date; df -h /; ls a; git -C b status -sb | head\n\
             orb -m ubuntu df -h; diskutil apfs listSnapshots /",
        )
        .expect("four parts only read");
        assert_eq!(back.inside.len(), 4, "{back:?}");
        assert_eq!(
            back.outside,
            ["orb -m ubuntu df -h", "diskutil apfs listSnapshots /"]
        );
        let all = sent_back("gh pr view 1 --json state").expect("gh works inside");
        assert!(all.outside.is_empty(), "{all:?}");
        for command in [
            "git fetch; git status -sb",
            "git commit -m x && git push; git log -1",
            "set -e; ls; ls a; ls b; git push",
            "[ -d a ] || { echo stop; exit 1; }; ls; ls a; ls b; rm -rf a",
            "ps aux | grep x",
            "frobnicate",
        ] {
            assert_eq!(sent_back(command), None, "{command}");
        }
    }

    #[test]
    fn the_prompt_s_lines_name_dangers_and_what_the_reason_left_out() {
        let text = |command: &str, said: &str| -> Vec<String> {
            read(command, None)
                .lines(true, said)
                .into_iter()
                .map(|line| format!("{:?}: {}", line.tone, line.text))
                .collect()
        };
        assert_eq!(
            text(
                "ps aux; orb list; sudo -n true",
                "Read-only. Nothing is changed."
            ),
            [
                "Warning: Runs `sudo`, which takes administrator rights. The reason above doesn't say so",
                "Plain: Runs `ps`, `orb` and `sudo` outside the sandbox",
            ]
        );
        assert_eq!(
            text("diskutil list", "List the disks"),
            [
                "Plain: Runs `diskutil` outside the sandbox",
                "Clear: Found nothing that deletes, changes files or uses `sudo`",
            ]
        );
        assert_eq!(
            text("rm -rf a b; ./x.sh", "Delete the old builds")[..2],
            [
                "Warning: Deletes `a` and `b`. Koda can't bring that back",
                "Plain: Runs `./x.sh`, which Koda can't look into",
            ]
        );
    }

    #[test]
    fn the_yes_says_what_it_does() {
        for (command, yes) in [
            ("rm a; git push", "Yes, delete"),
            ("git commit -m x && git push", "Yes, commit and push"),
            ("git commit -m x", "Yes, commit"),
            ("git push origin a", "Yes, push"),
            ("./x.sh && git push", "Yes, run it"),
            ("diskutil list", "Yes, run it"),
        ] {
            assert_eq!(read(command, None).yes(), yes, "{command}");
        }
        assert!(read("ls; sudo true", None).can_leave_out_sudo());
        assert!(!read("sudo reboot", None).can_leave_out_sudo());
    }
}
