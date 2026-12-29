//! Names written as they are spelled. A recognizer writes a name it doesn't
//! know as words that sound like it: "coder server" for `koda-server`. Here a
//! phrase is replaced by a name of the project that sounds the same and is
//! spelled alike, in plain code.
//!
//! It must not touch ordinary words, so a phrase of common words alone
//! (`common_words.txt`) stays as it is, whatever it sounds like: in a project
//! with a crate named `file-search`, "a file search" is still one. Only a
//! file's name with its ending ("main dot rs") may be made of such words.

use std::collections::HashSet;
use std::sync::LazyLock;

/// The words used most in the documentation of open-source projects, terms and
/// abbreviations included, in lower case.
static COMMON: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| include_str!("common_words.txt").lines().collect());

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
pub fn to_expect(own: &[String]) -> Vec<String> {
    let own = own
        .iter()
        .filter(|name| !name.is_empty() && name.chars().count() <= LONGEST_TO_EXPECT)
        .take(NAMES_TO_EXPECT);
    let general = WORDS_TO_EXPECT.iter().copied().map(str::to_owned);
    general.chain(own.cloned()).collect()
}

/// The most words a name is looked for in.
const WORDS: usize = 6;
/// How alike the letters of a phrase and of a name have to be, of 1.
const ALIKE: f64 = 0.75;
/// A name or a phrase with fewer letters than this has too little sound to go by:
/// "LLM" isn't Llama, nor "ops" Opus.
const SOUNDS_FROM: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    General,
    /// The project's, its branch's or its parts'.
    Own,
    /// A file's.
    File,
}

#[derive(Debug)]
struct Name {
    written: String,
    /// Its letters, a file's without those of its ending.
    letters: String,
    /// The letters of a file's ending.
    ending: String,
    sound: String,
    kind: Kind,
}

/// The names to look for in a dictation.
#[derive(Debug, Default)]
pub struct Names {
    list: Vec<Name>,
    /// How else recognizers write the general ones: that, and the name.
    others: Vec<(&'static str, &'static str)>,
    /// The letters of what is called something in the project.
    used: Vec<String>,
}

impl Names {
    /// The general names, and those of a project: `own` are its name, its
    /// branch's and its parts', `files` its files' without their folders.
    pub fn new(own: &[String], files: &[String]) -> Self {
        let used: Vec<String> = own.iter().chain(files).map(|name| letters(name)).collect();
        let others = GENERAL
            .iter()
            .flat_map(|(name, others)| others.iter().map(move |other| (*other, *name)))
            .collect();
        let general = GENERAL.iter().map(|(name, _)| (*name, "", Kind::General));
        // A name that is a common word is written right as it is.
        let own = own
            .iter()
            .filter(|name| !is_common(name) && letters(name).len() >= SOUNDS_FROM)
            .map(|name| (name.as_str(), "", Kind::Own));
        let files = files.iter().filter_map(|name| {
            let (stem, ending) = name.rsplit_once('.')?;
            (!stem.is_empty()).then_some((name.as_str(), ending, Kind::File))
        });
        let mut seen = HashSet::new();
        let all = own
            .chain(general)
            .chain(files)
            .filter_map(|(written, ending, kind)| {
                let letters = letters(written.strip_suffix(ending).unwrap_or(written));
                let ending = ending.to_ascii_lowercase();
                let new = !letters.is_empty() && seen.insert((letters.clone(), ending.clone()));
                new.then(|| Name {
                    written: written.to_owned(),
                    sound: sound(&letters),
                    letters,
                    ending,
                    kind,
                })
            });
        Self {
            list: all.collect(),
            others,
            used,
        }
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
                if goes_on(phrase) {
                    break;
                }
                for (alike, name) in self.like(phrase) {
                    found.push((alike, count, from, name));
                }
            }
        }
        found.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then(b.1.cmp(&a.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(b.3))
        });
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

    /// The names that `phrase` may be, and how alike they are.
    fn like<'a>(&'a self, phrase: &str) -> Vec<(f64, &'a str)> {
        if letters(phrase).is_empty() {
            return Vec::new();
        }
        let of = |part: &str| {
            let spelled = letters(part);
            (sound(&spelled), spelled)
        };
        // "Cloud Code" is Claude Code, unless something of the project is called so.
        let whole = of(phrase);
        let ours = || self.used.iter().any(|name| name.contains(&whole.1));
        let other = self.others.iter().find(|(other, _)| *other == phrase);
        let other = other.filter(|_| !ours()).map(|(_, name)| (1.0, *name));
        let common = phrase.split_whitespace().all(is_common);
        let known = is_word(phrase);
        let like = self.list.iter().filter_map(|name| {
            let stem;
            let (heard, spelled) = if name.kind == Kind::File {
                stem = of(without_ending(phrase, &name.ending)?);
                &stem
            } else {
                &whole
            };
            let same = name.letters == *spelled;
            match name.kind {
                Kind::File => {}
                // "a file search" isn't the crate `file-search`.
                _ if common => return None,
                // A word of its own: "Sonic" isn't Sonnet.
                Kind::General if known && !same => return None,
                _ => {}
            }
            if same {
                return Some((1.0, name.written.as_str()));
            }
            let (long, short) = (name.letters.len(), spelled.len());
            // "agent" isn't `agent_ui`, though its sound has no more to it.
            if long.min(short) < SOUNDS_FROM
                || long.abs_diff(short) > 1 + long / 10
                || !near(heard, &name.sound)
            {
                return None;
            }
            let alike = alike(spelled, &name.letters);
            let ours = || name.kind == Kind::General && ours();
            (alike >= ALIKE && !ours()).then_some((alike, name.written.as_str()))
        });
        other.into_iter().chain(like).collect()
    }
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

