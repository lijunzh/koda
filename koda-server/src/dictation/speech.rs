//! Dictations, and the program that turns their sound into text (`koda-dictation`).
//!
//! The program is started as the first one begins, so that it loads the model while
//! the user starts to speak, and ended some minutes after the last, which gives the
//! model's memory back. One that crashes or hangs ends the dictations it had, and the
//! next one starts another.
//!
//! What is said is only ever passed on: nothing here logs a line that goes to the
//! program or comes from it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use koda_protocol::ServerNotification;
use koda_protocol::dictation::{DictationCompletedNotification, DictationUpdatedNotification};
use koda_protocol::rpc::{ErrorObject, codes};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::sync::mpsc;

use super::project::Names;

/// How long the program stays after the last dictation, with the model in memory.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// How long the text may take once everything was said, the model's loading
/// included, before the program counts as hung.
const LAST_WORDS: Duration = Duration::from_secs(60);
/// How long the program has to end by itself.
const TO_END: Duration = Duration::from_secs(2);
/// The most sound at once: two seconds in base64.
const MOST_AUDIO: usize = 2 * 32_000 * 4 / 3 + 4;
/// The most of one dictation: eleven minutes.
const LONGEST: usize = 11 * 60 * 32_000 * 4 / 3;

/// The most dictations that aren't over: the one that listens, and those whose last
/// words are on their way.
const MOST_OPEN: usize = 8;

/// Sends the connection that dictates a notification.
pub(crate) type Send = Arc<dyn Fn(ServerNotification) + std::marker::Send + Sync>;

/// How the program is started.
#[derive(Debug, Clone)]
pub(super) struct Program {
    pub path: PathBuf,
    pub args: Vec<PathBuf>,
}

pub(crate) struct Speech {
    inner: Arc<Inner>,
}

struct Inner {
    program: Program,
    idle: Duration,
    last_words: Duration,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    /// The number of the last dictation. One is never used again.
    last: u64,
    /// How many programs were started: the running one's number.
    started: u64,
    /// The lines on their way to the running program. Without it, its stdin closes and
    /// it ends.
    to: Option<mpsc::UnboundedSender<String>>,
    /// The dictations that aren't over.
    open: HashMap<u64, Open>,
}

struct Open {
    connection: u64,
    send: Send,
    /// How much sound came.
    heard: usize,
    finished: bool,
}

/// What the program says.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Said {
    Partial {
        id: u64,
        settled: String,
        guess: String,
    },
    Final {
        id: u64,
        text: String,
    },
    Error {
        id: u64,
    },
}

impl Speech {
    pub(super) fn new(program: Program) -> Self {
        Self::with(program, IDLE, LAST_WORDS)
    }

    fn with(program: Program, idle: Duration, last_words: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                program,
                idle,
                last_words,
                now: Mutex::default(),
            }),
        }
    }

    /// A dictation of `connection` begins: its number. The program starts now, and
    /// hears of it with [`Speech::named`].
    pub(super) fn begin(&self, connection: u64, send: Send) -> Result<u64, ErrorObject> {
        let mut now = self.inner.lock();
        // There is one microphone, and one user. A client that begins another ends its
        // own, though it may say so a moment later.
        let others = |one: &Open| !one.finished && one.connection != connection;
        if now.open.values().any(others) || now.open.len() >= MOST_OPEN {
            return Err(refused("another dictation is under way"));
        }
        now.last += 1;
        let id = now.last;
        let open = Open {
            connection,
            send,
            heard: 0,
            finished: false,
        };
        now.open.insert(id, open);
        Inner::start(&self.inner, &mut now);
        Ok(id)
    }

    /// Dictation `id` is about something with these names. `false` if it was ended
    /// meanwhile.
    pub(super) fn named(&self, id: u64, names: &Names) -> bool {
        let now = self.inner.lock();
        let line = json!({
            "type": "start", "id": id,
            "names": names.own, "branch": names.branch, "files": names.files,
        });
        now.open.contains_key(&id) && now.tell(&line)
    }

    /// What was heard next in dictation `id`.
    pub(crate) fn hear(&self, connection: u64, id: &str, audio: &str) -> Result<(), ErrorObject> {
        if audio.len() > MOST_AUDIO {
            return Err(refused("that is more than two seconds of sound"));
        }
        let mut now = self.inner.lock();
        let id = now.of(connection, id)?;
        if let Some(one) = now.open.get_mut(&id)
            && !one.finished
        {
            one.heard += audio.len();
            if one.heard <= LONGEST {
                now.tell(&json!({"type": "audio", "id": id, "pcm": audio}));
            }
        }
        Ok(())
    }

    /// Everything was said in dictation `id`.
    pub(crate) fn finish(&self, connection: u64, id: &str) -> Result<(), ErrorObject> {
        let mut now = self.inner.lock();
        let id = now.of(connection, id)?;
        let Some(one) = now.open.get_mut(&id).filter(|one| !one.finished) else {
            return Ok(());
        };
        one.finished = true;
        now.tell(&json!({"type": "finish", "id": id}));
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            tokio::time::sleep(inner.last_words).await;
            let mut now = inner.lock();
            if now.open.contains_key(&id) {
                tracing::warn!("dictation: koda-dictation gave no text in time; ending it");
                now.fail_all();
            }
        });
        Ok(())
    }

    /// Forget dictation `id`.
    pub(crate) fn cancel(&self, connection: u64, id: &str) -> Result<(), ErrorObject> {
        let mut now = self.inner.lock();
        let id = now.of(connection, id)?;
        self.inner.forget(&mut now, id);
        Ok(())
    }

    /// `connection` is gone, and so is whoever waits for its dictations.
    pub(super) fn leave(&self, connection: u64) {
        let mut now = self.inner.lock();
        let of_it = |(id, one): (&u64, &Open)| (one.connection == connection).then_some(*id);
        for id in now.open.iter().filter_map(of_it).collect::<Vec<_>>() {
            self.inner.forget(&mut now, id);
        }
    }
}

