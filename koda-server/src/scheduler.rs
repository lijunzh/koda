//! Runs the scheduled jobs: the shared server's (`koda serve`) alone, whose
//! threads need no window. A host in a client's own process runs none.
//!
//! - **The clock is read, not slept on.** Every 15 seconds it compares
//!   the time with the jobs' next runs. One long sleep would be late by as long as the
//!   computer slept, as timers stand still meanwhile.
//! - **Missed runs** are made up for by one: the last of them, if that was
//!   within seven days, as Claude Code's desktop app does.
//! - **A run is claimed in the store first** ([`Database::claim_run`]), so of
//!   two servers on one store only one runs it, and one that a crash cut off
//!   isn't started again: it could repeat what it had done.
//! - **Overlap:** a job whose last run still works skips this one. One that
//!   only waits for the user holds nothing up. A job that comes back to a
//!   thread waits for that thread, which has one turn at a time.
//! - **A run is over** when its own turn is, and no background work of its
//!   thread can start another. Another turn that the thread had going isn't its.
//! - **An active job keeps a server** that would stop for being idle.
//!
//! It talks to the host as a client does, through the router, which tells it
//! what the runs' threads say.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use koda_protocol::job as wire;
use koda_protocol::rpc::ErrorObject;
use koda_protocol::thread::{
    ThreadArchiveParams, ThreadNameSetParams, ThreadResumeParams, ThreadStartParams,
};
use koda_protocol::turn::{TurnStartParams, UserInput};
use koda_protocol::{ServerNotification, methods};
use koda_state::db::Database;
use koda_state::db::jobs::{DueRun, Job, JobRun, JobStatus, JobUpdate, RunEnd, RunStatus};
use koda_state::thread_store::ThreadStore as _;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::events::Outgoing;
use crate::jobs::schedule::{Schedule, moment};
use crate::jobs::{SCHEDULER, no_job, on_wire, run_on_wire};
use crate::socket::Router;
use crate::thread::{TURN_RUNNING, internal, invalid};

/// How often the clock is looked at.
const TICK: Duration = Duration::from_secs(15);
/// How long ago a missed run may have been due and still be made up for:
/// Claude Code's seven days.
const MAKE_UP: i64 = 7 * 24 * 60 * 60;
/// How many runs work at once; more wait their turn.
const AT_ONCE: usize = 3;
/// How long a claimed run may take to get its thread, in seconds, before it
/// fails; one that another server claimed counts as cut off then.
const TO_BEGIN: i64 = 5 * 60;
/// How long background work may keep a run going whose turn is over, in seconds.
/// A server that was started for good would keep the job from running again.
const IN_BACKGROUND: i64 = 60 * 60;
/// The most of a run's closing message that is kept, in characters.
const SUMMARY: usize = 300;
/// How often a job's run looks whether its thread has come to rest.
const REST: Duration = Duration::from_millis(500);
/// Where the store keeps the time zone the next runs were worked out in.
const ZONE_KEY: &str = "jobs:time_zone";

/// The time, which a test may set.
pub trait JobClock: Send + Sync {
    /// Now.
    fn now(&self) -> Timestamp;
    /// The computer's time zone.
    fn time_zone(&self) -> TimeZone;
}

/// The computer's clock.
struct SystemClock;

impl JobClock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::system()
    }
}

/// How a scheduler is started.
pub(crate) struct Settings {
    pub clock: Option<Arc<dyn JobClock>>,
    pub tick: Option<Duration>,
}

/// What the scheduler is told.
pub(crate) enum Heard {
    /// A job was made, changed or removed.
    Changed,
    /// The server stops: note what was heard until now, and say when that is
    /// `done`.
    Stop { done: oneshot::Sender<()> },
    /// Run job `job_id` now, and answer with its run.
    Run {
        job_id: String,
        reply: oneshot::Sender<Result<wire::JobRunResponse, ErrorObject>>,
    },
    /// The model says how the run going on in `thread_id` ended; answered with
    /// whether there is one.
    Reported {
        thread_id: String,
        report: Report,
        reply: oneshot::Sender<Result<(), ErrorObject>>,
    },
    /// The user sent something in `thread_id`, whose run is over.
    Here { thread_id: String },
    /// Run `run_id` works in thread `thread_id`, which offered the user the
    /// commands `offered` before.
    Began {
        run_id: String,
        thread_id: String,
        offered: Vec<String>,
    },
    /// Its own turn there is `turn_id`.
    Started { run_id: String, turn_id: String },
    /// Its job was removed before it started.
    Gone { run_id: String },
    /// Run `run_id` couldn't start.
    Failed { run_id: String, why: String },
    /// A turn of `thread_id`, on the wire, is over.
    TurnEnded { thread_id: String, turn: Value },
    /// The model said `text` in turn `turn_id` of `thread_id`.
    Said {
        thread_id: String,
        turn_id: String,
        text: String,
    },
    /// Whether `thread_id` waits for an answer.
    Waits { thread_id: String, waits: bool },
    /// The commands that the user can still allow in `thread_id`, by the ids of
    /// their calls.
    HeldBack {
        thread_id: String,
        offered: Vec<String>,
    },
}

/// What a run's model says of it as it ends (`ScheduleJob`'s `report`).
#[derive(Debug, Clone)]
pub(crate) struct Report {
    /// There is nothing for the user to look at.
    pub quiet: bool,
    /// Only the user can go on from here.
    pub needs_user: bool,
    /// The result in a sentence.
    pub summary: String,
    /// The job has reached its end.
    pub finished: bool,
}

