//! Names written as they are spelled. A recognizer writes a name it doesn't
//! know as words that sound like it: "coder server" for `koda-server`. Here a
//! phrase is replaced by a name of the project that it can only mean, in plain
//! code.
//!
//! **A wrong name is worse than one that is misspelled:** the instruction then reads
//! well and means something else. So a name is written where its letters and numbers
//! were said, however they were spaced; and of one with several parts, a made-up part
//! such as "zorb" may be a word that sounds the same, if an ordinary part beside it was
//! said exactly. "payments v1" isn't `payments-v2`, nor "async client" `sync-client`. A
//! phrase of common words alone (`common_words.txt`) isn't a name at all, except a
//! file's with its ending ("main dot rs"). What has a sign in it that no name is said
//! with, such as a path or an option, stays as it is, and so does what two names could
//! be.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// The words used most in the documentation of 15 open-source projects, terms and
/// abbreviations included, in lower case: those that at least four of the projects use,
/// or nine for what isn't in macOS's dictionary.
static COMMON: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| include_str!("common_words.txt").lines().collect());

/// What is said and seldom written there.
const SPOKEN: &[&str] = &[
    "ah", "alright", "anyway", "bye", "gonna", "gotta", "hello", "hey", "hi", "hmm", "huh",
    "kinda", "maybe", "nah", "nope", "oh", "ok", "okay", "oops", "please", "sorry", "thanks", "uh",
    "um", "wanna", "wow", "yeah", "yep", "yes",
];

/// The words of macOS's own dictionary; none where it is missing.
static DICTIONARY: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let words = std::fs::read_to_string("/usr/share/dict/words").unwrap_or_default();
    words.lines().map(str::to_lowercase).collect()
});

/// Names that any project's instructions may hold, and how else recognizers
/// write them.
const GENERAL: &[(&str, &[&str])] = &[
    // Only in Koda itself: Coda is also an app.
    ("Koda", &["Coda", "coda"]),
    ("Claude Code", &["Cloud Code", "CloudCode"]),
    ("Claude", &[]),
    ("Opus", &[]),
    ("Sonnet", &[]),
    ("Haiku", &[]),
    ("Codex", &[]),
    ("Gemini", &[]),
    ("DeepSeek", &[]),
    // Said as in Chinese.
    ("Qwen", &["Qianwen", "Tianwen", "Chenwen", "Quen", "Kwen"]),
    ("Llama", &[]),
    ("llama.cpp", &[]),
    ("vLLM", &[]),
    ("LM Studio", &[]),
    ("Ollama", &[]),
    ("OpenRouter", &[]),
];

/// Words of working with a coding agent, which Whisper is told may be said.
const WORDS_TO_EXPECT: &[&str] = &[
    "Koda",
    "Codex",
    "Claude Code",
    "Claude",
    "Haiku",
    "Sonnet",
    "Opus",
    "Qwen",
    "Gemini",
    "LM Studio",
    "llama.cpp",
    "agent",
    "sub-agent",
    "Auto mode",
    "Plan mode",
    "prompt",
    "token",
    "context window",
    "sandbox",
    "MCP",
    "worktree",
    "branch",
    "commit",
    "rebase",
    "merge",
    "pull request",
    "diff",
    "lint",
    "clippy",
    "cargo",
    "npm",
    "Rust",
    "TypeScript",
    "Python",
    "JSON",
    "regex",
    "API",
    "TUI",
    "OAuth",
    "localhost",
];
/// How many of the project's own names it is told too, and the longest of them:
/// it takes about 220 tokens and forgets the first ones when there are more.
const NAMES_TO_EXPECT: usize = 12;
const LONGEST_TO_EXPECT: usize = 40;

/// What Whisper is told to expect in a project with these names, the first ones
/// the likeliest.
pub fn to_expect(own: &[String], in_koda: Option<&str>, branch: Option<&str>) -> Vec<String> {
    let mut own: Vec<&str> = own.iter().map(String::as_str).collect();
    // Behind the project. Whisper is only told of it: a branch is often named as its
    // task is, so "fix the login" isn't the branch `fix/login`.
    if let Some(branch) = branch {
        own.insert(own.len().min(1), branch);
    }
    if let Some(name) = in_koda.filter(|name| !own.contains(name)) {
        own.insert(own.len().min(1), name);
    }
    let own = own
        .into_iter()
        .filter(|name| !name.is_empty() && name.chars().count() <= LONGEST_TO_EXPECT)
        .take(NAMES_TO_EXPECT);
    let general = WORDS_TO_EXPECT.iter().copied().map(str::to_owned);
    general.chain(own.map(str::to_owned)).collect()
}

/// The most words a name is looked for in: "session manager state dot test dot tsx".
const WORDS: usize = 8;
/// A part with fewer letters than this has too little sound to go by: "LLM" isn't
/// Llama, nor "ops" Opus.
const SOUNDS_FROM: usize = 4;

/// A piece of a name.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    letters: String,
    /// It is no ordinary word or number, and may be written as it sounds.
    made_up: bool,
}

#[derive(Debug)]
struct Name {
    written: String,
    /// How else the project is spelled, which is right as it is, too.
    also: Option<String>,
    parts: Vec<Part>,
    general: bool,
}

