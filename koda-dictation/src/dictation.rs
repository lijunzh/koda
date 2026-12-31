//! From sound to text while someone speaks, whatever turns one into the other
//! ([`Recognizer`]).
//!
//! Whisper reads up to half a minute at once and writes all of it anew each
//! time. So what was said is read again and again while more comes: the words
//! that two readings agree on are settled, and the rest is a guess. The text
//! at the end is one more reading of the whole, not the pieces put together.
//! What gets longer than Whisper reads at once is cut where the speaker paused,
//! and the part before the cut is read a last time and kept.

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::names::{Names, to_expect};

/// Samples in a second.
pub const RATE: usize = 16_000;
/// The most it reads at once: Whisper's half minute, less some room.
const LONGEST: usize = 28 * RATE;
/// How early in that a pause may be to cut there.
const SHORTEST: usize = 8 * RATE;
/// How long a pause has to be to cut there.
const PAUSE: usize = RATE * 3 / 10;
/// How much more has to be heard before it is read again.
const STEP: usize = RATE * 7 / 10;
/// The longest dictation: a little over what the app allows.
pub const LIMIT: usize = 11 * 60 * RATE;

/// What turns sound into text.
pub trait Recognizer {
    /// The text of `sound`, in which `words` may be said; empty where nobody
    /// speaks. `None` when `stop` was set or it couldn't be read.
    fn read(&mut self, sound: &[f32], words: &[String], stop: &AtomicBool) -> Option<String>;
    /// Where someone speaks in `sound`, in samples, in order. `None` when it couldn't
    /// be told, which isn't silence.
    fn speech(&mut self, sound: &[f32]) -> Option<Vec<(usize, usize)>>;
}

/// One dictation.
#[derive(Debug, Default)]
pub struct Dictation {
    /// What Whisper is told to expect, and the names it may write otherwise.
    words: Vec<String>,
    names: Names,
    sound: Vec<f32>,
    /// The text of `sound[..kept]`, read for the last time.
    before: String,
    kept: usize,
    /// The words since then that two readings agreed on.
    settled: Vec<String>,
    /// All the words of the last reading since then.
    last: Vec<String>,
    /// How much of `sound` the last reading had, and how long it took.
    read_to: usize,
    took: Duration,
    read_at: Option<Instant>,
}

impl Dictation {
    /// Of what may be said in a project with these names of its own, this one in Koda,
    /// branch and files.
    pub fn new(
        own: &[String],
        in_koda: Option<&str>,
        branch: Option<&str>,
        files: &[String],
    ) -> Self {
        Self {
            words: to_expect(own, in_koda, branch),
            names: Names::new(own, in_koda, files),
            ..Self::default()
        }
    }

    /// More was heard. What is over the limit is left out.
    pub fn hear(&mut self, sound: &[f32]) {
        let room = LIMIT.saturating_sub(self.sound.len());
        self.sound
            .extend_from_slice(&sound[..sound.len().min(room)]);
    }

    /// Whether enough more was heard to read it again. The recognizer rests
    /// as long as it last took, for whatever else uses the GPU.
    pub fn due(&self, now: Instant) -> bool {
        self.sound.len() >= self.read_to + STEP
            && self
                .read_at
                .is_none_or(|at| now.duration_since(at) >= self.took)
    }

    /// Read what is there while more comes: the settled words and the guess,
    /// `None` when there is nothing new to say.
    pub fn listen(
        &mut self,
        by: &mut impl Recognizer,
        stop: &AtomicBool,
    ) -> Option<(String, String)> {
        let began = Instant::now();
        self.read_to = self.sound.len();
        let told = self.read_on(by, stop);
        self.took = began.elapsed();
        self.read_at = Some(Instant::now());
        told.then(|| self.so_far())
    }