impl Now {
    /// The number of `connection`'s dictation `id`.
    fn of(&self, connection: u64, id: &str) -> Result<u64, ErrorObject> {
        id.parse()
            .ok()
            .filter(|id| {
                let open = self.open.get(id);
                open.is_some_and(|one| one.connection == connection)
            })
            .ok_or_else(|| refused("there is no such dictation"))
    }

    /// Whether the program was there to be told.
    fn tell(&self, line: &serde_json::Value) -> bool {
        let to = self.to.as_ref();
        to.is_some_and(|to| to.send(format!("{line}\n")).is_ok())
    }

    /// End the program and every dictation it had.
    fn fail_all(&mut self) {
        self.to = None;
        for (id, one) in self.open.drain() {
            one.complete(id, None);
        }
    }
}

impl Open {
    fn complete(&self, id: u64, text: Option<String>) {
        (self.send)(ServerNotification::DictationCompleted(
            DictationCompletedNotification {
                dictation_id: id.to_string(),
                text,
            },
        ));
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start the program, unless it runs.
    fn start(this: &Arc<Self>, now: &mut Now) {
        if now.to.is_some() {
            return;
        }
        let (to, lines) = mpsc::unbounded_channel();
        now.started += 1;
        now.to = Some(to);
        let (inner, number) = (Arc::clone(this), now.started);
        tokio::spawn(async move {
            if let Err(why) = inner.run(number, lines).await {
                tracing::warn!("dictation: koda-dictation doesn't run: {why}");
            }
            let mut now = inner.lock();
            // Ended by itself: whoever waits for it hears that.
            if now.started == number && now.to.is_some() {
                now.fail_all();
            }
        });
    }

    /// Run the program until its lines end or it does.
    async fn run(
        self: &Arc<Self>,
        number: u64,
        mut lines: mpsc::UnboundedReceiver<String>,
    ) -> std::io::Result<()> {
        let mut command = tokio::process::Command::new(&self.program.path);
        command.args(&self.program.args);
        // Koda's own environment can hold keys, which it has no use for.
        command.env_clear();
        for name in ["HOME", "USER", "TMPDIR", "PATH", "LANG"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // It could hold what was said.
            .stderr(Stdio::null())
            .kill_on_drop(true);
        koda_sandbox::descriptors::stdio_only(&mut command);
        let mut child = command.spawn()?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        };
        let mut said = BufReader::new(stdout).lines();
        let writing = async move {
            while let Some(line) = lines.recv().await {
                stdin.write_all(line.as_bytes()).await?;
            }
            // Dropped here, its stdin closes.
            Ok(())
        };
        let reading = async {
            while let Some(line) = said.next_line().await? {
                self.take(number, &line);
            }
            Ok(())
        };
        let ended: std::io::Result<()> = tokio::select! {
            ended = writing => ended,
            ended = reading => ended,
        };
        if tokio::time::timeout(TO_END, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
        ended
    }

    /// Pass on what the program with this number says.
    fn take(self: &Arc<Self>, number: u64, line: &str) {
        let Ok(said) = serde_json::from_str::<Said>(line) else {
            return;
        };
        let mut now = self.lock();
        if now.started != number {
            return;
        }
        let (id, text) = match said {
            Said::Partial { id, settled, guess } => {
                if let Some(one) = now.open.get(&id) {
                    (one.send)(ServerNotification::DictationUpdated(
                        DictationUpdatedNotification {
                            dictation_id: id.to_string(),
                            settled,
                            guess,
                        },
                    ));
                }
                return;
            }
            Said::Final { id, text } => (id, Some(text)),
            Said::Error { id } => (id, None),
        };
        if let Some(one) = now.open.remove(&id) {
            one.complete(id, text);
            self.rest(&now);
        }
    }

    fn forget(self: &Arc<Self>, now: &mut Now, id: u64) {
        if now.open.remove(&id).is_some() {
            now.tell(&json!({"type": "cancel", "id": id}));
            self.rest(now);
        }
    }

    /// End the program a while after the last dictation, if no other began.
    fn rest(self: &Arc<Self>, now: &Now) {
        if !now.open.is_empty() {
            return;
        }
        let (inner, last, started) = (Arc::clone(self), now.last, now.started);
        tokio::spawn(async move {
            tokio::time::sleep(inner.idle).await;
            let mut now = inner.lock();
            if now.last == last && now.started == started && now.open.is_empty() {
                now.to = None;
            }
        });
    }
}

fn refused(why: &str) -> ErrorObject {
    ErrorObject::new(codes::INVALID_REQUEST, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const LONG: Duration = Duration::from_secs(30);

    struct Test {
        folder: tempfile::TempDir,
        speech: Speech,
        send: Send,
        told: mpsc::UnboundedReceiver<ServerNotification>,
    }

    /// With the stand-in program, which does `does` at the end of a dictation.
    fn speech(does: &str, idle: Duration, last_words: Duration) -> Test {
        let folder = tempfile::tempdir().unwrap();
        let model = folder.path().join("model");
        std::fs::write(folder.path().join("model.does"), does).unwrap();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-dictation.sh").into();
        let args = vec![model];
        let (tell, told) = mpsc::unbounded_channel();
        Test {
            folder,
            speech: Speech::with(Program { path, args }, idle, last_words),
            send: Arc::new(move |one| tell.send(one).unwrap_or(())),
            told,
        }
    }

    impl Test {
        fn begin(&self, connection: u64) -> Result<String, String> {
            let id = self.speech.begin(connection, Arc::clone(&self.send));
            let id = id.map_err(|e| e.message)?;
            let names = Names {
                own: vec!["weather".into()],
                branch: Some("rain".into()),
                files: vec!["clouds.ts".into()],
            };
            assert!(self.speech.named(id, &names));
            Ok(id.to_string())
        }
        /// How the next dictation that ends does: its id and text.
        async fn completed(&mut self) -> (String, Option<String>) {
            loop {
                let told = tokio::time::timeout(LONG, self.told.recv()).await;
                if let ServerNotification::DictationCompleted(one) = told.unwrap().unwrap() {
                    return (one.dictation_id, one.text);
                }
            }
        }
        /// What the program was told, once `line` is in it.
        async fn heard(&self, line: &str) -> Vec<String> {
            let deadline = Instant::now() + LONG;
            loop {
                let heard = std::fs::read_to_string(self.folder.path().join("model.heard"));
                let lines: Vec<String> = heard
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_owned)
                    .collect();
                if lines.iter().any(|one| one == line) {
                    return lines;
                }
                assert!(Instant::now() < deadline, "no {line:?} in {lines:?}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_words_come_while_it_is_spoken_and_then_the_text() {
        let mut test = speech("", LONG, LONG);
        let id = test.begin(7).unwrap();
        test.speech.hear(7, &id, "AAAA").unwrap();
        test.speech.hear(7, &id, "AAAA").unwrap();
        test.speech.finish(7, &id).unwrap();
        // Said after its end, so not part of it.
        test.speech.hear(7, &id, "AAAA").unwrap();
        for sounds in ["1", "2"] {
            let told = tokio::time::timeout(LONG, test.told.recv()).await;
            let Some(ServerNotification::DictationUpdated(one)) = told.unwrap() else {
                panic!("the words so far come first");
            };
            let words = (&*one.dictation_id, &*one.settled, &*one.guess);
            assert_eq!(words, (&*id, "so far", sounds));
        }
        assert_eq!(test.completed().await, (id, Some("2 sounds".into())));

        // The next one is served by the same program.
        let next = test.begin(7).unwrap();
        test.speech.finish(7, &next).unwrap();
        assert_eq!(test.completed().await.0, next);
        let heard = test.heard("finish 2").await;
        let start = concat!(
            r#"{"branch":"rain","files":["clouds.ts"],"id":1,"#,
            r#""names":["weather"],"type":"start"}"#
        );
        let started = heard.iter().filter(|line| *line == "started").count();
        assert_eq!((started, heard[1].as_str()), (1, start));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_that_fails_ends_without_text_and_the_next_one_works() {
        for (does, last_words) in [("die", LONG), ("hang", Duration::from_millis(50))] {
            let mut test = speech(does, LONG, last_words);
            let id = test.begin(1).unwrap();
            test.speech.hear(1, &id, "AAAA").unwrap();
            test.speech.finish(1, &id).unwrap();
            assert_eq!(test.completed().await, (id, None), "{does}");
            std::fs::write(test.folder.path().join("model.does"), "").unwrap();
            let next = test.begin(1).unwrap();
            test.speech.hear(1, &next, "AAAA").unwrap();
            // Long enough for the one that hung to be noticed, had it been this one.
            test.heard("sound 2").await;
            test.speech.finish(1, &next).unwrap();
            let ended = test.completed().await;
            assert_eq!(ended, (next, Some("1 sounds".into())), "{does}");
        }
        let mut test = speech("error", LONG, LONG);
        let id = test.begin(1).unwrap();
        test.speech.finish(1, &id).unwrap();
        assert_eq!(test.completed().await, (id, None));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_program_that_isnt_there_ends_the_dictation_too() {
        let mut test = speech("", LONG, LONG);
        let mut program = test.speech.inner.program.clone();
        program.path = "/no/such/program".into();
        test.speech = Speech::with(program, LONG, LONG);
        let id = test.speech.begin(1, Arc::clone(&test.send)).unwrap();
        assert_eq!(test.completed().await, (id.to_string(), None));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_one_listens_and_only_its_connection_reaches_it() {
        let mut test = speech("", LONG, LONG);
        let id = test.begin(1).unwrap();
        assert_eq!(test.begin(2).unwrap_err(), "another dictation is under way");
        let none = "there is no such dictation";
        assert_eq!(test.speech.hear(2, &id, "AAAA").unwrap_err().message, none);
        assert_eq!(test.speech.finish(2, &id).unwrap_err().message, none);
        assert_eq!(test.speech.cancel(2, &id).unwrap_err().message, none);
        let long = "A".repeat(MOST_AUDIO + 1);
        assert!(test.speech.hear(1, &id, &long).is_err());
        // Its own client may begin another at once, and any client while the last words
        // are on their way.
        let own = test.begin(1).unwrap();
        test.speech.cancel(1, &own).unwrap();
        test.speech.finish(1, &id).unwrap();
        let other = test.begin(2).unwrap();
        assert_eq!(test.completed().await, (id, Some("0 sounds".into())));
        test.speech.finish(2, &other).unwrap();
        assert_eq!(test.completed().await.0, other);
        for _ in 0..MOST_OPEN {
            test.begin(3).unwrap();
        }
        assert!(test.begin(3).is_err(), "not without end");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn of_one_that_is_cancelled_or_whose_client_left_nothing_is_told() {
        let mut test = speech("", LONG, LONG);
        let cancelled = test.begin(1).unwrap();
        test.speech.cancel(1, &cancelled).unwrap();
        assert!(
            test.speech.cancel(1, &cancelled).is_err(),
            "it is forgotten"
        );
        let left = test.begin(1).unwrap();
        test.speech.leave(1);
        let last = test.begin(2).unwrap();
        // Another client's stays.
        test.speech.leave(1);
        test.speech.finish(2, &last).unwrap();
        assert_eq!(test.completed().await, (last, Some("0 sounds".into())));
        let heard = test.heard("finish 3").await;
        for id in [cancelled, left] {
            let line = format!(r#"{{"id":{id},"type":"cancel"}}"#);
            assert!(heard.contains(&line), "{heard:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_program_ends_a_while_after_the_last_and_starts_again() {
        let mut test = speech("", Duration::from_millis(20), LONG);
        for connection in 1..=2 {
            let id = test.begin(connection).unwrap();
            // Longer than that while: it stays for as long as someone dictates.
            tokio::time::sleep(Duration::from_millis(60)).await;
            test.speech.finish(connection, &id).unwrap();
            assert_eq!(test.completed().await, (id, Some("0 sounds".into())));
            let heard = test.heard("ended").await;
            assert_eq!(heard.last().unwrap(), "ended");
            std::fs::remove_file(test.folder.path().join("model.heard")).unwrap();
        }
    }

    #[test]
    fn what_is_said_isnt_in_the_debug_text_of_a_message() {
        let one = koda_protocol::dictation::DictationAppendAudioParams {
            dictation_id: "1".into(),
            audio: "c2VjcmV0".into(),
        };
        let updated = DictationUpdatedNotification {
            dictation_id: "1".into(),
            settled: "secret".into(),
            guess: "secret".into(),
        };
        let completed = DictationCompletedNotification {
            dictation_id: "1".into(),
            text: Some("secret".into()),
        };
        for text in [
            format!("{one:?}"),
            format!("{updated:?}"),
            format!("{completed:?}"),
        ] {
            assert!(!text.contains("secret") && !text.contains("c2Vj"), "{text}");
        }
    }
}