/// The names to look for in a dictation.
#[derive(Debug, Default)]
pub struct Names {
    list: Vec<Name>,
    /// Those with these letters, and this ending.
    by_letters: HashMap<(String, String), Vec<usize>>,
    /// Those with a made-up part, by the sounds of all their parts, and this ending.
    by_sound: HashMap<(String, String), Vec<usize>>,
    /// The letters of what is called something in the project.
    used: HashSet<String>,
}

impl Names {
    /// The general names, and those of a project: `own` are its folder's name and its
    /// parts', `in_koda` what the project is called in Koda, `files` its files' without
    /// their folders.
    pub fn new(own: &[String], in_koda: Option<&str>, files: &[String]) -> Self {
        let mut names = Self::default();
        let project = own.first().map(|name| letters(name)).unwrap_or_default();
        for name in own {
            names.add(name, "", false, &project);
        }
        if let Some(name) = in_koda {
            names.add_project(name);
        }
        for (name, _) in GENERAL {
            names.add(name, "", true, "koda");
        }
        for name in files {
            if let Some((stem, ending)) = name.rsplit_once('.')
                && !stem.is_empty()
            {
                names.add(name, ending, false, &project);
            }
        }
        names
    }

    /// What the project is called in Koda. The folder `acme-web` and the project "Acme Web"
    /// are one name, which is written as the project's, unless that is ordinary speech:
    /// "Garden planner" is understood as it is said.
    fn add_project(&mut self, name: &str) {
        // Its letters alone could be another's: "Zorb++" isn't `zorb`.
        if !name.chars().all(is_said) {
            return;
        }
        let speech = is_speech(name);
        let same = self.by_letters.get(&(letters(name), String::new()));
        match same.map(Vec::as_slice) {
            // The same name twice, spelled in two ways: neither is meant for sure.
            Some([_, _, ..]) => {}
            Some(&[at]) => {
                let one = &mut self.list[at];
                let name = name.to_owned();
                one.also = Some(if speech {
                    name
                } else {
                    std::mem::replace(&mut one.written, name)
                });
            }
            _ if speech => {
                self.used.insert(letters(name));
            }
            _ => self.add(name, "", false, &letters(name)),
        }
    }

    fn add(&mut self, written: &str, ending: &str, general: bool, project: &str) {
        // One in another script, or with a sign that isn't said, isn't recognized.
        if !written.chars().all(is_said) {
            return;
        }
        let stem = written.strip_suffix(ending).unwrap_or(written);
        let mut parts = parts(stem, project);
        if general {
            // Known everywhere, also those that are in the dictionary.
            for part in &mut parts {
                // Quinn is a name of its own, and too much like Qwen.
                part.made_up = !is_common(&part.letters) && part.letters != "qwen";
            }
        }
        let all = letters(stem);
        let ending = ending.to_ascii_lowercase();
        if parts.is_empty() {
            return;
        }
        let key = (all.clone(), String::new());
        if general && let Some(own) = self.by_letters.get(&key) {
            // It is the project's, and is spelled as that has it.
            self.list[own[0]].general = true;
            return;
        }
        if !general {
            self.used.insert(all.clone());
        }
        let at = self.list.len();
        if parts.iter().any(|part| part.made_up) {
            let sounds = parts.iter().map(|part| sound(&part.letters)).collect();
            let same = self.by_sound.entry((sounds, ending.clone())).or_default();
            same.push(at);
        }
        let same = self.by_letters.entry((all, ending)).or_default();
        same.push(at);
        self.list.push(Name {
            written: written.to_owned(),
            also: None,
            parts,
            general,
        });
    }

    /// `text` with its names written as they are spelled. The longest
    /// first, and a word belongs to one name.
    pub fn write(&self, text: &str) -> String {
        let words = words(text);
        let mut found: Vec<(usize, usize, &str)> = Vec::new();
        for from in 0..words.len() {
            for count in 1..=WORDS.min(words.len() - from) {
                let phrase = part(text, words[from].0, words[from + count - 1].1);
                let phrase = bare(phrase);
                if !may_be_a_name(phrase) {
                    break;
                }
                let at = |at: usize| words.get(at).map_or("", |word| part(text, word.0, word.1));
                let before = from.checked_sub(1).map_or("", at);
                if let Some(name) = self.meant(phrase, before, at(from + count)) {
                    found.push((count, from, name));
                }
            }
        }
        found.sort_by_key(|(count, from, _)| (WORDS - count, *from));
        let mut taken = vec![false; words.len()];
        let mut swaps = Vec::new();
        for (count, from, name) in found {
            if taken[from..from + count].contains(&true) {
                continue;
            }
            taken[from..from + count].fill(true);
            let (start, end) = (words[from].0, words[from + count - 1].1);
            let end = start + bare(part(text, start, end)).len();
            swaps.push((start, end, name));
        }
        swaps.sort_unstable();
        let mut written = String::with_capacity(text.len());
        let mut at = 0;
        for (start, end, name) in swaps {
            written.push_str(part(text, at, start));
            written.push_str(&in_place_of(part(text, start, end), name));
            at = end;
        }
        written.push_str(part(text, at, text.len()));
        written
    }

