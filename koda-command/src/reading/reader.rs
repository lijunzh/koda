//! Goes through a command and the commands inside it.

use std::collections::{HashMap, HashSet};

use super::options::parse;
use super::programs::{Act, Done, FINDS, INSIDE, Kind, act_of, find_starts, git_runs, git_setting};
use super::{Finding, PHRASE, listed, phrase, quoted};
use crate::bash_safety::{
    self as safety, Lex, basename, env_split_string, find_exec_commands, is_assignment, normalised,
    script_command, shell_script, split_command_segments, split_substitutions, unwrap_wrappers,
    watch_script,
};

/// How deep a command inside a command is followed (`sh -c "ssh h 'sh -c …'"`).
const MAX_DEPTH: usize = 6;

/// The longest name a variable is worked out for, in bytes.
const MAX_NAME: usize = 4_096;

/// Between a name and the machine it is on, in a finding's list.
pub(super) const IN_PLACE: char = '\u{1f}';

/// Stands in a command for what another one hands to it: `find`'s `{}`, the
/// words `xargs` adds. [`Reader::handed`] says what that is.
const HANDED: char = '\u{1d}';

/// What stands between two commands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Between {
    /// `;`, a line break, or the start or end.
    #[default]
    Break,
    And,
    Or,
    Pipe,
    /// `&`.
    Background,
}

/// The folder commands run in, as far as the text tells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Folder {
    /// Where the whole command starts.
    #[default]
    Start,
    /// It changed to this one, named from there.
    At(String),
    /// It changed to one the text doesn't tell.
    Unknown,
}

/// A shell variable whose value is plain in the text; a `for`'s has several.
#[derive(Debug, Clone)]
struct Variable {
    values: Vec<String>,
    /// How deep in loops and conditions it was set: it isn't after them.
    level: usize,
    /// Set after a `&&`, so it holds only as long as that chain goes on.
    chained: bool,
}

/// A loop, condition or group that is open.
#[derive(Debug, Clone)]
struct Level {
    /// `( … )`: a shell of its own.
    subshell: bool,
    /// The folder when it began.
    folder: Folder,
}

/// What a shell knows at one point of its script.
#[derive(Debug, Clone, Default)]
struct Scope {
    variables: HashMap<String, Variable>,
    folder: Folder,
    /// The folder was changed after a `&&`.
    folder_chained: bool,
    levels: Vec<Level>,
}

/// What `xargs` hands on, in a finding's words.
pub(super) const LISTED: &str = "what the command before it lists";

#[derive(Debug, Default)]
pub(super) struct Reader {
    home: Option<String>,
    /// For [`super::sent_back`]: writing in the temporary folder doesn't
    /// count.
    sandboxed: bool,
    pub programs: Vec<String>,
    pub readers: Vec<String>,
    pub findings: Vec<(Finding, Vec<String>)>,
    pub unseen: Vec<String>,
    /// What `mv` takes from where it was.
    pub moved: Vec<String>,
    /// Whether a program in it reads what the sandbox hides.
    pub needs_outside: bool,
    /// Whether something runs without `sudo`.
    pub beside_sudo: bool,
    scope: Scope,
    /// Every name given a value so far, and those given one more than once:
    /// which of them counts can't be told.
    assigned: HashSet<String>,
    unsure: HashSet<String>,
    /// What stands before and after the command being read.
    around: (Between, Between),
    /// What [`HANDED`] stands for.
    handed: Option<String>,
    /// Where the commands run, when it isn't this machine: `ubuntu`.
    place: Option<String>,
    under_sudo: bool,
}

pub(super) fn push_new(list: &mut Vec<String>, item: String) {
    if !item.is_empty() && !list.contains(&item) {
        list.push(item);
    }
}

impl Reader {
    pub fn new(home: Option<&str>, sandboxed: bool) -> Self {
        Self {
            home: home.map(|h| h.trim_end_matches('/').to_string()),
            sandboxed,
            ..Self::default()
        }
    }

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

    fn cannot_see(&mut self, what: String) {
        // Something without a name is still something.
        let what = if what.trim().is_empty() {
            phrase("a part Koda can't read")
        } else {
            what
        };
        push_new(&mut self.unseen, what);
    }

    /// `path` as a person writes it: the home folder is `~`.
    fn shown(&self, path: &str) -> String {
        if let Some(handed) = self.handed.as_ref().filter(|_| path.contains(HANDED)) {
            return handed.clone();
        }
        let path = path.replace(safety::SUBSTITUTION, "$(\u{2026})");
        if self.unsure.contains("HOME") || self.assigned.contains("HOME") {
            return path;
        }
        let homes = [self.home.as_deref(), Some("$HOME"), Some("${HOME}")];
        for home in homes.into_iter().flatten().filter(|h| !h.is_empty()) {
            if let Some(rest) = path.strip_prefix(home)
                && (rest.is_empty() || rest.starts_with('/'))
            {
                return format!("~{rest}");
            }
        }
        path
    }