/// Whether a mark in `phrase` ends something: no name goes on past it.
fn goes_on(phrase: &str) -> bool {
    phrase.contains([',', ';', ':', '?', '!', '(', ')', '"', '“', '”']) || phrase.contains(". ")
}

/// Whether `name` is one word, and a common one or in the dictionary.
fn is_word(name: &str) -> bool {
    name.chars().all(char::is_alphabetic)
        && (is_common(name) || DICTIONARY.contains(&name.to_lowercase()))
}

fn is_common(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    // "a", "I", a number.
    word.chars().count() < 2
        || word.chars().all(|c| c.is_ascii_digit())
        || COMMON.contains(word.to_lowercase().as_str())
}

/// The letters and digits of `text`, without a "dot" that is said.
fn letters(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| !word.eq_ignore_ascii_case("dot"))
        .flat_map(str::chars)
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// `phrase` without the ending of a file's name, if it says one: "main dot rs",
/// "main.rs", "main rs" or "main R S", and not "mainrs".
fn without_ending<'a>(phrase: &'a str, ending: &str) -> Option<&'a str> {
    let mut left = ending.chars().rev().peekable();
    let mut rest = phrase.char_indices().rev();
    while let Some(next) = left.peek() {
        match rest.next()?.1 {
            c if c.eq_ignore_ascii_case(next) => drop(left.next()),
            c if c.is_whitespace() => {}
            _ => return None,
        }
    }
    let (at, c) = rest.next()?;
    (c == '.' || c.is_whitespace()).then(|| part(phrase, 0, at))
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
    if text.starts_with(vowel) {
        heard.push('a');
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

/// Whether two sounds are the same, or differ in one place of many.
fn near(a: &str, b: &str) -> bool {
    a == b
        || (a.len().min(b.len()) >= 6 && a.len().abs_diff(b.len()) <= 1 && {
            let (a, b) = (a.as_bytes(), b.as_bytes());
            let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
            let (a, b) = (&a[same..], &b[same..]);
            let end = a
                .iter()
                .rev()
                .zip(b.iter().rev())
                .take_while(|(x, y)| x == y)
                .count();
            a.len().max(b.len()) - end <= 1
        })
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

    fn koda() -> Names {
        let list = |names: &[&str]| {
            names
                .iter()
                .map(|one| (*one).to_owned())
                .collect::<Vec<_>>()
        };
        let own = [
            "Koda",
            "koda-server",
            "koda-tui",
            "file-search",
            "notes",
            "agent_ui",
        ];
        let files = [
            "main.rs",
            "RequestCards.tsx",
            "config.toml",
            "Pane.tsx",
            "Makefile",
        ];
        Names::new(&list(&own), &list(&files))
    }

    #[test]
    fn names_that_sound_the_same_are_written_as_they_are_spelled() {
        for (heard, written) in [
            (
                "In coda, run the coder server tests.",
                "In Koda, run the koda-server tests.",
            ),
            ("Fix the koda T U I first", "Fix the koda-tui first"),
            (
                "open request cards dot tsx, then stop",
                "open RequestCards.tsx, then stop",
            ),
            ("open main R S.", "open main.rs."),
            (
                "Is config.tumble right, or config dot toml?",
                "Is config.tumble right, or config.toml?",
            ),
            ("Ask Claud Code and Quen.", "Ask Claude Code and Qwen."),
            (
                "Compare Qianwen with Cloud Code",
                "Compare Qwen with Claude Code",
            ),
            ("Use lm studio", "Use LM Studio"),
            ("Is it coda's?", "Is it Koda's?"),
        ] {
            assert_eq!(koda().write(heard), written);
        }
    }

    #[test]
    fn ordinary_words_stay_as_they_are() {
        for text in [
            // Common words that sound like a name, or are one.
            "Do a file search in the nodes and note the code.",
            "The cloud code runs in the cloud.",
            "Ask the main agent about the panel and the tests.",
            // Too short to go by their sound.
            "The LLM and the ops team",
            // A word of its own.
            "Play the sonic codecs",
            // An ending alone isn't a file.
            "Use JSX and TSX, and TOML",
            "maintrs",
            // Two names' sounds over a mark are none.
            "coder, server",
            "",
            " ,. ",
            "Größe – naïve “café” 日本語",
        ] {
            assert_eq!(koda().write(text), text);
        }
    }

    #[test]
    fn what_the_project_calls_cloud_code_stays_that() {
        let text = "Ask Cloud Code about CloudCode and Qianwen";
        let own = |name: &str| Names::new(&[name.to_owned()], &[]);
        assert_eq!(
            own("koda").write(text),
            "Ask Claude Code about Claude Code and Qwen"
        );
        // The project, its branch or a file: only the other name is still ours.
        let kept = "Ask Cloud Code about CloudCode and Qwen";
        for name in ["cloud-code", "fix/cloud-code-login", "CloudCode"] {
            assert_eq!(
                own(name).write(&kept.replace("CloudCode", "")),
                kept.replace("CloudCode", ""),
                "{name}"
            );
        }
        let files = Names::new(&[], &["cloud_code.ts".into()]);
        assert_eq!(files.write(text), kept);
    }

    #[test]
    fn a_name_in_lower_case_gets_the_capital_that_the_sentence_has() {
        let names = Names::new(&["koda".into(), "koda-core".into()], &[]);
        for (heard, written) in [
            ("Koda is slow.", "Koda is slow."),
            (
                "Coda is slow, and coda core too",
                "Koda is slow, and koda-core too",
            ),
            ("Is coda slow?", "Is koda slow?"),
            ("Coda core is slow", "koda-core is slow"),
        ] {
            assert_eq!(names.write(heard), written);
        }
    }

    #[test]
    fn a_word_belongs_to_the_closest_name() {
        let own = ["koda", "koda-core", "koda-core-tests"].map(str::to_owned);
        let names = Names::new(&own, &[]);
        assert_eq!(names.write("koda core tests"), "koda-core-tests");
        assert_eq!(names.write("koda core and koda"), "koda-core and koda");
    }

    #[test]
    fn whisper_is_told_the_first_names_that_are_short_enough() {
        let mut own = vec![String::new(), "x".repeat(LONGEST_TO_EXPECT + 1)];
        own.extend((0..20).map(|at| format!("part-{at}")));
        let told = to_expect(&own);
        assert_eq!(told[WORDS_TO_EXPECT.len()], "part-0");
        assert_eq!(told.len(), WORDS_TO_EXPECT.len() + NAMES_TO_EXPECT);
    }
}