    fn read_on(&mut self, by: &mut impl Recognizer, stop: &AtomicBool) -> bool {
        if !self.keep_the_long_part(by, stop) {
            return false;
        }
        let Some(text) = by.read(&self.sound[self.kept..], &self.words, stop) else {
            return false;
        };
        let new: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        let agreed = new
            .iter()
            .zip(&self.last)
            .take_while(|(a, b)| sounds(a) == sounds(b))
            .count();
        // A settled word stays as it is.
        let more = agreed > self.settled.len();
        if more {
            self.settled
                .extend_from_slice(&new[self.settled.len()..agreed]);
        }
        let changed = new != self.last;
        self.last = new;
        more || changed
    }

    /// Everything was said: the whole text. `None` when it couldn't be read.
    pub fn finish(&mut self, by: &mut impl Recognizer, stop: &AtomicBool) -> Option<String> {
        while self.sound.len() - self.kept > LONGEST {
            if !self.keep_the_long_part(by, stop) {
                return None;
            }
        }
        let rest = by.read(&self.sound[self.kept..], &self.words, stop)?;
        Some(self.names.write(&joined(&self.before, &rest)))
    }

    /// Where more is there than is read at once, the part before a pause is
    /// read for the last time. Whether all went well.
    fn keep_the_long_part(&mut self, by: &mut impl Recognizer, stop: &AtomicBool) -> bool {
        if self.sound.len() - self.kept <= LONGEST {
            return true;
        }
        let window = &self.sound[self.kept..self.kept + LONGEST];
        let Some(speech) = by.speech(window) else {
            return false;
        };
        let cut = pause_in(window, &speech);
        let Some(text) = by.read(&window[..cut], &self.words, stop) else {
            return false;
        };
        self.before = joined(&self.before, &text);
        self.kept += cut;
        self.settled.clear();
        self.last.clear();
        true
    }

    fn so_far(&self) -> (String, String) {
        let guess = self.last.get(self.settled.len()..).unwrap_or_default();
        let settled = joined(&self.before, &self.settled.join(" "));
        (
            self.names.write(&settled),
            self.names.write(&guess.join(" ")),
        )
    }
}

/// The parts of `sound` in which someone speaks, as whisper.cpp's own programs
/// put them together: each but the last goes on a tenth of a second longer, and a
/// tenth of silence stands between two.
pub fn only_speech(sound: &[f32], speech: &[(usize, usize)]) -> Vec<f32> {
    const TENTH: usize = RATE / 10;
    let mut all = Vec::with_capacity(sound.len());
    for (at, (from, to)) in speech.iter().enumerate() {
        let more = if at + 1 < speech.len() { TENTH } else { 0 };
        if at > 0 {
            all.resize(all.len() + TENTH, 0.0);
        }
        let to = (to + more).min(sound.len());
        all.extend_from_slice(sound.get(*from..to).unwrap_or_default());
    }
    all
}

/// Where to cut `window`: in the middle of its last pause, or where it is
/// quietest when the speaker made none.
fn pause_in(window: &[f32], speech: &[(usize, usize)]) -> usize {
    let after_last = speech.last().map(|last| (last.1, window.len()));
    let between = speech.windows(2).map(|two| (two[0].1, two[1].0));
    between
        .chain(after_last)
        .filter(|(from, to)| *from >= SHORTEST && to.saturating_sub(*from) >= PAUSE)
        .map(|(from, to)| usize::midpoint(from, to))
        .next_back()
        .unwrap_or_else(|| quietest(window))
}

/// The middle of the quietest third of a second in the last ten.
fn quietest(window: &[f32]) -> usize {
    let from = window.len().saturating_sub(10 * RATE);
    let loudness = |piece: &[f32; PAUSE]| piece.iter().map(|one| one * one).sum::<f32>();
    let (at, _) = window[from..]
        .as_chunks()
        .0
        .iter()
        .map(loudness)
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or_default();
    from + at * PAUSE + PAUSE / 2
}