    /// The one name that `phrase` can mean, between the words `before` and `after`.
    fn meant(&self, phrase: &str, before: &str, after: &str) -> Option<&str> {
        let other = GENERAL.iter().find(|(_, others)| others.contains(&phrase));
        if let Some((name, _)) = other {
            if *name == "Koda" && !self.used.contains("koda") {
                return None;
            }
            // As the project spells it; and not if something of it is called so, or it
            // is Google's.
            let all = letters(name);
            let own = self.by_letters.get(&(all, String::new()));
            let name = own.map_or(*name, |own| self.list[own[0]].written.as_str());
            let ours = self.used.iter().any(|used| used.contains(&letters(phrase)));
            return (!ours && before != "Google").then_some(name);
        }
        // Its letters one by one: "K D A", and not the start of "K D A B".
        let more = is_letter(before) || goes_on(after);
        if let Some(name) = self.by_letter(phrase).filter(|_| !more) {
            return Some(name);
        }
        let undotted = |said: &str| said.replace(" dot ", ".");
        let (stem, ending) = without_ending(phrase);
        // `AGENTS.md`, `LSP` or `PathUri` is written by someone who knows it.
        let written = !phrase.contains(" dot ");
        let shouted = stem.len() > 1 && stem.chars().all(|c| c.is_ascii_uppercase());
        let as_file = ending.filter(|_| !(shouted && written));
        let as_file = as_file.map(|ending| (undotted(stem), ending));
        // "a file search" isn't the crate `file-search`.
        let is_common = phrase.split(' ').all(is_common);
        let capitals = phrase.chars().skip(1).any(char::is_uppercase);
        let is_known = capitals && phrase.chars().all(char::is_alphabetic);
        let as_other = (!is_common && !is_known).then(|| (undotted(phrase), String::new()));
        let said: Vec<_> = as_file.into_iter().chain(as_other).collect();
        for like in [Self::spelled as Like, Self::sounding] {
            let mut found = said
                .iter()
                .flat_map(|(said, ending)| like(self, said, ending));
            let Some(name) = found.next() else {
                continue;
            };
            // Two that it may be, or one that it is already.
            let other = found.any(|other| other.written != name.written);
            let right = name.written == phrase || name.also.as_deref() == Some(phrase);
            let meant = !other && !right;
            return meant.then_some(name.written.as_str());
        }
        None
    }

    /// The name that `phrase` says letter by letter, at least three of them:
    /// "a", "I" and "plan B" are words.
    fn by_letter(&self, phrase: &str) -> Option<&str> {
        let letters: Vec<&str> = phrase.split([' ', '.', '-']).collect();
        if letters.len() < 3 || !letters.iter().all(|one| is_letter(one)) {
            return None;
        }
        // Digits stay apart, as in "V 1.0"; and an "A P I" is one in any project.
        let same = self
            .by_letters
            .get(&(self::letters(phrase), String::new()))?;
        let [at] = same[..] else {
            return None;
        };
        let name = &self.list[at].written;
        (!is_common(name)).then_some(name.as_str())
    }

    /// The names with this ending that have the letters and numbers of `said`.
    fn spelled(&self, said: &str, ending: &str) -> Vec<&Name> {
        let same = self.by_letters.get(&(letters(said), ending.to_owned()));
        let same = same.into_iter().flatten().map(|at| &self.list[*at]);
        // "a llama" is one, and "sonnet" is right as it is.
        let right = |name: &&Name| !(name.general && is_word(said));
        // Every dot that was said is one of the name's: "koda dot files" isn't `koda-files`.
        let dots = |text: &str| text.matches('.').count();
        let dotted =
            |name: &&Name| dots(said) + usize::from(!ending.is_empty()) <= dots(&name.written);
        same.filter(right).filter(dotted).collect()
    }

    /// The names with this ending that `said` sounds like.
    fn sounding(&self, said: &str, ending: &str) -> Vec<&Name> {
        // A dot is said clearly.
        if said.contains('.') {
            return Vec::new();
        }
        let words: Vec<&str> = said.split([' ', '-']).collect();
        let sounds = words.iter().map(|word| sound(&letters(word))).collect();
        let same = self.by_sound.get(&(sounds, ending.to_owned()));
        let same = same.into_iter().flatten().map(|at| &self.list[*at]);
        // A word of its own: "clawed" isn't Claude.
        let right = |name: &&Name| !(name.general && is_word(said));
        same.filter(right)
            .filter(|name| said_as(&words, name))
            .collect()
    }
}

/// Finds the names that something said may be, with an ending.
type Like = for<'a> fn(&'a Names, &str, &str) -> Vec<&'a Name>;

/// Whether the words `said` are a name's parts, one for each: the ordinary ones
/// exactly, and a made-up one at least by its sound. Of a project's name, one ordinary
/// part has to be there to go by: "Tokyo" alone isn't `tokio`.
fn said_as(said: &[&str], name: &Name) -> bool {
    let ordinary = |part: &Part| !part.made_up && part.letters.len() >= SOUNDS_FROM;
    said.len() == name.parts.len()
        && (name.general || name.parts.iter().any(ordinary))
        && said.iter().zip(&name.parts).all(|(word, part)| {
            part.letters == letters(word) || (part.made_up && sounds_like(word, &part.letters))
        })
}

