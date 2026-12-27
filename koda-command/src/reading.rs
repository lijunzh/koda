//! What a command does, for the person asked to approve it.
//!
//! An approval prompt has the model's own words for a command, and those can
//! leave something out. `read` looks at the command itself: which programs
//! it runs, what it deletes, whether it uses `sudo`, pushes or posts, and
//! what it runs that can't be looked into. `sent_back` finds the parts of a
//! command that only read, so that a request to leave the sandbox can be cut
//! down to what has to leave it.
//!
//! It reads text, as [`crate::bash_safety`] does and with the same lexer: a
//! help for the person, not a boundary. So it never says that a command is
//! safe. It says what it found, and a program or an option it doesn't know is
//! named as one (`Reading::unseen`) rather than passed over.

pub mod lasting;
mod options;
mod programs;
mod reader;

use crate::bash_safety::{self as safety, Lex, split_command_segments};
pub use programs::is_filter;
use reader::{IN_PLACE, Reader, push_new};

/// Before a name that is words already, with the names in it marked: "the
/// branch `x`". No name in a command can hold it ([`read`]).
const PHRASE: char = '\u{1e}';

fn phrase(words: impl AsRef<str>) -> String {
    format!("{PHRASE}{}", words.as_ref().replace(PHRASE, ""))
}

/// `name` as code in a sentence.
fn quoted(name: &str) -> String {
    format!("`{}`", name.replace('`', "'"))
}

/// `name` in a sentence: as code, or as the words it is.
fn marked(name: &str) -> String {
    match name.strip_prefix(PHRASE) {
        Some(words) => words.to_string(),
        None => quoted(name),
    }
}

/// How many names one line lists before it counts the rest.
const MAX_NAMED: usize = 4;

/// The same for what is deleted, where the one left out could be the one that
/// matters.
const MAX_DELETED: usize = 30;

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
    /// Works on another machine, over `ssh`.
    Elsewhere,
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
    /// What it moves away from where it was, as named in its findings.
    pub moved: Vec<String>,
    /// Whether something in it runs without `sudo`.
    beside_sudo: bool,
}

/// Read `command`. `home` is the user's home folder, shown as `~`.
pub fn read(command: &str, home: Option<&str>) -> Reading {
    let mut reader = Reader::new(home, false);
    reader.script(&without_marks(command), 0);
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
        moved: reader.moved,
        beside_sudo: reader.beside_sudo,
    }
}

/// `command` without the characters this module marks names with.
fn without_marks(command: &str) -> String {
    command.replace(|c| ('\u{1b}'..='\u{1f}').contains(&c), "?")
}

/// Where a command would run, as a prompt says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In Koda's sandbox.
    Inside,
    /// Out of it, as the command asks.
    Outside,
    /// Koda has none here.
    NoSandbox,
}

impl Reading {
    /// Whether the command was found to do `finding`.
    pub fn has(&self, finding: Finding) -> bool {
        self.findings.iter().any(|(found, _)| *found == finding)
    }

    /// The files and folders it was found to do `finding` to, or to do it in,
    /// without the machine they are on.
    pub fn hits(&self, finding: Finding) -> Vec<Hit<'_>> {
        self.findings
            .iter()
            .filter(|(found, _)| *found == finding)
            .flat_map(|(_, what)| what)
            .flat_map(|name| {
                let name = name.split(IN_PLACE).next().unwrap_or(name);
                match name.strip_prefix(PHRASE) {
                    // Every other part stands in backticks.
                    Some(words) => {
                        let found = words.starts_with("what `find` finds");
                        let names = words.split('`').skip(1).step_by(2);
                        // The first is `find` itself.
                        names
                            .skip(usize::from(found))
                            .map(|name| Hit { name, found })
                            .collect()
                    }
                    None => vec![Hit { name, found: false }],
                }
            })
            .collect::<Vec<Hit<'_>>>()
    }

    /// Whether it deletes what a command before it lists: `find … | xargs rm`.
    pub fn deletes_what_it_is_handed(&self) -> bool {
        self.findings.iter().any(|(found, what)| {
            *found == Finding::Deletes
                && what
                    .iter()
                    .any(|name| name.contains(reader::LISTED) || name.contains("what `fd` finds"))
        })
    }

    /// Whether every program in it is known and none was found to change
    /// anything.
    pub fn found_nothing(&self) -> bool {
        self.findings.is_empty() && self.unseen.is_empty()
    }
}