    /// `word` with the variables whose value is in the text put in.
    fn expanded(&self, word: &str) -> Vec<String> {
        let mut words = vec![word.to_string()];
        // A value can hold a variable itself: `W=$HOME/x`.
        for _ in 0..4 {
            let next: Vec<String> = words
                .iter()
                .flat_map(|word| self.expanded_once(word))
                .take(64)
                .collect();
            // Each doubling the last: nobody reads that name.
            if next == words || next.iter().any(|word| word.len() > MAX_NAME) {
                break;
            }
            words = next;
        }
        words
    }

    fn expanded_once(&self, word: &str) -> Vec<String> {
        let mut from = 0;
        while let Some(at) = word.get(from..).and_then(|rest| rest.find('$')) {
            let at = from + at;
            let rest = word.get(at + 1..).unwrap_or_default();
            let inner = rest.strip_prefix('{').unwrap_or(rest);
            let name: String = inner
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            // `$d`, or `${d}`; not `${d%/}`.
            let braced = rest.len() != inner.len();
            let closed = !braced || inner.get(name.len()..).is_some_and(|r| r.starts_with('}'));
            if closed && let Some(variable) = self.scope.variables.get(&name) {
                let end = at + 1 + name.len() + if braced { 2 } else { 0 };
                let before = word.get(..at).unwrap_or_default();
                let after = word.get(end..).unwrap_or_default();
                return variable
                    .values
                    .iter()
                    .map(|value| format!("{before}{value}{after}"))
                    .collect();
            }
            from = at + 1;
        }
        vec![word.to_string()]
    }

    /// Names as shown to a person, a file's with the folder it is in.
    fn names(&self, names: &[String], files: bool) -> Vec<String> {
        names
            .iter()
            .flat_map(|name| self.expanded(name))
            .map(|name| {
                let (name, mark) = match name.strip_suffix([FINDS, INSIDE]) {
                    Some(plain) => (plain.to_string(), name.chars().next_back()),
                    None => (name, None),
                };
                let mut name = self.shown(&name);
                if files {
                    name = self.in_folder(name);
                }
                match mark {
                    Some(FINDS) => phrase(format!("what `find` finds in {}", listed(&[name]))),
                    Some(_) => phrase(format!("files in {}", listed(&[name]))),
                    None => name,
                }
            })
            .collect()
    }

    /// A file's name with the folder a `cd` before it went to.
    fn in_folder(&self, name: String) -> String {
        if name.starts_with(['/', '~', '$', PHRASE]) {
            return name;
        }
        match &self.scope.folder {
            Folder::Start => name,
            Folder::At(folder) => join(folder, &name),
            Folder::Unknown => phrase(format!("{} in a folder it changes to", quoted(&name))),
        }
    }

    /// Read a whole script: its heredocs, substitutions and commands.
    pub fn script(&mut self, command: &str, depth: usize) {
        if depth > MAX_DEPTH {
            self.cannot_see(phrase("a command nested too deep"));
            return;
        }
        let command = safety::without_continuations(command);
        let (rest, bodies) = safety::without_heredocs(&command);
        let rest = without_comments(&rest);
        // Before `$((…))` is taken out of it.
        self.note_arithmetic(&rest);
        let split = split_substitutions(&rest);
        if let Some((outer, _)) = &split {
            self.note_assignments(outer);
        }
        for body in bodies {
            if body.to_shell {
                self.shell(&body.text, depth + 1);
            } else if !body.quoted {
                match safety::heredoc_substitutions(&body.text) {
                    Some(inner) => inner.iter().for_each(|c| self.subshell(c, depth + 1)),
                    None => self.cannot_see(phrase("text with an open `$(`")),
                }
            }
        }
        let Some((outer, inner)) = split else {
            self.cannot_see(phrase("a command whose quotes or brackets don't close"));
            return;
        };
        for command in &inner {
            // Where a `case a in a)` ends depends on the shell.
            let mut words = command.split(|c: char| c.is_whitespace() || ";&|(".contains(c));
            if words.any(|word| word == "case") && !command.contains("esac") {
                self.cannot_see(phrase("a `case` inside brackets"));
            }
            self.subshell(command, depth + 1);
        }
        if !inner.is_empty() && safety::runs_substitution(&outer) {
            self.cannot_see(phrase("what another command in it prints"));
        }
        // Some shells take `a &> f b` as `a > f b`, and some as `a &` and then
        // `> f b`: both are read.
        if let Some(apart) = with_amp_apart(&outer) {
            self.subshell(&apart, depth + 1);
        }
        let outer = without_clobbers(&outer);
        let levels = self.scope.levels.len();
        for segment in split_command_segments(&outer) {
            // Where it stands: a segment is a part of `outer`.
            let start = segment.as_ptr() as usize - outer.as_ptr() as usize;
            let before = outer.get(..start).unwrap_or_default();
            let after = outer.get(start + segment.len()..).unwrap_or_default();
            let (before, after) = (before.trim_end_matches([' ', '\t']), after.trim_start());
            let around = (
                match before {
                    b if b.ends_with("&&") => Between::And,
                    b if b.ends_with("||") => Between::Or,
                    b if b.ends_with('|') => Between::Pipe,
                    _ => Between::Break,
                },
                match after {
                    a if a.starts_with("&&") => Between::And,
                    a if a.starts_with("||") => Between::Or,
                    a if a.starts_with('|') => Between::Pipe,
                    a if a.starts_with('&') => Between::Background,
                    _ => Between::Break,
                },
            );
            let outer_around = std::mem::replace(&mut self.around, around);
            self.segment(segment, depth);
            self.around = outer_around;
        }
        self.scope.levels.truncate(levels);
    }