/// A word without its case and marks, which the next reading may change.
fn sounds(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn joined(before: &str, after: &str) -> String {
    let (before, after) = (before.trim(), after.trim());
    let space = if before.is_empty() || after.is_empty() {
        ""
    } else {
        " "
    };
    format!("{before}{space}{after}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Reads what it is told to, and keeps how long each sound was.
    #[derive(Default)]
    struct Script {
        texts: VecDeque<Option<&'static str>>,
        speech: Option<Vec<(usize, usize)>>,
        asked: Vec<usize>,
    }

    impl Recognizer for Script {
        fn read(&mut self, sound: &[f32], _: &[String], _: &AtomicBool) -> Option<String> {
            self.asked.push(sound.len());
            self.texts
                .pop_front()
                .expect("a reading too many")
                .map(str::to_owned)
        }
        fn speech(&mut self, _: &[f32]) -> Option<Vec<(usize, usize)>> {
            self.speech.clone()
        }
    }

    fn script(texts: &[Option<&'static str>]) -> Script {
        Script {
            texts: texts.iter().copied().collect(),
            speech: Some(Vec::new()),
            asked: Vec::new(),
        }
    }

    fn heard(seconds: usize) -> Dictation {
        let mut one = Dictation::new(&[], None, None, &[]);
        one.hear(&vec![0.1; seconds * RATE]);
        one
    }

    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_word_is_settled_once_two_readings_agree_and_then_stays() {
        let mut by = script(&[
            Some("Open the"),
            Some("open the vial"),
            Some("Open the file and"),
            Some("Often the file and check"),
        ]);
        let mut one = heard(2);
        let mut told = || one.listen(&mut by, &GO).unwrap();
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(told(), pair("", "Open the"));
        assert_eq!(told(), pair("open the", "vial"));
        assert_eq!(told(), pair("open the", "file and"));
        // The first word was settled: only what comes after it changes.
        assert_eq!(told(), pair("open the", "file and check"));
    }

    #[test]
    fn says_nothing_when_a_reading_is_stopped_or_brings_nothing_new() {
        let mut by = script(&[Some("Open"), None, Some("Open"), Some("Open")]);
        let mut one = heard(1);
        assert!(one.listen(&mut by, &GO).is_some());
        assert_eq!(one.listen(&mut by, &GO), None, "stopped");
        let settled = Some(("Open".to_owned(), String::new()));
        assert_eq!(
            one.listen(&mut by, &GO),
            settled,
            "the same, so it is settled"
        );
        assert_eq!(one.listen(&mut by, &GO), None, "nothing new");
    }

    #[test]
    fn the_text_at_the_end_is_a_reading_of_the_whole() {
        let mut by = script(&[Some("Often the vial"), Some("Open the file.")]);
        let mut one = heard(3);
        one.listen(&mut by, &GO);
        assert_eq!(one.finish(&mut by, &GO).as_deref(), Some("Open the file."));
        assert_eq!(by.asked, [3 * RATE, 3 * RATE]);
        assert_eq!(heard(1).finish(&mut script(&[None]), &GO), None);
    }

    #[test]
    fn a_long_one_is_cut_in_its_last_pause_and_nothing_is_lost() {
        let mut by = script(&[Some("First part."), Some("Second"), Some("Second part.")]);
        // Speech from the start, with pauses at 5 (too early), 12 and 20 seconds.
        by.speech = Some(vec![
            (0, 5 * RATE),
            (6 * RATE, 12 * RATE),
            (13 * RATE, 20 * RATE),
            (21 * RATE, 28 * RATE),
        ]);
        let mut one = heard(30);
        // Words of before the cut, which mustn't come again after it.
        one.settled = vec!["First".into()];
        one.last = vec!["Second".into(), "part".into()];
        let (settled, guess) = one.listen(&mut by, &GO).unwrap();
        assert_eq!((&*settled, &*guess), ("First part.", "Second"));
        assert_eq!(
            one.finish(&mut by, &GO).as_deref(),
            Some("First part. Second part.")
        );
        let cut = 20 * RATE + RATE / 2;
        assert_eq!(by.asked, [cut, 30 * RATE - cut, 30 * RATE - cut]);
    }

    #[test]
    fn whisper_gets_the_speech_alone() {
        let sound: Vec<f32> = (0..5 * RATE).map(|at| (at / RATE + 1) as f32).collect();
        let kept = only_speech(&sound, &[(RATE, 2 * RATE), (3 * RATE, 5 * RATE)]);
        let tenth = RATE / 10;
        assert_eq!(kept.len(), 3 * RATE + 2 * tenth);
        assert!(kept[..RATE].iter().all(|one| *one == 2.0), "the first part");
        assert!(
            kept[RATE..RATE + tenth].iter().all(|one| *one == 3.0),
            "a tenth more"
        );
        assert!(
            kept[RATE + tenth..RATE + 2 * tenth]
                .iter()
                .all(|one| *one == 0.0),
            "silence"
        );
        assert_eq!(kept[RATE + 2 * tenth], 4.0, "the second part");
        assert!(only_speech(&sound, &[]).is_empty(), "nobody speaks");
        // A detector that says more than there is.
        assert_eq!(only_speech(&sound, &[(4 * RATE, 9 * RATE)]).len(), RATE);
        assert!(only_speech(&sound, &[(9 * RATE, 9 * RATE + 1)]).is_empty());
    }

    #[test]
    fn without_a_pause_it_is_cut_where_it_is_quietest() {
        let mut window = vec![0.5; LONGEST];
        let quiet = LONGEST - 3 * RATE;
        window[quiet..quiet + RATE].fill(0.01);
        let cut = pause_in(&window, &[(0, LONGEST)]);
        assert!((quiet..quiet + RATE).contains(&cut), "cut at {cut}");
    }

    #[test]
    fn minutes_that_came_at_once_are_all_read() {
        let mut by = script(&[Some("One."), Some("Two."), Some("Three."), Some("Four.")]);
        let mut one = heard(70);
        assert_eq!(
            one.finish(&mut by, &GO).as_deref(),
            Some("One. Two. Three. Four.")
        );
        assert_eq!(by.asked.iter().sum::<usize>(), 70 * RATE);
        assert!(by.asked.iter().all(|asked| *asked <= LONGEST));
    }

    #[test]
    fn a_name_of_the_project_is_spelled_as_it_is() {
        let mut by = script(&[
            Some("Run the coder server"),
            Some("Run the coder server tests."),
        ]);
        let mut one = Dictation::new(&["koda".into(), "koda-server".into()], None, None, &[]);
        one.hear(&vec![0.1; RATE]);
        let (_, guess) = one.listen(&mut by, &GO).unwrap();
        assert_eq!(guess, "Run the koda-server");
        let text = one.finish(&mut by, &GO);
        assert_eq!(text.as_deref(), Some("Run the koda-server tests."));
    }

    #[test]
    fn where_speech_cant_be_told_from_silence_nothing_is_dropped_as_silence() {
        let mut by = script(&[]);
        by.speech = None;
        assert_eq!(heard(30).finish(&mut by, &GO), None);
    }

    #[test]
    fn it_takes_no_more_than_its_limit() {
        let mut one = heard(0);
        one.hear(&vec![0.0; LIMIT + RATE]);
        one.hear(&[0.0; RATE]);
        assert_eq!(one.sound.len(), LIMIT);
    }

    #[test]
    fn it_reads_again_after_more_was_heard_and_a_rest() {
        let mut one = heard(1);
        let now = Instant::now();
        assert!(one.due(now));
        one.read_to = one.sound.len();
        assert!(!one.due(now), "nothing more was heard");
        one.hear(&[0.0; RATE]);
        one.took = Duration::from_secs(2);
        one.read_at = Some(now);
        assert!(!one.due(now + Duration::from_secs(1)), "it rests");
        assert!(one.due(now + Duration::from_secs(2)));
    }
}