/// The way to a server's scheduler, and what the router asks of it at once.
#[derive(Default)]
pub struct Jobs {
    heard: std::sync::OnceLock<mpsc::UnboundedSender<Heard>>,
    /// Whether any job is active, which keeps the server from stopping when
    /// idle.
    active: AtomicBool,
    /// Held from a change to a job until it is on its way to every client.
    pub(crate) changes: Arc<tokio::sync::Mutex<()>>,
    /// The host's messages to clients, which the scheduler's go among, in
    /// order. Weak: what sends them ends once the host does.
    events: std::sync::OnceLock<mpsc::WeakUnboundedSender<Outgoing>>,
}

impl Jobs {
    /// Send what clients are told of jobs among `events`.
    pub(crate) fn tell_through(&self, events: &mpsc::UnboundedSender<Outgoing>) {
        let _ = self.events.set(events.downgrade());
    }

    /// Tell every client `notice`.
    fn tell_clients(&self, notice: ServerNotification) {
        if let Some(events) = self
            .events
            .get()
            .and_then(mpsc::WeakUnboundedSender::upgrade)
        {
            let _ = events.send(Outgoing::Notification(notice));
        }
    }

    /// Tell the scheduler, if there is one.
    pub(crate) fn tell(&self, heard: Heard) {
        if let Some(scheduler) = self.heard.get() {
            let _ = scheduler.send(heard);
        }
    }

    /// Have the scheduler note how the runs stand and end, before the host stops
    /// what still works: the next server says that those were cut off.
    pub(crate) async fn stop(&self) {
        let (done, noted) = oneshot::channel();
        self.tell(Heard::Stop { done });
        let _ = tokio::time::timeout(Duration::from_secs(5), noted).await;
    }

    /// Whether a job waits for its time.
    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// `job/run`: the scheduler's answer.
    pub(crate) async fn run(&self, job_id: String) -> Result<wire::JobRunResponse, ErrorObject> {
        self.ask(|reply| Heard::Run { job_id, reply }).await
    }

    /// Take down what the model says of the run going on in `thread_id`.
    pub(crate) async fn report(
        &self,
        thread_id: String,
        report: Report,
    ) -> Result<(), ErrorObject> {
        self.ask(|reply| Heard::Reported {
            thread_id,
            report,
            reply,
        })
        .await
    }

    async fn ask<T>(
        &self,
        what: impl FnOnce(oneshot::Sender<Result<T, ErrorObject>>) -> Heard,
    ) -> Result<T, ErrorObject> {
        let (reply, answer) = oneshot::channel();
        self.tell(what(reply));
        answer
            .await
            .unwrap_or_else(|_| Err(internal("Koda's scheduler has stopped")))
    }
}

/// A run going on.
struct Live {
    job_id: String,
    /// Its thread, once it has one.
    thread_id: Option<String>,
    /// Its own turn, once that has started.
    turn_id: Option<String>,
    /// That turn has ended.
    own_over: bool,
    /// What was heard of its thread before that was known.
    early: Vec<Heard>,
    /// How its turn ended, while background work of its thread may start
    /// another.
    over: Option<Over>,
    /// Its thread was at rest, with nothing in the background, on the last tick.
    at_rest: bool,
    /// What its thread offered before it: of an earlier run.
    offered_before: Vec<String>,
    /// It waits for an answer.
    waits: bool,
    /// It has commands the user can still allow.
    held: bool,
    /// What the model said last.
    said: Option<String>,
    /// What it reported.
    report: Option<Report>,
    tokens: i64,
}

/// The end of a run's turn.
struct Over {
    status: RunStatus,
    reason: Option<String>,
    /// When, in Unix seconds.
    at: i64,
}

impl Live {
    /// Its own turn is `turn_id`: what was heard since that began, to be taken
    /// in now.
    fn started(&mut self, turn_id: String) -> Vec<Heard> {
        let mut early = std::mem::take(&mut self.early);
        let ends = |heard: &Heard, own: bool| {
            matches!(heard, Heard::TurnEnded { turn, .. }
                if (turn["id"] == *turn_id) == own)
        };
        // All up to the end of the turn before it is that one's.
        let own = early.iter().position(|heard| ends(heard, true));
        let before = early[..own.unwrap_or(early.len())]
            .iter()
            .rposition(|heard| ends(heard, false));
        early.drain(..before.map_or(0, |last| last + 1));
        self.turn_id = Some(turn_id);
        early
            .into_iter()
            .filter_map(|heard| self.about(heard))
            .collect()
    }

    /// `heard` of its thread, if it is about the run: until its own turn has
    /// ended, not the end of another, which can be heard late. After that any
    /// turn is one that its background work started.
    fn about(&mut self, heard: Heard) -> Option<Heard> {
        let Some(own) = &self.turn_id else {
            self.early.push(heard);
            return None;
        };
        let turn_id = match &heard {
            Heard::TurnEnded { turn, .. } => turn["id"].as_str().unwrap_or_default(),
            Heard::Said { turn_id, .. } => turn_id,
            _ => return Some(heard),
        };
        if !self.own_over && turn_id != own {
            return None;
        }
        self.own_over |= matches!(heard, Heard::TurnEnded { .. });
        Some(heard)
    }
}

struct Scheduler {
    router: Arc<Router>,
    db: Database,
    clock: Arc<dyn JobClock>,
    /// The runs going on, by id.
    live: HashMap<String, Live>,
}

/// Start the scheduler of `router`'s server, on `db`. Its first look at the
/// jobs is done when this returns, so an idle server knows of an active one.
pub(crate) async fn start(router: &Arc<Router>, db: Database, settings: Settings) {
    let (heard, mut told) = mpsc::unbounded_channel();
    if router.jobs.heard.set(heard).is_err() {
        return;
    }
    let mut scheduler = Scheduler {
        router: Arc::clone(router),
        db,
        clock: settings.clock.unwrap_or_else(|| Arc::new(SystemClock)),
        live: HashMap::new(),
    };
    scheduler.look().await;
    let mut tick = tokio::time::interval(settings.tick.unwrap_or(TICK));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::spawn(async move {
        loop {
            let mut ticked = false;
            let look = tokio::select! {
                biased;
                heard = told.recv() => match heard {
                    Some(Heard::Stop { done }) => {
                        scheduler.stop().await;
                        let _ = done.send(());
                        return;
                    }
                    Some(heard) => scheduler.hear(heard).await,
                    None => return,
                },
                _ = tick.tick() => {
                    ticked = true;
                    true
                }
            };
            if ticked {
                scheduler.settle_over().await;
            }
            if look {
                scheduler.look().await;
            }
        }
    });
}