    /// Read a script that a shell of its own runs, with a copy of what this
    /// one knows: `$(…)`.
    fn subshell(&mut self, command: &str, depth: usize) {
        let scope = self.scope.clone();
        self.script(command, depth);
        self.scope = scope;
    }

    /// Read a script that another shell runs: it doesn't have this one's
    /// variables, unless they are exported.
    fn shell(&mut self, command: &str, depth: usize) {
        let new = Scope {
            folder: self.scope.folder.clone(),
            ..Scope::default()
        };
        let scope = std::mem::replace(&mut self.scope, new);
        self.script(command, depth);
        self.scope = scope;
    }

    /// Note the names `script` gives a value, to tell which have more than
    /// one.
    fn note_assignments(&mut self, script: &str) {
        for segment in split_command_segments(script) {
            let words = shlex::split(segment)
                .unwrap_or_else(|| segment.split_whitespace().map(String::from).collect());
            let mut reads = false;
            for word in &words {
                let word = word.trim_start_matches(['(', '{']);
                if let Some((name, _)) = word.split_once('=') {
                    let adds = name.ends_with('+');
                    let name = name.trim_end_matches('+');
                    if is_name(name) && (!self.assigned.insert(name.into()) || adds) {
                        self.unsure.insert(name.into());
                    }
                } else if reads && is_name(word) {
                    self.unsure.insert(word.into());
                }
                reads |= [
                    "read",
                    "mapfile",
                    "readarray",
                    "getopts",
                    "unset",
                    "let",
                    "printf",
                ]
                .contains(&word);
                // `${D:=x}` sets it too.
                for part in word.split("${").skip(1) {
                    let name: String = part
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let rest = part.strip_prefix(name.as_str()).unwrap_or_default();
                    if rest.starts_with(":=") || rest.starts_with('=') {
                        self.unsure.insert(name);
                    }
                }
            }
            if let Some(at) = words.iter().position(|w| w == "for" || w == "select")
                && let Some(name) = words.get(at + 1)
                && !self.assigned.insert(name.clone())
            {
                self.unsure.insert(name.clone());
            }
        }
    }