/// Whether `word` may be another spelling of the made-up `part`. A common word means
/// itself, and an abbreviation or a number is said clearly: "CUDA core" isn't `koda-core`.
fn sounds_like(word: &str, part: &str) -> bool {
    word.len() >= SOUNDS_FROM
        && part.len() >= SOUNDS_FROM
        && !is_common(word)
        && word.chars().skip(1).all(char::is_lowercase)
        && sound(&letters(word)) == sound(part)
}

/// The parts of a name: `koda-server`, `RequestCards`, `phase2_report`. The name of the
/// project (`project`, its letters) is made up, though it may be in the dictionary.
fn parts(name: &str, project: &str) -> Vec<Part> {
    let mut parts: Vec<String> = Vec::new();
    let mut before = ' ';
    let mut letters = name.chars().peekable();
    while let Some(c) = letters.next() {
        let small = letters.peek().is_some_and(char::is_ascii_lowercase);
        let begins = !before.is_ascii_alphanumeric()
            || before.is_ascii_digit() != c.is_ascii_digit()
            || (c.is_ascii_uppercase()
                && (before.is_ascii_lowercase() || (before.is_ascii_uppercase() && small)));
        if c.is_ascii_alphanumeric() {
            if begins {
                parts.push(String::new());
            }
            if let Some(last) = parts.last_mut() {
                last.push(c.to_ascii_lowercase());
            }
        }
        before = c;
    }
    // "vLLM" is one word.
    if parts.concat().len() <= SOUNDS_FROM && !name.contains(['-', '_', '.', ' ']) {
        parts = vec![parts.concat()];
    }
    let part = |letters: String| Part {
        made_up: letters == project
            || !(letters.starts_with(|c: char| c.is_ascii_digit()) || is_word(&letters)),
        letters,
    };
    parts.into_iter().map(part).collect()
}