impl Scheduler {
    fn now(&self) -> i64 {
        self.clock.now().as_second()
    }

    /// Take in one thing told; whether the jobs are to be looked at again.
    async fn hear(&mut self, heard: Heard) -> bool {
        match heard {
            Heard::Changed => return true,
            // The loop's, which it ends.
            Heard::Stop { .. } => {}
            Heard::Run { job_id, reply } => {
                let _ = reply.send(self.run_now(&job_id).await);
            }
            Heard::Reported {
                thread_id,
                report,
                reply,
            } => {
                let _ = reply.send(self.reported(&thread_id, report).await);
            }
            Heard::Here { thread_id } => self.nothing_to_allow(&thread_id).await,
            Heard::Began {
                run_id,
                thread_id,
                offered,
            } => {
                if let Some(live) = self.live.get_mut(&run_id) {
                    live.thread_id = Some(thread_id);
                    live.offered_before = offered;
                }
                self.tell_run(&run_id).await;
            }
            Heard::Started { run_id, turn_id } => {
                let since = self.live.get_mut(&run_id);
                let since = since.map(|live| live.started(turn_id)).unwrap_or_default();
                let mut look = false;
                for heard in since {
                    look |= self.take_in(&run_id, heard).await;
                }
                return look;
            }
            Heard::Gone { run_id } => {
                let live = self.live.remove(&run_id);
                if let Some(thread) = live.and_then(|live| live.thread_id) {
                    self.router.stop_listening(&thread, &run_id);
                }
                return true;
            }
            Heard::Failed { run_id, why } => {
                self.end(&run_id, RunStatus::Failed, Some(why)).await;
                return true;
            }
            Heard::HeldBack {
                ref thread_id,
                ref offered,
            } => {
                // Nothing left to allow, of an earlier run either.
                if offered.is_empty() {
                    self.nothing_to_allow(thread_id).await;
                }
                return self.heard_of_thread(heard).await;
            }
            Heard::TurnEnded { .. } | Heard::Said { .. } | Heard::Waits { .. } => {
                return self.heard_of_thread(heard).await;
            }
        }
        false
    }

    /// Take in what a thread says, for the run going on in it.
    async fn heard_of_thread(&mut self, heard: Heard) -> bool {
        let (Heard::TurnEnded { thread_id, .. }
        | Heard::Said { thread_id, .. }
        | Heard::Waits { thread_id, .. }
        | Heard::HeldBack { thread_id, .. }) = &heard
        else {
            return false;
        };
        let Some((run_id, live)) = self.live_in(thread_id) else {
            return false;
        };
        match live.about(heard) {
            Some(heard) => self.take_in(&run_id, heard).await,
            None => false,
        }
    }

    /// Take in what is about run `run_id`; whether the jobs are to be looked at
    /// again.
    async fn take_in(&mut self, run_id: &str, heard: Heard) -> bool {
        let Some(live) = self.live.get_mut(run_id) else {
            return false;
        };
        match heard {
            Heard::TurnEnded { turn, .. } => return self.turn_ended(run_id, &turn).await,
            Heard::Said { text, .. } => live.said = Some(text),
            Heard::Waits { waits, .. } => {
                live.waits = waits;
                self.needs_user(run_id, waits).await;
                // One that waits makes room for another.
                return waits;
            }
            Heard::HeldBack { offered, .. } => {
                let before = &live.offered_before;
                // The run goes on without it: it needs the user once it is over.
                live.held = offered.iter().any(|item| !before.contains(item));
            }
            _ => {}
        }
        false
    }

    /// The run going on in thread `thread_id`, if one does.
    fn live_in(&mut self, thread_id: &str) -> Option<(String, &mut Live)> {
        self.live
            .iter_mut()
            .find(|(_, live)| live.thread_id.as_deref() == Some(thread_id))
            .map(|(id, live)| (id.clone(), live))
    }

    /// Start what is due, and settle what another server left.
    async fn look(&mut self) {
        // Before the jobs are read: one made meanwhile is in this zone.
        let moved = self.zone_changed().await;
        let jobs = match self.db.list_jobs().await {
            Ok(jobs) => jobs,
            Err(e) => {
                tracing::warn!("couldn't read the scheduled jobs: {e:#}");
                return;
            }
        };
        let active: Vec<Job> = jobs
            .into_iter()
            .filter(|job| job.status == JobStatus::Active)
            .collect();
        self.router
            .jobs
            .active
            .store(!active.is_empty(), Ordering::Relaxed);
        self.settle_closed().await;
        self.settle_cut_off().await;
        if let Some(zone) = moved {
            // What moved is due by its new time: a claim by the old one fails.
            self.move_to_zone(&active, &zone).await;
        }
        // Making way for a newer Koda, or stopping: what is due is the next
        // server's.
        if self.router.making_way() || self.router.is_stopping() {
            return;
        }
        for job in active {
            let now = self.now();
            if let Some(seen) = job.job.next_run_at.filter(|at| *at <= now) {
                self.due(job, seen).await;
            }
        }
    }