/// A file or folder that [`Reading::hits`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit<'a> {
    pub name: &'a str,
    /// It is hit by what `find` finds in it, which may not be everything.
    pub found: bool,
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
    /// The lines an approval prompt shows, dangers first. `place` is
    /// where the command would run, `said` the model's own words
    /// for it: a delete or `sudo` they don't mention is pointed out.
    pub fn lines(&self, place: Place, said: &str) -> Vec<Line> {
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
        let place = match place {
            Place::Outside => "outside the sandbox",
            Place::Inside => "inside the sandbox",
            Place::NoSandbox => "without a sandbox",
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
        self.has(Finding::Admin) && self.beside_sudo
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
        let names = if self == Self::Deletes {
            listed_up_to(what, MAX_DELETED)
        } else {
            listed(what)
        };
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
            Self::Elsewhere => of("Works on another computer:", "over SSH"),
            Self::Stops => format!("Stops running programs{by}"),
            Self::Commits => "Commits".into(),
            Self::ChangesRepository => format!("Changes the repository{by}"),
            Self::ChangesFiles => of("Changes", "files"),
        }
    }
}

/// `names` as code in a sentence: `` `a`, `b` and `c` ``, the rest counted.
fn listed(names: &[String]) -> String {
    listed_up_to(names, MAX_NAMED)
}

fn listed_up_to(names: &[String], most: usize) -> String {
    let code = |name: &String| {
        let (name, place) = match name.split_once(IN_PLACE) {
            Some((name, place)) => (name, Some(place)),
            None => (name.as_str(), None),
        };
        match place {
            Some(place) => format!("{} in {}", marked(name), marked(place)),
            None => marked(name),
        }
    };
    // "and 1 more" is no shorter than the name.
    let most = if names.len() == most + 1 {
        most + 1
    } else {
        most
    };
    let shown: Vec<String> = names.iter().take(most).map(code).collect();
    match (shown.as_slice(), names.len().saturating_sub(most)) {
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
    /// What a part can depend on: each `cd` and variable among them.
    pub before: Vec<String>,
}

/// How many parts that only read a request may carry along: a `git status`
/// after a `git fetch` isn't worth a round trip.
const MAX_CARRIED: usize = 2;

/// What to do inside the sandbox instead, for a command that asks to leave
/// it with parts that needn't: when nothing in it needs to, or when more than
/// `MAX_CARRIED` of its parts only read. `None` when it can be asked about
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
        before: Vec::new(),
    };
    for part in parts {
        let part = part.trim();
        let mut reader = Reader::new(None, true);
        reader.script(&without_marks(part), 0);
        if reader.needs_outside || !reader.findings.is_empty() || !reader.unseen.is_empty() {
            out.outside.push(part.to_string());
        } else if !reader.readers.is_empty() {
            out.inside.push(part.to_string());
        } else if sets_the_scene(part) {
            push_new(&mut out.before, part.to_string());
        }
    }
    let needless = !out.inside.is_empty() && out.outside.is_empty();
    (needless || out.inside.len() > MAX_CARRIED).then_some(out)
}

/// Whether `part` only changes the folder or sets variables.
fn sets_the_scene(part: &str) -> bool {
    split_command_segments(part).iter().all(|segment| {
        let segment = segment.trim_start();
        let first = segment.split_whitespace().next().unwrap_or_default();
        ["cd", "export", "pushd"].contains(&first) || safety::is_assignment(first)
    })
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
mod tests;