    /// `((D = 7))` and `$((D++))` set `D`: no name in one is sure.
    fn note_arithmetic(&mut self, script: &str) {
        for part in script.split("((").skip(1) {
            let part = part.split("))").next().unwrap_or(part);
            for name in part.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                if is_name(name) {
                    self.unsure.insert(name.to_string());
                }
            }
        }
    }

    /// Read one simple command, up to a `|`, `;`, `&&` or line break.
    fn segment(&mut self, segment: &str, depth: usize) {
        if self.around.0 != Between::And {
            self.scope.variables.retain(|_, v| !v.chained);
            if std::mem::take(&mut self.scope.folder_chained) {
                self.scope.folder = Folder::Unknown;
            }
        }
        let closes = self.open_levels(segment);
        let (segment, written, read) = without_redirects(segment);
        for target in written {
            for target in self.names(std::slice::from_ref(&target), true) {
                let scratch = ["/tmp/", "/private/tmp/", "$TMPDIR", "${TMPDIR"]
                    .iter()
                    .any(|start| target.starts_with(start));
                if !(self.sandboxed && scratch) {
                    self.find(Finding::ChangesFiles, vec![target]);
                }
            }
        }
        if let Some(tokens) = safety::segment_tokens(&segment) {
            if !self.remember_variables(&segment) {
                self.environment(&segment);
            }
            self.command(&tokens, depth, read);
        } else {
            self.cannot_see(phrase("a part Koda can't read"));
        }
        for _ in 0..closes {
            self.close_level(Some(true));
        }
    }

    /// Open and close the loops, conditions and groups `segment` starts or
    /// ends, but for the `)`s, which come after its command: how many.
    fn open_levels(&mut self, segment: &str) -> usize {
        let code: String = safety::lex(segment)
            .into_iter()
            .map(|(_, c, kind)| if kind == Lex::Code { c } else { 'x' })
            .collect();
        let mut closes = 0;
        for word in code.split_whitespace() {
            match word {
                "for" | "while" | "until" | "select" | "if" | "case" | "{" => {
                    self.open_level(false)
                }
                "done" | "fi" | "esac" | "}" => self.close_level(Some(false)),
                "else" | "elif" => {
                    self.close_level(Some(false));
                    self.open_level(false);
                }
                "do" | "then" | "!" | "time" => {}
                word => {
                    let opened = word.chars().take_while(|c| *c == '(').count();
                    for _ in 0..opened {
                        self.open_level(true);
                    }
                    // What comes after is the command's own words.
                    if opened < word.len() {
                        break;
                    }
                }
            }
        }
        // `f() {` opens the body; its `()` is no group.
        if code.trim_end().ends_with('{') && !code.trim().starts_with('{') {
            self.open_level(false);
        }
        for (c, next) in code.chars().zip(code.chars().skip(1).chain([' '])) {
            if c == ')' && next != '{' {
                closes += 1;
            }
        }
        closes
    }

    fn open_level(&mut self, subshell: bool) {
        self.scope.levels.push(Level {
            subshell,
            folder: self.scope.folder.clone(),
        });
    }

    /// Leave the last level: what was set in it can't be relied on after it.
    /// `subshell` says which kind closes, and another stays open.
    fn close_level(&mut self, subshell: Option<bool>) {
        let scope = &mut self.scope;
        if scope.levels.last().map(|level| level.subshell) != subshell {
            return;
        }
        let Some(level) = scope.levels.pop() else {
            return;
        };
        let depth = scope.levels.len();
        scope.variables.retain(|_, v| v.level <= depth);
        if level.subshell {
            scope.folder = level.folder;
        } else if scope.folder != level.folder {
            scope.folder = Folder::Unknown;
        }
    }

    /// Keep `NAME=value` and `for name in a b c`; whether it is only that.
    fn remember_variables(&mut self, segment: &str) -> bool {
        let words = shlex::split(segment.trim()).unwrap_or_default();
        if let [first, name, word, values @ ..] = &words[..]
            && first == "for"
            && word == "in"
        {
            let values = values.iter().flat_map(|v| self.expanded(v)).collect();
            self.set(name, values);
            return true;
        }
        let declares = ["export", "local", "declare", "readonly", "typeset"];
        let named = match words.split_first() {
            Some((first, rest)) if declares.contains(&first.as_str()) => {
                let options = rest.iter().take_while(|word| word.starts_with('-')).count();
                &rest[options..]
            }
            _ => &words[..],
        };
        if named.is_empty() || !named.iter().all(|word| is_assignment(word)) {
            return false;
        }
        for (name, value) in named.iter().filter_map(|word| word.split_once('=')) {
            if steers_programs(name) {
                self.cannot_see(format!("{name}=\u{2026}"));
            }
            let values = if value.contains(safety::SUBSTITUTION) {
                Vec::new()
            } else {
                self.expanded(value)
            };
            self.set(name, values);
        }
        true
    }

    /// Give `name` its values, when what it holds from here on is sure.
    fn set(&mut self, name: &str, values: Vec<String>) {
        let sure = !values.is_empty()
            && !self.unsure.contains(name)
            && values.iter().all(|value| value.len() <= MAX_NAME)
            && matches!(self.around.0, Between::Break | Between::And)
            && matches!(self.around.1, Between::Break | Between::And);
        if !sure {
            self.scope.variables.remove(name);
            return;
        }
        let variable = Variable {
            values,
            level: self.scope.levels.len(),
            chained: self.around.0 == Between::And,
        };
        self.scope.variables.insert(name.to_string(), variable);
    }

    /// Name what a command is given in its environment, `NAME=value cmd`,
    /// unless it is known to change nothing about what it does.
    fn environment(&mut self, segment: &str) {
        let words = shlex::split(segment.trim()).unwrap_or_default();
        let keywords = [
            "then", "do", "else", "if", "elif", "while", "until", "!", "{", "(", "time",
        ];
        let mut wraps = false;
        for word in words
            .iter()
            .map(|word| word.trim_start_matches(['(', '{']))
            .skip_while(|word| word.is_empty() || keywords.contains(word))
        {
            if is_assignment(word) {
                let name = word.split('=').next().unwrap_or(word);
                if !HARMLESS_VARIABLES.contains(&name) && !name.starts_with("LC_") {
                    self.cannot_see(format!("{name}=\u{2026}"));
                }
            } else if basename(word) == "env" {
                wraps = true;
            } else if !(wraps && word.starts_with('-')) {
                break;
            }
        }
    }

    /// Read one command given as its words. `fed` is whether a file is handed
    /// to it (`< file`).
    fn command(&mut self, tokens: &[String], depth: usize, fed: bool) {
        if depth > MAX_DEPTH {
            self.cannot_see(phrase("a command nested too deep"));
            return;
        }
        if matches!(
            tokens.first().map(String::as_str),
            Some("for" | "select" | "case")
        ) {
            return;
        }
        let inner = unwrap_wrappers(tokens);
        let Some(first) = inner.first() else {
            // By themselves `env` prints the variables, `arch` the processor.
            if let Some(name) = tokens.first().map(|t| basename(t))
                && ["env", "arch"].contains(&name)
            {
                push_new(&mut self.readers, name.into());
            }
            return;
        };
        let wrappers = &tokens[..tokens.len() - inner.len()];
        let moves =
            |w: &String| w.starts_with("--chdir") || w.starts_with("-C") && !w.starts_with("--");
        if wrappers.first().is_some_and(|w| basename(w) == "env") && wrappers.iter().any(moves) {
            let folder = std::mem::replace(&mut self.scope.folder, Folder::Unknown);
            self.command(inner, depth + 1, fed);
            self.scope.folder = folder;
            return;
        }
        if let Some(at) = wrappers.iter().position(|t| basename(t) == "xargs") {
            let words = with_handed(&wrappers[at + 1..], inner);
            let handed = phrase(LISTED);
            let before = self.handed.replace(handed);
            self.command(&words, depth + 1, fed);
            self.handed = before;
            return;
        }
        if first.starts_with('$') {
            let known = match self.expanded(first).as_slice() {
                [known] if !known.contains('$') => shlex::split(known),
                _ => None,
            };
            if let Some(words) = known.filter(|words| !words.is_empty()) {
                let words: Vec<String> = words.iter().chain(&inner[1..]).cloned().collect();
                self.command(&words, depth + 1, fed);
                return;
            }
            // `$SUDO rm x` with an unknown one: it may run what comes after.
            if let Some(next) = inner.get(1).filter(|next| !next.starts_with(['-', '$'])) {
                let act = act_of(next, &normalised(&inner[1..]));
                if !act.done.is_empty() {
                    self.command(&inner[1..], depth + 1, fed);
                }
            }
        }
        let name = basename(first);
        if self.changes_folder(name, inner) {
            return;
        }
        if let Some(under) = with_other_rights(name, inner) {
            push_new(&mut self.programs, name.to_string());
            self.find(Finding::Admin, vec![name.to_string()]);
            let before = std::mem::replace(&mut self.under_sudo, true);
            let folder = self.scope.folder.clone();
            if inner.iter().any(|w| {
                ["--chdir", "--chroot"].iter().any(|o| w.starts_with(o))
                    || w.starts_with("-D")
                    || w.starts_with("-R")
            }) {
                self.scope.folder = Folder::Unknown;
            }
            match under {
                Inner::Words(words) => self.command(&words, depth + 1, fed),
                Inner::Script(script) => self.shell(&script, depth + 1),
            }
            self.under_sudo = before;
            self.scope.folder = folder;
            return;
        }
        let script = match name {
            "eval" => Some(inner[1..].join(" ")),
            "trap" => inner.get(1).cloned(),
            "env" => env_split_string(inner),
            "watch" => watch_script(inner),
            "script" => script_command(inner),
            "alias" => Some(
                inner[1..]
                    .iter()
                    .filter_map(|word| word.split_once('='))
                    .map(|(_, command)| command)
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => shell_script(inner).map(str::to_string),
        };
        if let Some(script) = script {
            match name {
                // In this shell, with its variables; it can set them too.
                "eval" | "trap" | "alias" => self.script(&script, depth + 1),
                _ => self.shell(&script, depth + 1),
            }
            return;
        }
        if name == "source" || name == "." {
            // It can set any variable, and change the folder.
            self.scope.variables.clear();
            self.scope.folder = Folder::Unknown;
        }
        self.found_commands(name, inner, depth, fed);
        if let Some((place, command)) = elsewhere(inner) {
            self.works_elsewhere(name, inner, place, command, depth, fed);
            return;
        }
        if name == "git" {
            for script in git_runs(&normalised(inner)[1..]) {
                self.shell(&script, depth + 1);
            }
        }
        self.record(inner);
    }

    /// Read the commands `find -exec` and `fd -x` run on what they find.
    fn found_commands(&mut self, name: &str, argv: &[String], depth: usize, fed: bool) {
        let commands = find_exec_commands(argv);
        if commands.is_empty() {
            return;
        }
        let handed = if name == "find" {
            let from: Vec<String> = find_starts(&argv[1..]);
            let from = self.names(&from, true);
            phrase(format!("what `find` finds in {}", listed(&from)))
        } else {
            phrase(format!("what `{name}` finds"))
        };
        let commands: Vec<Vec<String>> = commands
            .into_iter()
            .map(|words| {
                let mut words: Vec<String> = words
                    .iter()
                    .map(|word| word.replace("{}", &HANDED.to_string()))
                    .collect();
                // `fd -x rm` puts it at the end.
                if name != "find" && !words.iter().any(|word| word.contains(HANDED)) {
                    words.push(HANDED.to_string());
                }
                words
            })
            .collect();
        let before = self.handed.replace(handed);
        for command in commands {
            self.command(&command, depth + 1, fed);
        }
        self.handed = before;
    }

    /// Read a command that another machine or container runs.
    fn works_elsewhere(
        &mut self,
        name: &str,
        argv: &[String],
        place: String,
        command: Inner,
        depth: usize,
        fed: bool,
    ) {
        push_new(&mut self.programs, name.to_string());
        self.needs_outside = true;
        self.beside_sudo |= !self.under_sudo;
        let place = self.names(&[place], false).pop().unwrap_or_default();
        if name == "ssh" {
            // What is piped or fed into it leaves this machine.
            let sends = fed || self.around.0 == Between::Pipe;
            let finding = if sends {
                Finding::Sends
            } else {
                Finding::Elsewhere
            };
            self.find(finding, vec![place.clone()]);
            if ssh_goes_its_own_way(argv) {
                self.cannot_see(phrase("settings of its own for `ssh`"));
            }
        }
        let place_before = self.place.replace(place);
        let scope = std::mem::take(&mut self.scope);
        match command {
            Inner::Words(words) if !words.is_empty() => self.command(&words, depth + 1, false),
            Inner::Script(script) if !script.trim().is_empty() => self.script(&script, depth + 1),
            _ => self.cannot_see(phrase("a shell on another machine")),
        }
        self.scope = scope;
        self.place = place_before;
    }

    /// Follow a `cd`; whether it was one.
    fn changes_folder(&mut self, name: &str, argv: &[String]) -> bool {
        if !["cd", "chdir", "pushd", "popd"].contains(&name) {
            return false;
        }
        // In a pipe or the background it changes nothing for the rest.
        if self.around.0 == Between::Pipe
            || matches!(self.around.1, Between::Pipe | Between::Background)
        {
            return true;
        }
        let words: Vec<&String> = argv[1..]
            .iter()
            .filter(|w| !["-P", "-L", "--", "-e"].contains(&w.as_str()))
            .collect();
        let to = match words.as_slice() {
            [] if name == "cd" => Some("~".to_string()),
            [word] if name != "popd" => match self.expanded(word).as_slice() {
                [one] => Some(self.shown(one)),
                _ => None,
            },
            _ => None,
        };
        let plain = |to: &String| {
            !to.is_empty() && !to.starts_with(['-', PHRASE]) && !to.contains(['$', '*', '?', '['])
        };
        self.scope.folder = match (to.filter(plain), &self.scope.folder, self.around.0) {
            (None, _, _) | (_, _, Between::Or) => Folder::Unknown,
            (Some(to), _, _) if to.starts_with(['/', '~']) => Folder::At(to),
            (Some(to), Folder::Start, _) => Folder::At(to),
            (Some(to), Folder::At(at), _) => Folder::At(join(at, &to)),
            (_, Folder::Unknown, _) => Folder::Unknown,
        };
        self.scope.folder_chained = self.around.0 == Between::And;
        true
    }

    /// Look at one program and its arguments, and keep what it does.
    fn record(&mut self, argv: &[String]) {
        // `NAME=$(…)` alone; what it holds is read by itself.
        if is_assignment(&argv[0]) {
            return;
        }
        if argv[0].starts_with('$') {
            self.beside_sudo |= !self.under_sudo;
            let what = format!("a program named by {}", quoted(&argv[0]));
            return self.cannot_see(phrase(what));
        }
        if argv[0].contains(HANDED) || argv[0].contains(safety::SUBSTITUTION) {
            self.beside_sudo |= !self.under_sudo;
            return self.cannot_see(phrase("what another command in it prints"));
        }
        let words = normalised(argv);
        let name = display_name(&words);
        let Act { kind, done, unseen } = act_of(&argv[0], &words);
        self.beside_sudo |= kind != Kind::Neutral && !self.under_sudo;
        match kind {
            Kind::Neutral => {}
            Kind::Reads => push_new(&mut self.readers, name),
            Kind::ReadsOutside => {
                self.needs_outside = true;
                push_new(&mut self.programs, name);
            }
            Kind::Does => push_new(&mut self.programs, name),
        }
        if words[0] == "mv" {
            let named = parse(&words[1..], "tS", "", &["target-directory=", "suffix="]);
            let all = &named.operands[..];
            let from = if named.has(&["-t", "--target-directory"]) {
                all
            } else {
                all.split_last().map_or(&[][..], |(_, from)| from)
            };
            for name in self.names(from, true) {
                push_new(&mut self.moved, name);
            }
        }
        let folder = self.scope.folder.clone();
        if words[0] == "git" {
            if let Some(setting) = git_setting(argv) {
                self.cannot_see(setting);
            }
            // `git -C a rm b` works in `a`.
            let mut words = argv[1..].iter();
            while let Some(word) = words.next().filter(|word| word.starts_with('-')) {
                if word == "-c" {
                    words.next();
                } else if word == "-C"
                    && let Some(to) = words.next()
                {
                    let to = self.names(std::slice::from_ref(to), true).pop();
                    self.scope.folder = match to {
                        Some(to) if !to.starts_with([PHRASE, '$']) => Folder::At(to),
                        _ => Folder::Unknown,
                    };
                }
            }
        }
        for Done {
            finding,
            what,
            files,
        } in done
        {
            let what = self.names(&what, files);
            self.find(finding, what);
        }
        self.scope.folder = folder;
        for what in unseen {
            let what = self.expanded(&what).into_iter().next().unwrap_or(what);
            let what = self.shown(&what);
            self.cannot_see(what);
        }
    }
}