    /// The computer's time zone, if it is another than when the next runs were
    /// worked out.
    async fn zone_changed(&self) -> Option<String> {
        let tz = self.clock.time_zone();
        let zone = tz
            .iana_name()
            .map_or_else(|| format!("{tz:?}"), str::to_string);
        let known = self.db.kv_get(ZONE_KEY).await.ok().flatten();
        match known {
            Some(known) if known == zone => None,
            Some(_) => Some(zone),
            None => {
                self.note_zone(&zone).await;
                None
            }
        }
    }

    async fn note_zone(&self, zone: &str) {
        if let Err(e) = self.db.kv_set(ZONE_KEY, zone).await {
            tracing::warn!("couldn't note the time zone: {e:#}");
        }
    }

    /// Work out the next runs of `jobs` in `zone`, which the computer is in now:
    /// "every day at 9" is 9 here. One that is due already stays due. Noted once
    /// all are, so that a failure is made good on the next look.
    async fn move_to_zone(&self, jobs: &[Job], zone: &str) {
        let (now, tz) = (self.clock.now(), self.clock.time_zone());
        for job in jobs {
            let Some(seen) = job.job.next_run_at.filter(|at| *at > now.as_second()) else {
                continue;
            };
            let next = Schedule::read(&job.job.schedule)
                .ok()
                .and_then(|schedule| schedule.next(now, &tz));
            // Moved before, when that couldn't be noted.
            let Some(next) = next.filter(|next| next.as_second() != seen) else {
                continue;
            };
            let _in_order = self.router.jobs.changes.lock().await;
            match self.db.move_job(&job.id, seen, next.as_second()).await {
                Ok(_) => self.tell_job(&job.id).await,
                Err(e) => {
                    tracing::warn!("couldn't move job {} to the new time zone: {e:#}", job.id);
                    return;
                }
            }
        }
        self.note_zone(zone).await;
    }

    /// `job` is due, by the `seen` it was read with: start it, skip it, or
    /// leave it for later.
    async fn due(&mut self, job: Job, seen: i64) {
        let (now, tz) = (self.clock.now(), self.clock.time_zone());
        let schedule = match Schedule::read(&job.job.schedule) {
            Ok(schedule) => schedule,
            Err(wrong) => {
                tracing::warn!("job {} has a schedule Koda can't read: {wrong}", job.id);
                return;
            }
        };
        let from = (seen - 1).max(now.as_second() - MAKE_UP);
        let last = Timestamp::from_second(from)
            .ok()
            .and_then(|from| schedule.latest(from, now, &tz));
        let due = DueRun {
            job_id: &job.id,
            seen,
            due_at: last.map_or(seen, Timestamp::as_second),
            next: schedule.next(now, &tz).map(Timestamp::as_second),
        };
        let skip = if last.is_none() && seen < from {
            Some("Koda wasn't running when it was due, more than a week ago.")
        } else if job.job.thread_id.is_none() && self.works(&job.id) {
            Some("The run before it was still going.")
        } else {
            None
        };
        if skip.is_none() && !self.has_room(&job) {
            return;
        }
        let changes = Arc::clone(&self.router.jobs.changes);
        let in_order = changes.lock().await;
        let claimed = self.db.claim_run(due, skip, now.as_second()).await;
        if matches!(claimed, Ok(Some(_))) {
            self.tell_job(&job.id).await;
        }
        drop(in_order);
        match claimed {
            Ok(Some(run)) if skip.is_none() => self.begin(job, run),
            Ok(Some(run)) => self.tell(run),
            // Another server has it, or the job was changed meanwhile.
            Ok(None) => {}
            Err(e) => tracing::warn!("couldn't start job {}: {e:#}", job.id),
        }
    }

