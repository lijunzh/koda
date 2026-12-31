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
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::project::Names;

/// How long things may take.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// The program stays this long after the last dictation, with the model in memory.
    idle: Duration,
    /// The text may take this long once everything was said, the model's loading
    /// included, before the program counts as hung.
    last_words: Duration,
    /// A dictation ends without sound for this long: silence is sound too. macOS may
    /// ask the user for the microphone meanwhile.
    no_sound: Duration,
    /// The program has this long to end by itself.
    to_end: Duration,
}

const LIMITS: Limits = Limits {
    idle: Duration::from_secs(5 * 60),
    last_words: Duration::from_secs(60),
    no_sound: Duration::from_secs(2 * 60),
    to_end: Duration::from_secs(2),
};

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
    limits: Limits,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    /// The number of the last dictation. One is never used again.
    last: u64,
    /// How many programs were started: the running one's number.
    started: u64,
    /// The running program. Without this it ends.
    to: Option<Running>,
    /// The dictations that aren't over.
    open: HashMap<u64, Open>,
}

struct Running {
    /// The lines on their way to it.
    lines: mpsc::UnboundedSender<String>,
    /// Dropped with it, which is how the task that runs the program hears of its end,
    /// also while the program reads no lines.
    _end: oneshot::Sender<()>,
}

