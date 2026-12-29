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
        // There is one microphone, and one user.
        if now.open.values().any(|one| !one.finished) {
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
        let line = json!({"type": "start", "id": id, "names": names.own, "files": names.files});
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
