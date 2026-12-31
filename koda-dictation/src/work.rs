//! Who is served when: the lines come in on one thread, and the recognizer
//! works on another, for one dictation at a time.

use std::collections::BTreeMap;
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::dictation::{Dictation, Recognizer};
use crate::lines::{Said, Told, samples};

/// How long to wait for a line before looking whether a dictation is due.
const LOOK: Duration = Duration::from_millis(50);

/// The reading under way, and how it is told to stop.
#[derive(Debug, Default)]
pub struct Under {
    /// The dictation, and whether it is its last reading.
    way: Mutex<Option<(u64, bool)>>,
    stop: AtomicBool,
}

impl Under {
    fn begin(&self, id: u64, last: bool) {
        let mut way = self.way.lock().unwrap_or_else(PoisonError::into_inner);
        *way = Some((id, last));
        self.stop.store(false, Ordering::Relaxed);
    }

    fn end(&self) {
        *self.way.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Stop the reading under way if `told` makes it useless: its dictation is
    /// cancelled, or some dictation's last words are waited for and this is only a
    /// look at what was said so far.
    fn hear(&self, told: &Told) {
        let way = self.way.lock().unwrap_or_else(PoisonError::into_inner);
        let useless = match (told, *way) {
            (Told::Cancel { id }, Some((under, _))) => *id == under,
            (Told::Finish { .. }, Some((_, last))) => !last,
            _ => false,
        };
        if useless {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

/// Pass the lines of `from` on until it ends. A line that isn't one of ours is
/// left out.
pub fn listen(from: impl BufRead, to: &Sender<Told>, under: &Under) {
    for line in from.split(b'\n').map_while(Result::ok) {
        let Ok(told) = serde_json::from_slice::<Told>(&line) else {
            continue;
        };
        // Passed on first: once a reading stops, what stopped it is there.
        let useless = match &told {
            Told::Cancel { id } => Some(Told::Cancel { id: *id }),
            Told::Finish { id } => Some(Told::Finish { id: *id }),
            _ => None,
        };
        if to.send(told).is_err() {
            return;
        }
        if let Some(told) = useless {
            under.hear(&told);
        }
    }
}

struct Open {
    dictation: Dictation,
    finished: bool,
}

/// Serve what `from` tells until nobody can tell any more.
pub fn serve(
    by: &mut impl Recognizer,
    from: &Receiver<Told>,
    under: &Under,
    mut say: impl FnMut(Said),
) {
    let mut open: BTreeMap<u64, Open> = BTreeMap::new();
    loop {
        // All that was told by now, before the next reading.
        loop {
            let told = match open.is_empty() {
                true => from.recv().map_err(|_| RecvTimeoutError::Disconnected),
                false => from.recv_timeout(Duration::ZERO),
            };
            match told {
                Ok(told) => take(&mut open, told),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        // Last words first, since someone waits for them.
        let next = open.iter().find(|(_, one)| one.finished).or_else(|| {
            let now = Instant::now();
            open.iter().find(|(_, one)| one.dictation.due(now))
        });
        let Some((&id, _)) = next else {
            match from.recv_timeout(LOOK) {
                Ok(told) => take(&mut open, told),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            continue;
        };
        let Some(one) = open.get_mut(&id) else {
            continue;
        };
        under.begin(id, one.finished);
        // Told between the last look at the lines and now, it found no reading to
        // stop.
        if let Ok(told) = from.try_recv() {
            under.end();
            take(&mut open, told);
            continue;
        }
        let said = if one.finished {
            Some(match one.dictation.finish(by, &under.stop) {
                Some(text) => Said::Final { id, text },
                None => Said::Error { id },
            })
        } else {
            one.dictation
                .listen(by, &under.stop)
                .map(|(settled, guess)| Said::Partial { id, settled, guess })
        };
        under.end();
        // What was told meanwhile counts first: of a cancelled one, nothing is said.
        while let Ok(told) = from.try_recv() {
            take(&mut open, told);
        }
        if let Some(said) = said
            && open.contains_key(&id)
        {
            if !matches!(said, Said::Partial { .. }) {
                open.remove(&id);
            }
            say(said);
        }
    }
}

fn take(open: &mut BTreeMap<u64, Open>, told: Told) {
    match told {
        Told::Start {
            id,
            names,
            project,
            branch,
            files,
        } => {
            open.insert(
                id,
                Open {
                    dictation: Dictation::new(
                        &names,
                        project.as_deref(),
                        branch.as_deref(),
                        &files,
                    ),
                    finished: false,
                },
            );
        }
        Told::Audio { id, pcm } => {
            if let Some(one) = open.get_mut(&id).filter(|one| !one.finished)
                && let Some(sound) = samples(&pcm)
            {
                one.dictation.hear(&sound);
            }
        }
        Told::Finish { id } => {
            if let Some(one) = open.get_mut(&id) {
                one.finished = true;
            }
        }
        Told::Cancel { id } => {
            open.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::RATE;
    use base64::Engine as _;
    use std::sync::mpsc::{channel, sync_channel};

    /// Says how much it was given, once `gate` lets it; stopped, it gives up.
    struct Counts {
        gate: Receiver<()>,
        begun: Sender<usize>,
    }

    impl Recognizer for Counts {
        fn read(&mut self, sound: &[f32], _: &[String], stop: &AtomicBool) -> Option<String> {
            let _ = self.begun.send(sound.len());
            loop {
                if stop.load(Ordering::Relaxed) {
                    return None;
                }
                match self.gate.recv_timeout(Duration::from_millis(2)) {
                    Ok(()) => return Some(format!("{} seconds", sound.len() / RATE)),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return None,
                }
            }
        }
        fn speech(&mut self, _: &[f32]) -> Option<Vec<(usize, usize)>> {
            Some(Vec::new())
        }
    }

    /// Says which words it was told to expect, and how much it was given.
    struct Words;

    impl Recognizer for Words {
        fn read(&mut self, sound: &[f32], words: &[String], _: &AtomicBool) -> Option<String> {
            let own = words.last().map_or("", String::as_str);
            Some(format!("{own} for {} seconds", sound.len() / RATE))
        }
        fn speech(&mut self, _: &[f32]) -> Option<Vec<(usize, usize)>> {
            Some(Vec::new())
        }
    }

    const LONG: Duration = Duration::from_secs(30);

    struct Program {
        tell: std::io::PipeWriter,
        said: Receiver<Said>,
        begun: Receiver<usize>,
        gate: std::sync::mpsc::SyncSender<()>,
    }

    impl Program {
        fn tell(&mut self, line: &str) {
            use std::io::Write as _;
            writeln!(self.tell, "{line}").unwrap();
        }
        fn speak(&mut self, id: u64, seconds: usize) {
            let pcm = base64::prelude::BASE64_STANDARD.encode(vec![1; seconds * RATE * 2]);
            self.tell(&format!(r#"{{"type":"audio","id":{id},"pcm":"{pcm}"}}"#));
        }
    }

    /// The program with [`Counts`] for its recognizer.
    fn program() -> Program {
        let (from, tell) = std::io::pipe().unwrap();
        let (say, said) = channel();
        let (begin, begun) = channel();
        let (gate, open) = sync_channel(100);
        std::thread::spawn(move || {
            let (to, lines) = channel();
            let under = Under::default();
            let mut by = Counts {
                gate: open,
                begun: begin,
            };
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    listen(std::io::BufReader::new(from), &to, &under);
                    drop(to);
                });
                serve(&mut by, &lines, &under, |one| say.send(one).unwrap_or(()));
            });
        });
        Program {
            tell,
            said,
            begun,
            gate,
        }
    }

    #[test]
    fn says_the_words_so_far_and_then_the_whole_text() {
        let mut to = program();
        to.tell(r#"{"type":"start","id":1,"names":["Koda"]}"#);
        to.tell("not a line of ours");
        std::io::Write::write_all(&mut to.tell, b"\xff not even text\n").unwrap();
        to.speak(1, 2);
        to.begun.recv_timeout(LONG).unwrap();
        to.gate.send(()).unwrap();
        assert_eq!(
            to.said.recv_timeout(LONG).unwrap(),
            Said::Partial {
                id: 1,
                settled: String::new(),
                guess: "2 seconds".into()
            }
        );
        to.tell(r#"{"type":"finish","id":1}"#);
        to.begun.recv_timeout(LONG).unwrap();
        to.gate.send(()).unwrap();
        let text = "2 seconds".into();
        assert_eq!(
            to.said.recv_timeout(LONG).unwrap(),
            Said::Final { id: 1, text }
        );
    }

    #[test]
    fn the_last_words_dont_wait_for_a_look_at_what_was_said_so_far() {
        let mut to = program();
        to.tell(r#"{"type":"start","id":1}"#);
        to.speak(1, 1);
        // This look never ends by itself: nobody opens the gate for it.
        assert_eq!(to.begun.recv_timeout(LONG).unwrap(), RATE);
        to.speak(1, 2);
        to.tell(r#"{"type":"finish","id":1}"#);
        assert_eq!(to.begun.recv_timeout(LONG).unwrap(), 3 * RATE);
        to.gate.send(()).unwrap();
        let text = "3 seconds".into();
        assert_eq!(
            to.said.recv_timeout(LONG).unwrap(),
            Said::Final { id: 1, text }
        );
    }

    #[test]
    fn a_reading_is_stopped_only_when_it_is_useless() {
        let (cancel, finish) = (|id| Told::Cancel { id }, |id| Told::Finish { id });
        let (look, last) = (Some((1, false)), Some((1, true)));
        for (under_way, told, stops) in [
            (look, cancel(1), true),
            (look, cancel(2), false),
            (look, finish(1), true),
            // Another's last words are waited for, and this is only a look.
            (look, finish(2), true),
            (last, cancel(1), true),
            (last, cancel(2), false),
            // Its own last words would be lost.
            (last, finish(2), false),
            (None, finish(1), false),
        ] {
            let under = Under::default();
            if let Some((id, last)) = under_way {
                under.begin(id, last);
            }
            under.hear(&told);
            assert_eq!(
                under.stop.load(Ordering::Relaxed),
                stops,
                "{told:?} during {under_way:?}"
            );
        }
    }

    #[test]
    fn those_that_are_over_come_first_and_hold_what_was_said_until_then() {
        let (to, from) = channel();
        let pcm =
            |seconds: usize| base64::prelude::BASE64_STANDARD.encode(vec![1; seconds * RATE * 2]);
        for id in 1..=3 {
            to.send(Told::Start {
                id,
                names: vec![format!("name {id}")],
                project: None,
                branch: None,
                files: Vec::new(),
            })
            .unwrap();
            to.send(Told::Audio { id, pcm: pcm(1) }).unwrap();
        }
        to.send(Told::Finish { id: 2 }).unwrap();
        to.send(Told::Audio { id: 2, pcm: pcm(5) }).unwrap();
        to.send(Told::Finish { id: 3 }).unwrap();
        // All that was told before the first reading.
        let (say, said) = channel();
        std::thread::spawn(move || {
            serve(&mut Words, &from, &Under::default(), |one| {
                say.send(one).unwrap_or(())
            });
        });
        let of = |id: u64| format!("name {id} for 1 seconds");
        let got: Vec<Said> = (0..3).map(|_| said.recv_timeout(LONG).unwrap()).collect();
        assert_eq!(
            got,
            [
                Said::Final { id: 2, text: of(2) },
                Said::Final { id: 3, text: of(3) },
                Said::Partial {
                    id: 1,
                    settled: String::new(),
                    guess: of(1)
                },
            ]
        );
        drop(to);
    }

    #[test]
    fn of_a_cancelled_one_nothing_is_said_and_the_next_is_served() {
        let mut to = program();
        to.tell(r#"{"type":"start","id":1}"#);
        to.speak(1, 1);
        to.tell(r#"{"type":"finish","id":1}"#);
        // Whichever reading it is in, the last one or a look before it.
        to.begun.recv_timeout(LONG).unwrap();
        to.tell(r#"{"type":"cancel","id":1}"#);
        to.tell(r#"{"type":"start","id":2}"#);
        to.speak(2, 4);
        to.tell(r#"{"type":"finish","id":2}"#);
        while to.begun.recv_timeout(LONG).unwrap() != 4 * RATE {}
        // A look at the second may be under way, which its end stops: one
        // reading or the other takes this.
        to.gate.send(()).unwrap();
        to.gate.send(()).unwrap();
        let first = to.said.recv_timeout(LONG).unwrap();
        let of = |said: &Said| match said {
            Said::Partial { id, .. } | Said::Final { id, .. } | Said::Error { id } => *id,
        };
        assert_eq!(of(&first), 2);
    }
}
