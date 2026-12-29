//! Names written as they are spelled. A recognizer writes a name it doesn't
//! know as words that sound like it: "coder server" for `koda-server`. Here a
//! phrase is replaced by a name of the project that it can only mean, in plain
//! code.
//!
//! **A wrong name is worse than one that is misspelled:** the instruction then reads
//! well and means something else. So of a name with several parts, the ordinary words
//! and the numbers have to be said exactly, and only a made-up part, such as "koda",
//! may be one that sounds the same: "payments v1" isn't `payments-v2`, nor "async
//! client" `sync-client`. A phrase of common words alone (`common_words.txt`) isn't a
//! name at all, except a file's with its ending ("main dot rs"). What has a sign in it
//! that no name is said with, such as a path or an option, stays as it is, and so does
//! what two names could be.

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
    ("Koda", &[]),
    ("Claude Code", &["Cloud Code", "CloudCode"]),
    ("Claude", &[]),
    ("Opus", &[]),
    ("Sonnet", &[]),
    ("Haiku", &[]),
    ("Codex", &[]),
    ("Gemini", &[]),
    ("DeepSeek", &[]),
    // Said as in Chinese.
    ("Qwen", &["Qianwen", "Tianwen", "Chenwen"]),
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
pub fn to_expect(own: &[String], branch: Option<&str>) -> Vec<String> {
    let mut own: Vec<&str> = own.iter().map(String::as_str).collect();
    // Behind the project. Whisper is only told of it: a branch is often named as its
    // task is, so "fix the login" isn't the branch `fix/login`.
    if let Some(branch) = branch {
        own.insert(own.len().min(1), branch);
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
/// How alike the letters of a phrase and of a name have to be, of 1.
const ALIKE: f64 = 0.75;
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
    parts: Vec<Part>,
    general: bool,
}

/// The names to look for in a dictation.
#[derive(Debug, Default)]
pub struct Names {
    list: Vec<Name>,
    /// Those with these letters, and this ending.
    by_letters: HashMap<(String, String), Vec<usize>>,
    /// Those with a made-up part that have this sound, or that without one of its
    /// consonants. Two sounds that differ in one place share such a form.
    by_sound: HashMap<(String, String), Vec<usize>>,
    /// The letters of what is called something in the project.
    used: HashSet<String>,
}

impl Names {
    /// The general names, and those of a project: `own` are its name and its parts',
    /// `files` its files' without their folders.
    pub fn new(own: &[String], files: &[String]) -> Self {
        let mut names = Self::default();
        let project = own.first().map(|name| letters(name)).unwrap_or_default();
        for name in own {
            // A name that is a common word is written right as it is.
            if !is_common(name) {
                names.add(name, "", false, &project);
            }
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

    fn add(&mut self, written: &str, ending: &str, general: bool, project: &str) {
        // One in another script, or with a sign that isn't said, isn't recognized.
        if !written.chars().all(is_said) || written.len() > 60 {
            return;
        }
        let stem = written.strip_suffix(ending).unwrap_or(written);
        let mut parts = parts(stem, project);
        if general {
            // Known everywhere, also those that are in the dictionary.
            for part in &mut parts {
                part.made_up = !is_common(&part.letters);
            }
        }
        let all: String = parts.iter().map(|part| part.letters.as_str()).collect();
        let ending = ending.to_ascii_lowercase();
        if all.is_empty() || (general && self.used.contains(&all)) {
            return;
        }
        if !general {
            self.used.insert(all.clone());
        }
        let at = self.list.len();
        if parts.iter().any(|part| part.made_up) {
            for form in forms(&sound(&all)) {
                let same = self.by_sound.entry((form, ending.clone())).or_default();
                same.push(at);
            }
        }
        let same = self.by_letters.entry((all, ending)).or_default();
        same.push(at);
        self.list.push(Name {
            written: written.to_owned(),
            parts,
            general,
        });
    }

    /// `text` with its names written as they are spelled. The closest matches
    /// first, of those the longest, and a word belongs to one name.
    pub fn write(&self, text: &str) -> String {
        let words = words(text);
        let mut found: Vec<(f64, usize, usize, &str)> = Vec::new();
        for from in 0..words.len() {
            for count in 1..=WORDS.min(words.len() - from) {
                let phrase = part(text, words[from].0, words[from + count - 1].1);
                let phrase = bare(phrase);
                if !may_be_a_name(phrase) {
                    break;
                }
                let before = from
                    .checked_sub(1)
                    .map(|at| part(text, words[at].0, words[at].1));
                if let Some((alike, name)) = self.meant(phrase, before.unwrap_or_default()) {
                    found.push((alike, count, from, name));
                }
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        let mut taken = vec![false; words.len()];
        let mut swaps = Vec::new();
        for (_, count, from, name) in found {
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

    /// The one name that `phrase` can mean, behind the word `before`, and how alike they
    /// are.
    fn meant(&self, phrase: &str, before: &str) -> Option<(f64, &str)> {
        let other = GENERAL.iter().find(|(_, others)| others.contains(&phrase));
        if let Some((name, _)) = other {
            // Unless something of the project is called so, or it is Google's.
            let ours = self.used.iter().any(|used| used.contains(&letters(phrase)));
            return (!ours && before != "Google").then_some((1.0, *name));
        }
        let undotted = |said: &str| said.replace(" dot ", ".");
        let (stem, ending) = without_ending(phrase);
        let as_file = ending.map(|ending| (undotted(stem), ending));
        // "a file search" isn't the crate `file-search`.
        let is_common = phrase.split_whitespace().all(is_common);
        let as_other = (!is_common).then(|| (undotted(phrase), String::new()));
        let mut found: Vec<(f64, &Name)> = Vec::new();
        for (said, ending) in as_file.into_iter().chain(as_other) {
            found.extend(self.like(&said, &ending));
        }
        let best = found.iter().map(|(alike, _)| *alike).fold(0.0, f64::max);
        let mut best = found.iter().filter(|(alike, _)| *alike >= best);
        let (alike, name) = best.next()?;
        // Two that it may be, or one that it is already.
        let other = best.any(|(_, other)| other.written != name.written);
        (!other && name.written != phrase).then_some((*alike, name.written.as_str()))
    }

    /// The names with this ending that `said` may be, and how alike they are.
    fn like(&self, said: &str, ending: &str) -> Vec<(f64, &Name)> {
        let spelled = letters(said);
        let key = |form: String| (form, ending.to_owned());
        if let Some(same) = self.by_letters.get(&key(spelled.clone())) {
            let same = same.iter().map(|at| &self.list[*at]);
            // "a llama" is one, and "sonnet" is right as it is.
            let right = |name: &&Name| !(name.general && is_word(said));
            return same.filter(right).map(|name| (1.0, name)).collect();
        }
        if spelled.len() < SOUNDS_FROM {
            return Vec::new();
        }
        let known = is_word(said);
        let said: Vec<String> = said.split([' ', '-', '_', '.']).map(letters).collect();
        let near: HashSet<usize> = forms(&sound(&spelled))
            .into_iter()
            .filter_map(|form| self.by_sound.get(&key(form)))
            .flatten()
            .copied()
            .collect();
        near.into_iter()
            .map(|at| &self.list[at])
            // A word of its own: "clawed" isn't Claude.
            .filter(|name| !(name.general && known))
            .filter(|name| said_as(&said, &name.parts))
            .map(|name| {
                let all: String = name
                    .parts
                    .iter()
                    .map(|part| part.letters.as_str())
                    .collect();
                (alike(&spelled, &all), name)
            })
            .filter(|(alike, _)| *alike >= ALIKE)
            .collect()
    }
}

/// Whether the words `said` are a name's `parts`, in order: each part in one word or
/// several, the ordinary ones exactly.
fn said_as(said: &[String], parts: &[Part]) -> bool {
    // Something has to be said exactly for a made-up part to be a little different.
    let anchored = parts
        .iter()
        .any(|part| !part.made_up && part.letters.len() >= SOUNDS_FROM);
    fn fit(said: &[String], parts: &[Part], anchored: bool) -> bool {
        let Some((part, others)) = parts.split_first() else {
            return said.is_empty();
        };
        (1..=said.len().min(4)).any(|count| {
            let word = said[..count].concat();
            // A word that has its own meaning isn't a piece of a made-up one, or it would
            // be lost: "a llama" isn't Ollama, nor "while LM Studio" LM Studio.
            let words = &said[..count];
            let own = || match count {
                1 => is_common(&word),
                _ => words.iter().any(|word| is_word(word) || is_common(word)),
            };
            let same = part.letters == word
                || (part.made_up && !own() && sounds_like(&word, &part.letters, anchored));
            same && fit(&said[count..], others, anchored)
        })
    }
    fit(said, parts, anchored)
}

/// Whether `word` sounds like the made-up `part`; with something else to go by, one
/// consonant may differ, but not the first.
fn sounds_like(word: &str, part: &str, anchored: bool) -> bool {
    let (word, part) = (sound(word), sound(part));
    word == part
        || (anchored
            && part.len().min(word.len()) >= 2
            && word.chars().next() == part.chars().next()
            && forms(&word).iter().any(|form| forms(&part).contains(form)))
}

/// A sound, and it without each of its consonants.
fn forms(sound: &str) -> Vec<String> {
    let without = (0..sound.len()).map(|gone| {
        let left = sound.char_indices().filter(|(at, _)| *at != gone);
        left.map(|(_, c)| c).collect()
    });
    std::iter::once(sound.to_owned()).chain(without).collect()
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

/// Whether a name may hold `c`, as far as it can be said.
fn is_said(c: char) -> bool {
    c.is_ascii_alphanumeric() || " -_./".contains(c)
}

/// Whether `phrase` may be a name at all: words of plain letters and numbers, with
/// nothing before or between them that says otherwise. "Don't" isn't Donut, nor `.claude`
/// Claude.
fn may_be_a_name(phrase: &str) -> bool {
    !phrase.contains(". ")
        && phrase.split(' ').all(|word| {
            word.starts_with(|c: char| c.is_ascii_alphanumeric())
                && word.ends_with(|c: char| c.is_ascii_alphanumeric())
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        })
}

/// `name` as it is written where `phrase` stands. A folder's name is often a word in
/// lower case, such as "koda", and gets the capital that the phrase has.
fn in_place_of(phrase: &str, name: &str) -> String {
    let mut letters = name.chars();
    match letters.next() {
        Some(first)
            if name.chars().all(char::is_lowercase) && phrase.starts_with(char::is_uppercase) =>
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

/// The letters and digits of `text`, in lower case.
fn letters(text: &str) -> String {
    let all = text.chars().filter(char::is_ascii_alphanumeric);
    all.map(|c| c.to_ascii_lowercase()).collect()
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

/// How something with these letters sounds, roughly: its consonants, those that
/// sound alike written alike, and whether it begins with a vowel.
fn sound(letters: &str) -> String {
    let mut text = letters.to_owned();
    for (from, to) in [
        ("ph", "f"),
        ("ck", "k"),
        ("qu", "k"),
        ("q", "k"),
        ("x", "ks"),
        ("wh", "w"),
        ("gh", "g"),
        ("sh", "s"),
        ("ch", "k"),
        ("ce", "s"),
        ("ci", "s"),
        ("cy", "s"),
        ("c", "k"),
        ("z", "s"),
        ("d", "t"),
        ("v", "f"),
    ] {
        text = text.replace(from, to);
    }
    let vowel = |c: char| "aeiouy".contains(c);
    let mut heard = String::new();
    // What it begins with is heard, also a vowel, a "w" or an "h".
    if let Some(first) = text
        .chars()
        .next()
        .filter(|c| vowel(*c) || "hw".contains(*c))
    {
        heard.push(if vowel(first) { 'a' } else { first });
    }
    let mut last = None;
    for c in text.chars().filter(|c| !vowel(*c) && !"hw".contains(*c)) {
        if last != Some(c) {
            heard.push(c);
        }
        last = Some(c);
    }
    heard
}

/// How much of two strings is the same, in order, of 1: twice the letters they
/// share over all of them, as Python's `difflib` counts.
fn alike(a: &str, b: &str) -> f64 {
    fn shared(a: &[u8], b: &[u8]) -> usize {
        let (mut best, mut in_a, mut in_b) = (0, 0, 0);
        let mut before = vec![0; b.len() + 1];
        for (i, x) in a.iter().enumerate() {
            let mut now = vec![0; b.len() + 1];
            for (j, y) in b.iter().enumerate() {
                if x == y {
                    now[j + 1] = before[j] + 1;
                    if now[j + 1] > best {
                        (best, in_a, in_b) = (now[j + 1], i + 1 - now[j + 1], j + 1 - now[j + 1]);
                    }
                }
            }
            before = now;
        }
        if best == 0 {
            return 0;
        }
        best + shared(&a[..in_a], &b[..in_b]) + shared(&a[in_a + best..], &b[in_b + best..])
    }
    #[expect(clippy::cast_precision_loss, reason = "the length of a name")]
    let share = |letters: usize| letters as f64;
    2.0 * share(shared(a.as_bytes(), b.as_bytes())) / share(a.len() + b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|one| (*one).to_owned()).collect()
    }

    /// `heard` as it is written in a project with these names and files.
    fn written(own: &[&str], files: &[&str], heard: &str) -> String {
        Names::new(&list(own), &list(files)).write(heard)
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
    fn the_closest_one_is_meant() {
        // Both sound like "zipper", and one has more of its letters.
        let own = ["x", "zypr-web", "zipr-web"];
        assert_eq!(written(&own, &[], "the zippr web"), "the zipr-web");
    }

    #[test]
    fn what_the_project_calls_cloud_code_stays_that() {
        let text = "Ask Cloud Code about CloudCode and Qianwen";
        assert_eq!(in_koda(text), "Ask Claude Code about Claude Code and Qwen");
        let kept = "Ask Cloud Code about CloudCode and Qwen";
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
            ("fax", "faks"),
            ("whale", "wale"),
            ("ghost", "gost"),
            ("shell", "sell"),
            ("chord", "kord"),
            ("cell", "sell"),
            ("city", "sity"),
            ("cycle", "sykle"),
            ("coda", "koda"),
            ("zed", "sed"),
            ("code", "kote"),
            ("vim", "fim"),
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
        let told = to_expect(&own, Some("fix/login"));
        assert_eq!(
            told[WORDS_TO_EXPECT.len()..][..3],
            ["shop", "fix/login", "part-0"]
        );
        assert_eq!(told.len(), WORDS_TO_EXPECT.len() + NAMES_TO_EXPECT);
        assert_eq!(to_expect(&[], Some("main")).last().unwrap(), "main");
    }

    /// It runs again and again while someone speaks, and once while they wait.
    #[test]
    fn a_long_dictation_in_a_large_project_takes_no_time() {
        let files: Vec<String> = (0..20_000).map(|at| format!("zorb_view{at}.go")).collect();
        let names = Names::new(&list(&["zorb"]), &files);
        let text = "go and open sorb view 17 dot go in the zorp folder ".repeat(130);
        let began = std::time::Instant::now();
        let written = names.write(&text);
        let took = began.elapsed();
        assert_eq!(written.matches("zorb_view17.go").count(), 130);
        // In a debug build, beside other tests: a hundredth of what it took once.
        assert!(took < std::time::Duration::from_secs(4), "{took:?}");
    }
}