/// `name` in `folder`.
fn join(folder: &str, name: &str) -> String {
    let name = name.strip_prefix("./").unwrap_or(name);
    if name == "." || name.is_empty() {
        return folder.to_string();
    }
    format!("{}/{name}", folder.trim_end_matches('/'))
}

fn is_name(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with(|c: char| c.is_ascii_digit())
        && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Variables that change how a program prints or builds, not what it runs.
const HARMLESS_VARIABLES: &[&str] = &[
    "CARGO_INCREMENTAL",
    "CARGO_TARGET_DIR",
    "CARGO_TERM_COLOR",
    "CI",
    "CLICOLOR",
    "COLUMNS",
    "DEBIAN_FRONTEND",
    "FORCE_COLOR",
    "GH_PROMPT_DISABLED",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_DATE",
    "GIT_OPTIONAL_LOCKS",
    "GIT_TERMINAL_PROMPT",
    "HOMEBREW_NO_AUTO_UPDATE",
    "LANG",
    "LINES",
    "NO_COLOR",
    "NODE_ENV",
    "PYTHONUNBUFFERED",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "TERM",
    "TZ",
];

/// Whether programs that run later go by a variable of this name: which
/// program is found, what it loads, or what it runs itself.
fn steers_programs(name: &str) -> bool {
    let name = name.to_uppercase();
    if HARMLESS_VARIABLES.contains(&name.as_str()) {
        return false;
    }
    ["PATH", "IFS", "ENV", "SHELL", "HOME", "BROWSER", "CDPATH"].contains(&name.as_str())
        || [
            "BASH_", "DYLD_", "GIT_", "LD_", "LESS", "NODE_", "NPM_", "PERL", "PYTHON", "RUBY",
            "RUSTC", "SSH_", "XDG_",
        ]
        .iter()
        .any(|start| name.starts_with(start))
        || [
            "COMMAND", "EDITOR", "LINKER", "PAGER", "PRELOAD", "PROXY", "RUNNER", "WRAPPER",
        ]
        .iter()
        .any(|part| name.contains(part))
}

/// A command that another program runs.
enum Inner {
    Words(Vec<String>),
    /// Handed to a shell as one text, as `ssh` does.
    Script(String),
}

/// `inner`, a command `xargs` runs, with [`HANDED`] where the words go that
/// it reads: in the place of `-I`'s text, else at the end.
fn with_handed(options: &[String], inner: &[String]) -> Vec<String> {
    let mut place = None;
    let mut words = options.iter();
    while let Some(word) = words.next() {
        for option in ["-I", "-J"] {
            match word.strip_prefix(option) {
                Some("") => place = words.next().cloned(),
                Some(text) => place = Some(text.to_string()),
                None => {}
            }
        }
        if word == "-i" {
            place = Some("{}".into());
        }
    }
    let handed = HANDED.to_string();
    match place.filter(|text| !text.is_empty()) {
        Some(text) => inner
            .iter()
            .map(|word| word.replace(&text, &handed))
            .collect(),
        None => inner.iter().cloned().chain([handed]).collect(),
    }
}

/// The command `sudo`, `doas` or `su` runs; `None` for another program.
fn with_other_rights(name: &str, argv: &[String]) -> Option<Inner> {
    let args = &argv[1..];
    if name == "su" {
        let parsed = parse(args, "cgGsTw", "", &["command=", "shell=", "group="]);
        let script = parsed.value(&["-c", "--command"]).unwrap_or_default();
        return Some(Inner::Script(script.to_string()));
    }
    if name != "sudo" && name != "doas" {
        return None;
    }
    let takes_value = [
        "--user",
        "--group",
        "--host",
        "--prompt",
        "--chdir",
        "--chroot",
        "--role",
        "--type",
        "--close-from",
        "--command-timeout",
        "--other-user",
    ];
    // `-nu root`: the last of a few can take a value.
    let takes_next = |word: &str| {
        takes_value.contains(&word)
            || !word.starts_with("--")
                && word.chars().skip(1).position(|c| "ughpCTUDRrt".contains(c))
                    == word.chars().count().checked_sub(2)
    };
    let mut at = 0;
    let mut shell = false;
    while let Some(word) = args.get(at) {
        if word == "--" {
            at += 1;
            break;
        }
        if is_assignment(word) {
            at += 1;
        } else if word.starts_with('-') {
            shell |= ["-s", "-i", "--shell", "--login"].contains(&word.as_str());
            if ["-e", "--edit"].contains(&word.as_str()) {
                // It edits the files after it, as `sudoedit`.
                let files = args[at + 1..].iter().cloned();
                return Some(Inner::Words(
                    std::iter::once("touch".to_string()).chain(files).collect(),
                ));
            }
            at += if takes_next(word) { 2 } else { 1 };
        } else {
            break;
        }
    }
    let rest = args.get(at..).unwrap_or_default();
    Some(if shell {
        Inner::Script(rest.join(" "))
    } else {
        Inner::Words(rest.to_vec())
    })
}

/// `ssh`'s options that take a value.
const SSH_VALUES: &str = "bcDEeFIiJLlmOopQRSWw";

/// Settings `ssh -o` may give without running a program here or going to
/// another place.
const SSH_SETTINGS: &[&str] = &[
    "batchmode",
    "compression",
    "connectionattempts",
    "connecttimeout",
    "forwardagent",
    "identitiesonly",
    "loglevel",
    "passwordauthentication",
    "port",
    "requesttty",
    "serveralivecountmax",
    "serveraliveinterval",
    "stricthostkeychecking",
    "tcpkeepalive",
    "user",
    "userknownhostsfile",
];

pub(super) fn ssh_setting_is_harmless(setting: &str) -> bool {
    let name = setting.split(['=', ' ']).next().unwrap_or_default();
    SSH_SETTINGS.contains(&name.to_lowercase().as_str())
}

/// Whether `ssh`'s own options can run a program on this machine, go to
/// another one than is named, or take such settings from a file.
fn ssh_goes_its_own_way(argv: &[String]) -> bool {
    let mut words = argv[1..].iter();
    let mut named = false;
    loop {
        // It takes options after the host too.
        let Some(word) = words.next() else {
            return false;
        };
        if !word.starts_with('-') {
            if named {
                return false;
            }
            named = true;
            continue;
        }
        let mut chars = word.chars().skip(1);
        while let Some(c) = chars.next() {
            if !SSH_VALUES.contains(c) {
                continue;
            }
            let attached: String = chars.collect();
            let value = if attached.is_empty() {
                words.next().cloned().unwrap_or_default()
            } else {
                attached
            };
            if c == 'F' || c == 'I' || c == 'o' && !ssh_setting_is_harmless(&value) {
                return true;
            }
            break;
        }
    }
}

/// The command `orb`, `ssh` or `docker exec` runs, and where.
fn elsewhere(argv: &[String]) -> Option<(String, Inner)> {
    let program = basename(&argv[0]);
    let mut at = 1;
    let mut place = None;
    let (short, long): (&str, &[&str]) = match program {
        "orb" | "orbctl" => ("muw", &["--machine", "--user", "--workdir"]),
        "ssh" => (SSH_VALUES, &[]),
        "docker" | "podman" => ("euw", &["--env", "--user", "--workdir", "--env-file"]),
        _ => return None,
    };
    if matches!(program, "docker" | "podman") {
        if argv.get(1).map(String::as_str) != Some("exec") {
            return None;
        }
        at = 2;
    }
    // `ssh` takes options after the host too.
    let mut host = None;
    while let Some(word) = argv.get(at) {
        if !word.starts_with('-') {
            if program != "ssh" || host.is_some() {
                break;
            }
            host = Some(word.clone());
            at += 1;
            continue;
        }
        // `-tp 22`: the last of a few can take a value, unless one before it
        // took the rest.
        let takes_next = long.contains(&word.as_str())
            || !word.starts_with("--")
                && word.chars().skip(1).position(|c| short.contains(c))
                    == word.chars().count().checked_sub(2);
        if program.starts_with("orb") {
            if word == "-m" || word == "--machine" {
                place = argv.get(at + 1).cloned();
            } else if let Some(name) = word
                .strip_prefix("--machine=")
                .or_else(|| word.strip_prefix("-m"))
            {
                place = Some(name.to_string());
            }
        }
        at += if takes_next { 2 } else { 1 };
    }
    let rest = argv.get(at..).unwrap_or_default();
    match program {
        "ssh" => Some((host?, Inner::Script(rest.join(" ")))),
        "docker" | "podman" => {
            let (container, command) = rest.split_first()?;
            Some((container.clone(), Inner::Words(command.to_vec())))
        }
        _ => {
            let command = match rest.first().map(String::as_str) {
                Some("run") => rest.get(1..).unwrap_or_default(),
                // `orb list` and `orb start x` are orb's own.
                Some(own) if ORB_COMMANDS.contains(&own) && place.is_none() => return None,
                _ => rest,
            };
            let place = place.unwrap_or_else(|| phrase("the Linux machine"));
            Some((place, Inner::Words(command.to_vec())))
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

/// `command` without its comments: what they hold isn't run.
fn without_comments(command: &str) -> String {
    safety::lex(command)
        .into_iter()
        .filter(|(_, _, kind)| *kind != Lex::Comment)
        .map(|(_, c, _)| c)
        .collect()
}

/// `command` with each `&>` as `& >`, when it has one.
fn with_amp_apart(command: &str) -> Option<String> {
    let lexed = safety::lex(command);
    let mut out = String::with_capacity(command.len() + 1);
    let mut found = false;
    for (k, &(_, c, kind)) in lexed.iter().enumerate() {
        out.push(c);
        let next = lexed.get(k + 1).map(|&(_, c, kind)| (c, kind));
        let before = k.checked_sub(1).map(|k| lexed[k].1);
        if (c, kind) == ('&', Lex::Code)
            && next == Some(('>', Lex::Code))
            && !matches!(before, Some('&' | '>' | '<'))
        {
            out.push(' ');
            found = true;
        }
    }
    found.then_some(out)
}

/// `command` with each `>|`, which writes as `>` does, written so: the `|` in
/// it is no pipe.
fn without_clobbers(command: &str) -> String {
    let mut clobbers = false;
    safety::lex(command)
        .into_iter()
        .map(|(_, c, kind)| {
            let is = clobbers && kind == Lex::Code && c == '|';
            clobbers = kind == Lex::Code && c == '>';
            if is { ' ' } else { c }
        })
        .collect()
}

/// `segment` without its redirects, the files they write, and whether one
/// hands it a file.
fn without_redirects(segment: &str) -> (String, Vec<String>, bool) {
    let lexed = safety::lex(segment);
    let mut rest = String::with_capacity(segment.len());
    let mut written = Vec::new();
    let mut read = false;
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
        } else if !writes && target != "/dev/null" {
            read = true;
        }
    }
    (rest, written, read)
}