    /// Tell every client how job `id` stands: when it is due next, or that it
    /// is finished.
    async fn tell_job(&self, id: &str) {
        match self.db.get_job(id).await {
            Ok(Some(job)) => {
                let job = on_wire(job, self.clock.now(), &self.clock.time_zone());
                let notice = wire::JobUpdatedNotification { job };
                self.router
                    .jobs
                    .tell_clients(ServerNotification::JobUpdated(notice));
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("couldn't read job {id}: {e:#}"),
        }
    }

    /// Whether a run of job `job_id` works, rather than waits for the user.
    fn works(&self, job_id: &str) -> bool {
        self.live
            .values()
            .any(|live| live.job_id == job_id && !live.waits)
    }

    /// Whether `job` can start now: its thread is at rest, and not too many
    /// others work.
    fn has_room(&self, job: &Job) -> bool {
        let working = self.live.values().filter(|live| !live.waits).count();
        working < AT_ONCE
            && job
                .job
                .thread_id
                .as_deref()
                .is_none_or(|thread| !self.router.in_use(thread) && !self.comes_to(thread))
    }

    /// Whether a run is on its way to thread `thread`.
    fn comes_to(&self, thread: &str) -> bool {
        self.live
            .values()
            .any(|live| live.thread_id.as_deref() == Some(thread))
    }

    /// `job/run`.
    async fn run_now(&mut self, job_id: &str) -> Result<wire::JobRunResponse, ErrorObject> {
        if self.router.is_stopping() {
            return Err(invalid("Koda is stopping"));
        }
        let read = |e: anyhow::Error| internal(format!("couldn't start the job: {e:#}"));
        let job = self.db.get_job(job_id).await.map_err(read)?;
        let job = job.ok_or_else(|| no_job(job_id))?;
        if self.works(job_id) {
            return Err(invalid("a run of this job is still going"));
        }
        if let Some(thread) = &job.job.thread_id
            && (self.router.in_use(thread) || self.comes_to(thread))
        {
            return Err(invalid(
                "the job's thread is working; try again when it is done",
            ));
        }
        let now = self.now();
        let run = self.db.ask_for_run(job_id, now).await.map_err(read)?;
        let run = run.ok_or_else(|| no_job(job_id))?;
        self.begin(job, run.clone());
        Ok(wire::JobRunResponse {
            run: run_on_wire(run, now),
        })
    }

    /// Start `run` of `job`, in a task of its own: a thread can take a while
    /// to open.
    fn begin(&mut self, job: Job, run: JobRun) {
        self.live.insert(
            run.id.clone(),
            Live {
                job_id: job.id.clone(),
                // Said at once, so nothing else comes to it meanwhile.
                thread_id: job.job.thread_id.clone(),
                turn_id: None,
                own_over: false,
                early: Vec::new(),
                over: None,
                at_rest: false,
                offered_before: Vec::new(),
                waits: false,
                held: false,
                said: None,
                report: None,
                tokens: 0,
            },
        );
        self.tell(run.clone());
        let starting = Starting {
            router: Arc::clone(&self.router),
            db: self.db.clone(),
            now: self.clock.now(),
            tz: self.clock.time_zone(),
        };
        // Claimed, it is work that an update waits for.
        let claimed = self.router.run_starts(&run.id);
        tokio::spawn(async move {
            let run_id = run.id.clone();
            let heard = match starting.start(&job, &run).await {
                Ok(Some(turn_id)) => Heard::Started { run_id, turn_id },
                Ok(None) => Heard::Gone { run_id },
                Err(why) => {
                    tracing::warn!("job {}'s run {run_id} didn't start: {why}", job.id);
                    Heard::Failed { run_id, why }
                }
            };
            if let Heard::Started { turn_id, .. } = &heard {
                claimed.has_turn(turn_id);
            }
            starting.router.jobs.tell(heard);
        });
    }

    /// The model says how the run in `thread_id` ended. The run itself goes on
    /// until its turn is over; a job that has reached its end runs no more.
    async fn reported(&mut self, thread_id: &str, report: Report) -> Result<(), ErrorObject> {
        let Some((_, live)) = self.live_in(thread_id) else {
            return Err(invalid("no scheduled run goes on in this thread"));
        };
        let (job_id, finished) = (live.job_id.clone(), report.finished);
        live.report = Some(report);
        if !finished {
            return Ok(());
        }
        let _in_order = self.router.jobs.changes.lock().await;
        let done = |_: &Job| {
            Ok::<_, std::convert::Infallible>(JobUpdate {
                status: Some(JobStatus::Finished),
                next_run_at: Some(None),
                ..Default::default()
            })
        };
        self.db
            .update_job(&job_id, self.now(), done)
            .await
            .map_err(|e| internal(format!("couldn't finish the job: {e:#}")))?;
        self.tell_job(&job_id).await;
        Ok(())
    }

    /// A turn of run `run_id` is over: so is the run, unless background work
    /// goes on in its thread, whose end starts another turn.
    async fn turn_ended(&mut self, run_id: &str, turn: &Value) -> bool {
        let (router, at) = (Arc::clone(&self.router), self.now());
        let Some(live) = self.live.get_mut(run_id) else {
            return false;
        };
        live.waits = false;
        let count = |field: &str| turn["usage"][field].as_i64().unwrap_or(0);
        live.tokens += (count("inputTokens") - count("cachedInputTokens")).max(0);
        live.tokens += count("outputTokens");
        let (status, reason) = match turn["status"].as_str() {
            Some("completed") => (RunStatus::Completed, None),
            Some("interrupted") => (RunStatus::Stopped, Some("You stopped it.".to_string())),
            _ => {
                let why = turn["error"]["message"].as_str();
                let why = why.unwrap_or("It ended in an error.").to_string();
                (RunStatus::Failed, Some(why))
            }
        };
        if let Some(thread_id) = &live.thread_id
            && status == RunStatus::Completed
            && router.works_in_background(thread_id).await
        {
            live.over = Some(Over { status, reason, at });
            return false;
        }
        self.end(run_id, status, reason).await;
        true
    }

    /// End the runs whose turn is over and whose background work has ended with
    /// nothing to tell the model, as when the user stopped it, or goes on for
    /// too long. Seen on two ticks in a row: the turn that such an end starts
    /// may be about to be seen.
    ///
    /// So ends one whose own turn the router saw end, should that not have been
    /// heard here: it would go on for good, and keep its job from running.
    async fn settle_over(&mut self) {
        let now = self.now();
        let mut done = Vec::new();
        for (run_id, live) in &mut self.live {
            let (Some(turn_id), Some(thread_id)) = (&live.turn_id, &live.thread_id) else {
                continue;
            };
            let seen = live.over.is_some() || self.router.job_turn_seen(thread_id, turn_id);
            if !seen || self.router.in_use(thread_id) {
                live.at_rest = false;
                continue;
            }
            let works = self.router.works_in_background(thread_id).await;
            let was_at_rest = std::mem::replace(&mut live.at_rest, !works);
            let too_long = live
                .over
                .as_ref()
                .is_some_and(|over| now - over.at >= IN_BACKGROUND);
            if too_long || !works && was_at_rest {
                let (status, reason) = match live.over.take() {
                    Some(over) => (over.status, over.reason),
                    None => (RunStatus::Completed, None),
                };
                done.push((run_id.clone(), status, reason));
            }
        }
        for (run_id, status, reason) in done {
            self.end(&run_id, status, reason).await;
        }
    }

    /// End the runs whose turn is over: the background commands that they went on
    /// for end with the server, and an agent goes on in the next without them.
    async fn stop(&mut self) {
        let over = |(id, live): (&String, &mut Live)| {
            let over = live.over.take()?;
            Some((id.clone(), over))
        };
        let over: Vec<_> = self.live.iter_mut().filter_map(over).collect();
        for (run_id, over) in over {
            self.end(&run_id, over.status, over.reason).await;
        }
    }

    /// End the runs whose thread was closed under them: archived or deleted.
    async fn settle_closed(&mut self) {
        let closed = |live: &Live| {
            live.turn_id.is_some()
                && live
                    .thread_id
                    .as_deref()
                    .is_some_and(|thread| !self.router.is_open(thread))
        };
        let closed: Vec<String> = self
            .live
            .iter()
            .filter(|(_, live)| closed(live))
            .map(|(id, _)| id.clone())
            .collect();
        for run_id in closed {
            let why = "Its thread was closed.".to_string();
            self.end(&run_id, RunStatus::Stopped, Some(why)).await;
        }
    }

    /// Run `run_id` is over.
    async fn end(&mut self, run_id: &str, status: RunStatus, reason: Option<String>) {
        let live = self.live.remove(run_id);
        if let Some(thread) = live.as_ref().and_then(|live| live.thread_id.as_deref()) {
            self.router.stop_listening(thread, run_id);
        }
        let report = live.as_ref().and_then(|live| live.report.as_ref());
        let end = RunEnd {
            // One that failed after all isn't quiet.
            quiet: status == RunStatus::Completed && report.is_some_and(|report| report.quiet),
            status,
            reason,
            // Its questions are gone with its turn; what was held back isn't, nor
            // what it said only they can do.
            needs_user: live.as_ref().is_some_and(|live| live.held)
                || report.is_some_and(|report| report.needs_user),
            summary: report
                .map(|report| report.summary.as_str())
                .or(live.as_ref().and_then(|live| live.said.as_deref()))
                .and_then(beginning),
            tokens: live.map_or(0, |live| live.tokens),
        };
        self.record_end(run_id, end).await;
    }

    async fn record_end(&self, run_id: &str, end: RunEnd) {
        match self.db.end_run(run_id, end, self.now()).await {
            Ok(Some(run)) => self.tell(run),
            Ok(None) => {}
            Err(e) => tracing::warn!("couldn't record the end of job run {run_id}: {e:#}"),
        }
    }

    /// Whether run `run_id` waits for the user.
    async fn needs_user(&self, run_id: &str, needs: bool) {
        match self.db.run_needs_user(run_id, needs).await {
            Ok(Some(run)) => self.tell(run),
            Ok(None) => {}
            Err(e) => tracing::warn!("couldn't record that {run_id} waits: {e:#}"),
        }
    }

    /// Thread `thread_id` offers the user nothing to allow any more: the runs
    /// that are over there need them no more.
    async fn nothing_to_allow(&self, thread_id: &str) {
        match self.db.runs_need_no_one(thread_id).await {
            Ok(runs) => runs.into_iter().for_each(|run| self.tell(run)),
            Err(e) => tracing::warn!("couldn't record that {thread_id} waits no more: {e:#}"),
        }
    }

    /// Say that the runs a server went away under were cut off. They aren't
    /// started again, which could repeat what they had done.
    async fn settle_cut_off(&mut self) {
        let runs = match self.db.unfinished_runs().await {
            Ok(runs) => runs,
            Err(e) => {
                tracing::warn!("couldn't read the runs going on: {e:#}");
                return;
            }
        };
        let now = self.now();
        for run in runs {
            if self.live.contains_key(&run.id) {
                continue;
            }
            let gone = match &run.thread_id {
                // Whoever runs it has its thread open. Open here, it was
                // opened since.
                Some(thread) => {
                    self.router.is_open(thread) || self.db.acquire_writer(thread).await.is_ok()
                }
                None => run.started_at.is_none_or(|at| now - at > TO_BEGIN),
            };
            if !gone {
                continue;
            }
            // What it left out can still be allowed when its thread is opened.
            let held = match &run.thread_id {
                Some(thread) => !offered_in(&self.db, thread).await.is_empty(),
                None => false,
            };
            let end = RunEnd {
                status: RunStatus::Stopped,
                reason: Some("Koda stopped while it ran.".to_string()),
                needs_user: held,
                quiet: false,
                summary: None,
                tokens: 0,
            };
            self.record_end(&run.id, end).await;
        }
    }

    /// Tell every client how `run` stands.
    fn tell(&self, run: JobRun) {
        let run = run_on_wire(run, self.now());
        self.router
            .jobs
            .tell_clients(ServerNotification::JobRunUpdated(
                wire::JobRunUpdatedNotification { run },
            ));
    }

    /// Tell every client how run `run_id` stands in the store.
    async fn tell_run(&self, run_id: &str) {
        match self.db.unfinished_runs().await {
            Ok(runs) => {
                if let Some(run) = runs.into_iter().find(|run| run.id == run_id) {
                    self.tell(run);
                }
            }
            Err(e) => tracing::warn!("couldn't read job run {run_id}: {e:#}"),
        }
    }
}

/// The beginning of `text`, for a list: its first paragraph, on one line.
fn beginning(text: &str) -> Option<String> {
    let first = text.trim().split("\n\n").next()?.trim();
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= SUMMARY {
        return Some(line);
    }
    let cut: String = line.chars().take(SUMMARY - 1).collect();
    Some(format!("{}\u{2026}", cut.trim_end()))
}

/// What starting a run takes.
struct Starting {
    router: Arc<Router>,
    db: Database,
    now: Timestamp,
    tz: TimeZone,
}

impl Starting {
    /// Open `run`'s thread and send it the job's prompt: its turn, `None` when
    /// the job was removed meanwhile, or why not, in words for the user.
    async fn start(&self, job: &Job, run: &JobRun) -> Result<Option<String>, String> {
        let project_id = self.project_of(job).await?;
        let mut opening = tokio::spawn(open(
            Arc::clone(&self.router),
            job.clone(),
            project_id,
            run.id.clone(),
        ));
        let limit = Duration::from_secs(TO_BEGIN.unsigned_abs());
        let Ok(opened) = tokio::time::timeout(limit, &mut opening).await else {
            let (router, new) = (Arc::clone(&self.router), job.job.thread_id.is_none());
            let run_id = run.id.clone();
            tokio::spawn(async move {
                if let Ok(Ok(thread_id)) = opening.await {
                    router.stop_listening(&thread_id, &run_id);
                    if new {
                        put_away(&router, thread_id).await;
                    }
                }
            });
            return Err("Its thread took too long to open.".into());
        };
        let thread_id = opened.map_err(|e| format!("Its thread couldn't be opened: {e}"))??;
        let begun = self.begin(job, run, &thread_id).await;
        if !matches!(begun, Ok(Some(_))) {
            self.router.stop_listening(&thread_id, &run.id);
        }
        begun
    }