struct Open {
    connection: u64,
    send: Send,
    /// Its client may be told of it: `dictation/start` succeeds.
    named: bool,
    /// How much sound came, and when the last did.
    heard: usize,
    heard_at: Instant,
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
        Self::with(program, LIMITS)
    }

    fn with(program: Program, limits: Limits) -> Self {
        Self {
            inner: Arc::new(Inner {
                program,
                limits,
                now: Mutex::default(),
            }),
        }
    }

    /// Start the program before anyone dictates. The first time that a new one runs, macOS
    /// takes some seconds to make its graphics code ready.
    pub(super) fn prepare(&self) {
        let mut now = self.inner.lock();
        Inner::start(&self.inner, &mut now);
        self.inner.rest(&now);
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
            named: false,
            heard: 0,
            heard_at: Instant::now(),
            finished: false,
        };
        now.open.insert(id, open);
        Inner::start(&self.inner, &mut now);
        tokio::spawn(Arc::clone(&self.inner).until_no_sound(id));
        Ok(id)
    }

    /// Dictation `id` is about something with these names. `false` if it was ended
    /// meanwhile.
    pub(super) fn named(&self, id: u64, names: &Names) -> bool {
        let mut now = self.inner.lock();
        let Some(one) = now.open.get_mut(&id) else {
            return false;
        };
        one.named = true;
        let line = json!({
            "type": "start", "id": id,
            "names": names.own, "project": names.in_koda, "branch": names.branch, "files": names.files,
        });
        now.tell(&line);
        true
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
            one.heard_at = Instant::now();
            if one.heard > LONGEST {
                self.inner.finish(&mut now, id);
            } else {
                now.tell(&json!({"type": "audio", "id": id, "pcm": audio}));
            }
        }
        Ok(())
    }

    /// Everything was said in dictation `id`.
    pub(crate) fn finish(&self, connection: u64, id: &str) -> Result<(), ErrorObject> {
        let mut now = self.inner.lock();
        let id = now.of(connection, id)?;
        self.inner.finish(&mut now, id);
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

    /// Tell the program. One that is gone fails its dictations by itself.
    fn tell(&self, line: &serde_json::Value) {
        if let Some(to) = &self.to {
            let _ = to.lines.send(format!("{line}\n"));
        }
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
        // Else `dictation/start` fails, and its client never hears of this number.
        if !self.named {
            return;
        }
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
        let (end, ended) = oneshot::channel();
        now.started += 1;
        now.to = Some(Running {
            lines: to,
            _end: end,
        });
        let (inner, number) = (Arc::clone(this), now.started);
        tokio::spawn(async move {
            if let Err(why) = inner.run(number, lines, ended).await {
                tracing::warn!("dictation: koda-dictation doesn't run: {why}");
            }
            let mut now = inner.lock();
            // Ended by itself: whoever waits for it hears that.
            if now.started == number && now.to.is_some() {
                now.fail_all();
            }
        });
    }

    /// Everything was said in dictation `id`.
    fn finish(self: &Arc<Self>, now: &mut Now, id: u64) {
        let Some(one) = now.open.get_mut(&id).filter(|one| !one.finished) else {
            return;
        };
        one.finished = true;
        now.tell(&json!({"type": "finish", "id": id}));
        let inner = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(inner.limits.last_words).await;
            let mut now = inner.lock();
            if now.open.contains_key(&id) {
                tracing::warn!("dictation: koda-dictation gave no text in time; ending it");
                now.fail_all();
            }
        });
    }

    /// End dictation `id` once no sound has come for a while: its client is stuck, and
    /// others wait for it.
    async fn until_no_sound(self: Arc<Self>, id: u64) {
        loop {
            let until = {
                let mut now = self.lock();
                let Some(one) = now.open.get(&id).filter(|one| !one.finished) else {
                    return;
                };
                let until = one.heard_at + self.limits.no_sound;
                if until <= Instant::now() {
                    one.complete(id, None);
                    return self.forget(&mut now, id);
                }
                until
            };
            tokio::time::sleep_until(until).await;
        }
    }

    /// Run the program until it is `ended` or ends by itself.
    async fn run(
        self: &Arc<Self>,
        number: u64,
        mut lines: mpsc::UnboundedReceiver<String>,
        ended: oneshot::Receiver<()>,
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
                // One that has ended may have said something before it did.
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
            std::future::pending().await
        };
        let reading = async {
            while let Some(line) = said.next_line().await? {
                self.take(number, &line);
            }
            Ok(())
        };
        let ended: std::io::Result<()> = tokio::select! {
            biased;
            // First, or one that never stops writing would never be ended.
            _ = ended => Ok(()),
            ended = reading => ended,
            // Never by itself. Dropped with the others, its stdin closes.
            () = writing => Ok(()),
        };
        if tokio::time::timeout(self.limits.to_end, child.wait())
            .await
            .is_err()
        {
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
            tokio::time::sleep(inner.limits.idle).await;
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

    const LONG: Duration = Duration::from_secs(30);
    const SHORT: Duration = Duration::from_millis(50);
    /// Nothing ends by itself.
    const PATIENT: Limits = Limits {
        idle: LONG,
        last_words: LONG,
        no_sound: LONG,
        to_end: LONG,
    };

    struct Test {
        folder: tempfile::TempDir,
        speech: Speech,
        send: Send,
        told: mpsc::UnboundedReceiver<ServerNotification>,
    }

    /// With the stand-in program, which does `does` at the end of a dictation.
    fn speech(does: &str, limits: Limits) -> Test {
        let folder = tempfile::tempdir().unwrap();
        let model = folder.path().join("model");
        std::fs::write(folder.path().join("model.does"), does).unwrap();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-dictation.sh").into();
        let args = vec![model];
        let (tell, told) = mpsc::unbounded_channel();
        Test {
            folder,
            speech: Speech::with(Program { path, args }, limits),
            send: Arc::new(move |one| tell.send(one).unwrap_or(())),
            told,
        }
    }

    /// Wait until it is so.
    async fn until(is: impl Fn() -> bool) {
        let deadline = Instant::now() + LONG;
        while !is() {
            assert!(Instant::now() < deadline, "it never was");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    impl Test {
        fn does(&self, does: &str) {
            std::fs::write(self.folder.path().join("model.does"), does).unwrap();
        }
        /// The programs that were started.
        async fn programs(&self) -> Vec<i32> {
            let heard = self.heard("environment ends").await;
            let started = heard
                .iter()
                .filter_map(|line| line.strip_prefix("started "));
            started.map(|number| number.parse().unwrap()).collect()
        }
        fn begin(&self, connection: u64) -> Result<String, String> {
            let id = self.speech.begin(connection, Arc::clone(&self.send));
            let id = id.map_err(|e| e.message)?;
            let names = Names {
                own: vec!["weather".into()],
                in_koda: Some("Weather app".into()),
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
        let mut test = speech("", PATIENT);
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
            r#""names":["weather"],"project":"Weather app","type":"start"}"#
        );
        assert!(heard.contains(&start.to_owned()), "{heard:?}");
        assert_eq!(test.programs().await.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_that_fails_ends_without_text_and_the_next_one_works() {
        let mut test = speech("die", PATIENT);
        let id = test.begin(1).unwrap();
        test.speech.hear(1, &id, "AAAA").unwrap();
        test.speech.finish(1, &id).unwrap();
        assert_eq!(test.completed().await, (id, None));
        test.does("");
        let next = test.begin(1).unwrap();
        test.speech.hear(1, &next, "AAAA").unwrap();
        test.speech.finish(1, &next).unwrap();
        assert_eq!(test.completed().await, (next, Some("1 sounds".into())));

        let mut test = speech("error", PATIENT);
        let id = test.begin(1).unwrap();
        test.speech.finish(1, &id).unwrap();
        assert_eq!(test.completed().await, (id, None));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_program_that_hangs_is_killed_and_another_takes_over() {
        // It says nothing more; it reads nothing more either, with more sound for it than a
        // pipe holds; or it never stops writing.
        for does in ["hang", "stop", "write"] {
            let limits = Limits {
                last_words: SHORT,
                to_end: SHORT,
                ..PATIENT
            };
            let mut test = speech(does, limits);
            let id = test.begin(1).unwrap();
            for _ in 0..40 {
                test.speech.hear(1, &id, &"A".repeat(MOST_AUDIO)).unwrap();
            }
            test.heard("sound 1").await;
            let first = test.programs().await[0];
            test.speech.finish(1, &id).unwrap();
            assert_eq!(test.completed().await, (id, None), "{does}");
            let is_gone = || unsafe { libc::kill(first, 0) } != 0;
            until(is_gone).await;
            test.does("");
            let next = test.begin(1).unwrap();
            test.speech.hear(1, &next, "AAAA").unwrap();
            // Not finished, or it had to answer in no time.
            test.heard("sound 2").await;
            assert_eq!(test.programs().await.len(), 2, "{does}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_without_sound_ends_and_one_that_is_too_long_is_finished() {
        let limits = Limits {
            no_sound: SHORT,
            ..PATIENT
        };
        let mut test = speech("", limits);
        let id = test.begin(1).unwrap();
        assert_eq!(test.completed().await, (id.clone(), None));
        test.heard(&format!(r#"{{"id":{id},"type":"cancel"}}"#))
            .await;
        // Nobody waits for it any more.
        test.begin(2).unwrap();

        let mut test = speech("", PATIENT);
        let id = test.begin(1).unwrap();
        {
            let mut now = test.speech.inner.lock();
            now.open.get_mut(&1).unwrap().heard = LONGEST - 4;
        }
        test.speech.hear(1, &id, "AAAA").unwrap();
        test.speech.hear(1, &id, "AAAA").unwrap();
        assert_eq!(test.completed().await, (id, Some("1 sounds".into())));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_a_program_that_isnt_there_no_dictation_begins() {
        let mut test = speech("", PATIENT);
        let mut program = test.speech.inner.program.clone();
        program.path = "/no/such/program".into();
        test.speech = Speech::with(program, PATIENT);
        let id = test.speech.begin(1, Arc::clone(&test.send)).unwrap();
        // Its client doesn't know the number yet: `dictation/start` fails instead.
        let gone = || test.speech.inner.lock().open.is_empty();
        until(gone).await;
        assert!(!test.speech.named(id, &Names::default()));
        assert!(test.told.try_recv().is_err(), "nothing of it");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_one_listens_and_only_its_connection_reaches_it() {
        let mut test = speech("", PATIENT);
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
        let mut test = speech("", PATIENT);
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
        let idle = Limits {
            // Long enough for the next one to begin within it on a busy machine.
            idle: SHORT * 10,
            ..PATIENT
        };
        let mut test = speech("", idle);
        for connection in 1..=2 {
            let id = test.begin(connection).unwrap();
            test.speech.finish(connection, &id).unwrap();
            assert_eq!(test.completed().await, (id, Some("0 sounds".into())));
            // The next one begins before that while is over, and outlasts it.
            let next = test.begin(connection).unwrap();
            tokio::time::sleep(idle.idle + SHORT).await;
            test.speech.finish(connection, &next).unwrap();
            assert_eq!(test.completed().await, (next, Some("0 sounds".into())));
            let heard = test.heard("ended").await;
            assert_eq!(heard.last().unwrap(), "ended");
            assert_eq!(test.programs().await.len(), 1);
            std::fs::remove_file(test.folder.path().join("model.heard")).unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_that_was_prepared_serves_the_first_dictation_and_ends_without_one() {
        let mut test = speech("", PATIENT);
        test.speech.prepare();
        test.heard("environment ends").await;
        let id = test.begin(1).unwrap();
        test.speech.finish(1, &id).unwrap();
        assert_eq!(test.completed().await, (id, Some("0 sounds".into())));
        assert_eq!(test.programs().await.len(), 1);

        let idle = Limits {
            idle: SHORT,
            ..PATIENT
        };
        let test = speech("", idle);
        test.speech.prepare();
        test.heard("ended").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_program_gets_nothing_of_kodas_environment_but_where_things_are() {
        // Cargo sets this for a test, as a user may a key.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let test = speech("", PATIENT);
        test.begin(1).unwrap();
        let heard = test.heard("environment ends").await;
        let names: Vec<_> = heard
            .iter()
            .filter_map(|line| line.strip_prefix("has "))
            // The shell's own.
            .filter(|name| !["PWD", "SHLVL", "_", "OLDPWD"].contains(name))
            .collect();
        assert!(names.contains(&"PATH"), "{names:?}");
        let ours = ["HOME", "USER", "TMPDIR", "PATH", "LANG"];
        // macOS adds its own.
        let known = |name: &&str| ours.contains(name) || name.starts_with("__CF");
        assert!(names.iter().all(known), "{names:?}");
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