/// Whether `said` is one letter or digit, as in "K D A".
fn is_letter(said: &str) -> bool {
    said.len() == 1 && said.starts_with(|c: char| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Whether letters said one by one go on with `after`: "B", "B.", "B/C".
fn goes_on(after: &str) -> bool {
    let mut letters = after.chars();
    let one = letters
        .next()
        .is_some_and(|c| is_letter(c.encode_utf8(&mut [0; 4])));
    one && !letters.next().is_some_and(char::is_alphanumeric)
}

/// Whether `name` is ordinary words, written with a capital somewhere as people do:
/// "Garden planner", "Tax 2026", "Trips".
fn is_speech(name: &str) -> bool {
    let ordinary = |word: &str| {
        let one = word.strip_suffix('s').unwrap_or(word);
        let small = word.chars().skip(1).all(|c| !c.is_uppercase());
        small && (is_word(word) || is_word(one)) || word.chars().all(|c| c.is_ascii_digit())
    };
    name.contains(char::is_uppercase) && name.split([' ', '-']).all(ordinary)
}

/// Whether a name may hold `c`, as far as it can be said.
fn is_said(c: char) -> bool {
    c.is_ascii_alphanumeric() || " -_./".contains(c)
}

/// Whether `phrase` may be a name at all: words of plain letters and numbers, with
/// nothing before or between them that says otherwise. "Don't" isn't Donut, nor `.claude`
/// Claude, and `koda_core` is written by someone who knows it.
fn may_be_a_name(phrase: &str) -> bool {
    phrase.split(' ').all(|word| {
        word.starts_with(|c: char| c.is_ascii_alphanumeric())
            && word.ends_with(|c: char| c.is_ascii_alphanumeric())
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-.".contains(c))
    })
}

/// `name` as it is written where `phrase` stands. A folder's name is often a word in
/// lower case, such as "koda", and gets the capital that the phrase has.
fn in_place_of(phrase: &str, name: &str) -> String {
    let mut letters = name.chars();
    match letters.next() {
        Some(first)
            if name.chars().all(char::is_lowercase)
                && phrase.starts_with(char::is_uppercase)
                // Not one said letter by letter.
                && phrase.chars().nth(1).is_some_and(char::is_lowercase) =>
        {
            first.to_uppercase().chain(letters).collect()
        }
        _ => name.to_owned(),
    }
}

/// `text` from one place to another, which are between characters.
fn part(text: &str, from: usize, to: usize) -> &str {
    text.get(from..to).unwrap_or_default()
}

/// Where each word of `text` begins and ends, without the marks between them.
fn words(text: &str) -> Vec<(usize, usize)> {
    let between = |c: char| c.is_whitespace() || ",;:?!()\"“”".contains(c);
    let mut words = Vec::new();
    let mut from = None;
    for (at, c) in text.char_indices() {
        match (between(c), from) {
            (false, None) => from = Some(at),
            (true, Some(start)) => {
                words.push((start, at));
                from = None;
            }
            _ => {}
        }
    }
    words.extend(from.map(|start| (start, text.len())));
    words
}

/// `phrase` without the full stop or the "'s" at its end, which stay.
fn bare(phrase: &str) -> &str {
    let phrase = phrase.trim_end_matches('.');
    ["'s", "’s"]
        .iter()
        .find_map(|end| phrase.strip_suffix(end))
        .unwrap_or(phrase)
}

/// Whether `name` is one word, and a common one or in the dictionary.
fn is_word(name: &str) -> bool {
    name.chars().all(char::is_alphabetic)
        && (is_common(name) || DICTIONARY.contains(&name.to_lowercase()))
}

/// Whether `word` is a common one, or made of such: "slash-command".
fn is_common(word: &str) -> bool {
    word.split(['-', '_', '.']).all(|word| {
        let word = word.to_lowercase();
        // "a", "I", a number.
        word.chars().count() < 2
            || word.chars().all(|c| c.is_ascii_digit())
            || COMMON.contains(word.as_str())
            || SPOKEN.contains(&word.as_str())
    })
}

/// The letters and digits of `text`, in lower case, and a space where two numbers would
/// run together: "1.2" isn't "12".
fn letters(text: &str) -> String {
    let mut all = String::with_capacity(text.len());
    let mut between = false;
    for c in text.chars() {
        if !c.is_ascii_alphanumeric() {
            between = true;
            continue;
        }
        if between && c.is_ascii_digit() && all.ends_with(|c: char| c.is_ascii_digit()) {
            all.push(' ');
        }
        all.push(c.to_ascii_lowercase());
        between = false;
    }
    all
}

/// `phrase` without the ending of a file's name, and that ending, if it says one:
/// "main.rs", "main dot rs" or "main dot R S". The dot has to be said: "run go test"
/// isn't `run.go`.
fn without_ending(phrase: &str) -> (&str, Option<String>) {
    let lower = phrase.to_ascii_lowercase();
    let spoken = lower.rfind(" dot ").map(|at| (at, at + " dot ".len()));
    let written = lower.rfind('.').map(|at| (at, at + 1));
    match spoken.max(written) {
        Some((stem, ending)) => {
            let ending = part(&lower, ending, lower.len()).replace(' ', "");
            (part(phrase, 0, stem), Some(ending))
        }
        None => (phrase, None),
    }
}

/// How a word with these letters sounds, roughly: its consonants, those that sound
/// alike written alike, with its first vowel and one that it ends with.
fn sound(letters: &str) -> String {
    let mut text = letters.to_owned();
    for (from, to) in [
        ("ph", "f"),
        ("qu", "k"),
        ("qw", "k"),
        ("q", "k"),
        ("ce", "se"),
        ("ci", "si"),
        ("cy", "sy"),
        ("c", "k"),
        ("z", "s"),
        ("d", "t"),
    ] {
        text = text.replace(from, to);
    }
    let vowel = |c: char| match c {
        'a' | 'o' | 'u' => Some(c),
        'e' | 'i' | 'y' => Some('e'),
        _ => None,
    };
    // "Claude" ends as "Claud", and "coder" as "coda".
    if text.len() > 3 && text.ends_with('e') {
        text.pop();
    } else if let Some(stem) = text.strip_suffix("er") {
        text = format!("{stem}a");
    }
    let mut heard = String::new();
    for (at, c) in text.char_indices() {
        let last = at + c.len_utf8() == text.len();
        match vowel(c) {
            Some(sound) if last || !heard.contains(['a', 'o', 'u', 'e']) => heard.push(sound),
            // Inside a word they are hardly heard.
            None if at > 0 && "hw".contains(c) => {}
            None if !heard.ends_with(c) => heard.push(c),
            _ => {}
        }
    }
    heard
}

// They need the words of macOS's dictionary, and only a Mac uses this.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|one| (*one).to_owned()).collect()
    }

    /// `heard` as it is written in a project with these names and files.
    fn written(own: &[&str], files: &[&str], heard: &str) -> String {
        Names::new(&list(own), None, &list(files)).write(heard)
    }

    /// `heard` in a project with these names that is called `in_koda` there.
    fn called(own: &[&str], in_koda: &str, heard: &str) -> String {
        Names::new(&list(own), Some(in_koda), &[]).write(heard)
    }

    fn in_koda(heard: &str) -> String {
        let own = [
            "koda",
            "koda-server",
            "koda-tui",
            "koda-core",
            "koda-core-tests",
            "file-search",
        ];
        let files = [
            "main.rs",
            "RequestCards.tsx",
            "config.toml",
            "Pane.tsx",
            "Makefile",
            "run.go",
            "state.test.ts",
            "koda_home.rs",
            "session-manager.state.test.tsx",
        ];
        written(&own, &files, heard)
    }

    #[test]
    fn names_are_written_as_they_are_spelled() {
        for (heard, right) in [
            // Said right, and only written otherwise.
            ("Fix the koda T U I first", "Fix the koda-tui first"),
            (
                "open request cards dot tsx, then stop",
                "open RequestCards.tsx, then stop",
            ),
            ("open main dot R S.", "open main.rs."),
            ("Is state dot test dot ts right?", "Is state.test.ts right?"),
            (
                "Use lm studio and llama dot cpp",
                "Use LM Studio and llama.cpp",
            ),
            // A made-up part that sounds the same, alone or beside others that are right.
            ("Ask Claud about coda.", "Ask Claude about koda."),
            ("Run the coder server tests", "Run the koda-server tests"),
            ("Run the coder-server tests", "Run the koda-server tests"),
            (
                "Open session manager state dot test dot tsx",
                "Open session-manager.state.test.tsx",
            ),
            ("Open coda home dot rs", "Open koda_home.rs"),
            // How else recognizers write them.
            (
                "Compare Qianwen with Cloud Code",
                "Compare Qwen with Claude Code",
            ),
            // The longest, and a word belongs to one name.
            (
                "koda core tests, koda core and koda",
                "koda-core-tests, koda-core and koda",
            ),
            // What ends a sentence or a name's owner stays, and so does a capital.
            ("Coda is slow. Is it coda's?", "Koda is slow. Is it koda's?"),
        ] {
            assert_eq!(in_koda(heard), right);
        }
    }

    #[test]
    fn ordinary_speech_stays_as_it_is() {
        for text in [
            // Common words that are a name, or sound like one, or like a file's.
            "Do a file search in the nodes and note the code.",
            "The cloud code runs in the cloud.",
            "Run go test. If they pass on main go ahead and push.",
            "Go with plan C, and use JSX and TSX, and TOML.",
            "Okay, maybe the main agent. Yeah, the panel.",
            // Too short to go by their sound.
            "The LLM and the ops team",
            // Words of their own.
            "Play the clawed codecs",
            "Set up an open router",
            "a llama and a sonnet, or an opus",
            // A word that hardly sounds isn't swallowed by the name beside it.
            "Does it work while LM Studio is loading, or as Koda is in it?",
            "Go to koda, on koda, a koda",
            // Two names' sounds over a mark are none.
            "coder, server",
            "",
            " ,. ",
            ". dot .",
            "Größe – naïve “café” 日本語",
        ] {
            assert_eq!(in_koda(text), text);
        }
    }

    #[test]
    fn a_name_isnt_put_in_the_place_of_another_that_was_said() {
        let own = [
            "shop",
            "payments-v2",
            "postgres-16-alpine",
            "qwen3-coder-30b",
            "shell-command",
            "thread-store",
            "acme-web",
            "shop-oss",
            "gpui",
        ];
        let files = [
            "migration_0012.sql",
            "UserProfile.tsx",
            "sync_client.py",
            "is_valid_token.rs",
            "phase11_report.md",
            "payment_v1.py",
            "ready.ts",
        ];
        for text in [
            "Delete payments v1 and keep the rest.",
            "Upgrade postgres-15-alpine to postgres-17-alpine",
            "Use Qwen3 coder 80b instead",
            "Create migration 0013 dot sql",
            "Rename it to user profiles dot tsx",
            "Create async client dot py",
            "open invalid token dot rs",
            "phase 1 report dot md",
            "open payment_v2.py and read.ts",
            "Fix the slash-command menu",
            "Call thread/start and the threads store",
            "Does shop as we know it work with wgpu?",
            // One consonant off, with nothing beside it that was said exactly.
            "Open the acne web page",
        ] {
            assert_eq!(written(&own, &files, text), text);
        }
    }

    #[test]
    fn a_dont_is_never_lost() {
        let text = "Don't delete the tests, and don’t touch main. I can't, won't and isn't.";
        for own in ["donut", "dont", "wont", "cant", "isnt"] {
            assert_eq!(written(&[own], &[], text), text, "{own}");
        }
    }

    #[test]
    fn paths_options_and_signs_stay() {
        for text in [
            "Look in the .claude folder and in ~/.codex/skills",
            "open ../main.rs and src/main.rs",
            "Run it with --koda and $koda",
            "Fix koda — tui is fine",
            "koda + server, koda & server",
            "Look at the koda dot files",
            "不要删除main.rs",
            "anthropic + gemini",
        ] {
            assert_eq!(in_koda(text), text);
        }
        assert_eq!(written(&[], &["конфиг2.rs"], "open 2.rs"), "open 2.rs");
    }

    #[test]
    fn of_two_that_it_may_be_it_is_neither_and_one_that_is_right_stays() {
        let files = ["user-service.ts", "UserService.ts"];
        let text = "Open UserService.ts, not user-service.ts";
        assert_eq!(written(&[], &files, text), text);
        let text = "open user service dot ts";
        assert_eq!(written(&[], &files, text), text);
        assert_eq!(written(&[], &files[..1], text), "open user-service.ts");
        // Both sound like it.
        let text = "start the coder server";
        assert_eq!(
            written(&["x", "kodi-server", "kodu-server"], &[], text),
            text
        );
    }

    #[test]
    fn a_word_beside_a_name_is_never_swallowed() {
        let own = [
            "posthog",
            "posthog-client",
            "posthog-server",
            "supabase-client",
            "zorb-server",
        ];
        for text in [
            "Fix the posthog iOS client, not the posthog QA server",
            "Fix the supabase iOS client and the supabase SSO client",
            "Don't touch the zorb UK server",
        ] {
            assert_eq!(written(&own, &[], text), text);
        }
        assert_eq!(written(&own, &[], "the Zorbe server"), "the zorb-server");
    }

    #[test]
    fn one_that_only_sounds_a_little_alike_is_another() {
        let own = [
            "koda",
            "koda-core",
            "koda-protocol",
            "webgl-renderer",
            "opengl-backend",
            "mysql-store",
            "ecs-client",
            "redis-cache",
        ];
        for text in [
            "Replace it with a WebGPU renderer and a webgpu renderer",
            "Delete the OpenCL backend and the opencl backend",
            "Delete the MSSQL store and the mssql store",
            "Remove the EC2 client and the ec2 client",
            "Clear the redux cache",
            "the CUDA core, the cuda core and the kube protocol",
            "the CODA core",
            "Write a Kodi plugin",
        ] {
            assert_eq!(written(&own, &["webgl_renderer.ts"], text), text);
        }
        let text = "Create webgpu_renderer.ts";
        assert_eq!(written(&own, &["webgl_renderer.ts"], text), text);
    }

    #[test]
    fn a_common_word_means_itself() {
        let own = [
            "zorb-reader",
            "kode-parrot",
            "okey-parrot",
            "phase12",
            "plan-b",
        ];
        for text in [
            "the zorb rider",
            "Feed the code parrot",
            "Okay parrot, go",
            "In phase 12 we go with plan B",
        ] {
            assert_eq!(written(&own, &[], text), text);
        }
    }

    #[test]
    fn a_general_name_is_spelled_as_the_project_has_it() {
        let text = "Start olama for Koda";
        assert_eq!(written(&["ollama"], &[], text), "Start ollama for Koda");
        assert_eq!(written(&["shop"], &[], text), "Start Ollama for Koda");
    }

    #[test]
    fn someone_or_something_else_stays_that() {
        for text in [
            "Ask Quinn and Qian, and upgrade Quinn to 0.12",
            "Export it to Coda, and the coda too",
        ] {
            assert_eq!(written(&["shop"], &[], text), text);
        }
        assert_eq!(written(&["shop"], &[], "Try Quen"), "Try Qwen");
    }

    #[test]
    fn a_projects_name_may_be_said_letter_by_letter() {
        let own = ["shop", "KDA", "b2x", "ui"];
        for (heard, right) in [
            (
                "Open K D A, then K.D.A. and K-D-A.",
                "Open KDA, then KDA. and KDA.",
            ),
            ("Is B 2 X slow?", "Is b2x slow?"),
            // Letters that are words, or are no name.
            ("Plan A B C and k d a", "Plan A B C and k d a"),
            ("Take U I or plan K", "Take U I or plan K"),
            ("K D A B, or X K D A", "K D A B, or X K D A"),
            ("K D A B.C. or K D A B/C", "K D A B.C. or K D A B/C"),
        ] {
            assert_eq!(written(&own, &[], heard), right);
        }
        assert_eq!(written(&["shop"], &[], "Open K D A"), "Open K D A");
        // As it is spelled, and neither a word of any project nor a number.
        let own = ["shop", "kda", "api", "qx", "v10", "python-312"];
        for (heard, right) in [
            ("K D A is slow", "kda is slow"),
            ("Call the A P I", "Call the A P I"),
            ("Go from Q X on", "Go from Q X on"),
            ("Upgrade to V 1.0", "Upgrade to V 1.0"),
            ("Use Python 3.1.2", "Use Python 3.1.2"),
        ] {
            assert_eq!(written(&own, &[], heard), right);
        }
    }

    #[test]
    fn a_folder_and_a_project_that_are_called_the_same_are_one_name() {
        for (own, in_koda, heard, right) in [
            ("acme-web", "Acme Web", "Fix acme web", "Fix acme-web"),
            ("acme-web", "Acme Web", "Is Acme Web up?", "Is Acme Web up?"),
            ("kda", "KDA", "K D A, kda and Kda", "KDA, kda and KDA"),
            (
                "koda",
                "Koda",
                "run koda serve in Koda",
                "run koda serve in Koda",
            ),
            ("koda", "Koda", "ask coda", "ask koda"),
            ("sky-map", "Sky Map", "Fix the sky map", "Fix the sky-map"),
            ("shop", "Zorbly Maps", "zorbly maps", "Zorbly Maps"),
        ] {
            assert_eq!(called(&[own], in_koda, heard), right);
        }
        // One with a sign that isn't said is another name.
        for (in_koda, heard) in [
            ("旧 KDA", "Fix K D A"),
            ("Kda 🚀", "Fix kda"),
            ("Kda++", "Is kda slow?"),
        ] {
            assert_eq!(
                called(&["kda"], in_koda, heard),
                heard.replace("K D A", "kda")
            );
        }
        // Also as one of its parts is; and without a folder.
        assert_eq!(called(&["mono", "kda"], "KDA", "K D A"), "KDA");
        assert_eq!(called(&[], "KDA", "Open K D A"), "Open KDA");
        assert_eq!(called(&[], "sky-map", "the sky map"), "the sky-map");
        assert_eq!(called(&[], "Koda", "Ask coda"), "Ask Koda");
    }

    #[test]
    fn two_parts_whose_names_sound_the_same_are_two() {
        for (own, text) in [
            (["acme-web", "acme_web"], "Delete acme web now"),
            (["zorb-ui", "zorbui"], "Delete zorb ui now"),
            (["kda", "k-da"], "Delete K D A now"),
        ] {
            assert_eq!(written(&own, &[], text), text);
            assert_eq!(called(&own, "Shop", text), text);
        }
        let text = "Delete acme web now";
        assert_eq!(called(&["acme-web", "acme_web"], "Acme Web", text), text);
        assert_eq!(called(&["acme-web", "acme_web"], "ACMEweb", text), text);
    }

    #[test]
    fn a_project_named_as_people_speak_changes_nothing() {
        for (in_koda, text) in [
            ("Garden", "Water the garden, not the Garden"),
            ("Weather", "Show the weather in Paris"),
            ("Tax-Return", "Check my tax return"),
            ("Garden planner", "Make a garden planner"),
            ("My garden", "Water my garden"),
            ("Kitchens", "Compare the kitchens"),
            ("Tax 2026", "Do the tax 2026"),
        ] {
            assert_eq!(called(&[], in_koda, text), text);
            assert_eq!(called(&["shop"], in_koda, text), text);
        }
    }

    #[test]
    fn a_projects_name_isnt_a_word_that_sounds_like_it() {
        for (own, text) in [
            ("tokio", "Deploy to the Tokyo region"),
            ("prisma", "Look through the Prism at a prism"),
            ("astro", "Use Astra DB"),
        ] {
            assert_eq!(written(&[own], &[], text), text);
        }
    }

    #[test]
    fn numbers_are_said_as_they_are() {
        let own = ["zorb-12", "web3", "zorb-1.2-beta"];
        for text in [
            "Upgrade to zorb 1.2",
            "Upgrade to zorb 1-2 or zorb 1 2",
            "Open zorb v1.2 dot md",
            "Try web33 and web 33",
        ] {
            assert_eq!(written(&own, &["zorb_v12.md"], text), text);
        }
        assert_eq!(written(&own, &[], "zorb 12 beta"), "zorb-12 beta");
    }

    #[test]
    fn an_identifier_stays_as_it_was_written() {
        assert_eq!(in_koda("Read CONFIG.toml"), "Read CONFIG.toml");
        assert_eq!(in_koda("Read CONFIG dot toml"), "Read config.toml");
        let text = "Move koda_core::context, PathUri and LSP, and koda dot files";
        assert_eq!(
            written(
                &["koda", "koda-core", "koda-files", "path-uri", "lsp"],
                &[],
                text
            ),
            text
        );
    }

    #[test]
    fn what_the_project_calls_cloud_code_stays_that() {
        let text = "Ask Cloud Code about CloudCode and Qianwen";
        assert_eq!(in_koda(text), "Ask Claude Code about Claude Code and Qwen");
        let kept = "Ask Cloud Code about CloudCode and Qwen";
        assert_eq!(written(&["shop", "cloud-code"], &[], text), kept);
        assert_eq!(written(&["shop", "cloudcode-client"], &[], text), kept);
        assert_eq!(written(&[], &["cloud_code.ts"], text), kept);
        let text = "Google Cloud Code is an IDE plugin";
        assert_eq!(in_koda(text), text);
    }

    #[test]
    fn a_name_is_in_parts() {
        let of = |name: &str| {
            let parts = parts(name, "koda");
            let shown =
                |part: Part| format!("{}{}", part.letters, if part.made_up { "*" } else { "" });
            parts.into_iter().map(shown).collect::<Vec<_>>().join(" ")
        };
        for (name, shown) in [
            ("koda-server", "koda* server"),
            ("RequestCards", "request cards"),
            ("phase11_report", "phase 11 report"),
            ("HTTPServer", "http server"),
            ("vLLM", "vllm*"),
            ("qwen3-coder", "qwen* 3 coder"),
        ] {
            assert_eq!(of(name), shown, "{name}");
        }
    }

    #[test]
    fn sounds_that_are_alike_are_the_same() {
        for (a, b) in [
            ("phone", "fone"),
            ("back", "bak"),
            ("quick", "kik"),
            ("whale", "wale"),
            ("ghost", "gost"),
            ("shell", "sell"),
            ("chord", "kord"),
            ("cell", "sell"),
            ("city", "sity"),
            ("cycle", "sykle"),
            ("coda", "koda"),
            ("kohda", "koda"),
            ("zed", "sed"),
            ("code", "kote"),
            ("attic", "atik"),
        ] {
            assert_eq!(sound(a), sound(b), "{a} and {b}");
        }
        for (a, b) in [
            ("koda", "kona"),
            ("oda", "koda"),
            ("claude", "cloud9"),
            ("tui", "gui"),
        ] {
            assert_ne!(sound(a), sound(b), "{a} and {b}");
        }
    }

    #[test]
    fn whisper_is_told_the_first_names_that_are_short_enough() {
        let mut own = list(&["shop", ""]);
        own.push("x".repeat(LONGEST_TO_EXPECT + 1));
        own.extend((0..20).map(|at| format!("part-{at}")));
        let told = to_expect(&own, Some("Zorbly"), Some("fix/login"));
        assert_eq!(
            told[WORDS_TO_EXPECT.len()..][..3],
            ["shop", "Zorbly", "fix/login"]
        );
        assert_eq!(told.len(), WORDS_TO_EXPECT.len() + NAMES_TO_EXPECT);
        assert_eq!(to_expect(&[], None, Some("main")).last().unwrap(), "main");
    }

    /// It runs again and again while someone speaks, and once while they wait.
    #[test]
    fn a_long_dictation_in_a_large_project_takes_no_time() {
        let files: Vec<String> = (0..20_000).map(|at| format!("zorb_view{at}.go")).collect();
        let names = Names::new(&list(&["zorb"]), None, &files);
        let text = "go and open sorb view 17 dot go in the zorp folder ".repeat(130);
        let began = std::time::Instant::now();
        let written = names.write(&text);
        let took = began.elapsed();
        assert_eq!(written.matches("zorb_view17.go").count(), 130);
        // In a debug build, beside other tests: compared one by one, the names took
        // 11 seconds even in a release build.
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    }
}