    /// The project a new thread of `job`'s belongs to: that of the thread the
    /// job was made in.
    async fn project_of(&self, job: &Job) -> Result<Option<String>, String> {
        let Some(made_in) = &job.job.created_by else {
            return Ok(None);
        };
        let thread = self.db.get_thread(made_in).await;
        let thread =
            thread.map_err(|e| format!("couldn't read the thread it was made in: {e:#}"))?;
        Ok(thread.and_then(|thread| thread.project_id))
    }

    /// [`Self::start`] in its thread, once that is open.
    async fn begin(
        &self,
        job: &Job,
        run: &JobRun,
        thread_id: &str,
    ) -> Result<Option<String>, String> {
        // From here on whoever removes the job closes the run's thread.
        if !self.goes_on(run, thread_id).await? {
            if job.job.thread_id.is_none() {
                put_away(&self.router, thread_id.to_string()).await;
            }
            return Ok(None);
        }
        self.router.jobs.tell(Heard::Began {
            run_id: run.id.clone(),
            thread_id: thread_id.to_string(),
            offered: offered_in(&self.db, thread_id).await,
        });
        let input = vec![UserInput::ScheduledJob {
            job_id: job.id.clone(),
            name: job.job.name.clone(),
            text: job.job.prompt.clone(),
            request: job.job.request.clone(),
            timing: Some(self.timing(job, run).await),
        }];
        loop {
            let turn = TurnStartParams {
                thread_id: thread_id.to_string(),
                input: input.clone(),
                client_user_message_id: None,
                mode: None,
                output_schema: None,
            };
            let started = self.router.handle.request::<methods::TurnStart>(turn).await;
            match started {
                Ok(started) => return Ok(Some(started.turn.id)),
                Err(e) => {
                    let why = told(e);
                    if why != TURN_RUNNING {
                        return Err(why);
                    }
                    // The user was quicker, or a goal: after that turn.
                    tokio::time::sleep(REST).await;
                    if !self.goes_on(run, thread_id).await? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// Note that `run` works in `thread_id`; whether there still is such a run,
    /// as its job may have been removed.
    async fn goes_on(&self, run: &JobRun, thread_id: &str) -> Result<bool, String> {
        let noted = self.db.run_in_thread(&run.id, thread_id).await;
        noted.map_err(|e| format!("couldn't record the run's thread: {e:#}"))
    }

    /// When `run` was due and when the job last ran, for the model.
    async fn timing(&self, job: &Job, run: &JobRun) -> String {
        let words = |at: i64| moment(at, &self.tz);
        let now = self.now.as_second();
        let mut said = format!("It is {}.", words(now));
        if now - run.due_at > 2 * 60 {
            said.push_str(&format!(" The run was due {}.", words(run.due_at)));
        }
        let before = run.started_at.unwrap_or(now);
        match self.db.last_began(&job.id, before).await {
            Ok(Some(last)) => said.push_str(&format!(" The last run began {}.", words(last))),
            Ok(None) => said.push_str(" This is its first run."),
            Err(e) => tracing::warn!("couldn't read when job {} last ran: {e:#}", job.id),
        }
        said
    }
}

/// Open the thread that a run of `job` works in, and have the scheduler hear it
/// from the start, which keeps it open.
async fn open(
    router: Arc<Router>,
    job: Job,
    project_id: Option<String>,
    run_id: String,
) -> Result<String, String> {
    let Some(thread_id) = &job.job.thread_id else {
        return new_thread(&router, &job, project_id, &run_id).await;
    };
    if !router.is_open(thread_id) {
        let params = ThreadResumeParams {
            thread_id: thread_id.clone(),
            ..Default::default()
        };
        match router.handle.request::<methods::ThreadResume>(params).await {
            Ok(_) => {
                router.listen(thread_id, &run_id);
                router.opened(thread_id);
            }
            // A client opened it meanwhile.
            Err(_) if router.is_open(thread_id) => {}
            Err(e) => return Err(told(e)),
        }
    }
    router.listen(thread_id, &run_id);
    Ok(thread_id.clone())
}

/// A new thread for `job`, with what the job was made with, and in Auto whatever
/// mode threads start in: with nobody there, a plan would be all there is.
async fn new_thread(
    router: &Arc<Router>,
    job: &Job,
    project_id: Option<String>,
    run_id: &str,
) -> Result<String, String> {
    let made = &job.job;
    let mut config = std::collections::BTreeMap::from([("mode".into(), json!("auto"))]);
    if let Some(effort) = &made.effort {
        config.insert("model_reasoning_effort".into(), json!(effort));
    }
    let params = ThreadStartParams {
        project_id,
        model_provider: Some(made.provider.clone()),
        base_url: made.base_url.clone(),
        model: Some(made.model.clone()),
        cwd: Some(made.folder.clone()),
        config: Some(config),
        ..Default::default()
    };
    let started = router
        .handle
        .request_as::<methods::ThreadStart>(params, Some(SCHEDULER))
        .await
        .map_err(told)?;
    let thread_id = started.thread.id;
    router.listen(&thread_id, run_id);
    router.opened(&thread_id);
    let named = ThreadNameSetParams {
        thread_id: thread_id.clone(),
        name: made.name.clone(),
    };
    if let Err(e) = router.handle.request::<methods::ThreadNameSet>(named).await {
        tracing::warn!("couldn't name the thread of job {}: {e}", job.id);
    }
    Ok(thread_id)
}

/// The calls whose commands were held back in `thread_id` and can still be
/// allowed, as its store has them.
async fn offered_in(db: &Database, thread_id: &str) -> Vec<String> {
    let kept = koda_core::auto_review::Reviews::default();
    kept.restore(db, thread_id).await;
    kept.held().into_iter().map(|held| held.item_id).collect()
}

/// Archive the new thread of a run that isn't to be, as its job's others were.
async fn put_away(router: &Router, thread_id: String) {
    let params = ThreadArchiveParams {
        thread_id,
        discard_worktree_changes: None,
    };
    let archived = router.handle.request::<methods::ThreadArchive>(params);
    if let Err(e) = archived.await {
        tracing::warn!("couldn't archive a removed job's thread: {e}");
    }
}

/// Why a request failed, without the protocol's part of it.
fn told(e: crate::in_process::RequestError) -> String {
    match e {
        crate::in_process::RequestError::Server { error, .. } => error.message,
        e => e.to_string(),
    }
}

/// What the runs' threads say, of the host's messages, as the router hears
/// them: `method` of `thread`, `message` whole. `has_run` says whether a run goes
/// on in it.
pub(crate) fn overheard(
    has_run: bool,
    thread: &str,
    method: &str,
    message: &Value,
) -> Option<Heard> {
    let thread_id = || thread.to_string();
    let params = &message["params"];
    // Also of a thread whose run is over: the user allowed it since.
    if method == "thread/heldBack" {
        return Some(Heard::HeldBack {
            thread_id: thread_id(),
            offered: params["commands"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|command| command["itemId"].as_str().map(str::to_string))
                .collect(),
        });
    }
    if !has_run {
        // What the user sent, not a turn that Koda starts by itself.
        let item = &params["item"];
        let theirs = method == "item/completed"
            && item["type"] == "userMessage"
            && !item["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["type"] == "scheduledJob"));
        return theirs.then(|| Heard::Here {
            thread_id: thread_id(),
        });
    }
    match method {
        "turn/completed" => Some(Heard::TurnEnded {
            thread_id: thread_id(),
            turn: params["turn"].clone(),
        }),
        "item/completed" if params["item"]["type"] == "agentMessage" => Some(Heard::Said {
            thread_id: thread_id(),
            turn_id: params["turnId"].as_str()?.to_string(),
            text: params["item"]["text"].as_str()?.to_string(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run that waits for the user does until they send something: a goal's
    /// turn starts with nobody there.
    #[test]
    fn only_what_the_user_sends_says_they_are_here() {
        let heard = |method: &str, params: Value| {
            overheard(false, "t", method, &json!({"params": params})).is_some()
        };
        let sent =
            |part: &str| json!({"item": {"type": "userMessage", "content": [{"type": part}]}});
        assert!(heard("item/completed", sent("text")));
        assert!(!heard("item/completed", sent("scheduledJob")));
        assert!(!heard("turn/started", json!({"turn": {"id": "u"}})));
    }

    fn live() -> Live {
        Live {
            job_id: "j".into(),
            thread_id: Some("t".into()),
            turn_id: None,
            own_over: false,
            early: Vec::new(),
            over: None,
            at_rest: false,
            offered_before: Vec::new(),
            waits: false,
            held: false,
            said: None,
            report: None,
            tokens: 0,
        }
    }

    fn said(turn: &str) -> Heard {
        Heard::Said {
            thread_id: "t".into(),
            turn_id: turn.into(),
            text: format!("in {turn}"),
        }
    }

    fn ended(turn: &str) -> Heard {
        Heard::TurnEnded {
            thread_id: "t".into(),
            turn: json!({"id": turn}),
        }
    }

    fn held() -> Heard {
        Heard::HeldBack {
            thread_id: "t".into(),
            offered: vec!["c1".into()],
        }
    }

    /// What is heard of the run's thread before and after its own turn is known,
    /// and what of it is about the run.
    #[test]
    fn only_its_own_turn_and_what_follows_are_a_runs() {
        let short = |heard: &Heard| match heard {
            Heard::Said { turn_id, .. } => format!("said {turn_id}"),
            Heard::TurnEnded { turn, .. } => format!("end {}", turn["id"].as_str().unwrap()),
            _ => "other".into(),
        };
        for (early, late, expected) in [
            // A turn before it ends, before or after its own is known.
            (
                vec![said("u"), ended("u"), said("own")],
                vec![ended("own")],
                vec!["said own", "end own"],
            ),
            (
                vec![],
                vec![said("u"), ended("u"), said("own"), ended("own")],
                vec!["said own", "end own"],
            ),
            // What the turn before it held back is that one's.
            (
                vec![held(), ended("u"), held(), ended("own")],
                vec![],
                vec!["other", "end own"],
            ),
            // Both over before it was known, and one that its background work started.
            (
                vec![said("own"), ended("own"), said("w"), ended("w")],
                vec![],
                vec!["said own", "end own", "said w", "end w"],
            ),
            (
                vec![ended("u"), ended("own"), ended("w")],
                vec![ended("x")],
                vec!["end own", "end w", "end x"],
            ),
        ] {
            let mut live = live();
            let known = format!("{:?}", early.iter().map(short).collect::<Vec<_>>());
            for heard in early {
                assert!(live.about(heard).is_none(), "kept until its turn is known");
            }
            let mut taken = live.started("own".into());
            taken.extend(late.into_iter().filter_map(|heard| live.about(heard)));
            let taken: Vec<String> = taken.iter().map(short).collect();
            assert_eq!(taken, expected, "after {known}");
        }
    }
}
